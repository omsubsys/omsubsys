//! Pure capability evaluation: snapshot + policy + resources -> report.
//!
//! Every unsupported or incomplete state yields a [`CapabilityIssue`] with a
//! specific explanation and a concrete next action. Remote SSH machines remain
//! available in every state; local VM operations are only allowed from
//! [`CapabilityStatus::Ready`].

use crate::model::{
    CapabilityIssue, CapabilityReport, CapabilityStatus, FeatureState, HostSnapshot, IssueCode,
    MIN_AVAILABLE_MEMORY_BYTES, MIN_FREE_DISK_BYTES, MIN_TOTAL_MEMORY_BYTES, MIN_WINDOWS_BUILD,
    REQUIRED_HYPERV_FEATURES, REQUIRED_HYPERV_SERVICES, gib_text,
};

fn issue(
    code: IssueCode,
    explanation: impl Into<String>,
    next_action: impl Into<String>,
) -> CapabilityIssue {
    CapabilityIssue {
        code,
        explanation: explanation.into(),
        next_action: next_action.into(),
    }
}

fn report(
    status: CapabilityStatus,
    issues: Vec<CapabilityIssue>,
    snapshot: &HostSnapshot,
) -> CapabilityReport {
    CapabilityReport {
        status,
        issues,
        ssh_machines_available: true,
        local_vms_available: status == CapabilityStatus::Ready,
        can_manage_vms: snapshot.user.can_manage_vms(),
    }
}

/// Evaluate a host snapshot into a structured capability report.
pub fn evaluate_host(snapshot: &HostSnapshot) -> CapabilityReport {
    let mut issues = Vec::new();

    // 1. Supported platform: Windows 11 Pro/Enterprise x86_64/aarch64.
    if snapshot.edition.is_home() {
        issues.push(issue(
            IssueCode::WindowsEditionHome,
            "Windows 11 Home does not include Hyper-V. This PC can connect to SSH machines, but local VMs are unavailable.",
            "Use an SSH machine, or upgrade this PC to Windows 11 Pro or Enterprise to use local VMs.",
        ));
    } else if !snapshot.edition.supports_local_vms() {
        issues.push(issue(
            IssueCode::WindowsEditionUnsupported,
            format!(
                "Windows edition `{}` is not supported for local VMs. This PC can still connect to SSH machines, but local VMs require Windows 11 Pro or Enterprise.",
                snapshot.edition
            ),
            "Use an SSH machine, or run local VMs on Windows 11 Pro or Enterprise.",
        ));
    }
    if !snapshot.architecture.supports_local_vms() {
        issues.push(issue(
            IssueCode::UnsupportedArchitecture,
            format!(
                "Windows architecture `{}` is not supported for local VMs. This PC can still connect to SSH machines, but local VMs require x86_64 or ARM64 Windows 11 Pro or Enterprise.",
                snapshot.architecture
            ),
            "Use an SSH machine or a supported x86_64 or ARM64 PC.",
        ));
    }
    if snapshot.build < MIN_WINDOWS_BUILD {
        issues.push(issue(
            IssueCode::UnsupportedWindowsBuild,
            format!(
                "Windows build {} is older than the minimum local-VM build {} (Windows 11). This PC can still connect to SSH machines.",
                snapshot.build, MIN_WINDOWS_BUILD
            ),
            "Update Windows to a supported Windows 11 build, or use an SSH machine.",
        ));
    }
    if !issues.is_empty() {
        return report(CapabilityStatus::Unsupported, issues, snapshot);
    }

    // 2. Machine policy: local VMs unavailable, SSH machines still available.
    if snapshot.policy.local_vm_creation_denied {
        issues.push(issue(
            IssueCode::VmCreationDeniedByPolicy,
            "Local VM creation is blocked by machine policy on this PC. SSH machines remain available.",
            "Ask your administrator to allow Hyper-V and local VMs, or use an SSH machine.",
        ));
    }
    if snapshot.policy.applocker_blocks_hyperv {
        issues.push(issue(
            IssueCode::AppLockerBlocksHyperV,
            "Application control policy (AppLocker/WDAC) blocks Hyper-V on this PC. SSH machines remain available.",
            "Ask your administrator to allow Hyper-V, or use an SSH machine.",
        ));
    }
    if !issues.is_empty() {
        return report(CapabilityStatus::Unsupported, issues, snapshot);
    }

    // 3. Firmware virtualization and host resources.
    if !snapshot.firmware_virtualization_enabled {
        issues.push(issue(
            IssueCode::FirmwareVirtualizationDisabled,
            "Hardware virtualization (Intel VT-x/AMD-V or ARM virtualization) is disabled in firmware, so Hyper-V cannot run. SSH machines remain available.",
            "Enable virtualization in UEFI/BIOS firmware, save, and restart Windows.",
        ));
    }
    if snapshot.memory.total_bytes < MIN_TOTAL_MEMORY_BYTES
        || snapshot.memory.available_bytes < MIN_AVAILABLE_MEMORY_BYTES
    {
        issues.push(issue(
            IssueCode::LowMemory,
            format!(
                "This PC has {} GiB total and {} GiB available RAM; local VMs require at least {} GiB total and {} GiB available.",
                gib_text(snapshot.memory.total_bytes),
                gib_text(snapshot.memory.available_bytes),
                gib_text(MIN_TOTAL_MEMORY_BYTES),
                gib_text(MIN_AVAILABLE_MEMORY_BYTES)
            ),
            "Close memory-heavy applications or add RAM, then reopen omsubsys.",
        ));
    }
    if snapshot.disk.available_bytes < MIN_FREE_DISK_BYTES {
        issues.push(issue(
            IssueCode::LowDisk,
            format!(
                "Only {} GiB is free on the system drive; local VMs require at least {} GiB free for the base image and VM disks.",
                gib_text(snapshot.disk.available_bytes),
                gib_text(MIN_FREE_DISK_BYTES)
            ),
            "Free disk space on the system drive, then reopen omsubsys.",
        ));
    }
    if !issues.is_empty() {
        return report(CapabilityStatus::Unsupported, issues, snapshot);
    }

    // 4. Pending restart: finish it before evaluating/enabling features.
    if snapshot.pending_reboot {
        issues.push(issue(
            IssueCode::RebootPending,
            "Windows has a pending restart that must finish before local VMs can be used.",
            "Restart Windows, then reopen omsubsys to resume setup.",
        ));
        return report(CapabilityStatus::RebootRequired, issues, snapshot);
    }

    // 5. Hyper-V optional features.
    let mut disabled = Vec::new();
    let mut pending_reboot = Vec::new();
    let mut unknown = Vec::new();
    for name in REQUIRED_HYPERV_FEATURES {
        match snapshot.feature_state(name) {
            Some(FeatureState::Enabled) => {}
            Some(FeatureState::EnablePendingReboot) => pending_reboot.push(name),
            Some(FeatureState::Disabled) => disabled.push(name),
            Some(FeatureState::Unknown) | None => unknown.push(name),
        }
    }
    let features_missing = !disabled.is_empty() || !unknown.is_empty();
    if !disabled.is_empty() {
        issues.push(issue(
            IssueCode::HyperVFeaturesMissing,
            format!(
                "Required Hyper-V features are not enabled: {}.",
                disabled.join(", ")
            ),
            "Run the one-time Hyper-V setup and approve the Windows UAC prompt; restart if prompted.",
        ));
    }
    if !unknown.is_empty() {
        issues.push(issue(
            IssueCode::HyperVFeatureStateUnknown,
            format!(
                "Could not determine the state of required Hyper-V features: {}.",
                unknown.join(", ")
            ),
            "Run the one-time Hyper-V setup or check Windows Optional Features, then reopen omsubsys.",
        ));
    }
    if !features_missing && !pending_reboot.is_empty() {
        issues.push(issue(
            IssueCode::HyperVFeatureEnablePendingReboot,
            format!(
                "Hyper-V features are enabled but waiting for a restart: {}.",
                pending_reboot.join(", ")
            ),
            "Restart Windows to finish enabling Hyper-V, then reopen omsubsys.",
        ));
        return report(CapabilityStatus::RebootRequired, issues, snapshot);
    }
    let mut needs_setup = features_missing;

    // 6. Required services (evaluated only once features are enabled).
    if !features_missing {
        let mut not_running = Vec::new();
        for name in REQUIRED_HYPERV_SERVICES {
            match snapshot.service_state(name) {
                Some(state) if state.is_running() => {}
                Some(state) => not_running.push(format!("{name} ({})", state.as_str())),
                None => not_running.push(format!("{name} (unknown)")),
            }
        }
        if !not_running.is_empty() {
            issues.push(issue(
                IssueCode::RequiredServiceNotRunning,
                format!(
                    "Required Hyper-V services are not running: {}.",
                    not_running.join(", ")
                ),
                "Restart Windows, or run the one-time Hyper-V setup to start the services.",
            ));
            needs_setup = true;
        }
    }

    // 7. Current user's VM-management rights.
    let mut needs_sign_out = false;
    if !snapshot.user.can_manage_vms() {
        if snapshot.user.in_hyperv_administrators_group {
            issues.push(issue(
                IssueCode::SignOutPending,
                "Your account is in the Hyper-V Administrators group, but this Windows sign-in session has not picked up the new group membership yet.",
                "Sign out of Windows and sign back in, then reopen omsubsys.",
            ));
            needs_sign_out = true;
        } else {
            issues.push(issue(
                IssueCode::UserLacksVmManagementRights,
                "Your Windows account cannot manage Hyper-V VMs. The launcher must stay unelevated, so it needs membership in Hyper-V Administrators granted by the one-time setup helper.",
                "Run the one-time Hyper-V setup and approve the Windows UAC prompt; sign out and back in if prompted.",
            ));
            needs_setup = true;
        }
    }

    let status = if needs_setup {
        CapabilityStatus::SetupRequired
    } else if needs_sign_out {
        CapabilityStatus::SignOutRequired
    } else {
        CapabilityStatus::Ready
    };
    report(status, issues, snapshot)
}
