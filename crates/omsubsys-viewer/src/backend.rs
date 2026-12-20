//! Direct x11-bridge stream backend for the viewer host.
//!
//! A launch request names a saved machine/endpoint and desktop id. The backend
//! resolves the endpoint through the shared core host model, runs the core
//! direct catalogue and `open`/watch flows, and opens one independent
//! `WindowStream` SSH connection per discovered X11 window. Each window stream
//! keeps the core protocol behaviour: latest-frame coalescing, ordered input
//! delivery and viewport resize settling.
//!
//! Closing a host window detaches only the local connection; the remote app is
//! never sent a close/kill command. The viewer owns the platform adapter for
//! its whole lifetime, and core tasks terminate their SSH children when the
//! backend shuts down or the viewer process exits.

use crate::control::ErrorReport;
use crate::frame::Frame;
use crate::lifecycle::{StreamEvent, StreamId, ViewerModel, WindowId};
use crate::stream::{BackendContext, EventSink, StreamBackend, StreamCommand};
use crate::taskbar::validate_identity_fields;
use omsubsys_core::{
    Host, HostModel, Platform, ResolvedEndpoint, WindowStream,
    host_model::{EndpointSpec, VmAddressProvider},
    machine::{self, Machine, MachineConnection},
    remote::{self, App, Watch},
    transport::Task,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(8);
const DEFAULT_LAUNCH_TIMEOUT: Duration = Duration::from_secs(40);
/// Maximum simultaneously presented window streams per launch, matching the
/// macOS viewer (`src/viewer_app.rs`).
pub const MAX_WINDOW_STREAMS: usize = 32;
/// Non-fatal report emitted once when a launch discovers extra windows beyond
/// [`MAX_WINDOW_STREAMS`].
pub const WINDOW_LIMIT_MESSAGE: &str = "Window limit reached for this launch.";
const LAUNCH_STAGE: &str = "launch";
const CATALOGUE_STAGE: &str = "catalogue";
const STREAM_STAGE: &str = "stream";

/// Whether a control-channel launch request targets an already-owned viewer
/// (existing/pending streams, windows or backends), so it must restore the
/// existing window instead of spawning a duplicate backend/owner.
pub fn launch_is_duplicate(model: &ViewerModel, backend_count: usize) -> bool {
    backend_count > 0
        || model.window_count() > 0
        || model.active_stream_count() > 0
        || model.pending_stream_count() > 0
}

/// Relative path of the saved-machine profile list under the platform config
/// directory (matches the macOS `target.with_extension("machines.json")`
/// convention).
pub fn saved_machines_path(platform: &dyn Platform) -> PathBuf {
    platform.config_path().with_extension("machines.json")
}

/// A launch request resolved to a concrete SSH endpoint and desktop id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchTarget {
    pub endpoint: ResolvedEndpoint,
    pub app_id: String,
    /// Optional human display name supplied by the launcher. Used until the
    /// remote X11 window reports its own title.
    pub app_name: Option<String>,
}

impl LaunchTarget {
    pub fn display_name(&self) -> String {
        self.app_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| self.app_id.clone())
    }
}

/// Resolve a launch request from CLI/control input.
///
/// `host_override` (from `--host`) takes precedence and accepts any legacy
/// [`Host`] destination (`studio`, `user@host` or `vm://user:port`). Otherwise
/// the saved machine profiles under [`saved_machines_path`] are searched for
/// `machine_identity`. Finally, legacy taskbar relaunch commands that pass an
/// SSH destination directly in `--machine-id` are accepted.
///
/// Static saved machines resolve through `HostModel::describe` without opening
/// a connection. Managed VM profiles call `HostModel::resolve` when a
/// `VmAddressProvider` is supplied; until OMS-23 wires a Windows provider,
/// legacy local `vm://` profiles resolve through `HostModel::resolve_host`.
pub fn resolve_launch_target(
    platform: &dyn Platform,
    machine_identity: &str,
    app_id: &str,
    app_name: Option<&str>,
    host_override: Option<&str>,
    provider: Option<&dyn VmAddressProvider>,
) -> Result<LaunchTarget, String> {
    validate_identity_fields(machine_identity, app_id)?;
    let endpoint = if let Some(host) = host_override {
        let host = Host::parse(host)?;
        HostModel::new(platform).resolve_host(&host)
    } else {
        let path = saved_machines_path(platform);
        let saved = machine::load(&path)?;
        if let Some(machine) = saved
            .iter()
            .find(|machine| machine.identity().id == machine_identity)
        {
            resolve_saved_machine(platform, machine, provider)?
        } else {
            let host = legacy_host_from_identity(machine_identity)?;
            HostModel::new(platform).resolve_host(&host)
        }
    };
    Ok(LaunchTarget {
        endpoint,
        app_id: app_id.to_owned(),
        app_name: app_name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
    })
}

fn resolve_saved_machine(
    platform: &dyn Platform,
    saved: &Machine,
    provider: Option<&dyn VmAddressProvider>,
) -> Result<ResolvedEndpoint, String> {
    let model = HostModel::new(platform);
    match model.describe(saved).map_err(|error| error.to_string())? {
        EndpointSpec::Static(endpoint) => Ok(endpoint),
        EndpointSpec::Dynamic(_) => {
            if let Some(provider) = provider {
                model
                    .resolve(saved, provider)
                    .map_err(|error| error.to_string())
            } else if matches!(
                saved.connection,
                MachineConnection::Vm {
                    workspace: None,
                    ..
                }
            ) {
                let host = saved.host()?;
                Ok(model.resolve_host(&host))
            } else {
                Err(format!(
                    "Could not resolve the address of saved VM “{}”. Start the VM and try again.",
                    saved.name
                ))
            }
        }
    }
}

fn legacy_host_from_identity(machine_identity: &str) -> Result<Host, String> {
    if let Some(destination) = machine_identity.strip_prefix("ssh:") {
        return Host::parse(destination);
    }
    if machine_identity.starts_with("vm:") {
        return Err(format!(
            "Saved VM “{machine_identity}” was not found. Add the machine in omsubsys and try again."
        ));
    }
    Host::parse(machine_identity).map_err(|_| {
        format!(
            "Saved machine “{machine_identity}” was not found. Add the machine in omsubsys and try again."
        )
    })
}

/// Registers `stream` as expected, starts `backend`, and rolls the pending
/// expectation back if start-up fails so a failed start does not leave the
/// viewer alive or make control `Launch` look like a duplicate owner.
pub fn start_registered_backend(
    model: &mut ViewerModel,
    backend: &mut dyn StreamBackend,
    stream: StreamId,
    context: BackendContext,
) -> Result<(), String> {
    model.expect_stream(stream);
    if let Err(error) = backend.start(context) {
        model.cancel_pending_stream(stream);
        return Err(error);
    }
    Ok(())
}

/// Options for one direct x11-bridge backend launch.
#[derive(Clone, Debug)]
pub struct DirectOptions {
    pub stream: StreamId,
    pub target: LaunchTarget,
    /// Optional host display size forwarded to legacy VM `open` commands.
    pub display: Option<(u32, u32)>,
    /// UI-loop poll interval for watch windows, window streams and control.
    pub poll_interval: Duration,
    /// Upper bound for catalogue/open launch phases.
    pub launch_timeout: Duration,
}

impl DirectOptions {
    pub fn new(stream: StreamId, target: LaunchTarget) -> Self {
        Self {
            stream,
            target,
            display: None,
            poll_interval: DEFAULT_POLL_INTERVAL,
            launch_timeout: DEFAULT_LAUNCH_TIMEOUT,
        }
    }
}

#[derive(Debug)]
enum BackendControl {
    Command(StreamCommand),
    Shutdown,
}

/// Direct x11-bridge backend: one catalogue/watch connection plus one
/// `WindowStream` per discovered app window.
pub struct DirectBackend {
    platform: Arc<dyn Platform>,
    options: DirectOptions,
    control: Option<mpsc::Sender<BackendControl>>,
    thread: Option<JoinHandle<()>>,
}

impl DirectBackend {
    pub fn new(platform: Arc<dyn Platform>, options: DirectOptions) -> Self {
        Self {
            platform,
            options,
            control: None,
            thread: None,
        }
    }
}

impl StreamBackend for DirectBackend {
    fn start(&mut self, context: BackendContext) -> Result<(), String> {
        if self.thread.is_some() {
            return Err("direct backend already started".into());
        }
        let (sender, receiver) = mpsc::channel();
        let platform = Arc::clone(&self.platform);
        let options = self.options.clone();
        let sink = context.sink;
        let handle = thread::Builder::new()
            .name("omsubsys-x11-bridge".into())
            .spawn(move || run_direct(platform, options, sink, receiver))
            .map_err(|error| format!("failed to start direct stream backend: {error}"))?;
        self.control = Some(sender);
        self.thread = Some(handle);
        Ok(())
    }

    fn command(&mut self, command: StreamCommand) {
        if let Some(control) = &self.control {
            let _ = control.send(BackendControl::Command(command));
        }
    }

    fn shutdown(&mut self) {
        if let Some(control) = self.control.take() {
            let _ = control.send(BackendControl::Shutdown);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DirectBackend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Failure {
    stage: &'static str,
    message: String,
}

impl Failure {
    fn new(stage: &'static str, message: impl Into<String>) -> Self {
        Self {
            stage,
            message: message.into(),
        }
    }
}

enum SessionEnd {
    /// The host detached the stream or shut the backend down; no stream event.
    Detached,
    /// The stream ended on its own, optionally with an actionable failure.
    Closed { failure: Option<Failure> },
}

enum WaitOutcome<T> {
    Completed(Result<T, String>),
    TimedOut,
    Cancelled,
}

struct WindowRuntime {
    xid: u32,
    stream: WindowStream,
    viewport: (f64, f64),
    live_resize: bool,
    mapped: bool,
    title: Option<String>,
}

fn run_direct(
    platform: Arc<dyn Platform>,
    options: DirectOptions,
    sink: EventSink,
    control: mpsc::Receiver<BackendControl>,
) {
    let stream = options.stream;
    sink.send(StreamEvent::StreamAttached { stream });
    let mut session = SessionState {
        windows: HashMap::new(),
        next_window: 0,
        had_window: false,
        limit_reported: false,
    };
    let end = session.run(&platform, &options, &sink, &control);
    // Dropping the watch task and every window stream closes local SSH
    // connections and terminates child process trees; it never asks the
    // remote app to close.
    session.windows.clear();
    match end {
        SessionEnd::Detached => {}
        SessionEnd::Closed { failure } => {
            if let Some(failure) = failure {
                let report = ErrorReport::sanitized(failure.stage, &failure.message);
                sink.send(StreamEvent::Error {
                    stream,
                    stage: report.stage,
                    message: report.message,
                });
            }
            sink.send(StreamEvent::StreamClosed { stream });
        }
    }
}

struct SessionState {
    windows: HashMap<WindowId, WindowRuntime>,
    next_window: u64,
    had_window: bool,
    limit_reported: bool,
}

impl SessionState {
    fn run(
        &mut self,
        platform: &Arc<dyn Platform>,
        options: &DirectOptions,
        sink: &EventSink,
        control: &mpsc::Receiver<BackendControl>,
    ) -> SessionEnd {
        let target = &options.target;
        let endpoint = &target.endpoint;
        let machine_name = endpoint.machine.name.clone();

        let catalogue = match remote::catalogue_endpoint(platform.as_ref(), endpoint) {
            Ok(task) => task,
            Err(error) => {
                return SessionEnd::Closed {
                    failure: Some(Failure::new(
                        LAUNCH_STAGE,
                        format!("Could not start the app catalogue on {machine_name}: {error}"),
                    )),
                };
            }
        };
        let apps = match wait_task(catalogue, control, options) {
            WaitOutcome::Completed(Ok(apps)) => apps,
            WaitOutcome::Completed(Err(error)) => {
                return SessionEnd::Closed {
                    failure: Some(Failure::new(
                        CATALOGUE_STAGE,
                        format!("Could not list apps on {machine_name}: {error}"),
                    )),
                };
            }
            WaitOutcome::TimedOut => {
                return SessionEnd::Closed {
                    failure: Some(Failure::new(
                        CATALOGUE_STAGE,
                        format!("Timed out reading desktop apps from {machine_name}."),
                    )),
                };
            }
            WaitOutcome::Cancelled => return SessionEnd::Detached,
        };
        let Some(app) = apps.iter().find(|app| app.id == target.app_id).cloned() else {
            return SessionEnd::Closed {
                failure: Some(Failure::new(
                    LAUNCH_STAGE,
                    format!(
                        "Desktop entry {} was not found on {machine_name}. Refresh the app list and try again.",
                        target.app_id
                    ),
                )),
            };
        };
        let token = match platform.token() {
            Ok(token) => token,
            Err(error) => {
                return SessionEnd::Closed {
                    failure: Some(Failure::new(
                        LAUNCH_STAGE,
                        format!("Could not create a launch token: {error}"),
                    )),
                };
            }
        };
        let watch = match remote::watch_endpoint(
            platform.as_ref(),
            endpoint,
            &token,
            &app,
            options.display,
        ) {
            Ok(watch) => watch,
            Err(error) => {
                return SessionEnd::Closed {
                    failure: Some(Failure::new(
                        LAUNCH_STAGE,
                        format!("Could not open {} on {machine_name}: {error}", app.name),
                    )),
                };
            }
        };
        self.serve(platform, options, sink, control, watch, &token, &app)
    }

    #[allow(clippy::too_many_arguments)]
    fn serve(
        &mut self,
        platform: &Arc<dyn Platform>,
        options: &DirectOptions,
        sink: &EventSink,
        control: &mpsc::Receiver<BackendControl>,
        watch: Watch,
        token: &str,
        app: &App,
    ) -> SessionEnd {
        let stream = options.stream;
        let endpoint = &options.target.endpoint;
        let machine_name = &endpoint.machine.name;
        let mut watch = Some(watch);
        loop {
            // Process every queued control command before polling streams so
            // detach and viewport updates are ordered with host actions.
            loop {
                match control.try_recv() {
                    Ok(command) => {
                        if self.apply_control(stream, command) {
                            return SessionEnd::Detached;
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return SessionEnd::Detached,
                }
            }

            // Poll the watch for newly discovered windows.
            if let Some(active_watch) = &watch {
                if let Err(failure) =
                    self.drain_windows(platform, options, sink, token, app, active_watch)
                {
                    return SessionEnd::Closed {
                        failure: Some(failure),
                    };
                }
                let completion = active_watch.task.poll();
                if completion.is_some() {
                    if let Err(failure) =
                        self.drain_windows(platform, options, sink, token, app, active_watch)
                    {
                        return SessionEnd::Closed {
                            failure: Some(failure),
                        };
                    }
                    watch = None;
                    match completion {
                        Some(Ok(())) => {
                            if !self.had_window {
                                return SessionEnd::Closed {
                                    failure: Some(Failure::new(
                                        LAUNCH_STAGE,
                                        format!(
                                            "No capturable windows opened for {}. The app may be using native Wayland or an existing instance without a capturable window.",
                                            app.name
                                        ),
                                    )),
                                };
                            }
                        }
                        Some(Err(error)) => {
                            let stage = if self.had_window {
                                STREAM_STAGE
                            } else {
                                LAUNCH_STAGE
                            };
                            let action = if self.had_window {
                                "Lost connection to"
                            } else {
                                "Could not open"
                            };
                            return SessionEnd::Closed {
                                failure: Some(Failure::new(
                                    stage,
                                    format!("{action} {} on {machine_name}: {error}", app.name),
                                )),
                            };
                        }
                        None => {}
                    }
                }
            }

            // Poll every window stream and apply the latest viewport to the
            // shared resize-settle logic.
            if let Err(failure) = self.poll_windows(sink, app, machine_name) {
                return SessionEnd::Closed {
                    failure: Some(failure),
                };
            }

            if watch.is_none() && self.windows.is_empty() {
                return SessionEnd::Closed { failure: None };
            }

            match control.recv_timeout(options.poll_interval) {
                Ok(command) => {
                    if self.apply_control(stream, command) {
                        return SessionEnd::Detached;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return SessionEnd::Detached,
            }
        }
    }

    /// Returns `true` when the backend should stop without emitting events.
    fn apply_control(&mut self, stream: StreamId, control: BackendControl) -> bool {
        match control {
            BackendControl::Shutdown => true,
            BackendControl::Command(StreamCommand::DetachStream { stream: target }) => {
                target == stream
            }
            BackendControl::Command(StreamCommand::DetachWindow {
                stream: target,
                window,
            }) => {
                if target == stream
                    && let Some(runtime) = self.windows.remove(&window)
                {
                    runtime.stream.request_close();
                    runtime.stream.detach();
                }
                false
            }
            BackendControl::Command(StreamCommand::SyncViewport {
                stream: target,
                window,
                size,
                live_resize,
            }) => {
                if target == stream
                    && let Some(runtime) = self.windows.get_mut(&window)
                {
                    runtime.viewport = (f64::from(size.width), f64::from(size.height));
                    runtime.live_resize = live_resize;
                }
                false
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn drain_windows(
        &mut self,
        platform: &Arc<dyn Platform>,
        options: &DirectOptions,
        sink: &EventSink,
        token: &str,
        app: &App,
        watch: &Watch,
    ) -> Result<(), Failure> {
        while let Ok(xid) = watch.windows.try_recv() {
            if self.windows.values().any(|window| window.xid == xid) {
                continue;
            }
            if self.windows.len() >= MAX_WINDOW_STREAMS {
                // Mirror the macOS viewer cap: keep existing windows running,
                // refuse extra window streams and report the limit once.
                if !self.limit_reported {
                    self.limit_reported = true;
                    sink.send(StreamEvent::Error {
                        stream: options.stream,
                        stage: LAUNCH_STAGE.to_owned(),
                        message: WINDOW_LIMIT_MESSAGE.to_owned(),
                    });
                }
                continue;
            }
            let runtime = remote::stream_endpoint(
                platform.as_ref(),
                &options.target.endpoint,
                token,
                xid,
                app,
            )
            .map_err(|error| {
                Failure::new(
                    STREAM_STAGE,
                    format!(
                        "Could not attach to window {xid} of {} on {}: {error}",
                        app.name, options.target.endpoint.machine.name
                    ),
                )
            })?;
            self.next_window = self.next_window.saturating_add(1);
            let window = WindowId::new((options.stream.0 << 32) | self.next_window);
            let title = options.target.display_name();
            self.windows.insert(
                window,
                WindowRuntime {
                    xid,
                    stream: runtime,
                    viewport: (0.0, 0.0),
                    live_resize: false,
                    mapped: true,
                    title: Some(title.clone()),
                },
            );
            self.had_window = true;
            sink.send(StreamEvent::WindowCreated {
                stream: options.stream,
                window,
                title,
                mapped: true,
            });
        }
        Ok(())
    }

    fn poll_windows(
        &mut self,
        sink: &EventSink,
        app: &App,
        machine_name: &str,
    ) -> Result<(), Failure> {
        let ids: Vec<WindowId> = self.windows.keys().copied().collect();
        for window in ids {
            let (destroyed, events) = {
                let Some(runtime) = self.windows.get_mut(&window) else {
                    continue;
                };
                match runtime.stream.poll() {
                    Err(error) => {
                        return Err(Failure::new(
                            STREAM_STAGE,
                            format!("Lost connection to {} on {machine_name}: {error}", app.name),
                        ));
                    }
                    Ok(None) => (true, Vec::new()),
                    Ok(Some(update)) => {
                        let mut events = Vec::new();
                        if let Some(title) = update.title
                            && runtime.title.as_deref() != Some(title.as_str())
                        {
                            runtime.title = Some(title.clone());
                            events.push(StreamEvent::TitleChanged { window, title });
                        }
                        if update.hidden && runtime.mapped {
                            runtime.mapped = false;
                            events.push(StreamEvent::Mapped {
                                window,
                                mapped: false,
                            });
                        }
                        if let Some((width, height, rgba)) = update.frame {
                            let frame = Frame::new(width, height, rgba)
                                .map_err(|error| Failure::new(STREAM_STAGE, format!("{error}")))?;
                            runtime.mapped = true;
                            events.push(StreamEvent::Frame { window, frame });
                        }
                        runtime
                            .stream
                            .sync_controls(runtime.viewport, runtime.live_resize);
                        (false, events)
                    }
                }
            };
            if destroyed {
                // Clean stream end means the remote guest destroyed the
                // window (detach removes the runtime before polling).
                self.windows.remove(&window);
                sink.send(StreamEvent::WindowDestroyed { window });
            } else {
                for event in events {
                    sink.send(event);
                }
            }
        }
        Ok(())
    }
}

fn wait_task<T: Send + 'static>(
    task: Task<T>,
    control: &mpsc::Receiver<BackendControl>,
    options: &DirectOptions,
) -> WaitOutcome<T> {
    let deadline = Instant::now() + options.launch_timeout;
    loop {
        if let Some(result) = task.poll() {
            return WaitOutcome::Completed(result);
        }
        let now = Instant::now();
        if now >= deadline {
            return WaitOutcome::TimedOut;
        }
        let wait = options
            .poll_interval
            .min(deadline.saturating_duration_since(now));
        match control.recv_timeout(wait) {
            Ok(BackendControl::Shutdown)
            | Ok(BackendControl::Command(StreamCommand::DetachStream { .. })) => {
                return WaitOutcome::Cancelled;
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return WaitOutcome::Cancelled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::ViewerAction;

    struct FailingBackend;

    impl StreamBackend for FailingBackend {
        fn start(&mut self, _context: BackendContext) -> Result<(), String> {
            Err("simulated backend thread start failure".into())
        }

        fn command(&mut self, _command: StreamCommand) {}

        fn shutdown(&mut self) {}
    }

    #[test]
    fn failed_backend_start_rolls_back_pending_stream() {
        let mut model = ViewerModel::new();
        let stream = StreamId::new(1);
        let (sink, _receiver) = EventSink::channel();
        let mut backend = FailingBackend;
        let error =
            start_registered_backend(&mut model, &mut backend, stream, BackendContext::new(sink))
                .expect_err("start must fail");
        assert!(error.contains("thread start failure"));
        assert_eq!(model.pending_stream_count(), 0);
        assert_eq!(model.active_stream_count(), 0);
        assert_eq!(model.window_count(), 0);
        assert!(!launch_is_duplicate(&model, 0));
        assert_eq!(model.settle(), vec![ViewerAction::Exit]);
        assert!(model.is_finished());
    }
}
