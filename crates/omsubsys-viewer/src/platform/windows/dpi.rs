//! Process DPI awareness and per-window DPI helpers.

use crate::geometry::Dpi;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::SetProcessDPIAware;

/// Opts the process into per-monitor DPI awareness v2 before any window is
/// created, falling back to system DPI awareness on older Windows versions.
///
/// This is the runtime equivalent of a `dpiAwareness` manifest entry; it must
/// run before the first window is created and only once per process.
pub fn enable_per_monitor_v2() -> bool {
    // SAFETY: Pure process-wide DPI configuration with no pointer arguments.
    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok() {
            return true;
        }
        SetProcessDPIAware().as_bool()
    }
}

/// Converts a raw Win32 DPI value to the geometry DPI type.
pub fn dpi_from_value(value: u32) -> Dpi {
    if value == 0 {
        Dpi::STANDARD
    } else {
        Dpi::uniform(value)
    }
}

/// Converts the two per-axis DPI values packed into `WM_DPICHANGED`.
pub fn dpi_from_xy(x: u32, y: u32) -> Dpi {
    if x == 0 || y == 0 {
        Dpi::STANDARD
    } else {
        Dpi::new(x, y)
    }
}

/// Returns the DPI of the monitor currently hosting `hwnd`.
pub fn window_dpi(hwnd: HWND) -> Dpi {
    // SAFETY: `hwnd` is a live window handle on the calling UI thread.
    let value = unsafe { GetDpiForWindow(hwnd) };
    dpi_from_value(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_dpi_falls_back_to_standard() {
        assert_eq!(dpi_from_value(0), Dpi::STANDARD);
        assert_eq!(dpi_from_value(144), Dpi::uniform(144));
    }
}
