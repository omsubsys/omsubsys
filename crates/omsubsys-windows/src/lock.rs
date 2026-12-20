//! Current-user named mutexes for serializing cross-process operations.
//!
//! Used by the viewer control channel to make single-instance probe, publish
//! and cleanup atomic across concurrent launcher/viewer processes. The mutex
//! is created with an owner-only protected DACL, and the kernel releases it
//! automatically if the owning process exits, so there is no stale lock file
//! to clean up.

use std::io;
use std::time::Duration;

/// An acquired current-user named mutex. Dropping it releases the mutex.
pub struct NamedMutex {
    #[cfg(windows)]
    handle: crate::sys::OwnedHandle,
    #[cfg(not(windows))]
    _private: (),
}

impl NamedMutex {
    /// Acquires the mutex `name` (`Local\\...`) within `timeout`.
    ///
    /// Timed-out waits return [`io::ErrorKind::TimedOut`]. Names are limited
    /// to `Local\\` followed by 1-200 ASCII letters, digits, `-`, `_` or `.`.
    pub fn acquire(name: &str, timeout: Duration) -> io::Result<Self> {
        validate_mutex_name(name)?;
        #[cfg(windows)]
        {
            acquire_windows(name, timeout)
        }
        #[cfg(not(windows))]
        {
            let _ = timeout;
            Err(crate::unsupported("named mutexes"))
        }
    }
}

impl Drop for NamedMutex {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            // SAFETY: `self.handle` is a mutex handle owned by this guard and
            // this thread acquired it in `acquire_windows`. ReleaseMutex
            // failure is ignored; closing the handle still releases ownership
            // when the owning thread exits.
            unsafe {
                let _ = windows_sys::Win32::System::Threading::ReleaseMutex(self.handle.raw());
            }
        }
    }
}

fn validate_mutex_name(name: &str) -> io::Result<()> {
    let Some(suffix) = name.strip_prefix(r"Local\") else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mutex name must start with Local\\",
        ));
    };
    let valid = !suffix.is_empty()
        && suffix.len() <= 200
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mutex name contains invalid characters",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn acquire_windows(name: &str, timeout: Duration) -> io::Result<NamedMutex> {
    use crate::acl::{SecurityDescriptor, current_user_sid, pipe_sddl};
    use crate::sys::{OwnedHandle, last_error, wide_with_nul};
    use windows_sys::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};

    let owner_sid = current_user_sid()?;
    let descriptor = SecurityDescriptor::from_sddl(&pipe_sddl(&owner_sid))?;
    let attributes = descriptor.attributes();
    let wide = wide_with_nul(std::ffi::OsStr::new(name))?;
    // SAFETY: `wide` is NUL-terminated and `attributes` holds a live security
    // descriptor for the call. A null initial owner means ownership is decided
    // by WaitForSingleObject below; the returned handle is checked and owned.
    let handle = unsafe { CreateMutexW(&attributes, 0, wide.as_ptr()) };
    if handle.is_null() {
        return Err(last_error());
    }
    let owned = OwnedHandle::new(handle);
    let timeout_ms = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: `owned` is a live mutex handle. WAIT_OBJECT_0/WAIT_ABANDONED mean
    // this thread now owns the mutex; WAIT_TIMEOUT/timeout leaves it unowned.
    let wait = unsafe { WaitForSingleObject(owned.raw(), timeout_ms) };
    if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
        Ok(NamedMutex { handle: owned })
    } else if wait == WAIT_TIMEOUT {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "timed out waiting for named mutex",
        ))
    } else {
        Err(last_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutex_names_are_validated() {
        for good in [r"Local\omsubsys-ctl-lock-abc", r"Local\a_b.c-1"] {
            assert!(validate_mutex_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "omsubsys",
            r"Global\omsubsys",
            r"Local\",
            r"Local\has space",
            r"Local\a\b",
            &format!(r"Local\{}", "a".repeat(201)),
        ] {
            assert!(validate_mutex_name(bad).is_err(), "{bad}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn mutex_is_unsupported_off_windows() {
        assert_eq!(
            NamedMutex::acquire(r"Local\omsubsys-test", Duration::from_millis(1))
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::Unsupported
        );
    }

    #[cfg(windows)]
    #[test]
    fn named_mutex_serializes_threads_and_releases_on_drop() {
        let name = format!(r"Local\omsubsys-test-{}", std::process::id());
        let first = NamedMutex::acquire(&name, Duration::from_secs(2)).unwrap();
        let second = std::thread::spawn({
            let name = name.clone();
            move || {
                NamedMutex::acquire(&name, Duration::from_millis(50))
                    .err()
                    .map(|error| error.kind())
            }
        });
        assert_eq!(second.join().unwrap(), Some(io::ErrorKind::TimedOut));
        drop(first);
        let reacquired = NamedMutex::acquire(&name, Duration::from_secs(2)).unwrap();
        drop(reacquired);
    }
}
