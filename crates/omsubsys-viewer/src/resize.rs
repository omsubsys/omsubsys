//! Viewport resize debouncing policy for the viewer host.
//!
//! Win32 delivers a burst of `WM_SIZE` messages while the user drags a window
//! border. The guest must only receive a settled viewport that differs from
//! the last settled one. This module is a fake-clock-testable state machine
//! matching the core `WindowStream` resize rules:
//!
//! * normal resizes coalesce; the latest valid size is emitted once it has
//!   been unchanged for [`RESIZE_SETTLE`] (100 ms), matching core
//!   `Delivery::sync_viewport`/`WindowStream::sync_controls`;
//! * live resizing (`WM_ENTERSIZEMOVE` ... `WM_EXITSIZEMOVE`) suppresses
//!   emission during the drag; on release the size settles for the same
//!   interval after the last size change (matching core `live_resize`);
//! * invalid dimensions (zero-sized, minimized, over 16384 pixels, or a frame
//!   payload larger than the protocol's 32 MiB limit) are rejected and never
//!   scheduled;
//! * minimizing/zero-sized windows cancel pending resizes and clear any stale
//!   live-resize suppression without forgetting the last settled size, so
//!   restoring to the same size sends nothing and restoring to a new size
//!   schedules a fresh settle.

use crate::geometry::PixelSize;
use std::time::{Duration, Instant};

/// Delay after the last viewport change before a resize is sent.
pub const RESIZE_SETTLE: Duration = Duration::from_millis(100);
/// Maximum guest width or height accepted by the bridge protocol.
pub const MAX_VIEWPORT_DIMENSION: u32 = 16_384;
/// Bridge packet payload limit (matches `x11_bridge_protocol::protocol::MAX_PAYLOAD`).
pub const MAX_RESIZE_PAYLOAD: u64 = 32 * 1024 * 1024;

/// Returns whether a physical client size is a valid guest viewport size.
pub fn valid_guest_viewport(size: PixelSize) -> bool {
    if size.is_empty()
        || size.width > MAX_VIEWPORT_DIMENSION
        || size.height > MAX_VIEWPORT_DIMENSION
    {
        return false;
    }
    let payload = u64::from(size.width) * u64::from(size.height) * 4 + 8;
    payload <= MAX_RESIZE_PAYLOAD
}

/// What the Win32 host should do after feeding an event to [`ResizePolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeAction {
    /// Nothing pending: cancel any host timer.
    Idle,
    /// Arm the host timer for this remaining settle interval.
    Wait(Duration),
    /// Send this settled viewport to the backend now.
    Send(PixelSize),
}

impl ResizeAction {
    pub fn wait_duration(self) -> Option<Duration> {
        match self {
            Self::Wait(duration) => Some(duration),
            _ => None,
        }
    }
}

/// Fake-clock-testable resize debounce state machine.
#[derive(Debug, Default)]
pub struct ResizePolicy {
    /// Last valid viewport emitted to the backend (settled guest size).
    sent: Option<PixelSize>,
    /// Latest valid viewport waiting to settle, paired with the time it was
    /// first observed. A pending size always has a settle start time.
    pending: Option<(PixelSize, Instant)>,
    /// True while `WM_ENTERSIZEMOVE` is active (live drag/resize).
    live_resize: bool,
}

impl ResizePolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sent(&self) -> Option<PixelSize> {
        self.sent
    }

    pub fn pending(&self) -> Option<PixelSize> {
        self.pending.map(|(size, _)| size)
    }

    pub fn is_live_resize(&self) -> bool {
        self.live_resize
    }

    /// Handles `WM_ENTERSIZEMOVE`: suppress emissions while the user drags.
    ///
    /// Callers must pair this with [`end_live_resize`](Self::end_live_resize)
    /// or an invalidating transition; [`invalidated`](Self::invalidated)
    /// clears stale live-resize suppression defensively.
    pub fn begin_live_resize(&mut self) -> ResizeAction {
        self.live_resize = true;
        ResizeAction::Idle
    }

    /// Handles `WM_EXITSIZEMOVE`: settle the final size after the drag.
    pub fn end_live_resize(&mut self, now: Instant) -> ResizeAction {
        self.live_resize = false;
        self.evaluate(now)
    }

    /// Handles a minimized or zero-sized window becoming invalid. The pending
    /// size is cancelled and any stale live-resize suppression is cleared so
    /// a missing `WM_EXITSIZEMOVE`/`WM_CANCELMODE` cannot suppress emissions
    /// forever. The last settled size is remembered so restoring to it is a
    /// no-op.
    pub fn invalidated(&mut self) -> ResizeAction {
        self.pending = None;
        self.live_resize = false;
        ResizeAction::Idle
    }

    /// Handles a physical client resize (`WM_SIZE`).
    pub fn resized(&mut self, size: PixelSize, now: Instant) -> ResizeAction {
        if !valid_guest_viewport(size) {
            return self.invalidated();
        }
        if self.sent == Some(size) {
            // Back at the already-settled size: cancel any pending change.
            self.pending = None;
            return ResizeAction::Idle;
        }
        if self.pending.map(|(pending, _)| pending) != Some(size) {
            self.pending = Some((size, now));
        }
        if self.live_resize {
            // Suppress during the drag; the exit handler or timer settles.
            return ResizeAction::Idle;
        }
        self.evaluate(now)
    }

    /// Handles the host settle timer.
    pub fn timer(&mut self, now: Instant) -> ResizeAction {
        self.evaluate(now)
    }

    fn evaluate(&mut self, now: Instant) -> ResizeAction {
        if self.live_resize {
            return ResizeAction::Idle;
        }
        let Some((size, since)) = self.pending else {
            return ResizeAction::Idle;
        };
        let elapsed = now.saturating_duration_since(since);
        if elapsed < RESIZE_SETTLE {
            return ResizeAction::Wait(RESIZE_SETTLE - elapsed);
        }
        self.sent = Some(size);
        self.pending = None;
        ResizeAction::Send(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(width: u32, height: u32) -> PixelSize {
        PixelSize::new(width, height)
    }

    #[test]
    fn valid_dimensions_cover_protocol_limits() {
        assert!(valid_guest_viewport(size(1, 1)));
        assert!(valid_guest_viewport(size(1920, 1080)));
        assert!(valid_guest_viewport(size(16_384, 1)));
        assert!(!valid_guest_viewport(size(0, 0)));
        assert!(!valid_guest_viewport(size(0, 1080)));
        assert!(!valid_guest_viewport(size(1920, 0)));
        assert!(!valid_guest_viewport(size(16_385, 10)));
        assert!(!valid_guest_viewport(size(10, 16_385)));
        // 16k x 16k is under the dimension cap but exceeds the 32 MiB payload.
        assert!(!valid_guest_viewport(size(16_384, 16_384)));
        // 4000 x 4000 x 4 = 64 MB > 32 MiB.
        assert!(!valid_guest_viewport(size(4000, 4000)));
        // 2048 x 4096 x 4 = 32 MiB exactly, plus the 8-byte header overflows.
        assert!(!valid_guest_viewport(size(2048, 4096)));
        // 2048 x 4095 x 4 = 33,546,240 bytes, under the limit.
        assert!(valid_guest_viewport(size(2048, 4095)));
    }

    #[test]
    fn stable_resize_emits_once_after_settle() {
        let start = Instant::now();
        let mut policy = ResizePolicy::new();
        assert_eq!(
            policy.resized(size(800, 600), start),
            ResizeAction::Wait(RESIZE_SETTLE)
        );
        // A duplicate WM_SIZE at the same size keeps the original deadline.
        assert_eq!(
            policy.resized(size(800, 600), start + Duration::from_millis(60)),
            ResizeAction::Wait(Duration::from_millis(40))
        );
        // Timer early by a few milliseconds re-arms for the remainder.
        assert_eq!(
            policy.timer(start + Duration::from_millis(90)),
            ResizeAction::Wait(Duration::from_millis(10))
        );
        assert_eq!(
            policy.timer(start + Duration::from_millis(100)),
            ResizeAction::Send(size(800, 600))
        );
        // Same size again sends nothing.
        assert_eq!(
            policy.resized(size(800, 600), start + Duration::from_millis(200)),
            ResizeAction::Idle
        );
        assert_eq!(policy.sent(), Some(size(800, 600)));
    }

    #[test]
    fn rapid_resizes_coalesce_into_one_guest_size() {
        let start = Instant::now();
        let mut policy = ResizePolicy::new();
        let mut now = start;
        let mut sent = Vec::new();
        // A burst of 30 ms-spaced sizes, like a normal resize drag.
        for step in 1..=10u32 {
            now = start + Duration::from_millis(u64::from(step) * 30);
            let action = policy.resized(size(800 + step * 10, 600 + step * 5), now);
            // Every change resets the settle timer; nothing is emitted during
            // the burst.
            assert_eq!(action, ResizeAction::Wait(RESIZE_SETTLE));
            if let ResizeAction::Send(size) = policy.timer(now + Duration::from_millis(50)) {
                sent.push(size);
            }
        }
        // Settle 100 ms after the last resize.
        let settled = now + Duration::from_millis(100);
        match policy.timer(settled) {
            ResizeAction::Send(size) => sent.push(size),
            other => panic!("expected settled send, got {other:?}"),
        }
        assert_eq!(sent, vec![size(900, 650)]);
        assert_eq!(policy.pending(), None);
    }

    #[test]
    fn live_resize_suppresses_during_drag_and_settles_after_release() {
        let start = Instant::now();
        let mut policy = ResizePolicy::new();
        policy.begin_live_resize();
        let mut now = start;
        for step in 1..=5u32 {
            now = start + Duration::from_millis(u64::from(step) * 20);
            assert_eq!(
                policy.resized(size(800 + step * 20, 600), now),
                ResizeAction::Idle
            );
            // No timer is armed and a stray timer tick never emits mid-drag.
            assert_eq!(policy.timer(now + RESIZE_SETTLE * 2), ResizeAction::Idle);
        }
        // Release right after the last size change: wait out the remainder.
        let release = now + Duration::from_millis(10);
        assert_eq!(
            policy.end_live_resize(release),
            ResizeAction::Wait(Duration::from_millis(90))
        );
        assert_eq!(
            policy.timer(now + Duration::from_millis(99)),
            ResizeAction::Wait(Duration::from_millis(1))
        );
        assert_eq!(
            policy.timer(now + Duration::from_millis(100)),
            ResizeAction::Send(size(900, 600))
        );
    }

    #[test]
    fn live_resize_release_after_pause_sends_immediately() {
        let start = Instant::now();
        let mut policy = ResizePolicy::new();
        policy.begin_live_resize();
        assert_eq!(policy.resized(size(1024, 768), start), ResizeAction::Idle);
        // User held the drag still for longer than the settle interval before
        // releasing: the final size is already settled.
        assert_eq!(
            policy.end_live_resize(start + Duration::from_millis(150)),
            ResizeAction::Send(size(1024, 768))
        );
    }

    #[test]
    fn invalid_sizes_are_rejected_and_minimize_restore_recovers() {
        let start = Instant::now();
        let mut policy = ResizePolicy::new();
        assert_eq!(ResizeAction::Idle, policy.resized(size(0, 0), start));
        assert_eq!(ResizeAction::Idle, policy.resized(size(16_385, 100), start));
        assert_eq!(ResizeAction::Idle, policy.resized(size(4000, 4000), start));
        assert_eq!(policy.pending(), None);

        // Settle an initial size.
        assert_eq!(
            policy.resized(size(800, 600), start),
            ResizeAction::Wait(RESIZE_SETTLE)
        );
        assert_eq!(
            policy.timer(start + RESIZE_SETTLE),
            ResizeAction::Send(size(800, 600))
        );

        // Resize pending, then minimize before it settles: cancel it.
        assert_eq!(
            policy.resized(size(1000, 700), start + Duration::from_millis(200)),
            ResizeAction::Wait(RESIZE_SETTLE)
        );
        assert_eq!(policy.invalidated(), ResizeAction::Idle);
        assert_eq!(policy.pending(), None);

        // Restore to the already-settled size: nothing is sent.
        assert_eq!(
            policy.resized(size(800, 600), start + Duration::from_millis(500)),
            ResizeAction::Idle
        );
        // Restore to a different size: settles again from the restore time.
        let restore = start + Duration::from_millis(600);
        assert_eq!(
            policy.resized(size(1200, 800), restore),
            ResizeAction::Wait(RESIZE_SETTLE)
        );
        assert_eq!(
            policy.timer(restore + RESIZE_SETTLE),
            ResizeAction::Send(size(1200, 800))
        );
    }

    #[test]
    fn returning_to_settled_size_mid_resize_cancels_pending() {
        let start = Instant::now();
        let mut policy = ResizePolicy::new();
        assert_eq!(
            policy.resized(size(800, 600), start),
            ResizeAction::Wait(RESIZE_SETTLE)
        );
        assert_eq!(
            policy.timer(start + RESIZE_SETTLE),
            ResizeAction::Send(size(800, 600))
        );

        // Drag to 900x600, then back to 800x600 before it settles.
        assert_eq!(
            policy.resized(size(900, 600), start + Duration::from_millis(150)),
            ResizeAction::Wait(RESIZE_SETTLE)
        );
        assert_eq!(
            policy.resized(size(800, 600), start + Duration::from_millis(180)),
            ResizeAction::Idle
        );
        assert_eq!(
            policy.timer(start + Duration::from_millis(400)),
            ResizeAction::Idle
        );
        assert_eq!(policy.sent(), Some(size(800, 600)));
    }

    #[test]
    fn invalidated_clears_stale_live_resize_suppression() {
        let start = Instant::now();
        let mut policy = ResizePolicy::new();
        policy.begin_live_resize();
        assert!(policy.is_live_resize());
        assert_eq!(policy.resized(size(900, 600), start), ResizeAction::Idle);
        // A minimize/invalid transition without a matching WM_EXITSIZEMOVE
        // must not leave the policy stuck in live-resize mode.
        assert_eq!(policy.invalidated(), ResizeAction::Idle);
        assert!(!policy.is_live_resize());
        assert_eq!(policy.pending(), None);

        let restored = start + Duration::from_millis(200);
        assert_eq!(
            policy.resized(size(1000, 700), restored),
            ResizeAction::Wait(RESIZE_SETTLE)
        );
        assert_eq!(
            policy.timer(restored + RESIZE_SETTLE),
            ResizeAction::Send(size(1000, 700))
        );
    }

    #[test]
    fn minimize_without_prior_settle_restores_and_sends_new_size() {
        let start = Instant::now();
        let mut policy = ResizePolicy::new();
        assert_eq!(
            policy.resized(size(640, 480), start),
            ResizeAction::Wait(RESIZE_SETTLE)
        );
        assert_eq!(policy.invalidated(), ResizeAction::Idle);
        // The creation size was never sent; restoring schedules it.
        assert_eq!(
            policy.resized(size(640, 480), start + Duration::from_millis(300)),
            ResizeAction::Wait(RESIZE_SETTLE)
        );
        assert_eq!(
            policy.timer(start + Duration::from_millis(400)),
            ResizeAction::Send(size(640, 480))
        );
    }
}
