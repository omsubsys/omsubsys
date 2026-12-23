//! Signed screen-rectangle placement helpers for multi-monitor Windows hosts.
//!
//! Coordinates are virtual-desktop pixels and may be negative (a monitor to
//! the left of the primary monitor starts at a negative x). The pure helpers
//! here decide which monitor work area a window belongs to, clamp a window
//! rectangle into that work area preserving its size where possible, and
//! handle windows left behind by a disconnected monitor. `platform/windows`
//! supplies the Win32 monitor work areas and applies the resulting rectangle.

/// A rectangle in virtual-desktop physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct WindowRect {
    pub left: i64,
    pub top: i64,
    pub right: i64,
    pub bottom: i64,
}

impl WindowRect {
    pub const fn new(left: i64, top: i64, right: i64, bottom: i64) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn from_xywh(x: i64, y: i64, width: i64, height: i64) -> Self {
        Self {
            left: x,
            top: y,
            right: x.saturating_add(width),
            bottom: y.saturating_add(height),
        }
    }

    pub const fn width(self) -> i64 {
        self.right.saturating_sub(self.left)
    }

    pub const fn height(self) -> i64 {
        self.bottom.saturating_sub(self.top)
    }

    pub const fn is_empty(self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub const fn is_inside(self, work: WindowRect) -> bool {
        self.left >= work.left
            && self.top >= work.top
            && self.right <= work.right
            && self.bottom <= work.bottom
    }

    /// Area of intersection with `other`, in square pixels.
    pub fn intersection_area(self, other: WindowRect) -> u128 {
        let width = self.right.min(other.right) - self.left.max(other.left);
        let height = self.bottom.min(other.bottom) - self.top.max(other.top);
        if width <= 0 || height <= 0 {
            0
        } else {
            u128::from(width as u64) * u128::from(height as u64)
        }
    }
}

/// Clamps `rect` into `work` while preserving its size whenever it fits.
///
/// A window larger than the work area is shrunk to the work area (for
/// example when moved to a smaller monitor) so its title bar stays reachable
/// and no part of it is off-screen.
pub fn clamp_to_work_area(rect: WindowRect, work: WindowRect) -> WindowRect {
    if rect.is_empty() || work.is_empty() {
        return rect;
    }
    let width = rect.width().min(work.width());
    let height = rect.height().min(work.height());
    let mut left = rect.left;
    if left < work.left {
        // Left edge wins whenever the window starts before the work area;
        // when `width == work.width()` (the shrink-to-fit case) this anchors
        // the window at `work.left`, and the else-if cannot also trigger.
        left = work.left;
    } else if left.saturating_add(width) > work.right {
        left = work.right - width;
    }
    let mut top = rect.top;
    if top < work.top {
        // Symmetric with `left`: the top edge wins when the window starts
        // above the work area, including the shrink-to-fit case.
        top = work.top;
    } else if top.saturating_add(height) > work.bottom {
        top = work.bottom - height;
    }
    WindowRect::from_xywh(left, top, width, height)
}

/// Centers a window of `width` x `height` on `work`, clamping it to fit.
pub fn center_on_work_area(width: i64, height: i64, work: WindowRect) -> WindowRect {
    if work.is_empty() || width <= 0 || height <= 0 {
        return WindowRect::default();
    }
    let width = width.min(work.width());
    let height = height.min(work.height());
    let left = work.left + (work.width() - width) / 2;
    let top = work.top + (work.height() - height) / 2;
    WindowRect::from_xywh(left, top, width, height)
}

/// Picks the work area a window belongs to.
///
/// The monitor with the largest visible intersection wins; when the window is
/// completely off-screen (for example its monitor was disconnected) the
/// nearest work area by edge distance wins.
pub fn nearest_work_area(rect: WindowRect, work_areas: &[WindowRect]) -> Option<WindowRect> {
    let mut has_candidate = false;
    let mut best_overlap: Option<(u128, WindowRect)> = None;
    for work in work_areas.iter().copied().filter(|work| !work.is_empty()) {
        has_candidate = true;
        let area = rect.intersection_area(work);
        if area > 0 && best_overlap.is_none_or(|(best, _)| area > best) {
            best_overlap = Some((area, work));
        }
    }
    if let Some((_, work)) = best_overlap {
        return Some(work);
    }
    if !has_candidate {
        return None;
    }

    let distance_sq = |work: WindowRect| -> i128 {
        let dx = if rect.right < work.left {
            i128::from(work.left - rect.right)
        } else if work.right < rect.left {
            i128::from(rect.left - work.right)
        } else {
            0
        };
        let dy = if rect.bottom < work.top {
            i128::from(work.top - rect.bottom)
        } else if work.bottom < rect.top {
            i128::from(rect.top - work.bottom)
        } else {
            0
        };
        dx * dx + dy * dy
    };
    let mut best: Option<(i128, WindowRect)> = None;
    for work in work_areas.iter().copied().filter(|work| !work.is_empty()) {
        let distance = distance_sq(work);
        if best.is_none_or(|(best, _)| distance < best) {
            best = Some((distance, work));
        }
    }
    best.map(|(_, work)| work)
}

/// Moves `rect` into the nearest available monitor work area.
pub fn clamp_to_work_areas(rect: WindowRect, work_areas: &[WindowRect]) -> WindowRect {
    match nearest_work_area(rect, work_areas) {
        Some(work) => clamp_to_work_area(rect, work),
        None => rect,
    }
}

/// Clamps a `WM_DPICHANGED` suggested rectangle into its monitor work area.
pub fn clamp_suggested_rect(suggested: WindowRect, work: WindowRect) -> WindowRect {
    clamp_to_work_area(suggested, work)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Dpi, LogicalSize};

    fn work(left: i64, top: i64, width: i64, height: i64) -> WindowRect {
        WindowRect::from_xywh(left, top, width, height)
    }

    #[test]
    fn window_inside_work_area_is_unchanged() {
        let monitor = work(0, 0, 1920, 1040);
        let window = WindowRect::from_xywh(100, 80, 960, 640);
        assert_eq!(clamp_to_work_area(window, monitor), window);
        assert!(clamp_to_work_area(window, monitor).is_inside(monitor));
    }

    #[test]
    fn offscreen_window_shifts_back_preserving_size() {
        let monitor = work(0, 0, 1920, 1040);
        // Past the right and bottom edges.
        let window = WindowRect::from_xywh(1500, 900, 960, 640);
        let clamped = clamp_to_work_area(window, monitor);
        assert_eq!(clamped, WindowRect::from_xywh(960, 400, 960, 640));

        // Negative coordinates outside the top-left corner.
        let window = WindowRect::from_xywh(-200, -100, 960, 640);
        let clamped = clamp_to_work_area(window, monitor);
        assert_eq!(clamped, WindowRect::from_xywh(0, 0, 960, 640));

        // A title bar above the work area but the body inside moves down.
        let window = WindowRect::from_xywh(100, -50, 960, 640);
        let clamped = clamp_to_work_area(window, monitor);
        assert_eq!(clamped, WindowRect::from_xywh(100, 0, 960, 640));
    }

    #[test]
    fn smaller_monitor_shrinks_window_to_fit() {
        let small = work(1920, 0, 1024, 700);
        let window = WindowRect::from_xywh(2000, 50, 1600, 1200);
        let clamped = clamp_to_work_area(window, small);
        assert_eq!(clamped, WindowRect::from_xywh(1920, 0, 1024, 700));
        assert!(clamped.is_inside(small));
    }

    #[test]
    fn negative_coordinate_monitor_clamps_correctly() {
        let left_monitor = work(-1920, -200, 1920, 1080);
        let window = WindowRect::from_xywh(-2500, 500, 800, 600);
        let clamped = clamp_to_work_area(window, left_monitor);
        assert_eq!(clamped, WindowRect::from_xywh(-1920, 280, 800, 600));
        assert!(clamped.is_inside(left_monitor));

        // A window partly on a negative-coordinate monitor keeps its size and
        // is shifted left/down rather than wrapping to positive coordinates.
        let window = WindowRect::from_xywh(-400, -100, 800, 600);
        assert_eq!(
            clamp_to_work_area(window, left_monitor),
            WindowRect::from_xywh(-800, -100, 800, 600)
        );
    }

    #[test]
    fn center_on_work_area_handles_negative_origins_and_small_monitors() {
        let primary = work(0, 0, 1920, 1040);
        assert_eq!(
            center_on_work_area(960, 640, primary),
            WindowRect::from_xywh(480, 200, 960, 640)
        );
        let left = work(-1920, 0, 1920, 1040);
        assert_eq!(
            center_on_work_area(960, 640, left),
            WindowRect::from_xywh(-1440, 200, 960, 640)
        );
        let small = work(0, 0, 800, 600);
        let clamped = center_on_work_area(960, 640, small);
        assert_eq!(clamped, WindowRect::from_xywh(0, 0, 800, 600));
    }

    #[test]
    fn nearest_monitor_picks_largest_overlap_and_nearest_when_offscreen() {
        let monitors = [work(0, 0, 1920, 1040), work(1920, 0, 2560, 1400)];

        // Mostly on the second monitor.
        let window = WindowRect::from_xywh(1800, 100, 1000, 700);
        assert_eq!(nearest_work_area(window, &monitors), Some(monitors[1]));

        // Mostly on the first monitor.
        let window = WindowRect::from_xywh(-100, 100, 500, 400);
        assert_eq!(nearest_work_area(window, &monitors), Some(monitors[0]));

        // Disconnected monitor to the right of every remaining monitor.
        let lost = WindowRect::from_xywh(6000, 200, 800, 600);
        assert_eq!(nearest_work_area(lost, &monitors), Some(monitors[1]));
        let clamped = clamp_to_work_areas(lost, &monitors);
        assert_eq!(clamped, WindowRect::from_xywh(3680, 200, 800, 600));
        assert!(clamped.is_inside(monitors[1]));
    }

    #[test]
    fn disconnected_left_monitor_falls_back_to_remaining_monitor() {
        // The window was on a left-hand monitor that is now gone.
        let remaining = [work(0, 0, 1920, 1040)];
        let lost = WindowRect::from_xywh(-1800, 100, 900, 600);
        assert_eq!(nearest_work_area(lost, &remaining), Some(remaining[0]));
        let clamped = clamp_to_work_areas(lost, &remaining);
        assert_eq!(clamped, WindowRect::from_xywh(0, 100, 900, 600));
    }

    #[test]
    fn dpi_change_suggested_rect_is_clamped_to_monitor_work_area() {
        let work_area = work(1920, 0, 2560, 1400);
        // Windows suggests keeping the same logical size at 200% scaling on a
        // smaller second monitor; the suggested rect would overflow and must
        // be clamped into the monitor work area while preserving its size.
        let suggested = WindowRect::from_xywh(3000, 500, 1600, 1200);
        let clamped = clamp_suggested_rect(suggested, work_area);
        assert_eq!(clamped, WindowRect::from_xywh(2880, 200, 1600, 1200));
        assert!(clamped.is_inside(work_area));
    }

    #[test]
    fn initial_sizes_scale_with_dpi_and_fit_active_monitor() {
        let logical = LogicalSize::new(960, 640);
        let monitor = work(0, 0, 1920, 1040);
        for (dpi, expected) in [(96, (960, 640)), (144, (1440, 960)), (192, (1920, 1280))] {
            let outer = Dpi::uniform(dpi).logical_to_physical(logical);
            assert_eq!((outer.width, outer.height), expected);
            let placed =
                center_on_work_area(i64::from(outer.width), i64::from(outer.height), monitor);
            assert!(placed.is_inside(monitor));
            // At 192% the logical size is taller than a 1080p work area and
            // is clamped to the monitor rather than extending off-screen.
            if dpi == 192 {
                assert_eq!(placed, WindowRect::from_xywh(0, 0, 1920, 1040));
            }
        }
    }

    #[test]
    fn empty_work_areas_or_rectangles_are_safe() {
        let empty = WindowRect::default();
        let window = WindowRect::from_xywh(10, 20, 300, 200);
        assert_eq!(clamp_to_work_area(window, empty), window);
        assert_eq!(clamp_to_work_areas(window, &[]), window);
        assert_eq!(nearest_work_area(window, &[empty]), None);
        assert_eq!(center_on_work_area(300, 200, empty), empty);
        assert_eq!(clamp_to_work_area(empty, work(0, 0, 100, 100)), empty);
    }
}
