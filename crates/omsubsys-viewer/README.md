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
| `src/lifecycle.rs` | `ViewerModel` state machine: streams, windows, titles, mapped/hidden state, latest frames, guest clipboard events, close-to-detach, exit-when-idle, `ViewerAction`s. |
| `src/clipboard.rs` | Focus-aware plain-text clipboard state wrapping core `ClipboardSync`: local sequence change tracking, offer on focus gain, apply remote text on focus loss, echo suppression, stale remote invalidation, write-failure retry state. |
| `src/placement.rs` | Signed virtual-desktop rectangles: work-area clamping preserving size where possible, centering on an active monitor, nearest/largest-overlap monitor selection for disconnected monitors, DPI-suggested rectangle clamping. |
| `src/resize.rs` | Fake-clock-testable viewport resize policy: 100 ms settle matching core `RESIZE_SETTLE`, live-resize suppression until release, dimension/payload validation, zero/minimize cancellation and restore recovery. |
| `src/job_model.rs` | Pure child-process ownership policy and lifecycle (`JobPolicy::VIEWER`, `JobAction`, `JobModel`). |
| `src/stream.rs` | Backend seam: `StreamEvent`, `StreamBackend`, `BackendContext`, `EventSink`, `ChildProcessOwner`, `StreamCommand` and the `SyntheticBackend` demo/test source. |
| `src/backend.rs` | Direct x11-bridge stream backend (`DirectBackend`): saved-machine/endpoint launch resolution through `HostModel`, core catalogue -> open/watch -> one `WindowStream` per discovered X11 window, bridge event mapping, detach/shutdown ownership and actionable launch/stream failures. |
| `src/cli.rs` | Argument parsing, `--machine-id`/`--app-id`/`--app-name` identity flags, optional `--host` direct destination and `--help`/`--version` text. |
| `src/taskbar.rs` | Per-app taskbar identity: deterministic AppUserModelID and storage key from machine + desktop app id, launcher AUMID distinctness, display-name/title sanitization, relaunch command quoting, `TaskbarApplication`. |
| `src/icon.rs` | Desktop icon validation (PNG/ICO/BMP/XPM), owner-only AppData cache encoding, deterministic raster fallback, and `fetch_remote_icons` wrapper over the existing `omsubsys-core` guest-side icon streaming (`remote::icons` / `icons.py`). |
| `src/control.rs` | Versioned length-prefixed JSON control protocol, token handshake, endpoint metadata record, single-instance attach decisions, reopen target selection and launcher lifecycle/error state model. |

Windows host (`#[cfg(windows)]`, `windows` crate pinned to `=0.62.0`):

| Path | Responsibility |
| --- | --- |
| `src/platform/windows/mod.rs` | Job creation, backend start-up, shared UI-thread state, action execution, message loop (`GetMessageW`), teardown. |
| `src/platform/windows/window.rs` | Window class registration, centered `WS_OVERLAPPEDWINDOW` creation on the active monitor, per-window `WindowState` in `GWLP_USERDATA`, window procedure for paint, DPI, display changes, focus/clipboard, resize policy timers and close-to-detach. |
| `src/platform/windows/clipboard.rs` | Win32 `CF_UNICODETEXT` clipboard read/write with clipboard-busy retries and `HGLOBAL` ownership/leak safety, `WM_CLIPBOARDUPDATE` listener registration and focus-gain/loss/changed wiring into `ClipboardState`. |
| `src/platform/windows/placement.rs` | Win32 monitor/work-area adapters: `MonitorFromWindow`/`MonitorFromPoint`/`MonitorFromRect`, `GetMonitorInfoW`/`SystemParametersInfoW`, `GetDpiForMonitor`, `AdjustWindowRectExForDpi`, active-monitor initial rectangle, `WM_DPICHANGED` clamping and `SetWindowPos` off-screen recovery. |
| `src/platform/windows/renderer.rs` | `ID2D1Factory` + `ID2D1HwndRenderTarget` pinned to 96 DPI (1 DIP = 1 physical client pixel), premultiplied BGRA frame upload, letterboxed `DrawBitmap`, resize and device-loss recovery. |
| `src/platform/windows/dpi.rs` | Per-monitor DPI awareness v2 via `SetProcessDpiAwarenessContext` (fallback `SetProcessDPIAware`) and `GetDpiForWindow` helper. |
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
   `BackendContext` carrying a `JobHandle` as `ChildProcessOwner` (the direct
   backend routes every SSH child through `WindowsSshPlatform::spawn`, which
   already owns each child in a kill-on-close Job Object and exposes standard
   pipes through `Platform::spawn`).
2. `ViewerModel::settle()` emits `Exit` immediately when no streams were
   expected, so a viewer launched without streams returns `Ok(())` without
   creating a window or entering the loop. For a real app identity (`--app-id`
   with `--machine-id`, without `--synthetic`) the host resolves the launch
   target after owning the control endpoint: `--host` wins when supplied,
   otherwise the saved machine in `%LOCALAPPDATA%\omsubsys\omarchy-launchpad.machines.json`
   (the same path convention as macOS `target.with_extension("machines.json")`)
   is matched by identity, with a legacy `--machine-id` SSH destination fallback.
   `HostModel::describe`/`HostModel::resolve_host` produce the
   `ResolvedEndpoint` used by the direct backend; managed VM profiles use
   `HostModel::resolve` when a `VmAddressProvider` is supplied (OMS-23).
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
   the active monitor's DPI with `AdjustWindowRectExForDpi`; the window is
   centered on that monitor's work area and clamped so it fits smaller
   monitors and its title bar is always reachable. `WM_SIZE` and
   `WM_DPICHANGED` then keep Direct2D and fit geometry in physical pixels.
   `WM_SIZE` resizes the Direct2D target immediately for live visual
   resizing; `WM_PAINT` clears black and draws the latest frame into the
   integer aspect-fit destination rectangle.
5. `WM_DPICHANGED` clamps the system-suggested window rectangle into the
   target monitor work area before `SetWindowPos`; the resulting `WM_SIZE`
   resizes the renderer in physical pixels (the renderer needs no stored DPI
   because it stays pinned at 96 DPI). The
   renderer stays pinned at 96 DPI and geometry is computed in physical client
   pixels (`ViewMetrics` + `aspect_fit`), so rendering and pointer mapping use
   the same coordinates at 100%, 150% and 200% scaling without double
   scaling. `WM_DISPLAYCHANGE`, restore/minimize recovery and
   `WM_EXITSIZEMOVE` clamp windows from disconnected/off-screen monitors onto
   the nearest remaining work area via the pure `placement` helpers.
   Pointer-to-frame mapping is available through
   `ViewMetrics::pointer_to_frame`/`aspect_fit` in physical client pixels;
   sending mouse/keyboard input messages from the Win32 procedure remains the
   input-integration follow-up.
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
   exits when nothing remains. `StreamEvent::Error` produces a `ReportError`
   action that records the sanitized `ErrorReport` in `ControlState` and
   broadcasts an `ErrorReported` notification to subscribed launcher
   connections before `StreamClosed` tears down any ghost windows.
8. Teardown destroys remaining host windows, shuts down backends (joining
   their threads), then terminates remaining job children and closes the job
   handle. The viewer itself is not in the job, so graceful shutdown does not
   terminate the viewer before `run()` returns.
9. The binary never uses `print!`/`println!`/`eprintln!`. CLI output goes
   through `std::io::stdout()`/`stderr()` `write_all` calls whose errors are
   ignored, so a console-free launch with missing standard handles cannot
   panic; exit codes remain the reliable interface.

### Direct x11-bridge backend (OMS-11)

`DirectBackend` implements the backend seam over the shared core and the
platform SSH adapter. On Windows the host builds one `WindowsSshPlatform` and
passes it to the backend for its whole lifetime; the platform adapter builds
strict per-machine `ssh.exe` commands and spawns every SSH/bridge child in a
kill-on-close Job Object with console suppression. Portable tests inject a fake
`Platform` and synthetic in-process x11-bridge agent instead of a real network.

- **Launch flow:** one worker thread runs `remote::catalogue_endpoint` to
  validate the desktop id (and get its display name), generates a 32-hex launch
  token, then runs `remote::watch_endpoint` (`open token app.id`) to watch for
  X11 window ids. Every discovered xid opens an independent
  `remote::stream_endpoint` (`attach-app token xid app.id`) `WindowStream`
  connection; `WindowId` packs the stream id and a monotonic per-stream window
  index so ids are never reused.
- **Protocol mapping:** each `WindowStream` keeps the core latest-frame/title
  update coalescing, ordered input/resize control delivery and 100 ms
  viewport resize settling. `Update.title` becomes `TitleChanged`, a frame
  becomes `Frame` (and remaps a hidden window through the lifecycle model),
  `Hidden`/`Pause` becomes `Mapped { mapped: false }` (`HideWindow`),
  a clean `Destroyed` stream end becomes `WindowDestroyed`, and an SSH/protocol
  error becomes an actionable `StreamEvent::Error` followed by
  `StreamClosed` so all windows for the stream are destroyed. The watch ending
  without any capturable window is reported as a launch failure instead of
  leaving a pending stream alive.
- **Viewport updates:** the host `ResizePolicy` validates and debounces Win32
  client sizes before sending `StreamCommand::SyncViewport` (see OMS-13
  below); the backend stores the latest settled viewport and calls
  `WindowStream::sync_controls` on each poll so core resize settling and
  protocol payload validation remain a second defense without new host events.
- **Clipboard:** guest `Update.clipboard` becomes `StreamEvent::Clipboard`,
  handled by `ViewerModel` as `ViewerAction::ReceiveClipboard`; host local
  clipboard offers travel as `StreamCommand::SendClipboard` and are forwarded
  to the target window's core `WindowStream::send_clipboard`.
- **Detach and ownership:** `DetachWindow` drops only that window's local
  `WindowStream` (`request_close` + `detach`) so the remote app window keeps
  running; `DetachStream`/`Shutdown` drops the watch task and every local
  window connection without sending a remote close. Dropping a core task
  terminates its SSH child tree, and a viewer crash closes the per-child job
  handles. Closing the last host window on the viewer therefore detaches
  locally and a fresh viewer launch/reopen reattaches to the still-running app.
- **Window cap:** each launch presents at most 32 window streams
  (`MAX_WINDOW_STREAMS`), matching `src/viewer_app.rs` on macOS. Extra
  discovered X11 windows are refused without disturbing the 32 active windows;
  the limit is reported once as a non-fatal `launch` error
  (`Window limit reached for this launch.`) through `StreamEvent::Error` and the
  normal `ReportError`/`ErrorReported` path.
- **Failures and launch rollback:** launch phases use distinct stages
  (`catalogue`, `launch`, `stream`), preserve the bounded SSH stderr diagnostics
  from the core task and are sanitized to the control protocol's single-line
  limits before `StreamEvent::Error`/`ControlState`/`Notification::ErrorReported`.
  If a backend thread fails to start, the pending stream expectation is rolled
  back (`ViewerModel::cancel_pending_stream`) and the model is settled, so a
  failed launch cannot leave a windowless viewer alive or make later `Launch`
  requests look like a duplicate owner. A synchronous control `Launch` failure
  also returns `ErrorCode::LaunchFailed`. Duplicate `Launch` requests target the
  existing owner and restore its first window instead of spawning a second
  backend/process.

### Clipboard sync, DPI, placement and viewport resizing (OMS-13)

- **Clipboard focus machine:** `clipboard::ClipboardState` wraps the shared
  core `ClipboardSync`. The Win32 host registers each window as a clipboard
  format listener (`AddClipboardFormatListener`/`RemoveClipboardFormatListener`)
  and reads `GetClipboardSequenceNumber`. On `WM_SETFOCUS` local Unicode text
  is offered to the focused window's stream only when the local sequence
  number changed since this state last saw it (so unchanged text is never
  echoed). On `WM_KILLFOCUS` leaving the viewer (switching between viewer
  windows does not count) pending remote text is written unless the local
  clipboard already contains it. `WM_CLIPBOARDUPDATE` notifications generated
  by our own write are ignored, external local copies invalidate pending
  remote text and are offered while focused, and an unfocused local copy is
  offered on the next focus gain. Remote text received before a local copy is
  cleared through core `ClipboardSync::local_changed`, so it cannot overwrite
  that newer local copy; a remote event arriving after the local copy is
  treated as newer by arrival order because the protocol carries no
  cross-stream timestamps. If a local clipboard read fails (for example the
  clipboard is busy for the whole retry window), the focus state does not mark
  that sequence as seen, so a later focus gain or clipboard update retries the
  offer instead of silently losing it.
- **Win32 Unicode clipboard:** `platform/windows/clipboard.rs` opens the
  clipboard with bounded retries while another process holds it, reads
  `CF_UNICODETEXT` through `GetClipboardData`/`GlobalLock`/`GlobalSize` with
  balanced unlock and `CloseClipboard` guard. Zero/odd-sized blocks and
  unterminated blocks larger than the read cap return `None` instead of
  offering bogus or silently truncated text. Writes use
  `GlobalAlloc(GMEM_MOVEABLE)` + `EmptyClipboard` + `SetClipboardData`,
  freeing the `HGLOBAL` on every failure path and handing ownership to the
  system only on success. The clipboard sequence number is read while this
  process still holds the clipboard open, so another process cannot change the
  clipboard between `CloseClipboard` and the sequence query and be mistaken
  for our own echo. A failed write re-queues the remote text in the focus
  state so a later focus cycle retries it.
- **DPI and placement:** `enable_per_monitor_v2` runs before COM/windows;
  initial outer size uses `AdjustWindowRectExForDpi` at the active monitor's
  `GetDpiForMonitor` DPI (falling back to system DPI), centered on the active
  monitor work area (`GetMonitorInfoW`, falling back to
  `SystemParametersInfoW(SPI_GETWORKAREA)`). Pure `placement` functions clamp
  signed multi-monitor rectangles, preserve size where it fits, shrink to
  smaller monitors, choose the largest-overlap or nearest monitor when a
  window is off-screen/disconnected, and clamp `WM_DPICHANGED` suggestions.
  `WM_DISPLAYCHANGE`, restore/minimize recovery and `WM_EXITSIZEMOVE` apply
  the same clamping without moving windows during live drags. A window that
  spans monitors is assigned to the work area with the largest overlap, so
  clamping on release/display change can shift (and, only if larger than that
  work area, shrink) the whole window onto one monitor; ordinary in-bounds
  moves are unchanged. New host windows are inserted into the live-window map
  before `ShowWindow(SW_SHOW)` so the activating focus event is not
  misclassified as leaving the viewer. Direct2D stays pinned at 96 DPI with
  physical-pixel client coordinates; `WM_DPICHANGED` applies the clamped
  suggested rectangle and the resulting `WM_SIZE` updates the physical
  viewport, and frame/pointer geometry uses the physical client size so there
  is no double scaling.
- **Resize/viewport policy:** `ResizePolicy` coalesces normal `WM_SIZE`
  changes and emits the final viewport once its size has been unchanged for
  `RESIZE_SETTLE` (100 ms, matching core `Delivery::sync_viewport`). A host
  `SetTimer` id (`RESIZE_TIMER_ID`) is managed as an effective one-shot: the
  `WM_TIMER` handler kills it when the settled size flushes or the pending
  resize is cancelled, and re-arms it with the remaining interval when it
  fires early; no polling or busy loop is involved. `WM_ENTERSIZEMOVE` marks
  live resizing and cancels the timer while local Direct2D rendering still
  resizes immediately; `WM_EXITSIZEMOVE` either sends immediately when the
  last size change is already older than 100 ms or arms the remaining settle
  timer, so the guest never receives unstable intermediate sizes. Invalid
  dimensions (zero-sized/minimized, over 16384 px, or payloads over the
  32 MiB protocol limit) are rejected and cancel pending sends. Minimizing or
  a zero-size cancels pending work without forgetting the last settled size;
  restoring to that size sends nothing, while restoring to a different size
  schedules a fresh settle. The backend/core `WindowStream::sync_controls`
  still applies its own `RESIZE_SETTLE`, deduplication and payload checks
  before the guest `Resize` message, so the guest gets one settled size per
  change. Because the host debounces for 100 ms and core applies `RESIZE_SETTLE`
  again from when the backend receives the updated viewport (polled every
  8 ms), the guest resize lands roughly 200 ms after the last `WM_SIZE`
  (host 100 ms + backend/core ~100 ms); this is deliberate defense-in-depth
  and can be tightened later if needed.

### Backend seam contract

- `StreamId` identifies one connection and must be unique for the lifetime of
  a viewer. `ViewerModel` remembers closed stream ids; late `StreamAttached`
  or `WindowCreated` events for a closed id, and attempts to re-expect it, are
  ignored. A reconnect must allocate a new `StreamId` (or a new viewer).
- `WindowId` must be unique across all streams of the viewer, for example a
  monotonic counter or `(stream, remote handle)` packed into the `u64`. Ids
  must not be reused after a window is destroyed or detached. Events for
  unknown window ids are ignored.
- Backends must own every child process (SSH, bridge helpers) for the viewer's
  lifetime. `BackendContext::children` remains available for backends that
  spawn raw `std::process::Child` values; the direct backend instead uses the
  platform adapter's supervised kill-on-close Job Object per SSH child.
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

The synthetic backend does not spawn child processes. The direct backend
routes SSH/bridge spawns through `WindowsSshPlatform::spawn`, which creates a
kill-on-close Job Object around each supervised child and exposes its pipes via
`Platform::spawn`; dropping the core task or crashing the viewer closes those
handles and terminates the child tree. `BackendContext::children` remains the
seam for any future backend that spawns raw `std::process::Child` values.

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
  error reporting, ping/status, subscribe, close-detached, error-reported and
  viewer-exited notifications. A subscribed connection receives error reports
  as a `ReportError { stage, message }` frame alongside `CloseDetached` and
  `ViewerExited` (an additive notification over the existing frame).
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
- Clipboard focus state (`src/clipboard.rs`): offer-on-change, echo and
  unchanged suppression, remote apply on focus loss, newer local copy beating
  stale remote while focused and unfocused, write-failure requeue/retry and
  busy local-read retry without marking the sequence seen.
- Placement and resize policy (`src/placement.rs`, `src/resize.rs`):
  multi-monitor/negative-coordinate/smaller-monitor/disconnected-monitor
  clamping, DPI-suggested clamping, 100/150/200% initial sizes, stable
  settle, rapid coalescing, live resize suppression and release settle,
  invalid dimension/payload rejection and minimize/restore recovery.
- Pointer geometry (`src/geometry.rs`): aspect-fit pointer-to-frame mapping
  at 100%, 150% and 200% and across monitors with different physical client
  sizes/DPI, letterbox rejection, plus the existing 100/200% render/DPI
  tests.
- Direct x11-bridge backend (`tests/direct_backend.rs`, in-process fake
  `Platform` + synthetic bridge agent, runs on macOS and Windows): guest
  clipboard events and host `SendClipboard` controls, saved-machine
  resolution + catalogue -> open/watch -> one stream per window, multi-window
  frames/titles, hide/remap/destroy, latest-frame and resize-settle behaviour,
  close-to-detach and reopen, sibling window detach, dropped-connection error
  and ghost-window cleanup, catalogue/open/no-window launch failures, duplicate
  launch targeting the existing owner, the 32-window cap, watch disconnects
  after windows exist, live-resize suppression and sanitized error
  notifications. Host unit tests also cover failed-start rollback and the
  Windows control `Launch` duplicate/error branches.

Compile checks for the Windows host and Windows integration tests:

```sh
cargo check -p omsubsys-viewer --target x86_64-pc-windows-msvc --tests
cargo check -p omsubsys-viewer --target aarch64-pc-windows-msvc --tests
cargo clippy -p omsubsys-viewer --target x86_64-pc-windows-msvc --all-targets -- -D warnings
```

Windows integration tests live in `tests/windows_host.rs` (host/job/DPI),
`tests/windows_control.rs` (taskbar identity + control channel) and
`tests/windows_direct.rs` (skipped unless the Linux SSH/X11 fixture env vars
from `omsubsys-windows-ssh` are set; validated on Windows hardware):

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
- `tests/windows_direct.rs::direct_backend_captures_fixture_window_and_detaches_cleanly`
  compiles on both Windows targets and skips cleanly when
  `OMSUBSYS_WINDOWS_SSH_FIXTURE_CONFIG`/`OMSUBSYS_WINDOWS_SSH_FIXTURE_KNOWN_HOSTS`
  are absent; with the disposable Linux X11 fixture configured it exercises the
  real Windows OpenSSH direct launch/pixels/detach path.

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
5. OMS-13 clipboard/DPI/resize/placement validation on Windows hardware:
   exercise copy/paste both directions (including unchanged text and a busy
   clipboard), move/resize/maximize/restore across 100%, 150% and 200%
   monitors, disconnect a monitor with a window on it, minimize/zero-size and
   restore, and confirm frames render in the correct physical client area,
   pointer mapping lands on the same guest point, the guest receives one
   settled resize after dragging, and windows stay reachable on the active
   monitor.
6. OMS-14 taskbar/control validation on Windows hardware: launch two synthetic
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
7. Real direct backend validation on Windows hardware/fixture (OMS-15):
   configure the Linux SSH/X11 fixture environment from `omsubsys-windows-ssh`
   and run `cargo test -p omsubsys-viewer --test windows_direct` (or launch
   `omsubsys-viewer.exe --machine-id ssh:<alias> --app-id <fixture.desktop>
   --host <alias>`), confirm the discovered windows appear, capture pixels,
   hide/remap, and closing the last window leaves the guest app running. Note
   the viewer PID and `ssh.exe` child PIDs in Task Manager or
   `wmic process get ParentProcessId,ProcessId,Name`, then run
   `taskkill /F /PID <viewer-pid>` and confirm the SSH children disappear
   within a second through their kill-on-close Job Objects. Host-key/auth/
   catalogue failure notifications to a subscribed launcher and taskbar
   relaunch from saved `machines.json` also need this hardware/fixture run.

## Follow-ups

- **OMS-15 hardware/fixture validation:** run `tests/windows_direct.rs` and the
  ignored interactive control/backend tests against the Linux X11 fixture on
  Windows hardware, including real pixels, hide/remap, kill-on-close child
  cleanup and launcher error notification.
- **OMS-23 / managed VMs:** implement the Windows `VmAddressProvider`; the
  launch resolver already accepts one and will call `HostModel::resolve` for
  managed VM profiles instead of reporting that address discovery is
  unavailable.
- **OMS-16 / launcher integration**: call `taskbar::ViewerIdentity` and
  `platform::windows::control::launch_or_reopen` from the launcher, pass
  `--machine-id`/`--app-id`/`--app-name` (and optionally `--host`, or rely on
  the saved `machines.json` entry matching the identity) when spawning a viewer,
  subscribe to `ErrorReported` notifications, fetch icons with
  `icon::fetch_remote_icons` and cache them via `IconCache::store_catalogue`,
  and consume `ControlSubscription` notifications / `ControlState` in the
  launcher UI.
- **OMS-12 / OMS-25 input and packaging:** wire the `omsubsys-input` Win32
  keyboard/IME/pointer helpers into the viewer `WndProc` and backend input
  commands (using `ViewMetrics::pointer_to_frame`/`PointerMapper` in the
  same physical client pixels), plus Windows packaging (application manifest
  embedding if a manifest-based DPI declaration is preferred over the runtime
  API, icon, signing). Real taskbar grouping/Alt-Tab/icon rendering, WIC/GDI
  icon conversion and the interactive end-to-end control test still require
  Windows hardware validation.
- **OMS-13 hardware validation:** on Windows hardware, verify real clipboard
  copy/paste both directions with clipboard-busy contention, echo suppression
  and multiple viewer windows; focus/restore/move windows across 100/150/200%
  monitors with different DPI and clipboard/pointer behaviour; drag-resize,
  maximize/restore, minimize/restore, zero-size/Snap states and disconnected
  monitor placement. Host tests cover the pure state machines and Win32 code
  is compile-checked for both x64 and arm64 targets only.
