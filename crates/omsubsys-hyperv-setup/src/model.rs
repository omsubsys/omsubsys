//! Host capabilities collected in [`HostSnapshot`] and reported as [`CapabilityReport`].

use std::fmt;

use serde::{Deserialize, Serialize};

/// Minimum Windows 11 build accepted for local Hyper-V VMs (21H2).
pub const MIN_WINDOWS_BUILD: u32 = 22_000;
/// Minimum total physical memory on the host (8 GiB).
pub const MIN_TOTAL_MEMORY_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Minimum physical memory that must currently be available (2 GiB).
pub const MIN_AVAILABLE_MEMORY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Minimum free disk space on the app-data/system volume (20 GiB).
pub const MIN_FREE_DISK_BYTES: u64 = 20 * 1024 * 1024 * 1024;

/// Optional features that must be enabled for the Hyper-V management backend.
pub const REQUIRED_HYPERV_FEATURES: [&str; 3] = [
    "Microsoft-Hyper-V-Hypervisor",
    "Microsoft-Hyper-V-Services",
    "Microsoft-Hyper-V-Management-Clients",
];

/// Services that must be running before any local VM operation is attempted.
pub const REQUIRED_HYPERV_SERVICES: [&str; 2] = ["vmms", "hvhost"];

/// Built-in local group that grants medium-integrity VM management rights.
pub const HYPERV_ADMIN_GROUP_SID: &str = "S-1-5-32-578";

/// Windows edition classification relevant to local Hyper-V availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum WindowsEdition {
    Home,
    Pro,
    Enterprise,
    Education,
    Server,
    Other(String),
}

impl WindowsEdition {
    /// Classify a non-localized `EditionID` registry value, falling back to
    /// `ProductName` only when the edition id is empty or unfamiliar.
    pub fn classify(edition_id: &str, product_name: Option<&str>) -> Self {
        let normalized = edition_id.trim().to_ascii_lowercase();
        let classified = match normalized.as_str() {
            "core" | "coren" | "coresinglelanguage" | "corecountryspecific" | "starter" => {
                Some(Self::Home)
            }
            "professional" | "professionaln" | "professionalworkstation" => Some(Self::Pro),
            "enterprise" | "enterprisen" | "enterprises" | "enterprisesn" | "iotenterprise"
            | "iotenterprisem" => Some(Self::Enterprise),
            "education" | "educationn" => Some(Self::Education),
            _ if normalized.starts_with("server") => Some(Self::Server),
            _ => None,
        };
        if let Some(edition) = classified {
            return edition;
        }
        if let Some(product) = product_name {
            let product = product.to_ascii_lowercase();
            if product.contains("enterprise") {
                return Self::Enterprise;
            }
            if product.contains("education") {
                return Self::Education;
            }
            if product.contains("server") {
                return Self::Server;
            }
            if product.contains("home") {
                return Self::Home;
            }
            if product.contains("pro") || product.contains("workstation") {
                return Self::Pro;
            }
        }
        let raw = if edition_id.trim().is_empty() {
            product_name.unwrap_or("unknown").trim().to_owned()
        } else {
            edition_id.trim().to_owned()
        };
        Self::Other(raw)
    }

    /// Whether this edition is Windows 11 Pro or Enterprise, the only editions
    /// supported for managed local Hyper-V VMs.
    pub fn supports_local_vms(&self) -> bool {
        matches!(self, Self::Pro | Self::Enterprise)
    }

    /// Whether this is the Windows 11 Home family.
    pub fn is_home(&self) -> bool {
        matches!(self, Self::Home)
    }
}

impl fmt::Display for WindowsEdition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Home => f.write_str("Home"),
            Self::Pro => f.write_str("Pro"),
            Self::Enterprise => f.write_str("Enterprise"),
            Self::Education => f.write_str("Education"),
            Self::Server => f.write_str("Server"),
            Self::Other(raw) => f.write_str(raw),
        }
    }
}

/// Host CPU architecture reported by the Windows probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum HostArchitecture {
    X86_64,
    Aarch64,
    Other(String),
}

impl HostArchitecture {
    pub fn supports_local_vms(&self) -> bool {
        matches!(self, Self::X86_64 | Self::Aarch64)
    }
}

impl fmt::Display for HostArchitecture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::X86_64 => f.write_str("x86_64"),
            Self::Aarch64 => f.write_str("aarch64"),
            Self::Other(raw) => f.write_str(raw),
        }
    }
}

/// State of a required Windows optional feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureState {
    Enabled,
    /// Used by snapshot providers that can report per-feature pending state.
    /// The native WMI probe uses the separate machine-wide reboot signal.
    EnablePendingReboot,
    Disabled,
    Unknown,
}

/// Named optional-feature state entry in [`HostSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureStatus {
    pub name: String,
    pub state: FeatureState,
}

/// State of a required Windows service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceState {
    Running,
    Stopped,
    StartPending,
    StopPending,
    Paused,
    Disabled,
    NotInstalled,
    Unknown,
}

impl ServiceState {
    pub fn is_running(self) -> bool {
        matches!(self, Self::Running)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::StartPending => "start pending",
            Self::StopPending => "stop pending",
            Self::Paused => "paused",
            Self::Disabled => "disabled",
            Self::NotInstalled => "not installed",
            Self::Unknown => "unknown",
        }
    }
}

/// Named service state entry in [`HostSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub name: String,
    pub state: ServiceState,
}

/// Physical memory reported by `GlobalMemoryStatusEx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryStatus {
    pub total_bytes: u64,
    pub available_bytes: u64,
}

/// Disk capacity/free bytes for the app-data/system volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskStatus {
    pub total_bytes: u64,
    pub available_bytes: u64,
}

/// Machine policy signals that make local VMs unavailable while SSH still works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyStatus {
    /// Local VM creation/Hyper-V is disabled by machine policy.
    pub local_vm_creation_denied: bool,
    /// Application control policy (AppLocker/WDAC) denies Hyper-V binaries.
    pub applocker_blocks_hyperv: bool,
}

impl PolicyStatus {
    pub fn blocks_local_vms(&self) -> bool {
        self.local_vm_creation_denied || self.applocker_blocks_hyperv
    }
}

/// Current-user token and group membership facts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserStatus {
    /// The current process token is elevated (full administrator token).
    pub is_elevated: bool,
    /// The current process token has the built-in Administrators group enabled.
    pub is_admin: bool,
    /// The current process token has Hyper-V Administrators enabled.
    pub has_hyperv_admin_token: bool,
    /// The user is a direct member of the local Hyper-V Administrators group.
    pub in_hyperv_administrators_group: bool,
}

impl UserStatus {
    /// A medium-integrity process can manage VMs without elevation only when
    /// its token carries Hyper-V Administrators. Elevated admins can also
    /// manage VMs, but the launcher/viewer themselves must remain medium.
    pub fn can_manage_vms(&self) -> bool {
        self.has_hyperv_admin_token || (self.is_elevated && self.is_admin)
    }
}

/// Pure data snapshot of everything needed to decide local-VM capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSnapshot {
    pub edition: WindowsEdition,
    /// Raw non-localized `EditionID` (for diagnostics/explanation).
    pub edition_id: String,
    pub product_name: Option<String>,
    pub build: u32,
    pub ubr: u32,
    pub architecture: HostArchitecture,
    pub hyperv_features: Vec<FeatureStatus>,
    pub firmware_virtualization_enabled: bool,
    pub services: Vec<ServiceStatus>,
    pub memory: MemoryStatus,
    pub disk: DiskStatus,
    pub pending_reboot: bool,
    pub policy: PolicyStatus,
    pub user: UserStatus,
}

impl HostSnapshot {
    /// Look up a feature state case-insensitively; a missing entry is not
    /// assumed enabled.
    pub fn feature_state(&self, name: &str) -> Option<FeatureState> {
        self.hyperv_features
            .iter()
            .find(|feature| feature.name.eq_ignore_ascii_case(name))
            .map(|feature| feature.state)
    }

    /// Look up a service state case-insensitively.
    pub fn service_state(&self, name: &str) -> Option<ServiceState> {
        self.services
            .iter()
            .find(|service| service.name.eq_ignore_ascii_case(name))
            .map(|service| service.state)
    }
}

/// Overall capability status derived from a [`HostSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    Ready,
    SetupRequired,
    RebootRequired,
    SignOutRequired,
    Unsupported,
    /// Required feature state could not be determined, so setup cannot be
    /// validated or safely offered.
    Unknown,
}

/// Stable machine-readable issue codes for every incomplete/unsupported state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueCode {
    WindowsEditionHome,
    WindowsEditionUnsupported,
    UnsupportedArchitecture,
    UnsupportedWindowsBuild,
    VmCreationDeniedByPolicy,
    AppLockerBlocksHyperV,
    FirmwareVirtualizationDisabled,
    LowMemory,
    LowDisk,
    HyperVFeaturesMissing,
    HyperVFeatureStateUnknown,
    HyperVFeatureEnablePendingReboot,
    RebootPending,
    RequiredServiceNotRunning,
    UserLacksVmManagementRights,
    SignOutPending,
}

/// One concrete user-facing explanation and next action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityIssue {
    pub code: IssueCode,
    pub explanation: String,
    pub next_action: String,
}

/// Structured result of evaluating a [`HostSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityReport {
    pub status: CapabilityStatus,
    pub issues: Vec<CapabilityIssue>,
    /// Remote SSH machines never depend on Hyper-V and stay available.
    pub ssh_machines_available: bool,
    /// True only when every local-VM prerequisite is satisfied.
    pub local_vms_available: bool,
    /// Whether the probing process token has VM management rights. An
    /// elevated helper's result does not describe the launcher token. Use
    /// `local_vms_available` to check whether all prerequisites were met.
    pub can_manage_vms: bool,
}

impl CapabilityReport {
    pub fn is_ready(&self) -> bool {
        self.status == CapabilityStatus::Ready
    }

    pub fn requires_setup(&self) -> bool {
        self.status == CapabilityStatus::SetupRequired
    }

    pub fn requires_reboot(&self) -> bool {
        self.status == CapabilityStatus::RebootRequired
    }

    pub fn requires_sign_out(&self) -> bool {
        self.status == CapabilityStatus::SignOutRequired
    }

    pub fn primary_issue(&self) -> Option<&CapabilityIssue> {
        self.issues.first()
    }

    /// Returns [`LocalVmBlocked`] while local VM prerequisites are unmet.
    pub fn require_local_vm_ready(&self) -> Result<(), LocalVmBlocked> {
        if self.is_ready() && self.local_vms_available {
            Ok(())
        } else {
            Err(LocalVmBlocked {
                status: self.status,
                issues: self.issues.clone(),
            })
        }
    }
}

/// Error returned when a VM operation is attempted before prerequisites hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalVmBlocked {
    pub status: CapabilityStatus,
    pub issues: Vec<CapabilityIssue>,
}

impl fmt::Display for LocalVmBlocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(issue) = self.issues.first() {
            write!(
                f,
                "local VM operation blocked ({:?}): {} Next: {}",
                self.status, issue.explanation, issue.next_action
            )
        } else {
            write!(f, "local VM operation blocked ({:?})", self.status)
        }
    }
}

impl std::error::Error for LocalVmBlocked {}

/// Format bytes as GiB with one decimal place for human-facing explanations.
pub(crate) fn gib_text(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}
