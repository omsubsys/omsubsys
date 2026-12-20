#![forbid(unsafe_op_in_unsafe_fn)]
//! Windows OpenSSH transport adapter for omsubsys.
//!
//! [`WindowsSshPlatform`] implements [`omsubsys_core::platform::Platform`] for
//! Windows:
//!
//! * Locates Windows OpenSSH (`%SystemRoot%\System32\OpenSSH\ssh.exe` first,
//!   then `PATH`) and returns a structured [`SshError::OpenSshNotFound`] when
//!   it is absent.
//! * Generates a strict per-machine SSH configuration under owner-only
//!   `%LOCALAPPDATA%\omsubsys` app data using [`omsubsys_windows::AppData`],
//!   including the user's SSH config (aliases and jump hosts) for static SSH
//!   hosts and never for VMs.
//! * Enforces `StrictHostKeyChecking=yes`, `BatchMode=yes`, `IdentitiesOnly=yes`,
//!   key-only authentication, `ControlMaster=no`/`ControlPath=none` and
//!   `UpdateHostKeys=no`, with dedicated per-machine known_hosts files plus the
//!   user's existing `known_hosts` for static SSH hosts. Dynamic VM endpoints
//!   additionally pin `HostKeyAlgorithms=ssh-ed25519`, `IdentityAgent=none` and
//!   `HostKeyAlias` from the machine identity. There is no trust-on-first-use
//!   path.
//! * Supports user SSH aliases/jump hosts, the Windows OpenSSH agent named pipe
//!   (`\\.\pipe\openssh-ssh-agent` via `IdentityAgent`) and dedicated VM
//!   identities.
//! * Spawns SSH without a console window through [`omsubsys_windows::process`],
//!   owns every child in a kill-on-close Job Object, captures bounded stderr for
//!   diagnostics, and exposes poll-based operations with structured
//!   cancellation/timeout errors that never block the UI thread.
//! * Reuses core [`omsubsys_core::platform::Platform`] flows: POSIX guest
//!   quoting, direct x11-bridge catalogue/stream commands and the OMS-8
//!   [`omsubsys_core::host_model`] endpoint/identity model.
//!
//! See `README.md` for security properties, fixture test invocation and
//! remaining OMS-11/OMS-16 integration work.

pub mod error;
pub mod known_hosts;
mod operation;
mod platform;

pub use error::{STDERR_TAIL_LIMIT, SshError, SshErrorKind, classify_failure, stderr_tail};
pub use known_hosts::{
    format_known_hosts_entry, host_pattern, validate_known_hosts_contents,
    validate_known_hosts_for_pattern,
};
pub use operation::SshOperation;
pub use platform::{
    AgentSetting, DEFAULT_PRODUCT, PreparedMachine, WINDOWS_AGENT_PIPE, WindowsSshOptions,
    WindowsSshPlatform, find_openssh, locate_openssh,
};
