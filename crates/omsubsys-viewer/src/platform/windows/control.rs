//! Windows named-pipe control channel server/client, single-instance endpoint
//! metadata and stale-endpoint cleanup.
//!
//! The viewer publishes a per-app endpoint record and a DPAPI-protected
//! per-run token in owner-only AppData files. Clients connect to the
//! multi-instance current-user named pipe, complete the token handshake and
//! send typed requests. `PipeServer` enforces the current-user DACL and peer
//! SID on every accepted connection; a wrong token is rejected by the
//! handshake and the connection is dropped.

use crate::control::{
    AttachAttempt, ControlBackend, ControlError, EndpointRecord, ErrorCode, ExistingDecision,
    HelloInfo, Message, Notification, PROTOCOL_VERSION, ProtocolError, ReopenResult, Reply,
    Request, decide_existing, endpoint_relative_paths, read_envelope, server_handshake,
    write_envelope,
};
use crate::taskbar::ViewerIdentity;
use omsubsys_windows::{
    AppData, PipeClient, PipeConnection, PipeServer, SecretString, protect_secret, random_token,
    unprotect_secret,
};
use std::io;
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};

const PIPE_PREFIX: &str = "omsubsys-ctl";
const PRODUCT: &str = "omsubsys";
const ERROR_PIPE_BUSY: i32 = 231;

/// Result of a successful launch request sent to an existing viewer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchAcceptedInfo {
    pub viewer_pid: u32,
    pub duplicate: bool,
    pub windows: u32,
}

/// Outcome of a launcher `launch_or_reopen` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchOutcome {
    /// An existing viewer handled `Reopen`; no new process was spawned.
    Reopened {
        viewer_pid: u32,
        windows: u32,
        restored: bool,
    },
    /// No live owner existed; the supplied spawn closure ran once.
    Spawned { pid: u32 },
}

enum LoadedEndpoint {
    Missing,
    Invalid,
    Valid {
        record: EndpointRecord,
        token: SecretString,
    },
}

fn app_data() -> Result<AppData, ControlError> {
    AppData::open(PRODUCT).map_err(|error| ControlError::Io(error.to_string()))
}

fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    // SAFETY: OpenProcess/query handles are closed before returning.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let wait = WaitForSingleObject(handle, 0);
        let _ = CloseHandle(handle);
        wait == WAIT_TIMEOUT
    }
}

fn pipe_missing(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(2) | Some(3) | Some(233))
}

fn is_valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn load_stored(identity: &ViewerIdentity) -> LoadedEndpoint {
    let Ok(app_data) = app_data() else {
        return LoadedEndpoint::Invalid;
    };
    let (metadata_relative, token_relative) = endpoint_relative_paths(identity);
    let metadata = match app_data.read_file(&metadata_relative) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return LoadedEndpoint::Missing,
        Err(_) => return LoadedEndpoint::Invalid,
    };
    let record = match EndpointRecord::decode_json(&metadata) {
        Ok(record) => record,
        Err(_) => return LoadedEndpoint::Invalid,
    };
    if record.machine_identity != identity.machine_identity || record.app_id != identity.app_id {
        return LoadedEndpoint::Invalid;
    }
    let protected = match app_data.read_file(&token_relative) {
        Ok(bytes) => bytes,
        Err(_) => return LoadedEndpoint::Invalid,
    };
    let secret = match unprotect_secret(&protected) {
        Ok(secret) => secret,
        Err(_) => return LoadedEndpoint::Invalid,
    };
    let Ok(token) = std::str::from_utf8(secret.expose_secret()) else {
        return LoadedEndpoint::Invalid;
    };
    if !is_valid_token(token) {
        return LoadedEndpoint::Invalid;
    }
    LoadedEndpoint::Valid {
        record,
        token: SecretString::new(token.to_owned()),
    }
}

fn remove_relative(app_data: &AppData, relative: &str) {
    let path = app_data.root().join(relative);
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {}
    }
}

/// Removes endpoint metadata and token files for this app, ignoring missing
/// files. Used for stale cleanup and graceful viewer shutdown.
pub fn cleanup_endpoint_files(identity: &ViewerIdentity) {
    let Ok(app_data) = app_data() else {
        return;
    };
    let (metadata_relative, token_relative) = endpoint_relative_paths(identity);
    remove_relative(&app_data, &metadata_relative);
    remove_relative(&app_data, &token_relative);
}

fn cleanup_if_owned(identity: &ViewerIdentity, pid: u32) {
    let Ok(app_data) = app_data() else {
        return;
    };
    let (metadata_relative, token_relative) = endpoint_relative_paths(identity);
    match app_data.read_file(&metadata_relative) {
        Ok(bytes) => {
            if let Ok(record) = EndpointRecord::decode_json(&bytes)
                && record.pid == pid
            {
                remove_relative(&app_data, &metadata_relative);
                remove_relative(&app_data, &token_relative);
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            remove_relative(&app_data, &token_relative);
        }
        Err(_) => {}
    }
}

/// Publishes endpoint metadata and its DPAPI-protected token under owner-only
/// AppData files.
pub fn store_endpoint(
    identity: &ViewerIdentity,
    record: &EndpointRecord,
    token: &SecretString,
) -> Result<(), ControlError> {
    identity.validate().map_err(ControlError::Protocol)?;
    record.validate().map_err(ControlError::Protocol)?;
    let app_data = app_data()?;
    let (metadata_relative, token_relative) = endpoint_relative_paths(identity);
    let metadata = record.encode_json().map_err(ControlError::Protocol)?;
    let protected = protect_secret(token.as_bytes())
        .map_err(|error| ControlError::Io(format!("failed to protect endpoint token: {error}")))?;
    app_data
        .write_file(&token_relative, &protected)
        .map_err(|error| ControlError::Io(format!("failed to write endpoint token: {error}")))?;
    if let Err(error) = app_data.write_file(&metadata_relative, &metadata) {
        remove_relative(&app_data, &token_relative);
        return Err(ControlError::Io(format!(
            "failed to write endpoint metadata: {error}"
        )));
    }
    Ok(())
}

/// Public endpoint lookup used by the launcher and tests. Returns `None` when
/// metadata is absent or corrupt (corrupt entries are cleaned up).
pub fn load_endpoint(
    identity: &ViewerIdentity,
) -> Result<Option<(EndpointRecord, SecretString)>, ControlError> {
    identity.validate().map_err(ControlError::Protocol)?;
    match load_stored(identity) {
        LoadedEndpoint::Missing => {
            cleanup_endpoint_files(identity);
            Ok(None)
        }
        LoadedEndpoint::Invalid => {
            cleanup_endpoint_files(identity);
            Ok(None)
        }
        LoadedEndpoint::Valid { record, token } => Ok(Some((record, token))),
    }
}

fn connect_pipe(name: &str) -> Result<PipeConnection, io::Error> {
    let mut last_error = None;
    for _ in 0..6 {
        match PipeClient::connect(name) {
            Ok(connection) => return Ok(connection),
            Err(error) => {
                let busy = error.raw_os_error() == Some(ERROR_PIPE_BUSY);
                last_error = Some(error);
                if !busy {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::other("pipe connection failed")))
}

fn reply_from_connection(
    connection: &mut PipeConnection,
    request: Request,
) -> Result<Reply, ControlError> {
    request.validate().map_err(ControlError::Protocol)?;
    write_envelope(connection, &request.into_message())?;
    let envelope = read_envelope(connection)?;
    if envelope.version != PROTOCOL_VERSION {
        return Err(ControlError::Protocol(format!(
            "unsupported protocol version {}",
            envelope.version
        )));
    }
    Reply::from_message(envelope.message)
}

fn probe_endpoint(
    identity: &ViewerIdentity,
    record: &EndpointRecord,
    token: &SecretString,
    window: Option<u64>,
) -> AttachAttempt {
    if !process_alive(record.pid) {
        return AttachAttempt::ProcessGone;
    }
    let mut connection = match connect_pipe(&record.pipe_name) {
        Ok(connection) => connection,
        Err(error) if pipe_missing(&error) => {
            return AttachAttempt::ConnectFailed { not_found: true };
        }
        Err(_) => return AttachAttempt::ConnectFailed { not_found: false },
    };
    match crate::control::client_handshake(
        &mut connection,
        token,
        std::process::id(),
        Some(identity),
    ) {
        Ok(_) => match reply_from_connection(&mut connection, Request::Reopen { window }) {
            Ok(Reply::Reopened { windows, restored }) => {
                AttachAttempt::Reopened(ReopenResult { windows, restored })
            }
            Ok(_) => AttachAttempt::ReopenFailed(ControlError::Protocol(
                "unexpected reopen response".into(),
            )),
            Err(error) => AttachAttempt::ReopenFailed(error),
        },
        Err(error) => AttachAttempt::HandshakeFailed(error),
    }
}

/// Attempts to reopen an existing viewer for `identity`, cleaning stale
/// metadata/token files. Returns `Ok(None)` when no live owner exists and the
/// caller may spawn a viewer; `Err` means an existing owner is present but did
/// not complete the request (do not spawn a duplicate).
pub fn reopen_existing(
    identity: &ViewerIdentity,
    window: Option<u64>,
) -> Result<Option<(EndpointRecord, ReopenResult)>, ControlError> {
    identity.validate().map_err(ControlError::Protocol)?;
    let (record, token) = match load_stored(identity) {
        LoadedEndpoint::Missing | LoadedEndpoint::Invalid => {
            cleanup_endpoint_files(identity);
            return Ok(None);
        }
        LoadedEndpoint::Valid { record, token } => (record, token),
    };
    let attempt = probe_endpoint(identity, &record, &token, window);
    match decide_existing(attempt) {
        ExistingDecision::Spawn => {
            cleanup_endpoint_files(identity);
            Ok(None)
        }
        ExistingDecision::Reopened(result) => Ok(Some((record, result))),
        ExistingDecision::ReportError(error) => Err(error),
    }
}

/// Single-instance launcher entry point: if a live viewer for `identity`
/// exists it is reopened (existing window restored) and `spawn` is never
/// called; otherwise stale metadata is removed and `spawn` runs once.
pub fn launch_or_reopen<F>(
    identity: &ViewerIdentity,
    window: Option<u64>,
    spawn: F,
) -> Result<LaunchOutcome, ControlError>
where
    F: FnOnce(&ViewerIdentity) -> Result<u32, String>,
{
    if let Some((record, result)) = reopen_existing(identity, window)? {
        return Ok(LaunchOutcome::Reopened {
            viewer_pid: record.pid,
            windows: result.windows,
            restored: result.restored,
        });
    }
    let pid = spawn(identity).map_err(ControlError::Io)?;
    Ok(LaunchOutcome::Spawned { pid })
}

fn send_connection_reply(connection: &mut PipeConnection, reply: Reply) -> bool {
    write_envelope(connection, &reply.into_message()).is_ok()
}

fn message_for_error(error: ControlError) -> Message {
    let code = match &error {
        ControlError::AuthenticationFailed | ControlError::Rejected(_) => {
            ErrorCode::Unauthenticated
        }
        ControlError::Unsupported => ErrorCode::Unsupported,
        ControlError::Protocol(_) => ErrorCode::InvalidRequest,
        ControlError::Timeout => ErrorCode::Internal,
        ControlError::AlreadyRunning { .. } => ErrorCode::AlreadyRunning,
        ControlError::ServerError { code, .. } => *code,
        ControlError::Io(_) => ErrorCode::Internal,
    };
    let mut message = error.to_string();
    if message.len() > crate::control::MAX_ERROR_MESSAGE_BYTES {
        let mut end = crate::control::MAX_ERROR_MESSAGE_BYTES;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
    }
    Message::Error { code, message }
}

struct ServerShared {
    identity: ViewerIdentity,
    token: SecretString,
    pid: u32,
    backend: Arc<dyn ControlBackend>,
    stop: AtomicBool,
    hub: Mutex<Vec<Sender<Notification>>>,
    subscriber_count: Mutex<usize>,
    subscriber_done: Condvar,
}

struct SubscriberGuard {
    shared: Arc<ServerShared>,
}

impl Drop for SubscriberGuard {
    fn drop(&mut self) {
        let mut count = self
            .shared
            .subscriber_count
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *count = count.saturating_sub(1);
        self.shared.subscriber_done.notify_all();
    }
}

impl ServerShared {
    fn subscribe(&self, sender: Sender<Notification>) {
        let mut subscribers = self
            .hub
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        subscribers.push(sender);
    }

    fn broadcast(&self, notification: Notification) {
        let mut subscribers = self
            .hub
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        subscribers.retain(|sender| sender.send(notification.clone()).is_ok());
    }
}

fn handle_connection(mut connection: PipeConnection, shared: Arc<ServerShared>) {
    if server_handshake(&mut connection, &shared.token, &shared.identity, shared.pid).is_err() {
        return;
    }
    loop {
        let envelope = match read_envelope(&mut connection) {
            Ok(envelope) => envelope,
            Err(ProtocolError::Eof) => return,
            Err(_) => {
                let _ = write_envelope(
                    &mut connection,
                    &Message::Error {
                        code: ErrorCode::InvalidRequest,
                        message: "invalid control frame".into(),
                    },
                );
                return;
            }
        };
        if envelope.version != PROTOCOL_VERSION {
            let _ = write_envelope(
                &mut connection,
                &Message::Error {
                    code: ErrorCode::InvalidRequest,
                    message: "unsupported protocol version".into(),
                },
            );
            return;
        }
        let request = match Request::from_message(envelope.message) {
            Ok(request) => request,
            Err(reason) => {
                let _ = write_envelope(
                    &mut connection,
                    &Message::Error {
                        code: ErrorCode::InvalidRequest,
                        message: reason,
                    },
                );
                return;
            }
        };
        if let Err(reason) = request.validate() {
            let _ = write_envelope(
                &mut connection,
                &Message::Error {
                    code: ErrorCode::InvalidRequest,
                    message: reason,
                },
            );
            continue;
        }
        if matches!(request, Request::Subscribe) {
            if !send_connection_reply(
                &mut connection,
                Reply::Subscribed {
                    viewer_pid: shared.pid,
                },
            ) {
                return;
            }
            let (sender, receiver) = mpsc::channel();
            shared.subscribe(sender);
            {
                let mut count = shared
                    .subscriber_count
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *count += 1;
            }
            let _guard = SubscriberGuard {
                shared: Arc::clone(&shared),
            };
            loop {
                match receiver.recv_timeout(Duration::from_millis(100)) {
                    Ok(notification) => {
                        let exited = matches!(notification, Notification::ViewerExited { .. });
                        if write_envelope(&mut connection, &notification.into_message()).is_err()
                            || exited
                        {
                            return;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if shared.stop.load(Ordering::SeqCst) {
                            return;
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
        let response = match shared.backend.handle_request(request) {
            Ok(reply) => reply.into_message(),
            Err(error) => message_for_error(error),
        };
        if write_envelope(&mut connection, &response).is_err() {
            return;
        }
    }
}

fn accept_loop(mut listener: PipeServer, shared: Arc<ServerShared>) {
    loop {
        let next = match listener.next_instance() {
            Ok(next) => next,
            Err(_) => break,
        };
        let accepted = listener.accept();
        listener = next;
        match accepted {
            Ok(connection) => {
                if shared.stop.load(Ordering::SeqCst) {
                    drop(connection);
                    break;
                }
                let connection_shared = Arc::clone(&shared);
                let _ = thread::Builder::new()
                    .name("omsubsys-control-client".into())
                    .spawn(move || handle_connection(connection, connection_shared));
            }
            Err(_) => {
                if shared.stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// Viewer-side control server. Drop or [`ControlServer::shutdown`] broadcasts
/// exit to subscribers, wakes the accept loop and removes metadata/token files.
pub struct ControlServer {
    shared: Arc<ServerShared>,
    pipe_name: String,
    identity: ViewerIdentity,
    pid: u32,
    accept_thread: Option<JoinHandle<()>>,
}

impl ControlServer {
    /// Starts the viewer endpoint. If a live viewer for the same identity is
    /// already published, sends it a reopen request and returns
    /// `ControlError::AlreadyRunning` instead of overwriting its endpoint.
    pub fn start(
        identity: ViewerIdentity,
        backend: Arc<dyn ControlBackend>,
    ) -> Result<Self, ControlError> {
        identity.validate().map_err(ControlError::Protocol)?;
        if let Some((record, _)) = reopen_existing(&identity, None)? {
            return Err(ControlError::AlreadyRunning { pid: record.pid });
        }
        let pid = std::process::id();
        let token = random_token().map_err(|error| ControlError::Io(error.to_string()))?;
        let pipe = PipeServer::new_shared(PIPE_PREFIX)
            .map_err(|error| ControlError::Io(format!("failed to create control pipe: {error}")))?;
        let pipe_name = pipe.name().to_owned();
        let record = EndpointRecord::new(pipe_name.clone(), pid, &identity)
            .map_err(ControlError::Protocol)?;
        if let Err(error) = store_endpoint(&identity, &record, &token) {
            cleanup_endpoint_files(&identity);
            return Err(error);
        }
        let shared = Arc::new(ServerShared {
            identity: identity.clone(),
            token,
            pid,
            backend,
            stop: AtomicBool::new(false),
            hub: Mutex::new(Vec::new()),
            subscriber_count: Mutex::new(0),
            subscriber_done: Condvar::new(),
        });
        let thread_shared = Arc::clone(&shared);
        let accept_thread = match thread::Builder::new()
            .name("omsubsys-control-accept".into())
            .spawn(move || accept_loop(pipe, thread_shared))
        {
            Ok(handle) => handle,
            Err(error) => {
                cleanup_endpoint_files(&identity);
                return Err(ControlError::Io(format!(
                    "failed to start control thread: {error}"
                )));
            }
        };
        Ok(Self {
            shared,
            pipe_name,
            identity,
            pid,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Cloneable notifier for lifecycle events sent to subscribed launchers.
    pub fn notifier(&self) -> ControlNotifier {
        ControlNotifier {
            shared: Arc::clone(&self.shared),
        }
    }

    fn stop_and_cleanup(&mut self) {
        let Some(handle) = self.accept_thread.take() else {
            return;
        };
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared
            .broadcast(Notification::ViewerExited { exit_code: None });
        // Wake the blocking ConnectNamedPipe with same-user dummy clients;
        // the accept loop sees `stop` and exits without spawning a handler.
        // There may be more than one queued listener instance, so keep
        // connecting until the accept thread reports finished.
        for _ in 0..200 {
            if handle.is_finished() {
                break;
            }
            let _ = PipeClient::connect(&self.pipe_name);
            thread::sleep(Duration::from_millis(5));
        }
        let _ = handle.join();
        // Give subscriber handlers a short bounded window to flush the exit
        // notification before the process tears down.
        let deadline = std::time::Instant::now() + Duration::from_millis(250);
        let mut count = self
            .shared
            .subscriber_count
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *count > 0 {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            let (guard, _) = self
                .shared
                .subscriber_done
                .wait_timeout(count, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            count = guard;
        }
        drop(count);
        cleanup_if_owned(&self.identity, self.pid);
    }

    /// Stops the server and removes this viewer's endpoint metadata.
    pub fn shutdown(mut self) {
        self.stop_and_cleanup();
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.stop_and_cleanup();
    }
}

/// Cloneable handle used by the viewer host to broadcast close-detach and exit
/// notifications to subscribed launcher connections.
#[derive(Clone)]
pub struct ControlNotifier {
    shared: Arc<ServerShared>,
}

impl ControlNotifier {
    pub fn close_detached(&self, window: Option<u64>) {
        self.shared
            .broadcast(Notification::CloseDetached { window });
    }

    pub fn viewer_exited(&self, exit_code: Option<u32>) {
        self.shared
            .broadcast(Notification::ViewerExited { exit_code });
    }
}

fn connect_endpoint_with_info(
    record: &EndpointRecord,
    token: &SecretString,
) -> Result<(PipeConnection, HelloInfo), ControlError> {
    record.validate().map_err(ControlError::Protocol)?;
    let identity = record.identity().map_err(ControlError::Protocol)?;
    let mut connection = connect_pipe(&record.pipe_name)
        .map_err(|error| ControlError::Io(format!("control pipe connect failed: {error}")))?;
    let info = crate::control::client_handshake(
        &mut connection,
        token,
        std::process::id(),
        Some(&identity),
    )?;
    Ok((connection, info))
}

/// Connect to an endpoint with retry on `ERROR_PIPE_BUSY` and complete the
/// authenticated handshake.
pub fn connect_endpoint(
    record: &EndpointRecord,
    token: &SecretString,
) -> Result<PipeConnection, ControlError> {
    Ok(connect_endpoint_with_info(record, token)?.0)
}

/// Authenticated launcher-side control connection.
pub struct ControlConnection {
    connection: PipeConnection,
    info: HelloInfo,
}

impl std::fmt::Debug for ControlConnection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ControlConnection")
            .field("viewer_pid", &self.info.viewer_pid)
            .field("machine_identity", &self.info.machine_identity)
            .field("app_id", &self.info.app_id)
            .finish()
    }
}

impl ControlConnection {
    /// Connects and completes the token handshake against a published endpoint.
    pub fn connect(record: &EndpointRecord, token: &SecretString) -> Result<Self, ControlError> {
        let (connection, info) = connect_endpoint_with_info(record, token)?;
        Ok(Self { connection, info })
    }

    pub fn info(&self) -> &HelloInfo {
        &self.info
    }

    pub fn request(&mut self, request: Request) -> Result<Reply, ControlError> {
        reply_from_connection(&mut self.connection, request)
    }

    pub fn launch(
        &mut self,
        machine_identity: &str,
        app_id: &str,
        app_name: Option<&str>,
    ) -> Result<LaunchAcceptedInfo, ControlError> {
        match self.request(Request::Launch {
            machine_identity: machine_identity.to_owned(),
            app_id: app_id.to_owned(),
            app_name: app_name.map(str::to_owned),
        })? {
            Reply::LaunchAccepted {
                viewer_pid,
                duplicate,
                windows,
            } => Ok(LaunchAcceptedInfo {
                viewer_pid,
                duplicate,
                windows,
            }),
            Reply::Status(_) => Err(ControlError::Protocol("unexpected reply to launch".into())),
            _ => Err(ControlError::Protocol("unexpected reply to launch".into())),
        }
    }

    pub fn reopen(&mut self, window: Option<u64>) -> Result<ReopenResult, ControlError> {
        match self.request(Request::Reopen { window })? {
            Reply::Reopened { windows, restored } => Ok(ReopenResult { windows, restored }),
            _ => Err(ControlError::Protocol("unexpected reply to reopen".into())),
        }
    }

    pub fn close_detach(&mut self, window: Option<u64>) -> Result<Option<u64>, ControlError> {
        match self.request(Request::CloseDetach { window })? {
            Reply::CloseDetached { window } => Ok(window),
            _ => Err(ControlError::Protocol(
                "unexpected reply to close_detach".into(),
            )),
        }
    }

    pub fn report_error(
        &mut self,
        report: crate::control::ErrorReport,
    ) -> Result<(), ControlError> {
        match self.request(Request::ReportError(report))? {
            Reply::ErrorReported => Ok(()),
            _ => Err(ControlError::Protocol(
                "unexpected reply to report_error".into(),
            )),
        }
    }

    pub fn ping(&mut self) -> Result<crate::control::ViewerStatus, ControlError> {
        match self.request(Request::Ping)? {
            Reply::Status(status) => Ok(status),
            _ => Err(ControlError::Protocol("unexpected reply to ping".into())),
        }
    }

    /// Subscribes to close-detach and exit notifications on this connection.
    pub fn subscribe(mut self) -> Result<ControlSubscription, ControlError> {
        write_envelope(&mut self.connection, &Message::Subscribe)?;
        let envelope = read_envelope(&mut self.connection)?;
        if envelope.version != PROTOCOL_VERSION {
            return Err(ControlError::Protocol(
                "unsupported protocol version".into(),
            ));
        }
        match Reply::from_message(envelope.message)? {
            Reply::Subscribed { viewer_pid } => Ok(ControlSubscription {
                connection: self.connection,
                viewer_pid,
            }),
            _ => Err(ControlError::Protocol(
                "unexpected reply to subscribe".into(),
            )),
        }
    }
}

/// Subscribed notification stream (close-detach and viewer exit).
pub struct ControlSubscription {
    connection: PipeConnection,
    viewer_pid: u32,
}

impl ControlSubscription {
    pub fn viewer_pid(&self) -> u32 {
        self.viewer_pid
    }

    /// Blocks until the next notification arrives or the viewer closes the
    /// connection.
    pub fn next_notification(&mut self) -> Result<Notification, ControlError> {
        let envelope = read_envelope(&mut self.connection)?;
        if envelope.version != PROTOCOL_VERSION {
            return Err(ControlError::Protocol(
                "unsupported protocol version".into(),
            ));
        }
        match envelope.message {
            Message::CloseDetached { window } => Ok(Notification::CloseDetached { window }),
            Message::ViewerExited { exit_code } => Ok(Notification::ViewerExited { exit_code }),
            Message::Error { code, message } => Err(ControlError::ServerError { code, message }),
            _ => Err(ControlError::Protocol(
                "unexpected subscription notification".into(),
            )),
        }
    }
}

/// Launcher-side helper for sending a raw typed request on an existing
/// authenticated pipe connection.
pub fn send_request(
    connection: &mut PipeConnection,
    request: Request,
) -> Result<Reply, ControlError> {
    reply_from_connection(connection, request)
}
