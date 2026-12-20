#![forbid(unsafe_op_in_unsafe_fn)]
//! Hyper-V host capability checks and an elevated one-time setup helper.
//!
//! Management of local Hyper-V VMs needs elevation once (enabling Windows
//! optional features and granting the current user VM-management rights), but
//! the omsubsys launcher and viewer must stay at medium integrity. This crate
//! keeps that boundary in three parts:
//!
//! * [`model`] and [`evaluate`] define a pure [`model::HostSnapshot`] and
//!   [`model::CapabilityReport`] evaluator. Every unsupported or incomplete
//!   state produces a specific explanation and next action; Home and
//!   policy-blocked PCs keep SSH machines but report local VMs unavailable.
//! * [`state`] is the setup state machine (`NotChecked`, `Unsupported`,
//!   `NeedsElevation`, `Enabling`, `AwaitingReboot`, `AwaitingSignOut`,
//!   `Ready`, `Error`) with restart/sign-out tracking and safe JSON
//!   persistence under owner-only AppData.
//! * [`helper`], [`uac`] and [`windows_ops`] define the fixed helper argument
//!   surface (`--status`, `--enable-hyperv`, `--grant-user`, `--setup`), the
//!   `ShellExecuteExW("runas")` launcher used by the unelevated app, and the
//!   one-shot elevated DISM/group-membership operations.
//!
//! The Windows probe in [`probe`] uses non-localized Windows APIs (registry,
//! WMI `Win32_OptionalFeature`, Service Control Manager, token/group APIs and
//! memory/disk APIs); off Windows it returns
//! [`probe::ProbeError::UnsupportedPlatform`]. See `README.md` for the fixed
//! CLI, security properties and what still requires Windows 11 hardware
//! validation.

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
