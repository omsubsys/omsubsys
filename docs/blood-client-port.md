# The macOS client

The macOS client is written in [Blood](https://github.com/anomalyco/blood) 0.0.23 under `blood/`,
against the Blood bridge agent only. The Windows crates, `omsubsys-core` and the pinned Rust protocol
crate stay in Rust for Windows.

It was ported from a Rust client that has since been removed. Comments under `blood/` that name
`src/...`, `tests/native/main.rs` or "the Rust client" mean that code, last present at commit
`84d42e14538b8d460062633dfa1e8f91da3ac6aa` (`git show 84d42e1:src/ui.rs`).

## Releases

Every push to `main` runs `release.yml`, which replaces the disk image on the public **Bleeding edge**
pre-release; a nightly job does the same for **Nightly**. Run the relevant checks locally before each
push.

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

`e2e` uses the Docker guest that `scripts/test-native` sets up. It runs what a release ships:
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
use the real profile, so development builds use other names; Dock copies made by a development build
carry `Contents/Resources/development-build` and need the overrides too. `scripts/dev-blood` and
`scripts/agent-ui-blood` set all this up.
The smoke runner also refuses without `OMSUBSYS_FIXTURE_SSH_CONFIG`, `OMSUBSYS_PASTEBOARD` and a
disposable `HOME`, which `scripts/test-blood` provides. `appkit.general_pasteboard()` returns the
pasteboard named by `OMSUBSYS_PASTEBOARD` when set.

The target file holds one destination (`studio`, `user@host` or `vm://user:port`).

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

## Not verified by the automated checks

- A real SSH host, setting up a local VM from nothing, and unlock.
- Launch Services opening and reopening a per-application Dock app. The checks build and sign the
  bundle but do not touch the Dock.
- Dock apps made by the Rust client opening with this one, and reading an existing profile.

## Where the Rust sources went

Paths are as of `84d42e1`.

| Rust | Blood |
|---|---|
| `src/main.rs` | `cli.blood`, `main.blood` |
| `src/config.rs` | `omcore/host.blood`, `omcore/ssh.blood` |
| `src/ui.rs` | `app.blood`, `status_menu.blood` |
| `src/launcher.rs` | `launcher.blood` |
| `src/viewer.rs` | `viewer.blood` |
| `src/viewer_app.rs` | `session.blood`, `viewer_app.blood`, `terminal.blood` |
| `src/remote.rs` | `install.blood`, `jobs.blood` |
| `src/remote/guest_server.rs` | `omcore/guest_server.blood` |
| `src/instance.rs` | `instance.blood` |
| `src/machine_store.rs`, `src/machines.rs`, `src/machines/*.rs` | `machines*.blood` |
| `src/vm_run.rs`, `src/vm_run/provision.rs` | `vm_runtime.blood`, `provision.blood` |
| `src/unlock.rs`, `src/unlock/gliff.rs` | `unlock.blood`, `omcore/gliff.blood` |
| `src/dock_apps.rs` | `dock.blood` |
| `tests/native/main.rs` | `blood/smoke/` |

`src/vm_run/run-headless.sh` is now `packaging/run-headless.sh`. The guest scripts in
`crates/omsubsys-core/src/remote/` are shared with Windows and shipped by both.

## Risks

- **macOS 13 and 14.0 to 14.3 are lost. Impossible with 0.0.23.** The Rust app targeted macOS 13.0. Blood
  builds for 15.0 by default and accepts nothing below 14.4
  (`MACOSX_DEPLOYMENT_TARGET=14.4 blood build --target macos-arm64`). Release notes should say so.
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
  not been compared with the Rust viewer. Not measured.
- **Secrets in memory.** Blood gives no guarantee that a wiped buffer had no other copies.
- **Signing and Gatekeeper.** Only ad-hoc signing is proven, as today. Hardened runtime and notarisation
  are untested.
- **Intel Macs.** Only arm64 is proven. The Rust release was built on an arm64 runner too, so nothing is
  lost unless universal builds are wanted.
- **Accessibility** of custom views is whatever stock AppKit controls provide; verify with Swabbie, which
  drives the UI through it.
- **Toolchain in CI.** The release depends on downloading a Blood release archive; pin its checksum.

Everything else tried works in pure Blood: no native shim is used.
