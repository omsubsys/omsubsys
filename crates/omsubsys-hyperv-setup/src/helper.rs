//! Fixed commands for the elevated Hyper-V setup helper.
//!
//! The helper checks elevation before enabling features or changing group membership.

use std::ffi::{OsStr, OsString};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::model::{CapabilityReport, CapabilityStatus, HostSnapshot, IssueCode};

/// Fixed usage string documented in the crate README.
pub const HELPER_USAGE: &str =
    "usage: omsubsys-hyperv-helper (--status | --enable-hyperv | --grant-user | --setup)";

pub const EXIT_OK: i32 = 0;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_NOT_ELEVATED: i32 = 3;
pub const EXIT_UNSUPPORTED_HOST: i32 = 4;
pub const EXIT_REBOOT_REQUIRED: i32 = 10;
pub const EXIT_SIGN_OUT_REQUIRED: i32 = 11;
pub const EXIT_REBOOT_AND_SIGN_OUT_REQUIRED: i32 = 12;
pub const EXIT_ENABLE_FAILED: i32 = 20;
pub const EXIT_GRANT_FAILED: i32 = 21;
pub const EXIT_POLICY_BLOCKED: i32 = 22;
pub const EXIT_PROBE_FAILED: i32 = 23;
pub const EXIT_UNKNOWN_FAILURE: i32 = 24;

/// The complete fixed helper command surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HelperCommand {
    Status,
    EnableHyperV,
    GrantUser,
    Setup,
}

impl HelperCommand {
    pub const ALL: [Self; 4] = [
        Self::Status,
        Self::EnableHyperV,
        Self::GrantUser,
        Self::Setup,
    ];

    /// Exact fixed CLI flag passed to the helper.
    pub const fn flag(self) -> &'static str {
        match self {
            Self::Status => "--status",
            Self::EnableHyperV => "--enable-hyperv",
            Self::GrantUser => "--grant-user",
            Self::Setup => "--setup",
        }
    }
}

/// Errors from argument parsing, elevation checks, preflight or helper actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "error", content = "message", rename_all = "snake_case")]
pub enum HelperError {
    InvalidArguments(String),
    NotElevated,
    UnsupportedPlatform,
    UnsupportedHost(String),
    PolicyBlocked(String),
    ProbeFailed(String),
    EnableFailed(String),
    GrantFailed(String),
    UnknownExitCode(i32),
}

impl HelperError {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::InvalidArguments(_) => EXIT_USAGE,
            Self::NotElevated => EXIT_NOT_ELEVATED,
            Self::UnsupportedPlatform | Self::UnsupportedHost(_) => EXIT_UNSUPPORTED_HOST,
            Self::PolicyBlocked(_) => EXIT_POLICY_BLOCKED,
            Self::ProbeFailed(_) => EXIT_PROBE_FAILED,
            Self::EnableFailed(_) => EXIT_ENABLE_FAILED,
            Self::GrantFailed(_) => EXIT_GRANT_FAILED,
            Self::UnknownExitCode(_) => EXIT_UNKNOWN_FAILURE,
        }
    }
}

impl fmt::Display for HelperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArguments(message) => write!(f, "invalid arguments: {message}"),
            Self::NotElevated => f.write_str("helper process is not elevated"),
            Self::UnsupportedPlatform => f.write_str("helper is only supported on Windows"),
            Self::UnsupportedHost(message) => write!(f, "unsupported host: {message}"),
            Self::PolicyBlocked(message) => write!(f, "blocked by policy: {message}"),
            Self::ProbeFailed(message) => write!(f, "host probe failed: {message}"),
            Self::EnableFailed(message) => write!(f, "enabling Hyper-V failed: {message}"),
            Self::GrantFailed(message) => {
                write!(f, "granting VM management rights failed: {message}")
            }
            Self::UnknownExitCode(code) => write!(f, "unknown helper exit code {code}"),
        }
    }
}

impl std::error::Error for HelperError {}

/// Parse the fixed helper argument surface.
///
/// Exactly one known flag is required. Anything else, including extra
/// arguments, `--flag=value`, paths, non-UTF-8 arguments or commands such as
/// `cmd`/`powershell`, is rejected.
pub fn parse_helper_args<I, S>(args: I) -> Result<HelperCommand, HelperError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<OsString> = args
        .into_iter()
        .map(|arg| arg.as_ref().to_os_string())
        .collect();
    if args.is_empty() {
        return Err(HelperError::InvalidArguments(format!(
            "missing flag; {HELPER_USAGE}"
        )));
    }
    if args.len() != 1 {
        return Err(HelperError::InvalidArguments(format!(
            "expected exactly one flag; {HELPER_USAGE}"
        )));
    }
    let Some(flag) = args[0].to_str() else {
        return Err(HelperError::InvalidArguments(
            "argument is not valid UTF-16/UTF-8 text".to_owned(),
        ));
    };
    HelperCommand::ALL
        .into_iter()
        .find(|command| command.flag() == flag)
        .ok_or_else(|| {
            HelperError::InvalidArguments(format!("unknown argument `{flag}`; {HELPER_USAGE}"))
        })
}

/// Structured status of an elevated helper invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperStatus {
    pub snapshot: HostSnapshot,
    pub report: CapabilityReport,
}

/// Result of enabling Hyper-V optional features.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnableOutcome {
    pub already_enabled: bool,
    pub reboot_required: bool,
}

/// Result of granting the interactive user Hyper-V Administrators membership.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantOutcome {
    pub already_member: bool,
    pub sign_out_required: bool,
}

/// Operations performed by the helper; implemented natively on Windows and
/// with fakes in host tests.
pub trait HelperOperations {
    fn is_elevated(&self) -> bool;
    fn status(&self) -> Result<HelperStatus, HelperError>;
    fn probe_report(&self) -> Result<CapabilityReport, HelperError>;
    fn enable_hyperv(&self) -> Result<EnableOutcome, HelperError>;
    fn grant_user(&self) -> Result<GrantOutcome, HelperError>;
}

/// Structured successful helper result printed as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum HelperResult {
    Status {
        status: Box<HelperStatus>,
    },
    Enable {
        already_enabled: bool,
        reboot_required: bool,
    },
    Grant {
        already_member: bool,
        sign_out_required: bool,
    },
    Setup {
        already_enabled: bool,
        reboot_required: bool,
        already_member: bool,
        sign_out_required: bool,
    },
}

impl HelperResult {
    /// Decoded exit status consumed by the unelevated launcher state machine.
    pub fn exit_status(&self) -> HelperExitStatus {
        match self {
            Self::Status { .. } => HelperExitStatus::ok(),
            Self::Enable {
                reboot_required, ..
            } => HelperExitStatus::success(*reboot_required, false),
            Self::Grant {
                sign_out_required, ..
            } => HelperExitStatus::success(false, *sign_out_required),
            Self::Setup {
                reboot_required,
                sign_out_required,
                ..
            } => HelperExitStatus::success(*reboot_required, *sign_out_required),
        }
    }

    pub fn exit_code(&self) -> i32 {
        self.exit_status().exit_code()
    }
}

/// Exit status derived from helper exit codes; tracks restart/sign-out needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperExitStatus {
    pub success: bool,
    pub reboot_required: bool,
    pub sign_out_required: bool,
}

impl HelperExitStatus {
    pub const fn ok() -> Self {
        Self {
            success: true,
            reboot_required: false,
            sign_out_required: false,
        }
    }

    pub const fn success(reboot_required: bool, sign_out_required: bool) -> Self {
        Self {
            success: true,
            reboot_required,
            sign_out_required,
        }
    }

    pub fn exit_code(&self) -> i32 {
        match (self.success, self.reboot_required, self.sign_out_required) {
            (true, false, false) => EXIT_OK,
            (true, true, false) => EXIT_REBOOT_REQUIRED,
            (true, false, true) => EXIT_SIGN_OUT_REQUIRED,
            (true, true, true) => EXIT_REBOOT_AND_SIGN_OUT_REQUIRED,
            (false, _, _) => EXIT_ENABLE_FAILED,
        }
    }
}

/// Decode a helper process exit code returned by the UAC launch.
pub fn decode_exit_code(code: i32) -> Result<HelperExitStatus, HelperError> {
    match code {
        EXIT_OK => Ok(HelperExitStatus::success(false, false)),
        EXIT_REBOOT_REQUIRED => Ok(HelperExitStatus::success(true, false)),
        EXIT_SIGN_OUT_REQUIRED => Ok(HelperExitStatus::success(false, true)),
        EXIT_REBOOT_AND_SIGN_OUT_REQUIRED => Ok(HelperExitStatus::success(true, true)),
        EXIT_USAGE => Err(HelperError::InvalidArguments(
            "helper rejected its arguments".to_owned(),
        )),
        EXIT_NOT_ELEVATED => Err(HelperError::NotElevated),
        EXIT_UNSUPPORTED_HOST => Err(HelperError::UnsupportedHost(
            "helper reported an unsupported host".to_owned(),
        )),
        EXIT_POLICY_BLOCKED => Err(HelperError::PolicyBlocked(
            "helper reported a policy-blocked host".to_owned(),
        )),
        EXIT_ENABLE_FAILED => Err(HelperError::EnableFailed(
            "helper could not enable Hyper-V".to_owned(),
        )),
        EXIT_GRANT_FAILED => Err(HelperError::GrantFailed(
            "helper could not grant VM management rights".to_owned(),
        )),
        EXIT_PROBE_FAILED => Err(HelperError::ProbeFailed(
            "helper could not probe the host".to_owned(),
        )),
        other => Err(HelperError::UnknownExitCode(other)),
    }
}

/// Validate that the host is not Home/unsupported/policy-blocked before any
/// privileged mutation is attempted.
fn preflight(ops: &impl HelperOperations) -> Result<(), HelperError> {
    let report = ops.probe_report()?;
    // Check policy before accepting any status so a state that also carries a
    // policy blocker never reaches a privileged mutation.
    if let Some(issue) = report.issues.iter().find(|issue| {
        matches!(
            issue.code,
            IssueCode::VmCreationDeniedByPolicy | IssueCode::AppLockerBlocksHyperV
        )
    }) {
        return Err(HelperError::PolicyBlocked(issue.explanation.clone()));
    }
    if let Some(issue) = report
        .issues
        .iter()
        .find(|issue| issue.code == IssueCode::HyperVFeatureStateUnknown)
    {
        return Err(HelperError::ProbeFailed(issue.explanation.clone()));
    }
    match report.status {
        CapabilityStatus::SetupRequired
        | CapabilityStatus::SignOutRequired
        | CapabilityStatus::Ready => Ok(()),
        CapabilityStatus::RebootRequired => Err(HelperError::UnsupportedHost(
            "Windows has a pending restart; restart Windows before retrying Hyper-V setup."
                .to_owned(),
        )),
        CapabilityStatus::Unknown => Err(HelperError::ProbeFailed(
            "could not determine the state of required Hyper-V features".to_owned(),
        )),
        CapabilityStatus::Unsupported => {
            let message = report
                .issues
                .first()
                .map(|issue| issue.explanation.clone())
                .unwrap_or_else(|| "host cannot run local Hyper-V VMs".to_owned());
            Err(HelperError::UnsupportedHost(message))
        }
    }
}

/// Execute the fixed helper command surface with the supplied operations.
pub fn execute_helper<I, S>(
    args: I,
    ops: &impl HelperOperations,
) -> Result<HelperResult, HelperError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let command = parse_helper_args(args)?;
    if !ops.is_elevated() {
        return Err(HelperError::NotElevated);
    }
    match command {
        HelperCommand::Status => Ok(HelperResult::Status {
            status: Box::new(ops.status()?),
        }),
        HelperCommand::EnableHyperV => {
            preflight(ops)?;
            let outcome = ops.enable_hyperv()?;
            Ok(HelperResult::Enable {
                already_enabled: outcome.already_enabled,
                reboot_required: outcome.reboot_required,
            })
        }
        HelperCommand::GrantUser => {
            preflight(ops)?;
            let outcome = ops.grant_user()?;
            Ok(HelperResult::Grant {
                already_member: outcome.already_member,
                sign_out_required: outcome.sign_out_required,
            })
        }
        HelperCommand::Setup => {
            preflight(ops)?;
            let enable = ops.enable_hyperv()?;
            let grant = ops.grant_user()?;
            Ok(HelperResult::Setup {
                already_enabled: enable.already_enabled,
                reboot_required: enable.reboot_required,
                already_member: grant.already_member,
                sign_out_required: grant.sign_out_required,
            })
        }
    }
}

fn print_helper_outcome(result: Result<HelperResult, HelperError>) -> i32 {
    match result {
        Ok(result) => {
            match serde_json::to_string(&result) {
                Ok(json) => println!("{json}"),
                Err(error) => {
                    let fallback = serde_json::json!({
                        "error": "serialization_failed",
                        "message": error.to_string(),
                    });
                    eprintln!("{fallback}");
                    return EXIT_PROBE_FAILED;
                }
            }
            result.exit_code()
        }
        Err(error) => {
            let json = serde_json::to_string(&error).unwrap_or_else(|_| {
                format!("{{\"error\":\"unknown\",\"code\":{}}}", error.exit_code())
            });
            eprintln!("{json}");
            error.exit_code()
        }
    }
}

/// Run the helper CLI, print structured JSON to stdout/stderr and return the
/// process exit code.
pub fn run_helper_cli<I, S>(args: I, ops: &impl HelperOperations) -> i32
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    print_helper_outcome(execute_helper(args, ops))
}

/// Entry point used by the helper binary; selects the native Windows
/// operations on Windows and reports a consistent unsupported-platform result
/// elsewhere (invalid arguments still produce the usage exit code).
pub fn run_native_helper<I, S>(args: I) -> i32
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    #[cfg(windows)]
    {
        let ops = crate::windows_ops::WindowsHelperOps;
        run_helper_cli(args, &ops)
    }
    #[cfg(not(windows))]
    {
        print_helper_outcome(parse_helper_args(args).and(Err(HelperError::UnsupportedPlatform)))
    }
}
