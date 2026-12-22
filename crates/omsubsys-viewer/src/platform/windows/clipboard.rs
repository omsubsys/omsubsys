//! Win32 Unicode clipboard plumbing for the viewer host.
//!
//! Plain-text (`CF_UNICODETEXT`) reads/writes with clipboard-busy retries and
//! clipboard-format listener registration. Focus and echo rules live in the
//! platform-neutral `crate::clipboard::ClipboardState`.

use crate::lifecycle::WindowId;
use crate::stream::StreamCommand;
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardSequenceNumber, OpenClipboard, RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;

const CLIPBOARD_RETRIES: u32 = 6;
const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(5);
/// Upper bound on UTF-16 code units scanned from the clipboard. The bridge
/// rejects clipboard text larger than 1 MiB of UTF-8; scanning at most this
/// much keeps a pathological clipboard from allocating unbounded memory.
/// Terminated text within the bound is returned; an unterminated block larger
/// than the bound is rejected instead of silently truncated.
const MAX_READ_UNITS: usize = 1024 * 1024;

struct OpenClipboardGuard;

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Called only after a successful OpenClipboard on this thread.
        let _ = unsafe { CloseClipboard() };
    }
}

fn open_with_retry(hwnd: Option<HWND>) -> Option<OpenClipboardGuard> {
    for attempt in 0..CLIPBOARD_RETRIES {
        // SAFETY: `hwnd` is null or a live window owned by this UI thread.
        if unsafe { OpenClipboard(hwnd) }.is_ok() {
            return Some(OpenClipboardGuard);
        }
        if attempt + 1 < CLIPBOARD_RETRIES {
            thread::sleep(CLIPBOARD_RETRY_DELAY);
        }
    }
    None
}

/// Current clipboard sequence number. Zero means the clipboard is unavailable
/// (for example a disconnected session) and is treated as an ordinary value.
pub fn sequence_number() -> u32 {
    // SAFETY: Argument-free query on the calling thread.
    unsafe { GetClipboardSequenceNumber() }
}

/// Reads Unicode clipboard text. Returns `None` when the clipboard is busy,
/// has no text format, or cannot be locked.
pub fn read_text(hwnd: Option<HWND>) -> Option<String> {
    let _guard = open_with_retry(hwnd)?;
    // SAFETY: The clipboard is open on this thread; CF_UNICODETEXT retrieves
    // an HGLOBAL handle owned by the clipboard (do not free).
    let handle = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT.0)) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    // SAFETY: `hglobal` came from GetClipboardData while the clipboard is open.
    let locked = unsafe { GlobalLock(hglobal) };
    if locked.is_null() {
        return None;
    }
    // SAFETY: GlobalLock returned a valid pointer for the HGLOBAL; GlobalSize
    // reports its byte size.
    let size = unsafe { GlobalSize(hglobal) };
    let result = if size == 0 || !size.is_multiple_of(std::mem::size_of::<u16>()) {
        // Invalid/empty HGLOBAL: do not report a bogus empty clipboard text.
        None
    } else {
        let total_units = size / std::mem::size_of::<u16>();
        let scan_units = total_units.min(MAX_READ_UNITS);
        // SAFETY: The locked block holds `size` bytes; reading `scan_units`
        // UTF-16 code units stays inside the allocation. The lock is released
        // below before the clipboard is closed by the guard.
        let slice = unsafe { std::slice::from_raw_parts(locked.cast::<u16>(), scan_units) };
        match slice.iter().position(|&unit| unit == 0) {
            Some(end) => Some(String::from_utf16_lossy(&slice[..end])),
            // No NUL terminator within the readable window: accept the whole
            // block only when it was not clipped by MAX_READ_UNITS; otherwise
            // return None instead of silently offering truncated text.
            None if total_units <= MAX_READ_UNITS => Some(String::from_utf16_lossy(slice)),
            None => None,
        }
    };
    // SAFETY: Balances GlobalLock; an error only means the lock count reached 0.
    let _ = unsafe { GlobalUnlock(hglobal) };
    result
}

/// Writes Unicode clipboard text, returning the clipboard sequence number
/// after the write. Returns `None` when the clipboard stays busy, locking or
/// allocation fails, or the data cannot be set.
pub fn write_text(hwnd: Option<HWND>, text: &str) -> Option<u32> {
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = units.len().checked_mul(std::mem::size_of::<u16>())?;
    // SAFETY: GlobalAlloc with GMEM_MOVEABLE allocates clipboard-owned memory.
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }.ok()?;
    // SAFETY: `hglobal` is a fresh movable allocation.
    let locked = unsafe { GlobalLock(hglobal) };
    if locked.is_null() {
        // SAFETY: `hglobal` was allocated above and has not been handed to the
        // clipboard.
        let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(hglobal)) };
        return None;
    }
    // SAFETY: `locked` points to `bytes` writable bytes and `units` holds that
    // many bytes including the terminating NUL.
    unsafe {
        std::ptr::copy_nonoverlapping(units.as_ptr(), locked.cast::<u16>(), units.len());
        let _ = GlobalUnlock(hglobal);
    }

    let Some(guard) = open_with_retry(hwnd) else {
        // SAFETY: The allocation is still owned locally.
        let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(hglobal)) };
        return None;
    };
    // SAFETY: The clipboard is open on this thread.
    if unsafe { EmptyClipboard() }.is_err() {
        // SAFETY: SetClipboardData was never called, so we still own `hglobal`.
        let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(hglobal)) };
        return None;
    }
    // SAFETY: EmptyClipboard cleared the previous contents; on success the
    // system takes ownership of `hglobal` and frees it when replaced. On
    // failure ownership remains with us and the block is freed below.
    match unsafe { SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(hglobal.0))) } {
        Ok(_) => {
            // Read the sequence while this owner still holds the clipboard
            // open, so another process cannot change the clipboard between
            // CloseClipboard and the sequence query and be mistaken for our
            // own echo.
            let sequence = sequence_number();
            drop(guard);
            Some(sequence)
        }
        Err(_) => {
            // SAFETY: SetClipboardData failed and retained ownership with us.
            let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(hglobal)) };
            None
        }
    }
}

/// Registers `hwnd` for `WM_CLIPBOARDUPDATE` notifications. Failures are
/// non-fatal: focus gain/loss still reads and writes the clipboard and sequence
/// numbers.
pub fn register_listener(hwnd: HWND) {
    // SAFETY: `hwnd` is a live window on this UI thread.
    let _ = unsafe { AddClipboardFormatListener(hwnd) };
}

pub fn unregister_listener(hwnd: HWND) {
    // SAFETY: `hwnd` is a live window on this UI thread.
    let _ = unsafe { RemoveClipboardFormatListener(hwnd) };
}

fn send_to_window(host: &mut crate::platform::windows::HostInner, window: WindowId, text: String) {
    let stream = host.model.window(window).map(|window| window.stream());
    let Some(stream) = stream else { return };
    if let Some(backend) = host.backends.get_mut(&stream) {
        backend.command(StreamCommand::SendClipboard {
            stream,
            window,
            text,
        });
    }
}

/// Handles `WM_SETFOCUS`: offer newer local clipboard text to the guest when
/// the local clipboard sequence changed since it was last seen.
///
/// The caller must have finished any mutable borrow of `HostInner`; this
/// function borrows it to reach the backend map.
pub(crate) fn focus_gained(
    host: &std::rc::Rc<std::cell::RefCell<crate::platform::windows::HostInner>>,
    window: WindowId,
    hwnd: HWND,
) {
    let offer = {
        let mut inner = host.borrow_mut();
        inner.focused_window = Some(window);
        let sequence = sequence_number();
        inner
            .clipboard
            .focus_gained(sequence, || read_text(Some(hwnd)))
    };
    if let Some(text) = offer {
        let mut inner = host.borrow_mut();
        send_to_window(&mut inner, window, text);
    }
}

/// Handles `WM_KILLFOCUS`: apply pending remote clipboard text unless the
/// local clipboard already matches it, or focus moved to another viewer
/// window. Writes retry on clipboard-busy and re-queue on failure.
pub(crate) fn focus_lost(
    host: &std::rc::Rc<std::cell::RefCell<crate::platform::windows::HostInner>>,
    hwnd: HWND,
    new_focus: Option<HWND>,
) {
    let mut inner = host.borrow_mut();
    // Moving between two viewer windows is not leaving the app's clipboard
    // focus; the shared host clipboard state stays focused.
    if let Some(new_focus) = new_focus
        && !new_focus.0.is_null()
        && inner
            .windows
            .values()
            .any(|candidate| *candidate == new_focus)
    {
        return;
    }
    inner.focused_window = None;
    let pending = {
        let current = read_text(Some(hwnd));
        inner.clipboard.focus_lost(|| current)
    };
    if let Some(text) = pending {
        match write_text(Some(hwnd), &text) {
            Some(sequence) => inner.clipboard.wrote_local(sequence),
            None => inner.clipboard.write_failed(text),
        }
    }
}

/// Handles `WM_CLIPBOARDUPDATE`: detect external local copies, discard stale
/// remote text, ignore our own echo writes and offer local text to the
/// focused guest when applicable.
pub(crate) fn clipboard_updated(
    host: &std::rc::Rc<std::cell::RefCell<crate::platform::windows::HostInner>>,
    window: WindowId,
    hwnd: HWND,
) {
    let offer = {
        let mut inner = host.borrow_mut();
        let sequence = sequence_number();
        inner
            .clipboard
            .clipboard_changed(sequence, || read_text(Some(hwnd)))
    };
    if let Some(text) = offer {
        let mut inner = host.borrow_mut();
        let target = inner.focused_window.unwrap_or(window);
        send_to_window(&mut inner, target, text);
    }
}
