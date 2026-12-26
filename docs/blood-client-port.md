# Porting the macOS client to Blood

The macOS client is being rewritten in [Blood](https://github.com/anomalyco/blood) 0.0.23 under `blood/`,
against the Blood bridge agent only. The Rust client stays the shipped app until the final switch.
The Windows crates, `omsubsys-core` and the pinned Rust protocol crate stay in Rust for Windows.

## Until the switch

Every push to `main` runs `release.yml`, which replaces the disk image on the public **Bleeding edge**
pre-release; a nightly job does the same for **Nightly**. So:

- The packaged app stays exactly the Rust client. Nothing under `blood/` goes into the disk image or
  changes how it is built.
- Run the relevant checks locally before each push, and group small commits into fewer pushes.
- Do not edit, disable or work around the publishing steps.
- **The switch commit publishes the Blood client to that public pre-release. It waits for an explicit
  go-ahead.**

## What exists

```
blood/appkit    AppKit bindings in pure Blood: classes, events, windows, frames, pasteboard
blood/omcore    platform-neutral logic (omsubsys-core's counterpart); headless tests
blood/client    the app
blood/smoke     in-process end-to-end scenarios; never packaged
blood/proof     the AppKit feasibility checks
```

```sh
scripts/test-blood-proof        # 17 AppKit checks in a signed bundle (shows windows briefly)
scripts/test-blood unit         # check, lint, unit tests, command line actions exit
scripts/test-blood e2e          # list apps, open a window, resize, click, type, second window
```

Docker builds on a shared Mac are memory and disk hungry: run one `e2e` at a time.

`e2e` uses the Docker guest of `scripts/test-native`. It runs what a release ships:
`scripts/build-guest-binaries` builds the agent at the pinned x11-bridge commit and the server at
`.github/guest-server-rev`. `OMSUBSYS_TEST_BRIDGE_BINARY` and `OMSUBSYS_TEST_GUEST_SERVER` (absolute
paths to static Linux binaries) replace them. A run that skips a scenario says so and exits 3, unless
`OMSUBSYS_ALLOW_SKIP=1`.

`scripts/build-blood --shipping` refuses while any part is a stub ("not ported"), and when the pinned
x11-bridge commit is not that repository's current `main`; `OMSUBSYS_ALLOW_STALE_BRIDGE=<pinned
commit>` ships an older one in an emergency. To run the client by hand:

```sh
. scripts/blood-env && (cd blood && "$BLOOD" build client.main -o dist/omsubsys-blood)
scripts/bundle-blood blood/dist/omsubsys-blood blood/dist/omsubsys-blood.app omsubsys-blood dev.omarchy.omsubsys.blood
mkdir -p /path/to/scratch-home && : > /path/to/scratch-home/.omsubsys-test-home
HOME=/path/to/scratch-home OMSUBSYS_CONFIG=/path/to/scratch.local OMSUBSYS_PASTEBOARD=dev.omarchy.omsubsys.dev \
    blood/dist/omsubsys-blood.app/Contents/MacOS/omsubsys-blood
```

A development build refuses to start unless it has both `OMSUBSYS_CONFIG` and a `HOME` marked as
scratch by a file named `.omsubsys-test-home`: Dock apps, locks, VM data and VM keys live under `HOME`
whatever the target file is. Only executables named `omsubsys` or `remote-viewer` inside a bundle may
use the real profile, so keep other names until the switch; Dock copies made by a development build
carry `Contents/Resources/development-build` and need the overrides too. `scripts/dev-blood` and
`scripts/agent-ui-blood` set all this up.
The smoke runner also refuses without `OMSUBSYS_FIXTURE_SSH_CONFIG`, `OMSUBSYS_PASTEBOARD` and a
disposable `HOME`, which `scripts/test-blood` provides. `appkit.general_pasteboard()` returns the
pasteboard named by `OMSUBSYS_PASTEBOARD` when set.

The target file holds one destination (`studio`, `user@host` or `vm://user:port`).

The slice does: selected target, catalogue, one SSH `open` per launch, one SSH stream and thread per
window, frames, title, keyboard, pointer, scroll, resize, second windows. Everything else is a stub.

## Blood facts every package needs

Use `~/.blood/toolchains/v0.0.23` (`scripts/blood-env`); the `blood` on PATH may be older. Read
`share/skill/SKILL.md` there. Found while building the foundation:

| Trap | Rule |
|---|---|
| A NULL handle crossing FFI traps, as result or argument | Nil-able results are `-> Option<appkit.Obj>`; pass nil as a `u64` 0 (`clear_delegate`) |
| A struct by value needs `move` | `move frame: appkit.Rect` in extern ops, `@c_fn` parameters and `CFn` types; bare passes a pointer and crashes |
| `@objc` colon count equals parameters after the receiver | A `[u8]` (pointer and length) only works with C symbols |
| `@c_fn` has no state and can only provide extern services | Callbacks queue an event (`appkit.post`); the main loop owns all state |
| No mutable globals | Keep state in structs owned by `Application` |
| `std.sys.argv_command` drops stdout | Set `command.stdout = .Capture` when you want it |
| `Thread`, `Channel`, `IoChild` are linear | Keep them in `Vec.new_linear`; consume on every path, including errors |
| `pkg/objc` cannot be a dependency (`std.Unsafe`) | Extend `appkit`, or declare calls in your module's own `extern service` |
| `std.os.args()` starts after the program name | Do not skip an element |
| Tests need layers for system services | `provide { std.sys.SystemProcess, std.sys.Threads.Live } { .. }` |
| Closures take `pooled() { .. }`, not `\|\| {}` | |
| No file embedding | Guest scripts ship in `Contents/Resources`; load with `client.resource(name)` |

## Rules for parallel work

1. Edit only the files your package owns. New files go under your prefix.
2. **Integration only** (one owner): `client/app.blood`, `client/main.blood`, `client/model.blood`,
   `client/resources.blood`, `client/package.blood`, `appkit/**`, `smoke/smoke.blood`,
   `smoke/package.blood`, `workspace.blood`, `scripts/test-blood*`, `scripts/bundle-blood`.
   Ask the owner for a new `Command` variant or `appkit` binding. `omcore/package.blood` and
   `package.lock` belong to **unlock**, the only package that adds a dependency.
3. Public signatures in the stubs are the contracts. Changing one is an integration change.
4. Each module declares AppKit calls in its own service: `Widgets` (launcher), `StatusWidgets`,
   `MachineWidgets`, `UnlockWidgets`, `DockTools`. All are already in `client.Services`, which
   `main` provides. A module that needs a service used on worker threads marks it `shareable`.
   `appkit.alert` and `appkit.menu_bar`, `add_menu`, `show_menu_bar` are shared; an alert blocks, so no
   automated path may reach it.
5. A module never calls another module's UI: it pushes a `Command`. The exceptions are the listed
   plain functions (`resource`, `install_agent`, `can_install_agent`, `open_terminal`, the VM API).
6. Own classes: `appkit.subclass` with `@c_fn` names prefixed by your package, events via `appkit.post`.
7. Each package replaces its `smoke/<package>.blood` stub with a real scenario and adds
   `*_tests.blood` for the Rust tests listed below. Tests use temporary directories,
   `OMSUBSYS_CONFIG`, `OMSUBSYS_FIXTURE_SSH_CONFIG` and private pasteboards, never the user's.

## Work packages

All can start now. `vm` and `machines` meet at the VM API, already fixed in `vm_runtime.blood` and
`provision.blood`.

### launcher
- Owns `client/launcher.blood`, new `omcore/search.blood`, `omcore/icons.blood`, `smoke/launcher.blood`.
- Ports `src/launcher.rs`; `remote.rs` core `Catalogue` (30 s, VM 60 s with retry) and `icons`/`read_icons`
  with `remote/icons.py`.
- Fills `clear`, `set_install_available`, `waiting_for_vm`; adds search and arrow keys (needs its own
  `NSTextField` delegate class), row drawing, icons, the install-apps button (emits `InstallApps`), and the header naming the machine.
- Tests: `search_matches_names_and_ids_in_catalogue_order`,
  `search_distinguishes_an_empty_catalogue_from_a_miss`, `catalogue_timeout_is_reported_once`,
  icon parsing limits; scenario like `TEST_CATALOGUE`.

### shell
- Owns `status_menu.blood`, `reachability.blood` (both), `instance.blood`, `cli.blood`, `smoke/shell.blood`.
- Ports `status_menu`/`build_menu`/notification of `src/ui.rs`, `src/instance.rs`, `check_target` of
  `src/main.rs`, core `Reachability` (and `config.rs` probe options, already in `ssh.blood`).
- Set `StatusMenu.installed` when done, so closing the launcher no longer quits.
- Tests: `only_one_process_owns_lock_and_exit_releases_it`; offline and back with
  `OMSUBSYS_FIXTURE_OUTAGE` (`TEST_OFFLINE`).

### viewer
- Owns `viewer.blood`, `stream.blood`, `clipboard.blood`, new `omcore/clipboard.blood`,
  `smoke/viewer.blood`.
- Ports the rest of `src/viewer.rs`, core `window_stream.rs` and `clipboard.rs`: clipboard, motion
  coalescing, bounded control queue and overload error, hidden/minimized windows, Cmd shortcuts,
  close and reopen.
- The stream must not block on a write while frames wait (see risks).
- Tests: `pasteboard_sync_skips_echoes_and_stale_remote_copies`, the four `window_stream.rs` tests,
  Swabbie `clipboard.md`; frame rate and latency against the Rust viewer.

### sessions
- Owns `session.blood`, `viewer_app.blood`, `terminal.blood`, new `omcore/guest_server.blood`,
  `omcore/catalogue.blood`, `smoke/sessions.blood`.
- Ports `src/viewer_app.rs`, `src/remote/guest_server.rs`, core `guest_server.rs` (JSON; revision from
  `.github/guest-server-rev`, shipped as a resource), the VM half of `ssh_endpoint_with_display`
  (`remote/vm_apps.py`, `--host-display`), reconnect with backoff.
- Tests: `control_replies_require_newline_and_report_protocol_faults`,
  `stream_commands_quote_the_server_path_and_check_the_handle`,
  `incompatible_version_and_missing_capability_are_reported`, `snapshot_rejects_duplicate_handles`,
  `vm_open_passes_host_size_only_to_the_vm_wrapper`, the three `transport.rs` tests,
  `tests/test_vm_display.py` (unchanged); guest-server fixture scenario.

### machines
- Owns `machines.blood`, `machines_*.blood`, `omcore/machine.blood`, `smoke/machines.blood`.
- Ports `src/machines.rs`, `src/machines/*.rs`, `src/machine_store.rs`, core `machine.rs`.
  `machines.json` stays readable by the Rust client, so users can go back.
- Emits `Connected` and `Deselected`; drives `vm_runtime`, `provision`, `install`.
- Tests: the five `machine.rs` tests, a round trip of a Rust-written file, `TEST_MANAGE_MACHINES`
  (with `ProxyCommand /usr/bin/false`), `TEST_VM_CONNECT` with `tests/native/transport.sh`.

### vm
- Owns `vm_runtime.blood`, `provision.blood`, `install.blood`, `smoke/vm.blood`, new `omcore/vm.blood`.
- Ports `src/vm_run.rs`, `src/vm_run/provision.rs`, `run-headless.sh`, core `install_linux_bundle` and
  `remote/install-linux.sh`, `install_agent`. The shell scripts (`scripts/install-vm-runtime`,
  `prepare-vm-disk`, `vm-first-boot*`, `local-vm`) are reused unchanged.
- Keep `/usr/bin/curl`, `shasum` and `codesign` for downloads and verification.
- Tests: `shares_factory_images_by_digest_across_workspaces`,
  `starts_headless_and_stops_when_launchpad_closes_the_pipe`, `install_rejects_a_stale_known_hosts_pin_on_disk`;
  a stub runtime scenario. A real VM setup needs a person on an Apple silicon Mac before the switch.

### unlock
- Owns `unlock.blood`, new `omcore/gliff.blood`, `smoke/unlock.blood`.
- Ports `src/unlock.rs`, `src/unlock/gliff.rs`. gliff is CBOR (`minicbor` derive in Rust): use `pkg/cbor`
  and pin the Rust wire bytes as fixtures first.
- Secure text field; wipe the password buffers; never log them.
- Tests: `focuses_and_clears_remote_field_before_entering_password`,
  `acknowledges_video_without_decoding_or_retaining_pixels`.

### dock
- Owns `dock.blood`, `smoke/dock.blood`.
- Ports `src/dock_apps.rs`: bundle per app, badged icon, plist, `codesign`, atomic swap (`renamex_np`),
  `remote-viewer` entry, `FALLBACK_ICON` from `packaging/omarchy-icon.png` as a resource.
- Keep the bundle identifier hash (`bundle_id`) byte for byte, so existing Dock apps are updated, not
  duplicated. Existing bundles carry a copy of the Rust binary until reopened from the launcher.
- Tests: identifier vectors taken from the Rust function, `TEST_DOCK_ONLY`.

### tooling
- Owns new `scripts/build-blood`, `scripts/dev-blood`, and ports of `scripts/agent-ui` for the Blood app.
  Does not touch the files the release uses.
- `build-blood` assembles `dist/omsubsys-blood.app` with the same Resources as `build-macos`
  (`local-vm`, `install-vm-runtime`, `prepare-vm-disk`, `vm-first-boot*`, `linux-agents.tar`; macOS target 14.4) plus
  `vm_apps.py`, `icons.py`, `install-linux.sh`, `run-headless.sh`, the guest server revision and the icon.
- `install-dev-agent` and `local-vm` build the **Rust** agent from `../x11-bridge/Cargo.toml`, which
  current x11-bridge no longer has: change them to `blood build agent.main` in a Linux container, with
  a clear message when the checkout is missing. These two affect the shipped app
  (`local-vm` is bundled), so they merge with the switch, not before.

## File map

Everything the macOS build uses. "shared" means Windows also uses it, so the Rust stays.

| Source | Package | Blood |
|---|---|---|
| `src/main.rs` | shell, integration | `cli.blood`, `main.blood` |
| `src/lib.rs` | none | re-exports only |
| `src/config.rs` | done; shell | `omcore/host.blood`, `omcore/ssh.blood` |
| `src/ui.rs` | integration, shell | `app.blood`, `status_menu.blood` |
| `src/launcher.rs` | launcher | `launcher.blood` |
| `src/viewer.rs` | viewer | `viewer.blood` |
| `src/viewer_app.rs` | sessions | `session.blood`, `viewer_app.blood`, `terminal.blood` |
| `src/remote.rs` | launcher, vm, sessions | `install.blood`, `jobs.blood` |
| `src/remote/guest_server.rs` | sessions | `omcore/guest_server.blood` |
| `src/instance.rs` | shell | `instance.blood` |
| `src/machine_store.rs`, `src/machines.rs`, `src/machines/{build,connect,layout,rows,vm,vm_form}.rs` | machines | `machines*.blood` |
| `src/vm_run.rs`, `src/vm_run/provision.rs`, `run-headless.sh` | vm | `vm_runtime.blood`, `provision.blood` |
| `src/unlock.rs`, `src/unlock/gliff.rs` | unlock | `unlock.blood`, `omcore/gliff.blood` |
| `src/dock_apps.rs` | dock | `dock.blood` |
| core `host.rs`, `keys.rs` (shared) | done | `omcore/host.blood`, `keys.blood` |
| core `platform.rs` (shared) | not needed | `omcore.Paths`, `ssh_argv` |
| core `remote.rs` (shared) | done partly; launcher, sessions, vm | `omcore/catalogue.blood` |
| core `remote/{vm_apps.py,icons.py,install-linux.sh}` | sessions, launcher, vm | resources, unchanged |
| core `transport.rs` (shared) | done partly; shell, sessions | `jobs.blood`, `reachability.blood` |
| core `window_stream.rs` (shared) | viewer | `stream.blood`, `viewer.blood` |
| core `clipboard.rs` (shared) | viewer | `omcore/clipboard.blood` |
| core `guest_server.rs` (shared) | sessions | `omcore/guest_server.blood` |
| core `machine.rs` (shared) | machines | `omcore/machine.blood` |
| core `host_model.rs` (shared) | not ported | macOS only resolves static and VM endpoints, done in `ssh.blood`; the vm package ports the host-key pin |
| core `geometry.rs`, `test_support.rs` | not ported | unused by macOS; pointer mapping is `protocol.map_pointer` |
| `x11-bridge-protocol` | done | `blood/protocol` from x11-bridge, pinned in `omcore/package.blood` and `client/package.blood` |
| `gliff-proto` | unlock | `omcore/gliff.blood` |
| `tests/native/main.rs` | each package's scenario | `blood/smoke/` |
| `tests/native/{Dockerfile,fixture.c,transport.sh}` | reused | |
| `tests/test_vm_display.py` | reused | |
| `packaging/{Info.plist,omarchy-icon.png}` | reused | |

## Scripts and release

| File | Now | At the switch |
|---|---|---|
| `scripts/test-native` | runs the Rust tests; `OMSUBSYS_TEST_RUNNER` runs another client against the same guest | runs the Blood smoke by default |
| `scripts/build-macos` | builds the Rust app | builds with Blood (`build-blood`), same bundle name, identifier and Resources |
| `scripts/dev-macos` | watches `src` and `../x11-bridge/crates` (gone) | watches `blood/`, rebuilds with `dev-blood` |
| `scripts/install-dev-agent`, `scripts/local-vm` | build the Rust agent | build the Blood agent |
| `Makefile` | cargo | `test`, `test-fast` add the Blood unit tests; `check` keeps cargo for Windows and adds `blood check`/`lint` |
| `release.yml` (OMS-44) | Linux agents built with cargo from the revision in `Cargo.lock`; DMG from `make dmg` | build agents with Blood from the revision in `omcore/package.blood` (static, both arches); install the pinned Blood 0.0.23 macOS toolchain with a checksum; `make dmg` unchanged |
| `check.yml` | `make check`, `make test-fast` | also installs the toolchain |
| `windows.yml` | Windows crates | unchanged; `Cargo.lock` keeps its own protocol pin |

A release built today from `Cargo.lock` ships the **Rust** agent. The Blood client speaks to both only
as far as the wire format agrees; the switch must ship client and agent from the same x11-bridge commit.

## Switch order

1. All packages merged; every stub message gone (`grep -rn "not ported" blood/`).
2. `scripts/test-blood` green; every scenario real; the applicable Swabbie scenarios run against the
   Blood app (`catalogue`, `chrome`, `clipboard`, `excel`; `files` needs a file share the client does
   not have).
3. By hand on real machines: static SSH host, local VM setup from nothing, unlock, Dock apps made by
   the Rust client opening with the Blood one, reading an existing profile.
4. Toolchain step added to `check.yml` and verified on a branch; `release.yml` change verified with
   `verify_only`, which builds without publishing.
5. **Wait for the go-ahead.** Then one commit switches `build-macos`, the scripts, `Makefile` and
   `release.yml`. It ships to the public Bleeding edge pre-release on push.
6. After a release has been used: delete `src/`, `tests/native/main.rs`, the root Rust package and its
   macOS-only dependencies. Keep `crates/`. Move `remote/*.{py,sh}` only if Windows stops using them.

## Risks

- **macOS 13 and 14.0 to 14.3 are lost. Impossible with 0.0.23.** The Rust app targets macOS 13.0. Blood
  builds for 15.0 by default and accepts nothing below 14.4
  (`MACOSX_DEPLOYMENT_TARGET=14.4 blood build --target macos-arm64`). The switch must raise
  `LSMinimumSystemVersion` and say so in the release notes. Decide this before porting much further.
  Older versions need a change in the Blood compiler.
- **Pre-alpha compiler.** 0.0.23 is young; x11-bridge hit a `Set` hashing miscompile in a Linux release
  build. Pin the version, run scenarios on release builds, reduce any miscompile to a test.
- **Callbacks cannot hold state.** Anything needing a synchronous answer from Blood state inside an AppKit
  callback (row views, `windowShouldClose:`, menu validation) has to precompute it on the AppKit side.
- **Nested run loops** (menus, live resize, `runModal`) do not drain the event queue. Frames are unaffected
  (they use the main dispatch queue), but timers in the Blood loop pause. Prefer sheets or own windows to
  `runModal`.
- **One thread per pipe.** `IoChild` cannot be split into reader and writer threads, so the stream polls in
  5 ms slices: added input latency up to 5 ms, idle wakeups per window, and a large `write_all`
  (clipboard) can stall reads while the peer also writes. If measurement shows a problem, a small C shim
  for duplicate descriptors or `std.sys.Poll` is the fix. Not yet measured.
- **Throughput not measured.** Frames are copied once into a `CGImage`; large windows at video rates have
  not been compared with the Rust viewer. Measure before the switch.
- **Secrets in memory.** Blood gives no guarantee that a wiped buffer had no other copies.
- **Signing and Gatekeeper.** Only ad-hoc signing is proven, as today. Hardened runtime and notarisation
  are untested.
- **Intel Macs.** Only arm64 is proven. The Rust release is built on an arm64 runner too, so nothing is
  lost unless universal builds are wanted.
- **Accessibility** of custom views is whatever stock AppKit controls provide; verify with Swabbie, which
  drives the UI through it.
- **Toolchain in CI.** The release depends on downloading a Blood release archive; pin its checksum.

Everything else tried works in pure Blood: no native shim is used.
