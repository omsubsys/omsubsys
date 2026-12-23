//! Tracks Hyper-V setup across reboots and sign-outs.
//!
//! [`FileSetupStore`] uses a caller-supplied path. [`AppDataSetupStore`] uses owner-only AppData.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::helper::{HelperError, HelperExitStatus, decode_exit_code};
use crate::model::{CapabilityReport, CapabilityStatus, IssueCode};
use crate::uac::UacLaunchError;
use omsubsys_windows::AppData;

/// Schema version of the persisted setup-state record.
pub const SETUP_RECORD_SCHEMA_VERSION: u32 = 1;
/// Relative AppData file used by [`AppDataSetupStore`].
pub const SETUP_STATE_FILE: &str = "hyperv-setup.json";
const APP_DATA_PRODUCT: &str = "omsubsys";

/// Why local VMs are unsupported on this host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsupportedReason {
    WindowsEditionHome,
    WindowsEditionUnsupported,
    UnsupportedArchitecture,
    UnsupportedWindowsBuild,
    PolicyBlocked,
    FirmwareVirtualizationDisabled,
    LowMemory,
    LowDisk,
    Other,
}

/// Structured setup failure codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupErrorCode {
    HelperNotElevated,
    HelperCancelled,
    HelperUsage,
    HelperUnsupportedHost,
    HelperUnsupportedPlatform,
    HelperPolicyBlocked,
    HelperInvalidProgram,
    HelperSpawnFailed,
    HelperWaitFailed,
    HelperUnknownExitCode,
    EnableFailed,
    GrantFailed,
    ProbeFailed,
    StateIo,
    InvalidState,
    InvalidTransition,
}

/// Explicit state of the one-time Hyper-V setup flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SetupState {
    NotChecked,
    Unsupported {
        reason: UnsupportedReason,
    },
    NeedsElevation,
    Enabling,
    AwaitingReboot,
    AwaitingSignOut,
    Ready,
    Error {
        code: SetupErrorCode,
        message: String,
    },
}

/// Persisted setup progress including restart/sign-out requirements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupRecord {
    pub schema_version: u32,
    pub state: SetupState,
    pub reboot_required: bool,
    pub sign_out_required: bool,
}

impl Default for SetupRecord {
    fn default() -> Self {
        Self::new()
    }
}

impl SetupRecord {
    pub fn new() -> Self {
        Self {
            schema_version: SETUP_RECORD_SCHEMA_VERSION,
            state: SetupState::NotChecked,
            reboot_required: false,
            sign_out_required: false,
        }
    }

    /// Validate schema version before trusting persisted state.
    pub fn validate(&self) -> Result<(), SetupError> {
        if self.schema_version != SETUP_RECORD_SCHEMA_VERSION {
            return Err(SetupError::InvalidRecord(format!(
                "unsupported setup record schema_version {}, expected {}",
                self.schema_version, SETUP_RECORD_SCHEMA_VERSION
            )));
        }
        Ok(())
    }
}

/// Structured state-machine / persistence errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupError {
    InvalidRecord(String),
    Io(String),
    UnsupportedPlatform,
    InvalidTransition {
        from: SetupState,
        action: &'static str,
    },
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRecord(message) => write!(f, "invalid setup record: {message}"),
            Self::Io(message) => write!(f, "setup state I/O error: {message}"),
            Self::UnsupportedPlatform => {
                f.write_str("setup state storage is only supported on Windows")
            }
            Self::InvalidTransition { from, action } => {
                write!(f, "cannot {action} while setup state is {from:?}")
            }
        }
    }
}

impl std::error::Error for SetupError {}

/// Safe persistence boundary for the setup record.
pub trait SetupStore {
    fn load(&self) -> Result<Option<SetupRecord>, SetupError>;
    fn save(&self, record: &SetupRecord) -> Result<(), SetupError>;
}

/// JSON file store at an explicit path (atomic temp file + rename).
#[derive(Debug, Clone)]
pub struct FileSetupStore {
    path: PathBuf,
}

impl FileSetupStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl SetupStore for FileSetupStore {
    fn load(&self) -> Result<Option<SetupRecord>, SetupError> {
        match fs::read(&self.path) {
            Ok(bytes) => parse_record(&bytes).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(map_io_error(error)),
        }
    }

    fn save(&self, record: &SetupRecord) -> Result<(), SetupError> {
        record.validate()?;
        let json = serde_json::to_vec_pretty(record)
            .map_err(|error| SetupError::InvalidRecord(error.to_string()))?;
        let file_name = self
            .path
            .file_name()
            .ok_or_else(|| SetupError::Io("setup state path has no file name".to_owned()))?;
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(map_io_error)?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut temp_name = file_name.to_os_string();
        temp_name.push(format!(".{}.{nanos}.{serial}.tmp", std::process::id()));
        let temp_path = parent.join(temp_name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(map_io_error)?;
        let write_result = file.write_all(&json).and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(map_io_error(error));
        }
        if let Err(error) = fs::rename(&temp_path, &self.path) {
            let _ = fs::remove_file(&temp_path);
            return Err(map_io_error(error));
        }
        Ok(())
    }
}

/// Owner-only AppData store backed by `omsubsys-windows` ACL-protected files.
#[derive(Debug)]
pub struct AppDataSetupStore {
    app: AppData,
}

impl AppDataSetupStore {
    pub fn open() -> Result<Self, SetupError> {
        let app = AppData::open(APP_DATA_PRODUCT).map_err(map_io_error)?;
        Ok(Self { app })
    }

    pub fn root(&self) -> &Path {
        self.app.root()
    }
}

impl SetupStore for AppDataSetupStore {
    fn load(&self) -> Result<Option<SetupRecord>, SetupError> {
        match self.app.read_file(SETUP_STATE_FILE) {
            Ok(bytes) => parse_record(&bytes).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(map_io_error(error)),
        }
    }

    fn save(&self, record: &SetupRecord) -> Result<(), SetupError> {
        record.validate()?;
        let json = serde_json::to_vec_pretty(record)
            .map_err(|error| SetupError::InvalidRecord(error.to_string()))?;
        self.app
            .write_file(SETUP_STATE_FILE, &json)
            .map_err(map_io_error)?;
        Ok(())
    }
}

fn parse_record(bytes: &[u8]) -> Result<SetupRecord, SetupError> {
    let record: SetupRecord = serde_json::from_slice(bytes)
        .map_err(|error| SetupError::InvalidRecord(format!("malformed JSON: {error}")))?;
    record.validate()?;
    Ok(record)
}

fn map_io_error(error: io::Error) -> SetupError {
    if error.kind() == io::ErrorKind::Unsupported {
        SetupError::UnsupportedPlatform
    } else {
        SetupError::Io(error.to_string())
    }
}

/// Map a report's unsupported issues to a stable persisted reason.
pub fn unsupported_reason(report: &CapabilityReport) -> Option<UnsupportedReason> {
    if report.status != CapabilityStatus::Unsupported {
        return None;
    }
    let reason = report
        .issues
        .iter()
        .find_map(|issue| match issue.code {
            IssueCode::WindowsEditionHome => Some(UnsupportedReason::WindowsEditionHome),
            IssueCode::WindowsEditionUnsupported => {
                Some(UnsupportedReason::WindowsEditionUnsupported)
            }
            IssueCode::UnsupportedArchitecture => Some(UnsupportedReason::UnsupportedArchitecture),
            IssueCode::UnsupportedWindowsBuild => Some(UnsupportedReason::UnsupportedWindowsBuild),
            IssueCode::VmCreationDeniedByPolicy | IssueCode::AppLockerBlocksHyperV => {
                Some(UnsupportedReason::PolicyBlocked)
            }
            IssueCode::FirmwareVirtualizationDisabled => {
                Some(UnsupportedReason::FirmwareVirtualizationDisabled)
            }
            IssueCode::LowMemory => Some(UnsupportedReason::LowMemory),
            IssueCode::LowDisk => Some(UnsupportedReason::LowDisk),
            _ => None,
        })
        .unwrap_or(UnsupportedReason::Other);
    Some(reason)
}

/// Pure setup state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupMachine {
    record: SetupRecord,
    helper_in_flight: bool,
}

impl Default for SetupMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl SetupMachine {
    pub fn new() -> Self {
        Self {
            record: SetupRecord::new(),
            helper_in_flight: false,
        }
    }

    pub fn from_record(record: SetupRecord) -> Result<Self, SetupError> {
        record.validate()?;
        Ok(Self {
            record,
            helper_in_flight: false,
        })
    }

    pub fn load(store: &dyn SetupStore) -> Result<Self, SetupError> {
        match store.load()? {
            Some(record) => Self::from_record(record),
            None => Ok(Self::new()),
        }
    }

    pub fn save(&self, store: &dyn SetupStore) -> Result<(), SetupError> {
        store.save(&self.record)
    }

    pub fn record(&self) -> &SetupRecord {
        &self.record
    }

    pub fn state(&self) -> &SetupState {
        &self.record.state
    }

    /// Apply a fresh capability report, replacing any prior unsupported state
    /// when the operator has remedied the cause, and resuming reboot/sign-out
    /// requirements without re-elevating unnecessarily. A probe during this
    /// process's active helper run leaves the setup state unchanged.
    pub fn on_probe(&mut self, report: &CapabilityReport) -> &SetupState {
        if self.helper_in_flight {
            return &self.record.state;
        }
        let (state, reboot_required, sign_out_required) = next_state(&self.record, report);
        self.record.state = state;
        self.record.reboot_required = reboot_required;
        self.record.sign_out_required = sign_out_required;
        &self.record.state
    }

    /// Apply a probe report and persist the resulting record.
    pub fn on_probe_and_save(
        &mut self,
        report: &CapabilityReport,
        store: &dyn SetupStore,
    ) -> Result<&SetupState, SetupError> {
        self.on_probe(report);
        self.save(store)?;
        Ok(&self.record.state)
    }

    /// Begin the elevated one-time setup. Only valid from `NeedsElevation`;
    /// `Ready`/`Unsupported`/in-progress states fail closed instead of
    /// launching a duplicate UAC prompt.
    pub fn begin_setup(&mut self) -> Result<(), SetupError> {
        match self.record.state {
            SetupState::NeedsElevation => {
                self.record.state = SetupState::Enabling;
                self.helper_in_flight = true;
                Ok(())
            }
            ref other => Err(SetupError::InvalidTransition {
                from: other.clone(),
                action: "begin_setup",
            }),
        }
    }

    /// Apply the structured exit status of the elevated helper. Valid only
    /// while `Enabling`.
    pub fn on_helper_exit(&mut self, status: &HelperExitStatus) -> Result<&SetupState, SetupError> {
        if self.record.state != SetupState::Enabling {
            return Err(SetupError::InvalidTransition {
                from: self.record.state.clone(),
                action: "on_helper_exit",
            });
        }
        if !status.success {
            return self.on_failure(
                SetupErrorCode::EnableFailed,
                "helper reported failure exit status",
            );
        }
        self.helper_in_flight = false;
        if status.reboot_required {
            self.record.state = SetupState::AwaitingReboot;
            self.record.reboot_required = true;
            self.record.sign_out_required = status.sign_out_required;
        } else if status.sign_out_required {
            self.record.state = SetupState::AwaitingSignOut;
            self.record.reboot_required = false;
            self.record.sign_out_required = true;
        } else {
            self.record.state = SetupState::Ready;
            self.record.reboot_required = false;
            self.record.sign_out_required = false;
        }
        Ok(&self.record.state)
    }

    /// Record a failure (UAC cancellation, helper error, probe error).
    pub fn on_failure(
        &mut self,
        code: SetupErrorCode,
        message: impl Into<String>,
    ) -> Result<&SetupState, SetupError> {
        self.helper_in_flight = false;
        self.record.state = SetupState::Error {
            code,
            message: message.into(),
        };
        self.record.reboot_required = false;
        self.record.sign_out_required = false;
        Ok(&self.record.state)
    }

    /// Decode and apply a helper process exit code while `Enabling`.
    ///
    /// Success codes update reboot/sign-out requirements; failure codes map
    /// to their distinct [`SetupErrorCode`] via [`map_helper_error_to_setup`]
    /// and move the state to `Error`.
    pub fn on_helper_exit_code(&mut self, code: i32) -> Result<&SetupState, SetupError> {
        match decode_exit_code(code) {
            Ok(status) => self.on_helper_exit(&status),
            Err(error) => {
                self.require_enabling("on_helper_exit_code")?;
                let setup_code = map_helper_error_to_setup(&error);
                self.on_failure(setup_code, error.to_string())
            }
        }
    }

    /// Apply a failed UAC launch/wait while `Enabling`.
    ///
    /// Cancellation, invalid helper path, spawn failure, wait failure and
    /// unsupported platform each keep a distinct [`SetupErrorCode`] via
    /// [`map_uac_error_to_setup`].
    pub fn on_launch_failure(&mut self, error: &UacLaunchError) -> Result<&SetupState, SetupError> {
        self.require_enabling("on_launch_failure")?;
        let setup_code = map_uac_error_to_setup(error);
        self.on_failure(setup_code, error.to_string())
    }

    fn require_enabling(&self, action: &'static str) -> Result<(), SetupError> {
        if self.record.state == SetupState::Enabling {
            Ok(())
        } else {
            Err(SetupError::InvalidTransition {
                from: self.record.state.clone(),
                action,
            })
        }
    }
}

/// Map a decoded helper failure to its persisted setup error code.
///
/// Exit-code mapping: 2 -> `HelperUsage`, 3 -> `HelperNotElevated`,
/// 4 -> `HelperUnsupportedHost`, 20 -> `EnableFailed`, 21 -> `GrantFailed`,
/// 22 -> `HelperPolicyBlocked`, 23 -> `ProbeFailed`; unknown codes map to
/// `HelperUnknownExitCode`. `HelperError::UnsupportedPlatform` maps to
/// `HelperUnsupportedPlatform`.
pub fn map_helper_error_to_setup(error: &HelperError) -> SetupErrorCode {
    match error {
        HelperError::InvalidArguments(_) => SetupErrorCode::HelperUsage,
        HelperError::NotElevated => SetupErrorCode::HelperNotElevated,
        HelperError::UnsupportedPlatform => SetupErrorCode::HelperUnsupportedPlatform,
        HelperError::UnsupportedHost(_) => SetupErrorCode::HelperUnsupportedHost,
        HelperError::PolicyBlocked(_) => SetupErrorCode::HelperPolicyBlocked,
        HelperError::ProbeFailed(_) => SetupErrorCode::ProbeFailed,
        HelperError::EnableFailed(_) => SetupErrorCode::EnableFailed,
        HelperError::GrantFailed(_) => SetupErrorCode::GrantFailed,
        HelperError::UnknownExitCode(_) => SetupErrorCode::HelperUnknownExitCode,
    }
}

/// Map a UAC launch/wait error to its persisted setup error code.
///
/// `Cancelled` -> `HelperCancelled`, `InvalidProgram` ->
/// `HelperInvalidProgram`, `Spawn` -> `HelperSpawnFailed`, `Wait` ->
/// `HelperWaitFailed`, `UnsupportedPlatform` -> `HelperUnsupportedPlatform`.
pub fn map_uac_error_to_setup(error: &UacLaunchError) -> SetupErrorCode {
    match error {
        UacLaunchError::InvalidProgram(_) => SetupErrorCode::HelperInvalidProgram,
        UacLaunchError::Cancelled => SetupErrorCode::HelperCancelled,
        UacLaunchError::Spawn(_) => SetupErrorCode::HelperSpawnFailed,
        UacLaunchError::Wait(_) => SetupErrorCode::HelperWaitFailed,
        UacLaunchError::UnsupportedPlatform => SetupErrorCode::HelperUnsupportedPlatform,
    }
}

fn next_state(previous: &SetupRecord, report: &CapabilityReport) -> (SetupState, bool, bool) {
    if let Some(reason) = unsupported_reason(report) {
        return (SetupState::Unsupported { reason }, false, false);
    }
    match report.status {
        CapabilityStatus::Ready => (SetupState::Ready, false, false),
        CapabilityStatus::SetupRequired => {
            // A user who was granted Hyper-V Administrators rights may still
            // be waiting for sign-out; don't prompt UAC again while persisted
            // state proves the grant happened.
            let waiting_for_rights = report.issues.iter().any(|issue| {
                matches!(
                    issue.code,
                    IssueCode::UserLacksVmManagementRights | IssueCode::SignOutPending
                )
            }) && report.issues.iter().all(|issue| {
                matches!(
                    issue.code,
                    IssueCode::UserLacksVmManagementRights
                        | IssueCode::SignOutPending
                        | IssueCode::RequiredServiceNotRunning
                )
            });
            if previous.state == SetupState::AwaitingSignOut
                && previous.sign_out_required
                && waiting_for_rights
            {
                (SetupState::AwaitingSignOut, false, true)
            } else {
                (SetupState::NeedsElevation, false, false)
            }
        }
        CapabilityStatus::RebootRequired => {
            // Keep a pending sign-out requirement across the restart.
            let keep_sign_out =
                previous.state == SetupState::AwaitingReboot && previous.sign_out_required;
            (SetupState::AwaitingReboot, true, keep_sign_out)
        }
        CapabilityStatus::SignOutRequired => (SetupState::AwaitingSignOut, false, true),
        CapabilityStatus::Unsupported => (
            SetupState::Unsupported {
                reason: UnsupportedReason::Other,
            },
            false,
            false,
        ),
        CapabilityStatus::Unknown => {
            let message = report
                .issues
                .iter()
                .find(|issue| issue.code == IssueCode::HyperVFeatureStateUnknown)
                .map(|issue| issue.explanation.clone())
                .unwrap_or_else(|| "host feature state could not be determined".to_owned());
            (
                SetupState::Error {
                    code: SetupErrorCode::ProbeFailed,
                    message,
                },
                false,
                false,
            )
        }
    }
}
