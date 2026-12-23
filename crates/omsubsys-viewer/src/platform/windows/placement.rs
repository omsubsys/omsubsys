//! Win32 monitor/work-area adapters for the pure `crate::placement` helpers.

use super::dpi::dpi_from_value;
use crate::geometry::Dpi;
use crate::placement::{WindowRect, center_on_work_area, clamp_suggested_rect, clamp_to_work_area};
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint, MonitorFromRect, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetWindowRect, IsIconic, IsZoomed, SPI_GETWORKAREA,
    SWP_NOACTIVATE, SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowPos,
    SystemParametersInfoW, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
};

pub(crate) fn window_rect_from_win(rect: RECT) -> WindowRect {
    WindowRect::new(
        i64::from(rect.left),
        i64::from(rect.top),
        i64::from(rect.right),
        i64::from(rect.bottom),
    )
}

pub(crate) fn rect_to_win(rect: WindowRect) -> RECT {
    RECT {
        left: rect.left.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        top: rect.top.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        right: rect.right.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        bottom: rect.bottom.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    }
}

fn monitor_work_area(monitor: HMONITOR) -> Option<WindowRect> {
    if monitor.0.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is an initialized MONITORINFO with cbSize set; `monitor`
    // came from a Win32 monitor query.
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        Some(window_rect_from_win(info.rcWork))
    } else {
        None
    }
}

fn primary_work_area() -> Option<WindowRect> {
    let mut rect = RECT::default();
    // SAFETY: `rect` is an initialized local receiving the primary work area.
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut rect as *mut RECT).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    result.ok().map(|()| window_rect_from_win(rect))
}

/// Monitor hosting the foreground window, otherwise the monitor under the
/// cursor, otherwise the primary monitor.
pub(crate) fn active_monitor() -> HMONITOR {
    // SAFETY: Query-only Win32 calls with valid local out parameters.
    unsafe {
        let foreground = GetForegroundWindow();
        if !foreground.0.is_null() {
            let monitor = MonitorFromWindow(foreground, MONITOR_DEFAULTTONEAREST);
            if !monitor.0.is_null() {
                return monitor;
            }
        }
        let mut point = POINT::default();
        if GetCursorPos(&mut point).is_ok() {
            let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
            if !monitor.0.is_null() {
                return monitor;
            }
        }
        MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
    }
}

pub(crate) fn active_work_area() -> Option<WindowRect> {
    monitor_work_area(active_monitor()).or_else(primary_work_area)
}

/// Effective DPI of the active monitor, falling back to the system DPI.
pub(crate) fn active_dpi() -> Dpi {
    let monitor = active_monitor();
    let mut x = 0u32;
    let mut y = 0u32;
    // SAFETY: `x`/`y` are valid out pointers; GetDpiForMonitor requires a valid
    // monitor handle, which `active_monitor` provides when available.
    if !monitor.0.is_null()
        && unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.is_ok()
        && x > 0
        && y > 0
    {
        return Dpi::new(x, y);
    }
    // SAFETY: Argument-free system DPI query.
    dpi_from_value(unsafe { GetDpiForSystem() })
}

/// Outer size for a `logical_width` x `logical_height` client area at the
/// active monitor's DPI. Returns the physical client size if
/// `AdjustWindowRectExForDpi` fails.
pub(crate) fn initial_window_size(logical_width: u32, logical_height: u32, dpi: Dpi) -> (i32, i32) {
    let client = dpi.logical_to_physical(crate::geometry::LogicalSize::new(
        logical_width,
        logical_height,
    ));
    let (Ok(width), Ok(height)) = (i32::try_from(client.width), i32::try_from(client.height))
    else {
        return (logical_width as i32, logical_height as i32);
    };
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    // SAFETY: `rect` is an initialized local and the style matches the
    // CreateWindowExW call so the adjusted size yields the requested client.
    let adjusted = unsafe {
        AdjustWindowRectExForDpi(
            &mut rect,
            WS_OVERLAPPEDWINDOW,
            false,
            WINDOW_EX_STYLE(0),
            dpi.x,
        )
    };
    if adjusted.is_ok() {
        let outer_width = rect.right.saturating_sub(rect.left);
        let outer_height = rect.bottom.saturating_sub(rect.top);
        if outer_width > 0 && outer_height > 0 {
            return (outer_width, outer_height);
        }
    }
    (width, height)
}

/// Centered initial window rectangle on the active monitor work area, clamped
/// so the title bar is always reachable and no part is off-screen.
pub(crate) fn initial_window_rect(outer_width: i32, outer_height: i32) -> WindowRect {
    let width = i64::from(outer_width.max(1));
    let height = i64::from(outer_height.max(1));
    match active_work_area() {
        Some(work) => center_on_work_area(width, height, work),
        None => WindowRect::from_xywh(0, 0, width, height),
    }
}

fn work_area_for_rect(rect: RECT) -> Option<WindowRect> {
    // SAFETY: `rect` is an initialized local; MonitorFromRect returns the
    // monitor with the largest intersection or the nearest monitor when the
    // window is off-screen (for example its monitor was disconnected).
    let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) };
    monitor_work_area(monitor).or_else(primary_work_area)
}

/// Clamps a `WM_DPICHANGED` suggested rectangle to the target monitor's work
/// area and applies it.
pub(crate) fn apply_dpi_suggested_rect(hwnd: HWND, suggested: RECT) {
    let Some(work) = work_area_for_rect(suggested) else {
        return;
    };
    let clamped = clamp_suggested_rect(window_rect_from_win(suggested), work);
    let target = rect_to_win(clamped);
    let width = target.right.saturating_sub(target.left);
    let height = target.bottom.saturating_sub(target.top);
    if width <= 0 || height <= 0 {
        return;
    }
    // SAFETY: `hwnd` is a live window on this UI thread; the rectangle is the
    // clamped system suggestion.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            target.left,
            target.top,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

/// Moves a restored or off-screen window back into the nearest monitor work
/// area, preserving its size where possible. Returns whether it moved.
pub(crate) fn ensure_window_on_screen(hwnd: HWND) -> bool {
    // SAFETY: Query-only Win32 calls on a live window.
    unsafe {
        if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let Some(work) = work_area_for_rect(rect) else {
            return false;
        };
        let current = window_rect_from_win(rect);
        let clamped = clamp_to_work_area(current, work);
        if clamped == current {
            return false;
        }
        let target = rect_to_win(clamped);
        let width = target.right.saturating_sub(target.left);
        let height = target.bottom.saturating_sub(target.top);
        if width <= 0 || height <= 0 {
            return false;
        }
        SetWindowPos(
            hwnd,
            None,
            target.left,
            target.top,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}
