//! Small Windows handle and encoding helpers shared inside the crate.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::WriteFile;

/// Closes a Windows handle on drop.
pub(crate) struct OwnedHandle(HANDLE);

// SAFETY: Win32 handles are opaque kernel object references. Ownership is
// unique to this wrapper, and CloseHandle plus handle operations (waiting,
// termination, querying) are safe to call from any thread.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    /// Take ownership of a live handle that is neither null nor
    /// `INVALID_HANDLE_VALUE`.
    pub(crate) fn new(handle: HANDLE) -> Self {
        debug_assert!(!handle.is_null() && handle != INVALID_HANDLE_VALUE);
        Self(handle)
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }

    /// Relinquish ownership; the caller must close the handle.
    pub(crate) fn into_raw(self) -> HANDLE {
        let handle = self.0;
        std::mem::forget(self);
        handle
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is a live handle owned by this wrapper.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

pub(crate) fn last_error() -> io::Error {
    // SAFETY: GetLastError has no preconditions.
    io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
}

/// Encode an `OsStr` as UTF-16 with a trailing NUL, rejecting interior NULs.
pub(crate) fn wide_with_nul(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = value.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "string contains a NUL character",
        ));
    }
    wide.push(0);
    Ok(wide)
}

/// Write every byte of `data` to `handle` with `WriteFile`.
pub(crate) fn write_all(handle: HANDLE, data: &[u8]) -> io::Result<()> {
    let mut offset = 0usize;
    while offset < data.len() {
        let remaining = &data[offset..];
        let chunk = remaining.len().min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        // SAFETY: `handle` is open for writing and `remaining` is valid for
        // `chunk` bytes while `written` is a valid out parameter.
        let ok = unsafe {
            WriteFile(
                handle,
                remaining.as_ptr(),
                chunk,
                &mut written,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "WriteFile wrote zero bytes",
            ));
        }
        offset += written as usize;
    }
    Ok(())
}
