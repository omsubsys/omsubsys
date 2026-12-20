# omsubsys-windows-ssh

Windows OpenSSH transport adapter for the omsubsys launcher and viewer. It
implements `omsubsys_core::platform::Platform` for Windows and owns SSH config
generation, strict host-key policy, process lifecycle and structured errors so
neither UI reimplements or weakens them.

## Public surface

- **`WindowsSshPlatform`** — implements `Platform` plus the OMS-8 host-model
  methods `ssh_endpoint_command(&ResolvedEndpoint, SshMode)` and
  `vm_ssh_directory()`. `new()` uses `%LOCALAPPDATA%\omsubsys`,
  `%USERPROFILE%\.ssh\config` and `%USERPROFILE%\.ssh\known_hosts`;
  `with_options(WindowsSshOptions)` accepts explicit product, program, user
  config/known_hosts, agent and timeout settings.
  - `prepare(&ResolvedEndpoint)` generates/refreshes the per-machine config and
    dedicated known_hosts files under owner-only app data via
    `omsubsys_windows::AppData` (`write_file` / `ensure_dir`). It returns
    `PreparedMachine` with paths and effective policy.
  - `endpoint_command(&ResolvedEndpoint, SshMode)` is the fallible command
    builder; `probe(&Host)` / `probe_endpoint(&ResolvedEndpoint)` and
    `catalogue(&Host)` return poll-based `SshOperation<T>` handles.
  - `write_known_hosts(&ResolvedEndpoint, &str)` validates and writes pinned
    host keys to the dedicated per-machine or VM known_hosts path, for
    provisioning (OMS-24) or fixtures.
  - `ssh_command` / `ssh_endpoint_command` satisfy the core trait; they prepare
    the machine config lazily so existing core remote/stream/watch flows work
    unchanged.
- **`locate_openssh()` / `find_openssh(...)`** — finds
  `%SystemRoot%\System32\OpenSSH\ssh.exe` first, then `ssh.exe` entries on
  `PATH`, returning `SshError::OpenSshNotFound` with the searched paths when
  absent.
- **`SshError` / `SshErrorKind` / `classify_failure` / `stderr_tail`** —
  structured errors for missing OpenSSH, config/invalid endpoint, spawn
  failure, cancellation, operation timeout, connection timeout, unknown or
  changed host key, authentication failure, remote command failure and generic
  connection failure. SSH stderr is captured into a bounded (4096-byte) tail
  and used for classification/diagnostics.
- **`SshOperation<T>`** — non-blocking poll handle around a core `Task<T>`;
  `poll()` only reads a channel and checks the monotonic clock, `cancel()` drops
  the task (terminating the child tree immediately) and the next poll returns
  `SshError::Cancelled`; exceeding the configured operation timeout drops the
  task and returns `SshError::Timeout`. Dropping an operation terminates its
  child.
- **`known_hosts` helpers** — OpenSSH host-pattern formatting (`[host]:port`),
  pinned entry formatting and strict validation of written known_hosts content.
- **`AgentSetting`** — `WindowsAgent` (default, `\\.\pipe\openssh-ssh-agent`
  via `IdentityAgent`), `Custom(String)` or `None`. VMs always use
  `IdentityAgent none`.

## Adapter behaviour

For every machine identity (`MachineIdentity.id` from OMS-8's `HostModel`) the
adapter writes an owner-only per-machine SSH config and dedicated `known_hosts`
under `%LOCALAPPDATA%\omsubsys\ssh\machines\<safe-id>-<fnv64>\` and passes it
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
  precedence)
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
  via `omsubsys_windows::process::spawn_supervised_command`. Dropping or
  cancelling an operation or closing the viewer/job terminates the SSH process
  tree; stderr is drained on a worker thread and only a bounded tail is kept.
- Core POSIX guest quoting (`omsubsys_core::remote::push_shell_arg`) and the
  direct x11-bridge catalogue/probe/stream commands are reused unchanged; the
  adapter only supplies the Windows command builder and process spawner.

## Safety properties and threat boundaries

- **Defends against:** prompts/console windows (batch mode + `CREATE_NO_WINDOW`),
  password/agent fallback (`BatchMode`, `PasswordAuthentication=no`,
  `PreferredAuthentications=publickey`), unknown or changed host keys (strict
  `yes` with pinned known_hosts and no TOFU), user config weakening enforced
  options, inherited credential environment variables, console handle
  inheritance beyond piped stdio, orphaned SSH/bridge processes after
  cancellation, viewer close or crash (kill-on-close Job Object for every
  child), and unbounded stderr memory.
- **Does not defend against:** a compromised same-user process that can read the
  user's app data/profile or connect to the Windows agent pipe, malware with
  administrator/SYSTEM rights, malicious code injected into the launcher or
  viewer, or a server whose host key was already pinned incorrectly by
  provisioning or the user's own `known_hosts`. Static SSH host connections
  intentionally trust the user's existing `known_hosts` entries in addition to
  the dedicated file; VMs trust only their dedicated endpoint known_hosts file.
- **Non-goals:** implementing Hyper-V VM discovery (OMS-23), provisioning
  identity keys/known_hosts contents (OMS-24), the viewer window backend
  (OMS-11), or launcher UI (OMS-16).

## Verification status

Portable host tests (run on macOS) cover OpenSSH discovery, config/argument
generation for static SSH, legacy VM and dynamic VM endpoints, option
enforcement, known_hosts pattern/validation/applied paths, error classification
and stderr-tail bounding, mode flags, sanitized environment names, endpoint
validation, structured spawn failures, operation poll/timeout/cancel state
machine and platform trait paths. Both `x86_64-pc-windows-msvc` and
`aarch64-pc-windows-msvc` are compile-checked with tests and clippy
`-D warnings`.

Windows-gated tests in `src/platform.rs` (AppData product/ACL creation path and
`spawn_supervised_command`/Job Object runtime behaviour) and
`tests/windows_fixture.rs` are **compile-verified but not runtime-verified on
the macOS authoring host**. They must run on Windows CI/hardware with Windows
OpenSSH (and the disposable Linux SSH fixture for the fixture tests) before
relying on runtime behaviour:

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

## Alignment with OMS-8 host model

This branch includes OMS-8 commit `ac0ddd7` (`host_model.rs` and the `Platform`
trait's `ssh_endpoint_command`/`vm_ssh_directory`) and implements both methods.
`prepare`, `endpoint_command`, `probe_endpoint` and `write_known_hosts` accept
`ResolvedEndpoint` directly. Core `remote::catalogue`/watch/stream still take
legacy `Host` and resolve through `HostModel::resolve_host`; the launcher/viewer
wiring in OMS-11/16 should use `probe_endpoint` / `endpoint_command` with the
`ResolvedEndpoint` from `ConnectionTracker::begin_connect`, and only call
`ConnectionTracker::mark_connected` after `probe_endpoint` returns `Ok` (strict
host-key verification succeeded). If OMS-8 follow-ups change `ResolvedEndpoint`
or add endpoint-based catalogue/stream helpers, wire those here; the adapter
already feeds `endpoint.identity_file`, `known_hosts_file` and `host_key_alias`
into both config and command-line options and honours per-VM known_hosts paths.

## Follow-up wiring (OMS-11 / OMS-16 / OMS-24)

- **OMS-11 viewer backend:** use `WindowStream::start_on(platform, command)`
  (already routed from core `remote::stream` / guest-server attach) and
  `prepare`/`endpoint_command` for dynamic endpoints. Closing or dropping the
  window stream drops the core task through `Platform::spawn`, closing the job
  and terminating SSH/bridge progeny.
- **OMS-16 launcher:** implement launcher state from OMS-8
  `ConnectionTracker`/`ConnectionState`; call `platform.probe_endpoint` (or
  `probe`) and poll `SshOperation` from the UI loop, cancel/timeout operations on
  navigation or close, and surface `SshError` categories. `Platform`'s
  non-fallible `ssh_endpoint_command` calls `prepare` best-effort; use the
  fallible `endpoint_command`/`probe`/`catalogue` entry points for structured
  errors.
- **OMS-24 VM provisioning:** write per-VM `client` identity and pinned
  `known_hosts` under `platform.vm_ssh_directory()` (or pass through
  `write_known_hosts`), tighten the private key with
  `omsubsys_windows::protect_ssh_private_key`, and keep `host_key_alias` entries
  in the VM known_hosts file. For AppData cleanup, product directories are
  owner-only and tagged by product name (tests use unique products).
- Core `Platform::spawn` was added as an additive default-method seam so core
  `Task::spawn_on` routes Windows children through the Job Object-backed
  supervised spawn while macOS keeps the standard-library path unchanged.
- `Platform::private_file` on Windows currently checks regular-file metadata;
  owner-only ACL inspection remains covered inside `omsubsys-windows` and can be
  exposed as a public helper if the Windows launcher needs to re-verify files
  outside AppData-created paths.
