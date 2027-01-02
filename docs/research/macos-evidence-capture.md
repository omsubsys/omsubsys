# Capturing evidence from omsubsys on macOS

What screenshots, logs and test results can be collected automatically from an
omsubsys build running on a Mac, and what each costs.

Researched on 2 January 2027 against omsubsys `9816f14`, x11-bridge `780dc73`,
wayland-bridge `b2fcbb2` and swabbie `eff9c1d`, on macOS 27.2.1 with the macOS
26.2 SDK. Each claim is marked:

- **[tested]** run for this note
- **[code]** read in the source, not run
- **[Apple]** from Apple's documentation, SDK headers or manual pages, not run
- **[inferred]** a conclusion from the above, not run

No suite, trial script, VM or omsubsys window was started, and no screen or
window capture was made.

## Short answer

- **Have the development build draw its own windows to PNG.** This needs no
  Screen Recording permission, no focus and no visible window **[tested in a
  stand-alone program]**. omsubsys has no such command today, so it must be
  added.
- **Use ScreenCaptureKit when the picture must show what macOS composited.** It
  captures one window while it is covered **[Apple]**, but needs Screen
  Recording permission.
- **Logs and results exist but are mostly not kept.** The end-to-end suite
  prints `ok`, `FAIL` and `skip` lines, then deletes its own log. The caller has
  to save the output and the exit status.
- **No macOS script or suite in omsubsys saves a picture of a Mac window.**
- **Compare stills first.** Short recordings are possible with ScreenCaptureKit
  on macOS 15 and later, and are best kept for motion bugs.
- **The full suite is disruptive.** It takes focus, and with the screen locked it
  counts as incomplete.

## Already produced

### omsubsys

| Command | Output | Kept? | Exit status |
| --- | --- | --- | --- |
| `scripts/test-blood unit` | Text on the terminal | No log file | 0, or non-zero at the first failure |
| `scripts/test-blood e2e` (also `scripts/test-native`, `make test-ui`) | `ok`, `FAIL` and `skip` lines | Log is in a temporary folder, deleted on exit | 0 pass, 1 failure, 2 bad setup, 3 some scenarios skipped |
| `scripts/test-blood-proof` | `ok` and `FAIL` lines, then totals | No | 0 or 1 |
| `scripts/dev-blood` (`make dev`) | Errors appended to `errors.txt` in the checkout | Yes, across runs | Runs until stopped |
| `scripts/try-blood HOST` | `logs/<time>/report.txt`, `build-host.log`, `build-client.log`, `client.log` | Yes, in the trial folder, until undone | See below |
| `scripts/try-blood --wayland HOST` | `pictures/wayland-<time>.png` and `wayland.log` | Yes | Non-zero on failure |
| `scripts/agent-ui-blood catalogue` or `fresh` (the Lab) | The Lab's folder, printed at start | Temporary folder, deleted when the Lab quits | The client's |

All **[code]**:

- The suite's log and deletion: `scripts/test-blood:84-103`. Skips and exit 3:
  `scripts/test-blood:104-111`. `OMSUBSYS_ALLOW_SKIP=1` turns exit 3 into 0, so
  do not set it for evidence.
- The guest container and its files are removed too: `scripts/test-native:21-29`.
- Result lines are plain text on standard error: `src/smoke/smoke.blood:109-115`.
  There is no JSON or JUnit output.
- `dev-blood` log: `scripts/dev-blood:15-18`.
- Trial files: `scripts/try-blood:231-232`, `:350`, `:357`, `:498`, `:541`.
  `report.txt` names the client revision and whether the checkout had local
  changes (`:194-195`), which makes it a good record of what was tested. It also
  names the host, so it is not safe to publish as it is (`docs/try-blood.md:158-164`).
- `try-blood` prints the client's exit status instead of returning it
  (`scripts/try-blood:346-351`). Read the printed line, not only the exit code.
- The `--wayland` picture is the **Linux** window's first streamed frame. It does
  not pass through the Mac client, so it is not evidence about Mac drawing. It
  also asks which window to use, so it needs a terminal (`scripts/try-blood:492`).
- Lab folder: `scripts/agent-ui-blood:30`, `:65`.

The suite checks real pixels, but only the first pixel of a frame, and saves
none (`src/smoke/smoke.blood:70-78`).

### Bridges

Both bridge suites print text and return 0 or non-zero. They run in containers
started with `--rm`, so files inside are lost **[code]**.

- x11-bridge: `scripts/test-blood-e2e.sh`, `scripts/test-hyprland.sh`. The checks
  write logs in the container, such as `servers.log`
  (`scripts/blood-tests.py:5674`).
- wayland-bridge: `scripts/e2e.py` prints one timed `ok` or `FAIL` line for each
  test and then totals. The Hyprland run prints compositor logs only on failure
  (`scripts/hyprland/run.sh:21-28`).
- The Hyprland suites need an x86-64 Linux machine with a virtual display driver,
  so they cannot run on the Mac (`scripts/test-hyprland.sh` in each repo).

### GitHub Actions

GitHub's macOS workflow runs only checks, unit tests and packaging, and
uploads no test evidence (`.github/workflows/check.yml`).

### Swabbie

- **Desktop scenarios:** each scrub writes `report.md` and `handoff.md` under
  `runs/scrub-*/`, with a `report.md` for each attempt and any screenshots the
  driver can export (`README.md:32`,
  `.agents/skills/swabbie-scrub/references/run-record.md`). One earlier local run
  holds JPEG screenshots of about 20 KB beside accessibility text **[tested: files
  inspected]**. Git ignores `runs/`. An agent writes the report as prose, so its
  layout is a convention, not a schema.
- **`scripts/e2e`:** prints `PASS`, `FAIL`, `SKIP` and `BLOCKED` lines and exits 0,
  1 or 2. Its only adapter is an in-memory one (`main.blood:65-67`), so a pass says
  nothing about a real omsubsys build.

**The `scripts/agent-ui` mismatch is a stale name.** omsubsys removed that script
with the Rust macOS client in `f738758` on 27 December 2026. Its replacement is
`scripts/agent-ui-blood`, with the same `fresh` and `catalogue` modes and the same
app identifier, `dev.omarchy.omsubsys.lab` (`scripts/agent-ui-blood:21`, `:48`).
Swabbie still uses the old name in `README.md:22`, `scenarios/catalogue.md:7` and
`.agents/skills/swabbie-scrub/references/omsubsys.md:5-7`, so its catalogue
scenario cannot start as written.

## Screenshots

| Method | Covered window | Minimised | Permission | Shows |
| --- | --- | --- | --- | --- |
| A. The app draws itself | Yes | Should work **[inferred]** | None | Window contents, and the title bar with one variant |
| B. ScreenCaptureKit, one window | Yes **[Apple]** | A stream pauses **[Apple]** | Screen Recording | The window as composited |
| C. `screencapture -l <window id>` | Untested | Untested | Screen Recording **[inferred]** | The window, with or without shadow |
| D. `CGWindowListCreateImage` | Not worth using | | Screen Recording | Obsolete |
| E. Swabbie's driver | Depends on the driver | Depends on the driver | Screen Recording and Accessibility, held by Codex | What the driver saw |

### A. The app draws itself

Remote windows are simple to save. Each frame becomes a `CGImage` set as the
contents of a `CALayer` (`src/appkit/graphics.blood:57-80`), and the smoke tests
already read that image back (`src/smoke/smoke.blood:70-78`) **[code]**.

A stand-alone Swift program built the same kind of view in a window that was
never shown. It had no Dock icon and was never active **[tested]**:

| Call | Result for an orange (255, 128, 0) frame |
| --- | --- |
| Encode `layer.contents` as PNG | Correct picture, exact colour |
| `CALayer.render(in:)` | Correct picture, exact colour |
| `cacheDisplay(in:to:)` on the content view | Correct picture, colour shifted to about (237, 125, 46) |
| The same on the window's frame view | Also includes the title bar area |

These calls draw the program's own views, so they do not use screen capture.
This shell already had Screen Recording permission, so the test does not by
itself prove the calls work without it.

Suggested use:

- `layer.contents` for a remote window. It is the exact frame the client received.
- `cacheDisplay` for the launcher and Manage Machines, which use AppKit controls.
  The repo already binds this call in `src/proof/proof.blood:28-31`.

Limits:

- It proves what the app drew, not what macOS put on screen. It can miss faults in
  scaling, shadows, window order or the real title bar.
- It needs new code. A development-only trigger could follow
  `OMSUBSYS_DEV_RELOAD_FILE`, a file the client already watches for
  (`src/client/app.blood:38-39`, `:67`). Shipping builds should not have it,
  because pictures show window contents.
- The real launcher and Manage Machines windows were not tried this way.

Encoding a synthetic text-like frame as PNG took about 20 to 40 ms at 1280 x 800
and 72 ms at 2560 x 1600 **[tested, two runs, one pattern]**. Real screens will
differ.

### B. ScreenCaptureKit

- `SCContentFilter(desktopIndependentWindow:)` captures one window. Apple says the
  output "always includes the window's full content" when it is covered, off-screen
  or on another display, and calls it "display and space independent". For a
  minimised window "the stream output is paused"
  ([WWDC22 session 10155](https://developer.apple.com/videos/play/wwdc2022/10155/)).
- That session describes streams. That a single screenshot behaves the same is
  **[inferred]**.
- The session also says pop-up and child windows are not included. The newer
  screenshot configuration includes child windows by default
  (`SCScreenshotManager.h`, macOS 26). Check menus and dialogs explicitly.
- `SCScreenshotManager` needs macOS 14. Writing straight to PNG, JPEG or HEIC
  through `SCScreenshotConfiguration` needs macOS 26 (`SCScreenshotManager.h`).
- Find the window by process ID, then by title. Titles alone are ambiguous, and a
  remote window takes its title from the guest (`src/client/viewer.blood:193-196`).

### C. `screencapture`

`screencapture -x -o -l <window id> file.png` takes one window without sound or
shadow (`man screencapture`). It is good for a quick script, but something must
still find the window ID. The manual does not say what happens with covered
windows. Over SSH it must be started inside the login session's bootstrap, which
needs `sudo`.

### D. `CGWindowListCreateImage`

Do not use it. The SDK marks it deprecated in macOS 14 and obsoleted in 15
(`CGWindow.h:223-224`, `:271-274`). Apple also warns that it can trigger system alerts
([macOS 15 release notes](https://developer.apple.com/documentation/macos-release-notes/macos-15-release-notes)).

### Which program must hold the permission

- The capturing program needs Screen Recording, not omsubsys. The first use
  prompts, and the program must be restarted after permission is given
  ([Apple's sample](https://developer.apple.com/documentation/screencapturekit/capturing-screen-content-in-macos)).
- For a command-line helper, macOS usually charges the app that started it, such
  as the terminal or the ADE's host app **[inferred; no Apple page found that
  states it]**. `CGPreflightScreenCaptureAccess()` returned true from the agent
  shell used here, though the small program calling it had never been approved
  **[tested]**. That fits, but does not show which app holds the permission.
- Do not give the permission to an omsubsys development build. They are ad-hoc
  signed (`scripts/build-blood:50-53`), and Apple says macOS "can't reliably track
  the identity" of such code, so it asks again after a change
  ([TN3127](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements)).
  The same applies to an ad-hoc signed capture helper with its own permission.
- Call `CGPreflightScreenCaptureAccess()` first. The header says it only checks,
  while `CGRequestScreenCaptureAccess()` may prompt (`CGWindow.h:294-298`).
- macOS may ask for approval again later. Apple's
  [15.1 notes](https://developer.apple.com/documentation/macos-release-notes/macos-15_1-release-notes)
  mention repeated dialogs for the deprecated capture calls. How often macOS 27
  asks about ScreenCaptureKit was not established.
- `SCContentSharingPicker` lets a person choose a window, so it does not suit
  unattended capture. No Apple page read says it avoids the permission.

## Comparison

To show the same view from `main` and from a change:

1. **Use two checkouts.** Each builds its own `dist/omsubsys-blood.app`
   (`scripts/build-blood:56`, `:71`). Record the commit, and whether the tree was
   dirty, with every picture.
2. **Keep the profiles apart.** Give each build its own marked scratch `HOME`,
   `OMSUBSYS_CONFIG` and `OMSUBSYS_PASTEBOARD`. The single-instance lock is a file
   in the profile folder (`src/client/instance.blood:15-34`), so two builds can run
   together **[inferred]**. The Lab already separates all three
   (`scripts/agent-ui-blood:59-64`).
3. **Use the same input.** For the launcher, the Lab has a fixed list of three apps
   and simulated SSH (`scripts/agent-ui-blood:33-39`). It never opens a remote
   window. For those, the Docker guest in `scripts/test-native` has a fixed X11
   fixture and a 1024 x 768 display.
4. **Fix the size and display.** Remote windows start at 960 x 720
   (`src/client/viewer.blood:6-7`), but AppKit restores the last place, and saves it
   in the user's real preferences whatever `HOME` is
   (`src/appkit/window.blood:184-191`). Set the size explicitly, and use one display
   scale and one light or dark appearance.
5. **Wait for a state, not a time.** The smoke tests step until a window has the
   expected title and colour (`src/smoke/smoke.blood:117-127`). Capture at the same
   named step in both builds.
6. **Use the same capture method on both sides.** The methods differ in colour and
   in what they include.

Cache `main`'s pictures by commit, step, method, display scale and macOS version, so
`main` is rebuilt only when it moves.

Show the pictures side by side before trying to score them. Text cursors, clocks,
focus rings and video will differ without a fault.

**Bridge changes need an extra step.** The client uses pinned Linux programs, so
building a bridge worktree does not change what is tested:

- `scripts/test-blood e2e` takes `OMSUBSYS_TEST_BRIDGE_BINARY` and
  `OMSUBSYS_TEST_GUEST_SERVER` (`scripts/test-blood:61-76`).
- `scripts/try-blood` takes `OMSUBSYS_TRY_BINARIES` (`scripts/try-blood:157-159`).
- `scripts/build-guest-binaries` can build named commits (`:7-11`).

**Two trials cannot share one host unattended.** A trial installs to one fixed
folder on the host, and another Mac folder must pass `--take-over` to replace it
(`docs/try-blood.md:27-29`). Against a real host, capture `main` and the change one
after the other.

## Recordings

- **Stills** are practical now, and cover most changes. Several named steps make a
  useful strip: launcher, first frame, after resize, after input, dialog.
- **Frames from the app** could be saved from the same hook as method A, without
  permission. This suits drawing and resize faults. It was not built or measured.
- **ScreenCaptureKit** can record one window to a file with `SCRecordingOutput` on
  macOS 15 and later. The defaults are H.264 and MPEG-4 (`SCRecordingOutput.h`).
  It needs the same permission as method B. Not tested.
- **`screencapture -v -V <seconds>`** records the screen. The manual does not say it
  can record a single window, so it may include other apps. Avoid it.

Start with stills. Add clips of a few seconds only for changes about motion, such as
resizing, video or reconnecting. Check first that the ADE can play the format: the
installed Herdr guide documents an image element for SVG, PNG, JPEG and similar
formats, and no video element was found in it. Images are loaded from Herdr's own
configuration folder, so captures may have to be copied or linked there.

## Disruption

| Action | Takes focus | Works with the Mac locked |
| --- | --- | --- |
| `test-blood unit`, `make check` | No; described as headless | Should **[inferred]** |
| `test-blood-proof` | No, but shows two small windows briefly | Needs a logged-in desktop; locked is untested |
| `test-blood e2e` | **Yes** | Runs in part; reports skips and exits 3 |
| The Lab | **Yes**, when its launcher appears | Untested |
| `dev-blood`, `try-blood` | **Yes**, at start and when opening apps | Untested |
| Swabbie desktop scenarios | **Yes**; drives the real interface | Assume no |
| Method A, app already running | No **[tested in a stand-alone program]** | Likely; untested |
| Methods B and C, app already running | Not expected; untested | Untested; no Apple statement found |

Evidence for the focus entries **[code]**:

- `scripts/test-blood:4-5` says the suite "shows windows and takes focus briefly".
- Showing the launcher activates the app (`src/client/launcher.blood:249-258`).
- A new remote window activates the app if it arrives within 10 seconds of being
  asked for, or if the app is already in front (`src/client/viewer.blood:58-83`,
  `:220-231`).
- With the screen locked or another app in front, key-window checks are skipped
  (`src/smoke/sessions.blood:879-885`, `src/smoke/viewer.blood:225-236`). Using the
  Mac during a run can therefore turn a pass into an incomplete result.

So even with method A, *launching* a build to photograph it takes focus today. A
quiet capture mode needs two additions: save a picture, and open windows without
activating the app. `order_front` without activation already exists for reconnecting
windows (`src/client/viewer.blood:225`).

## Recommendation

1. Wrap each suite so that its output, exit status, commit and dirty state are saved.
   Treat exit 3 as incomplete, never as a pass.
2. Add a development-only snapshot hook to the client, with a no-activate option.
3. Call it at named steps in the Lab and the Docker guest run.
4. Keep ScreenCaptureKit as an optional second method for faults in the title bar,
   shadow, scaling or window order. Give the permission to one stably signed app.
5. Fix Swabbie's `agent-ui` references before relying on its catalogue scenario.

## Still to test

- The snapshot calls on real omsubsys windows, including covered, minimised and
  locked, and from a process without Screen Recording permission.
- One-window ScreenCaptureKit capture on macOS 27: covered, minimised, on another
  Space, locked, and with the display asleep.
- Which app macOS holds responsible when an agent in the ADE runs a capture helper,
  and how often it asks again.
- Running `main` and a change at the same time.
- Recording size and processor cost for a real remote window.
- How long a full capture takes, including both builds. Nothing here was timed
  except PNG encoding.
