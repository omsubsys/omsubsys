#![forbid(unsafe_op_in_unsafe_fn)]
//! Windows APIs for owner-only AppData, DPAPI secrets, local IPC and supervised processes.
//!
//! Windows-only operations return [`std::io::ErrorKind::Unsupported`] on other platforms.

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
pub use random::{encode_hex, generate_secret, random_bytes, random_token};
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
