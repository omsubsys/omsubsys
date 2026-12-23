//! Win32 viewer host and UI message loop.
//!
//! Backends publish events through `EventSink`. A private thread message wakes the UI.

pub mod clipboard;
pub mod control;
pub mod dpi;
mod icon;
pub mod job;
pub mod placement;
pub mod renderer;
pub mod taskbar;
mod window;

use crate::backend::{
    DirectBackend, DirectOptions, LaunchTarget, resolve_launch_target, start_registered_backend,
};
use crate::cli::RunOptions;
use crate::clipboard::ClipboardState;
use crate::control::{
    ControlBackend, ControlError, ControlState, ErrorCode, ErrorReport, LifecycleEvent, Reply,
    Request, ViewerStatus, select_reopen_target,
};
use crate::lifecycle::{StreamEvent, StreamId, ViewerAction, ViewerModel, WindowId};
use crate::stream::{
    BackendContext, ChildProcessOwner, EventSink, StreamBackend, StreamCommand, SyntheticBackend,
    SyntheticOptions,
};
use crate::taskbar::ViewerIdentity;
use control::{ControlNotifier, ControlServer};
use job::JobGuard;
use omsubsys_core::Platform;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    COINIT, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, GetMessageW, MSG, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, TranslateMessage, WM_APP,
};

const WAKE_MESSAGE: u32 = WM_APP + 1;

/// One control request forwarded from the pipe server thread to the UI thread.
struct HostControlEvent {
    request: Request,
    reply: Sender<Result<Reply, ControlError>>,
}

struct HostControlBackend {
    events: Sender<HostControlEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl ControlBackend for HostControlBackend {
    fn handle_request(&self, request: Request) -> Result<Reply, ControlError> {
        let (reply, response) = mpsc::channel();
        self.events
            .send(HostControlEvent { request, reply })
            .map_err(|_| ControlError::Io("viewer UI is not available".into()))?;
        (self.wake)();
        response
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| ControlError::Timeout)?
    }
}

/// Shared UI-thread state referenced by the message loop and each window.
pub(crate) struct HostInner {
    pub(crate) model: ViewerModel,
    windows: HashMap<WindowId, HWND>,
    backends: HashMap<StreamId, Box<dyn StreamBackend>>,
    events: Receiver<StreamEvent>,
    event_sink: EventSink,
    control_events: Receiver<HostControlEvent>,
    control: Option<ControlServer>,
    control_notifier: Option<ControlNotifier>,
    control_state: ControlState,
    identity: Option<ViewerIdentity>,
    taskbar: Option<taskbar::TaskbarHost>,
    job: Option<JobGuard>,
    launch_platform: Option<Arc<dyn Platform>>,
    launch_target: Option<LaunchTarget>,
    pub(crate) clipboard: ClipboardState,
    focused_window: Option<WindowId>,
    next_stream_id: u64,
    finished: bool,
}

impl HostInner {
    fn allocate_stream_id(&mut self) -> StreamId {
        self.next_stream_id = self.next_stream_id.saturating_add(1);
        StreamId::new(self.next_stream_id)
    }

    fn record_error(&mut self, report: ErrorReport) {
        self.control_state
            .apply(LifecycleEvent::ErrorReported(report.clone()));
        if let Some(notifier) = &self.control_notifier {
            notifier.error_reported(report);
        }
    }
}

impl HostInner {
    pub(crate) fn is_finished(&self) -> bool {
        self.finished
    }

    /// Removes `hwnd` from the live-window map; returns whether it was there.
    pub(crate) fn remove_host_window(&mut self, id: WindowId, hwnd: HWND) -> bool {
        if self.windows.get(&id) == Some(&hwnd) {
            self.windows.remove(&id);
            if self.focused_window == Some(id) {
                self.focused_window = None;
            }
            true
        } else {
            false
        }
    }
}

type HostRef = Rc<RefCell<HostInner>>;

struct ComGuard {
    uninitialize: bool,
}

impl ComGuard {
    fn init() -> Self {
        // SAFETY: No reserved pointer; COM apartment is initialized on this
        // UI thread before Direct2D is used. S_OK (and S_FALSE) must be
        // balanced with CoUninitialize; RPC_E_CHANGED_MODE must not.
        let result = unsafe {
            CoInitializeEx(
                None,
                COINIT(COINIT_APARTMENTTHREADED.0 | COINIT_DISABLE_OLE1DDE.0),
            )
        };
        Self {
            uninitialize: result.is_ok(),
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninitialize {
            // SAFETY: Balances the successful CoInitializeEx in `init`.
            unsafe { CoUninitialize() };
        }
    }
}

/// Creates the job, configures the DPI awareness, starts configured backends
/// and runs the Win32 message loop until no streams or windows remain.
///
/// With no streams configured this returns `Ok(())` without creating a
/// window. Any error leaves the job closed so child processes are terminated.
pub fn run(options: &RunOptions) -> Result<(), String> {
    let _dpi_aware_v2 = dpi::enable_per_monitor_v2();
    let _com = ComGuard::init();

    // Create this thread's message queue before any backend can post to it.
    // SAFETY: PM_NOREMOVE with a valid local MSG only initialises the queue.
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
    let thread_id = unsafe { GetCurrentThreadId() };
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        // SAFETY: Posting to our own UI thread is safe from any thread; the
        // queue exists and the thread id stays valid while the loop runs.
        let _ = unsafe { PostThreadMessageW(thread_id, WAKE_MESSAGE, WPARAM(0), LPARAM(0)) };
    });
    let sink_wake = Arc::clone(&wake);
    let (sender, receiver) = mpsc::channel();
    let sink = EventSink::new(sender, move || sink_wake());

    let job = JobGuard::create()?;
    let child_owner: Arc<dyn ChildProcessOwner> = Arc::new(job.handle());
    let mut model = ViewerModel::new();
    let mut synthetic_config: Option<SyntheticOptions> = None;

    if options.synthetic {
        let stream = StreamId::new(1);
        model.expect_stream(stream);
        synthetic_config = Some(SyntheticOptions {
            stream,
            windows: options.synthetic_windows,
            frames: options.synthetic_frames,
            frame_size: options.frame_size,
            interval: RunOptions::SYNTHETIC_INTERVAL,
            hide_cycle: options.hide_cycle,
        });
    }

    let effective_identity = match &options.identity {
        Some(identity) => Some(identity.clone()),
        None if options.synthetic => Some(
            ViewerIdentity::new("local", "synthetic", Some("Synthetic Viewer".into()))
                .map_err(|error| format!("invalid synthetic identity: {error}"))?,
        ),
        None => None,
    };
    let taskbar = match &effective_identity {
        Some(identity) => {
            let executable = std::env::current_exe()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|_| "omsubsys-viewer.exe".into());
            Some(taskbar::TaskbarHost::prepare(identity, &executable)?)
        }
        None => None,
    };
    let (control_events_sender, control_events) = mpsc::channel();

    let host: HostRef = Rc::new(RefCell::new(HostInner {
        model,
        windows: HashMap::new(),
        backends: HashMap::new(),
        events: receiver,
        event_sink: sink.clone(),
        control_events,
        control: None,
        control_notifier: None,
        control_state: ControlState::new(),
        identity: effective_identity.clone(),
        taskbar,
        job: Some(job),
        launch_platform: None,
        launch_target: None,
        clipboard: ClipboardState::new(),
        focused_window: None,
        next_stream_id: 0,
        finished: false,
    }));

    if let Some(identity) = effective_identity {
        let backend = Arc::new(HostControlBackend {
            events: control_events_sender,
            wake: Arc::clone(&wake),
        });
        match ControlServer::start(identity, backend) {
            Ok(server) => {
                let notifier = server.notifier();
                let mut inner = host.borrow_mut();
                inner.control_notifier = Some(notifier);
                inner.control = Some(server);
            }
            Err(ControlError::AlreadyRunning { .. }) => {
                teardown(&host);
                return Ok(());
            }
            Err(error) => {
                teardown(&host);
                return Err(format!("failed to start control channel: {error}"));
            }
        }
    }

    // Start backends only after this process owns the single-instance control
    // endpoint so a duplicate launch exits before spawning remote children.
    if let Some(synthetic_options) = synthetic_config {
        let stream = synthetic_options.stream;
        let mut backend = SyntheticBackend::new(synthetic_options);
        if let Err(error) = backend.start(BackendContext::with_children(
            sink.clone(),
            child_owner.clone(),
        )) {
            teardown(&host);
            return Err(error);
        }
        host.borrow_mut().backends.insert(stream, Box::new(backend));
    } else if let Some(identity) = host.borrow().identity.clone() {
        let platform: Arc<dyn Platform> = match omsubsys_windows_ssh::WindowsSshPlatform::new() {
            Ok(platform) => Arc::new(platform),
            Err(error) => {
                let message = format!("Could not prepare Windows SSH access: {error}");
                report_sync_launch_failure(&host, &message);
                teardown(&host);
                return Err(message);
            }
        };
        match resolve_launch_target(
            platform.as_ref(),
            &identity.machine_identity,
            &identity.app_id,
            identity.app_name.as_deref(),
            options.host.as_deref(),
            None,
        ) {
            Ok(target) => {
                let mut inner = host.borrow_mut();
                inner.launch_platform = Some(platform);
                inner.launch_target = Some(target);
                if let Err(error) = start_direct_backend(&mut inner) {
                    drop(inner);
                    report_sync_launch_failure(&host, &error);
                    teardown(&host);
                    return Err(error);
                }
                inner
                    .control_state
                    .apply(LifecycleEvent::LaunchRequested { viewer_pid: None });
                inner.control_state.apply(LifecycleEvent::Opened {
                    viewer_pid: std::process::id(),
                });
            }
            Err(error) => {
                let message = format!("Could not launch {}: {error}", identity.app_id);
                report_sync_launch_failure(&host, &message);
                teardown(&host);
                return Err(message);
            }
        }
    }

    // Settle start-up. With no streams or pending backends this emits Exit
    // and tears down immediately, exiting cleanly without opening a window.
    let settle_actions = host.borrow_mut().model.settle();
    execute_actions(&host, settle_actions);
    if host.borrow().is_finished() {
        return Ok(());
    }

    if let Err(error) = window::register_class() {
        teardown(&host);
        return Err(error);
    }

    let mut loop_error: Option<String> = None;
    loop {
        drain_events(&host);
        drain_control_events(&host);
        if host.borrow().is_finished() {
            break;
        }
        let mut msg = MSG::default();
        // SAFETY: Standard GetMessage loop on this thread's queue.
        let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if result.0 == 0 {
            // WM_QUIT
            break;
        }
        if result.0 < 0 {
            loop_error = Some(format!(
                "GetMessageW failed: {}",
                windows::core::Error::from_thread()
            ));
            break;
        }
        if msg.hwnd.0.is_null() {
            if msg.message == WAKE_MESSAGE {
                drain_events(&host);
                drain_control_events(&host);
            }
            continue;
        }
        // SAFETY: msg was filled by GetMessageW and targets one of our
        // windows on this UI thread.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    teardown(&host);
    match loop_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn report_sync_launch_failure(host: &HostRef, message: &str) {
    let report = ErrorReport::sanitized("launch", message);
    let mut inner = host.borrow_mut();
    inner.record_error(report);
}

fn start_direct_backend(inner: &mut HostInner) -> Result<StreamId, String> {
    let platform = inner
        .launch_platform
        .clone()
        .ok_or_else(|| "launch target is not configured".to_owned())?;
    let target = inner
        .launch_target
        .clone()
        .ok_or_else(|| "launch target is not configured".to_owned())?;
    let stream = inner.allocate_stream_id();
    let mut backend = DirectBackend::new(platform, DirectOptions::new(stream, target));
    start_registered_backend(
        &mut inner.model,
        &mut backend,
        stream,
        BackendContext::new(inner.event_sink.clone()),
    )?;
    inner.backends.insert(stream, Box::new(backend));
    Ok(stream)
}

fn drain_events(host: &HostRef) {
    loop {
        let batch: Vec<StreamEvent> = {
            let inner = host.borrow();
            inner.events.try_iter().collect()
        };
        if batch.is_empty() {
            return;
        }
        let mut actions = Vec::new();
        {
            let mut inner = host.borrow_mut();
            if inner.finished {
                return;
            }
            for event in batch {
                actions.extend(inner.model.handle(event));
            }
        }
        execute_actions(host, actions);
        if host.borrow().is_finished() {
            return;
        }
    }
}

fn drain_control_events(host: &HostRef) {
    loop {
        let event = {
            let inner = host.borrow();
            if inner.finished {
                return;
            }
            match inner.control_events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return,
            }
        };
        let response = handle_control_event(host, event.request);
        let _ = event.reply.send(response);
        if host.borrow().is_finished() {
            return;
        }
    }
}

fn handle_control_event(host: &HostRef, request: Request) -> Result<Reply, ControlError> {
    match request {
        Request::Subscribe => Err(ControlError::Protocol(
            "subscribe is handled by the control server".into(),
        )),
        Request::Ping => {
            let inner = host.borrow();
            let (machine_identity, app_id) = match &inner.identity {
                Some(identity) => (identity.machine_identity.clone(), identity.app_id.clone()),
                None => (String::new(), String::new()),
            };
            Ok(Reply::Status(ViewerStatus {
                viewer_pid: std::process::id(),
                machine_identity,
                app_id,
                windows: inner.model.window_count() as u32,
                streams: inner.model.active_stream_count() as u32,
                errors: inner.control_state.error_count(),
                close_detaches: inner.control_state.close_detach_count(),
            }))
        }
        Request::Launch {
            machine_identity,
            app_id,
            app_name: _,
        } => {
            let mut inner = host.borrow_mut();
            let matches = inner
                .identity
                .as_ref()
                .is_some_and(|identity| identity.matches(&machine_identity, &app_id));
            if !matches {
                return Err(ControlError::ServerError {
                    code: crate::control::ErrorCode::NotFound,
                    message: "launch request is for a different application".into(),
                });
            }
            let windows = inner.model.window_count() as u32;
            let duplicate = crate::backend::launch_is_duplicate(&inner.model, inner.backends.len());
            if duplicate {
                inner.control_state.apply(LifecycleEvent::LaunchRequested {
                    viewer_pid: Some(std::process::id()),
                });
                inner.control_state.record_duplicate_launch();
                let target = inner
                    .model
                    .windows()
                    .next()
                    .and_then(|(id, _)| inner.windows.get(&id).copied());
                drop(inner);
                if let Some(hwnd) = target {
                    taskbar::restore_window(hwnd);
                }
            } else {
                inner
                    .control_state
                    .apply(LifecycleEvent::LaunchRequested { viewer_pid: None });
                let launch = if inner.launch_target.is_some() && inner.launch_platform.is_some() {
                    start_direct_backend(&mut inner)
                } else {
                    Err(
                        "This viewer has no launch target. Start a new viewer for the app."
                            .to_owned(),
                    )
                };
                let mut launch_error = None;
                let settle_actions = match launch {
                    Ok(_) => {
                        inner.control_state.apply(LifecycleEvent::Opened {
                            viewer_pid: std::process::id(),
                        });
                        Vec::new()
                    }
                    Err(message) => {
                        let report = ErrorReport::sanitized("launch", &message);
                        inner.record_error(report.clone());
                        launch_error = Some(report.message);
                        inner.model.settle()
                    }
                };
                drop(inner);
                if !settle_actions.is_empty() {
                    execute_actions(host, settle_actions);
                }
                if let Some(message) = launch_error {
                    return Err(ControlError::ServerError {
                        code: ErrorCode::LaunchFailed,
                        message,
                    });
                }
            }
            Ok(Reply::LaunchAccepted {
                viewer_pid: std::process::id(),
                duplicate,
                windows,
            })
        }
        Request::Reopen { window } => {
            let (target, count) = {
                let inner = host.borrow();
                let available: Vec<u64> = inner.model.windows().map(|(id, _)| id.0).collect();
                let target_id = select_reopen_target(window, &available);
                let hwnd = target_id.and_then(|id| inner.windows.get(&WindowId(id)).copied());
                (hwnd, inner.model.window_count() as u32)
            };
            if window.is_some() && target.is_none() {
                return Err(ControlError::ServerError {
                    code: crate::control::ErrorCode::NotFound,
                    message: "requested window is not open".into(),
                });
            }
            let restored = target.is_some();
            if let Some(hwnd) = target {
                taskbar::restore_window(hwnd);
            }
            if restored {
                let mut inner = host.borrow_mut();
                inner.control_state.apply(LifecycleEvent::Reopened {
                    windows: count,
                    restored,
                });
            }
            Ok(Reply::Reopened {
                windows: count,
                restored,
            })
        }
        Request::CloseDetach { window } => {
            let target = {
                let inner = host.borrow();
                let available: Vec<u64> = inner.model.windows().map(|(id, _)| id.0).collect();
                select_reopen_target(window, &available)
            };
            let Some(target) = target else {
                return Err(ControlError::ServerError {
                    code: crate::control::ErrorCode::NotFound,
                    message: "no matching window to close".into(),
                });
            };
            let actions = {
                let mut inner = host.borrow_mut();
                if inner.finished {
                    return Err(ControlError::ServerError {
                        code: crate::control::ErrorCode::Internal,
                        message: "viewer is shutting down".into(),
                    });
                }
                inner.model.close_window(WindowId(target))
            };
            execute_actions(host, actions);
            Ok(Reply::CloseDetached {
                window: Some(target),
            })
        }
        Request::ReportError(report) => {
            report.validate().map_err(ControlError::Protocol)?;
            host.borrow_mut().record_error(report);
            Ok(Reply::ErrorReported)
        }
    }
}

pub(crate) fn execute_actions(host: &HostRef, actions: Vec<ViewerAction>) {
    for action in actions {
        if host.borrow().is_finished() {
            return;
        }
        match action {
            ViewerAction::CreateWindow {
                window: id,
                title,
                mapped,
            } => {
                if host.borrow().windows.contains_key(&id) {
                    continue;
                }
                let taskbar = {
                    let inner = host.borrow();
                    let taskbar = inner.taskbar.clone();
                    let title = taskbar
                        .as_ref()
                        .map(|taskbar| taskbar.title_for(&title))
                        .unwrap_or(title);
                    (taskbar, title)
                };
                let (taskbar, title) = taskbar;
                match window::create_host_window(host.clone(), id, &title, taskbar.as_ref()) {
                    Ok(hwnd) => {
                        host.borrow_mut().windows.insert(id, hwnd);
                        if mapped {
                            window::show(hwnd, true);
                        }
                    }
                    Err(_) => {
                        // Creation failed: forget the window in the model so
                        // it cannot keep the viewer alive forever.
                        let follow_up = {
                            let mut inner = host.borrow_mut();
                            inner
                                .model
                                .handle(StreamEvent::WindowDestroyed { window: id })
                        };
                        execute_actions(host, follow_up);
                    }
                }
            }
            ViewerAction::SetTitle { window: id, title } => {
                let resolved = host
                    .borrow()
                    .taskbar
                    .as_ref()
                    .map(|taskbar| taskbar.title_for(&title))
                    .unwrap_or(title);
                let hwnd = host.borrow().windows.get(&id).copied();
                if let Some(hwnd) = hwnd {
                    window::set_title(hwnd, &resolved);
                }
            }
            ViewerAction::PresentFrame { window: id } => {
                let present = {
                    let inner = host.borrow();
                    let hwnd = inner.windows.get(&id).copied();
                    let frame = inner
                        .model
                        .window(id)
                        .and_then(|window| window.latest_frame().cloned());
                    let sequence = inner
                        .model
                        .window(id)
                        .map(|window| window.frame_sequence())
                        .unwrap_or(0);
                    (hwnd, frame, sequence)
                };
                if let (Some(hwnd), Some(frame), sequence) = present {
                    window::present_frame(hwnd, id, frame, sequence);
                }
            }
            ViewerAction::ShowWindow { window: id } => {
                let hwnd = host.borrow().windows.get(&id).copied();
                if let Some(hwnd) = hwnd {
                    window::show(hwnd, true);
                }
            }
            ViewerAction::HideWindow { window: id } => {
                let hwnd = host.borrow().windows.get(&id).copied();
                if let Some(hwnd) = hwnd {
                    window::show(hwnd, false);
                }
            }
            ViewerAction::DestroyWindow { window: id } => {
                let hwnd = {
                    let mut inner = host.borrow_mut();
                    let hwnd = inner.windows.remove(&id);
                    if inner.focused_window == Some(id) {
                        inner.focused_window = None;
                    }
                    hwnd
                };
                if let Some(hwnd) = hwnd {
                    // SAFETY: `hwnd` is one of our live windows; WM_DESTROY
                    // sees the id absent from the map and does not re-enter
                    // the model.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
            ViewerAction::ReleaseStream { stream } => {
                let backend = host.borrow_mut().backends.remove(&stream);
                if let Some(mut backend) = backend {
                    backend.shutdown();
                }
            }
            ViewerAction::DetachWindow { stream, window: id } => {
                // Take the backend out of the map while calling into it so a
                // re-entrant event cannot observe the map borrowed.
                let mut backend = host.borrow_mut().backends.remove(&stream);
                if let Some(backend_ref) = backend.as_mut() {
                    backend_ref.command(StreamCommand::DetachWindow { stream, window: id });
                }
                if let Some(notifier) = host.borrow().control_notifier.clone() {
                    notifier.close_detached(Some(id.0));
                }
                let finished = {
                    let mut inner = host.borrow_mut();
                    if inner.finished {
                        true
                    } else {
                        if let Some(backend_ref) = backend.take() {
                            inner.backends.insert(stream, backend_ref);
                        }
                        false
                    }
                };
                if finished && let Some(mut backend_ref) = backend {
                    backend_ref.shutdown();
                }
            }
            ViewerAction::DetachStream { stream } => {
                let backend = host.borrow_mut().backends.remove(&stream);
                if let Some(mut backend) = backend {
                    backend.command(StreamCommand::DetachStream { stream });
                    backend.shutdown();
                }
            }
            ViewerAction::ReportError { stage, message } => {
                let report = ErrorReport::sanitized(&stage, &message);
                host.borrow_mut().record_error(report);
            }
            ViewerAction::ReceiveClipboard { text } => {
                host.borrow_mut().clipboard.receive_remote(text);
            }
            ViewerAction::Exit => {
                teardown(host);
                return;
            }
        }
    }
}

/// Destroys all host windows, stops backends and closes the job. Idempotent.
pub(crate) fn teardown(host: &HostRef) {
    let (hwnds, mut backends, job, control) = {
        let mut inner = host.borrow_mut();
        inner.finished = true;
        inner.focused_window = None;
        let hwnds: Vec<HWND> = inner.windows.drain().map(|(_, hwnd)| hwnd).collect();
        let backends: Vec<Box<dyn StreamBackend>> =
            inner.backends.drain().map(|(_, backend)| backend).collect();
        let job = inner.job.take();
        let control = inner.control.take();
        inner.control_notifier = None;
        (hwnds, backends, job, control)
    };

    for hwnd in hwnds {
        // SAFETY: `hwnd` was a live viewer window, removed from the map
        // before destruction so WM_DESTROY will not re-enter the model.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    for backend in backends.iter_mut() {
        backend.shutdown();
    }
    if let Some(control) = control {
        control.shutdown();
    }
    if let Some(mut job) = job {
        let _ = job.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Request;
    use crate::lifecycle::{StreamEvent, WindowId};

    fn test_host(model: ViewerModel, identity: Option<ViewerIdentity>) -> HostRef {
        let (sender, receiver) = mpsc::channel();
        let (control_sender, control_events) = mpsc::channel();
        let _ = control_sender;
        let sink = EventSink::new(sender, || {});
        Rc::new(RefCell::new(HostInner {
            model,
            windows: HashMap::new(),
            backends: HashMap::new(),
            events: receiver,
            event_sink: sink,
            control_events,
            control: None,
            control_notifier: None,
            control_state: ControlState::new(),
            identity,
            taskbar: None,
            job: None,
            launch_platform: None,
            launch_target: None,
            clipboard: ClipboardState::new(),
            focused_window: None,
            next_stream_id: 0,
            finished: false,
        }))
    }

    #[test]
    fn default_options_have_no_synthetic_stream() {
        assert!(!RunOptions::default().synthetic);
        assert_eq!(
            crate::geometry::PixelSize::new(640, 360),
            RunOptions::default().frame_size
        );
    }

    #[test]
    fn control_launch_duplicate_restores_existing_owner_without_new_backend() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));
        model.handle(StreamEvent::WindowCreated {
            stream: StreamId::new(1),
            window: WindowId::new(10),
            title: "Owner".into(),
            mapped: true,
        });
        let identity =
            ViewerIdentity::new("studio", "paint.desktop", Some("Paint".into())).unwrap();
        let host = test_host(model, Some(identity));
        let reply = handle_control_event(
            &host,
            Request::Launch {
                machine_identity: "studio".into(),
                app_id: "paint.desktop".into(),
                app_name: Some("Paint".into()),
            },
        )
        .expect("duplicate launch accepted");
        assert!(matches!(
            reply,
            Reply::LaunchAccepted {
                duplicate: true,
                windows: 1,
                ..
            }
        ));
        let inner = host.borrow();
        assert_eq!(inner.control_state.launch_duplicates(), 1);
        assert_eq!(inner.model.window_count(), 1);
        assert_eq!(inner.model.pending_stream_count(), 0);
        assert!(inner.backends.is_empty());
        assert_eq!(inner.next_stream_id, 0);
    }

    #[test]
    fn control_launch_without_target_reports_error_and_does_not_stay_alive() {
        let identity =
            ViewerIdentity::new("studio", "paint.desktop", Some("Paint".into())).unwrap();
        let host = test_host(ViewerModel::new(), Some(identity));
        let error = handle_control_event(
            &host,
            Request::Launch {
                machine_identity: "studio".into(),
                app_id: "paint.desktop".into(),
                app_name: Some("Paint".into()),
            },
        )
        .expect_err("launch must fail without a target");
        assert!(matches!(
            error,
            ControlError::ServerError {
                code: ErrorCode::LaunchFailed,
                ..
            }
        ));
        let inner = host.borrow();
        assert_eq!(inner.model.pending_stream_count(), 0);
        assert_eq!(inner.model.active_stream_count(), 0);
        assert_eq!(inner.model.window_count(), 0);
        assert!(inner.finished);
        assert_eq!(inner.control_state.error_count(), 1);
    }

    #[test]
    fn control_report_error_uses_error_reporting_path() {
        let host = test_host(ViewerModel::new(), None);
        let reply = handle_control_event(
            &host,
            Request::ReportError(ErrorReport::sanitized("launch", "paint failed")),
        )
        .expect("report error accepted");
        assert_eq!(reply, Reply::ErrorReported);
        assert_eq!(host.borrow().control_state.error_count(), 1);
    }

    #[test]
    fn removing_or_destroying_focused_window_clears_focused_window() {
        let id = WindowId::new(10);
        let hwnd = HWND(std::ptr::null_mut());
        let host = test_host(ViewerModel::new(), None);
        {
            let mut inner = host.borrow_mut();
            inner.windows.insert(id, hwnd);
            inner.focused_window = Some(id);
            assert!(inner.remove_host_window(id, hwnd));
            assert_eq!(inner.focused_window, None);
            inner.windows.insert(id, hwnd);
            inner.focused_window = Some(id);
        }
        execute_actions(&host, vec![ViewerAction::DestroyWindow { window: id }]);
        assert_eq!(host.borrow().focused_window, None);
        assert!(!host.borrow().windows.contains_key(&id));
    }
}
