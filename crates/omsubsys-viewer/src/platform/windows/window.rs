//! Win32 top-level window class, window procedure and per-window state.

use super::clipboard as win_clipboard;
use super::placement;
use super::renderer::{RenderError, Renderer};
use super::{HostInner, execute_actions};
use crate::frame::Frame;
use crate::geometry::PixelSize;
use crate::lifecycle::WindowId;
use crate::resize::{ResizeAction, ResizePolicy};
use crate::stream::StreamCommand;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, BeginPaint, EndPaint, FillRect, GetStockObject, HBRUSH, InvalidateRect,
    PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, GWLP_USERDATA,
    GetClientRect, GetWindowLongPtrW, IDC_ARROW, KillTimer, LoadCursorW, RegisterClassExW,
    SIZE_MAXIMIZED, SIZE_MINIMIZED, SIZE_RESTORED, SW_HIDE, SW_SHOW, SetTimer, SetWindowLongPtrW,
    SetWindowTextW, ShowWindow, WINDOW_EX_STYLE, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_CREATE,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE,
    WM_KILLFOCUS, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SETFOCUS, WM_SIZE, WM_TIMER, WNDCLASSEXW,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::PCWSTR;

const WINDOW_CLASS_NAME: &str = "OmsubsysViewerWindow";
const DEFAULT_CLIENT_LOGICAL_WIDTH: u32 = 960;
const DEFAULT_CLIENT_LOGICAL_HEIGHT: u32 = 640;
const RESIZE_TIMER_ID: usize = 1;

/// Per-window UI state stored in `GWLP_USERDATA`.
pub(crate) struct WindowState {
    pub(crate) id: WindowId,
    pub(crate) host: Rc<RefCell<HostInner>>,
    hwnd: HWND,
    viewport: PixelSize,
    renderer: Option<Renderer>,
    frame: Option<Arc<Frame>>,
    frame_sequence: u64,
    resize_policy: ResizePolicy,
    timer_armed: bool,
    was_minimized: bool,
    was_maximized: bool,
    freed: Rc<Cell<bool>>,
}

impl WindowState {
    fn new(id: WindowId, host: Rc<RefCell<HostInner>>, freed: Rc<Cell<bool>>) -> Self {
        Self {
            id,
            host,
            hwnd: HWND::default(),
            viewport: PixelSize::default(),
            renderer: None,
            frame: None,
            frame_sequence: 0,
            resize_policy: ResizePolicy::new(),
            timer_armed: false,
            was_minimized: false,
            was_maximized: false,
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

/// Creates a standard decorated top-level window with normal minimize,
/// maximize, resize and Snap layout behaviour. The initial size is a
/// 960x640 logical client area at the active monitor's DPI, centered on that
/// monitor's work area and clamped so it is never off-screen.
pub(crate) fn create_host_window(
    host: Rc<RefCell<HostInner>>,
    id: WindowId,
    title: &str,
    taskbar: Option<&super::taskbar::TaskbarHost>,
) -> Result<HWND, String> {
    let freed = Rc::new(Cell::new(false));
    let state = Box::new(WindowState::new(id, host, Rc::clone(&freed)));
    let state_ptr = Box::into_raw(state);
    let class_name = wide(WINDOW_CLASS_NAME);
    let title_wide = wide(title);
    let active_dpi = placement::active_dpi();
    let (window_width, window_height) = placement::initial_window_size(
        DEFAULT_CLIENT_LOGICAL_WIDTH,
        DEFAULT_CLIENT_LOGICAL_HEIGHT,
        active_dpi,
    );
    let initial =
        placement::rect_to_win(placement::initial_window_rect(window_width, window_height));
    let initial_width = initial.right.saturating_sub(initial.left);
    let initial_height = initial.bottom.saturating_sub(initial.top);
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
            initial.left,
            initial.top,
            initial_width,
            initial_height,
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
            // The caller inserts `hwnd` into the host's live-window map before
            // showing it, so an activating focus event is not misclassified
            // as leaving the viewer and applying remote clipboard text early.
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

fn timer_millis(duration: Duration) -> u32 {
    let millis = duration
        .as_nanos()
        .saturating_add(999_999)
        .checked_div(1_000_000)
        .unwrap_or(1)
        .max(1);
    u32::try_from(millis).unwrap_or(u32::MAX)
}

fn cancel_resize_timer(hwnd: HWND, state: &mut WindowState) {
    if state.timer_armed {
        // SAFETY: `hwnd` is the live window owning this timer id.
        let _ = unsafe { KillTimer(Some(hwnd), RESIZE_TIMER_ID) };
        state.timer_armed = false;
    }
}

fn arm_resize_timer(hwnd: HWND, state: &mut WindowState, duration: Duration) {
    // SAFETY: `hwnd` is a live window on this UI thread; a null timer proc
    // posts WM_TIMER to the window's message queue (no callback re-entry).
    let armed = unsafe { SetTimer(Some(hwnd), RESIZE_TIMER_ID, timer_millis(duration), None) } != 0;
    state.timer_armed = armed;
}

fn send_viewport(
    host: &Rc<RefCell<HostInner>>,
    window: WindowId,
    size: PixelSize,
    live_resize: bool,
) {
    let mut inner = host.borrow_mut();
    let Some(stream) = inner.model.window(window).map(|entry| entry.stream()) else {
        return;
    };
    if let Some(backend) = inner.backends.get_mut(&stream) {
        backend.command(StreamCommand::SyncViewport {
            stream,
            window,
            size,
            live_resize,
        });
    }
}

fn apply_resize_action(
    hwnd: HWND,
    state: &mut WindowState,
    action: ResizeAction,
) -> Option<PixelSize> {
    match action {
        ResizeAction::Idle => cancel_resize_timer(hwnd, state),
        ResizeAction::Wait(remaining) => arm_resize_timer(hwnd, state, remaining),
        ResizeAction::Send(size) => {
            cancel_resize_timer(hwnd, state);
            return Some(size);
        }
    }
    None
}

// SAFETY: `ptr` is installed in GWLP_USERDATA during WM_NCCREATE and cleared
// before the state is dropped in WM_NCDESTROY. Messages are delivered on the
// UI thread only.
unsafe fn state_from_hwnd(hwnd: HWND) -> Option<*mut WindowState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
    if ptr.is_null() { None } else { Some(ptr) }
}

fn window_host_and_id(hwnd: HWND) -> Option<(Rc<RefCell<HostInner>>, WindowId)> {
    // SAFETY: Reads the live WindowState stored in GWLP_USERDATA on this UI
    // thread; callers only use the cloned host handle and id.
    unsafe {
        let ptr = state_from_hwnd(hwnd)?;
        let state = &*ptr;
        Some((state.host.clone(), state.id))
    }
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
                    state.viewport = state.client_size();
                }
            }
            win_clipboard::register_listener(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            let minimized = wparam.0 == SIZE_MINIMIZED as usize;
            let maximized = wparam.0 == SIZE_MAXIMIZED as usize;
            let restored = wparam.0 == SIZE_RESTORED as usize;
            // SAFETY: Updating the window's renderer, resize policy and timer
            // does not re-enter this window procedure; SetWindowPos for
            // off-screen clamping happens after the mutable borrow ends.
            let mut viewport_update = None;
            let restored_from_state = unsafe {
                if let Some(ptr) = state_from_hwnd(hwnd) {
                    let state = &mut *ptr;
                    let size = if minimized {
                        PixelSize::default()
                    } else {
                        state.client_size()
                    };
                    state.resize(size);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    let action = if minimized {
                        state.resize_policy.invalidated()
                    } else {
                        state.resize_policy.resized(size, Instant::now())
                    };
                    if let Some(size) = apply_resize_action(hwnd, state, action) {
                        viewport_update = Some((state.host.clone(), state.id, size));
                    }
                    if minimized {
                        state.was_minimized = true;
                        state.was_maximized = false;
                        false
                    } else if maximized {
                        state.was_maximized = true;
                        state.was_minimized = false;
                        false
                    } else if restored {
                        let was_suspended = state.was_minimized || state.was_maximized;
                        state.was_minimized = false;
                        state.was_maximized = false;
                        was_suspended
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if let Some((host, id, size)) = viewport_update {
                send_viewport(&host, id, size, false);
            }
            // Only restore/leaving maximize clamps off-screen windows.
            // Normal resize/move keeping the window where the user put it is
            // left to WM_EXITSIZEMOVE and WM_DISPLAYCHANGE.
            if restored_from_state {
                placement::ensure_window_on_screen(hwnd);
            }
            LRESULT(0)
        }
        WM_ENTERSIZEMOVE => {
            // SAFETY: Per-window state pointer is live until WM_NCDESTROY.
            let update = unsafe {
                state_from_hwnd(hwnd).map(|ptr| {
                    let state = &mut *ptr;
                    state.resize_policy.begin_live_resize();
                    cancel_resize_timer(hwnd, state);
                    (state.host.clone(), state.id, state.viewport)
                })
            };
            if let Some((host, id, size)) = update {
                send_viewport(&host, id, size, true);
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            // SAFETY: Same UI-thread WindowState ownership as WM_SIZE.
            let update = unsafe {
                state_from_hwnd(hwnd).and_then(|ptr| {
                    let state = &mut *ptr;
                    let action = state.resize_policy.end_live_resize(Instant::now());
                    let settled = apply_resize_action(hwnd, state, action);
                    let size = settled
                        .or_else(|| (action == ResizeAction::Idle).then_some(state.viewport))?;
                    Some((state.host.clone(), state.id, size))
                })
            };
            if let Some((host, id, size)) = update {
                send_viewport(&host, id, size, false);
            }
            placement::ensure_window_on_screen(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == RESIZE_TIMER_ID {
                // SAFETY: Same UI-thread WindowState ownership as WM_SIZE;
                // the policy timer is one-shot and re-armed/replaced here.
                let update = unsafe {
                    state_from_hwnd(hwnd).and_then(|ptr| {
                        let state = &mut *ptr;
                        let action = state.resize_policy.timer(Instant::now());
                        apply_resize_action(hwnd, state, action)
                            .map(|size| (state.host.clone(), state.id, size))
                    })
                };
                if let Some((host, id, size)) = update {
                    send_viewport(&host, id, size, false);
                }
                return LRESULT(0);
            }
            // SAFETY: Default handling for any other timer.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DPICHANGED => {
            // The host keeps Direct2D pinned to 96 DPI and sizes geometry from
            // physical client pixels, so only the clamped suggested rectangle
            // is needed here; the resulting WM_SIZE updates the viewport.
            if lparam.0 != 0 {
                // SAFETY: lparam points to a RECT owned by the system for this
                // message; copy it before releasing the borrow or calling
                // SetWindowPos, which may synchronously deliver WM_SIZE.
                let suggested = unsafe { *(lparam.0 as *const RECT) };
                placement::apply_dpi_suggested_rect(hwnd, suggested);
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            // A monitor may have been removed or rearranged: bring restored
            // windows back onto the nearest remaining work area.
            placement::ensure_window_on_screen(hwnd);
            LRESULT(0)
        }
        WM_SETFOCUS => {
            if let Some((host, id)) = window_host_and_id(hwnd) {
                win_clipboard::focus_gained(&host, id, hwnd);
            }
            // SAFETY: Default focus handling on this UI-thread window.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_KILLFOCUS => {
            let new_focus = if wparam.0 == 0 {
                None
            } else {
                Some(HWND(wparam.0 as *mut c_void))
            };
            let host = window_host_and_id(hwnd).map(|(host, _)| host);
            if let Some(host) = host {
                win_clipboard::focus_lost(&host, hwnd, new_focus);
            }
            // SAFETY: Default focus handling on this UI-thread window.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLIPBOARDUPDATE => {
            if let Some((host, _)) = window_host_and_id(hwnd) {
                win_clipboard::clipboard_updated(&host, hwnd);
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
            // Stop the clipboard listener and resize timer before the window
            // state is reclaimed. Removing a non-registered listener is safe.
            win_clipboard::unregister_listener(hwnd);
            // SAFETY: Per-window state pointer is live until WM_NCDESTROY.
            unsafe {
                if let Some(ptr) = state_from_hwnd(hwnd) {
                    cancel_resize_timer(hwnd, &mut *ptr);
                }
            }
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
                    let mut boxed = Box::from_raw(ptr);
                    boxed.freed.set(true);
                    if boxed.timer_armed {
                        let _ = KillTimer(Some(hwnd), RESIZE_TIMER_ID);
                        boxed.timer_armed = false;
                    }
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
