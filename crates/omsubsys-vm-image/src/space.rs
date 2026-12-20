//! Free disk space probing used before and during a resumable download.

use std::path::Path;

use crate::error::ImageError;

/// Free-space query abstraction so tests can simulate disk exhaustion at a
/// precise moment without filling a real volume.
pub trait SpaceProbe: Send + Sync {
    /// Available bytes on the filesystem containing `path`.
    fn available_bytes(&self, path: &Path) -> Result<u64, ImageError>;
}

/// Real filesystem free-space probe.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemSpaceProbe;

impl SpaceProbe for SystemSpaceProbe {
    fn available_bytes(&self, path: &Path) -> Result<u64, ImageError> {
        available_space(path)
    }
}

#[cfg(windows)]
fn available_space(path: &Path) -> Result<u64, ImageError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available: u64 = 0;
    // SAFETY: `wide` is a NUL-terminated UTF-16 path and `available` is a valid
    // out pointer for one `u64`.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(ImageError::Io(format!(
            "GetDiskFreeSpaceExW({}) failed: {}",
            path.display(),
            std::io::Error::last_os_error()
        )));
    }
    Ok(available)
}

#[cfg(unix)]
fn available_space(path: &Path) -> Result<u64, ImageError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let path_bytes = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        ImageError::Io(format!(
            "disk space probe path contains NUL: {}",
            path.display()
        ))
    })?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path_bytes` is a valid NUL-terminated C string and `stats` is a
    // valid out pointer.
    let result = unsafe { libc::statvfs(path_bytes.as_ptr(), &mut stats) };
    if result != 0 {
        return Err(ImageError::Io(format!(
            "statvfs({}) failed: {}",
            path.display(),
            std::io::Error::last_os_error()
        )));
    }
    let fragment_size = stats.f_frsize as u64;
    let available_blocks = stats.f_bavail as u64;
    Ok(available_blocks.saturating_mul(fragment_size))
}

#[cfg(not(any(windows, unix)))]
fn available_space(path: &Path) -> Result<u64, ImageError> {
    let _ = path;
    Err(ImageError::Io(
        "disk free space probing is not implemented on this platform".into(),
    ))
}
