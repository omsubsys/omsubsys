//! Win32 top-level window class, window procedure and per-window state.

use super::dpi;
use super::renderer::{RenderError, Renderer};
use super::{HostInner, execute_actions};
use crate::frame::Frame;
use crate::geometry::{Dpi, LogicalSize, PixelSize};
use crate::lifecycle::WindowId;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use windows::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, BeginPaint, EndPaint, FillRect, GetStockObject, HBRUSH, InvalidateRect,
    PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW,
    GWLP_USERDATA, GetClientRect, GetWindowLongPtrW, IDC_ARROW, LoadCursorW, RegisterClassExW,
    SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, WINDOW_EX_STYLE, WM_CLOSE, WM_CREATE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SIZE, WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};
use windows::core::PCWSTR;

const WINDOW_CLASS_NAME: &str = "OmsubsysViewerWindow";
const DEFAULT_CLIENT_LOGICAL_WIDTH: u32 = 960;
const DEFAULT_CLIENT_LOGICAL_HEIGHT: u32 = 640;

/// Per-window UI state stored in `GWLP_USERDATA`.
pub(crate) struct WindowState {
    pub(crate) id: WindowId,
    pub(crate) host: Rc<RefCell<HostInner>>,
    hwnd: HWND,
    dpi: Dpi,
    viewport: PixelSize,
    renderer: Option<Renderer>,
    frame: Option<Arc<Frame>>,
    frame_sequence: u64,
    freed: Rc<Cell<bool>>,
}

impl WindowState {
    fn new(id: WindowId, host: Rc<RefCell<HostInner>>, freed: Rc<Cell<bool>>) -> Self {
        Self {
            id,
            host,
            hwnd: HWND::default(),
            dpi: Dpi::STANDARD,
            viewport: PixelSize::default(),
            renderer: None,
            frame: None,
            frame_sequence: 0,
            freed,
        }
    }

    fn client_size(&self) -> PixelSize {
        let mut rect = RECT::default();
        // SAFETY: `self.hwnd` is the live window for this state.
        if unsafe { GetClientRect(self.hwnd, &mut rect) }.is_ok() {
            let width = (rect.right - rect.left).max(0) as u32;
            let height = (rect.bottom - rect.top).max(0) as u32;
            PixelSize::new(width, height)
        } else {
            PixelSize::default()
        }
    }

    fn resize(&mut self, size: PixelSize) {
        self.viewport = size;
        if size.is_empty() {
            return;
        }
        if let Some(renderer) = &mut self.renderer
            && renderer.resize(size).is_err()
        {
            self.renderer = None;
        }
    }

    fn set_frame(&mut self, frame: Arc<Frame>, sequence: u64) {
        self.frame = Some(frame);
        self.frame_sequence = sequence;
    }

    /// Paints the client area. Returns `false` when Direct2D could not paint,
    /// so the caller can fill the dirty rectangle with the GDI fallback.
    fn paint(&mut self) -> bool {
        let size = self.client_size();
        if size.is_empty() {
            return true;
        }
        if size != self.viewport {
            self.resize(size);
        }
        for _attempt in 0..2 {
            if self.renderer.is_none() {
                match Renderer::new(self.hwnd, self.viewport) {
                    Ok(renderer) => self.renderer = Some(renderer),
                    Err(_) => return false,
                }
            }
            let frame = self
                .frame
                .as_ref()
                .map(|frame| (frame, self.frame_sequence));
            let Some(renderer) = &mut self.renderer else {
                return false;
            };
            match renderer.paint(frame) {
                Ok(()) => return true,
                Err(RenderError::RecreateTarget) => {
                    // Device lost: drop and retry once with a fresh target.
                    self.renderer = None;
                }
                Err(RenderError::Failed(_)) => {
                    self.renderer = None;
                    return false;
                }
            }
        }
        false
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Registers the viewer window class once per process.
pub(crate) fn register_class() -> Result<(), String> {
    static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            // SAFETY: All handles come from Win32 calls on this UI thread and
            // the class name buffer stays alive until RegisterClassExW copies
            // it.
            unsafe {
                let module = GetModuleHandleW(None)
                    .map_err(|error| format!("GetModuleHandleW failed: {error}"))?;
                let instance = HINSTANCE(module.0);
                let cursor = LoadCursorW(None, IDC_ARROW)
                    .map_err(|error| format!("LoadCursorW failed: {error}"))?;
                let class_name = wide(WINDOW_CLASS_NAME);
                let window_class = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    hCursor: cursor,
                    lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                    ..Default::default()
                };
                if RegisterClassExW(&window_class) == 0 {
                    let error = windows::core::Error::from_thread();
                    if error.code()
                        == windows::core::HRESULT::from_win32(ERROR_CLASS_ALREADY_EXISTS.0)
                    {
                        // Another viewer/test registered the same class in
                        // this process; the existing class is ours.
                        return Ok(());
                    }
                    return Err(format!("RegisterClassExW failed: {error}"));
                }
                Ok(())
            }
        })
        .clone()
}

/// Computes the initial outer window size for a 960x640 logical client area
/// at the current system DPI. `AdjustWindowRectExForDpi` adds the standard
/// `WS_OVERLAPPEDWINDOW` frame and title bar for that DPI.
fn initial_window_size() -> (i32, i32) {
    let fallback = (
        DEFAULT_CLIENT_LOGICAL_WIDTH as i32,
        DEFAULT_CLIENT_LOGICAL_HEIGHT as i32,
    );
    // SAFETY: Argument-free query of the system DPI configuration.
    let raw_dpi = unsafe { GetDpiForSystem() };
    let dpi_value = if raw_dpi == 0 { 96 } else { raw_dpi };
    let dpi = dpi::dpi_from_value(dpi_value);
    let client = dpi.logical_to_physical(LogicalSize::new(
        DEFAULT_CLIENT_LOGICAL_WIDTH,
        DEFAULT_CLIENT_LOGICAL_HEIGHT,
    ));
    let (Ok(width), Ok(height)) = (i32::try_from(client.width), i32::try_from(client.height))
    else {
        return fallback;
    };
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    // SAFETY: `rect` is an initialized local and the style matches the
    // CreateWindowExW call below so the adjusted size yields the requested
    // client area.
    let adjusted = unsafe {
        AdjustWindowRectExForDpi(
            &mut rect,
            WS_OVERLAPPEDWINDOW,
            false,
            WINDOW_EX_STYLE(0),
            dpi_value,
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

/// Creates a standard decorated top-level window with normal minimize,
/// maximize, resize and Snap layout behaviour.
pub(crate) fn create_host_window(
    host: Rc<RefCell<HostInner>>,
    id: WindowId,
    title: &str,
    visible: bool,
    taskbar: Option<&super::taskbar::TaskbarHost>,
) -> Result<HWND, String> {
    let freed = Rc::new(Cell::new(false));
    let state = Box::new(WindowState::new(id, host, Rc::clone(&freed)));
    let state_ptr = Box::into_raw(state);
    let class_name = wide(WINDOW_CLASS_NAME);
    let title_wide = wide(title);
    let (window_width, window_height) = initial_window_size();
    // SAFETY: GetModuleHandleW with a null module name returns the executable
    // module handle; `None` is a valid Param<PCWSTR>.
    let instance = unsafe {
        GetModuleHandleW(None)
            .map(|module| HINSTANCE(module.0))
            .unwrap_or(HINSTANCE(std::ptr::null_mut()))
    };

    // SAFETY: `state_ptr` is a valid Box<WindowState> passed via
    // CREATESTRUCTW::lpCreateParams; `WM_NCCREATE` stores it in GWLP_USERDATA
    // and `WM_NCDESTROY` reclaims it. The string buffers outlive the call.
    let result = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR::from_raw(class_name.as_ptr()),
            PCWSTR::from_raw(title_wide.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            window_width,
            window_height,
            None,
            None,
            Some(instance),
            Some(state_ptr.cast::<c_void>()),
        )
    };

    match result {
        Ok(hwnd) => {
            if let Some(taskbar) = taskbar {
                taskbar.apply_to_window(hwnd);
            }
            if visible {
                // SAFETY: `hwnd` was just created and is valid.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
            }
            Ok(hwnd)
        }
        Err(error) => {
            // If WM_NCCREATE ran but creation failed before WM_NCDESTROY,
            // reclaim the state here. WM_NCDESTROY sets `freed`.
            if !freed.get() {
                // SAFETY: `state_ptr` was never stored outside this call and
                // WM_NCDESTROY did not run, so this is the only owner.
                unsafe {
                    drop(Box::from_raw(state_ptr));
                }
            }
            Err(format!("CreateWindowExW failed: {error}"))
        }
    }
}

pub(crate) fn set_title(hwnd: HWND, title: &str) {
    let title = wide(title);
    // SAFETY: `hwnd` is a live window and `title` is NUL-terminated UTF-16.
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR::from_raw(title.as_ptr()));
    }
}

pub(crate) fn show(hwnd: HWND, visible: bool) {
    // SAFETY: `hwnd` is a live window handle on this UI thread.
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
    }
}

pub(crate) fn present_frame(hwnd: HWND, id: WindowId, frame: Arc<Frame>, sequence: u64) {
    // SAFETY: Reading GWLP_USERDATA on the UI thread returns the live
    // WindowState pointer installed in WM_NCCREATE, or null if the window is
    // already gone.
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
        if let Some(state) = ptr.as_mut() {
            if state.id != id {
                return;
            }
            state.set_frame(frame, sequence);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

// SAFETY: `ptr` is installed in GWLP_USERDATA during WM_NCCREATE and cleared
// before the state is dropped in WM_NCDESTROY. Messages are delivered on the
// UI thread only.
unsafe fn state_from_hwnd(hwnd: HWND) -> Option<*mut WindowState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
    if ptr.is_null() { None } else { Some(ptr) }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            // SAFETY: For WM_NCCREATE, lparam points to a valid CREATESTRUCTW
            // created by CreateWindowExW whose lpCreateParams is our Box.
            unsafe {
                let create = &*(lparam.0 as *const CREATESTRUCTW);
                let state_ptr = create.lpCreateParams as *mut WindowState;
                if !state_ptr.is_null() {
                    (*state_ptr).hwnd = hwnd;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_CREATE => {
            // SAFETY: `state_ptr` was installed in WM_NCCREATE. GetClientRect
            // and GetDpiForWindow do not dispatch window messages.
            unsafe {
                if let Some(ptr) = state_from_hwnd(hwnd) {
                    let state = &mut *ptr;
                    state.dpi = dpi::window_dpi(hwnd);
                    state.viewport = state.client_size();
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
            // SAFETY: Updating the window's renderer and invalidating the
            // dirty region do not re-enter this window procedure.
            unsafe {
                if let Some(ptr) = state_from_hwnd(hwnd) {
                    let state = &mut *ptr;
                    let size = state.client_size();
                    state.resize(size);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    let mut inner = state.host.borrow_mut();
                    if let Some(stream) = inner.model.window(state.id).map(|window| window.stream())
                        && let Some(backend) = inner.backends.get_mut(&stream)
                    {
                        backend.command(crate::stream::StreamCommand::SyncViewport {
                            stream,
                            window: state.id,
                            size,
                            live_resize: false,
                        });
                    }
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // SAFETY: wparam carries the new DPI; lparam points to the
            // suggested RECT owned by the system for this message. Update
            // state first, then release the raw reference before
            // SetWindowPos, which may synchronously deliver WM_SIZE.
            let dpi_value = ((wparam.0 >> 16) & 0xffff) as u32;
            unsafe {
                if let Some(ptr) = state_from_hwnd(hwnd) {
                    (*ptr).dpi = dpi::dpi_from_value(dpi_value);
                }
                let suggested_ptr = lparam.0 as *const RECT;
                if !suggested_ptr.is_null() {
                    let suggested = *suggested_ptr;
                    let width = suggested.right.saturating_sub(suggested.left);
                    let height = suggested.bottom.saturating_sub(suggested.top);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        width,
                        height,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            // SAFETY: BeginPaint/EndPaint bracket a normal paint cycle. The
            // state pointer is live until WM_NCDESTROY.
            unsafe {
                let mut paint = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut paint);
                let painted = if let Some(ptr) = state_from_hwnd(hwnd) {
                    (*ptr).paint()
                } else {
                    false
                };
                if !painted && !hdc.is_invalid() {
                    // Renderer unavailable: fill the dirty region with black
                    // so the window never shows stale or undefined pixels.
                    let brush = HBRUSH(GetStockObject(BLACK_BRUSH).0);
                    let _ = FillRect(hdc, &paint.rcPaint, brush);
                }
                let _ = EndPaint(hwnd, &paint);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // Close-to-detach: ask the model to detach this window (and its
            // stream when it was the last window) instead of killing the
            // remote application. The model destroys the host window.
            let state = unsafe { state_from_hwnd(hwnd) };
            let Some(ptr) = state else {
                return LRESULT(0);
            };
            // Copy everything needed before execute_actions may destroy this
            // window and free its WindowState.
            let (host, id) = unsafe {
                let state = &*ptr;
                (state.host.clone(), state.id)
            };
            let actions = {
                let mut inner = host.borrow_mut();
                if inner.is_finished() {
                    Vec::new()
                } else {
                    inner.model.close_window(id)
                }
            };
            execute_actions(&host, actions);
            LRESULT(0)
        }
        WM_DESTROY => {
            // If the window is being destroyed outside execute_actions (for
            // example by the system), treat it as a detached window so the
            // model and stream do not leak.
            let state = unsafe { state_from_hwnd(hwnd) };
            if let Some(ptr) = state {
                let (host, id) = unsafe {
                    let state = &*ptr;
                    (state.host.clone(), state.id)
                };
                let external = {
                    let mut inner = host.borrow_mut();
                    inner.remove_host_window(id, hwnd)
                };
                let finished = host.borrow().is_finished();
                if external && !finished {
                    let actions = {
                        let mut inner = host.borrow_mut();
                        inner.model.close_window(id)
                    };
                    execute_actions(&host, actions);
                }
            }
            // SAFETY: Standard default handling for WM_DESTROY.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_NCDESTROY => {
            // SAFETY: Reclaim the Box exactly once, clear GWLP_USERDATA and
            // mark the freed flag so a failed CreateWindowExW does not
            // double-free. The host map entry is cleaned before dropping.
            unsafe {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if !ptr.is_null() {
                    let boxed = Box::from_raw(ptr);
                    boxed.freed.set(true);
                    let host = boxed.host.clone();
                    let id = boxed.id;
                    {
                        let mut inner = host.borrow_mut();
                        inner.remove_host_window(id, hwnd);
                    }
                    drop(boxed);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        _ => {
            // SAFETY: Default handling for all unhandled messages (including
            // non-client painting, activation, maximize/restore, Snap layouts).
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
