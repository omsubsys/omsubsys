//! Current-user named-pipe server and client.
//!
//! The viewer stores endpoint metadata and the DPAPI-protected per-run token in
//! owner-only AppData. The server checks the peer SID before the token handshake.

use crate::control::{
    AttachAttempt, ControlBackend, ControlError, EndpointRecord, ErrorCode, ErrorReport,
    ExistingDecision, HandshakeError, HelloInfo, Message, Notification, PROTOCOL_VERSION,
    ProtocolError, ReopenResult, Reply, Request, constant_time_eq, decide_existing,
    endpoint_relative_path, read_envelope, server_handshake, write_envelope,
};
use crate::taskbar::ViewerIdentity;
use omsubsys_windows::{
    AppData, NamedMutex, PipeClient, PipeConnection, PipeEndpoint, PipeServer, SecretString,
    protect_secret, random_token, unprotect_secret,
};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io;
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};
use zeroize::Zeroize;

const PIPE_PREFIX: &str = "omsubsys-ctl";
const PRODUCT: &str = "omsubsys";
const ERROR_PIPE_BUSY: i32 = 231;
/// Upper bound for one launcher/viewer critical section (probe/publish/cleanup).
const LOCK_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum concurrent pipe handler threads before new connections are closed.
/// Keeping this well below the 255 pipe instance limit ensures the accept
/// loop can always rebind its single pending listener and a saturated pipe
/// fails closed promptly instead of hanging reopen requests.
const MAX_CONCURRENT_HANDLERS: usize = 32;
/// Maximum size of an encrypted endpoint payload read from AppData.
const MAX_ENDPOINT_FILE_BYTES: usize = 64 * 1024;
/// Maximum attempts to rebind the next pipe listener before the accept loop
/// gives up, stops serving and removes its endpoint metadata.
const MAX_BIND_RETRIES: u32 = 20;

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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredEndpoint {
    record: EndpointRecord,
    token: String,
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

fn app_lock_name(identity: &ViewerIdentity) -> String {
    format!(r"Local\omsubsys-ctl-lock-{}", identity.key())
}

fn acquire_app_lock(identity: &ViewerIdentity) -> Result<NamedMutex, ControlError> {
    NamedMutex::acquire(&app_lock_name(identity), LOCK_TIMEOUT).map_err(|error| {
        if error.kind() == io::ErrorKind::TimedOut {
            ControlError::Timeout
        } else {
            ControlError::Io(format!("failed to acquire app control lock: {error}"))
        }
    })
}

fn load_stored(identity: &ViewerIdentity) -> LoadedEndpoint {
    let Ok(app_data) = app_data() else {
        return LoadedEndpoint::Invalid;
    };
    let relative = endpoint_relative_path(identity);
    let protected = match app_data.read_file(&relative) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return LoadedEndpoint::Missing,
        Err(_) => return LoadedEndpoint::Invalid,
    };
    if protected.is_empty() || protected.len() > MAX_ENDPOINT_FILE_BYTES {
        return LoadedEndpoint::Invalid;
    }
    let secret = match unprotect_secret(&protected) {
        Ok(secret) => secret,
        Err(_) => return LoadedEndpoint::Invalid,
    };
    let mut stored: StoredEndpoint = match serde_json::from_slice(secret.expose_secret()) {
        Ok(stored) => stored,
        Err(_) => return LoadedEndpoint::Invalid,
    };
    let result = (|| {
        stored.record.validate().ok()?;
        if stored.record.machine_identity != identity.machine_identity
            || stored.record.app_id != identity.app_id
        {
            return None;
        }
        if !is_valid_token(&stored.token) {
            return None;
        }
        Some(LoadedEndpoint::Valid {
            record: stored.record.clone(),
            token: SecretString::new(std::mem::take(&mut stored.token)),
        })
    })();
    stored.token.zeroize();
    result.unwrap_or(LoadedEndpoint::Invalid)
}

fn remove_endpoint_file(identity: &ViewerIdentity) -> bool {
    let Ok(app_data) = app_data() else {
        return false;
    };
    let path = app_data.root().join(endpoint_relative_path(identity));
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(_) => false,
    }
}

/// Removes stale endpoint metadata for this app if it is invalid or owned by a
/// dead process. A live owner's endpoint file is never removed by this helper.
/// Callers that already hold the per-app lock should use the locked variant.
pub fn cleanup_endpoint_files(identity: &ViewerIdentity) {
    let Ok(_lock) = acquire_app_lock(identity) else {
        return;
    };
    cleanup_stale_endpoint_locked(identity);
}

fn cleanup_stale_endpoint_locked(identity: &ViewerIdentity) {
    match load_stored(identity) {
        LoadedEndpoint::Missing => {}
        LoadedEndpoint::Invalid => {
            remove_endpoint_file(identity);
        }
        LoadedEndpoint::Valid { record, token } => {
            drop(token);
            if !process_alive(record.pid) {
                remove_endpoint_file(identity);
            }
        }
    }
}

fn cleanup_if_owned_locked(identity: &ViewerIdentity, pid: u32, token: &SecretString) {
    match load_stored(identity) {
        LoadedEndpoint::Valid {
            record,
            token: stored_token,
        } => {
            if record.pid == pid
                && constant_time_eq(stored_token.expose_secret(), token.expose_secret())
            {
                remove_endpoint_file(identity);
            }
        }
        LoadedEndpoint::Missing | LoadedEndpoint::Invalid => {}
    }
}

fn store_endpoint_locked(
    identity: &ViewerIdentity,
    record: &EndpointRecord,
    token: &SecretString,
) -> Result<(), ControlError> {
    identity.validate().map_err(ControlError::Protocol)?;
    record.validate().map_err(ControlError::Protocol)?;
    if record.machine_identity != identity.machine_identity || record.app_id != identity.app_id {
        return Err(ControlError::Protocol(
            "endpoint record does not match app identity".into(),
        ));
    }
    if !is_valid_token(token.expose_secret()) {
        return Err(ControlError::Protocol(
            "endpoint token must be 64 lowercase hex characters".into(),
        ));
    }
    let app_data = app_data()?;
    let mut stored = StoredEndpoint {
        record: record.clone(),
        token: token.expose_secret().to_owned(),
    };
    let mut inner = serde_json::to_vec(&stored)
        .map_err(|error| ControlError::Protocol(format!("failed to encode endpoint: {error}")))?;
    let protected = protect_secret(&inner);
    inner.zeroize();
    stored.token.zeroize();
    let protected = protected.map_err(|error| {
        ControlError::Io(format!("failed to protect endpoint payload: {error}"))
    })?;
    app_data
        .write_file(endpoint_relative_path(identity), &protected)
        .map_err(|error| ControlError::Io(format!("failed to write endpoint: {error}")))?;
    Ok(())
}

/// Publishes the single atomically written, DPAPI-protected endpoint payload
/// (metadata + per-run token) under owner-only AppData. Intended for tests and
/// tooling; the viewer publishes under the per-app lock in `ControlServer::start`.
pub fn store_endpoint(
    identity: &ViewerIdentity,
    record: &EndpointRecord,
    token: &SecretString,
) -> Result<(), ControlError> {
    let _lock = acquire_app_lock(identity)?;
    store_endpoint_locked(identity, record, token)
}

/// Read-only public endpoint lookup. Returns `None` when metadata is absent or
/// corrupt/cannot be decrypted; stale cleanup happens only under the per-app
/// lock in `reopen_existing`/`ControlServer`.
pub fn load_endpoint(
    identity: &ViewerIdentity,
) -> Result<Option<(EndpointRecord, SecretString)>, ControlError> {
    identity.validate().map_err(ControlError::Protocol)?;
    match load_stored(identity) {
        LoadedEndpoint::Valid { record, token } => Ok(Some((record, token))),
        LoadedEndpoint::Missing | LoadedEndpoint::Invalid => Ok(None),
    }
}

fn connect_pipe(name: &str) -> Result<PipeConnection, io::Error> {
    let mut busy_retries = 0u32;
    let mut missing_retries = 0u32;
    loop {
        match PipeClient::connect(name) {
            Ok(connection) => return Ok(connection),
            Err(error) => {
                let busy = error.raw_os_error() == Some(ERROR_PIPE_BUSY);
                let transient_missing = matches!(error.raw_os_error(), Some(2) | Some(3));
                if busy && busy_retries < 20 {
                    busy_retries += 1;
                    let _ = PipeClient::wait_for_available(name, 50);
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                if transient_missing && missing_retries < 20 {
                    missing_retries += 1;
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                return Err(error);
            }
        }
    }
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
        Ok(info) if info.viewer_pid != record.pid => AttachAttempt::HandshakeFailed(
            HandshakeError::InvalidResponse("viewer pid does not match endpoint".into()),
        ),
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

fn reopen_existing_locked(
    identity: &ViewerIdentity,
    window: Option<u64>,
) -> Result<Option<(EndpointRecord, ReopenResult)>, ControlError> {
    let (record, token) = match load_stored(identity) {
        LoadedEndpoint::Missing => return Ok(None),
        LoadedEndpoint::Invalid => {
            remove_endpoint_file(identity);
            return Ok(None);
        }
        LoadedEndpoint::Valid { record, token } => (record, token),
    };
    let attempt = probe_endpoint(identity, &record, &token, window);
    match decide_existing(attempt) {
        ExistingDecision::Spawn => {
            remove_endpoint_file(identity);
            Ok(None)
        }
        ExistingDecision::Reopened(result) => Ok(Some((record, result))),
        ExistingDecision::ReportError(error) => Err(error),
    }
}

/// Attempts to reopen an existing viewer for `identity` under the cross-process
/// per-app lock, cleaning stale metadata only when the endpoint is absent,
/// corrupt, dead or has no reachable pipe. Returns `Ok(None)` when no live
/// owner exists and the caller may spawn a viewer; `Err` means a connected
/// owner could not complete the request (do not delete its files or spawn a
/// duplicate).
pub fn reopen_existing(
    identity: &ViewerIdentity,
    window: Option<u64>,
) -> Result<Option<(EndpointRecord, ReopenResult)>, ControlError> {
    identity.validate().map_err(ControlError::Protocol)?;
    let _lock = acquire_app_lock(identity)?;
    reopen_existing_locked(identity, window)
}

/// Single-instance launcher entry point: under the per-app lock it reopens a
/// live viewer if present (never calling `spawn`) or cleans stale metadata and
/// runs `spawn` once. Concurrent launches serialize on the lock; any duplicate
/// viewer process that still starts exits as `AlreadyRunning` in
/// `ControlServer::start` because only one owner can publish the endpoint.
pub fn launch_or_reopen<F>(
    identity: &ViewerIdentity,
    window: Option<u64>,
    spawn: F,
) -> Result<LaunchOutcome, ControlError>
where
    F: FnOnce(&ViewerIdentity) -> Result<u32, String>,
{
    identity.validate().map_err(ControlError::Protocol)?;
    let lock = acquire_app_lock(identity)?;
    if let Some((record, result)) = reopen_existing_locked(identity, window)? {
        drop(lock);
        return Ok(LaunchOutcome::Reopened {
            viewer_pid: record.pid,
            windows: result.windows,
            restored: result.restored,
        });
    }
    let pid = spawn(identity).map_err(ControlError::Io)?;
    drop(lock);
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
    active_connections: AtomicUsize,
    hub: Mutex<Vec<Sender<Notification>>>,
    subscriber_count: Mutex<usize>,
    subscriber_done: Condvar,
}

struct HandlerGuard {
    shared: Arc<ServerShared>,
}

impl Drop for HandlerGuard {
    fn drop(&mut self) {
        self.shared
            .active_connections
            .fetch_sub(1, Ordering::SeqCst);
    }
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
    fn subscribe(self: &Arc<Self>, sender: Sender<Notification>) -> Option<SubscriberGuard> {
        let mut subscribers = self
            .hub
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.stop.load(Ordering::SeqCst) {
            return None;
        }
        let mut count = self
            .subscriber_count
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *count += 1;
        subscribers.push(sender);
        Some(SubscriberGuard {
            shared: Arc::clone(self),
        })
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
            let (sender, receiver) = mpsc::channel();
            let Some(_guard) = shared.subscribe(sender) else {
                return;
            };
            // Register before acknowledging so notifications cannot race the
            // Subscribed reply.
            if !send_connection_reply(
                &mut connection,
                Reply::Subscribed {
                    viewer_pid: shared.pid,
                },
            ) {
                return;
            }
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

fn bind_next_with_retry(
    endpoint: &PipeEndpoint,
    shared: &Arc<ServerShared>,
    mut backoff: Duration,
) -> Option<PipeServer> {
    let mut attempts = 0u32;
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            return None;
        }
        match endpoint.bind_next() {
            Ok(listener) => return Some(listener),
            Err(_) => {
                attempts = attempts.saturating_add(1);
                if attempts >= MAX_BIND_RETRIES {
                    // Do not leave the endpoint published when no listener is
                    // bound: stop the accept loop, notify subscribers and
                    // remove only our own endpoint metadata under the lock.
                    shared.stop.store(true, Ordering::SeqCst);
                    shared.broadcast(Notification::ErrorReported {
                        report: ErrorReport::sanitized(
                            "control",
                            "control listener could not be rebound; viewer endpoint closed",
                        ),
                    });
                    if let Ok(_lock) = acquire_app_lock(&shared.identity) {
                        cleanup_if_owned_locked(&shared.identity, shared.pid, &shared.token);
                    }
                    return None;
                }
                if shared.stop.load(Ordering::SeqCst) {
                    return None;
                }
                thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_millis(250));
            }
        }
    }
}

fn accept_loop(mut listener: PipeServer, endpoint: PipeEndpoint, shared: Arc<ServerShared>) {
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok(connection) => {
                if shared.stop.load(Ordering::SeqCst) {
                    drop(connection);
                    break;
                }
                let current = shared.active_connections.fetch_add(1, Ordering::SeqCst);
                if current >= MAX_CONCURRENT_HANDLERS {
                    shared.active_connections.fetch_sub(1, Ordering::SeqCst);
                    drop(connection);
                } else {
                    let guard = HandlerGuard {
                        shared: Arc::clone(&shared),
                    };
                    let connection_shared = Arc::clone(&shared);
                    let _ = thread::Builder::new()
                        .name("omsubsys-control-client".into())
                        .spawn(move || {
                            let _guard = guard;
                            handle_connection(connection, connection_shared);
                        });
                }
                // Bind the next single pending listening instance only after
                // accept returned; never pre-create a chain of instances.
                let Some(next) = bind_next_with_retry(&endpoint, &shared, Duration::from_millis(5))
                else {
                    break;
                };
                listener = next;
            }
            Err(_) => {
                if shared.stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
                let Some(next) = bind_next_with_retry(&endpoint, &shared, Duration::from_millis(5))
                else {
                    break;
                };
                listener = next;
            }
        }
    }
}

/// Viewer-side control server. Drop or [`ControlServer::shutdown`] broadcasts
/// exit to subscribers, wakes the accept loop and removes this instance's
/// endpoint file.
pub struct ControlServer {
    shared: Arc<ServerShared>,
    endpoint: PipeEndpoint,
    identity: ViewerIdentity,
    pid: u32,
    accept_thread: Option<JoinHandle<()>>,
}

impl ControlServer {
    /// Starts the viewer endpoint under the per-app cross-process lock. If a
    /// live viewer for the same identity is already published, sends it a
    /// reopen request and returns `ControlError::AlreadyRunning` instead of
    /// overwriting its endpoint. Publishing the endpoint (single DPAPI payload
    /// with token) happens atomically under that lock, so only one owner can
    /// publish per app identity.
    pub fn start(
        identity: ViewerIdentity,
        backend: Arc<dyn ControlBackend>,
    ) -> Result<Self, ControlError> {
        identity.validate().map_err(ControlError::Protocol)?;
        let _lock = acquire_app_lock(&identity)?;
        if let Some((record, _)) = reopen_existing_locked(&identity, None)? {
            return Err(ControlError::AlreadyRunning { pid: record.pid });
        }
        let pid = std::process::id();
        let token = random_token().map_err(|error| ControlError::Io(error.to_string()))?;
        let endpoint = PipeEndpoint::new_shared(PIPE_PREFIX)
            .map_err(|error| ControlError::Io(format!("failed to create control pipe: {error}")))?;
        let listener = endpoint
            .bind_first()
            .map_err(|error| ControlError::Io(format!("failed to bind control pipe: {error}")))?;
        let record = EndpointRecord::new(endpoint.name().to_owned(), pid, &identity)
            .map_err(ControlError::Protocol)?;
        if let Err(error) = store_endpoint_locked(&identity, &record, &token) {
            cleanup_if_owned_locked(&identity, pid, &token);
            return Err(error);
        }
        let shared = Arc::new(ServerShared {
            identity: identity.clone(),
            token,
            pid,
            backend,
            stop: AtomicBool::new(false),
            active_connections: AtomicUsize::new(0),
            hub: Mutex::new(Vec::new()),
            subscriber_count: Mutex::new(0),
            subscriber_done: Condvar::new(),
        });
        let thread_shared = Arc::clone(&shared);
        let thread_endpoint = endpoint.clone();
        let accept_thread = match thread::Builder::new()
            .name("omsubsys-control-accept".into())
            .spawn(move || accept_loop(listener, thread_endpoint, thread_shared))
        {
            Ok(handle) => handle,
            Err(error) => {
                cleanup_if_owned_locked(&identity, pid, &shared.token);
                return Err(ControlError::Io(format!(
                    "failed to start control thread: {error}"
                )));
            }
        };
        Ok(Self {
            shared,
            endpoint,
            identity,
            pid,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn pipe_name(&self) -> &str {
        self.endpoint.name()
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
        // Wake ConnectNamedPipe so the accept loop sees `stop`.
        let deadline = Instant::now() + Duration::from_secs(2);
        while !handle.is_finished() && Instant::now() < deadline {
            let _ = PipeClient::connect(self.endpoint.name());
            thread::sleep(Duration::from_millis(5));
        }
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            drop(handle);
        }
        // Give subscriber handlers a short bounded window to flush the exit
        // notification before the process tears down.
        let deadline = Instant::now() + Duration::from_millis(250);
        let mut count = self
            .shared
            .subscriber_count
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *count > 0 {
            let now = Instant::now();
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
        if let Ok(_lock) = acquire_app_lock(&self.identity) {
            cleanup_if_owned_locked(&self.identity, self.pid, &self.shared.token);
        }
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

    pub fn error_reported(&self, report: crate::control::ErrorReport) {
        self.shared
            .broadcast(Notification::ErrorReported { report });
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

/// Error returned by [`ControlSubscription::next_notification`].
///
/// Distinguishes a clean viewer disconnect (EOF) from control protocol or I/O
/// errors so callers can treat normal viewer exit as a documented path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationError {
    /// The viewer closed the subscription connection normally.
    Closed,
    /// The notification could not be read or parsed.
    Control(ControlError),
}

impl fmt::Display for NotificationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => formatter.write_str("viewer closed the control connection"),
            Self::Control(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for NotificationError {}

impl From<ControlError> for NotificationError {
    fn from(error: ControlError) -> Self {
        Self::Control(error)
    }
}

impl From<ProtocolError> for NotificationError {
    fn from(error: ProtocolError) -> Self {
        match error {
            ProtocolError::Eof => Self::Closed,
            other => Self::Control(other.into()),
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
    /// connection. A clean close is reported as [`NotificationError::Closed`].
    pub fn next_notification(&mut self) -> Result<Notification, NotificationError> {
        let envelope = match read_envelope(&mut self.connection) {
            Ok(envelope) => envelope,
            Err(ProtocolError::Eof) => return Err(NotificationError::Closed),
            Err(error) => return Err(error.into()),
        };
        if envelope.version != PROTOCOL_VERSION {
            return Err(ControlError::Protocol("unsupported protocol version".into()).into());
        }
        match envelope.message {
            Message::CloseDetached { window } => Ok(Notification::CloseDetached { window }),
            Message::ReportError { stage, message } => Ok(Notification::ErrorReported {
                report: crate::control::ErrorReport { stage, message },
            }),
            Message::ViewerExited { exit_code } => Ok(Notification::ViewerExited { exit_code }),
            Message::Error { code, message } => {
                Err(ControlError::ServerError { code, message }.into())
            }
            _ => Err(ControlError::Protocol("unexpected subscription notification".into()).into()),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_error_distinguishes_clean_close_from_protocol_errors() {
        let closed: NotificationError = ProtocolError::Eof.into();
        assert_eq!(closed, NotificationError::Closed);
        assert_eq!(closed.to_string(), "viewer closed the control connection");

        let malformed: NotificationError = ProtocolError::Malformed("bad frame".into()).into();
        assert!(matches!(
            malformed,
            NotificationError::Control(ControlError::Protocol(_))
        ));

        let timeout: NotificationError = ControlError::Timeout.into();
        assert_eq!(timeout.to_string(), "control request timed out");
    }
}
