#![forbid(unsafe_op_in_unsafe_fn)]
//! Windows OpenSSH adapter for [`omsubsys_core::platform::Platform`].
//!
//! Static SSH targets can use the user's OpenSSH aliases, jump hosts and agent.
//! Managed VMs use a dedicated identity and pinned host key. Both use strict
//! host-key checking and key-only authentication.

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
