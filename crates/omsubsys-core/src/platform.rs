//! Platform adapter boundary for the host environment.
use crate::{host::Host, host_model::ResolvedEndpoint};
use std::{
    fs::Metadata,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshMode {
    Interactive,
    Probe,
    Tty,
}

/// A platform-owned transport child process handle.
///
/// The core transport polls [`try_wait`](Self::try_wait) and calls
/// [`terminate`](Self::terminate) when a task is cancelled or dropped. Windows
/// implementations own the child and its descendants in a kill-on-close Job
/// Object.
pub trait ProcessHandle: Send + Sync {
    /// Non-blocking status check. `Ok(None)` means still running;
    /// `Ok(Some(code))` means exited with `code` (`None` when no numeric exit
    /// status is available, for example a process killed by a signal).
    fn try_wait(&self) -> io::Result<Option<Option<i32>>>;
    /// Terminate the child and any platform-owned descendants.
    fn terminate(&self) -> io::Result<()>;
    /// Operating-system process id when available.
    fn id(&self) -> Option<u32> {
        None
    }
}

/// Piped stdio and lifecycle handle for a spawned transport child.
pub struct ChildPipes {
    pub stdin: Box<dyn Write + Send>,
    pub stdout: Box<dyn Read + Send>,
    pub stderr: Box<dyn Read + Send>,
    pub process: Arc<dyn ProcessHandle>,
}

struct StdProcess(Mutex<Child>);

impl ProcessHandle for StdProcess {
    fn try_wait(&self) -> io::Result<Option<Option<i32>>> {
        let mut child = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        child
            .try_wait()
            .map(|status| status.map(|status| status.code()))
    }

    fn terminate(&self) -> io::Result<()> {
        let mut child = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        child.kill()
    }

    fn id(&self) -> Option<u32> {
        Some(
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .id(),
        )
    }
}

/// Spawn `command` with piped stdio using the standard library.
pub fn spawn_std(mut command: Command) -> io::Result<ChildPipes> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("child stdin pipe is missing"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("child stdout pipe is missing"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("child stderr pipe is missing"))?;
    let process: Arc<dyn ProcessHandle> = Arc::new(StdProcess(Mutex::new(child)));
    Ok(ChildPipes {
        stdin: Box::new(stdin),
        stdout: Box::new(stdout),
        stderr: Box::new(stderr),
        process,
    })
}

/// Host services that differ between macOS and Windows clients.
///
/// The core never invokes `/usr/bin/ssh`, reads `/dev/urandom`, chooses a
/// platform config path or applies Unix file modes directly.
pub trait Platform: Send + Sync {
    /// Cryptographically random lowercase hex token (32 characters).
    fn token(&self) -> io::Result<String>;
    fn ssh_command(&self, host: &Host, mode: SshMode) -> Command;
    /// Build SSH arguments from a resolved endpoint, including resolved VM
    /// addresses and any identity/known_hosts/host-key-alias options.
    ///
    /// For dynamic VM endpoints (`endpoint.dynamic`), implementations must emit
    /// strict host-key options: `StrictHostKeyChecking=yes`,
    /// `HostKeyAlgorithms=ssh-ed25519`, `UpdateHostKeys=no`,
    /// `GlobalKnownHostsFile` disabled (`/dev/null` on Unix, `NUL` on Windows),
    /// `BatchMode=yes`, `IdentityAgent=none`, `IdentitiesOnly=yes`,
    /// `UserKnownHostsFile` pointing at the per-VM `known_hosts_file`, and
    /// `HostKeyAlias` when present. Static SSH commands must keep the platform's
    /// existing defaults: macOS leaves OpenSSH's default identity and
    /// known_hosts handling unchanged, while the Windows adapter applies its
    /// strict per-machine batch/key-only config and dedicated known_hosts
    /// policy (see `crates/omsubsys-windows-ssh`).
    fn ssh_endpoint_command(&self, endpoint: &ResolvedEndpoint, mode: SshMode) -> Command;
    /// Fallible variant of [`ssh_endpoint_command`](Self::ssh_endpoint_command).
    ///
    /// Platforms that generate per-machine configuration before launching SSH
    /// should return preparation errors here instead of falling back to a bare
    /// command. The default adapts the infallible method for existing
    /// platforms.
    fn try_ssh_endpoint_command(
        &self,
        endpoint: &ResolvedEndpoint,
        mode: SshMode,
    ) -> io::Result<Command> {
        Ok(self.ssh_endpoint_command(endpoint, mode))
    }
    /// Directory holding VM client identity files and per-VM known_hosts pins.
    fn vm_ssh_directory(&self) -> PathBuf;
    /// The selected-target file path; guest-server markers sit beside it.
    fn config_path(&self) -> PathBuf;
    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()>;
    fn create_private_dir(&self, path: &Path) -> io::Result<()>;
    /// Whether `path`/`metadata` name a private file according to the platform
    /// policy. Unix checks owner-only mode bits; Windows verifies a regular
    /// non-reparse file with an owner-only protected DACL (see the
    /// `omsubsys_windows::path_has_owner_only_acl` equivalent in the Windows
    /// adapter).
    fn private_file(&self, path: &Path, metadata: &Metadata) -> bool;
    /// Spawn a transport command with piped stdio.
    ///
    /// The default uses the standard library's `Command::spawn` with piped
    /// stdio. Platforms that own child processes (Windows Job Objects,
    /// `CREATE_NO_WINDOW`) override this and wrap the returned pipes/process.
    fn spawn(&self, command: Command) -> io::Result<ChildPipes> {
        spawn_std(command)
    }
}
