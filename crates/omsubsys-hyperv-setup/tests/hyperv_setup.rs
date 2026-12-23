use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use omsubsys_hyperv_setup::evaluate_host;
#[cfg(not(windows))]
use omsubsys_hyperv_setup::helper::run_native_helper;
use omsubsys_hyperv_setup::helper::{
    EXIT_ENABLE_FAILED, EXIT_GRANT_FAILED, EXIT_NOT_ELEVATED, EXIT_OK, EXIT_POLICY_BLOCKED,
    EXIT_PROBE_FAILED, EXIT_REBOOT_AND_SIGN_OUT_REQUIRED, EXIT_REBOOT_REQUIRED,
    EXIT_SIGN_OUT_REQUIRED, EXIT_UNKNOWN_FAILURE, EXIT_UNSUPPORTED_HOST, EXIT_USAGE, HelperCommand,
    HelperError, HelperExitStatus, HelperOperations, HelperResult, HelperStatus, decode_exit_code,
    execute_helper, parse_helper_args,
};
use omsubsys_hyperv_setup::model::{
    CapabilityReport, CapabilityStatus, DiskStatus, FeatureState, FeatureStatus, HostArchitecture,
    HostSnapshot, IssueCode, MemoryStatus, PolicyStatus, REQUIRED_HYPERV_FEATURES,
    REQUIRED_HYPERV_SERVICES, ServiceState, ServiceStatus, UserStatus, WindowsEdition,
};
use omsubsys_hyperv_setup::state::{
    FileSetupStore, SetupError, SetupErrorCode, SetupMachine, SetupRecord, SetupState, SetupStore,
    UnsupportedReason,
};
use omsubsys_hyperv_setup::uac::{UacLaunchError, build_uac_launch};
#[cfg(not(windows))]
use omsubsys_hyperv_setup::{AppDataSetupStore, probe_host};

const GIB: u64 = 1024 * 1024 * 1024;

fn ready_snapshot() -> HostSnapshot {
    HostSnapshot {
        edition: WindowsEdition::Pro,
        edition_id: "Professional".to_owned(),
        product_name: Some("Windows 11 Pro".to_owned()),
        build: 22_631,
        ubr: 1,
        architecture: HostArchitecture::X86_64,
        hyperv_features: REQUIRED_HYPERV_FEATURES
            .iter()
            .map(|name| FeatureStatus {
                name: (*name).to_owned(),
                state: FeatureState::Enabled,
            })
            .collect(),
        firmware_virtualization_enabled: true,
        services: REQUIRED_HYPERV_SERVICES
            .iter()
            .map(|name| ServiceStatus {
                name: (*name).to_owned(),
                state: ServiceState::Running,
            })
            .collect(),
        memory: MemoryStatus {
            total_bytes: 16 * GIB,
            available_bytes: 8 * GIB,
        },
        disk: DiskStatus {
            total_bytes: 512 * GIB,
            available_bytes: 200 * GIB,
        },
        pending_reboot: false,
        policy: PolicyStatus::default(),
        user: UserStatus {
            is_elevated: false,
            is_admin: false,
            has_hyperv_admin_token: true,
            in_hyperv_administrators_group: true,
        },
    }
}

fn report_for(snapshot: &HostSnapshot) -> CapabilityReport {
    evaluate_host(snapshot)
}

fn assert_blocked_without_vm_operation(report: &CapabilityReport, code: IssueCode) {
    assert!(!report.is_ready());
    assert!(!report.local_vms_available);
    assert!(report.ssh_machines_available, "SSH remains available");
    let issue = report
        .issues
        .iter()
        .find(|issue| issue.code == code)
        .unwrap_or_else(|| panic!("expected issue {code:?}, got {:?}", report.issues));
    assert!(!issue.explanation.trim().is_empty());
    assert!(!issue.next_action.trim().is_empty());
    assert!(report.require_local_vm_ready().is_err());
}

// Detection / evaluation

#[test]
fn windows_11_pro_and_enterprise_ready_reports_ready() {
    for edition in [WindowsEdition::Pro, WindowsEdition::Enterprise] {
        let mut snapshot = ready_snapshot();
        snapshot.edition = edition;
        let report = report_for(&snapshot);
        assert_eq!(report.status, CapabilityStatus::Ready);
        assert!(report.issues.is_empty());
        assert!(report.local_vms_available);
        assert!(report.ssh_machines_available);
        assert!(report.can_manage_vms);
        assert!(report.require_local_vm_ready().is_ok());
        assert!(report.primary_issue().is_none());
    }
}

#[test]
fn edition_classification_covers_home_pro_enterprise_and_other() {
    assert_eq!(WindowsEdition::classify("Core", None), WindowsEdition::Home);
    assert_eq!(
        WindowsEdition::classify("CoreSingleLanguage", None),
        WindowsEdition::Home
    );
    assert_eq!(
        WindowsEdition::classify("Professional", None),
        WindowsEdition::Pro
    );
    assert_eq!(
        WindowsEdition::classify("Enterprise", None),
        WindowsEdition::Enterprise
    );
    assert_eq!(
        WindowsEdition::classify("Education", None),
        WindowsEdition::Education
    );
    assert_eq!(
        WindowsEdition::classify("ServerDatacenter", None),
        WindowsEdition::Server
    );
    assert_eq!(
        WindowsEdition::classify("", Some("Windows 11 Home")),
        WindowsEdition::Home
    );
    assert_eq!(
        WindowsEdition::classify("Mystery", None),
        WindowsEdition::Other("Mystery".to_owned())
    );
    assert!(WindowsEdition::Pro.supports_local_vms());
    assert!(WindowsEdition::Enterprise.supports_local_vms());
    assert!(!WindowsEdition::Home.supports_local_vms());
}

#[test]
fn windows_11_home_explains_ssh_only() {
    let mut snapshot = ready_snapshot();
    snapshot.edition = WindowsEdition::Home;
    snapshot.edition_id = "Core".to_owned();
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::Unsupported);
    assert_blocked_without_vm_operation(&report, IssueCode::WindowsEditionHome);
    let issue = report.primary_issue().unwrap();
    assert!(issue.explanation.contains("Windows 11 Home"));
    assert!(issue.explanation.contains("SSH machines"));
    assert!(issue.next_action.contains("SSH machine"));
}

#[test]
fn unsupported_edition_architecture_and_build_report_specific_issues() {
    let mut snapshot = ready_snapshot();
    snapshot.edition = WindowsEdition::Education;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::Unsupported);
    assert_blocked_without_vm_operation(&report, IssueCode::WindowsEditionUnsupported);

    let mut snapshot = ready_snapshot();
    snapshot.architecture = HostArchitecture::Other("x86".to_owned());
    let report = report_for(&snapshot);
    assert_blocked_without_vm_operation(&report, IssueCode::UnsupportedArchitecture);

    let mut snapshot = ready_snapshot();
    snapshot.build = 19_045;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::Unsupported);
    assert_blocked_without_vm_operation(&report, IssueCode::UnsupportedWindowsBuild);
    let issue = report.primary_issue().unwrap();
    assert!(issue.explanation.contains("19045"));
    assert!(issue.explanation.contains("22000"));
}

#[test]
fn firmware_virtualization_disabled_is_unsupported_with_uefi_action() {
    let mut snapshot = ready_snapshot();
    snapshot.firmware_virtualization_enabled = false;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::Unsupported);
    assert_blocked_without_vm_operation(&report, IssueCode::FirmwareVirtualizationDisabled);
    let issue = report.primary_issue().unwrap();
    assert!(issue.explanation.contains("firmware"));
    assert!(issue.next_action.contains("UEFI"));
    assert!(issue.next_action.contains("restart"));
}

#[test]
fn pending_reboot_and_pending_feature_reboot_require_restart() {
    let mut snapshot = ready_snapshot();
    snapshot.pending_reboot = true;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::RebootRequired);
    assert_blocked_without_vm_operation(&report, IssueCode::RebootPending);
    assert!(
        report
            .primary_issue()
            .unwrap()
            .next_action
            .contains("Restart")
    );

    let mut snapshot = ready_snapshot();
    snapshot.hyperv_features[0].state = FeatureState::EnablePendingReboot;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::RebootRequired);
    assert_blocked_without_vm_operation(&report, IssueCode::HyperVFeatureEnablePendingReboot);
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.explanation.contains(REQUIRED_HYPERV_FEATURES[0]))
    );
}

#[test]
fn policy_denial_keeps_ssh_available_and_explains_admin_action() {
    let mut snapshot = ready_snapshot();
    snapshot.policy.local_vm_creation_denied = true;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::Unsupported);
    assert_blocked_without_vm_operation(&report, IssueCode::VmCreationDeniedByPolicy);
    let issue = report.primary_issue().unwrap();
    assert!(issue.explanation.contains("SSH machines"));
    assert!(issue.next_action.contains("administrator"));

    let mut snapshot = ready_snapshot();
    snapshot.policy.applocker_blocks_hyperv = true;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::Unsupported);
    assert_blocked_without_vm_operation(&report, IssueCode::AppLockerBlocksHyperV);
    assert!(
        report
            .primary_issue()
            .unwrap()
            .explanation
            .contains("AppLocker")
    );
}

#[test]
fn low_memory_and_low_disk_report_resource_blockers() {
    let mut snapshot = ready_snapshot();
    snapshot.memory = MemoryStatus {
        total_bytes: 4 * GIB,
        available_bytes: 2 * GIB,
    };
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::Unsupported);
    assert_blocked_without_vm_operation(&report, IssueCode::LowMemory);

    let mut snapshot = ready_snapshot();
    snapshot.memory = MemoryStatus {
        total_bytes: 16 * GIB,
        available_bytes: GIB / 2,
    };
    let report = report_for(&snapshot);
    assert_blocked_without_vm_operation(&report, IssueCode::LowMemory);

    let mut snapshot = ready_snapshot();
    snapshot.disk.available_bytes = 5 * GIB;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::Unsupported);
    assert_blocked_without_vm_operation(&report, IssueCode::LowDisk);
    assert!(report.primary_issue().unwrap().explanation.contains("GiB"));
}

#[test]
fn missing_features_require_setup_and_unknown_state_requires_probe() {
    let mut snapshot = ready_snapshot();
    snapshot.hyperv_features[0].state = FeatureState::Disabled;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::SetupRequired);
    assert_blocked_without_vm_operation(&report, IssueCode::HyperVFeaturesMissing);
    assert!(
        report
            .primary_issue()
            .unwrap()
            .explanation
            .contains(REQUIRED_HYPERV_FEATURES[0])
    );

    let mut snapshot = ready_snapshot();
    snapshot
        .hyperv_features
        .retain(|feature| feature.name != REQUIRED_HYPERV_FEATURES[1]);
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::Unknown);
    assert_blocked_without_vm_operation(&report, IssueCode::HyperVFeatureStateUnknown);

    let mut snapshot = ready_snapshot();
    snapshot.hyperv_features[2].state = FeatureState::Unknown;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::Unknown);
    assert_blocked_without_vm_operation(&report, IssueCode::HyperVFeatureStateUnknown);
    let mut state = SetupMachine::new();
    match state.on_probe(&report) {
        SetupState::Error { code, .. } => assert_eq!(*code, SetupErrorCode::ProbeFailed),
        other => panic!("expected ProbeFailed error state, got {other:?}"),
    }
}

#[test]
fn disabled_feature_wins_over_pending_feature_reboot() {
    let mut snapshot = ready_snapshot();
    snapshot.hyperv_features[0].state = FeatureState::EnablePendingReboot;
    snapshot.hyperv_features[1].state = FeatureState::EnablePendingReboot;
    snapshot.hyperv_features[2].state = FeatureState::Disabled;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::SetupRequired);
    assert_blocked_without_vm_operation(&report, IssueCode::HyperVFeaturesMissing);
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.code == IssueCode::HyperVFeatureEnablePendingReboot)
    );
}

#[test]
fn required_services_not_running_require_setup() {
    let mut snapshot = ready_snapshot();
    snapshot.services[0].state = ServiceState::Stopped;
    snapshot.services[1].state = ServiceState::NotInstalled;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::SetupRequired);
    assert_blocked_without_vm_operation(&report, IssueCode::RequiredServiceNotRunning);
    let explanation = &report.primary_issue().unwrap().explanation;
    assert!(explanation.contains("vmms"));
    assert!(explanation.contains("stopped"));
    assert!(explanation.contains("hvhost"));
    assert!(explanation.contains("not installed"));

    let mut snapshot = ready_snapshot();
    snapshot.services.clear();
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::SetupRequired);
    assert_blocked_without_vm_operation(&report, IssueCode::RequiredServiceNotRunning);
}

#[test]
fn user_without_vm_management_rights_requires_elevated_setup() {
    let mut snapshot = ready_snapshot();
    snapshot.user = UserStatus::default();
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::SetupRequired);
    assert_blocked_without_vm_operation(&report, IssueCode::UserLacksVmManagementRights);
    assert!(!report.can_manage_vms);
    assert!(report.primary_issue().unwrap().next_action.contains("UAC"));
}

#[test]
fn user_granted_group_but_stale_token_requires_sign_out() {
    let mut snapshot = ready_snapshot();
    snapshot.user = UserStatus {
        is_elevated: false,
        is_admin: false,
        has_hyperv_admin_token: false,
        in_hyperv_administrators_group: true,
    };
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::SignOutRequired);
    assert_blocked_without_vm_operation(&report, IssueCode::SignOutPending);
    assert!(
        report
            .primary_issue()
            .unwrap()
            .next_action
            .contains("Sign out")
    );
}

#[test]
fn every_fixture_issue_has_explanation_and_next_action() {
    let mut snapshots = vec![];
    let mut home = ready_snapshot();
    home.edition = WindowsEdition::Home;
    snapshots.push(home);
    let mut edge = ready_snapshot();
    edge.edition = WindowsEdition::Education;
    snapshots.push(edge);
    let mut arch = ready_snapshot();
    arch.architecture = HostArchitecture::Other("x86".to_owned());
    snapshots.push(arch);
    let mut build = ready_snapshot();
    build.build = 1;
    snapshots.push(build);
    let mut policy = ready_snapshot();
    policy.policy.local_vm_creation_denied = true;
    snapshots.push(policy);
    let mut applocker = ready_snapshot();
    applocker.policy.applocker_blocks_hyperv = true;
    snapshots.push(applocker);
    let mut virt = ready_snapshot();
    virt.firmware_virtualization_enabled = false;
    snapshots.push(virt);
    let mut lowmem = ready_snapshot();
    lowmem.memory.total_bytes = 1;
    snapshots.push(lowmem);
    let mut lowdisk = ready_snapshot();
    lowdisk.disk.available_bytes = 1;
    snapshots.push(lowdisk);
    let mut features = ready_snapshot();
    features.hyperv_features[0].state = FeatureState::Disabled;
    snapshots.push(features);
    let mut unknown = ready_snapshot();
    unknown.hyperv_features[0].state = FeatureState::Unknown;
    snapshots.push(unknown);
    let mut pending = ready_snapshot();
    pending.pending_reboot = true;
    snapshots.push(pending);
    let mut pending_feature = ready_snapshot();
    pending_feature.hyperv_features[0].state = FeatureState::EnablePendingReboot;
    snapshots.push(pending_feature);
    let mut services = ready_snapshot();
    services.services[0].state = ServiceState::Stopped;
    snapshots.push(services);
    let mut rights = ready_snapshot();
    rights.user = UserStatus::default();
    snapshots.push(rights);
    let mut signout = ready_snapshot();
    signout.user = UserStatus {
        in_hyperv_administrators_group: true,
        ..UserStatus::default()
    };
    snapshots.push(signout);

    for snapshot in snapshots {
        let report = report_for(&snapshot);
        assert_ne!(report.status, CapabilityStatus::Ready);
        assert!(!report.issues.is_empty());
        assert_blocked_without_vm_operation(&report, report.issues[0].code);
        for issue in &report.issues {
            assert!(!issue.explanation.trim().is_empty(), "{issue:?}");
            assert!(!issue.next_action.trim().is_empty(), "{issue:?}");
        }
    }
}

#[test]
fn reported_status_serializes_round_trip() {
    let report = report_for(&ready_snapshot());
    let json = serde_json::to_string(&report).unwrap();
    let parsed: CapabilityReport = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, report);
}

// State machine and persistence

fn needs_elevation_snapshot() -> HostSnapshot {
    let mut snapshot = ready_snapshot();
    snapshot.hyperv_features[0].state = FeatureState::Disabled;
    snapshot
}

fn report_with_status(status: CapabilityStatus) -> CapabilityReport {
    let mut snapshot = ready_snapshot();
    match status {
        CapabilityStatus::Ready => {}
        CapabilityStatus::SetupRequired => {
            snapshot.hyperv_features[0].state = FeatureState::Disabled;
        }
        CapabilityStatus::RebootRequired => snapshot.pending_reboot = true,
        CapabilityStatus::SignOutRequired => {
            snapshot.user = UserStatus {
                in_hyperv_administrators_group: true,
                ..UserStatus::default()
            };
        }
        CapabilityStatus::Unsupported => snapshot.edition = WindowsEdition::Home,
        CapabilityStatus::Unknown => snapshot.hyperv_features[0].state = FeatureState::Unknown,
    }
    report_for(&snapshot)
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "omsubsys-hyperv-setup-test-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn state_starts_not_checked_and_maps_unsupported_reports() {
    let mut machine = SetupMachine::new();
    assert_eq!(machine.state(), &SetupState::NotChecked);
    assert!(!machine.record().reboot_required);
    assert!(!machine.record().sign_out_required);

    let mut home = ready_snapshot();
    home.edition = WindowsEdition::Home;
    assert_eq!(
        machine.on_probe(&report_for(&home)),
        &SetupState::Unsupported {
            reason: UnsupportedReason::WindowsEditionHome
        }
    );

    let mut virt = ready_snapshot();
    virt.firmware_virtualization_enabled = false;
    assert_eq!(
        machine.on_probe(&report_for(&virt)),
        &SetupState::Unsupported {
            reason: UnsupportedReason::FirmwareVirtualizationDisabled
        }
    );

    let mut policy = ready_snapshot();
    policy.policy.local_vm_creation_denied = true;
    assert_eq!(
        machine.on_probe(&report_for(&policy)),
        &SetupState::Unsupported {
            reason: UnsupportedReason::PolicyBlocked
        }
    );

    let mut lowmem = ready_snapshot();
    lowmem.memory.total_bytes = 1;
    assert_eq!(
        machine.on_probe(&report_for(&lowmem)),
        &SetupState::Unsupported {
            reason: UnsupportedReason::LowMemory
        }
    );

    let mut lowdisk = ready_snapshot();
    lowdisk.disk.available_bytes = 1;
    assert_eq!(
        machine.on_probe(&report_for(&lowdisk)),
        &SetupState::Unsupported {
            reason: UnsupportedReason::LowDisk
        }
    );
}

#[test]
fn setup_enabling_awaiting_reboot_resume_ready() {
    let temp = TempDir::new();
    let store = FileSetupStore::new(temp.path().join("state.json"));
    let mut machine = SetupMachine::new();
    assert_eq!(
        machine.on_probe(&report_for(&needs_elevation_snapshot())),
        &SetupState::NeedsElevation
    );
    machine.save(&store).unwrap();

    machine.begin_setup().unwrap();
    assert_eq!(machine.state(), &SetupState::Enabling);
    assert_eq!(
        machine.on_probe(&report_for(&needs_elevation_snapshot())),
        &SetupState::Enabling
    );
    assert!(machine.begin_setup().is_err());
    // Helpers can also be driven via decoded exit codes.
    let status = decode_exit_code(EXIT_REBOOT_REQUIRED).unwrap();
    assert_eq!(
        machine.on_helper_exit(&status).unwrap(),
        &SetupState::AwaitingReboot
    );
    assert!(machine.record().reboot_required);
    assert!(!machine.record().sign_out_required);
    machine.save(&store).unwrap();

    // Simulate app restart before restarting Windows: state is restored.
    let mut resumed = SetupMachine::load(&store).unwrap();
    assert_eq!(resumed.state(), &SetupState::AwaitingReboot);
    assert!(resumed.record().reboot_required);

    // Before the reboot, a probe still reports reboot pending.
    assert_eq!(
        resumed.on_probe(&report_with_status(CapabilityStatus::RebootRequired)),
        &SetupState::AwaitingReboot
    );
    assert!(resumed.record().reboot_required);

    // After the reboot the probe is ready and setup resumes to Ready.
    assert_eq!(
        resumed.on_probe(&report_with_status(CapabilityStatus::Ready)),
        &SetupState::Ready
    );
    assert_eq!(resumed.state(), &SetupState::Ready);
    assert!(!resumed.record().reboot_required);
    assert!(!resumed.record().sign_out_required);
    resumed.save(&store).unwrap();
    let reloaded = SetupMachine::load(&store).unwrap();
    assert_eq!(reloaded.state(), &SetupState::Ready);
}

#[test]
fn setup_enabling_awaiting_sign_out_resume_ready() {
    let temp = TempDir::new();
    let store = FileSetupStore::new(temp.path().join("state.json"));
    let mut machine = SetupMachine::new();
    machine.on_probe(&report_for(&needs_elevation_snapshot()));
    machine.begin_setup().unwrap();
    let status = decode_exit_code(EXIT_SIGN_OUT_REQUIRED).unwrap();
    assert_eq!(
        machine.on_helper_exit(&status).unwrap(),
        &SetupState::AwaitingSignOut
    );
    assert!(machine.record().sign_out_required);
    assert!(!machine.record().reboot_required);
    machine.save(&store).unwrap();

    let mut resumed = SetupMachine::load(&store).unwrap();
    // If the probe cannot yet see refreshed token group membership, the
    // persisted sign-out requirement avoids launching a second UAC prompt.
    let mut stale_snapshot = ready_snapshot();
    stale_snapshot.user = UserStatus::default();
    let stale_report = report_for(&stale_snapshot);
    assert_eq!(stale_report.status, CapabilityStatus::SetupRequired);
    assert_eq!(
        resumed.on_probe(&stale_report),
        &SetupState::AwaitingSignOut
    );
    assert_eq!(
        resumed.on_probe(&report_with_status(CapabilityStatus::SignOutRequired)),
        &SetupState::AwaitingSignOut
    );
    assert_eq!(
        resumed.on_probe(&report_with_status(CapabilityStatus::Ready)),
        &SetupState::Ready
    );
    assert!(!resumed.record().sign_out_required);
}

#[test]
fn awaiting_sign_out_service_only_issue_requires_elevation() {
    let mut machine = SetupMachine::new();
    machine.on_probe(&report_with_status(CapabilityStatus::SetupRequired));
    machine.begin_setup().unwrap();
    let sign_out = decode_exit_code(EXIT_SIGN_OUT_REQUIRED).unwrap();
    assert_eq!(
        machine.on_helper_exit(&sign_out).unwrap(),
        &SetupState::AwaitingSignOut
    );
    assert!(machine.record().sign_out_required);

    let mut snapshot = ready_snapshot();
    snapshot.services[0].state = ServiceState::Stopped;
    let report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::SetupRequired);
    assert!(
        report
            .issues
            .iter()
            .all(|issue| issue.code == IssueCode::RequiredServiceNotRunning)
    );
    assert_eq!(machine.on_probe(&report), &SetupState::NeedsElevation);
    assert!(!machine.record().sign_out_required);
}

#[test]
fn setup_can_await_reboot_then_sign_out_then_ready() {
    let mut machine = SetupMachine::new();
    machine.on_probe(&report_for(&needs_elevation_snapshot()));
    machine.begin_setup().unwrap();
    let both = decode_exit_code(EXIT_REBOOT_AND_SIGN_OUT_REQUIRED).unwrap();
    assert_eq!(
        machine.on_helper_exit(&both).unwrap(),
        &SetupState::AwaitingReboot
    );
    assert!(machine.record().reboot_required);
    assert!(machine.record().sign_out_required);

    assert_eq!(
        machine.on_probe(&report_with_status(CapabilityStatus::RebootRequired)),
        &SetupState::AwaitingReboot
    );
    assert!(machine.record().sign_out_required);

    assert_eq!(
        machine.on_probe(&report_with_status(CapabilityStatus::SignOutRequired)),
        &SetupState::AwaitingSignOut
    );
    assert!(!machine.record().reboot_required);
    assert!(machine.record().sign_out_required);

    assert_eq!(
        machine.on_probe(&report_with_status(CapabilityStatus::Ready)),
        &SetupState::Ready
    );
}

#[test]
fn awaiting_reboot_resume_with_remaining_work_requires_elevation_again() {
    let mut machine = SetupMachine::new();
    machine.on_probe(&report_for(&needs_elevation_snapshot()));
    machine.begin_setup().unwrap();
    let reboot = decode_exit_code(EXIT_REBOOT_REQUIRED).unwrap();
    assert_eq!(
        machine.on_helper_exit(&reboot).unwrap(),
        &SetupState::AwaitingReboot
    );
    assert!(machine.record().reboot_required);

    // Still pending before the restart.
    assert_eq!(
        machine.on_probe(&report_with_status(CapabilityStatus::RebootRequired)),
        &SetupState::AwaitingReboot
    );

    // After restart, remaining setup work (features/rights/services) sends the
    // machine back to NeedsElevation, and setup can be launched again.
    assert_eq!(
        machine.on_probe(&report_for(&needs_elevation_snapshot())),
        &SetupState::NeedsElevation
    );
    assert!(!machine.record().reboot_required);
    assert!(!machine.record().sign_out_required);
    machine.begin_setup().unwrap();
    assert_eq!(machine.state(), &SetupState::Enabling);
    let ok = decode_exit_code(EXIT_OK).unwrap();
    assert_eq!(machine.on_helper_exit(&ok).unwrap(), &SetupState::Ready);
}

#[test]
fn awaiting_reboot_with_sign_out_flag_resumes_to_needs_elevation_if_work_remains() {
    let mut machine = SetupMachine::new();
    machine.on_probe(&report_with_status(CapabilityStatus::SetupRequired));
    machine.begin_setup().unwrap();
    let both = decode_exit_code(EXIT_REBOOT_AND_SIGN_OUT_REQUIRED).unwrap();
    assert_eq!(
        machine.on_helper_exit(&both).unwrap(),
        &SetupState::AwaitingReboot
    );
    assert!(machine.record().reboot_required);
    assert!(machine.record().sign_out_required);

    // If after the restart the host still needs setup (e.g. grant did not
    // complete), persisted flags clear and a new elevation is requested.
    assert_eq!(
        machine.on_probe(&report_with_status(CapabilityStatus::SetupRequired)),
        &SetupState::NeedsElevation
    );
    assert!(!machine.record().reboot_required);
    assert!(!machine.record().sign_out_required);
    machine.begin_setup().unwrap();
    assert_eq!(machine.state(), &SetupState::Enabling);
}

#[test]
fn helper_failed_status_and_exit_codes_map_to_distinct_error_codes() {
    // Explicit success=false status is handled as an enable failure.
    let mut machine = SetupMachine::new();
    machine.on_probe(&report_with_status(CapabilityStatus::SetupRequired));
    machine.begin_setup().unwrap();
    let failed = HelperExitStatus {
        success: false,
        reboot_required: true,
        sign_out_required: true,
    };
    match machine.on_helper_exit(&failed).unwrap() {
        SetupState::Error { code, message } => {
            assert_eq!(*code, SetupErrorCode::EnableFailed);
            assert!(message.contains("failure"));
        }
        other => panic!("expected Error, got {other:?}"),
    }
    assert!(!machine.record().reboot_required);
    assert!(!machine.record().sign_out_required);

    let cases = [
        (EXIT_USAGE, SetupErrorCode::HelperUsage),
        (EXIT_NOT_ELEVATED, SetupErrorCode::HelperNotElevated),
        (EXIT_UNSUPPORTED_HOST, SetupErrorCode::HelperUnsupportedHost),
        (EXIT_ENABLE_FAILED, SetupErrorCode::EnableFailed),
        (EXIT_GRANT_FAILED, SetupErrorCode::GrantFailed),
        (EXIT_POLICY_BLOCKED, SetupErrorCode::HelperPolicyBlocked),
        (EXIT_PROBE_FAILED, SetupErrorCode::ProbeFailed),
        (9_999, SetupErrorCode::HelperUnknownExitCode),
    ];
    for (exit_code, expected) in cases {
        let mut machine = SetupMachine::new();
        machine.on_probe(&report_with_status(CapabilityStatus::SetupRequired));
        machine.begin_setup().unwrap();
        match machine.on_helper_exit_code(exit_code).unwrap() {
            SetupState::Error { code, message } => {
                assert_eq!(*code, expected, "exit code {exit_code}");
                assert!(!message.trim().is_empty());
            }
            other => panic!("exit code {exit_code}: expected Error, got {other:?}"),
        }
        assert!(!machine.record().reboot_required);
        assert!(!machine.record().sign_out_required);
    }

    // Failure helper methods require Enabling.
    let mut not_enabling = SetupMachine::new();
    assert!(matches!(
        not_enabling.on_helper_exit_code(EXIT_ENABLE_FAILED),
        Err(SetupError::InvalidTransition { .. })
    ));
}

#[test]
fn uac_launch_failures_map_to_distinct_error_codes() {
    let cases = [
        (UacLaunchError::Cancelled, SetupErrorCode::HelperCancelled),
        (
            UacLaunchError::InvalidProgram("bad path".to_owned()),
            SetupErrorCode::HelperInvalidProgram,
        ),
        (
            UacLaunchError::Spawn("spawn failed".to_owned()),
            SetupErrorCode::HelperSpawnFailed,
        ),
        (
            UacLaunchError::Wait("wait failed".to_owned()),
            SetupErrorCode::HelperWaitFailed,
        ),
        (
            UacLaunchError::UnsupportedPlatform,
            SetupErrorCode::HelperUnsupportedPlatform,
        ),
    ];
    for (error, expected) in cases {
        let mut machine = SetupMachine::new();
        machine.on_probe(&report_with_status(CapabilityStatus::SetupRequired));
        machine.begin_setup().unwrap();
        match machine.on_launch_failure(&error).unwrap() {
            SetupState::Error { code, message } => {
                assert_eq!(*code, expected, "{error:?}");
                assert!(!message.trim().is_empty());
            }
            other => panic!("{error:?}: expected Error, got {other:?}"),
        }
        assert!(!machine.record().reboot_required);
        assert!(!machine.record().sign_out_required);
    }

    let mut not_enabling = SetupMachine::new();
    assert!(matches!(
        not_enabling.on_launch_failure(&UacLaunchError::Cancelled),
        Err(SetupError::InvalidTransition { .. })
    ));
}

#[test]
fn helper_success_without_restart_reaches_ready_and_is_idempotent() {
    let mut machine = SetupMachine::new();
    machine.on_probe(&report_for(&needs_elevation_snapshot()));
    machine.begin_setup().unwrap();
    let ok = decode_exit_code(EXIT_OK).unwrap();
    assert_eq!(machine.on_helper_exit(&ok).unwrap(), &SetupState::Ready);

    // Ready stays Ready and refuses to launch another UAC setup prompt.
    assert_eq!(
        machine.on_probe(&report_with_status(CapabilityStatus::Ready)),
        &SetupState::Ready
    );
    assert!(matches!(
        machine.begin_setup().unwrap_err(),
        SetupError::InvalidTransition { .. }
    ));
    assert!(machine.on_helper_exit(&ok).is_err());
}

#[test]
fn invalid_transitions_and_errors_fail_closed_and_recover() {
    let mut machine = SetupMachine::new();
    assert!(machine.begin_setup().is_err());
    assert!(machine.on_helper_exit(&HelperExitStatus::ok()).is_err());

    machine.on_probe(&report_with_status(CapabilityStatus::SetupRequired));
    machine.begin_setup().unwrap();
    assert!(machine.begin_setup().is_err());
    machine
        .on_failure(SetupErrorCode::HelperCancelled, "user cancelled UAC")
        .unwrap();
    assert_eq!(
        machine.state(),
        &SetupState::Error {
            code: SetupErrorCode::HelperCancelled,
            message: "user cancelled UAC".to_owned()
        }
    );
    assert!(!machine.record().reboot_required);
    assert!(!machine.record().sign_out_required);
    // A fresh probe after an error recovers to the correct state.
    assert_eq!(
        machine.on_probe(&report_with_status(CapabilityStatus::SetupRequired)),
        &SetupState::NeedsElevation
    );
}

#[test]
fn record_persistence_rejects_malformed_and_wrong_schema() {
    let temp = TempDir::new();
    let path = temp.path().join("state.json");
    let store = FileSetupStore::new(&path);
    assert_eq!(store.load().unwrap(), None);

    let missing = machine_state_file_missing(&path);
    assert!(missing);

    fs::write(&path, b"{not json").unwrap();
    assert!(matches!(
        store.load().unwrap_err(),
        SetupError::InvalidRecord(_)
    ));

    let wrong_schema = SetupRecord {
        schema_version: 99,
        state: SetupState::Ready,
        reboot_required: false,
        sign_out_required: false,
    };
    fs::write(&path, serde_json::to_vec(&wrong_schema).unwrap()).unwrap();
    assert!(matches!(
        store.load().unwrap_err(),
        SetupError::InvalidRecord(_)
    ));

    let unknown_field = br#"{"schema_version":1,"state":{"kind":"ready"},"reboot_required":false,"sign_out_required":false,"extra":true}"#;
    fs::write(&path, unknown_field).unwrap();
    assert!(matches!(
        store.load().unwrap_err(),
        SetupError::InvalidRecord(_)
    ));
}

fn machine_state_file_missing(path: &Path) -> bool {
    !path.exists()
}

#[test]
fn on_probe_and_save_persists_state_and_roundtrips_record() {
    let temp = TempDir::new();
    let store = FileSetupStore::new(temp.path().join("nested/state.json"));
    let mut machine = SetupMachine::new();
    machine
        .on_probe_and_save(&report_with_status(CapabilityStatus::Ready), &store)
        .unwrap();
    let record = machine.record().clone();
    let json = serde_json::to_string(&record).unwrap();
    let parsed: SetupRecord = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, record);
    assert_eq!(
        SetupMachine::load(&store).unwrap().state(),
        &SetupState::Ready
    );
}

#[cfg(not(windows))]
#[test]
fn appdata_store_is_unsupported_off_windows() {
    assert_eq!(
        AppDataSetupStore::open().unwrap_err(),
        SetupError::UnsupportedPlatform
    );
}

#[cfg(not(windows))]
#[test]
fn probe_is_unsupported_off_windows() {
    assert_eq!(
        probe_host().unwrap_err(),
        omsubsys_hyperv_setup::ProbeError::UnsupportedPlatform
    );
}

#[cfg(not(windows))]
#[test]
fn non_windows_native_helper_reports_unsupported_platform_and_usage() {
    assert_eq!(run_native_helper(["--status"]), EXIT_UNSUPPORTED_HOST);
    assert_eq!(
        run_native_helper(["--enable-hyperv"]),
        EXIT_UNSUPPORTED_HOST
    );
    assert_eq!(run_native_helper(["--grant-user"]), EXIT_UNSUPPORTED_HOST);
    assert_eq!(run_native_helper(["--setup"]), EXIT_UNSUPPORTED_HOST);
    assert_eq!(run_native_helper(["--bogus"]), EXIT_USAGE);
    assert_eq!(run_native_helper(Vec::<String>::new()), EXIT_USAGE);
}

// Helper fixed argument surface and dispatch

#[test]
fn helper_parser_accepts_only_four_exact_fixed_flags() {
    for command in HelperCommand::ALL {
        let parsed = parse_helper_args([command.flag()]).unwrap();
        assert_eq!(parsed, command);
    }
    assert_eq!(
        HelperCommand::ALL.map(HelperCommand::flag),
        ["--status", "--enable-hyperv", "--grant-user", "--setup"]
    );
}

#[test]
fn helper_parser_rejects_unknown_extra_and_arbitrary_arguments() {
    let invalid_cases: Vec<Vec<&str>> = vec![
        vec![],
        vec!["--setup", "--status"],
        vec!["--enable-hyperv", "extra"],
        vec!["--status", "--"],
        vec!["--grant-user=S-1-5-32-578"],
        vec!["--setup=true"],
        vec!["cmd"],
        vec!["cmd", "/c", "whoami"],
        vec!["powershell", "-Command", "Start-Process x"],
        vec![r"C:\Windows\System32\cmd.exe"],
        vec!["--grant-user", "Administrator"],
        vec!["--status "],
        vec!["--STATUS"],
        vec!["--status\0--setup"],
    ];
    for case in invalid_cases {
        let error = parse_helper_args(case.clone()).unwrap_err();
        assert!(
            matches!(error, HelperError::InvalidArguments(_)),
            "case {case:?} -> {error:?}"
        );
        assert_eq!(error.exit_code(), EXIT_USAGE);
    }
}

struct FakeOps {
    elevated: bool,
    report: CapabilityReport,
    enable: Result<(bool, bool), HelperError>,
    grant: Result<(bool, bool), HelperError>,
    probe_error: Option<HelperError>,
    calls: RefCell<Vec<&'static str>>,
}

impl FakeOps {
    fn elevated_for(report: CapabilityReport) -> Self {
        Self {
            elevated: true,
            report,
            enable: Ok((false, true)),
            grant: Ok((false, true)),
            probe_error: None,
            calls: RefCell::new(Vec::new()),
        }
    }
}

impl HelperOperations for FakeOps {
    fn is_elevated(&self) -> bool {
        self.elevated
    }

    fn status(&self) -> Result<HelperStatus, HelperError> {
        self.calls.borrow_mut().push("status");
        Ok(HelperStatus {
            snapshot: ready_snapshot(),
            report: self.report.clone(),
        })
    }

    fn probe_report(&self) -> Result<CapabilityReport, HelperError> {
        self.calls.borrow_mut().push("probe");
        if let Some(error) = &self.probe_error {
            return Err(error.clone());
        }
        Ok(self.report.clone())
    }

    fn enable_hyperv(&self) -> Result<omsubsys_hyperv_setup::helper::EnableOutcome, HelperError> {
        self.calls.borrow_mut().push("enable");
        self.enable
            .as_ref()
            .map(|&(already_enabled, reboot_required)| {
                omsubsys_hyperv_setup::helper::EnableOutcome {
                    already_enabled,
                    reboot_required,
                }
            })
            .map_err(Clone::clone)
    }

    fn grant_user(&self) -> Result<omsubsys_hyperv_setup::helper::GrantOutcome, HelperError> {
        self.calls.borrow_mut().push("grant");
        self.grant
            .as_ref()
            .map(|&(already_member, sign_out_required)| {
                omsubsys_hyperv_setup::helper::GrantOutcome {
                    already_member,
                    sign_out_required,
                }
            })
            .map_err(Clone::clone)
    }
}

#[test]
fn helper_refuses_elevation_and_invalid_args_before_actions() {
    let mut ops = FakeOps::elevated_for(report_with_status(CapabilityStatus::SetupRequired));
    ops.elevated = false;
    assert_eq!(
        execute_helper(["--setup"], &ops).unwrap_err(),
        HelperError::NotElevated
    );
    assert!(ops.calls.borrow().is_empty());
    assert_eq!(
        execute_helper(["--bogus"], &ops).unwrap_err().exit_code(),
        EXIT_USAGE
    );
    assert!(ops.calls.borrow().is_empty());
}

#[test]
fn helper_setup_combines_enable_and_grant_with_fixed_result_codes() {
    let ops = FakeOps::elevated_for(report_with_status(CapabilityStatus::SetupRequired));
    let result = execute_helper(["--setup"], &ops).unwrap();
    assert_eq!(result.exit_code(), EXIT_REBOOT_AND_SIGN_OUT_REQUIRED);
    assert_eq!(
        result,
        HelperResult::Setup {
            already_enabled: false,
            reboot_required: true,
            already_member: false,
            sign_out_required: true,
        }
    );
    assert_eq!(*ops.calls.borrow(), vec!["probe", "enable", "grant"]);
    let status = result.exit_status();
    assert_eq!(status, HelperExitStatus::success(true, true));
    assert_eq!(decode_exit_code(result.exit_code()).unwrap(), status);
}

#[test]
fn helper_actions_report_structured_status_and_exit_codes() {
    let ops = FakeOps::elevated_for(report_with_status(CapabilityStatus::SetupRequired));
    let status = execute_helper(["--status"], &ops).unwrap();
    assert_eq!(status.exit_code(), EXIT_OK);
    assert!(matches!(status, HelperResult::Status { .. }));

    let ops = FakeOps::elevated_for(report_with_status(CapabilityStatus::SetupRequired));
    let enable = execute_helper(["--enable-hyperv"], &ops).unwrap();
    assert_eq!(enable.exit_code(), EXIT_REBOOT_REQUIRED);
    assert_eq!(*ops.calls.borrow(), vec!["probe", "enable"]);

    let ops = FakeOps::elevated_for(report_with_status(CapabilityStatus::SetupRequired));
    let grant = execute_helper(["--grant-user"], &ops).unwrap();
    assert_eq!(grant.exit_code(), EXIT_SIGN_OUT_REQUIRED);
    assert_eq!(*ops.calls.borrow(), vec!["probe", "grant"]);
}

#[test]
fn helper_preflight_blocks_home_and_policy_without_mutating() {
    let mut home = ready_snapshot();
    home.edition = WindowsEdition::Home;
    let report = report_for(&home);
    let ops = FakeOps::elevated_for(report);
    let error = execute_helper(["--setup"], &ops).unwrap_err();
    assert!(matches!(error, HelperError::UnsupportedHost(_)));
    assert_eq!(error.exit_code(), EXIT_UNSUPPORTED_HOST);
    assert_eq!(*ops.calls.borrow(), vec!["probe"]);

    let mut policy = ready_snapshot();
    policy.policy.local_vm_creation_denied = true;
    let report = report_for(&policy);
    let ops = FakeOps::elevated_for(report);
    let error = execute_helper(["--setup"], &ops).unwrap_err();
    assert!(matches!(error, HelperError::PolicyBlocked(_)));
    assert_eq!(error.exit_code(), EXIT_POLICY_BLOCKED);
    assert_eq!(*ops.calls.borrow(), vec!["probe"]);
}

#[test]
fn helper_preflight_blocks_restart_pending_and_unknown_features() {
    let mut snapshot = ready_snapshot();
    snapshot.pending_reboot = true;
    let ops = FakeOps::elevated_for(report_for(&snapshot));
    let error = execute_helper(["--setup"], &ops).unwrap_err();
    match error {
        HelperError::UnsupportedHost(message) => assert!(message.contains("pending restart")),
        other => panic!("expected unsupported-host restart-pending error, got {other:?}"),
    }
    assert_eq!(*ops.calls.borrow(), vec!["probe"]);

    snapshot.pending_reboot = false;
    snapshot.hyperv_features[0].state = FeatureState::Unknown;
    let ops = FakeOps::elevated_for(report_for(&snapshot));
    assert!(matches!(
        execute_helper(["--setup"], &ops),
        Err(HelperError::ProbeFailed(_))
    ));
    assert_eq!(*ops.calls.borrow(), vec!["probe"]);
}

#[test]
fn helper_preflight_checks_policy_before_status_acceptance() {
    let mut snapshot = ready_snapshot();
    snapshot.hyperv_features[0].state = FeatureState::Disabled;
    let mut report = report_for(&snapshot);
    assert_eq!(report.status, CapabilityStatus::SetupRequired);
    report
        .issues
        .push(omsubsys_hyperv_setup::model::CapabilityIssue {
            code: IssueCode::VmCreationDeniedByPolicy,
            explanation: "policy denies local VMs".to_owned(),
            next_action: "ask an administrator".to_owned(),
        });
    let ops = FakeOps::elevated_for(report);
    let error = execute_helper(["--setup"], &ops).unwrap_err();
    assert!(matches!(error, HelperError::PolicyBlocked(_)));
    assert_eq!(error.exit_code(), EXIT_POLICY_BLOCKED);
    assert_eq!(*ops.calls.borrow(), vec!["probe"]);
}

#[test]
fn helper_action_errors_map_to_structured_exit_codes() {
    let mut ops = FakeOps::elevated_for(report_with_status(CapabilityStatus::SetupRequired));
    ops.enable = Err(HelperError::EnableFailed("dism failed".to_owned()));
    let error = execute_helper(["--enable-hyperv"], &ops).unwrap_err();
    assert_eq!(error.exit_code(), EXIT_ENABLE_FAILED);
    assert!(matches!(error, HelperError::EnableFailed(_)));

    let mut ops = FakeOps::elevated_for(report_with_status(CapabilityStatus::SetupRequired));
    ops.grant = Err(HelperError::GrantFailed("netapi failed".to_owned()));
    let error = execute_helper(["--grant-user"], &ops).unwrap_err();
    assert_eq!(error.exit_code(), EXIT_GRANT_FAILED);
    assert!(matches!(error, HelperError::GrantFailed(_)));

    let mut ops = FakeOps::elevated_for(report_with_status(CapabilityStatus::SetupRequired));
    ops.probe_error = Some(HelperError::ProbeFailed("wmi failed".to_owned()));
    let error = execute_helper(["--setup"], &ops).unwrap_err();
    assert_eq!(error.exit_code(), EXIT_PROBE_FAILED);
    assert!(matches!(error, HelperError::ProbeFailed(_)));
}

#[test]
fn helper_exit_code_decoding_covers_success_and_failure_codes() {
    assert_eq!(
        decode_exit_code(EXIT_OK).unwrap(),
        HelperExitStatus::success(false, false)
    );
    assert_eq!(
        decode_exit_code(EXIT_REBOOT_REQUIRED).unwrap(),
        HelperExitStatus::success(true, false)
    );
    assert_eq!(
        decode_exit_code(EXIT_SIGN_OUT_REQUIRED).unwrap(),
        HelperExitStatus::success(false, true)
    );
    assert_eq!(
        decode_exit_code(EXIT_REBOOT_AND_SIGN_OUT_REQUIRED).unwrap(),
        HelperExitStatus::success(true, true)
    );
    assert_eq!(
        decode_exit_code(EXIT_USAGE).unwrap_err().exit_code(),
        EXIT_USAGE
    );
    assert_eq!(
        decode_exit_code(EXIT_NOT_ELEVATED).unwrap_err().exit_code(),
        EXIT_NOT_ELEVATED
    );
    assert_eq!(
        decode_exit_code(EXIT_UNSUPPORTED_HOST)
            .unwrap_err()
            .exit_code(),
        EXIT_UNSUPPORTED_HOST
    );
    assert_eq!(
        decode_exit_code(EXIT_POLICY_BLOCKED)
            .unwrap_err()
            .exit_code(),
        EXIT_POLICY_BLOCKED
    );
    assert_eq!(
        decode_exit_code(EXIT_ENABLE_FAILED)
            .unwrap_err()
            .exit_code(),
        EXIT_ENABLE_FAILED
    );
    assert_eq!(
        decode_exit_code(EXIT_GRANT_FAILED).unwrap_err().exit_code(),
        EXIT_GRANT_FAILED
    );
    assert_eq!(
        decode_exit_code(EXIT_PROBE_FAILED).unwrap_err().exit_code(),
        EXIT_PROBE_FAILED
    );
    assert!(matches!(
        decode_exit_code(9_999).unwrap_err(),
        HelperError::UnknownExitCode(9_999)
    ));
    let unknown = decode_exit_code(EXIT_UNKNOWN_FAILURE).unwrap_err();
    assert_eq!(unknown, HelperError::UnknownExitCode(EXIT_UNKNOWN_FAILURE));
    assert_eq!(unknown.exit_code(), EXIT_UNKNOWN_FAILURE);
}

// UAC launch construction

#[test]
fn uac_launch_uses_fixed_runas_verb_and_exact_command_flag() {
    let helper = r"C:\Program Files\omsubsys\omsubsys-hyperv-helper.exe";
    for command in HelperCommand::ALL {
        let launch = build_uac_launch(helper, command).unwrap();
        assert_eq!(launch.verb(), "runas");
        assert_eq!(launch.program(), Path::new(helper));
        assert_eq!(launch.parameters(), command.flag());
        assert_eq!(launch.parameters().split_whitespace().count(), 1);
    }
    let unc = r"\\server\share\omsubsys-hyperv-helper.exe";
    assert!(matches!(
        build_uac_launch(unc, HelperCommand::Setup).unwrap_err(),
        UacLaunchError::InvalidProgram(_)
    ));
}

#[test]
fn uac_launch_rejects_relative_non_exe_and_unsafe_paths() {
    let invalid_paths = [
        "",
        "omsubsys-hyperv-helper.exe",
        r".\omsubsys-hyperv-helper.exe",
        r"C:omsubsys-hyperv-helper.exe",
        r"\\server\share\omsubsys-hyperv-helper.exe",
        r"\\?\C:\Program Files\omsubsys\helper.exe",
        r"\\.\C:\Program Files\omsubsys\helper.exe",
        r"C:\Program Files\omsubsys\helper.bat",
        r"C:\Program Files\omsubsys\helper.cmd",
        r"C:\Program Files\omsubsys\helper.ps1",
        r"C:\Program Files\omsubsys\..\evil.exe",
        "C:\\Program Files\\omsubsys\\bad\"quote.exe",
        "/usr/local/bin/omsubsys-hyperv-helper.exe",
        "C:\\Program Files\\omsubsys\\helper.exe\n",
    ];
    for path in invalid_paths {
        let error = build_uac_launch(path, HelperCommand::Setup).unwrap_err();
        assert!(
            matches!(error, UacLaunchError::InvalidProgram(_)),
            "path {path:?} -> {error:?}"
        );
    }
    let nul_path = "C:\\Program Files\\omsubsys\\helper.exe\0";
    assert!(build_uac_launch(nul_path, HelperCommand::Setup).is_err());
}

#[cfg(not(windows))]
#[test]
fn uac_launch_is_unsupported_off_windows() {
    let launch = build_uac_launch(
        r"C:\Program Files\omsubsys\helper.exe",
        HelperCommand::Setup,
    )
    .unwrap();
    assert_eq!(
        launch.launch().unwrap_err(),
        UacLaunchError::UnsupportedPlatform
    );
}
