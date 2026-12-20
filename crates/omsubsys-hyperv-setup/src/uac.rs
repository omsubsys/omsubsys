//! UAC launch of the fixed-argument helper from the unelevated launcher.
//!
//! The launcher builds a [`UacLaunch`] from the helper executable path and a
//! [`HelperCommand`] enum only: parameters are always one of the fixed flags
//! and cannot be supplied by callers. On Windows the launch uses
//! `ShellExecuteExW` with the `runas` verb; the launcher/viewer processes stay
//! at medium integrity and never contain privileged operations themselves.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::helper::HelperCommand;

/// UAC launch failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UacLaunchError {
    InvalidProgram(String),
    Cancelled,
    Spawn(String),
    Wait(String),
    UnsupportedPlatform,
}

impl fmt::Display for UacLaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidProgram(message) => write!(f, "invalid helper program path: {message}"),
            Self::Cancelled => f.write_str("the user cancelled the Windows UAC prompt"),
            Self::Spawn(message) => write!(f, "elevated helper launch failed: {message}"),
            Self::Wait(message) => write!(f, "waiting for the elevated helper failed: {message}"),
            Self::UnsupportedPlatform => {
                f.write_str("elevated helper launch is only supported on Windows")
            }
        }
    }
}

impl std::error::Error for UacLaunchError {}

/// A fully validated UAC launch specification with fixed parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UacLaunch {
    program: PathBuf,
    parameters: String,
}

/// Build a UAC launch for `helper_path` and a fixed helper command.
pub fn build_uac_launch(
    helper_path: impl AsRef<Path>,
    command: HelperCommand,
) -> Result<UacLaunch, UacLaunchError> {
    let program = helper_path.as_ref();
    validate_helper_program(program)?;
    Ok(UacLaunch {
        program: program.to_path_buf(),
        parameters: command.flag().to_owned(),
    })
}

fn validate_helper_program(path: &Path) -> Result<(), UacLaunchError> {
    let Some(text) = path.to_str() else {
        return Err(UacLaunchError::InvalidProgram(
            "path is not valid Unicode".to_owned(),
        ));
    };
    if text.is_empty() || text.len() > 32_760 {
        return Err(UacLaunchError::InvalidProgram(
            "path is empty or too long".to_owned(),
        ));
    }
    if text
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '"' | '<' | '>' | '|' | '?' | '*'))
    {
        return Err(UacLaunchError::InvalidProgram(
            "path contains a forbidden character".to_owned(),
        ));
    }
    let bytes = text.as_bytes();
    let drive_absolute = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let unc_absolute = text.starts_with(r"\\") && bytes.len() > 2;
    if !drive_absolute && !unc_absolute {
        return Err(UacLaunchError::InvalidProgram(
            "path must be an absolute Windows drive or UNC path".to_owned(),
        ));
    }
    if text
        .split(['\\', '/'])
        .any(|component| component == ".." || component == ".")
    {
        return Err(UacLaunchError::InvalidProgram(
            "path must not contain relative components".to_owned(),
        ));
    }
    let is_exe = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return Err(UacLaunchError::InvalidProgram(
            "helper program must be an .exe file".to_owned(),
        ));
    }
    Ok(())
}

impl UacLaunch {
    /// The fixed ShellExecute verb (`runas`).
    pub fn verb(&self) -> &'static str {
        "runas"
    }

    /// Validated helper executable path.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Fixed parameter string (always one exact helper flag).
    pub fn parameters(&self) -> &str {
        &self.parameters
    }

    /// Launch the helper through UAC and return a handle that can wait for its
    /// structured exit code. The helper is a one-shot process; no persistent
    /// service or scheduled task is installed.
    pub fn launch(&self) -> Result<ElevatedProcess, UacLaunchError> {
        #[cfg(windows)]
        {
            launch_windows(self)
        }
        #[cfg(not(windows))]
        {
            Err(UacLaunchError::UnsupportedPlatform)
        }
    }
}

/// Handle to an elevated one-shot helper process.
pub struct ElevatedProcess {
    #[cfg(windows)]
    handle: ProcessHandle,
    #[cfg(not(windows))]
    _private: (),
}

impl fmt::Debug for ElevatedProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ElevatedProcess").finish()
    }
}

impl ElevatedProcess {
    /// Wait for the helper to exit and return its process exit code.
    pub fn wait_exit_code(self) -> Result<i32, UacLaunchError> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{GetLastError, WAIT_FAILED};
            use windows_sys::Win32::System::Threading::{
                GetExitCodeProcess, INFINITE, WaitForSingleObject,
            };
            // SAFETY: `self.handle` is a live process handle owned by self.
            let wait = unsafe { WaitForSingleObject(self.handle.raw(), INFINITE) };
            if wait == WAIT_FAILED {
                // SAFETY: GetLastError has no preconditions.
                let error = unsafe { GetLastError() };
                return Err(UacLaunchError::Wait(
                    std::io::Error::from_raw_os_error(error as i32).to_string(),
                ));
            }
            let mut code = 0u32;
            // SAFETY: `self.handle` is valid and `code` is a valid out pointer.
            let ok = unsafe { GetExitCodeProcess(self.handle.raw(), &mut code) };
            if ok == 0 {
                // SAFETY: GetLastError has no preconditions.
                let error = unsafe { GetLastError() };
                return Err(UacLaunchError::Wait(
                    std::io::Error::from_raw_os_error(error as i32).to_string(),
                ));
            }
            Ok(i32::from_ne_bytes(code.to_ne_bytes()))
        }
        #[cfg(not(windows))]
        {
            Err(UacLaunchError::UnsupportedPlatform)
        }
    }
}

#[cfg(windows)]
struct ProcessHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl ProcessHandle {
    fn raw(&self) -> windows_sys::Win32::Foundation::HANDLE {
        self.0
    }
}

#[cfg(windows)]
impl Drop for ProcessHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a live handle owned exclusively by this wrapper.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn launch_windows(launch: &UacLaunch) -> Result<ElevatedProcess, UacLaunchError> {
    use windows_sys::Win32::Foundation::{ERROR_CANCELLED, GetLastError};
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let Some(program) = launch.program.to_str() else {
        return Err(UacLaunchError::InvalidProgram(
            "path is not valid Unicode".to_owned(),
        ));
    };
    if program.contains('\0') || launch.parameters.contains('\0') {
        return Err(UacLaunchError::InvalidProgram(
            "command contains a NUL character".to_owned(),
        ));
    }
    let verb = wide_nul(launch.verb());
    let file = wide_nul(program);
    let parameters = wide_nul(&launch.parameters);
    // SAFETY: Plain `SHELLEXECUTEINFOW` is initialized with zeroes and then
    // all required fields are set below before calling ShellExecuteExW.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = parameters.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    // SAFETY: `info` is fully initialized and all referenced UTF-16 strings
    // stay alive for the duration of the call. `runas` triggers the UAC prompt.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        // SAFETY: GetLastError has no preconditions.
        let error = unsafe { GetLastError() };
        if error == ERROR_CANCELLED {
            return Err(UacLaunchError::Cancelled);
        }
        return Err(UacLaunchError::Spawn(
            std::io::Error::from_raw_os_error(error as i32).to_string(),
        ));
    }
    if info.hProcess.is_null() {
        return Err(UacLaunchError::Spawn(
            "ShellExecuteExW returned no process handle".to_owned(),
        ));
    }
    Ok(ElevatedProcess {
        handle: ProcessHandle(info.hProcess),
    })
}
