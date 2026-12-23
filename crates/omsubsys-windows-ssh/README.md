# omsubsys-windows-ssh

Windows OpenSSH transport adapter for the omsubsys launcher and viewer. It
implements `omsubsys_core::platform::Platform` for Windows and owns SSH config
generation, strict host-key policy, process lifecycle and structured errors so
neither UI reimplements or weakens them.

## Public surface

- **`WindowsSshPlatform`** — implements `Platform` plus the OMS-8 host-model
  methods `ssh_endpoint_command(&ResolvedEndpoint, SshMode)`,
  `try_ssh_endpoint_command(&ResolvedEndpoint, SshMode)` and
  `vm_ssh_directory()`. `new()` uses `%LOCALAPPDATA%\omsubsys`,
  `%USERPROFILE%\.ssh\config` and `%USERPROFILE%\.ssh\known_hosts`;
  `with_options(WindowsSshOptions)` accepts explicit product, program, user
  config/known_hosts, agent and timeout settings.
  - `prepare(&ResolvedEndpoint)` generates/refreshes the per-machine config and
    dedicated known_hosts files under owner-only app data via
    `omsubsys_windows::AppData` (`write_file` / `ensure_dir`). It returns
    `PreparedMachine` with paths and effective policy. For VM endpoints
    `PreparedMachine.dedicated_known_hosts` is the endpoint's actual
    `known_hosts_file` (for managed VMs
    `vm_ssh_directory()/machines/<host_key_alias>/known_hosts`) and no unused
    machine-config-dir `known_hosts` is created.
  - `endpoint_command(&ResolvedEndpoint, SshMode)` is the fallible command
    builder; `probe(&Host)` / `probe_endpoint(&ResolvedEndpoint)` and
    `catalogue(&Host)` return poll-based `SshOperation<T>` handles.
  - `write_known_hosts(&ResolvedEndpoint, &str)` validates pinned host-key
    contents (always rejecting broad patterns) and writes them to the dedicated
    known_hosts path. For VM endpoints it also requires the exact endpoint
    pattern (`HostKeyAlias` for dynamic VMs, local host:port for legacy VMs);
    for static SSH hosts without `HostKeyAlias` it does not require the alias
    pattern because the included user SSH config may resolve an alias to
    another `HostName`/`Port` (for example `studio` -> `[example.com]:2222`).
    `write_known_hosts_for_pattern(...)` enforces an explicit expected pattern
    (use it with a resolved static host pattern when known), and
    `expected_known_hosts_pattern(...)` exposes the endpoint derivation for
    dynamic/legacy VMs.
  - `ssh_command` / `ssh_endpoint_command` satisfy the core trait; the fallible
    `try_ssh_endpoint_command` is what core remote/stream/probe callers use so
    preparation failures propagate as errors. The infallible trait methods
    return a deterministic no-exec failure sentinel command (an absent path
    under app data) instead of falling back to bare `ssh.exe`.
  - `Platform::private_file(path, metadata)` verifies regular-file metadata plus
    `omsubsys_windows::path_has_owner_only_acl(path)` (owner current user,
    protected DACL, only explicit allow ACEs for current user + LOCAL SYSTEM, no
    inherited or inherit-only ACEs); malformed/truncated ACLs fail closed and
    any error returns `false`.
- **`locate_openssh()` / `find_openssh(...)`** — finds
  `%SystemRoot%\System32\OpenSSH\ssh.exe` first, then `ssh.exe` entries on
  `PATH`, returning `SshError::OpenSshNotFound` with the searched paths when
  absent.
- **`SshError` / `SshErrorKind` / `classify_failure` / `stderr_tail`** —
  structured errors for missing OpenSSH, config/invalid endpoint, spawn
  failure, cancellation, operation timeout, connection timeout, unknown or
  changed host key, authentication failure, remote command failure and generic
  connection failure. SSH stderr is captured into a bounded (4096-byte) tail
  and used for classification/diagnostics. `SshOperation` uses the core
  `Task`'s structured `TaskFailure` exit code, so non-255 remote exits classify
  as `RemoteCommandFailed` rather than connection failures, and timeout errors
  preserve the bounded stderr tail observed before cancellation.
- **`SshOperation<T>`** — non-blocking poll handle around a core `Task<T>`;
  `poll()` only reads a channel and checks the monotonic clock, `cancel()` drops
  the task (terminating the child tree immediately) and the next poll returns
  `SshError::Cancelled`; exceeding the configured operation timeout captures the
  bounded stderr tail, drops the task and returns `SshError::Timeout`. Dropping
  an operation terminates its child.
- **`known_hosts` helpers** — OpenSSH host-pattern formatting (`[host]:port`),
  pinned entry formatting, and strict validation of written known_hosts content.
  Pinned validation rejects trust-broadening patterns: wildcards (`*`, `?`,
  `!`), comma lists, hashed hosts (`|1|`), and `@cert-authority`/`@revoked` (or
  other `@...`) markers. `validate_known_hosts_contents` and
  `validate_known_hosts_for_pattern` are re-exported at the crate root; the
  latter requires every entry to match one exact expected host/alias pattern.
- **`AgentSetting`** — `WindowsAgent` (default, `\\.\pipe\openssh-ssh-agent`
  via `IdentityAgent`), `Custom(String)` or `None`. VMs always use
  `IdentityAgent none`.

## Adapter behaviour

For every machine identity (`MachineIdentity.id` from OMS-8's `HostModel`) the
adapter writes an owner-only per-machine SSH config and (for static SSH hosts)
dedicated `known_hosts` under
`%LOCALAPPDATA%\omsubsys\ssh\machines\<safe-id>-<fnv64>\` and passes the config
with `-F`. Command-line options as well as the generated config enforce:

- `StrictHostKeyChecking=yes`, `BatchMode=yes`, `IdentitiesOnly=yes`,
  `PasswordAuthentication=no`, `KbdInteractiveAuthentication=no`,
  `PreferredAuthentications=publickey`
- `ControlMaster=no`, `ControlPath=none` (Windows OpenSSH has no control-master
  multiplexing; every task owns its connection)
- `UpdateHostKeys=no`, `GlobalKnownHostsFile=NUL`
- `UserKnownHostsFile` pointing at the dedicated per-machine file (plus the
  user's existing `known_hosts` for static SSH hosts when it exists)
- `-T -x` (or `-tt` for `SshMode::Tty`), `-oConnectTimeout=...`,
  `ServerAliveInterval=10`, `ServerAliveCountMax=3`, `Compression=yes` for
  interactive streams; probes use `ConnectTimeout=probe_connect_timeout` and
  append remote `true`
- user SSH config is `Include`d for static SSH hosts only, after the secure
  `Host *` defaults, so aliases, `HostName`, `User`, `Port`, `IdentityFile`,
  `ProxyJump`/jump hosts and the Windows agent pipe work. User config cannot
  relax the enforced security options (first-value semantics + command-line
  precedence). macOS keeps existing OpenSSH defaults for static SSH; Windows
  deliberately applies this strict managed policy to static SSH hosts too (the
  core `Platform` trait documents this carve-out)
- VM endpoints (legacy `vm://` and dynamic managed VMs) never include user
  config/known_hosts, use `IdentityAgent=none`, `HostKeyAlgorithms=ssh-ed25519`
  and the endpoint's dedicated identity/known_hosts paths. Dynamic VM endpoints
  add `HostKeyAlias` from the stable machine identity so a VM that moves
  addresses keeps the same pinned host key. There is no
  `StrictHostKeyChecking=accept-new`/TOFU path anywhere; strict verification
  must succeed before a probe or catalogue operation returns success.
- `ssh.exe` is spawned with a sanitized environment
  (`omsubsys_windows::Environment::sanitized()`, dropping `SSH_AUTH_SOCK`,
  token/secret variables), `CREATE_NO_WINDOW`, and a kill-on-close Job Object
  via `omsubsys_windows::process::spawn_supervised_command`. The job is created
  before spawning; the child starts suspended, is assigned to the job while
  suspended, and only then resumed (standard-library `CreateProcessW` does not
  expose the `STARTUPINFOEX` job-list attribute, so assignment cannot be
  atomic with creation). Assignment failures terminate the suspended child. A
  parent crash in the narrow spawn-to-assignment window can leave only a
  suspended process that has never run user code. Dropping or cancelling an
  operation or closing the viewer/job terminates the SSH process tree; stderr
  is drained on a worker thread into a shared bounded tail.
- Core POSIX guest quoting (`omsubsys_core::remote::push_shell_arg`) and the
  direct x11-bridge catalogue/probe/stream commands are reused unchanged; the
  adapter only supplies the Windows command builder and process spawner.

## Safety properties and threat boundaries

- **Defends against:** prompts/console windows (batch mode + `CREATE_NO_WINDOW`),
  password/agent fallback (`BatchMode`, `PasswordAuthentication=no`,
  `PreferredAuthentications=publickey`), unknown or changed host keys (strict
  `yes` with pinned known_hosts and no TOFU), trust-broadening pinned patterns,
  user config weakening enforced options, inherited credential environment
  variables, console handle inheritance beyond piped stdio, orphaned SSH/bridge
  processes after cancellation, viewer close or crash (kill-on-close Job Object
  for every child), and unbounded stderr memory.
- **Does not defend against:** a compromised same-user process that can read the
  user's app data/profile or connect to the Windows agent pipe, malware with
  administrator/SYSTEM rights, malicious code injected into the launcher or
  viewer, or a server whose host key was already pinned incorrectly by
  provisioning or the user's own `known_hosts`. Static SSH host connections
  intentionally trust the user's existing `known_hosts` entries in addition to
  the dedicated file; VMs trust only their dedicated endpoint known_hosts file.
- **Non-goals:** implementing Hyper-V VM discovery (OMS-23), provisioning
  identity keys/known_hosts contents (OMS-24), or launcher UI (OMS-16).

## Verification status

Portable host tests (run on macOS) cover OpenSSH discovery, config/argument
generation for static SSH, legacy VM and dynamic VM endpoints, option
enforcement, known_hosts pattern/validation/applied paths, trust-broadening
pattern rejection, expected-pattern matching, error classification (including
exit-code `RemoteCommandFailed` and timeout stderr tail), stderr-tail bounding,
mode flags, sanitized environment names, endpoint validation, structured spawn
failures and the no-exec prepare-failure sentinel, exercised timeout/cancel
state machines with a real cross-platform sleeping child, and platform trait
paths. Both `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` are
compile-checked with tests and clippy `-D warnings`.

Windows-gated runtime tests are in `tests/windows_fixture.rs` at the crate
root and in `crates/omsubsys-windows` (owner-only ACL verifier tests including
rejection of permissive/inherited files, plus Job Object/process tests). They
are **compile-verified but not runtime-verified on the macOS authoring host**.
They must run on Windows CI/hardware with Windows OpenSSH (and the disposable
Linux SSH fixture for the fixture tests) before relying on runtime behaviour:

- `cargo test -p omsubsys-windows-ssh --locked --target x86_64-pc-windows-msvc`
  with `OMSUBSYS_WINDOWS_SSH_FIXTURE_CONFIG` (OpenSSH config defining a host
  alias with `HostName`, `Port`, `User`, `IdentityFile`) and
  `OMSUBSYS_WINDOWS_SSH_FIXTURE_KNOWN_HOSTS` (matching `known_hosts` line for
  the fixture address/port) set. The fixture `IdentityFile` must be an
  owner-only key ACL (for example tightened with
  `omsubsys_windows::protect_ssh_private_key`/`icacls`) so Windows OpenSSH
  accepts it; optionally `OMSUBSYS_WINDOWS_SSH_FIXTURE_APP`
  (`omsubsys-fixture.desktop` for the repository fixture),
  `OMSUBSYS_WINDOWS_SSH_FIXTURE_WRONG_KNOWN_HOSTS` (alternative valid host key)
  and `OMSUBSYS_WINDOWS_SSH_FIXTURE_SSH`. Without the two required variables
  the fixture tests print a skip message and return cleanly.
- The fixture tests cover: successful probe/catalogue with a known host key;
  unknown host key rejection (`HostKeyUnknown`) with no TOFU write; changed host
  key rejection (`HostKeyChanged`); structured timeout against a local stalling
  TCP listener with child termination; cancellation and operation drop returning
  cancelled/terminating the recorded SSH child pid cleanly; and the kill-on-close
  Job Object killing a `cmd → powershell` descendant tree when the owner drops.
- Local stalling TCP-listener timeout/cancellation tests require real Windows
  OpenSSH but no Linux fixture; they still only run in `#[cfg(windows)]` tests.
- `cargo test -p omsubsys-windows --locked --target x86_64-pc-windows-msvc`
  runtime-verifies `path_has_owner_only_acl`/`verify_owner_only` on real
  Windows ACLs, including owner-only acceptance, permissive/inherited
  rejection, directory rejection and missing-path errors.

## Alignment with OMS-8 host model

This branch includes OMS-8 upstream commits `ac0ddd7` (`host_model.rs` and the
`Platform` trait's `ssh_endpoint_command`/`vm_ssh_directory`) and `79726a2`
(seed-pinned VM host keys, per-VM known_hosts paths, `SeedHostKeyPin`,
`VerifiedHostKey` proof-gated `mark_connected`, and strict dynamic-VM options)
and implements the resulting trait methods (`ssh_endpoint_command`,
`try_ssh_endpoint_command`, `vm_ssh_directory`).

Production flow for managed VMs: call `HostModel::seed_host_key_pin(&machine,
&seed)` and `SeedHostKeyPin::install(platform, store)` before the first
connection, which writes the alias-keyed pin to the per-VM `known_hosts` file
and records the expected fingerprint via `HostKeyStore::pin_expected`. After
`probe_endpoint` succeeds (strict OpenSSH verification against the pinned file),
call `ConnectionTracker::verify_host_key(&observed_fingerprint)` to get a
`VerifiedHostKey` proof, then `ConnectionTracker::mark_connected(proof)`; there
is no TOFU path and `mark_connected` rejects unverified or mismatched proofs.
`prepare`, `endpoint_command`, `probe_endpoint`, `write_known_hosts` and
`write_known_hosts_for_pattern` accept `ResolvedEndpoint` directly, honour
`endpoint.identity_file`/`known_hosts_file`/`host_key_alias`, and keep
`PreparedMachine.dedicated_known_hosts` equal to the VM endpoint's actual
per-VM known_hosts path (without creating an unused machine-dir file). Core
`remote::catalogue`/watch/stream keep their legacy `Host` entry points and
resolve through `HostModel::resolve_host`; the endpoint variants
(`catalogue_endpoint`, `watch_endpoint`, `stream_endpoint`) operate on a
`ResolvedEndpoint` directly. The Windows viewer's `DirectBackend` uses those
endpoint flows with `WindowsSshPlatform`, whose `try_ssh_endpoint_command`/
`spawn` enforce the strict per-machine config and kill-on-close Job Objects for
every SSH child. OMS-16 launcher flows should use `probe_endpoint`/
`endpoint_command` with the `ResolvedEndpoint` from
`ConnectionTracker::begin_connect`.

## Follow-up wiring (OMS-11 / OMS-16 / OMS-24)

- **OMS-11 viewer backend (landed):** the viewer `DirectBackend` uses core
  `catalogue_endpoint`/`watch_endpoint`/`stream_endpoint` with
  `WindowsSshPlatform`, opening one `WindowStream::start_on` connection per
  window. Closing or dropping the window stream drops the core task through
  `Platform::spawn`, closing the job and terminating SSH/bridge progeny while
  leaving the remote app running. Windows-hardware/fixture validation remains
  OMS-15.
- **OMS-16 launcher:** implement launcher state from OMS-8
  `ConnectionTracker`/`ConnectionState`; drive connects with
  `HostModel::seed_host_key_pin` + `SeedHostKeyPin::install` for managed VMs,
  poll `SshOperation` from `probe_endpoint`/`probe`/`catalogue`, cancel or time
  out operations on navigation/close, surface `SshError` categories, and only
  call `mark_connected` with the `VerifiedHostKey` proof after strict SSH
  verification and `verify_host_key`. Use `try_ssh_endpoint_command`/
  `endpoint_command`/`probe`/`catalogue` for fallible structured errors;
  `ssh_endpoint_command` is the infallible trait fallback that returns a
  deterministic no-exec failure sentinel on preparation failure.
- **OMS-24 VM provisioning:** use `HostModel::seed_host_key_pin` and
  `SeedHostKeyPin::install` (or VM `write_known_hosts`/
  `write_known_hosts_for_pattern`) to write the alias-keyed pin under
  `vm_ssh_directory()/machines/<host_key_alias>/known_hosts`; the exact pattern
  for a dynamic VM is `[omsubsys-vm-<workspace>]:<port>`. For static SSH
  hosts, pass the resolved user-config `HostName`/`Port` pattern explicitly to
  `write_known_hosts_for_pattern` when exact pattern validation is desired. Tighten the VM client
  private key with `omsubsys_windows::protect_ssh_private_key`. For AppData
  cleanup, product directories are owner-only and tagged by product name (tests
  use unique products). `Platform::private_file` now verifies real owner-only
  protected DACLs via `omsubsys_windows::path_has_owner_only_acl`, so
  `Machine::guest_password_file` fails closed on permissive or inherited files.
- Core `Platform::spawn` was added as an additive default-method seam so core
  `Task::spawn_on` routes Windows children through the Job Object-backed
  supervised spawn while macOS keeps the standard-library path unchanged;
  `Task::poll_result`/`TaskFailure` now expose exit codes and the shared
  bounded stderr tail used by structured timeout diagnostics.
