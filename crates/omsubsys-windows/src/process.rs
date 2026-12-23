//! Isolated helper/viewer process launching and supervised command execution.
//!
//! [`spawn`] starts a [`ProcessSpec`] with an explicit sanitized environment
//! block (credential variables from the parent are never inherited), no
//! inherited handles (`bInheritHandles = FALSE`), `CREATE_NO_WINDOW`, and
//! membership in a kill-on-close Job Object.
//!
//! [`spawn_supervised_command`] is the piped-stdio equivalent for callers that
//! already build a `std::process::Command` (notably the SSH transport adapter).
//! It applies `CREATE_NO_WINDOW`, starts the child suspended, assigns it to an
//! unnamed kill-on-close Job Object, resumes it, and returns the three pipe
//! handles plus a thread-safe process handle. The command's environment is not
//! modified; configure it with [`Environment::sanitized`] before spawning.
//!
//! Secret values must never be placed in arguments; use `Debug` only for
//! diagnostics, which redacts environment values.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

/// Environment variables copied from the parent by [`Environment::sanitized`].
///
/// This is an allowlist: anything not listed (notably tokens, passwords,
/// `AWS_*`, `SSH_AUTH_SOCK`, proxy credentials, and other secrets) is dropped.
const SANITIZED_VARIABLES: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "windir",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "LOCALAPPDATA",
    "APPDATA",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "OS",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "COMSPEC",
    "PATHEXT",
    "PATH",
];

fn is_sanitized_variable(key: &OsStr) -> bool {
    key.to_str().is_some_and(|name| {
        SANITIZED_VARIABLES
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(name))
    })
}

/// An explicit, case-insensitive Windows environment map.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Environment {
    vars: Vec<(OsString, OsString)>,
}

impl Environment {
    /// An empty environment.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a minimal environment from the current process using the
    /// allowlist in this module. Credential-bearing variables are omitted.
    pub fn sanitized() -> Self {
        Self::sanitized_from(std::env::vars_os())
    }

    /// Filter an arbitrary parent environment through the allowlist.
    pub fn sanitized_from<I>(vars: I) -> Self
    where
        I: IntoIterator<Item = (OsString, OsString)>,
    {
        let mut environment = Self::new();
        for (key, value) in vars {
            if is_sanitized_variable(&key) {
                environment.insert(key, value);
            }
        }
        environment
    }

    /// Insert or replace a variable, matching keys case-insensitively.
    pub fn insert(&mut self, key: impl Into<OsString>, value: impl Into<OsString>) {
        let key = key.into();
        let value = value.into();
        if let Some((_, existing)) = self
            .vars
            .iter_mut()
            .find(|(existing, _)| os_eq_ignore_ascii_case(existing, &key))
        {
            *existing = value;
        } else {
            self.vars.push((key, value));
        }
    }

    /// Remove a variable, matching the key case-insensitively.
    pub fn remove(&mut self, key: &OsStr) {
        self.vars
            .retain(|(existing, _)| !os_eq_ignore_ascii_case(existing, key));
    }

    /// Look up a variable, matching the key case-insensitively.
    pub fn get(&self, key: &OsStr) -> Option<&OsStr> {
        self.vars
            .iter()
            .find(|(existing, _)| os_eq_ignore_ascii_case(existing, key))
            .map(|(_, value)| value.as_os_str())
    }

    /// Iterate over explicit key/value pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.vars
            .iter()
            .map(|(key, value)| (key.as_os_str(), value.as_os_str()))
    }
}

impl std::fmt::Debug for Environment {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let keys: Vec<_> = self
            .vars
            .iter()
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        formatter
            .debug_struct("Environment")
            .field("keys", &keys)
            .finish()
    }
}

fn os_eq_ignore_ascii_case(left: &OsStr, right: &OsStr) -> bool {
    match (left.to_str(), right.to_str()) {
        (Some(left), Some(right)) => left.eq_ignore_ascii_case(right),
        _ => left == right,
    }
}

/// Encode an `OsStr` as UTF-16.
///
/// On Windows this uses the lossless `OsStrExt::encode_wide`. The non-Windows
/// fallback is only intended for cross-platform tests and uses
/// `to_string_lossy`, which replaces unpaired surrogates with U+FFFD (never
/// NUL, so the post-conversion NUL-injection checks remain effective).
fn os_str_wide(value: &OsStr) -> Vec<u16> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        value.encode_wide().collect()
    }
    #[cfg(not(windows))]
    {
        value.to_string_lossy().encode_utf16().collect()
    }
}

/// Encode an environment block for `CreateProcessW(CREATE_UNICODE_ENVIRONMENT)`.
///
/// Entries are sorted case-insensitively for deterministic output, reject
/// empty keys, keys containing `=`, and values containing NUL, and finish
/// with the `KEY=VALUE\0...\0\0` block terminator.
pub fn encode_environment_block(environment: &Environment) -> io::Result<Vec<u16>> {
    let mut entries: Vec<&(OsString, OsString)> = environment.vars.iter().collect();
    entries.sort_by_key(|(key, _)| key.to_string_lossy().to_ascii_uppercase());
    let mut block = Vec::new();
    for (key, value) in entries {
        let key_wide = os_str_wide(key);
        let value_wide = os_str_wide(value);
        if key_wide.is_empty() || key_wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "environment variable name is empty or contains NUL",
            ));
        }
        if key_wide.contains(&(b'=' as u16)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "environment variable name contains '='",
            ));
        }
        if value_wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "environment variable value contains NUL",
            ));
        }
        block.extend_from_slice(&key_wide);
        block.push(b'=' as u16);
        block.extend_from_slice(&value_wide);
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// Description of a helper or viewer process to launch.
///
/// The environment starts as [`Environment::sanitized`] so credential
/// variables are never inherited accidentally. `Debug` prints only
/// environment variable *names* (values are redacted), but still prints the
/// program path and arguments; never place secrets or credentials in
/// arguments or environment values. Pass non-secret connection parameters such
/// as a pipe name, and store/retrieve credentials through DPAPI-protected
/// owner-only files instead.
#[derive(Clone, Debug)]
pub struct ProcessSpec {
    program: PathBuf,
    args: Vec<OsString>,
    environment: Environment,
    current_dir: Option<PathBuf>,
}

impl ProcessSpec {
    /// Start a process specification with a sanitized environment.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            environment: Environment::sanitized(),
            current_dir: None,
        }
    }

    /// Append one command-line argument.
    ///
    /// Arguments are visible in the process command line; never pass secrets
    /// or credentials here.
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Append command-line arguments.
    ///
    /// Arguments are visible in the process command line; never pass secrets
    /// or credentials here.
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Add an explicit environment variable.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.environment.insert(key, value);
        self
    }

    /// Replace the whole environment.
    pub fn environment(mut self, environment: Environment) -> Self {
        self.environment = environment;
        self
    }

    /// Run the child in this working directory.
    pub fn current_dir(mut self, directory: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(directory.into());
        self
    }

    /// Executable path.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Command-line arguments.
    pub fn args_iter(&self) -> &[OsString] {
        &self.args
    }

    /// Explicit child environment.
    pub fn environment_ref(&self) -> &Environment {
        &self.environment
    }

    /// Configured working directory.
    pub fn current_dir_ref(&self) -> Option<&Path> {
        self.current_dir.as_deref()
    }

    /// UTF-16 command line (with trailing NUL) for `CreateProcessW`.
    pub fn command_line(&self) -> io::Result<Vec<u16>> {
        build_command_line(self.program.as_os_str(), &self.args)
    }

    /// UTF-16 environment block for `CreateProcessW`.
    pub fn encoded_environment(&self) -> io::Result<Vec<u16>> {
        encode_environment_block(&self.environment)
    }
}

fn append_quoted(output: &mut Vec<u16>, value: &OsStr) -> io::Result<()> {
    let wide = os_str_wide(value);
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "command-line argument contains NUL",
        ));
    }
    let needs_quotes = wide.is_empty()
        || wide
            .iter()
            .any(|&unit| unit == b' ' as u16 || unit == b'\t' as u16 || unit == b'"' as u16);
    if !needs_quotes {
        output.extend_from_slice(&wide);
        return Ok(());
    }
    output.push(b'"' as u16);
    let mut backslashes = 0usize;
    for &unit in &wide {
        if unit == b'\\' as u16 {
            backslashes += 1;
        } else if unit == b'"' as u16 {
            for _ in 0..(backslashes * 2 + 1) {
                output.push(b'\\' as u16);
            }
            output.push(b'"' as u16);
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                output.push(b'\\' as u16);
            }
            backslashes = 0;
            output.push(unit);
        }
    }
    for _ in 0..(backslashes * 2) {
        output.push(b'\\' as u16);
    }
    output.push(b'"' as u16);
    Ok(())
}

fn build_command_line(program: &OsStr, args: &[OsString]) -> io::Result<Vec<u16>> {
    let mut output = Vec::new();
    append_quoted(&mut output, program)?;
    for arg in args {
        output.push(b' ' as u16);
        append_quoted(&mut output, arg)?;
    }
    output.push(0);
    Ok(output)
}

/// A spawned child owned by a kill-on-close Job Object.
///
/// Dropping this value closes the Job Object handle, which terminates the
/// child and any descendants it created in the job.
pub struct ChildProcess {
    pid: u32,
    #[cfg(windows)]
    process: crate::sys::OwnedHandle,
    #[cfg(windows)]
    job: crate::sys::OwnedHandle,
    #[cfg(not(windows))]
    _private: (),
}

impl std::fmt::Debug for ChildProcess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChildProcess")
            .field("pid", &self.pid)
            .finish()
    }
}

impl ChildProcess {
    /// Process identifier assigned by Windows.
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Terminate the child and every process in its Job Object.
    pub fn terminate(&self) -> io::Result<()> {
        #[cfg(windows)]
        {
            // SAFETY: `self.job` is a valid job handle owned by self.
            let ok = unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job.raw(), 1)
            };
            if ok == 0 {
                Err(crate::sys::last_error())
            } else {
                Ok(())
            }
        }
        #[cfg(not(windows))]
        {
            Err(crate::unsupported("job objects"))
        }
    }

    /// Wait for the child to exit and return its exit code.
    pub fn wait(self) -> io::Result<u32> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::WAIT_FAILED;
            use windows_sys::Win32::System::Threading::{
                GetExitCodeProcess, INFINITE, WaitForSingleObject,
            };
            // SAFETY: `self.process` is a valid process handle owned by self.
            let waited = unsafe { WaitForSingleObject(self.process.raw(), INFINITE) };
            if waited == WAIT_FAILED {
                return Err(crate::sys::last_error());
            }
            let mut exit_code = 0u32;
            // SAFETY: `self.process` is valid and `exit_code` is a valid out pointer.
            let ok = unsafe { GetExitCodeProcess(self.process.raw(), &mut exit_code) };
            if ok == 0 {
                return Err(crate::sys::last_error());
            }
            Ok(exit_code)
        }
        #[cfg(not(windows))]
        {
            let _ = self;
            Err(crate::unsupported("process launch"))
        }
    }
}

/// Launch `spec` with a sanitized explicit environment, no inherited handles,
/// `CREATE_NO_WINDOW`, and a kill-on-close Job Object.
///
/// The spec's arguments are passed on the Windows command line; callers must
/// never put secrets in them.
pub fn spawn(spec: &ProcessSpec) -> io::Result<ChildProcess> {
    #[cfg(windows)]
    {
        spawn_windows(spec)
    }
    #[cfg(not(windows))]
    {
        let _ = spec;
        Err(crate::unsupported("process launch"))
    }
}

#[cfg(windows)]
fn spawn_windows(spec: &ProcessSpec) -> io::Result<ChildProcess> {
    use crate::sys::{OwnedHandle, last_error, wide_with_nul};
    use std::ptr;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        PROCESS_INFORMATION, ResumeThread, STARTUPINFOW,
    };

    let mut command_line = spec.command_line()?;
    let environment = spec.encoded_environment()?;
    let application = wide_with_nul(spec.program.as_os_str())?;
    let current_dir = spec
        .current_dir
        .as_ref()
        .map(|path| wide_with_nul(path.as_os_str()))
        .transpose()?;

    let job = create_kill_on_close_job()?;

    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut process_info = PROCESS_INFORMATION::default();
    let flags = CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED;
    // SAFETY: All pointers are valid for the duration of the call.
    // `bInheritHandles` is FALSE so no handles (including credential-like
    // pipe/file handles) are inherited by the child. The child starts
    // suspended so it can be assigned to the Job Object before executing.
    let ok = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            flags,
            environment.as_ptr().cast(),
            current_dir
                .as_ref()
                .map_or(ptr::null(), |directory| directory.as_ptr()),
            &startup,
            &mut process_info,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    let process = OwnedHandle::new(process_info.hProcess);
    let thread = OwnedHandle::new(process_info.hThread);

    // SAFETY: Both handles are valid and the process is still suspended.
    let ok = unsafe { AssignProcessToJobObject(job.raw(), process.raw()) };
    if ok == 0 {
        let error = last_error();
        terminate_process_handle_bounded(&process);
        return Err(error);
    }
    // SAFETY: `thread` is the primary thread of the suspended child.
    let previous = unsafe { ResumeThread(thread.raw()) };
    if previous == u32::MAX {
        let error = last_error();
        terminate_process_handle_bounded(&process);
        return Err(error);
    }
    drop(thread);
    Ok(ChildProcess {
        pid: process_info.dwProcessId,
        process,
        job,
    })
}

/// A child process started by [`spawn_supervised_command`] with piped stdio.
///
/// Use [`into_parts`](Self::into_parts) to split the stdin/stdout/stderr pipes
/// from the process handle. Dropping the process handle closes its Job Object,
/// which terminates the child and every descendant.
pub struct SupervisedChild {
    #[cfg(windows)]
    stdin: std::process::ChildStdin,
    #[cfg(windows)]
    stdout: std::process::ChildStdout,
    #[cfg(windows)]
    stderr: std::process::ChildStderr,
    #[cfg(windows)]
    process: SupervisedProcess,
    #[cfg(not(windows))]
    _private: (),
}

impl std::fmt::Debug for SupervisedChild {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SupervisedChild(<piped>)")
    }
}

impl SupervisedChild {
    /// Process identifier assigned by Windows.
    pub fn id(&self) -> u32 {
        #[cfg(windows)]
        {
            self.process.id()
        }
        #[cfg(not(windows))]
        {
            0
        }
    }

    /// Split the child into its stdio pipes and its supervised process handle.
    pub fn into_parts(
        self,
    ) -> (
        std::process::ChildStdin,
        std::process::ChildStdout,
        std::process::ChildStderr,
        SupervisedProcess,
    ) {
        #[cfg(windows)]
        {
            (self.stdin, self.stdout, self.stderr, self.process)
        }
        #[cfg(not(windows))]
        {
            unreachable!("supervised children are only created on Windows")
        }
    }
}

/// Thread-safe handle to a child owned by a kill-on-close Job Object.
pub struct SupervisedProcess {
    pid: u32,
    #[cfg(windows)]
    child: std::sync::Mutex<std::process::Child>,
    #[cfg(windows)]
    job: crate::sys::OwnedHandle,
    #[cfg(not(windows))]
    _private: (),
}

// SAFETY: `child` is guarded by a Mutex, `job` is an owned kernel handle whose
// operations are thread-safe, and the pid is immutable.
unsafe impl Send for SupervisedProcess {}
unsafe impl Sync for SupervisedProcess {}

impl std::fmt::Debug for SupervisedProcess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SupervisedProcess")
            .field("pid", &self.pid)
            .finish()
    }
}

impl SupervisedProcess {
    /// Process identifier assigned by Windows.
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Non-blocking status check.
    ///
    /// Returns `Ok(None)` while running, `Ok(Some(Some(code)))` after exiting
    /// with a numeric code, and `Ok(Some(None))` when the process ended
    /// without a numeric exit code (for example terminated externally).
    pub fn try_wait(&self) -> io::Result<Option<Option<i32>>> {
        #[cfg(windows)]
        {
            let mut child = self
                .child
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let status = child.try_wait()?;
            Ok(status.map(|status| status.code()))
        }
        #[cfg(not(windows))]
        {
            Err(crate::unsupported("supervised process launch"))
        }
    }

    /// Terminate the child and every process in its Job Object.
    pub fn terminate(&self) -> io::Result<()> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            // SAFETY: `self.job` is a valid job handle owned by self.
            let ok = unsafe { TerminateJobObject(self.job.raw(), 1) };
            if ok == 0 {
                let error = crate::sys::last_error();
                let mut child = self
                    .child
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if matches!(child.try_wait(), Ok(Some(_))) {
                    Ok(())
                } else {
                    Err(error)
                }
            } else {
                Ok(())
            }
        }
        #[cfg(not(windows))]
        {
            Err(crate::unsupported("job objects"))
        }
    }
}

impl Drop for SupervisedProcess {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let _ = self.terminate();
        }
    }
}

/// Spawn `command` with piped stdio, `CREATE_NO_WINDOW`, and a kill-on-close
/// Job Object.
///
/// The command's environment is left as configured by the caller: callers
/// must build an explicit sanitized environment with [`Environment::sanitized`]
/// rather than inheriting the parent environment. This replaces any creation
/// flags on the supplied command. A restrictive parent job may reject
/// nested assignment, in which case the suspended child is terminated.
/// The child starts suspended,
/// is assigned to the Job Object before executing, and is then resumed.
pub fn spawn_supervised_command(
    command: &mut std::process::Command,
) -> io::Result<SupervisedChild> {
    #[cfg(windows)]
    {
        spawn_supervised_windows(command)
    }
    #[cfg(not(windows))]
    {
        let _ = command;
        Err(crate::unsupported("supervised process launch"))
    }
}

#[cfg(windows)]
fn create_kill_on_close_job() -> io::Result<crate::sys::OwnedHandle> {
    use crate::sys::OwnedHandle;
    use std::ptr;
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    // SAFETY: Unnamed job objects are private to this process. The handle is
    // wrapped immediately and closed on every error path.
    let job_handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if job_handle.is_null() {
        return Err(crate::sys::last_error());
    }
    let job = OwnedHandle::new(job_handle);
    let mut job_limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    job_limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `job` is valid and `job_limits` is a valid struct of the
    // requested information class.
    let ok = unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            (&job_limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        return Err(crate::sys::last_error());
    }
    Ok(job)
}

#[cfg(windows)]
fn terminate_process_handle_bounded(process: &crate::sys::OwnedHandle) {
    use windows_sys::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};
    const TERMINATE_WAIT_MS: u32 = 5_000;
    // SAFETY: `process` is a live process handle owned by the caller.
    let _ = unsafe { TerminateProcess(process.raw(), 1) };
    // Give the kernel a bounded window to finish termination before the
    // caller's handles are closed/dropped.
    let _ = unsafe { WaitForSingleObject(process.raw(), TERMINATE_WAIT_MS) };
}

#[cfg(windows)]
fn wait_child_bounded(child: &mut std::process::Child, timeout: std::time::Duration) {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            _ => return,
        }
    }
}

#[cfg(windows)]
fn terminate_suspended_child(child: &mut std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: `child` is a live suspended process owned by this call and its
    // raw process handle is valid.
    let terminated = unsafe {
        windows_sys::Win32::System::Threading::TerminateProcess(child.as_raw_handle().cast(), 1)
    };
    if terminated == 0 {
        let _ = child.kill();
    }
    wait_child_bounded(child, std::time::Duration::from_secs(5));
}

#[cfg(windows)]
fn terminate_job_child(job: &crate::sys::OwnedHandle, child: &mut std::process::Child) {
    // SAFETY: `job` is a live Job Object handle owned by the caller.
    let terminated =
        unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(job.raw(), 1) };
    if terminated == 0 {
        let _ = child.kill();
    }
    wait_child_bounded(child, std::time::Duration::from_secs(5));
}

#[cfg(windows)]
fn spawn_supervised_windows(command: &mut std::process::Command) -> io::Result<SupervisedChild> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

    // Create the job before spawning so a failure to create it never starts a
    // child. `std::process::Command` does not expose the `STARTUPINFOEX`
    // job-list attribute, so the kernel cannot atomically place the child in
    // the job at `CreateProcessW` time. Instead the child starts suspended, is
    // assigned to the job while suspended, and is only then resumed; a parent
    // crash in the narrow spawn-to-assignment window can leave only a
    // suspended process that has not executed user code, and every assignment
    // failure terminates that suspended child.
    let job = create_kill_on_close_job()?;
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    let mut child = command.spawn()?;
    let pid = child.id();
    // SAFETY: The child is suspended and `child.as_raw_handle()` is its live
    // process handle. The job handle is valid.
    let ok = unsafe { AssignProcessToJobObject(job.raw(), child.as_raw_handle().cast()) };
    if ok == 0 {
        let error = crate::sys::last_error();
        terminate_suspended_child(&mut child);
        return Err(error);
    }
    if let Err(error) = resume_suspended_process(pid) {
        terminate_job_child(&job, &mut child);
        return Err(error);
    }
    let stdin = match child.stdin.take() {
        Some(stdin) => stdin,
        None => {
            terminate_job_child(&job, &mut child);
            return Err(io::Error::other("supervised child stdin pipe is missing"));
        }
    };
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            terminate_job_child(&job, &mut child);
            return Err(io::Error::other("supervised child stdout pipe is missing"));
        }
    };
    let stderr = match child.stderr.take() {
        Some(stderr) => stderr,
        None => {
            terminate_job_child(&job, &mut child);
            return Err(io::Error::other("supervised child stderr pipe is missing"));
        }
    };
    Ok(SupervisedChild {
        stdin,
        stdout,
        stderr,
        process: SupervisedProcess {
            pid,
            child: std::sync::Mutex::new(child),
            job,
        },
    })
}

/// Resume the primary thread of a child created with `CREATE_SUSPENDED`.
///
/// The standard library does not expose the primary thread handle returned by
/// `CreateProcessW`, so the suspended process's thread is found by process id
/// through a Toolhelp snapshot. A freshly created suspended process cannot
/// create more threads, so exactly one thread must match; if more than one
/// matches the state is treated as an invariant violation and the child is
/// terminated by the caller. The caller also keeps the child process handle
/// open for the duration of this lookup, which keeps the process object (and
/// therefore its PID) alive so PID reuse cannot redirect this to an unrelated
/// process.
#[cfg(windows)]
fn resume_suspended_process(pid: u32) -> io::Result<()> {
    use crate::sys::OwnedHandle;
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    // SAFETY: A Toolhelp snapshot handle is returned by the API and checked
    // before wrapping. No thread id filter is needed because we match pids.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
        return Err(crate::sys::last_error());
    }
    let snapshot = OwnedHandle::new(snapshot);
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    // SAFETY: `snapshot` is a valid snapshot handle and `entry` is a valid
    // THREADENTRY32 with `dwSize` initialized.
    if unsafe { Thread32First(snapshot.raw(), &mut entry) } == 0 {
        return Err(crate::sys::last_error());
    }
    let mut thread_id: Option<u32> = None;
    loop {
        if entry.th32OwnerProcessID == pid {
            if thread_id.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "suspended child process {pid} unexpectedly has multiple threads; refusing to resume"
                    ),
                ));
            }
            thread_id = Some(entry.th32ThreadID);
        }
        // SAFETY: `snapshot` and `entry` remain valid.
        let next = unsafe { Thread32Next(snapshot.raw(), &mut entry) };
        if next == 0 {
            // SAFETY: GetLastError has no preconditions.
            let error = unsafe { GetLastError() };
            if error != ERROR_NO_MORE_FILES {
                return Err(io::Error::from_raw_os_error(error as i32));
            }
            break;
        }
    }
    let thread_id = thread_id.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("suspended child process {pid} has no resumable thread"),
        )
    })?;
    // SAFETY: `thread_id` came from the snapshot and we request only
    // suspend/resume access.
    let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, thread_id) };
    if thread.is_null() {
        return Err(crate::sys::last_error());
    }
    let thread = OwnedHandle::new(thread);
    // SAFETY: `thread` is a live thread handle owned by us.
    let mut previous = unsafe { ResumeThread(thread.raw()) };
    if previous == u32::MAX {
        return Err(crate::sys::last_error());
    }
    check_initial_suspend_count(pid, thread_id, previous)?;
    // A freshly created suspended process has a suspend count of 1. Drain
    // unexpected extra suspend counts on the primary thread.
    let mut guard = 0;
    while previous > 1 && guard < 16 {
        // SAFETY: `thread` is still valid.
        previous = unsafe { ResumeThread(thread.raw()) };
        guard += 1;
        if previous == u32::MAX {
            return Err(crate::sys::last_error());
        }
    }
    if previous > 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "suspended child process {pid} thread {thread_id} suspend count remained {previous}"
            ),
        ));
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn check_initial_suspend_count(pid: u32, thread_id: u32, previous: u32) -> io::Result<()> {
    if previous == 0 {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "suspended child process {pid} thread {thread_id} was already running (suspend count 0)"
            ),
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(value: &str) -> OsString {
        OsString::from(value)
    }

    #[test]
    fn initial_suspend_count_rejects_already_running_thread() {
        assert!(check_initial_suspend_count(42, 7, 1).is_ok());
        assert!(check_initial_suspend_count(42, 7, 2).is_ok());
        let error = check_initial_suspend_count(42, 7, 0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("already running"));
    }

    #[test]
    fn sanitized_environment_drops_credentials() {
        let parent = vec![
            (os("SystemRoot"), os(r"C:\Windows")),
            (os("PATH"), os(r"C:\Windows\System32")),
            (os("GITHUB_TOKEN"), os("ghp_secret")),
            (os("AWS_SECRET_ACCESS_KEY"), os("aws_secret")),
            (os("SSH_AUTH_SOCK"), os("agent")),
            (os("omsubsys_test_password"), os("hunter2")),
            (os("USERNAME"), os("someone")),
        ];
        let environment = Environment::sanitized_from(parent);
        assert_eq!(
            environment.get(OsStr::new("SystemRoot")),
            Some(OsStr::new(r"C:\Windows"))
        );
        assert_eq!(
            environment.get(OsStr::new("systemroot")),
            Some(OsStr::new(r"C:\Windows"))
        );
        for secret in [
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "SSH_AUTH_SOCK",
            "omsubsys_test_password",
            "USERNAME",
        ] {
            assert_eq!(environment.get(OsStr::new(secret)), None, "{secret}");
        }
    }

    #[test]
    fn environment_is_case_insensitive_and_redacts_debug_values() {
        let mut environment = Environment::new();
        environment.insert("Token", "must-not-leak");
        environment.insert("TOKEN", "replacement-secret");
        assert_eq!(environment.iter().count(), 1);
        assert_eq!(
            environment.get(OsStr::new("token")),
            Some(OsStr::new("replacement-secret"))
        );
        let debug = format!("{environment:?}");
        assert!(!debug.contains("replacement-secret"));
        assert!(debug.to_ascii_uppercase().contains("TOKEN"));
        environment.remove(OsStr::new("TOkEn"));
        assert_eq!(environment.get(OsStr::new("TOKEN")), None);
    }

    #[test]
    fn encoded_environment_block_is_sorted_and_terminated() {
        let mut environment = Environment::new();
        environment.insert("b", "two");
        environment.insert("A", "one");
        let block = encode_environment_block(&environment).unwrap();
        let text: Vec<u16> = "A=one\0b=two\0\0".encode_utf16().collect();
        assert_eq!(block, text);

        let empty = encode_environment_block(&Environment::new()).unwrap();
        assert_eq!(empty, vec![0, 0]);

        let mut bad_key = Environment::new();
        bad_key.insert("", "value");
        assert_eq!(
            encode_environment_block(&bad_key).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let mut bad_value = Environment::new();
        bad_value.insert("KEY", "has\0nul");
        assert_eq!(
            encode_environment_block(&bad_value).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    fn command_text(spec: &ProcessSpec) -> String {
        let encoded = spec.command_line().unwrap();
        assert_eq!(encoded.last(), Some(&0));
        String::from_utf16(&encoded[..encoded.len() - 1]).unwrap()
    }

    #[test]
    fn command_line_quoting_matches_windows_rules() {
        assert_eq!(
            command_text(&ProcessSpec::new("prog").arg("simple")),
            "prog simple"
        );
        assert_eq!(
            command_text(&ProcessSpec::new(r"C:\Program Files\app.exe").arg("a b")),
            r#""C:\Program Files\app.exe" "a b""#
        );
        assert_eq!(
            command_text(&ProcessSpec::new("prog").arg("a\"b")),
            r#"prog "a\"b""#
        );
        assert_eq!(
            command_text(&ProcessSpec::new("prog").arg(r"a b\")),
            r#"prog "a b\\""#
        );
        assert_eq!(
            command_text(&ProcessSpec::new("prog").arg("")),
            r#"prog """#
        );
        assert!(
            ProcessSpec::new("prog")
                .arg("has\0nul")
                .command_line()
                .is_err()
        );
    }

    #[test]
    fn spec_never_places_environment_secrets_on_the_command_line() {
        let secret = "super-secret-connection-token";
        let spec = ProcessSpec::new("viewer.exe")
            .arg("--pipe")
            .arg(r"\\.\pipe\omsubsys-abc")
            .environment(Environment::new())
            .env("OMSUBSYS_TOKEN", secret);
        let command = command_text(&spec);
        assert!(!command.contains(secret));
        assert!(!format!("{spec:?}").contains(secret));
        let block = spec.encoded_environment().unwrap();
        let block_text = String::from_utf16(&block).unwrap();
        assert!(block_text.contains("OMSUBSYS_TOKEN="));
        // Environment values are redacted from Debug output.
        assert!(!format!("{:?}", spec.environment_ref()).contains(secret));
    }

    #[cfg(not(windows))]
    #[test]
    fn launch_is_unsupported_off_windows() {
        let spec = ProcessSpec::new("prog");
        assert_eq!(spawn(&spec).unwrap_err().kind(), io::ErrorKind::Unsupported);
    }

    #[cfg(windows)]
    mod windows {
        use super::*;

        #[test]
        fn launched_child_gets_sanitized_environment_and_exits_cleanly() {
            let ok =
                std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
            let cmd = PathBuf::from(ok).join("System32").join("cmd.exe");

            // Pick an allowlisted variable present in the parent so the child
            // can prove it does not inherit arbitrary parent variables.
            let Some(leaked_name) = std::env::vars_os()
                .map(|(key, _)| key)
                .filter(|key| !is_sanitized_variable(key))
                .filter_map(|key| {
                    key.to_str().and_then(|name| {
                        let safe = !name.is_empty()
                            && name
                                .bytes()
                                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
                        safe.then(|| name.to_owned())
                    })
                })
                .next()
            else {
                panic!("expected at least one non-allowlisted parent environment variable");
            };
            let command = format!(
                "if not defined OMSUBSYS_WINDOWS_ENV_PROBE exit 7&if defined {leaked_name} exit 9&exit 0"
            );
            let spec = ProcessSpec::new(cmd)
                .args(["/d", "/c", command.as_str()])
                .env("OMSUBSYS_WINDOWS_ENV_PROBE", "clean");
            assert!(spec.args_iter().iter().all(|arg| {
                !arg.to_string_lossy()
                    .contains("OMSUBSYS_WINDOWS_ENV_PROBE=clean")
            }));
            let child = spawn(&spec).unwrap();
            assert_ne!(child.id(), 0);
            let code = child.wait().unwrap();
            assert_eq!(
                code, 0,
                "child exit code {code}: 7=missing marker, 9=leaked env"
            );
        }

        #[test]
        fn failed_spawn_reports_an_error() {
            let missing = std::env::temp_dir().join("omsubsys-definitely-missing.exe");
            let spec = ProcessSpec::new(missing);
            assert!(spawn(&spec).is_err());
        }
    }
}
