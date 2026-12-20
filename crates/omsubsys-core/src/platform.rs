//! Platform adapter boundary for the host environment.
use crate::host::Host;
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
    /// The selected-target file path; guest-server markers sit beside it.
    fn config_path(&self) -> PathBuf;
    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()>;
    fn create_private_dir(&self, path: &Path) -> io::Result<()>;
    fn private_file(&self, metadata: &Metadata) -> bool;
}
