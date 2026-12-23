# omsubsys-hyperv-setup

Hyper-V host capability checks and an elevated, one-time setup helper for
omsubsys local VMs on Windows 11.

Managed local VMs need elevation once to enable Windows optional features and
grant the current user VM-management rights, while the omsubsys launcher and
viewer must stay medium-integrity processes. This crate keeps the whole
boundary in one place:

* pure, host-testable host snapshot, capability evaluation and setup state
  machine;
* a real Windows probe using non-localized APIs (registry, WMI
  `Win32_OptionalFeature`, Service Control Manager, token/group APIs,
  `GlobalMemoryStatusEx`, `GetDiskFreeSpaceExW`, `IsProcessorFeaturePresent`);
* a narrowly scoped one-shot helper binary, `omsubsys-hyperv-helper.exe`, with
  a fixed argument surface and no arbitrary command/path input;
* a `ShellExecuteExW("runas")` launch builder used only by the unelevated app.

## Modules and public surface

| Module | Responsibility |
| --- | --- |
| `model` | Plain-data `HostSnapshot`, `HostArchitecture`, `WindowsEdition`, feature/service/memory/disk/policy/user status, `CapabilityStatus`, `IssueCode`, `CapabilityIssue`, `CapabilityReport`, `LocalVmBlocked`, thresholds and required feature/service/SID constants. |
| `evaluate` | Pure `evaluate_host(&HostSnapshot) -> CapabilityReport` and the fail-closed `CapabilityReport::require_local_vm_ready()` gate. Every unsupported or incomplete state produces a concrete explanation and next action. |
| `state` | Setup state machine (`SetupMachine`), persisted `SetupRecord`, `FileSetupStore` (atomic JSON at a caller path) and `AppDataSetupStore` (`%LOCALAPPDATA%\omsubsys\hyperv-setup.json`, owner-only ACL through `omsubsys-windows`). |
| `probe` | `probe_host() -> Result<HostSnapshot, ProbeError>`, implemented with real Windows APIs behind `#[cfg(windows)]`. Off Windows it returns `ProbeError::UnsupportedPlatform`. |
| `helper` | Fixed CLI parser, `HelperCommand`, `HelperOperations` trait, `execute_helper`/`run_helper_cli`, structured exit codes and `HelperExitStatus` decoding. |
| `uac` | `build_uac_launch(path, HelperCommand)` pure construction/validation and `UacLaunch::launch()` using `ShellExecuteExW("runas")` on Windows. |
| `windows_ops` | `#[cfg(windows)]` elevated operations: runtime-loaded DISM API feature enable (`LoadLibraryExW(System32\dismapi.dll, LOAD_LIBRARY_SEARCH_SYSTEM32)` + `GetProcAddress`), fixed service start, and adding the interactive session user to the localized built-in Hyper-V Administrators group by SID. |

The binary `omsubsys-hyperv-helper` is a thin wrapper around
`run_native_helper(std::env::args_os().skip(1))`.

## Detection and capability evaluation

The Windows probe reads only non-localized values; it never parses localized
`dism.exe`, PowerShell or `wmic` output.

| Signal | Source | Notes |
| --- | --- | --- |
| Edition / build / UBR | `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion` values `EditionID`, `ProductName`, `CurrentBuildNumber`/`CurrentBuild`, `UBR` | `EditionID` is classified in `WindowsEdition::classify`; Pro/Enterprise are supported, Home gets the explicit SSH-only explanation. |
| Architecture | `GetNativeSystemInfo` | `x86_64` and `aarch64` supported. |
| Hyper-V features | WMI `Win32_OptionalFeature` (`InstallState`: 1 enabled, 2/3 disabled/absent, otherwise unknown) for `Microsoft-Hyper-V-Hypervisor`, `Microsoft-Hyper-V-Services`, `Microsoft-Hyper-V-Management-Clients` | Queried through typed COM interfaces in the `windows` crate; no command output parsing. A missing query row maps to `Unknown` (not `Disabled`) so it fails closed into setup/unknown-state handling. |
| Firmware virtualization | `IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED)` | Disabled -> unsupported with a UEFI/BIOS next action. |
| Required services | `OpenSCManagerW` / `OpenServiceW` / `QueryServiceStatusEx` for `vmms` and `hvhost` | Missing services map to `NotInstalled`, access failures to `Unknown`. |
| Memory | `GlobalMemoryStatusEx` | Requires at least 8 GiB total and 2 GiB currently available. |
| Disk | `GetDiskFreeSpaceExW` on the per-user LocalAppData volume | Requires at least 20 GiB free. The result describes the calling account's profile volume, which can differ when UAC uses another account. |
| Pending reboot | Registry keys `Component Based Servicing\RebootPending`, `RebootInProgress`, `WindowsUpdate\Auto Update\RebootRequired`, and `Session Manager\PendingFileRenameOperations` | Any hit requires a restart before setup/VM use. Unreadable registry state produces a probe error. |
| User / VM rights | Token elevation and `CheckTokenMembership` on the current process primary token for Administrators (`S-1-5-32-544`) and Hyper-V Administrators (`S-1-5-32-578`); direct local group membership via `LookupAccountSidW` (localized group name resolved from SID) + `NetLocalGroupGetMembers` | `in_group && !token_has_group` means the user must sign out and back in. Local-group SID comparisons run against the `NetLocalGroupGetMembers` buffer before `NetApiBufferFree` (no SID pointers escape the buffer lifetime). The probe intentionally checks the process primary token; if thread impersonation is added later, revisit token selection. |
| Policy | Registry `HKLM\SOFTWARE\Policies\Microsoft\Windows\Hyper-V` values `DenyVmCreation`, `DisableHyperV`, `HypervisorEnabled = 0`, and `HKLM\SOFTWARE\Policies\Omsubsys\DisableLocalVms != 0` | Policy-blocked hosts keep SSH machines but report local VMs unavailable. Unreadable or malformed policy values produce a probe error. WDAC/AppLocker rule evaluation is not inferred from key presence (to avoid false positives); `PolicyStatus::applocker_blocks_hyperv` is available for integration/enterprise policy probes. |

`evaluate_host` returns a `CapabilityReport` with:

* `status`: `Ready`, `SetupRequired`, `RebootRequired`, `SignOutRequired`,
  `Unsupported` or `Unknown` (required feature state could not be determined,
  so setup is not offered and the helper preflight fails closed with
  `ProbeFailed`);
* `issues`: one `CapabilityIssue { code, explanation, next_action }` per
  concrete blocker (`WindowsEditionHome`, `WindowsEditionUnsupported`,
  `UnsupportedArchitecture`, `UnsupportedWindowsBuild`,
  `VmCreationDeniedByPolicy`, `AppLockerBlocksHyperV`,
  `FirmwareVirtualizationDisabled`, `LowMemory`, `LowDisk`,
  `HyperVFeaturesMissing`, `HyperVFeatureStateUnknown`,
  `HyperVFeatureEnablePendingReboot`, `RebootPending`,
  `RequiredServiceNotRunning`, `UserLacksVmManagementRights`,
  `SignOutPending`);
* `ssh_machines_available` (always true) and `local_vms_available` (true only
  when `Ready`);
* `can_manage_vms` reflecting the current token.

Windows 11 Home and policy-blocked PCs explicitly say SSH machines remain
available while local VMs are unavailable. Callers must gate any local VM
operation on `report.require_local_vm_ready()`; every non-ready state returns a
structured `LocalVmBlocked` error instead of attempting the operation.

## Setup state machine and persistence

```
NotChecked
  ├─ probe unsupported ───────────────► Unsupported { reason }
  ├─ probe ready ─────────────────────► Ready
  ├─ probe needs setup ───────────────► NeedsElevation ──begin_setup──► Enabling
  ├─ probe pending reboot/sign-out ───► AwaitingReboot / AwaitingSignOut
  └─ failure (UAC cancel/helper error)► Error { code, message }

Enabling ──helper exit OK─────────────► Ready
         ──exit reboot required───────► AwaitingReboot
         ──exit sign-out required─────► AwaitingSignOut
         ──exit reboot + sign-out─────► AwaitingReboot (sign-out flag kept)
```

`SetupRecord` persists `state`, `reboot_required` and `sign_out_required` as
schema-versioned JSON with unknown-field rejection. `SetupMachine::on_probe`
resumes after restart/sign-out:

* a persisted `AwaitingReboot` remains until a fresh probe reports no pending
  reboot/feature-install state, then transitions to `NeedsElevation` (remaining
  work) or `Ready`;
* an `AwaitingSignOut` record stays `AwaitingSignOut` even if the probe still
  shows a rights issue (`UserLacksVmManagementRights`/`SignOutPending`, optionally
  with `RequiredServiceNotRunning`) while the token has not refreshed, avoiding a
  duplicate UAC prompt; a service-only issue moves to `NeedsElevation` so the
  helper can start services, and the record moves to `Ready` once the refreshed
  token is visible;
* an `Unknown` feature report maps to `Error { code: ProbeFailed }` instead of
  `NeedsElevation`, so no UAC prompt is offered for an unverifiable host;
* `begin_setup` is allowed only from `NeedsElevation`, so `Ready`, `Unsupported`
  and in-flight states never launch a duplicate elevation prompt;
* malformed JSON, wrong schema versions and unknown fields fail closed with
  `SetupError::InvalidRecord`.

Production stores use `AppDataSetupStore::open()` (owner-only ACL files via
`omsubsys-windows`). `FileSetupStore` accepts an explicit path for tests or
hosting and writes atomically through a same-directory temp file + rename.

## Helper fixed argument surface

The helper accepts **exactly one** argument and nothing else:

| Flag | Effect |
| --- | --- |
| `--status` | Prints structured JSON (`HelperStatus { snapshot, report }`) without mutating the machine. Exit 0. |
| `--enable-hyperv` | Preflights the host; if required features are already installed only starts services. Otherwise calls DISM `DismEnableFeature("Microsoft-Hyper-V", EnableAll = TRUE)` through `dismapi.dll` and reports whether a restart is required. No reboot is initiated by the helper. |
| `--grant-user` | Preflights the host; resolves the interactive session user through `ProcessIdToSessionId` + `WTSQuerySessionInformationW`, resolves the localized built-in Hyper-V Administrators group name from SID `S-1-5-32-578` via `LookupAccountSidW`, and calls `NetLocalGroupAddMembers` level 3. Already-a-member (`ERROR_MEMBER_IN_ALIAS`) is idempotent success. |
| `--setup` | Runs both `--enable-hyperv` and `--grant-user` in one elevation. |

`parse_helper_args` rejects zero or multiple arguments, unknown flags,
`--flag=value`, extra values (e.g. user names/SIDs), paths, non-UTF-8 text and
arbitrary commands such as `cmd` or `powershell`. There is no shell invocation
and no caller-controlled path, command, registry key or service name anywhere
in the helper. User-facing usage: `omsubsys-hyperv-helper (--status |
--enable-hyperv | --grant-user | --setup)`.

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success; no restart/sign-out required (`--status` always uses 0 on success). |
| `2` | Invalid arguments / usage error. |
| `3` | Helper process is not elevated (Windows helper). |
| `4` | Unsupported host/platform (including Windows 11 Home; on non-Windows hosts valid commands also return 4 after argument parsing). |
| `10` | Setup applied; restart required. |
| `11` | Grant applied; sign out required. |
| `12` | Setup applied; restart and sign-out required. |
| `20` | Enabling Hyper-V failed. |
| `21` | Granting user membership failed. |
| `22` | Blocked by policy. |
| `23` | Host probe failed. |
| `24` | Unknown/unrecognized helper failure exit code (`EXIT_UNKNOWN_FAILURE`, public for round-trip mapping). |

`HelperResult` is printed as JSON on stdout; `HelperError` is printed as JSON on
stderr. The launcher decodes exit codes with `decode_exit_code` and feeds the
resulting `HelperExitStatus` into `SetupMachine::on_helper_exit`, or uses the
convenience methods `SetupMachine::on_helper_exit_code(code)` and
`SetupMachine::on_launch_failure(&UacLaunchError)` so distinct failures keep
distinct `SetupErrorCode`s. Failure mapping (also in
`map_helper_error_to_setup` / `map_uac_error_to_setup`):

| Source | `SetupErrorCode` |
| --- | --- |
| Exit 2 / `HelperError::InvalidArguments` | `HelperUsage` |
| Exit 3 / `HelperError::NotElevated` | `HelperNotElevated` |
| Exit 4 / `HelperError::UnsupportedHost` | `HelperUnsupportedHost` |
| `HelperError::UnsupportedPlatform` / `UacLaunchError::UnsupportedPlatform` | `HelperUnsupportedPlatform` |
| Exit 20 / `HelperError::EnableFailed` | `EnableFailed` |
| Exit 21 / `HelperError::GrantFailed` | `GrantFailed` |
| Exit 22 / `HelperError::PolicyBlocked` | `HelperPolicyBlocked` |
| Exit 23 / `HelperError::ProbeFailed` | `ProbeFailed` |
| Unknown exit code | `HelperUnknownExitCode` |
| `UacLaunchError::Cancelled` | `HelperCancelled` |
| `UacLaunchError::InvalidProgram` | `HelperInvalidProgram` |
| `UacLaunchError::Spawn` | `HelperSpawnFailed` |
| `UacLaunchError::Wait` | `HelperWaitFailed` |

### `--enable-hyperv` details

* Resolves the full `%SystemRoot%\System32\dismapi.dll` path with
  `GetSystemDirectoryW`, loads it with
  `LoadLibraryExW(path, null, LOAD_LIBRARY_SEARCH_SYSTEM32)` (never CWD/PATH),
  and resolves the seven fixed exports (`DismInitialize`, `DismShutdown`,
  `DismOpenSession`, `DismCloseSession`, `DismGetFeatureInfo`,
  `DismEnableFeature`, `DismDelete`) via `GetProcAddress`. There is **no**
  `#[link(name = "dismapi")]` directive and no `dismapi.lib` / Windows SDK
  import-library requirement; the helper links without SDK DISM libraries on
  standard Windows build images and GitHub-hosted runners.
* The resolved function table is cached in a process-lifetime `OnceLock`; the
  `HMODULE` is deliberately kept loaded for process exit so function pointers
  stay valid for all calls. If symbol resolution partially fails during load,
  the module is freed before returning an error.
* Missing DLL or missing export fails closed as
  `HelperError::EnableFailed` with a structured message;
  `LoadLibraryExW` `ERROR_ACCESS_DENIED` maps to `HelperError::PolicyBlocked`.
  No panic or silent fallback occurs.
* Opens a DISM online-image session for `DISM_{53BFAE52-B167-4E2F-A258-0A37B57FF845}`.
* Checks the three required features through `DismGetFeatureInfo`; if all are
  installed the operation is an idempotent no-op apart from starting services.
  If features are already install-pending (or require a restart), it returns
  `already_enabled = true, reboot_required = true` without re-enabling.
  Preflight rejects `RebootRequired` with a restart-pending unsupported-host
  message and checks policy issues before accepting any status.
* Enables `Microsoft-Hyper-V` with `EnableAll = TRUE`; accepts `S_OK` and
  `HRESULT_FROM_WIN32(ERROR_SUCCESS_REBOOT_REQUIRED)` (`0x80070BC2`); any other
  HRESULT fails with clearance code 20.
* Starts the fixed `vmms` and `hvhost` services only when no restart is
  required; start failures fail closed.
* DISM API structures are released with `DismDelete`; the session is closed and
  DISM shut down on every path.

### `--grant-user` details

* The target account is the currently logged-in interactive session user of the
  session running the helper (the console session reported by WTS, not
  alternate administrator credentials typed into an over-the-shoulder UAC
  prompt); it is never taken from a command-line argument.
* Group names are looked up from the well-known SID, so non-English Windows
  installations work without hardcoding localized names.
* Adding the user always returns `sign_out_required = true`; the launcher state
  machine and fresh probe then resolve to `AwaitingSignOut` or `Ready`.
* `ERROR_NO_SUCH_USER`/`NERR_UserNotFound` from `NetLocalGroupAddMembers` maps to
  a `GrantFailed` message explaining that Microsoft account/Azure AD session
  names may not be valid local SAM names and how to add the account manually;
  missing-group errors stay distinct. `LocalFree` failures for the transient SID
  are intentionally ignored.

## UAC launch and medium-integrity boundary

`build_uac_launch(helper_path, HelperCommand)` accepts only a local absolute
Windows drive path (`<drive>:\...` or `<drive>:/...`) ending in `.exe`; UNC,
network and `\\?\`/`\\.\` device paths are rejected, as are relative components,
control characters, shell-special characters and non-`.exe` files. It also takes
the `HelperCommand` enum only. Parameters are derived from the enum's fixed
flag; there is no API to append arbitrary arguments. On Windows
`UacLaunch::launch()` calls `ShellExecuteExW` with `lpVerb = "runas"`,
`SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC`, the validated local exe path and
the one fixed parameter. `ERROR_CANCELLED` maps to `UacLaunchError::Cancelled`;
the returned `ElevatedProcess` waits on the helper handle and returns its exit
code. `wait_exit_code(&self)` may be called again: a 15-minute timeout leaves
the helper running and keeps the handle live so callers can poll it instead of
launching a second UAC prompt; dropping the handle does not terminate the
helper.

Security properties:

* The launcher and viewer contain no privileged operations and remain at medium
  integrity; only the helper process token is elevated.
* The helper is a one-shot executable launched through UAC. No Windows service,
  scheduled task, startup entry or persistent broker is installed.
* The helper's own elevation check (`TokenElevation`) runs before any action and
  fails closed with exit code 3; actions are preflighted against the capability
  report and refuse Home, unsupported, policy-blocked or probe-failed hosts
  without mutating anything.
* The helper binary is built with an embedded `requireAdministrator` UAC
  manifest (`/MANIFESTUAC` via `build.rs`) for normal UAC launch; the runtime
  elevation check remains as defence in depth if a binary is run without the
  manifest. Authenticode signing is **not** yet wired into the release
  pipeline and must be added before distribution.
* No secrets are accepted, printed or passed in arguments. Helper output is
  structured JSON only; privileged mutations use fixed DISM/service/group APIs
  and the built-in SID.

## Checks

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo check -p omsubsys-hyperv-setup --all-targets --locked --target x86_64-pc-windows-msvc
cargo check -p omsubsys-hyperv-setup --all-targets --locked --target aarch64-pc-windows-msvc
cargo clippy -p omsubsys-hyperv-setup --all-targets --locked --target x86_64-pc-windows-msvc -- -D warnings
cargo clippy -p omsubsys-hyperv-setup --all-targets --locked --target aarch64-pc-windows-msvc -- -D warnings
```

## Verification status and Windows hardware validation still needed

Host tests (macOS integration tests) cover the pure model/evaluator for
Windows 11 Home, Pro ready, Enterprise ready, virtualization disabled, policy
denial (VM creation and AppLocker), low memory/disk, missing/unknown features,
pending reboot, pending feature reboot, stopped/missing services, missing user
rights and pending sign-out; every blocked report fails
`require_local_vm_ready()` and carries non-empty explanation/next action.
State-machine tests cover unsupported mapping, `NeedsElevation -> Enabling ->
AwaitingReboot -> resume -> Ready`, `AwaitingReboot -> resume ->
NeedsElevation/Enabling` when setup work remains (including a combined
reboot+sign-out record), `AwaitingSignOut -> resume -> Ready`, idempotent
`Ready`, invalid transitions, explicit `success = false` helper status, distinct
failure mappings for every helper exit code and `UacLaunchError`, error recovery,
malformed/wrong-schema/unknown-field records and file persistence. Helper tests
cover the fixed parser rejecting extra/unknown/arbitrary arguments, elevation
refusal before actions, Home/policy preflight blocking without mutation,
setup/enable/grant/status results, action error mapping and all exit codes. UAC
tests cover `runas` verb and fixed parameter construction, local-only path
validation (relative, UNC, device, non-`.exe` and unsafe paths rejected), and
off-Windows `UnsupportedPlatform`.

Both `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` are compile-checked
with all targets and clippy `-D warnings`. Stub-linker verification with
`cargo rustc -p omsubsys-hyperv-setup --bin omsubsys-hyperv-helper --target
x86_64-pc-windows-msvc --locked -- --print link-args` confirms `dismapi.lib`
is **absent** from the linker arguments while `/MANIFEST:EMBED` and
`/MANIFESTUAC:level='requireAdministrator' uiAccess='false'` remain present;
execution stops only because `link.exe` is unavailable on the macOS host. The
`#[cfg(windows)]`
probe/helper tests are compile-verified only, with hardware-dependent tests
marked `#[ignore]`; the local-group membership probe test and the
`dismapi_dll_loads_at_runtime_and_exports_resolve` runtime loader test are
non-ignored and run on Windows CI.

**None of the real Windows probe, elevated DISM enable, UAC launch, service
start, group membership or reboot/sign-out transitions have been executed on the
macOS authoring host.** They require Windows 11 Pro/Enterprise hardware (the
self-hosted `windows-hardware` workflow) and still need validation for:

* runtime `LoadLibraryExW(System32\dismapi.dll, LOAD_LIBRARY_SEARCH_SYSTEM32)` +
  `GetProcAddress` resolution on real Windows x64/ARM64 runners, including
  graceful missing-DLL/missing-export error paths;
* WMI `Win32_OptionalFeature` queries as a standard (non-elevated) user,
  including non-English Windows and both x64 and ARM64, and missing-row ->
  `Unknown` behavior;
* `IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED)` accuracy with firmware
  virtualization on/off (x64 VT-x/AMD-V and ARM64);
* registry pending-reboot/policy keys and their read permissions after DISM
  feature enable and Windows Update, and diagnostics when a read fails;
* actual `link.exe` link (with no `dismapi.lib`) and embedded manifest validation
  for the helper binary on GitHub-hosted Windows runners;
* DISM `DismEnableFeature` behaviour and HRESULT/restart reporting for
  `Microsoft-Hyper-V` on Windows 11 Pro/Enterprise;
* `ShellExecuteExW("runas")` UAC prompt, cancellation, exit code propagation and
  waiting; helper manifest embedding and later Authenticode signing;
* `LookupAccountSidW` localized group name resolution, `NetLocalGroupAddMembers`
  idempotency, token refresh after sign-out, and a real standard-user UAC
  over-the-shoulder credential flow; confirm primary-token vs impersonation-token
  expectations for the launcher context;
* service start/stop transitions after reboot and behavior with Core Isolation /
  other hypervisor conflicts;
* actual policy registry values used by managed fleets and whether AppLocker/WDAC
  needs a dedicated integration probe.

## Follow-ups for later issues

* **OMS-23 (Hyper-V backend):** call
  `CapabilityReport::require_local_vm_ready()` before every local VM operation,
  use the report's issue codes/next actions for backend diagnostics, treat
  `AwaitingReboot`/`AwaitingSignOut` as non-operational states, and verify
  required services on each backend action.
* **Launcher/viewer integration (OMS-25/26):** wire `probe_host` +
  `evaluate_host` on startup/login, persist `SetupMachine` state through
  `AppDataSetupStore`, show each issue's explanation/next action (with SSH
  machines offered on Home and policy-blocked PCs), launch
  `build_uac_launch(helper_path, HelperCommand::Setup)` only after
  `begin_setup`, feed helper exits through `on_helper_exit_code` and UAC
  failures through `on_launch_failure` so distinct error codes are preserved,
  and keep the launcher/viewer medium integrity.
* **Packaging/signing:** ship `omsubsys-hyperv-helper.exe` alongside the app,
  verify its Authenticode signature in release tooling, and validate the
  embedded `requireAdministrator` manifest on the hardware workflow.
