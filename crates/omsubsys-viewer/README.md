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
| `src/cli.rs` | Argument parsing and `--help`/`--version` text. |

Windows host (`#[cfg(windows)]`, `windows` crate pinned to `=0.62.0`):

| Path | Responsibility |
| --- | --- |
| `src/platform/windows/mod.rs` | Job creation, backend start-up, shared UI-thread state, action execution, message loop (`GetMessageW`), teardown. |
| `src/platform/windows/window.rs` | Window class registration, `WS_OVERLAPPEDWINDOW` creation, per-window `WindowState` in `GWLP_USERDATA`, window procedure. |
| `src/platform/windows/renderer.rs` | `ID2D1Factory` + `ID2D1HwndRenderTarget` pinned to 96 DPI (1 DIP = 1 physical client pixel), premultiplied BGRA frame upload, letterboxed `DrawBitmap`, resize and device-loss recovery. |
| `src/platform/windows/dpi.rs` | Per-monitor DPI awareness v2 via `SetProcessDpiAwarenessContext` (fallback `SetProcessDPIAware`) and `GetDpiForWindow` helpers. |
| `src/platform/windows/job.rs` | `JobGuard` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, `JobHandle` for backends to assign children, and graceful termination/close. |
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

Windows integration tests live in `tests/windows_host.rs`:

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
5. Once OMS-11 plugs in the real backend: run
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
  current host uses the synthetic backend only.
- **OMS-12 / OMS-13**: input/pointer/keyboard forwarding, clipboard, resize
  negotiation and reconnect UX (using `ViewMetrics::pointer_to_frame` and the
  backend seam), plus Windows packaging (application manifest embedding if a
  manifest-based DPI declaration is preferred over the runtime API, icon,
  signing). None of those are implemented here.
