# Workspace and platform adapter boundaries

The repository is a Cargo workspace with three members:

- `omsubsys` (root): the macOS AppKit client and binary.
- `crates/omsubsys-core` (`omsubsys-core`): the platform-neutral client core shared
  with the Windows launcher/viewer (and any future client).
- `crates/omsubsys-vm-contract` (`omsubsys-vm-contract`): shared VM manifest, disk,
  first-boot seed and host-key pinning contracts used by the Windows client, Hyper-V
  backend and guest image.

The root library preserves the existing protocol paths `omsubsys::client`,
`omsubsys::messages` and `omsubsys::protocol`, and re-exports the core modules and
types under `omsubsys::core` and direct module names (`omsubsys::remote`,
`omsubsys::machine`, `omsubsys::window_stream`, and so on).

## Core module ownership

| Core module | Owns |
| --- | --- |
| `host` | `Host` SSH/VM destination parsing, validation, names and target-file loading (`load_from`). |
| `host_model` | Saved-machine identity (`MachineIdentity`, `MachineKind`), endpoint resolution (`HostModel`, `ResolvedEndpoint`, `EndpointSpec`), dynamic VM address provider seam (`VmAddressProvider`, `StaticVmAddresses`), validated host-key fingerprints (`HostKeyFingerprint` using the OMS-3 validator), seed-derived per-VM pins (`HostModel::seed_host_key_pin`, `SeedHostKeyPin`), pinned host-key store (`HostKeyStore`, `VerifiedHostKey`), and structured connection state/failures (`ConnectionTracker`, `ConnectionState`, `ConnectionStage`, `ConnectionFailure`). |
| `platform` | The `Platform` trait boundary: random tokens, SSH command construction from a `Host` or a resolved endpoint (including the strict dynamic-VM host-key options documented on `ssh_endpoint_command`), VM SSH key and per-VM known_hosts directory (`vm_ssh_directory`), config path, atomic writes, private directories and private-file permission checks. |
| `transport` | `Task<T>` child-process worker lifecycle and polling, `Connection` state and `Reachability` probing. |
| `remote` | `App`, desktop catalogue parsing and `Catalogue` retry flow, icon streaming, `Watch`, window-stream launch, shell-argument quoting and Linux bundle installation. Endpoint variants (`catalogue_endpoint`, `watch_endpoint`, `stream_endpoint`) run the direct x11-bridge catalogue/open/watch flows against a resolved `ResolvedEndpoint`; legacy `Host` entry points resolve through `HostModel::resolve_host` and delegate to them. |
| `window_stream` | Bridge window connection, latest-frame/title/clipboard `Update`, control delivery, input batching, clipboard forwarding and viewport resize settling. |
| `guest_server` | Versioned guest-server control protocol: handshake, catalogue, attach/hold/close, stream command validation and revision marker. |
| `clipboard` | `ClipboardSync` focus/echo/stale-copy state for plain-text clipboard exchange. |
| `keys` | Character to X11 keysym mapping shared by input layers. |
| `machine` | Saved machine profile model (`Machine`, `MachineConnection`, `VmSpecs`), stable `Machine::identity()` derivation, `HostSpecs` suggestion ranges, VM workspace/guest-password storage operations, profile load/save and VM creation. |

### Host model flow

A saved `Machine` is a definition (name, kind and connection settings); it is not a
connection address. `HostModel::describe` turns it into an `EndpointSpec` without
opening a connection: static SSH targets become a `ResolvedEndpoint` immediately,
while managed VMs become a `ManagedVmEndpoint` whose address is looked up by a
`VmAddressProvider` on every `HostModel::resolve` call. Legacy `Host` values are
resolved through `HostModel::resolve_host` so platform SSH command construction
takes the same endpoint shape while preserving existing static SSH and local
`vm://` behaviour.

Managed VM endpoints use a dedicated per-VM `known_hosts` file under
`vm_ssh_directory()/machines/<host_key_alias>/known_hosts` and a stable OpenSSH
`HostKeyAlias` derived from the saved machine id. Before the first connection,
Windows derives the expected pin from the OMS-3 first-boot seed with
`HostModel::seed_host_key_pin(&machine, &seed)` and calls
`SeedHostKeyPin::install(platform, store)`: the pin line is keyed by the alias and
port (matching `omsubsys_vm_contract::HostKeyPin::from_seed` semantics) and written
to the per-VM file while the expected fingerprint is recorded in `HostKeyStore`.
There is no trust-on-first-use path; `HostKeyStore::pin_expected` only accepts an
expected/verified fingerprint and refuses to replace an existing pin with another
key.

`HostKeyFingerprint` strictly validates OpenSSH `SHA256:<43-char base64>` values
using the shared validator in `omsubsys-vm-contract`. Reconnects after a VM address
change re-resolve the address under the same machine identity, keep the pin keyed by
that identity, and reject a different key with `HostKeyMismatch`.
`ConnectionTracker` exposes `Idle`, `WaitingForVm`, `ResolvingEndpoint`,
`Connecting`, `Connected` and `Failed` states for launcher UI. Reaching `Connected`
requires a `VerifiedHostKey` proof returned by successful `verify_host_key` and
passed to `mark_connected`; missing pins, mismatches and proofs for another machine
fail the connection without becoming connected.

For dynamic VM endpoints, platform `ssh_endpoint_command` implementations must emit
the strict OMS-3 options documented on `Platform::ssh_endpoint_command`:
`StrictHostKeyChecking=yes`, `HostKeyAlgorithms=ssh-ed25519`, `UpdateHostKeys=no`,
`GlobalKnownHostsFile` disabled (`/dev/null` on Unix / `NUL` on Windows),
`BatchMode=yes`, `IdentityAgent=none`, `IdentitiesOnly=yes`, the per-VM
`UserKnownHostsFile` and `HostKeyAlias`. Static SSH commands keep the platform's
existing defaults: macOS leaves OpenSSH's default static SSH identity/known_hosts
handling unchanged, while the Windows adapter applies its strict per-machine
batch/key-only config and dedicated known_hosts policy to static hosts too. The
macOS local `vm://` path keeps its port-forwarded address and adds the
ed25519-only/`UpdateHostKeys=no` hardening.

Follow-up boundaries:

- **OMS-23:** implement `VmAddressProvider` with live Hyper-V IPv4 discovery and
  install the seed-derived pin (`seed_host_key_pin` + `SeedHostKeyPin::install`)
  before first connect.
- **OMS-24:** the Windows seed/provisioning flow builds the per-VM pin from the
  generated guest host key via the same API.
- **OMS-7:** the Windows platform (`crates/omsubsys-windows-ssh`) implements
  `Platform::ssh_endpoint_command`/`try_ssh_endpoint_command` using the strict
  dynamic-VM options above (with `NUL` for `GlobalKnownHostsFile`), its own
  `vm_ssh_directory`, owner-only ACL verification for `private_file`, and
  `omsubsys-windows` Job Object-backed process spawning.
- **OMS-16:** the launcher renders `ConnectionState`/`ConnectionStage` and drives
  reconnect through `ConnectionTracker`.

Until those land, the macOS client continues to use its existing local
port-forwarded VM flow.

`omsubsys-core` depends only on `omsubsys-vm-contract`, `x11-bridge-protocol`,
`serde` and `serde_json`. The VM contract dependency is platform-neutral and
provides the seed/host-key-pin parsing and fingerprint validation shared with the
Windows client. Core has no AppKit, Win32 or other UI dependency, never hardcodes
`/usr/bin/ssh`, `/dev/urandom` or a macOS path, and its unit tests run on macOS,
Linux and Windows. In particular, the bridge client/message/protocol imports in
core use `x11-bridge-protocol` directly; the root `omsubsys` library re-exports
the same crate for existing callers.

## macOS platform layer

`src/` remains the macOS platform crate and keeps all AppKit UI:

- AppKit views and lifecycle: `viewer.rs`, `viewer_app.rs`, `ui.rs`, `launcher.rs`,
  `dock_apps.rs`, `machines/*`, `unlock/*`, `vm_run/*`.
- Platform adapters and facades:
  - `config.rs` implements `omsubsys_core::platform::Platform` for `MacPlatform`
    (`/dev/urandom` tokens, `/usr/bin/ssh` arguments, playground/fixture test hooks,
    `Library/Application Support` and checkout paths, `0600` atomic writes, `0700`
    directories, Unix mode checks). It exposes `config::platform()` and a `HostExt`
    trait for macOS host helpers (`Host::path`, `Host::load`, SSH/probe/TTY commands).
  - `remote.rs` and `remote/guest_server.rs` are thin macOS facades that pass
    `MacPlatform` to core remote/guest-server functions while preserving the existing
    app-facing signatures. `remote.rs` also keeps macOS release/source agent installation
    (`../Resources` archive detection and `/bin/bash` source checkout installer).
  - `machine_store.rs` re-exports the core machine model and wraps `save`/`create_vm`
    with `MacPlatform`; `HostSpecsExt::detect` uses `NSProcessInfo` and `/bin/df`.
  - Terminal launch (`/usr/bin/open`, Terminal.app) and Dock bundle preparation stay in
    `viewer_app.rs`/`dock_apps.rs`; VM runtime scripts/processes stay in `vm_run/*`.

`tests/native/main.rs` compiles the macOS platform modules directly by path (as before)
and uses the core crate through the same facade functions.

## Adding another client

Another platform crate (for example `crates/omsubsys-windows`) should:

1. Implement `omsubsys_core::platform::Platform` with its own SSH command builder,
   cryptographic token source, config path and file-security policy.
2. Call core functions with `&dyn Platform` (or wrap them in a thin facade like
   `src/remote.rs`). `Catalogue` holds an `Arc<dyn Platform>` because it retries
   asynchronously.
3. Keep UI, terminal launch, installers/archives and platform paths outside core, then
   add the crate to the root workspace `members` list.

## Windows client crates

The workspace also contains the Windows-side crates; each stays platform-neutral
where possible and gates Win32 code behind `cfg(windows)`:

- `crates/omsubsys-windows`: shared security primitives — owner-only AppData and
  atomic private writes, DPAPI secrets, `BCryptGenRandom` tokens, current-user
  named pipes with peer-SID impersonation checks (single-instance and
  multi-instance shared pipes), and sanitized isolated process creation with
  kill-on-close Job Objects.
- `crates/omsubsys-viewer`: native Windows viewer host for one opened remote
  app. Platform-neutral modules own geometry/frames/rendering/lifecycle, taskbar
  identity derivation (`taskbar.rs`), icon validation/cache/fallback
  (`icon.rs`), the control-channel protocol/handshake/state model
  (`control.rs`), and the direct x11-bridge stream backend (`backend.rs`).
  `backend.rs` resolves a saved machine/endpoint + desktop id through
  `HostModel`, runs core catalogue -> open/watch, opens one `WindowStream` per
  discovered X11 window, maps bridge title/frame/hidden/remap/destroy/disconnect
  states into `StreamEvent`/`ViewerAction`, keeps resize settling/control
  ordering in the shared core `WindowStream`, enforces the 32-stream launch cap
  (refusing extras with one non-fatal error) and rolls back pending expectations
  when backend start fails, and detaches local SSH connections without closing
  the remote app. The Windows layer
  (`platform/windows/{mod,window,renderer,dpi,job,taskbar,icon,control}.rs`)
  creates Win32/Direct2D windows, applies per-app AppUserModelIDs and window
  icons, converts cached icons to HICON, runs the current-user control pipe
  server, forwards `WM_SIZE` viewport updates to the backend, wires real
  launches through `WindowsSshPlatform` after control ownership is established,
  and handles launch/reopen/close-detach/error/exit control requests.
- `crates/omsubsys-core`: shared catalogue, icon streaming (`remote::icons` /
  `icons.py`), window stream and host model used by both clients; the viewer
  reuses the existing guest-side icon fetch rather than defining a second guest
  protocol.
- `crates/omsubsys-vm-contract`: signed VM image manifest/disk/seed/signal
  contracts shared with the guest.

The viewer's control channel is a versioned, length-prefixed JSON protocol over
a per-run unguessable current-user named pipe. The viewer publishes PID, pipe
name and machine/app identity plus a DPAPI-protected token together in one
atomically written, owner-only AppData endpoint payload, and requires a
constant-time token handshake after the pipe layer has verified the client's
user SID. A current-user named mutex (`omsubsys-windows::NamedMutex`) serializes
single-instance probe, publish and cleanup across processes; only one owner can
publish per app identity, live owners that reject a handshake are reported
rather than deleted, and cleanup removes only the endpoint owned by the same
PID and token. The accept loop keeps one pending listening instance at a time
and bounds concurrent handler threads. Launcher single-instance launch/reopen
probes the live endpoint, cleans stale dead/invalid metadata, and only spawns
when no live owner exists. Subscribed launcher connections receive close-detach,
additive `ReportError` error-notification frames and viewer-exited messages;
stream launch failures are reported with `catalogue`/`launch`/`stream` stages,
sanitized to the protocol limits, while duplicate launches restore the existing
owner. See `crates/omsubsys-viewer/README.md` for the message set and Windows
hardware validation still required.
