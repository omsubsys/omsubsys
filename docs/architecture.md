# Workspace and platform adapter boundaries

The repository is a Cargo workspace with two members:

- `omsubsys` (root): the macOS AppKit client and binary.
- `crates/omsubsys-core` (`omsubsys-core`): the platform-neutral client core shared
  with the Windows launcher/viewer (and any future client).

The root library preserves the existing protocol paths `omsubsys::client`,
`omsubsys::messages` and `omsubsys::protocol`, and re-exports the core modules and
types under `omsubsys::core` and direct module names (`omsubsys::remote`,
`omsubsys::machine`, `omsubsys::window_stream`, and so on).

## Core module ownership

| Core module | Owns |
| --- | --- |
| `host` | `Host` SSH/VM destination parsing, validation, names and target-file loading (`load_from`). |
| `host_model` | Saved-machine identity (`MachineIdentity`, `MachineKind`), endpoint resolution (`HostModel`, `ResolvedEndpoint`, `EndpointSpec`), dynamic VM address provider seam (`VmAddressProvider`, `StaticVmAddresses`), pinned host keys keyed by machine id (`HostKeyStore`, `HostKeyFingerprint`), and structured connection state/failures (`ConnectionTracker`, `ConnectionState`, `ConnectionStage`, `ConnectionFailure`). |
| `platform` | The `Platform` trait boundary: random tokens, SSH command construction from a `Host` or a resolved endpoint, VM SSH key/known_hosts directory (`vm_ssh_directory`), config path, atomic writes, private directories and private-file permission checks. |
| `transport` | `Task<T>` child-process worker lifecycle and polling, `Connection` state and `Reachability` probing. |
| `remote` | `App`, desktop catalogue parsing and `Catalogue` retry flow, icon streaming, `Watch`, window-stream launch, shell-argument quoting and Linux bundle installation. |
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

Dynamic VM endpoints carry a stable OpenSSH `HostKeyAlias` derived from the saved
machine id, and `HostKeyStore` pins observed host-key fingerprints by that id rather
than by IP address. A VM that restarts on a new address reconnects under the same
machine identity with the same pin; a different host key is rejected as a
`HostKeyMismatch`. `ConnectionTracker` exposes `Idle`, `WaitingForVm`,
`ResolvingEndpoint`, `Connecting`, `Connected` and `Failed` states for launcher UI.

The Hyper-V backend (OMS-23) will implement `VmAddressProvider` with live IPv4
discovery. The Windows client transport will implement
`Platform::ssh_endpoint_command` (including `HostKeyAlias`, identity and
known_hosts handling) on top of this model, and the launcher/lifecycle work in
OMS-7/OMS-16 can render `ConnectionState`/`ConnectionStage` directly. Until then
the macOS client continues to use its existing local port-forwarded VM flow.

`omsubsys-core` depends only on `x11-bridge-protocol`, `serde` and `serde_json`. It has
no AppKit, Win32 or other UI dependency, never hardcodes `/usr/bin/ssh`, `/dev/urandom`
or a macOS path, and its unit tests run on macOS, Linux and Windows. In particular,
the bridge client/message/protocol imports in core use `x11-bridge-protocol` directly;
the root `omsubsys` library re-exports the same crate for existing callers.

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
