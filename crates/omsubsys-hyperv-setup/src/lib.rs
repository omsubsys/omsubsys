#![forbid(unsafe_op_in_unsafe_fn)]
//! Hyper-V capability checks and one-time setup.
//!
//! The launcher checks prerequisites and keeps setup state across a restart
//! or sign-out. The UAC helper enables Hyper-V and grants the current user
//! VM management rights.

pub mod evaluate;
pub mod helper;
pub mod model;
pub mod probe;
pub mod state;
pub mod uac;

#[cfg(windows)]
mod windows_ops;

pub use evaluate::evaluate_host;
pub use helper::{
    HelperCommand, HelperError, HelperExitStatus, HelperOperations, HelperResult, HelperStatus,
    execute_helper, parse_helper_args, run_helper_cli, run_native_helper,
};
pub use model::{
    CapabilityIssue, CapabilityReport, CapabilityStatus, DiskStatus, FeatureState, FeatureStatus,
    HostArchitecture, HostSnapshot, IssueCode, MemoryStatus, PolicyStatus, ServiceState,
    ServiceStatus, UserStatus, WindowsEdition,
};
pub use probe::{ProbeError, probe_host};
pub use state::{
    AppDataSetupStore, FileSetupStore, SetupError, SetupErrorCode, SetupMachine, SetupRecord,
    SetupState, SetupStore, UnsupportedReason, map_helper_error_to_setup, map_uac_error_to_setup,
};
pub use uac::{ElevatedProcess, UacLaunch, UacLaunchError, build_uac_launch};
