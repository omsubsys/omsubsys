//! Commands and events exchanged between the viewer and stream backends.
//!
//! On Windows, [`EventSink`] wakes the UI thread with `PostThreadMessageW`.

use crate::frame::synthetic_frame;
use crate::geometry::PixelSize;
use crate::job_model::ChildKind;
use crate::lifecycle::{StreamEvent, StreamId, WindowId};
use std::process::Child;
use std::sync::{
    Arc,
    mpsc::{self, Receiver, RecvTimeoutError, Sender},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Commands the host sends to a backend when the user detaches windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamCommand {
    /// Stop presenting this window and release window-specific remote state.
    DetachWindow { stream: StreamId, window: WindowId },
    /// Tear down the local connection to this stream without terminating the
    /// remote application.
    DetachStream { stream: StreamId },
    /// Offer the latest host client viewport for resize negotiation. Backends
    /// feed this to `WindowStream::sync_controls` so resize settling and input
    /// ordering stay in the shared core.
    SyncViewport {
        stream: StreamId,
        window: WindowId,
        size: PixelSize,
        live_resize: bool,
    },
    /// Offer local clipboard text to the guest app attached to `window`.
    /// Backends forward this through the core `WindowStream::send_clipboard`
    /// path (protocol capability and size checks stay in core).
    SendClipboard {
        stream: StreamId,
        window: WindowId,
        text: String,
    },
}

/// Wake hook combining an event channel with a UI-thread wakeup.
#[derive(Clone)]
pub struct EventSink {
    sender: Sender<StreamEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl EventSink {
    pub fn new<F>(sender: Sender<StreamEvent>, wake: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        Self {
            sender,
            wake: Arc::new(wake),
        }
    }

    /// Creates a channel with a no-op wake callback for tests and headless use.
    pub fn channel() -> (Self, Receiver<StreamEvent>) {
        let (sender, receiver) = mpsc::channel();
        (Self::new(sender, || {}), receiver)
    }

    /// Sends an event; drops it if the host has gone away, then wakes the UI.
    pub fn send(&self, event: StreamEvent) {
        let _ = self.sender.send(event);
        (self.wake)();
    }
}

/// Assigns backend-spawned child processes to the viewer's Job Object.
///
/// On Windows, assign every SSH or bridge child so it exits with the viewer.
pub trait ChildProcessOwner: Send + Sync {
    fn assign_child(&self, child: &Child, kind: ChildKind) -> Result<(), String>;
}

/// Arguments passed to `StreamBackend::start`.
#[derive(Clone)]
pub struct BackendContext {
    pub sink: EventSink,
    /// Present on Windows; the viewer's job accepts spawned children.
    pub children: Option<Arc<dyn ChildProcessOwner>>,
}

impl BackendContext {
    /// Context without a job owner, for tests and non-Windows use.
    pub fn new(sink: EventSink) -> Self {
        Self {
            sink,
            children: None,
        }
    }

    /// Context with a job owner for child-process assignment.
    pub fn with_children(sink: EventSink, children: Arc<dyn ChildProcessOwner>) -> Self {
        Self {
            sink,
            children: Some(children),
        }
    }
}

/// One remote app connection owned by a viewer.
///
/// Implementations may spawn child processes (SSH, bridge helpers) and worker
/// threads; on Windows those child processes must be assigned to the host's
/// `JobGuard` so a viewer crash or exit terminates them.
pub trait StreamBackend: Send {
    /// Starts producing events. Called once on the UI thread before the
    /// message loop begins.
    fn start(&mut self, context: BackendContext) -> Result<(), String>;

    /// Delivers a detach command from the user closing a window.
    fn command(&mut self, command: StreamCommand);

    /// Stops worker threads and closes the local connection. Must be
    /// idempotent and must not wait indefinitely on a remote process.
    fn shutdown(&mut self);
}

/// Options for the synthetic demo/test stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntheticOptions {
    pub stream: StreamId,
    pub windows: u32,
    pub frames: u32,
    pub frame_size: PixelSize,
    pub interval: Duration,
    /// Hide all windows around frame `frames / 3`, then map them again two
    /// frames later, exercising unmapped-window handling in the demo.
    pub hide_cycle: bool,
}

impl Default for SyntheticOptions {
    fn default() -> Self {
        Self {
            stream: StreamId::new(1),
            windows: 1,
            frames: 90,
            frame_size: PixelSize::new(640, 360),
            interval: Duration::from_millis(33),
            hide_cycle: false,
        }
    }
}

enum Control {
    Command(StreamCommand),
    Shutdown,
}

/// Deterministic synthetic stream used by `--synthetic` and host tests.
pub struct SyntheticBackend {
    options: SyntheticOptions,
    control: Option<Sender<Control>>,
    thread: Option<JoinHandle<()>>,
}

impl SyntheticBackend {
    pub fn new(options: SyntheticOptions) -> Self {
        Self {
            options,
            control: None,
            thread: None,
        }
    }

    pub fn synthetic_window_id(stream: StreamId, index: u32) -> WindowId {
        WindowId((stream.0 << 32) | u64::from(index + 1))
    }
}

impl StreamBackend for SyntheticBackend {
    fn start(&mut self, context: BackendContext) -> Result<(), String> {
        if self.thread.is_some() {
            return Err("synthetic backend already started".into());
        }
        u32::try_from(self.options.stream.0)
            .map_err(|_| "stream ID exceeds the window ID range")?;
        let (sender, receiver) = mpsc::channel();
        let options = self.options.clone();
        let sink = context.sink;
        let handle = thread::Builder::new()
            .name("omsubsys-synthetic-stream".into())
            .spawn(move || run_synthetic(options, sink, receiver))
            .map_err(|error| format!("failed to start synthetic stream: {error}"))?;
        self.control = Some(sender);
        self.thread = Some(handle);
        Ok(())
    }

    fn command(&mut self, command: StreamCommand) {
        if let Some(control) = &self.control {
            let _ = control.send(Control::Command(command));
        }
    }

    fn shutdown(&mut self) {
        if let Some(control) = self.control.take() {
            let _ = control.send(Control::Shutdown);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SyntheticBackend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ActiveWindow {
    id: WindowId,
}

fn run_synthetic(options: SyntheticOptions, sink: EventSink, control: Receiver<Control>) {
    let stream = options.stream;
    sink.send(StreamEvent::StreamAttached { stream });

    let count = options.windows.max(1);
    let mut active: Vec<ActiveWindow> = Vec::with_capacity(count as usize);
    for index in 0..count {
        let id = SyntheticBackend::synthetic_window_id(stream, index);
        let title = format!("Synthetic Window {}", index + 1);
        active.push(ActiveWindow { id });
        sink.send(StreamEvent::WindowCreated {
            stream,
            window: id,
            title,
            mapped: true,
        });
    }

    let hide_at = (options.hide_cycle && options.frames >= 4).then_some(options.frames / 3);
    let show_at = hide_at.map(|tick| tick.saturating_add(2));
    let mut hidden = false;

    for tick in 0..options.frames {
        if !wait_or_handle(&control, stream, &mut active, options.interval) {
            return;
        }
        if hidden_at_tick(hide_at, tick) {
            hidden = true;
            for window in &active {
                sink.send(StreamEvent::Mapped {
                    window: window.id,
                    mapped: false,
                });
            }
        } else if hidden && hidden_show_tick(show_at, tick) {
            hidden = false;
            for window in &active {
                sink.send(StreamEvent::Mapped {
                    window: window.id,
                    mapped: true,
                });
            }
        }

        if !hidden {
            for window in &active {
                sink.send(StreamEvent::Frame {
                    window: window.id,
                    frame: synthetic_frame(
                        options.frame_size.width,
                        options.frame_size.height,
                        tick,
                    ),
                });
            }
        }

        if tick == 5
            && let Some(first) = active.first()
        {
            sink.send(StreamEvent::TitleChanged {
                window: first.id,
                title: format!("Synthetic Window 1 - frame {}", tick + 1),
            });
        }
    }

    sink.send(StreamEvent::StreamClosed { stream });
}

fn hidden_at_tick(hide_at: Option<u32>, tick: u32) -> bool {
    hide_at.is_some_and(|hide_tick| tick == hide_tick)
}

fn hidden_show_tick(show_at: Option<u32>, tick: u32) -> bool {
    show_at.is_some_and(|show_tick| tick == show_tick)
}

/// Waits for the next frame interval while servicing detach/shutdown commands.
/// Returns `false` when the thread should stop.
fn wait_or_handle(
    control: &Receiver<Control>,
    stream: StreamId,
    active: &mut Vec<ActiveWindow>,
    interval: Duration,
) -> bool {
    let deadline = Instant::now() + interval;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return !active.is_empty();
        }
        let remaining = deadline - now;
        match control.recv_timeout(remaining) {
            Ok(Control::Shutdown) => return false,
            Ok(Control::Command(StreamCommand::DetachStream { stream: target }))
                if target == stream =>
            {
                return false;
            }
            Ok(Control::Command(StreamCommand::DetachWindow {
                stream: target,
                window,
            })) if target == stream => {
                active.retain(|entry| entry.id != window);
                if active.is_empty() {
                    return false;
                }
            }
            Ok(Control::Command(_)) => {}
            Err(RecvTimeoutError::Timeout) => return !active.is_empty(),
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::{ViewerAction, ViewerModel};

    fn collect_until_closed(receiver: &Receiver<StreamEvent>) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        loop {
            let event = receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("synthetic event");
            let closed = matches!(event, StreamEvent::StreamClosed { .. });
            events.push(event);
            if closed {
                break;
            }
        }
        events
    }

    #[test]
    fn synthetic_backend_drives_model_to_clean_exit() {
        let stream = StreamId::new(3);
        let (sink, receiver) = EventSink::channel();
        let mut backend = SyntheticBackend::new(SyntheticOptions {
            stream,
            windows: 2,
            frames: 7,
            frame_size: PixelSize::new(16, 9),
            interval: Duration::from_millis(1),
            hide_cycle: false,
        });
        backend.start(BackendContext::new(sink)).expect("starts");

        let events = collect_until_closed(&receiver);
        let mut model = ViewerModel::new();
        model.expect_stream(stream);
        assert_eq!(model.settle(), Vec::new());

        let mut actions = Vec::new();
        for event in events {
            actions.extend(model.handle(event));
        }
        assert!(model.is_finished());
        assert!(actions.contains(&ViewerAction::Exit));
        let created = actions
            .iter()
            .filter(|a| matches!(a, ViewerAction::CreateWindow { .. }))
            .count();
        assert_eq!(created, 2);
        let presented = actions
            .iter()
            .filter(|a| matches!(a, ViewerAction::PresentFrame { .. }))
            .count();
        assert_eq!(presented, 14);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, ViewerAction::SetTitle { .. }))
        );
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, ViewerAction::ReleaseStream { stream: s } if *s == stream))
        );

        // Thread has already sent StreamClosed; shutdown joins it cleanly.
        backend.shutdown();
    }

    #[test]
    fn synthetic_backend_hide_cycle_hides_then_shows_windows() {
        let stream = StreamId::new(1);
        let (sink, receiver) = EventSink::channel();
        let mut backend = SyntheticBackend::new(SyntheticOptions {
            stream,
            windows: 1,
            frames: 9,
            frame_size: PixelSize::new(8, 8),
            interval: Duration::from_millis(1),
            hide_cycle: true,
        });
        backend.start(BackendContext::new(sink)).expect("starts");
        let events = collect_until_closed(&receiver);

        let mut model = ViewerModel::new();
        model.expect_stream(stream);
        let mut actions = Vec::new();
        for event in events {
            actions.extend(model.handle(event));
        }
        let hide_index = actions
            .iter()
            .position(|a| matches!(a, ViewerAction::HideWindow { .. }))
            .expect("hide action");
        let show_index = actions
            .iter()
            .position(|a| matches!(a, ViewerAction::ShowWindow { .. }))
            .expect("show action");
        assert!(hide_index < show_index);
        // Frames are suppressed while hidden: frames 0,1,2, then show at 5
        // resumes frames 5..9 => 7 frames instead of 9.
        let frames = actions
            .iter()
            .filter(|a| matches!(a, ViewerAction::PresentFrame { .. }))
            .count();
        assert_eq!(frames, 7);
        assert!(actions.contains(&ViewerAction::Exit));
        backend.shutdown();
    }

    #[test]
    fn detach_stream_stops_synthetic_thread_promptly() {
        let (sink, receiver) = EventSink::channel();
        let mut backend = SyntheticBackend::new(SyntheticOptions {
            stream: StreamId::new(1),
            windows: 1,
            frames: 100_000,
            frame_size: PixelSize::new(4, 4),
            interval: Duration::from_millis(20),
            hide_cycle: false,
        });
        backend.start(BackendContext::new(sink)).expect("starts");
        let first = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("event");
        assert!(matches!(first, StreamEvent::StreamAttached { .. }));

        let started = Instant::now();
        backend.command(StreamCommand::DetachStream {
            stream: StreamId::new(1),
        });
        backend.shutdown();
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn detach_window_removes_only_that_window() {
        let stream = StreamId::new(1);
        let (sink, receiver) = EventSink::channel();
        let mut backend = SyntheticBackend::new(SyntheticOptions {
            stream,
            windows: 2,
            frames: 4,
            frame_size: PixelSize::new(4, 4),
            interval: Duration::from_millis(1),
            hide_cycle: false,
        });
        backend.start(BackendContext::new(sink)).expect("starts");
        let second = SyntheticBackend::synthetic_window_id(stream, 1);
        backend.command(StreamCommand::DetachWindow {
            stream,
            window: second,
        });
        let events = collect_until_closed(&receiver);
        let frames_for_second = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    StreamEvent::Frame { window, .. } if *window == second
                )
            })
            .count();
        assert_eq!(frames_for_second, 0);
        let frames_for_first = events
            .iter()
            .filter(|event| matches!(event, StreamEvent::Frame { .. }))
            .count();
        assert_eq!(frames_for_first, 4);
        backend.shutdown();
    }

    #[test]
    fn backend_context_carries_child_process_owner() {
        struct RecordingOwner;
        impl ChildProcessOwner for RecordingOwner {
            fn assign_child(&self, _child: &Child, _kind: ChildKind) -> Result<(), String> {
                Ok(())
            }
        }
        let (sink, _receiver) = EventSink::channel();
        let context = BackendContext::new(sink.clone());
        assert!(context.children.is_none());
        let context = BackendContext::with_children(sink, Arc::new(RecordingOwner));
        assert!(context.children.is_some());
    }

    #[test]
    fn sink_invokes_wake_callback_for_events() {
        let (sender, receiver) = mpsc::channel();
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let wakes_clone = Arc::clone(&wakes);
        let sink = EventSink::new(sender, move || {
            wakes_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        sink.send(StreamEvent::StreamAttached {
            stream: StreamId::new(1),
        });
        sink.send(StreamEvent::StreamClosed {
            stream: StreamId::new(1),
        });
        assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(receiver.try_iter().count(), 2);
    }
}
