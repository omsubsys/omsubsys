//! [`ViewerModel`] turns stream events into host window actions.

use crate::frame::{Frame, FrameSlot};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Identifier of one remote app connection owned by the viewer.
///
/// Backends must allocate a fresh id for every connection: closed stream ids
/// are remembered for the lifetime of the viewer, and late events carrying a
/// closed id are ignored. A reconnect is a new stream with a new `StreamId`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamId(pub u64);

impl StreamId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
}

/// Identifier of one remote window inside a stream.
///
/// Window ids must be unique across all streams of a viewer (for example a
/// monotonic counter or `(stream, remote handle)` packed into the u64) and
/// must not be reused after a window is destroyed or detached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(pub u64);

impl WindowId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
}

/// Events from a stream backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEvent {
    /// The remote connection is ready and producing windows.
    StreamAttached { stream: StreamId },
    /// A guest window appeared. `mapped == false` creates a hidden host window.
    WindowCreated {
        stream: StreamId,
        window: WindowId,
        title: String,
        mapped: bool,
    },
    /// A guest window changed its title.
    TitleChanged { window: WindowId, title: String },
    /// A complete RGBA frame for a guest window. Receiving a frame also marks
    /// an unmapped window as mapped.
    Frame { window: WindowId, frame: Frame },
    /// A guest window mapped or unmapped itself without being destroyed.
    Mapped { window: WindowId, mapped: bool },
    /// The guest destroyed the window.
    WindowDestroyed { window: WindowId },
    /// An actionable launch or stream failure for the host/launcher to surface
    /// before the stream closes and its ghost windows are torn down.
    Error {
        stream: StreamId,
        stage: String,
        message: String,
    },
    /// The remote connection ended (or the synthetic source finished).
    StreamClosed { stream: StreamId },
    /// A guest client copied plain text to the X11 clipboard.
    Clipboard { stream: StreamId, text: String },
}

/// Side effects the host executes for the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewerAction {
    /// Create a decorated top-level window; hidden when `mapped == false`.
    CreateWindow {
        window: WindowId,
        title: String,
        mapped: bool,
    },
    SetTitle {
        window: WindowId,
        title: String,
    },
    ShowWindow {
        window: WindowId,
    },
    HideWindow {
        window: WindowId,
    },
    /// Upload the model's latest frame for this window and repaint it.
    PresentFrame {
        window: WindowId,
    },
    DestroyWindow {
        window: WindowId,
    },
    /// Release a backend stream that ended on its own.
    ReleaseStream {
        stream: StreamId,
    },
    /// The user closed a host window: detach this window, keep the remote app.
    DetachWindow {
        stream: StreamId,
        window: WindowId,
    },
    /// The user closed the last host window of a stream: end the local
    /// connection without terminating the remote application.
    DetachStream {
        stream: StreamId,
    },
    /// Surface an actionable error through the control channel and local
    /// viewer state.
    ReportError {
        stage: String,
        message: String,
    },
    /// Offer guest clipboard text to the host clipboard focus state machine.
    ReceiveClipboard {
        text: String,
    },
    /// No streams or windows remain: tear down and exit cleanly.
    Exit,
}

/// Title, mapped state and latest frame for one remote window.
#[derive(Clone, Debug)]
pub struct RemoteWindow {
    stream: StreamId,
    title: String,
    mapped: bool,
    frame: FrameSlot,
}

impl RemoteWindow {
    pub fn stream(&self) -> StreamId {
        self.stream
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn is_mapped(&self) -> bool {
        self.mapped
    }

    pub fn frame_sequence(&self) -> u64 {
        self.frame.sequence()
    }

    pub fn latest_frame(&self) -> Option<&Arc<Frame>> {
        self.frame.latest()
    }
}

/// Pure lifecycle model for one viewer process.
#[derive(Clone, Debug, Default)]
pub struct ViewerModel {
    pending_streams: BTreeSet<StreamId>,
    streams: BTreeSet<StreamId>,
    closed_streams: BTreeSet<StreamId>,
    windows: BTreeMap<WindowId, RemoteWindow>,
    finished: bool,
}

impl ViewerModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a stream that is about to be started. Keeps the viewer alive
    /// during backend start-up before the first `StreamAttached` arrives.
    ///
    /// Ignored for closed stream ids: stream ids must not be reused.
    pub fn expect_stream(&mut self, stream: StreamId) {
        if self.finished || self.streams.contains(&stream) || self.closed_streams.contains(&stream)
        {
            return;
        }
        self.pending_streams.insert(stream);
    }

    /// Returns whether this stream id has been closed.
    pub fn is_stream_closed(&self, stream: StreamId) -> bool {
        self.closed_streams.contains(&stream)
    }

    /// Rolls back an expected stream whose backend failed to start.
    ///
    /// Removes the pending expectation and remembers the id as closed so a
    /// failed start can neither hold the viewer alive nor make a control
    /// `Launch` look like a duplicate owner. Returns whether it was pending.
    pub fn cancel_pending_stream(&mut self, stream: StreamId) -> bool {
        if !self.pending_streams.remove(&stream) {
            return false;
        }
        self.closed_streams.insert(stream);
        true
    }

    /// Emits `Exit` when nothing is expected, attached or open. Call once
    /// after registering expected streams and starting backends. Also call it
    /// from the host if backends fail to start so the viewer does not linger.
    pub fn settle(&mut self) -> Vec<ViewerAction> {
        let mut actions = Vec::new();
        self.maybe_finish(&mut actions);
        actions
    }

    pub fn handle(&mut self, event: StreamEvent) -> Vec<ViewerAction> {
        if self.finished {
            return Vec::new();
        }
        match event {
            StreamEvent::StreamAttached { stream } => {
                if self.closed_streams.contains(&stream) {
                    return Vec::new();
                }
                self.pending_streams.remove(&stream);
                self.streams.insert(stream);
                Vec::new()
            }
            StreamEvent::WindowCreated {
                stream,
                window,
                title,
                mapped,
            } => {
                if self.closed_streams.contains(&stream) || self.windows.contains_key(&window) {
                    return Vec::new();
                }
                self.pending_streams.remove(&stream);
                self.streams.insert(stream);
                self.windows.insert(
                    window,
                    RemoteWindow {
                        stream,
                        title: title.clone(),
                        mapped,
                        frame: FrameSlot::new(),
                    },
                );
                vec![ViewerAction::CreateWindow {
                    window,
                    title,
                    mapped,
                }]
            }
            StreamEvent::TitleChanged { window, title } => {
                let Some(entry) = self.windows.get_mut(&window) else {
                    return Vec::new();
                };
                entry.title = title.clone();
                vec![ViewerAction::SetTitle { window, title }]
            }
            StreamEvent::Frame { window, frame } => {
                let Some(entry) = self.windows.get_mut(&window) else {
                    return Vec::new();
                };
                let mut actions = Vec::new();
                if !entry.mapped {
                    entry.mapped = true;
                    actions.push(ViewerAction::ShowWindow { window });
                }
                entry.frame.publish(frame);
                actions.push(ViewerAction::PresentFrame { window });
                actions
            }
            StreamEvent::Mapped { window, mapped } => {
                let Some(entry) = self.windows.get_mut(&window) else {
                    return Vec::new();
                };
                if entry.mapped == mapped {
                    return Vec::new();
                }
                entry.mapped = mapped;
                vec![if mapped {
                    ViewerAction::ShowWindow { window }
                } else {
                    ViewerAction::HideWindow { window }
                }]
            }
            StreamEvent::WindowDestroyed { window } => {
                if self.windows.remove(&window).is_some() {
                    vec![ViewerAction::DestroyWindow { window }]
                } else {
                    Vec::new()
                }
            }
            StreamEvent::Error {
                stream,
                stage,
                message,
            } => {
                if self.closed_streams.contains(&stream) {
                    return Vec::new();
                }
                vec![ViewerAction::ReportError { stage, message }]
            }
            StreamEvent::StreamClosed { stream } => {
                let known = self.pending_streams.remove(&stream) | self.streams.remove(&stream);
                self.closed_streams.insert(stream);
                if !known {
                    return Vec::new();
                }
                let mut actions = Vec::new();
                let window_ids: Vec<WindowId> = self
                    .windows
                    .iter()
                    .filter(|(_, window)| window.stream == stream)
                    .map(|(id, _)| *id)
                    .collect();
                for window in window_ids {
                    self.windows.remove(&window);
                    actions.push(ViewerAction::DestroyWindow { window });
                }
                actions.push(ViewerAction::ReleaseStream { stream });
                self.maybe_finish(&mut actions);
                actions
            }
            StreamEvent::Clipboard { stream, text } => {
                // Clipboard events never create or resurrect a stream: only
                // an expected/attached stream can deliver guest text.
                if self.closed_streams.contains(&stream)
                    || (!self.pending_streams.contains(&stream) && !self.streams.contains(&stream))
                {
                    return Vec::new();
                }
                vec![ViewerAction::ReceiveClipboard { text }]
            }
        }
    }

    /// Handles a user close request (`WM_CLOSE`) on one host window.
    ///
    /// Closing is close-to-detach: the host window is destroyed and the
    /// backend detaches the window (and the stream when it was that stream's
    /// last window) so the remote application keeps running. The viewer exits
    /// cleanly when nothing remains.
    pub fn close_window(&mut self, window: WindowId) -> Vec<ViewerAction> {
        if self.finished {
            return Vec::new();
        }
        let Some(closed) = self.windows.remove(&window) else {
            return Vec::new();
        };
        let stream = closed.stream;
        let mut actions = vec![
            ViewerAction::DestroyWindow { window },
            ViewerAction::DetachWindow { stream, window },
        ];
        let stream_has_windows = self
            .windows
            .values()
            .any(|remaining| remaining.stream == stream);
        if !stream_has_windows && self.streams.remove(&stream) {
            actions.push(ViewerAction::DetachStream { stream });
        }
        self.maybe_finish(&mut actions);
        actions
    }

    pub fn window(&self, window: WindowId) -> Option<&RemoteWindow> {
        self.windows.get(&window)
    }

    pub fn windows(&self) -> impl Iterator<Item = (WindowId, &RemoteWindow)> {
        self.windows.iter().map(|(id, window)| (*id, window))
    }

    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    pub fn active_streams(&self) -> impl Iterator<Item = StreamId> + '_ {
        self.streams.iter().copied()
    }

    pub fn active_stream_count(&self) -> usize {
        self.streams.len()
    }

    pub fn pending_stream_count(&self) -> usize {
        self.pending_streams.len()
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    fn is_idle(&self) -> bool {
        self.pending_streams.is_empty() && self.streams.is_empty() && self.windows.is_empty()
    }

    fn maybe_finish(&mut self, actions: &mut Vec<ViewerAction>) {
        if !self.finished && self.is_idle() {
            self.finished = true;
            actions.push(ViewerAction::Exit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(value: u8) -> Frame {
        Frame::new(1, 1, vec![value, value, value, 255]).expect("valid frame")
    }

    fn window_created(stream: u64, window: u64, mapped: bool) -> StreamEvent {
        StreamEvent::WindowCreated {
            stream: StreamId::new(stream),
            window: WindowId::new(window),
            title: format!("Window {window}"),
            mapped,
        }
    }

    #[test]
    fn viewer_without_streams_exits_cleanly() {
        let mut model = ViewerModel::new();
        assert!(model.is_idle());
        assert_eq!(model.settle(), vec![ViewerAction::Exit]);
        assert!(model.is_finished());
        assert_eq!(model.settle(), Vec::new());
        assert_eq!(
            model.handle(StreamEvent::StreamAttached {
                stream: StreamId::new(1)
            }),
            Vec::new()
        );
        assert!(model.is_finished());
    }

    #[test]
    fn expected_stream_keeps_viewer_open_until_attached() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));
        assert_eq!(model.settle(), Vec::new());
        assert!(!model.is_finished());
        assert_eq!(model.pending_stream_count(), 1);

        assert_eq!(
            model.handle(StreamEvent::StreamAttached {
                stream: StreamId::new(1)
            }),
            Vec::new()
        );
        assert_eq!(model.pending_stream_count(), 0);
        assert_eq!(model.active_stream_count(), 1);
        assert_eq!(
            model.handle(window_created(1, 10, true)),
            vec![ViewerAction::CreateWindow {
                window: WindowId::new(10),
                title: "Window 10".into(),
                mapped: true,
            }]
        );
        assert_eq!(model.window_count(), 1);
    }

    #[test]
    fn failed_start_can_roll_back_pending_stream_and_settle_cleanly() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));
        assert_eq!(model.pending_stream_count(), 1);
        assert!(model.settle().is_empty());
        assert!(model.cancel_pending_stream(StreamId::new(1)));
        assert_eq!(model.pending_stream_count(), 0);
        assert_eq!(model.active_stream_count(), 0);
        assert_eq!(model.settle(), vec![ViewerAction::Exit]);
        assert!(model.is_stream_closed(StreamId::new(1)));
        // The failed id stays closed and cannot be cancelled or re-armed.
        assert!(!model.cancel_pending_stream(StreamId::new(1)));
        assert!(model.is_stream_closed(StreamId::new(1)));
    }

    #[test]
    fn window_created_auto_activates_unknown_stream() {
        let mut model = ViewerModel::new();
        let actions = model.handle(window_created(7, 1, true));
        assert_eq!(actions.len(), 1);
        assert_eq!(model.active_stream_count(), 1);
        assert_eq!(
            model.window(WindowId::new(1)).map(|w| w.stream()),
            Some(StreamId::new(7))
        );
    }

    #[test]
    fn title_changes_update_model_and_emit_action() {
        let mut model = ViewerModel::new();
        model.handle(window_created(1, 1, true));
        let actions = model.handle(StreamEvent::TitleChanged {
            window: WindowId::new(1),
            title: "Renamed".into(),
        });
        assert_eq!(
            actions,
            vec![ViewerAction::SetTitle {
                window: WindowId::new(1),
                title: "Renamed".into(),
            }]
        );
        assert_eq!(
            model.window(WindowId::new(1)).map(|w| w.title()),
            Some("Renamed")
        );
        assert_eq!(
            model.handle(StreamEvent::TitleChanged {
                window: WindowId::new(99),
                title: "Nope".into(),
            }),
            Vec::new()
        );
    }

    #[test]
    fn unmapped_windows_are_hidden_not_destroyed_and_remap_shows_them() {
        let mut model = ViewerModel::new();
        assert_eq!(
            model.handle(window_created(1, 1, false)),
            vec![ViewerAction::CreateWindow {
                window: WindowId::new(1),
                title: "Window 1".into(),
                mapped: false,
            }]
        );
        assert_eq!(
            model.window(WindowId::new(1)).map(|w| w.is_mapped()),
            Some(false)
        );

        assert_eq!(
            model.handle(StreamEvent::Mapped {
                window: WindowId::new(1),
                mapped: false,
            }),
            Vec::new()
        );
        assert_eq!(
            model.handle(StreamEvent::Mapped {
                window: WindowId::new(1),
                mapped: true,
            }),
            vec![ViewerAction::ShowWindow {
                window: WindowId::new(1)
            }]
        );
        assert_eq!(
            model.window(WindowId::new(1)).map(|w| w.is_mapped()),
            Some(true)
        );
        assert_eq!(
            model.handle(StreamEvent::Mapped {
                window: WindowId::new(1),
                mapped: false,
            }),
            vec![ViewerAction::HideWindow {
                window: WindowId::new(1)
            }]
        );
        assert!(model.window(WindowId::new(1)).is_some());
    }

    #[test]
    fn frame_on_unmapped_window_shows_it_and_marks_mapped() {
        let mut model = ViewerModel::new();
        model.handle(window_created(1, 1, false));
        let actions = model.handle(StreamEvent::Frame {
            window: WindowId::new(1),
            frame: frame(9),
        });
        assert_eq!(
            actions,
            vec![
                ViewerAction::ShowWindow {
                    window: WindowId::new(1)
                },
                ViewerAction::PresentFrame {
                    window: WindowId::new(1)
                },
            ]
        );
        let window = model.window(WindowId::new(1)).expect("window");
        assert!(window.is_mapped());
        assert_eq!(window.frame_sequence(), 1);
        assert_eq!(window.latest_frame().map(|f| f.rgba()[0]), Some(9));
    }

    #[test]
    fn latest_frame_replaces_previous_frame() {
        let mut model = ViewerModel::new();
        model.handle(window_created(1, 1, true));
        assert_eq!(
            model.handle(StreamEvent::Frame {
                window: WindowId::new(1),
                frame: frame(1)
            }),
            vec![ViewerAction::PresentFrame {
                window: WindowId::new(1)
            }]
        );
        assert_eq!(
            model.handle(StreamEvent::Frame {
                window: WindowId::new(1),
                frame: frame(2)
            }),
            vec![ViewerAction::PresentFrame {
                window: WindowId::new(1)
            }]
        );
        let window = model.window(WindowId::new(1)).expect("window");
        assert_eq!(window.frame_sequence(), 2);
        assert_eq!(window.latest_frame().map(|f| f.rgba()[0]), Some(2));
    }

    #[test]
    fn closing_only_window_detaches_stream_and_exits() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));
        model.handle(window_created(1, 1, true));
        let actions = model.close_window(WindowId::new(1));
        assert_eq!(
            actions,
            vec![
                ViewerAction::DestroyWindow {
                    window: WindowId::new(1)
                },
                ViewerAction::DetachWindow {
                    stream: StreamId::new(1),
                    window: WindowId::new(1)
                },
                ViewerAction::DetachStream {
                    stream: StreamId::new(1)
                },
                ViewerAction::Exit,
            ]
        );
        assert!(model.is_finished());
        assert_eq!(model.window_count(), 0);
        assert_eq!(model.active_stream_count(), 0);
        // Closing always detaches; it never asks to kill the remote app.
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, ViewerAction::ReleaseStream { .. }))
        );
        assert_eq!(model.close_window(WindowId::new(1)), Vec::new());
    }

    #[test]
    fn closing_one_of_two_windows_keeps_viewer_and_stream() {
        let mut model = ViewerModel::new();
        model.handle(window_created(1, 1, true));
        model.handle(window_created(1, 2, true));

        let actions = model.close_window(WindowId::new(1));
        assert_eq!(
            actions,
            vec![
                ViewerAction::DestroyWindow {
                    window: WindowId::new(1)
                },
                ViewerAction::DetachWindow {
                    stream: StreamId::new(1),
                    window: WindowId::new(1)
                },
            ]
        );
        assert!(!model.is_finished());
        assert_eq!(model.window_count(), 1);
        assert_eq!(model.active_stream_count(), 1);

        let actions = model.close_window(WindowId::new(2));
        assert_eq!(
            actions,
            vec![
                ViewerAction::DestroyWindow {
                    window: WindowId::new(2)
                },
                ViewerAction::DetachWindow {
                    stream: StreamId::new(1),
                    window: WindowId::new(2)
                },
                ViewerAction::DetachStream {
                    stream: StreamId::new(1)
                },
                ViewerAction::Exit,
            ]
        );
        assert!(model.is_finished());
    }

    #[test]
    fn closing_last_window_of_one_stream_keeps_other_stream_alive() {
        let mut model = ViewerModel::new();
        model.handle(window_created(1, 10, true));
        model.handle(window_created(2, 20, true));

        let actions = model.close_window(WindowId::new(10));
        assert_eq!(
            actions,
            vec![
                ViewerAction::DestroyWindow {
                    window: WindowId::new(10)
                },
                ViewerAction::DetachWindow {
                    stream: StreamId::new(1),
                    window: WindowId::new(10)
                },
                ViewerAction::DetachStream {
                    stream: StreamId::new(1)
                },
            ]
        );
        assert!(!model.is_finished());
        assert_eq!(model.active_stream_count(), 1);
        assert!(model.window(WindowId::new(20)).is_some());

        let actions = model.close_window(WindowId::new(20));
        assert!(actions.ends_with(&[
            ViewerAction::DetachStream {
                stream: StreamId::new(2)
            },
            ViewerAction::Exit
        ]));
        assert!(model.is_finished());
    }

    #[test]
    fn hidden_window_still_counts_as_attached_when_closing_sibling() {
        let mut model = ViewerModel::new();
        model.handle(window_created(1, 1, true));
        model.handle(window_created(1, 2, false));
        let actions = model.close_window(WindowId::new(1));
        assert_eq!(
            actions,
            vec![
                ViewerAction::DestroyWindow {
                    window: WindowId::new(1)
                },
                ViewerAction::DetachWindow {
                    stream: StreamId::new(1),
                    window: WindowId::new(1)
                },
            ]
        );
        assert!(!model.is_finished());
        assert!(model.window(WindowId::new(2)).is_some());
    }

    #[test]
    fn stream_closed_destroys_its_windows_releases_backend_and_exits() {
        let mut model = ViewerModel::new();
        model.handle(window_created(1, 10, true));
        model.handle(window_created(1, 11, true));
        model.handle(window_created(2, 20, true));

        let actions = model.handle(StreamEvent::StreamClosed {
            stream: StreamId::new(1),
        });
        assert_eq!(
            actions,
            vec![
                ViewerAction::DestroyWindow {
                    window: WindowId::new(10)
                },
                ViewerAction::DestroyWindow {
                    window: WindowId::new(11)
                },
                ViewerAction::ReleaseStream {
                    stream: StreamId::new(1)
                },
            ]
        );
        assert!(!model.is_finished());
        assert_eq!(model.window_count(), 1);

        let actions = model.handle(StreamEvent::StreamClosed {
            stream: StreamId::new(2),
        });
        assert_eq!(
            actions,
            vec![
                ViewerAction::DestroyWindow {
                    window: WindowId::new(20)
                },
                ViewerAction::ReleaseStream {
                    stream: StreamId::new(2)
                },
                ViewerAction::Exit,
            ]
        );
        assert!(model.is_finished());
    }

    #[test]
    fn stream_closed_before_attach_clears_pending_stream_and_exits() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));
        let actions = model.handle(StreamEvent::StreamClosed {
            stream: StreamId::new(1),
        });
        assert_eq!(
            actions,
            vec![
                ViewerAction::ReleaseStream {
                    stream: StreamId::new(1)
                },
                ViewerAction::Exit,
            ]
        );
        assert!(model.is_finished());
    }

    #[test]
    fn unknown_stream_closed_is_ignored() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));
        assert_eq!(
            model.handle(StreamEvent::StreamClosed {
                stream: StreamId::new(9)
            }),
            Vec::new()
        );
        assert!(!model.is_finished());
        assert_eq!(model.pending_stream_count(), 1);
    }

    #[test]
    fn window_destroyed_removes_window_but_keeps_stream_until_closed() {
        let mut model = ViewerModel::new();
        model.handle(window_created(1, 1, true));
        assert_eq!(
            model.handle(StreamEvent::WindowDestroyed {
                window: WindowId::new(1)
            }),
            vec![ViewerAction::DestroyWindow {
                window: WindowId::new(1)
            }]
        );
        assert_eq!(model.window_count(), 0);
        assert_eq!(model.active_stream_count(), 1);
        assert!(!model.is_finished());

        assert_eq!(
            model.handle(StreamEvent::WindowDestroyed {
                window: WindowId::new(1)
            }),
            Vec::new()
        );

        // A late window can still appear on the active stream.
        assert_eq!(model.handle(window_created(1, 2, true)).len(), 1);
        // Closing it detaches the stream and exits because no other windows remain.
        assert!(
            model
                .close_window(WindowId::new(2))
                .contains(&ViewerAction::Exit)
        );
    }

    #[test]
    fn multiple_windows_and_streams_track_independent_titles_and_frames() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));
        model.expect_stream(StreamId::new(2));
        model.handle(window_created(1, 1, true));
        model.handle(window_created(1, 2, true));
        model.handle(window_created(2, 3, true));
        assert_eq!(model.window_count(), 3);
        assert_eq!(model.active_stream_count(), 2);

        model.handle(StreamEvent::TitleChanged {
            window: WindowId::new(2),
            title: "Two".into(),
        });
        model.handle(StreamEvent::Frame {
            window: WindowId::new(3),
            frame: frame(33),
        });
        assert_eq!(
            model.window(WindowId::new(1)).map(|w| w.title()),
            Some("Window 1")
        );
        assert_eq!(
            model.window(WindowId::new(2)).map(|w| w.title()),
            Some("Two")
        );
        assert_eq!(
            model
                .window(WindowId::new(3))
                .and_then(|w| w.latest_frame().map(|f| f.rgba()[0])),
            Some(33)
        );
        assert_eq!(
            model.window(WindowId::new(1)).map(|w| w.frame_sequence()),
            Some(0)
        );
    }

    #[test]
    fn events_after_finish_are_ignored() {
        let mut model = ViewerModel::new();
        model.handle(window_created(1, 1, true));
        let actions = model.close_window(WindowId::new(1));
        assert!(actions.contains(&ViewerAction::Exit));
        assert!(model.is_finished());
        assert_eq!(model.handle(window_created(1, 2, true)), Vec::new());
        assert_eq!(model.settle(), Vec::new());
        assert!(model.window(WindowId::new(2)).is_none());
    }

    #[test]
    fn duplicate_window_created_is_ignored() {
        let mut model = ViewerModel::new();
        model.handle(window_created(1, 1, true));
        assert_eq!(model.handle(window_created(1, 1, true)), Vec::new());
        assert_eq!(model.window_count(), 1);
    }

    #[test]
    fn late_events_from_closed_stream_are_ignored() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(2));
        model.handle(window_created(1, 10, true));
        let actions = model.handle(StreamEvent::StreamClosed {
            stream: StreamId::new(1),
        });
        assert_eq!(
            actions,
            vec![
                ViewerAction::DestroyWindow {
                    window: WindowId::new(10)
                },
                ViewerAction::ReleaseStream {
                    stream: StreamId::new(1)
                },
            ]
        );
        assert!(model.is_stream_closed(StreamId::new(1)));
        assert!(!model.is_finished());

        // Late attach/window events for the closed stream are ignored.
        assert_eq!(
            model.handle(StreamEvent::StreamAttached {
                stream: StreamId::new(1)
            }),
            Vec::new()
        );
        assert_eq!(model.handle(window_created(1, 11, true)), Vec::new());
        assert_eq!(model.window_count(), 0);
        assert_eq!(model.active_stream_count(), 0);

        assert_eq!(
            model.handle(StreamEvent::StreamClosed {
                stream: StreamId::new(1)
            }),
            Vec::new()
        );

        assert_eq!(model.handle(window_created(2, 20, true)).len(), 1);
        assert!(model.window(WindowId::new(20)).is_some());
        assert!(!model.is_finished());
    }

    #[test]
    fn closed_stream_ids_are_remembered_even_if_unknown() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));
        assert_eq!(
            model.handle(StreamEvent::StreamClosed {
                stream: StreamId::new(9)
            }),
            Vec::new()
        );
        assert!(model.is_stream_closed(StreamId::new(9)));
        assert!(!model.is_finished());
        assert_eq!(model.handle(window_created(9, 1, true)), Vec::new());
        assert_eq!(model.window_count(), 0);
        assert_eq!(model.pending_stream_count(), 1);
    }

    #[test]
    fn closed_stream_id_cannot_be_reopened_or_reused() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));
        model.expect_stream(StreamId::new(2));
        let actions = model.handle(StreamEvent::StreamClosed {
            stream: StreamId::new(1),
        });
        assert_eq!(
            actions,
            vec![ViewerAction::ReleaseStream {
                stream: StreamId::new(1)
            }]
        );
        assert_eq!(model.settle(), Vec::new());

        // Re-expecting an id closed before attach must not resurrect it.
        model.expect_stream(StreamId::new(1));
        assert_eq!(model.pending_stream_count(), 1);
        assert_eq!(
            model.handle(StreamEvent::StreamAttached {
                stream: StreamId::new(1)
            }),
            Vec::new()
        );
        assert_eq!(model.active_stream_count(), 0);
        assert_eq!(model.handle(window_created(1, 5, true)), Vec::new());
        assert!(!model.is_finished());

        // A fresh stream id is the supported reconnect path.
        model.expect_stream(StreamId::new(3));
        assert_eq!(model.handle(window_created(3, 30, true)).len(), 1);
        assert_eq!(model.window_count(), 1);
    }

    #[test]
    fn clipboard_events_emit_actions_only_for_open_streams() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));

        // Unknown streams are ignored and never become active/pending.
        assert_eq!(
            model.handle(StreamEvent::Clipboard {
                stream: StreamId::new(99),
                text: "unknown".into(),
            }),
            Vec::new()
        );
        assert_eq!(model.active_stream_count(), 0);
        assert_eq!(model.pending_stream_count(), 1);

        // Expected (pending) and attached streams may deliver clipboard text,
        // but clipboard events do not attach a pending stream themselves.
        let actions = model.handle(StreamEvent::Clipboard {
            stream: StreamId::new(1),
            text: "hello".into(),
        });
        assert_eq!(
            actions,
            vec![ViewerAction::ReceiveClipboard {
                text: "hello".into()
            }]
        );
        assert_eq!(model.active_stream_count(), 0);
        assert_eq!(model.pending_stream_count(), 1);

        model.handle(StreamEvent::StreamAttached {
            stream: StreamId::new(1),
        });
        assert_eq!(
            model.handle(StreamEvent::Clipboard {
                stream: StreamId::new(1),
                text: "attached".into(),
            }),
            vec![ViewerAction::ReceiveClipboard {
                text: "attached".into()
            }]
        );
        assert_eq!(model.active_stream_count(), 1);

        model.handle(StreamEvent::StreamClosed {
            stream: StreamId::new(1),
        });
        assert_eq!(
            model.handle(StreamEvent::Clipboard {
                stream: StreamId::new(1),
                text: "late".into()
            }),
            Vec::new()
        );
        assert_eq!(model.active_stream_count(), 0);
        assert_eq!(model.pending_stream_count(), 0);
    }

    #[test]
    fn events_for_unknown_windows_are_ignored() {
        let mut model = ViewerModel::new();
        model.expect_stream(StreamId::new(1));
        assert_eq!(
            model.handle(StreamEvent::Frame {
                window: WindowId::new(5),
                frame: frame(1)
            }),
            Vec::new()
        );
        assert_eq!(
            model.handle(StreamEvent::Mapped {
                window: WindowId::new(5),
                mapped: true
            }),
            Vec::new()
        );
        assert_eq!(model.close_window(WindowId::new(5)), Vec::new());
        assert!(!model.is_finished());
    }
}
