//! Exercises the real x11-bridge catalogue, watch and window streams with an
//! in-process SSH transport and fake agent.

use omsubsys_core::{
    Host, Platform, ResolvedEndpoint, SshMode,
    host_model::HostModel,
    machine::{self, Machine, MachineConnection},
    platform::{ChildPipes, ProcessHandle},
};
use omsubsys_viewer::backend::{
    DirectBackend, DirectOptions, LaunchTarget, MAX_WINDOW_STREAMS, WINDOW_LIMIT_MESSAGE,
    resolve_launch_target, saved_machines_path,
};
use omsubsys_viewer::control::{ErrorReport, Notification};
use omsubsys_viewer::geometry::PixelSize;
use omsubsys_viewer::lifecycle::{
    RemoteWindow, StreamEvent, StreamId, ViewerAction, ViewerModel, WindowId,
};
use omsubsys_viewer::stream::{BackendContext, EventSink, StreamBackend, StreamCommand};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use x11_bridge_protocol::messages::{CAP_CAPTURE, CAP_CLIPBOARD, CAP_INPUT, CAP_RESIZE, Message};
use x11_bridge_protocol::protocol::Packet;

// In-process pipes and process handles

#[derive(Default)]
struct ChannelState {
    data: std::collections::VecDeque<u8>,
    closed: bool,
}

struct Channel {
    state: Mutex<ChannelState>,
    ready: Condvar,
}

impl Channel {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ChannelState::default()),
            ready: Condvar::new(),
        })
    }

    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while state.data.is_empty() && !state.closed {
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        if state.data.is_empty() {
            return Ok(0);
        }
        let count = buffer.len().min(state.data.len());
        for slot in &mut buffer[..count] {
            *slot = state.data.pop_front().expect("checked non-empty");
        }
        Ok(count)
    }

    fn write(&self, buffer: &[u8]) -> io::Result<usize> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "fake pipe closed",
            ));
        }
        state.data.extend(buffer);
        self.ready.notify_all();
        Ok(buffer.len())
    }

    fn close(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.closed = true;
        self.ready.notify_all();
    }
}

struct ChannelRead(Arc<Channel>);

impl Read for ChannelRead {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

struct ChannelWrite(Arc<Channel>);

impl Write for ChannelWrite {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for ChannelWrite {
    fn drop(&mut self) {
        self.0.close();
    }
}

type ExitState = Arc<Mutex<Option<Option<i32>>>>;

struct FakeProcess {
    exit: ExitState,
    channels: Vec<Arc<Channel>>,
    remote: Arc<FakeRemote>,
    count_active: bool,
    terminated: std::sync::atomic::AtomicBool,
    pid: u32,
}

impl FakeProcess {
    fn new(
        exit: ExitState,
        channels: Vec<Arc<Channel>>,
        remote: Arc<FakeRemote>,
        count_active: bool,
        pid: u32,
    ) -> Self {
        Self {
            exit,
            channels,
            remote,
            count_active,
            terminated: std::sync::atomic::AtomicBool::new(false),
            pid,
        }
    }

    fn finish(&self, code: i32) {
        let mut exit = self
            .exit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if exit.is_none() {
            *exit = Some(Some(code));
        }
    }
}

impl ProcessHandle for FakeProcess {
    fn try_wait(&self) -> io::Result<Option<Option<i32>>> {
        Ok(*self
            .exit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    fn terminate(&self) -> io::Result<()> {
        self.finish(1);
        if self.count_active && !self.terminated.swap(true, Ordering::SeqCst) {
            self.remote
                .active_connections
                .fetch_sub(1, Ordering::SeqCst);
        }
        for channel in &self.channels {
            channel.close();
        }
        Ok(())
    }

    fn id(&self) -> Option<u32> {
        Some(self.pid)
    }
}

// Synthetic x11-bridge agent

#[derive(Clone, Debug)]
struct WindowScript {
    title: String,
    width: u32,
    height: u32,
    pixel: [u8; 4],
}

impl WindowScript {
    fn new(title: &str, width: u32, height: u32, pixel: [u8; 4]) -> Self {
        Self {
            title: title.to_owned(),
            width,
            height,
            pixel,
        }
    }

    fn rgba(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.width as usize * self.height as usize * 4);
        for _ in 0..self.width * self.height {
            bytes.extend_from_slice(&self.pixel);
        }
        bytes
    }
}

enum EngineCommand {
    Send(Message),
    Disconnect,
    ClientClosed,
}

enum WatchCommand {
    AddWindow(u32),
    Finish,
    Disconnect,
    ClientClosed,
}

struct FakeRemote {
    catalogue: Mutex<Vec<(String, String)>>,
    catalogue_error: Mutex<Option<String>>,
    watch_error: Mutex<Option<String>>,
    windows: Mutex<BTreeMap<u32, WindowScript>>,
    app_running: std::sync::atomic::AtomicBool,
    opened_apps: Mutex<Vec<String>>,
    tokens: Mutex<Vec<String>>,
    catalogue_requests: AtomicUsize,
    open_requests: AtomicUsize,
    attach_requests: Mutex<Vec<u32>>,
    observed_controls: Mutex<Vec<(u32, Message)>>,
    active_windows: Mutex<HashMap<u32, mpsc::Sender<EngineCommand>>>,
    active_watches: Mutex<Vec<mpsc::Sender<WatchCommand>>>,
    active_connections: AtomicUsize,
    next_pid: AtomicU32,
    endpoints: Mutex<Vec<ResolvedEndpoint>>,
}

impl FakeRemote {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            catalogue: Mutex::new(Vec::new()),
            catalogue_error: Mutex::new(None),
            watch_error: Mutex::new(None),
            windows: Mutex::new(BTreeMap::new()),
            app_running: std::sync::atomic::AtomicBool::new(false),
            opened_apps: Mutex::new(Vec::new()),
            tokens: Mutex::new(Vec::new()),
            catalogue_requests: AtomicUsize::new(0),
            open_requests: AtomicUsize::new(0),
            attach_requests: Mutex::new(Vec::new()),
            observed_controls: Mutex::new(Vec::new()),
            active_windows: Mutex::new(HashMap::new()),
            active_watches: Mutex::new(Vec::new()),
            active_connections: AtomicUsize::new(0),
            next_pid: AtomicU32::new(1000),
            endpoints: Mutex::new(Vec::new()),
        })
    }

    fn set_catalogue(&self, apps: &[(&str, &str)]) {
        *self.catalogue.lock().unwrap() = apps
            .iter()
            .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
            .collect();
    }

    fn set_catalogue_error(&self, message: &str) {
        *self.catalogue_error.lock().unwrap() = Some(message.to_owned());
    }

    fn set_watch_error(&self, message: &str) {
        *self.watch_error.lock().unwrap() = Some(message.to_owned());
    }

    fn add_window(&self, xid: u32, script: WindowScript) {
        self.windows.lock().unwrap().insert(xid, script);
        let watchers = self.active_watches.lock().unwrap().clone();
        for watcher in watchers {
            let _ = watcher.send(WatchCommand::AddWindow(xid));
        }
    }

    fn send_to_window(&self, xid: u32, message: Message) -> bool {
        let sender = self.active_windows.lock().unwrap().get(&xid).cloned();
        sender.is_some_and(|sender| sender.send(EngineCommand::Send(message)).is_ok())
    }

    fn disconnect_window(&self, xid: u32) -> bool {
        let sender = self.active_windows.lock().unwrap().get(&xid).cloned();
        sender.is_some_and(|sender| sender.send(EngineCommand::Disconnect).is_ok())
    }

    fn finish_watch(&self) {
        let watchers = self.active_watches.lock().unwrap().clone();
        for watcher in watchers {
            let _ = watcher.send(WatchCommand::Finish);
        }
    }

    fn disconnect_watch(&self) {
        let watchers = self.active_watches.lock().unwrap().clone();
        for watcher in watchers {
            let _ = watcher.send(WatchCommand::Disconnect);
        }
    }

    fn active_connection_count(&self) -> usize {
        self.active_connections.load(Ordering::SeqCst)
    }

    fn observed_controls(&self) -> Vec<(u32, Message)> {
        self.observed_controls.lock().unwrap().clone()
    }

    fn is_app_running(&self) -> bool {
        self.app_running.load(Ordering::SeqCst)
    }

    fn next_pid(&self) -> u32 {
        self.next_pid.fetch_add(1, Ordering::SeqCst)
    }
}

struct FakePlatform {
    root: PathBuf,
    remote: Arc<FakeRemote>,
    next_token: AtomicU64,
}

static NEXT_PLATFORM: AtomicU64 = AtomicU64::new(1);

impl FakePlatform {
    fn new(remote: Arc<FakeRemote>) -> Arc<Self> {
        let id = NEXT_PLATFORM.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "omsubsys-viewer-fake-bridge-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create fake platform root");
        Arc::new(Self {
            root,
            remote,
            next_token: AtomicU64::new(1),
        })
    }
}

impl Drop for FakePlatform {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn shell_words(tail: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = tail.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\'' => {
                in_word = true;
                for inner in chars.by_ref() {
                    if inner == '\'' {
                        break;
                    }
                    word.push(inner);
                }
            }
            '\\' => {
                in_word = true;
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            character if character.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            character => {
                in_word = true;
                word.push(character);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    words
}

fn remote_args(command: &Command) -> Vec<String> {
    let remote = command
        .get_args()
        .last()
        .and_then(|arg| arg.to_str())
        .unwrap_or_default();
    let tail = if let Some(index) = remote.rfind(" --desktop ") {
        &remote[index + " --desktop ".len()..]
    } else if let Some(index) = remote.rfind("\"$agent\"") {
        &remote[index + "\"$agent\"".len()..]
    } else {
        ""
    };
    shell_words(tail)
}

fn child_pipes(
    remote: &Arc<FakeRemote>,
    output: Arc<Channel>,
    input: Arc<Channel>,
    stderr: Arc<Channel>,
    exit: ExitState,
    count_active: bool,
) -> ChildPipes {
    let pid = remote.next_pid();
    let process: Arc<dyn ProcessHandle> = Arc::new(FakeProcess::new(
        exit,
        vec![Arc::clone(&output), Arc::clone(&input), Arc::clone(&stderr)],
        Arc::clone(remote),
        count_active,
        pid,
    ));
    ChildPipes {
        stdin: Box::new(ChannelWrite(input)),
        stdout: Box::new(ChannelRead(output)),
        stderr: Box::new(ChannelRead(stderr)),
        process,
    }
}

fn write_stderr_and_finish(stderr: &Arc<Channel>, exit: &ExitState, message: &str, code: i32) {
    let mut writer = ChannelWrite(Arc::clone(stderr));
    let _ = writer.write_all(message.as_bytes());
    drop(writer);
    *exit.lock().unwrap() = Some(Some(code));
}

fn spawn_catalogue(remote: &Arc<FakeRemote>) -> io::Result<ChildPipes> {
    remote.catalogue_requests.fetch_add(1, Ordering::SeqCst);
    let output = Channel::new();
    let input = Channel::new();
    let stderr = Channel::new();
    let exit: ExitState = Arc::new(Mutex::new(None));
    let error = remote.catalogue_error.lock().unwrap().clone();
    if let Some(message) = error {
        write_stderr_and_finish(&stderr, &exit, &message, 255);
        drop(ChannelWrite(Arc::clone(&output)));
    } else {
        let lines: String = remote
            .catalogue
            .lock()
            .unwrap()
            .iter()
            .map(|(id, name)| format!("{id}\t{name}\n"))
            .collect();
        let mut writer = ChannelWrite(Arc::clone(&output));
        writer.write_all(lines.as_bytes())?;
        drop(writer);
        drop(ChannelWrite(Arc::clone(&stderr)));
        *exit.lock().unwrap() = Some(Some(0));
    }
    Ok(child_pipes(remote, output, input, stderr, exit, false))
}

fn spawn_watch(remote: &Arc<FakeRemote>, args: &[String]) -> io::Result<ChildPipes> {
    remote.open_requests.fetch_add(1, Ordering::SeqCst);
    let token = args
        .iter()
        .skip(1)
        .find(|arg| !arg.starts_with("--"))
        .cloned()
        .unwrap_or_default();
    let app_id = args.last().cloned().unwrap_or_default();
    let output = Channel::new();
    let input = Channel::new();
    let stderr = Channel::new();
    let exit: ExitState = Arc::new(Mutex::new(None));
    if let Some(message) = remote.watch_error.lock().unwrap().clone() {
        write_stderr_and_finish(&stderr, &exit, &message, 255);
        drop(ChannelWrite(Arc::clone(&output)));
        remote.opened_apps.lock().unwrap().push(app_id);
        remote.tokens.lock().unwrap().push(token);
        return Ok(child_pipes(remote, output, input, stderr, exit, false));
    }
    remote.opened_apps.lock().unwrap().push(app_id);
    remote.tokens.lock().unwrap().push(token);
    remote.app_running.store(true, Ordering::SeqCst);
    drop(ChannelWrite(Arc::clone(&stderr)));
    remote.active_connections.fetch_add(1, Ordering::SeqCst);

    let (sender, receiver) = mpsc::channel();
    remote.active_watches.lock().unwrap().push(sender.clone());
    let initial: Vec<u32> = remote.windows.lock().unwrap().keys().copied().collect();
    let output_engine = Arc::clone(&output);
    let input_engine = Arc::clone(&input);
    let exit_engine = Arc::clone(&exit);
    thread::spawn(move || {
        let mut writer = ChannelWrite(Arc::clone(&output_engine));
        for xid in initial {
            if writer
                .write_all(format!("{xid}\n").as_bytes())
                .and_then(|()| writer.flush())
                .is_err()
            {
                return;
            }
        }
        loop {
            match receiver.recv() {
                Ok(WatchCommand::AddWindow(xid)) => {
                    if writer
                        .write_all(format!("{xid}\n").as_bytes())
                        .and_then(|()| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(WatchCommand::Finish) => {
                    let mut exit = exit_engine.lock().unwrap();
                    if exit.is_none() {
                        *exit = Some(Some(0));
                    }
                    break;
                }
                Ok(WatchCommand::Disconnect) => {
                    let mut exit = exit_engine.lock().unwrap();
                    if exit.is_none() {
                        *exit = Some(Some(255));
                    }
                    break;
                }
                Ok(WatchCommand::ClientClosed) => {
                    let mut exit = exit_engine.lock().unwrap();
                    if exit.is_none() {
                        *exit = Some(Some(1));
                    }
                    break;
                }
                Err(_) => break,
            }
        }
    });
    let closed_sender = sender;
    thread::spawn(move || {
        let mut reader = ChannelRead(input_engine);
        let mut buffer = [0u8; 64];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let _ = closed_sender.send(WatchCommand::ClientClosed);
    });
    Ok(child_pipes(remote, output, input, stderr, exit, true))
}

fn write_packet(
    output: &mut impl Write,
    generation: u64,
    window: u64,
    message: Message,
) -> io::Result<()> {
    message
        .packet(generation, window)?
        .write(&mut *output)
        .and_then(|()| output.flush())
}

fn spawn_stream(remote: &Arc<FakeRemote>, args: &[String]) -> io::Result<ChildPipes> {
    let token = args.get(1).cloned().unwrap_or_default();
    let xid = args
        .get(2)
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0);
    let app_id = args.get(3).cloned().unwrap_or_default();
    remote.attach_requests.lock().unwrap().push(xid);
    remote.tokens.lock().unwrap().push(token);
    let script = remote.windows.lock().unwrap().get(&xid).cloned();
    let output = Channel::new();
    let input = Channel::new();
    let stderr = Channel::new();
    let exit: ExitState = Arc::new(Mutex::new(None));
    let Some(script) = script else {
        write_stderr_and_finish(
            &stderr,
            &exit,
            &format!("Window {xid} no longer belongs to app {app_id}."),
            255,
        );
        drop(ChannelWrite(Arc::clone(&output)));
        return Ok(child_pipes(remote, output, input, stderr, exit, false));
    };
    drop(ChannelWrite(Arc::clone(&stderr)));
    remote.active_connections.fetch_add(1, Ordering::SeqCst);

    let (sender, receiver) = mpsc::channel::<EngineCommand>();
    remote
        .active_windows
        .lock()
        .unwrap()
        .insert(xid, sender.clone());

    let remote_reader = Arc::clone(remote);
    let input_engine = Arc::clone(&input);
    let reader_sender = sender.clone();
    thread::spawn(move || {
        let mut reader = BufReader::new(ChannelRead(input_engine));
        while let Ok(Some(packet)) = Packet::read(&mut reader) {
            let Ok(message) = Message::decode(&packet) else {
                break;
            };
            let mut observed = remote_reader.observed_controls.lock().unwrap();
            observed.push((xid, message));
        }
        let _ = reader_sender.send(EngineCommand::ClientClosed);
    });

    let output_engine = Arc::clone(&output);
    let exit_engine = Arc::clone(&exit);
    thread::spawn(move || {
        let mut writer = ChannelWrite(Arc::clone(&output_engine));
        let capabilities = CAP_CAPTURE | CAP_INPUT | CAP_RESIZE | CAP_CLIPBOARD;
        if write_packet(&mut writer, 1, 0, Message::Hello { capabilities }).is_err() {
            return;
        }
        if write_packet(
            &mut writer,
            1,
            1,
            Message::Window {
                width: script.width,
                height: script.height,
                title: script.title.clone(),
            },
        )
        .is_err()
        {
            return;
        }
        if write_packet(
            &mut writer,
            1,
            1,
            Message::Frame {
                width: script.width,
                height: script.height,
                rgba: script.rgba(),
            },
        )
        .is_err()
        {
            return;
        }
        loop {
            match receiver.recv() {
                Ok(EngineCommand::Send(message)) => {
                    let destroy = matches!(message, Message::Destroy);
                    if write_packet(&mut writer, 1, 1, message).is_err() {
                        break;
                    }
                    if destroy {
                        let mut exit = exit_engine.lock().unwrap();
                        if exit.is_none() {
                            *exit = Some(Some(0));
                        }
                        break;
                    }
                }
                Ok(EngineCommand::Disconnect) => {
                    let mut exit = exit_engine.lock().unwrap();
                    if exit.is_none() {
                        *exit = Some(Some(255));
                    }
                    break;
                }
                Ok(EngineCommand::ClientClosed) | Err(_) => break,
            }
        }
    });

    Ok(child_pipes(remote, output, input, stderr, exit, true))
}

impl Platform for FakePlatform {
    fn token(&self) -> io::Result<String> {
        let value = self.next_token.fetch_add(1, Ordering::SeqCst);
        Ok(format!("{value:032x}"))
    }

    fn ssh_command(&self, host: &Host, mode: SshMode) -> Command {
        let endpoint = HostModel::new(self).resolve_host(host);
        self.ssh_endpoint_command(&endpoint, mode)
    }

    fn ssh_endpoint_command(&self, endpoint: &ResolvedEndpoint, _mode: SshMode) -> Command {
        self.remote.endpoints.lock().unwrap().push(endpoint.clone());
        let mut command = Command::new("fake-ssh");
        command.arg("--").arg(&endpoint.destination);
        command
    }

    fn vm_ssh_directory(&self) -> PathBuf {
        self.root.join("ssh")
    }

    fn config_path(&self) -> PathBuf {
        self.root.join("target.local")
    }

    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, contents)
    }

    fn create_private_dir(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path)
    }

    fn private_file(&self, _path: &Path, metadata: &fs::Metadata) -> bool {
        metadata.is_file()
    }

    fn spawn(&self, command: Command) -> io::Result<ChildPipes> {
        let args = remote_args(&command);
        match args.first().map(String::as_str) {
            Some("list") => spawn_catalogue(&self.remote),
            Some("open" | "launch") => spawn_watch(&self.remote, &args),
            Some("attach-app" | "attach") => spawn_stream(&self.remote, &args),
            other => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unexpected fake bridge command: {other:?}"),
            )),
        }
    }
}

// Test harness

fn new_platform() -> (Arc<FakePlatform>, Arc<FakeRemote>) {
    let remote = FakeRemote::new();
    let platform = FakePlatform::new(Arc::clone(&remote));
    (platform, remote)
}

fn as_platform(platform: &FakePlatform) -> &dyn Platform {
    platform
}

fn saved_remote_machine(platform: &FakePlatform, destination: &str) -> Machine {
    let machine = Machine {
        name: "Studio".into(),
        connection: MachineConnection::Remote {
            destination: destination.into(),
        },
    };
    machine::save(
        as_platform(platform),
        &saved_machines_path(as_platform(platform)),
        std::slice::from_ref(&machine),
    )
    .expect("save saved machine");
    machine
}

fn paint_target(platform: &FakePlatform, app_id: &str, app_name: &str) -> LaunchTarget {
    resolve_launch_target(
        as_platform(platform),
        "ssh:studio",
        app_id,
        Some(app_name),
        Some("studio"),
        None,
    )
    .expect("resolve launch target")
}

struct Harness {
    model: ViewerModel,
    actions: Vec<ViewerAction>,
    events: Vec<StreamEvent>,
    receiver: Receiver<StreamEvent>,
    backend: DirectBackend,
    stream: StreamId,
}

impl Harness {
    fn start(platform: Arc<FakePlatform>, stream: StreamId, target: LaunchTarget) -> Self {
        let (sink, receiver) = EventSink::channel();
        let mut options = DirectOptions::new(stream, target);
        options.poll_interval = Duration::from_millis(2);
        options.launch_timeout = Duration::from_secs(3);
        let mut backend = DirectBackend::new(platform, options);
        backend
            .start(BackendContext::new(sink))
            .expect("backend starts");
        let mut model = ViewerModel::new();
        model.expect_stream(stream);
        assert_eq!(model.settle(), Vec::new());
        Self {
            model,
            actions: Vec::new(),
            events: Vec::new(),
            receiver,
            backend,
            stream,
        }
    }

    fn pump_until(&mut self, timeout: Duration, mut done: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + timeout;
        loop {
            if done(self) {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!(
                    "timed out waiting for stream events; actions={:?} windows={} finished={}",
                    self.actions,
                    self.model.window_count(),
                    self.model.is_finished()
                );
            }
            match self.receiver.recv_timeout(remaining) {
                Ok(event) => {
                    let actions = self.model.handle(event.clone());
                    self.actions.extend(actions);
                    self.events.push(event);
                }
                Err(error) => {
                    panic!(
                        "timed out receiving stream event ({error}); actions={:?} windows={} finished={}",
                        self.actions,
                        self.model.window_count(),
                        self.model.is_finished()
                    );
                }
            }
        }
    }

    fn window_by_title(&self, title: &str) -> Option<(WindowId, &RemoteWindow)> {
        self.model
            .windows()
            .find(|(_, window)| window.title() == title)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.backend.shutdown();
    }
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn launch_resolves_saved_machine_catalogues_opens_and_captures_all_windows() {
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    remote.add_window(101, WindowScript::new("Paint One", 2, 2, [255, 0, 0, 255]));
    remote.add_window(102, WindowScript::new("Paint Two", 1, 1, [0, 255, 0, 255]));
    let saved = saved_remote_machine(&platform, "user@studio");
    let target = resolve_launch_target(
        as_platform(&platform),
        &saved.identity().id,
        "paint.desktop",
        Some("Paint"),
        None,
        None,
    )
    .expect("resolve saved machine launch");
    assert_eq!(target.endpoint.machine.id, "ssh:user@studio");
    assert_eq!(target.app_name.as_deref(), Some("Paint"));

    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(7), target);
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.window_count() == 2
            && harness.model.windows().all(|(_, window)| {
                window.frame_sequence() >= 1 && matches!(window.title(), "Paint One" | "Paint Two")
            })
    });

    let one = harness.window_by_title("Paint One").expect("first window");
    let two = harness.window_by_title("Paint Two").expect("second window");
    assert!(
        one.1
            .latest_frame()
            .expect("frame")
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [255, 0, 0, 255])
    );
    assert_eq!(
        two.1.latest_frame().expect("frame").rgba(),
        &[0, 255, 0, 255]
    );
    let created = harness
        .actions
        .iter()
        .filter(|action| matches!(action, ViewerAction::CreateWindow { .. }))
        .count();
    assert_eq!(created, 2);
    let presented = harness
        .actions
        .iter()
        .filter(|action| matches!(action, ViewerAction::PresentFrame { .. }))
        .count();
    assert_eq!(presented, 2);
    assert!(harness.actions.iter().any(
        |action| matches!(action, ViewerAction::SetTitle { title, .. } if title == "Paint One")
    ));

    assert_eq!(remote.catalogue_requests.load(Ordering::SeqCst), 1);
    assert_eq!(remote.open_requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        remote.opened_apps.lock().unwrap().as_slice(),
        ["paint.desktop"]
    );
    assert_eq!(
        remote.attach_requests.lock().unwrap().as_slice(),
        &[101, 102]
    );
    let endpoints = remote.endpoints.lock().unwrap();
    assert!(!endpoints.is_empty());
    assert!(
        endpoints
            .iter()
            .all(|endpoint| endpoint.machine.id == "ssh:user@studio")
    );
    let tokens = remote.tokens.lock().unwrap();
    assert_eq!(tokens.len(), 3, "one token for open and two window streams");
    assert!(tokens.iter().all(|token| token.len() == 32));
}

#[test]
fn title_hide_remap_and_destroy_events_reach_the_viewer_model() {
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    remote.add_window(201, WindowScript::new("Initial", 1, 1, [255, 0, 0, 255]));
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(9), target);
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness
            .window_by_title("Initial")
            .is_some_and(|(_, window)| window.frame_sequence() >= 1)
    });
    let window = harness
        .window_by_title("Initial")
        .expect("initial window")
        .0;

    assert!(remote.send_to_window(
        201,
        Message::Window {
            width: 1,
            height: 1,
            title: "Renamed".into(),
        }
    ));
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness
            .model
            .window(window)
            .is_some_and(|window| window.title() == "Renamed")
    });

    assert!(remote.send_to_window(201, Message::Pause));
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness
            .model
            .window(window)
            .is_some_and(|window| !window.is_mapped())
    });
    assert!(
        harness
            .actions
            .contains(&ViewerAction::HideWindow { window })
    );
    let frame_sequence_hidden = harness
        .model
        .window(window)
        .expect("window")
        .frame_sequence();

    // Remapping sends Window metadata followed by a fresh frame. The viewer
    // shows the hidden window again and presents the new pixels.
    assert!(remote.send_to_window(
        201,
        Message::Window {
            width: 1,
            height: 1,
            title: "Renamed".into(),
        }
    ));
    assert!(remote.send_to_window(
        201,
        Message::Frame {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 255, 255],
        }
    ));
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.window(window).is_some_and(|window| {
            window.is_mapped()
                && window.frame_sequence() > frame_sequence_hidden
                && window
                    .latest_frame()
                    .is_some_and(|frame| frame.rgba() == [0, 0, 255, 255])
        })
    });
    assert!(
        harness
            .actions
            .contains(&ViewerAction::ShowWindow { window })
    );
    let hide_index = harness
        .actions
        .iter()
        .position(|action| *action == ViewerAction::HideWindow { window })
        .expect("hide action");
    let show_index = harness
        .actions
        .iter()
        .position(|action| *action == ViewerAction::ShowWindow { window })
        .expect("show action");
    assert!(hide_index < show_index);

    assert!(remote.send_to_window(201, Message::Destroy));
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.window_count() == 0
    });
    assert!(
        harness
            .actions
            .contains(&ViewerAction::DestroyWindow { window })
    );
    // The stream stays active until its watch connection finishes.
    assert_eq!(harness.model.active_stream_count(), 1);
    assert!(!harness.model.is_finished());

    remote.finish_watch();
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.is_finished()
    });
    assert!(harness.actions.contains(&ViewerAction::ReleaseStream {
        stream: harness.stream
    }));
    assert!(harness.actions.contains(&ViewerAction::Exit));
    assert!(
        harness
            .events
            .iter()
            .all(|event| !matches!(event, StreamEvent::Error { .. }))
    );
}

#[test]
fn viewport_updates_reach_ordered_resize_after_settle_and_latest_frame_wins() {
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    remote.add_window(301, WindowScript::new("Resize", 1, 1, [1, 1, 1, 255]));
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(3), target);
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.window_count() == 1
            && harness
                .model
                .windows()
                .all(|(_, window)| window.frame_sequence() >= 1)
    });
    let window = harness.model.windows().next().expect("window").0;

    let mut burst = Vec::new();
    remote.send_to_window(
        301,
        Message::Window {
            width: 1,
            height: 1,
            title: "Resize".into(),
        },
    );
    for value in [2u8, 3, 4] {
        burst.push(Message::Frame {
            width: 1,
            height: 1,
            rgba: vec![value, value, value, 255],
        });
    }
    // Commands are ordered on one connection; the latest frame must eventually
    // be the presented one even when batches coalesce.
    for message in burst {
        assert!(remote.send_to_window(301, message));
    }
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.window(window).is_some_and(|window| {
            window
                .latest_frame()
                .is_some_and(|frame| frame.rgba() == [4, 4, 4, 255])
        })
    });

    let started = Instant::now();
    harness.backend.command(StreamCommand::SyncViewport {
        stream: harness.stream,
        window,
        size: PixelSize::new(320, 180),
        live_resize: false,
    });
    let resized = wait_until(Duration::from_secs(2), || {
        remote.observed_controls().iter().any(|(_, message)| {
            matches!(
                message,
                Message::Resize {
                    width: 320,
                    height: 180
                }
            )
        })
    });
    assert!(resized, "window stream never sent the settled resize");
    assert!(
        started.elapsed() >= Duration::from_millis(50),
        "resize was sent before the settle interval elapsed"
    );
    // A live resize suppresses the settled resize until the host reports the
    // resize finished; the control ordering is handled by WindowStream.
    let controls = remote.observed_controls();
    assert!(controls.iter().any(|(xid, message)| {
        *xid == 301
            && matches!(
                message,
                Message::Resize {
                    width: 320,
                    height: 180
                }
            )
    }));

    // While the host reports a live resize the settled resize is suppressed
    // even after the settle interval has elapsed.
    harness.backend.command(StreamCommand::SyncViewport {
        stream: harness.stream,
        window,
        size: PixelSize::new(640, 360),
        live_resize: true,
    });
    thread::sleep(Duration::from_millis(180));
    assert!(
        !remote.observed_controls().iter().any(|(_, message)| {
            matches!(
                message,
                Message::Resize {
                    width: 640,
                    height: 360
                }
            )
        }),
        "live resize must suppress settled resize messages"
    );
    harness.backend.command(StreamCommand::SyncViewport {
        stream: harness.stream,
        window,
        size: PixelSize::new(640, 360),
        live_resize: false,
    });
    assert!(
        wait_until(Duration::from_secs(2), || {
            remote.observed_controls().iter().any(|(_, message)| {
                matches!(
                    message,
                    Message::Resize {
                        width: 640,
                        height: 360
                    }
                )
            })
        }),
        "settled resize was not released after live resize ended"
    );
}

#[test]
fn clipboard_text_flows_both_directions_through_the_direct_backend() {
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    remote.add_window(311, WindowScript::new("Clipboard", 1, 1, [7, 7, 7, 255]));
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(5), target);
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness
            .window_by_title("Clipboard")
            .is_some_and(|(_, window)| window.frame_sequence() >= 1)
    });
    let window = harness.window_by_title("Clipboard").expect("window").0;

    // Guest copy -> StreamEvent::Clipboard -> model ReceiveClipboard action.
    assert!(remote.send_to_window(311, Message::Clipboard("from guest ✓".into())));
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.events.iter().any(|event| {
            *event
                == StreamEvent::Clipboard {
                    stream: harness.stream,
                    text: "from guest ✓".into(),
                }
        })
    });
    assert!(harness.actions.contains(&ViewerAction::ReceiveClipboard {
        text: "from guest ✓".into()
    }));

    // Host offer -> StreamCommand::SendClipboard -> protocol Clipboard control.
    harness.backend.command(StreamCommand::SendClipboard {
        stream: harness.stream,
        window,
        text: "from host ✓".into(),
    });
    let sent = wait_until(Duration::from_secs(2), || {
        remote.observed_controls().iter().any(|(xid, message)| {
            *xid == 311 && *message == Message::Clipboard("from host ✓".into())
        })
    });
    assert!(sent, "guest never received the host clipboard text");
}

#[test]
fn closing_viewer_detaches_without_closing_app_and_reopen_captures_it_again() {
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    remote.add_window(401, WindowScript::new("Document", 1, 1, [9, 8, 7, 255]));
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut first = Harness::start(Arc::clone(&platform), StreamId::new(11), target.clone());
    first.pump_until(Duration::from_secs(3), |harness| {
        harness
            .window_by_title("Document")
            .is_some_and(|(_, window)| window.frame_sequence() >= 1)
    });
    let window = first.window_by_title("Document").expect("window").0;
    let actions = first.model.close_window(window);
    assert_eq!(
        actions,
        vec![
            ViewerAction::DestroyWindow { window },
            ViewerAction::DetachWindow {
                stream: first.stream,
                window
            },
            ViewerAction::DetachStream {
                stream: first.stream
            },
            ViewerAction::Exit,
        ]
    );
    for action in &actions {
        match *action {
            ViewerAction::DetachWindow { stream, window } => {
                first
                    .backend
                    .command(StreamCommand::DetachWindow { stream, window });
            }
            ViewerAction::DetachStream { stream } => {
                first
                    .backend
                    .command(StreamCommand::DetachStream { stream });
            }
            _ => {}
        }
    }
    first.backend.shutdown();
    assert!(
        wait_until(Duration::from_secs(2), || {
            remote.active_connection_count() == 0
        }),
        "local watch/window SSH connections were not detached"
    );
    assert!(remote.is_app_running());
    assert!(remote.windows.lock().unwrap().contains_key(&401));
    assert_eq!(remote.attach_requests.lock().unwrap().as_slice(), &[401]);

    // Reopening into a fresh viewer captures the still-running remote app.
    let second = Harness::start(Arc::clone(&platform), StreamId::new(12), target);
    let mut second = second;
    second.pump_until(Duration::from_secs(3), |harness| {
        harness
            .window_by_title("Document")
            .is_some_and(|(_, window)| window.frame_sequence() >= 1)
    });
    assert_eq!(
        second
            .window_by_title("Document")
            .expect("window")
            .1
            .latest_frame()
            .expect("frame")
            .rgba(),
        &[9, 8, 7, 255]
    );
    assert_eq!(remote.open_requests.load(Ordering::SeqCst), 2);
    assert_eq!(
        remote.attach_requests.lock().unwrap().as_slice(),
        &[401, 401]
    );
    assert!(remote.is_app_running());
}

#[test]
fn closing_one_window_detaches_only_that_stream_and_keeps_sibling_capturing() {
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    remote.add_window(501, WindowScript::new("One", 1, 1, [1, 0, 0, 255]));
    remote.add_window(502, WindowScript::new("Two", 1, 1, [0, 1, 0, 255]));
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(13), target);
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.window_count() == 2
            && harness
                .model
                .windows()
                .all(|(_, window)| window.frame_sequence() >= 1)
    });
    let one = harness.window_by_title("One").expect("first").0;
    let two = harness.window_by_title("Two").expect("second").0;
    let actions = harness.model.close_window(one);
    assert_eq!(
        actions,
        vec![
            ViewerAction::DestroyWindow { window: one },
            ViewerAction::DetachWindow {
                stream: harness.stream,
                window: one
            },
        ]
    );
    harness.backend.command(StreamCommand::DetachWindow {
        stream: harness.stream,
        window: one,
    });
    assert!(harness.model.window(two).is_some());
    assert_eq!(harness.model.active_stream_count(), 1);
    assert!(!harness.model.is_finished());

    assert!(remote.send_to_window(
        502,
        Message::Window {
            width: 1,
            height: 1,
            title: "Two Updated".into(),
        }
    ));
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness
            .model
            .window(two)
            .is_some_and(|window| window.title() == "Two Updated")
    });
    // Both remote windows remain in the app; only the first local stream ended.
    assert!(remote.windows.lock().unwrap().contains_key(&501));
    assert!(remote.windows.lock().unwrap().contains_key(&502));
    assert!(remote.is_app_running());
}

#[test]
fn dropped_window_connection_reports_error_and_cleans_ghost_windows() {
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    remote.add_window(601, WindowScript::new("Ghost One", 1, 1, [10, 0, 0, 255]));
    remote.add_window(602, WindowScript::new("Ghost Two", 1, 1, [0, 10, 0, 255]));
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(15), target);
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.window_count() == 2
            && harness
                .model
                .windows()
                .all(|(_, window)| window.frame_sequence() >= 1)
    });
    let windows: Vec<WindowId> = harness.model.windows().map(|(id, _)| id).collect();
    assert!(remote.disconnect_window(601));
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.is_finished()
    });

    let report_actions: Vec<&ViewerAction> = harness
        .actions
        .iter()
        .filter(|action| matches!(action, ViewerAction::ReportError { .. }))
        .collect();
    assert_eq!(report_actions.len(), 1);
    let ViewerAction::ReportError { stage, message } = report_actions[0] else {
        unreachable!()
    };
    assert_eq!(stage, "stream");
    assert!(message.contains("Lost connection to Paint"));
    assert!(message.contains("Window connection closed"));
    for window in &windows {
        assert!(
            harness
                .actions
                .contains(&ViewerAction::DestroyWindow { window: *window })
        );
    }
    assert!(harness.actions.contains(&ViewerAction::ReleaseStream {
        stream: harness.stream
    }));
    assert!(harness.actions.contains(&ViewerAction::Exit));
    assert_eq!(harness.model.window_count(), 0);
    assert_eq!(harness.model.active_stream_count(), 0);
    assert_eq!(harness.model.pending_stream_count(), 0);
    assert!(harness.model.is_finished());
    assert!(
        wait_until(Duration::from_secs(2), || {
            remote.active_connection_count() == 0
        }),
        "aborted remote connections were not cleaned up"
    );
}

#[test]
fn launch_failures_report_actionable_errors_and_clear_pending_state() {
    // Catalogue failure (for example SSH authentication or host-key failure).
    let (platform, remote) = new_platform();
    remote.set_catalogue_error("Permission denied (publickey). Host key verification failed.");
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(21), target);
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.is_finished()
    });
    let error = harness.events.iter().find_map(|event| match event {
        StreamEvent::Error { stage, message, .. } => Some((stage.clone(), message.clone())),
        _ => None,
    });
    let (stage, message) = error.expect("catalogue error event");
    assert_eq!(stage, "catalogue");
    assert!(message.contains("Could not list apps on studio"));
    assert!(message.contains("Permission denied (publickey)"));
    assert!(harness.actions.iter().any(|action| matches!(
        action,
        ViewerAction::ReportError { stage, message }
            if stage == "catalogue" && message.contains("Permission denied")
    )));
    assert!(
        harness
            .actions
            .iter()
            .all(|action| !matches!(action, ViewerAction::CreateWindow { .. }))
    );
    assert_eq!(harness.model.window_count(), 0);
    assert_eq!(harness.model.pending_stream_count(), 0);
    assert_eq!(harness.model.active_stream_count(), 0);
    assert!(harness.model.is_finished());
    drop(harness);

    // Open/watch failure (for example SSH key rejection).
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    remote.set_watch_error("Host key verification failed.");
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(22), target);
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.is_finished()
    });
    let (stage, message) = harness
        .events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Error { stage, message, .. } => Some((stage.clone(), message.clone())),
            _ => None,
        })
        .expect("open error event");
    assert_eq!(stage, "launch");
    assert!(message.contains("Could not open Paint on studio"));
    assert!(message.contains("Host key verification failed"));
    assert!(
        harness
            .actions
            .iter()
            .any(|action| matches!(action, ViewerAction::ReportError { .. }))
    );
    assert_eq!(harness.model.window_count(), 0);
    assert_eq!(harness.model.pending_stream_count(), 0);
    assert!(harness.model.is_finished());
    drop(harness);

    // A watch that ends without any capturable window is an actionable launch
    // failure rather than a silently blocked viewer.
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(23), target);
    assert!(wait_until(Duration::from_secs(2), || {
        remote.open_requests.load(Ordering::SeqCst) == 1
    }));
    remote.finish_watch();
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.is_finished()
    });
    let (stage, message) = harness
        .events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Error { stage, message, .. } => Some((stage.clone(), message.clone())),
            _ => None,
        })
        .expect("no-window error event");
    assert_eq!(stage, "launch");
    assert!(message.contains("No capturable windows opened for Paint"));
    assert_eq!(harness.model.window_count(), 0);
    assert!(harness.model.is_finished());
}

#[test]
fn duplicate_launch_targets_the_existing_owner_without_spawning_another() {
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    remote.add_window(701, WindowScript::new("Owner", 1, 1, [3, 3, 3, 255]));
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut owner = Harness::start(Arc::clone(&platform), StreamId::new(31), target);
    owner.pump_until(Duration::from_secs(3), |harness| {
        harness.model.window_count() == 1
            && harness
                .model
                .windows()
                .all(|(_, window)| window.frame_sequence() >= 1)
    });
    assert!(omsubsys_viewer::backend::launch_is_duplicate(
        &owner.model,
        1
    ));
    // The existing owner keeps its single catalogue/watch/window connection;
    // a duplicate launch request is answered by restoring its window rather
    // than starting a second backend.
    let open_before = remote.open_requests.load(Ordering::SeqCst);
    let attach_before = remote.attach_requests.lock().unwrap().clone();
    assert!(omsubsys_viewer::backend::launch_is_duplicate(
        &owner.model,
        1
    ));
    assert_eq!(remote.open_requests.load(Ordering::SeqCst), open_before);
    assert_eq!(*remote.attach_requests.lock().unwrap(), attach_before);
    assert_eq!(owner.model.window_count(), 1);
    assert_eq!(
        owner
            .model
            .windows()
            .next()
            .and_then(|(id, _)| omsubsys_viewer::control::select_reopen_target(None, &[id.0])),
        owner.model.windows().next().map(|(id, _)| id.0)
    );
    let notification = Notification::ErrorReported {
        report: ErrorReport::sanitized("launch", "bad\nline\r\u{0007}"),
    };
    assert_eq!(
        notification.into_message(),
        omsubsys_viewer::control::Message::ReportError {
            stage: "launch".into(),
            message: "bad line   ".trim().to_owned()
        }
    );
    let sanitized = ErrorReport::sanitized("launch", "bad\nline\r\u{0007}");
    sanitized.validate().expect("sanitized report validates");
}

#[test]
fn watch_connection_dropping_after_windows_exist_reports_error_and_cleans_ghosts() {
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    remote.add_window(801, WindowScript::new("Watch One", 1, 1, [1, 2, 3, 255]));
    remote.add_window(802, WindowScript::new("Watch Two", 1, 1, [4, 5, 6, 255]));
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(41), target);
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.window_count() == 2
            && harness
                .model
                .windows()
                .all(|(_, window)| window.frame_sequence() >= 1)
    });
    let windows: Vec<WindowId> = harness.model.windows().map(|(id, _)| id).collect();
    remote.disconnect_watch();
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.is_finished()
    });

    let error = harness.events.iter().find_map(|event| match event {
        StreamEvent::Error { stage, message, .. } => Some((stage.clone(), message.clone())),
        _ => None,
    });
    let (stage, message) = error.expect("watch disconnect error event");
    assert_eq!(stage, "stream");
    assert!(message.contains("Lost connection to Paint"));
    for window in &windows {
        assert!(
            harness
                .actions
                .contains(&ViewerAction::DestroyWindow { window: *window })
        );
    }
    assert!(harness.actions.contains(&ViewerAction::ReleaseStream {
        stream: harness.stream
    }));
    assert!(harness.actions.contains(&ViewerAction::Exit));
    assert_eq!(harness.model.window_count(), 0);
    assert_eq!(harness.model.pending_stream_count(), 0);
    assert!(wait_until(Duration::from_secs(2), || {
        remote.active_connection_count() == 0
    }));
}

#[test]
fn launch_caps_window_streams_at_32_and_reports_extra_windows_once() {
    let (platform, remote) = new_platform();
    remote.set_catalogue(&[("paint.desktop", "Paint")]);
    for index in 0..(MAX_WINDOW_STREAMS as u32 + 1) {
        let xid = 1000 + index;
        remote.add_window(
            xid,
            WindowScript::new(&format!("Window {xid}"), 1, 1, [10, 20, 30, 255]),
        );
    }
    let target = paint_target(&platform, "paint.desktop", "Paint");
    let mut harness = Harness::start(Arc::clone(&platform), StreamId::new(43), target);
    harness.pump_until(Duration::from_secs(3), |harness| {
        harness.model.window_count() == MAX_WINDOW_STREAMS
            && harness.model.windows().all(|(_, window)| window.frame_sequence() >= 1)
            && harness.events.iter().any(|event| {
                matches!(event, StreamEvent::Error { message, .. } if message == WINDOW_LIMIT_MESSAGE)
            })
    });
    assert_eq!(harness.model.window_count(), MAX_WINDOW_STREAMS);
    assert_eq!(harness.model.active_stream_count(), 1);
    assert!(!harness.model.is_finished());
    let attach = remote.attach_requests.lock().unwrap().clone();
    assert_eq!(attach.len(), MAX_WINDOW_STREAMS);
    assert!(!attach.contains(&(1000 + MAX_WINDOW_STREAMS as u32)));
    let limit_errors = harness
        .events
        .iter()
        .filter(|event| {
            matches!(event, StreamEvent::Error { stage, message, .. }
                if stage == "launch" && message == WINDOW_LIMIT_MESSAGE)
        })
        .count();
    assert_eq!(limit_errors, 1);
    assert!(harness.actions.iter().any(|action| matches!(
        action,
        ViewerAction::ReportError { stage, message }
            if stage == "launch" && message == WINDOW_LIMIT_MESSAGE
    )));
    let presentations = harness
        .actions
        .iter()
        .filter(|action| matches!(action, ViewerAction::PresentFrame { .. }))
        .count();
    assert_eq!(presentations, MAX_WINDOW_STREAMS);
}

#[test]
fn host_endpoint_override_and_invalid_saved_machine_are_reported() {
    let (platform, _remote) = new_platform();
    let target = resolve_launch_target(
        as_platform(&platform),
        "ssh:custom",
        "paint.desktop",
        None,
        Some("user@vm.example"),
        None,
    )
    .expect("host override resolves");
    assert_eq!(target.endpoint.destination, "user@vm.example");
    assert_eq!(target.app_id, "paint.desktop");
    assert_eq!(target.display_name(), "paint.desktop");

    let error = resolve_launch_target(
        as_platform(&platform),
        "vm:0123456789abcdef0123456789abcdef",
        "paint.desktop",
        None,
        None,
        None,
    )
    .expect_err("missing dynamic VM profile fails cleanly");
    assert!(error.contains("Saved VM") || error.contains("not found"));

    let error = resolve_launch_target(
        as_platform(&platform),
        "ssh:new-host",
        "bad\napp",
        None,
        None,
        None,
    )
    .expect_err("invalid app id rejected");
    assert!(error.contains("invalid") || error.contains("app"));
}
