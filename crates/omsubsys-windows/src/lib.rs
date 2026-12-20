#![forbid(unsafe_op_in_unsafe_fn)]
//! Windows-native security primitives shared by the omsubsys launcher and viewer.
//!
//! The crate deliberately keeps security-sensitive Windows code in one library
//! so neither UI reimplements ACLs, DPAPI, named pipes or process creation:
//!
//! * [`appdata`] resolves `FOLDERID_LocalAppData`, creates owner-only directories
//!   and atomically writes files with an explicit protected DACL and the
//!   current user as owner.
//! * [`secret`] protects generated VM/sudo secrets with per-user DPAPI and keeps
//!   plaintext in redacted, zeroizing wrappers. SSH private keys can be locked
//!   down with [`protect_ssh_private_key`].
//! * [`random`] generates cryptographically random bytes and 256-bit hex tokens
//!   with `BCryptGenRandom`.
//! * [`lock`] provides current-user-only named mutexes for cross-process
//!   critical sections with kernel-managed release on process exit.
//! * [`pipe`] provides per-run, unguessable named pipes restricted to the
//!   current user, with peer identity validation via
//!   `ImpersonateNamedPipeClient` + `OpenThreadToken` and `RevertToSelf` on
//!   every path. The DACL and peer check are the authorization boundary; the
//!   random pipe name prevents guessing and squatting.
//! * [`process`] launches helper/viewer processes with a sanitized environment,
//!   no inherited handles, `CREATE_NO_WINDOW`, and a kill-on-close Job Object.
//!
//! On non-Windows hosts the portable validation and encoding helpers compile
//! and are unit tested; Windows syscalls return
//! [`std::io::ErrorKind::Unsupported`]. See `README.md` for the threat model and
//! what still needs Windows runtime coverage.

#[cfg(windows)]
mod acl;
#[cfg(any(windows, test))]
mod acl_bounds;
pub mod appdata;
#[cfg(windows)]
mod dpapi;
pub mod lock;
pub mod pipe;
pub mod process;
pub mod random;
pub mod secret;
#[cfg(windows)]
mod sys;

pub use appdata::{
    AppData, app_data_root, local_app_data_dir, path_has_owner_only_acl, protect_owner_only,
    protect_ssh_private_key, verify_owner_only, write_private_file,
};
pub use lock::NamedMutex;
pub use pipe::{PipeClient, PipeConnection, PipeEndpoint, PipeServer};
pub use process::{ChildProcess, Environment, ProcessSpec, encode_environment_block, spawn};
pub use random::{generate_secret, random_bytes, random_token};
pub use secret::{
    Secret, SecretString, protect_secret, read_protected_secret, unprotect_secret,
    write_protected_secret,
};

#[cfg(not(windows))]
pub(crate) fn unsupported(operation: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        format!("{operation} is only supported on Windows"),
    )
}
