# omsubsys-viewer

Native Windows viewer host for omsubsys remote application windows (OMS-10).
Each opened remote app gets one long-lived, console-free viewer process that
owns remote streams, creates normal Win32 top-level windows and paints frames
with Direct2D, without involving the WinUI launcher or Windows Reactor.

## Layout

Platform-neutral modules (unit-tested on the macOS development host):

| Path | Responsibility |
| --- | --- |
| `src/geometry.rs` | Integer centered aspect-fit geometry, letterboxing, DPI logical/physical conversion, pointer-to-frame mapping, `ViewMetrics`. |
| `src/frame.rs` | Straight-alpha RGBA8 `Frame`, validation, premultiplied BGRA (`PBGRA`) conversion for Direct2D, latest-frame `FrameSlot`, deterministic `synthetic_frame`. |
| `src/render.rs` | Software reference compositor using the same geometry and texel-centre nearest-neighbour mapping as the Direct2D renderer. |
| `src/lifecycle.rs` | `ViewerModel` state machine: streams, windows, titles, mapped/hidden state, latest frames, close-to-detach, exit-when-idle, `ViewerAction`s. |
| `src/job_model.rs` | Pure child-process ownership policy and lifecycle (`JobPolicy::VIEWER`, `JobAction`, `JobModel`). |
| `src/stream.rs` | Backend seam: `StreamEvent`, `StreamBackend`, `BackendContext`, `EventSink`, `ChildProcessOwner`, and the `SyntheticBackend` demo/test source. |
| `src/cli.rs` | Argument parsing, `--machine-id`/`--app-id`/`--app-name` identity flags and `--help`/`--version` text. |
| `src/taskbar.rs` | Per-app taskbar identity: deterministic AppUserModelID and storage key from machine + desktop app id, launcher AUMID distinctness, display-name/title sanitization, relaunch command quoting, `TaskbarApplication`. |
| `src/icon.rs` | Desktop icon validation (PNG/ICO/BMP/XPM), owner-only AppData cache encoding, deterministic raster fallback, and `fetch_remote_icons` wrapper over the existing `omsubsys-core` guest-side icon streaming (`remote::icons` / `icons.py`). |
| `src/control.rs` | Versioned length-prefixed JSON control protocol, token handshake, endpoint metadata record, single-instance attach decisions, reopen target selection and launcher lifecycle/error state model. |

Windows host (`#[cfg(windows)]`, `windows` crate pinned to `=0.62.0`):

| Path | Responsibility |
| --- | --- |
| `src/platform/windows/mod.rs` | Job creation, backend start-up, shared UI-thread state, action execution, message loop (`GetMessageW`), teardown. |
| `src/platform/windows/window.rs` | Window class registration, `WS_OVERLAPPEDWINDOW` creation, per-window `WindowState` in `GWLP_USERDATA`, window procedure. |
| `src/platform/windows/renderer.rs` | `ID2D1Factory` + `ID2D1HwndRenderTarget` pinned to 96 DPI (1 DIP = 1 physical client pixel), premultiplied BGRA frame upload, letterboxed `DrawBitmap`, resize and device-loss recovery. |
| `src/platform/windows/dpi.rs` | Per-monitor DPI awareness v2 via `SetProcessDpiAwarenessContext` (fallback `SetProcessDPIAware`) and `GetDpiForWindow` helpers. |
| `src/platform/windows/job.rs` | `JobGuard` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, `JobHandle` for backends to assign children, and graceful termination/close. |
| `src/platform/windows/taskbar.rs` | Process `SetCurrentProcessExplicitAppUserModelID`, per-window `PKEY_AppUserModel_ID`/relaunch properties, `WM_SETICON` big/small icon application, and restore/foreground activation. |
| `src/platform/windows/icon.rs` | PNG/BMP/ICO to `HICON` conversion through WIC or icon resources, GDI raster fallback `HICON`, and `OwnedIcon` cleanup. |
| `src/platform/windows/control.rs` | Multi-instance current-user control pipe server/client, DPAPI-protected per-run token endpoint files under AppData, subscriber notifications, single-instance lookup/reopen/launch API and stale endpoint cleanup. |
| `src/main.rs` | Console-free binary (`#![cfg_attr(windows, windows_subsystem = "windows")]`) with explicit `main() -> ExitCode`. |

## Runtime architecture

1. `run()` enables per-monitor DPI awareness v2 and initialises COM on the UI
   thread, creates this thread's message queue, creates the kill-on-close Job
   Object, and constructs a `ViewerModel` plus any configured `StreamBackend`s.
   Backends receive an `EventSink` (an event channel + wake callback) and a
   `BackendContext` carrying a `JobHandle` as `ChildProcessOwner`.
2. `ViewerModel::settle()` emits `Exit` immediately when no streams were
   expected, so a viewer launched without streams returns `Ok(())` without
   creating a window or entering the loop.
3. Backends send `StreamEvent`s from their own threads. `EventSink::send`
   pushes onto an `mpsc` channel and calls the wake callback, which posts a
   private thread message (`WM_APP + 1`) to the UI thread. The UI loop drains
   the channel, feeds events to `ViewerModel`, and executes the returned
   `ViewerAction`s.
4. `CreateWindow` creates a standard decorated top-level window
   (`WS_OVERLAPPEDWINDOW`, system menu, minimize/maximize boxes, sizing border,
   standard non-client handling through `DefWindowProcW`), so normal minimize,
   restore, maximize, resize and Windows 11 Snap layouts come from the OS.
   The initial outer size is computed from a 960x640 logical client area at
   the system DPI with `AdjustWindowRectExForDpi`, so the window starts at a
   consistent logical size on scaled displays; `WM_SIZE` and `WM_DPICHANGED`
   then keep Direct2D and fit geometry in physical pixels. `WM_SIZE` resizes
   the Direct2D target; `WM_PAINT` clears black and draws the latest frame
   into the integer aspect-fit destination rectangle.
5. `WM_DPICHANGED` stores the new DPI and applies the system-suggested window
   rectangle with `SetWindowPos`; the resulting `WM_SIZE` resizes the renderer
   in physical pixels. The renderer stays pinned at 96 DPI and geometry is
   computed in physical client pixels, so there is no double scaling on DPI
   changes.
6. Title changes call `SetWindowTextW`. Unmapped guest windows are created
   hidden (`SW_HIDE`) and shown/hidden with `ShowWindow` as they map/unmap;
   they remain alive with their latest frame. A frame arriving for an unmapped
   window marks it mapped and shows it.
7. Close-to-detach: `WM_CLOSE` does not terminate the remote app. It asks the
   model to remove the window, which emits `DestroyWindow`, `DetachWindow` and
   (when that was the last window of its stream) `DetachStream`. The host
   forwards detach commands to the backend. Closing the last window of the
   last stream emits `Exit`, which tears the viewer down cleanly. `StreamClosed`
   from a backend destroys that stream's windows, releases the backend and
   exits when nothing remains.
8. Teardown destroys remaining host windows, shuts down backends (joining
   their threads), then terminates remaining job children and closes the job
   handle. The viewer itself is not in the job, so graceful shutdown does not
   terminate the viewer before `run()` returns.
9. The binary never uses `print!`/`println!`/`eprintln!`. CLI output goes
   through `std::io::stdout()`/`stderr()` `write_all` calls whose errors are
   ignored, so a console-free launch with missing standard handles cannot
   panic; exit codes remain the reliable interface.

### Backend contract for OMS-11

- `StreamId` identifies one connection and must be unique for the lifetime of
  a viewer. `ViewerModel` remembers closed stream ids; late `StreamAttached`
  or `WindowCreated` events for a closed id, and attempts to re-expect it, are
  ignored. A reconnect must allocate a new `StreamId` (or a new viewer).
- `WindowId` must be unique across all streams of the viewer, for example a
  monotonic counter or `(stream, remote handle)` packed into the `u64`. Ids
  must not be reused after a window is destroyed or detached. Events for
  unknown window ids are ignored.
- Every child process spawned by the backend (SSH, bridge helpers) must be
  assigned through `BackendContext::children` (a `ChildProcessOwner`, backed
  by the Windows `JobHandle`) so a crash or clean exit terminates it.
- `DetachWindow` / `DetachStream` mean the user closed host windows: release
  local resources for that window/connection without terminating the remote
  application.

### Job Object ownership

`JobGuard::create` creates a Job Object and sets
`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; breakaway is not enabled. The viewer
process is intentionally **not** assigned to the job. Backends assign every
child process they spawn (SSH, bridge helpers) through
`BackendContext::children`, which implements `ChildProcessOwner`:

- On a viewer crash or forced kill, the kernel closes the last job handle and
  terminates every assigned child process.
- On a clean exit, backends are shut down first; any children still assigned
  are terminated with `TerminateJobObject`, then the job handle is closed.
- Windows 8+ supports nested jobs, so assignment also works when the viewer was
  launched inside another job. Spawn children immediately before assigning
  them (or spawn suspended and resume after assignment) to keep the
  pre-assignment window short.

The synthetic backend does not spawn child processes; OMS-11's real backend
must use `BackendContext::children` for its SSH/bridge processes.

### Taskbar identity, icons and the control channel (OMS-14)

- **Identity:** every opened app gets a `ViewerIdentity` (machine identity +
  desktop app id + optional display name). `derive_aumid` turns it into a
  deterministic `Omsubsys.Viewer.<machine-hash>.<app-hash>` AppUserModelID
  distinct from `LAUNCHER_AUMID` (`Omsubsys.Launcher`). The viewer sets the
  process AUMID before creating windows and also writes `PKEY_AppUserModel_ID`
  and relaunch metadata to each window's property store, so all windows of one
  opened app group together and separate apps/launcher get separate taskbar and
  Alt-Tab entries. Property-store failures are ignored gracefully. Window titles
  use the remote window title and fall back to the app display name when empty.
  The CLI accepts `--machine-id`, `--app-id` and `--app-name` (never secrets).
  The synthetic demo uses the `local`/`synthetic` identity when none is given.
- **Icons:** remote icons are still extracted by `omsubsys-core`'s guest helper
  (`remote::icons` running `remote/icons.py`); `icon::fetch_remote_icons`
  delegates to it and `IconCache::store_catalogue` writes valid payloads to
  owner-only AppData (`icons/<machine-key>/<app-key>.bin`) atomically. The
  cache records the validated format, supports invalidation and removes corrupt
  entries on load. Portable validation is structural/header-only (signatures,
  bounded dimensions and headers); actual decoding happens on Windows, where
  `platform/windows/icon.rs` converts PNG/BMP through WIC and ICO through
  `CreateIconFromResourceEx` (with WIC fallback), and applies the resulting
  `HICON` via `WM_SETICON` for both `ICON_BIG` and `ICON_SMALL`. When the
  cache is missing, the payload is corrupt, or conversion fails (for example
  XPM or an invalid compressed stream), a deterministic rounded-tile raster
  placeholder is generated through GDI, so icon creation never fails.
- **Control channel:** the viewer publishes one atomically written, DPAPI-
  protected endpoint payload at `control/<app-key>.endpoint` under its
  owner-only `%LOCALAPPDATA%\omsubsys` AppData directory, containing the
  versioned `EndpointRecord` (pipe name, PID, machine/app identity) and the
  per-run 256-bit token together so metadata and token can never be mixed from
  different instances. The pipe uses `omsubsys-windows`' current-user DACL,
  `PIPE_REJECT_REMOTE_CLIENTS`, peer SID validation via impersonation, and a
  single pending multi-instance listener: the accept loop binds the next
  listening instance only after `accept` returns, retries transient bind
  failures with backoff, and caps concurrent handler threads at 32 (overflow
  connections are closed immediately; shutdown joins are bounded). `PipeEndpoint`
  plus `PipeClient::wait_for_available`/retry handle `ERROR_PIPE_BUSY` and brief
  listener-recreation windows. Every connection completes a constant-time token
  `Hello`/`HelloAccepted` handshake; a wrong token or wrong user SID is rejected
  and disconnected. Framing is a 4-byte big-endian length + JSON
  `Envelope { version: 1, message }` capped at 64 KiB; partial frame buffers and
  serialized token payloads are zeroized on error/drop. Messages cover launch
  requests, open/reopen (restore a specific or primary window), close-detach,
  error reporting, ping/status, subscribe, close-detached and viewer-exited
  notifications.
- **Single instance and cleanup:** `omsubsys-windows::NamedMutex` provides a
  current-user-only `Local\` named mutex (kernel-released on process exit); the
  viewer/launcher hold a per-app lock around probe, publish and cleanup so only
  one viewer per app identity can publish. `reopen_existing` loads the endpoint
  under that lock, verifies the PID is alive (never kills processes), connects,
  checks the accepted `HelloInfo.viewer_pid` matches the record, then sends
  `Reopen`. Stale/corrupt metadata, dead PIDs and missing pipes are cleaned up
  so the launcher can spawn; a connected live owner that fails handshake or
  reopen is reported as an error without deleting its endpoint or spawning a
  duplicate. `launch_or_reopen` holds the lock through probe and spawn and never
  runs its spawn closure when a live owner responded; concurrent launcher/viewer
  starts serialize on the lock and only one owner publishes, with the other
  viewer returning `AlreadyRunning` after reopening the owner. Graceful shutdown
  broadcasts `ViewerExited`, wakes the single pending listener with a same-user
  dummy connection, joins with a bounded fallback, and removes the endpoint file
  only if its PID and token still match this instance.
- **Lifecycle integration:** viewer startup configures the taskbar context and
  starts the control server before any stream backend, so a duplicate launch
  exits as `AlreadyRunning` without opening a duplicate backend or windows. The
  UI loop drains control events on the same wake message used by stream events.
  `Reopen` restores/activates the selected window with `ShowWindow` +
  `SetForegroundWindow`, `CloseDetach` runs the existing close-to-detach model
  path, and `DetachWindow` broadcasts close-detach notifications. `ControlState`
  in `control.rs` models launcher lifecycle, reopen counts, duplicate launches
  and reported errors for tests and future UI.

Host tests cover framing, token handshake acceptance/rejection, identity
derivation, reopen target selection, stale-endpoint decisions (including
reporting connected-owner handshake failures instead of spawning), state
transitions, icon format validation/cache encoding and the fallback raster.
Windows-only tests live in `tests/windows_control.rs` and cover pipe wrong-token
and wrong-SID rejection, single-instance dedup, reopen requests and subscription
notifications, stale metadata cleanup and owner-only shutdown cleanup,
concurrent launch publish serialization, concurrent/idle-client accept-loop
stress, taskbar AUMID distinctness, plus an ignored interactive synthetic-viewer
end-to-end test.

## Running on Windows

The binary is a Windows GUI-subsystem executable, so it does not allocate a
console. CLI output is not visible when launched from Explorer; exit codes are
still meaningful (`0` success, `1` host error, `2` argument error).

With no arguments the viewer has no streams and exits cleanly with code 0:

```powershell
cargo run -p omsubsys-viewer --bin omsubsys-viewer
```

Synthetic demo stream (paints animated four-quadrant frames into standard
windows, updates the title after five frames, then closes cleanly):

```powershell
# One window, ~3 seconds at ~30 fps
cargo run -p omsubsys-viewer --bin omsubsys-viewer -- --synthetic

# Two windows, 60 frames each, with an unmapped/hidden interval
cargo run -p omsubsys-viewer --bin omsubsys-viewer -- --synthetic --windows 2 --frames 60 --hide-cycle

# Custom frame size (shows letterboxing/pillarboxing against the window client)
cargo run -p omsubsys-viewer --bin omsubsys-viewer -- --synthetic --frame-width 800 --frame-height 300
```

Close a synthetic window to exercise close-to-detach: closing one of two
windows detaches only that window; closing the last window detaches the stream
and exits the viewer with code 0. Resize, maximize, minimize/restore, drag
between monitors with different DPI scales, and hover the maximize button to
exercise standard chrome and Snap layouts.

## Tests and checks

Host (macOS) unit tests cover pure logic only; they do not run Win32 or
Direct2D:

```sh
cargo test -p omsubsys-viewer
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

Covered by host tests:

- Centered aspect-fit geometry at exact, wide, tall, rounded and huge sizes,
  plus texel-centre sampling and pointer mapping (including letterbox rejection).
- Synthetic RGBA frames rendered pixel-for-pixel by the software reference
  compositor at exact size, integer/non-integer upscale, downscale, wide and
  tall letterboxing, translucent blending, and DPI changes (96/144/192 DPI;
  scaled scenes match a 2x2 pixel block expansion).
- RGBA -> premultiplied BGRA conversion and latest-frame replacement.
- Lifecycle: no-stream clean exit, expected streams, title changes, unmapped
  hide/show, frame-while-unmapped, close-to-detach for one of several windows,
  last window of one of several streams, remote stream close, unknown window
  events, multiple windows per viewer, events after exit ignored, and late
  events / re-open attempts for closed stream ids ignored.
- Job ownership model: policy, child tracking, graceful terminate-then-close,
  no-child close, crash semantics.
- Synthetic backend: 2 windows, frame count, title update, hide cycle, detach
  commands and wake callback.

Compile checks for the Windows host and Windows integration tests:

```sh
cargo check -p omsubsys-viewer --target x86_64-pc-windows-msvc --tests
cargo check -p omsubsys-viewer --target aarch64-pc-windows-msvc --tests
cargo clippy -p omsubsys-viewer --target x86_64-pc-windows-msvc --all-targets -- -D warnings
```

Windows integration tests live in `tests/windows_host.rs` (host/job/DPI) and
`tests/windows_control.rs` (taskbar identity + control channel):

- `viewer_without_streams_exits_cleanly` runs the host without a UI.
- `per_monitor_dpi_awareness_is_enabled` calls `enable_per_monitor_v2()` and
  checks `GetThreadDpiAwarenessContext` / `GetDpiAwarenessContextForProcess`
  against `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` (and the awareness enum)
  via `AreDpiAwarenessContextsEqual`.
- `job_handle_assigns_child_and_shutdown_terminates_it` spawns a real child
  process, assigns it through `JobHandle`, and verifies job shutdown kills it.
- `job_kill_on_close_cleans_up_child_after_parent_termination` re-executes the
  test binary as a helper process holding a Job Object with an assigned child
  `ping`, force-kills the helper (so its `JobGuard::shutdown` never runs), and
  polls `tasklist` to verify the child died through `KILL_ON_JOB_CLOSE`.
- `synthetic_viewer_opens_multiple_windows_and_exits` is `#[ignore]` because it
  needs an interactive desktop; run it on Windows with
  `cargo test -p omsubsys-viewer -- --ignored`.

## What is not verified on macOS

This crate was built and tested on a macOS host. The Windows Win32, Direct2D
and Job Object code is compile-checked for `x86_64-pc-windows-msvc` and
`aarch64-pc-windows-msvc` and clippy-clean, but **real window chrome, Direct2D
pixels and process cleanup have not been executed here**. Windows hardware
validation still required:

1. Run the synthetic demo on Windows and confirm standard chrome, minimize,
   restore, maximize, resize, and Snap layouts behave normally.
2. Visually confirm pixel-correct frames, letterboxing and pillarboxing at
   several window sizes, and after moving a window between 100%, 150% and 200%
   DPI monitors (`WM_DPICHANGED`).
3. Close-to-detach: with two windows, closing one leaves the other and the
   stream running; closing the last window exits with code 0.
4. Run the Windows integration tests, including the ignored synthetic test,
   and confirm `job_handle_assigns_child_and_shutdown_terminates_it`,
   `job_kill_on_close_cleans_up_child_after_parent_termination` and
   `per_monitor_dpi_awareness_is_enabled` pass.
5. OMS-14 taskbar/control validation on Windows hardware: launch two synthetic
   or real viewers with different `--machine-id`/`--app-id` values plus the
   launcher and confirm distinct taskbar groups/Alt-Tab labels, grouped windows
   per app, the app icon (including an uncached/XPM fallback) and that reopening
   from the launcher restores the right window without a duplicate process.
   Run the non-ignored tests in `tests/windows_control.rs` on hosted Windows and
   the `#[ignore]` `synthetic_viewer_reopen_and_dedup_end_to_end` test on
   interactive hardware; verify wrong-token/wrong-SID rejection, named-mutex
   concurrent start/cleanup serialization, bounded accept-loop shutdown with idle
   clients, stale metadata cleanup after killing a viewer and exit notifications
   to a subscriber.
6. Once OMS-11 plugs in the real backend: run
   `omsubsys-viewer.exe --synthetic` (or a real remote app), note the viewer
   PID and the `ssh`/bridge child PIDs in Task Manager or `wmic process get
   ParentProcessId,ProcessId,Name`, then run `taskkill /F /PID <viewer-pid>`
   and confirm the child PIDs disappear within a second from the kill-on-close
   job. Also confirm closing the last window detaches without terminating the
   remote app.

## Follow-ups

- **OMS-11**: implement `StreamBackend` for the real SSH/bridge window stream
  (e.g. `x11-bridge` protocol), map its window/frame/title/mapped/destroyed
  events onto `StreamEvent`, assign child processes through
  `BackendContext::children`, and handle `DetachWindow`/`DetachStream` by
  closing the local connection while leaving the remote app running. The
  current host uses the synthetic backend only. A `Launch` control request that
  arrives before streams exist is acknowledged as non-duplicate; OMS-11 should
  start the requested stream backend there (and report spawn failures through
  the existing `Error` reply / close-detach notifications).
- **OMS-16 / launcher integration**: call `taskbar::ViewerIdentity` and
  `platform::windows::control::launch_or_reopen` from the launcher, pass
  `--machine-id`/`--app-id`/`--app-name` when spawning a viewer, fetch icons with
  `icon::fetch_remote_icons` and cache them via `IconCache::store_catalogue`,
  and consume `ControlSubscription` notifications / `ControlState` in the
  launcher UI.
- **OMS-12 / OMS-13 / OMS-25**: input/pointer/keyboard forwarding, clipboard,
  resize negotiation and reconnect UX (using `ViewMetrics::pointer_to_frame` and
  the backend seam), plus Windows packaging (application manifest embedding if
  a manifest-based DPI declaration is preferred over the runtime API, icon,
  signing). Real taskbar grouping/Alt-Tab/icon rendering, WIC/GDI icon
  conversion and the interactive end-to-end control test still require Windows
  hardware validation.
