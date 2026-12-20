//! Platform adapter boundary for the host environment.
use crate::{host::Host, host_model::ResolvedEndpoint};
use std::{
    fs::Metadata,
    io,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshMode {
    Interactive,
    Probe,
    Tty,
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
    /// `HostKeyAlias` when present. Static SSH commands must keep existing
    /// OpenSSH defaults unchanged.
    fn ssh_endpoint_command(&self, endpoint: &ResolvedEndpoint, mode: SshMode) -> Command;
    /// Directory holding VM client identity files and per-VM known_hosts pins.
    fn vm_ssh_directory(&self) -> PathBuf;
    /// The selected-target file path; guest-server markers sit beside it.
    fn config_path(&self) -> PathBuf;
    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()>;
    fn create_private_dir(&self, path: &Path) -> io::Result<()>;
    fn private_file(&self, metadata: &Metadata) -> bool;
}
