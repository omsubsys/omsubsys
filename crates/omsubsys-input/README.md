# omsubsys-input

Windows keyboard, pointer and held-input mapping for omsubsys viewer windows
(OMS-12). The crate is a platform-neutral input engine with injectable layout
and geometry seams. Windows-only code adds the `ToUnicodeEx` layout adapter,
modifier snapshot, IME detection and message-helper APIs intended for a viewer
`WndProc`. The native viewer host (`omsubsys-viewer`) is unchanged and this
crate ships no window procedure wiring; OMS-11/13 wire these helpers into the
viewer and stream backend.

## Architecture

| Path | Responsibility |
| --- | --- |
| `src/keys.rs` | Windows `vk::*` constants, X11 `keysyms::*`, navigation/function/keypad/modifier mapping (`keysym_for_vkey`, `modifier_keysym`), printable character normalisation (`char_to_stroke`), `ModifierState`/`GuestModifiers`, dead-key compose table. |
| `src/layout.rs` | `KeyboardLayout` seam (`RawTranslation`, `clear_dead_key`), deterministic `LayoutFixture` tables for US, UK, German (QWERTZ) and French (AZERTY) matched by both virtual key and scancode, and `FixtureInputEngine`. |
| `src/pointer.rs` | `PointerMapper` built on `omsubsys_viewer::geometry::{ViewMetrics, aspect_fit, map_dest_to_source}`, `PointerButton`, wheel constants, aspect-fit/letterbox/clamp mapping. |
| `src/queue.rs` | Bounded ordered `InputQueue`: removes tail motion coalescing, one pending motion slot, atomic key/button/wheel batches, priority synthetic releases, overflow latch. |
| `src/state.rs` | `InputState`/`HeldKey`/`KeyEvent` tracker for focus, visibility, detach/fault/IME flags, explicit guest modifiers, held keys/buttons, fixture/layout pending dead state and ordered synthetic release batches. Re-exports `KeyEvent`. |
| `src/engine.rs` | `InputEngine<L>`: key down/up, rollover Shift stack, modifier diffing, dead-key clearing, IME suppression, committed text, pointer motion/buttons/wheel, focus/visibility/detach/protocol-error transitions, queue drain/reset. |
| `src/windows.rs` | `#[cfg(windows)]`: `Win32Layout` (`GetKeyboardLayout`, state-preserving `ToUnicodeEx` flag `0x04`, explicit pending dead-key tracking), `windows_modifier_state` (`GetKeyState`), `map_windows_key_event`, `map_windows_text`, `detect_ime_state` (IMM `ImmGetContext`/`ImmGetOpenStatus`/`GCS_COMPSTR`). These are helper APIs; the viewer `WndProc` is still OMS-11 work. |

Relation to core keys: `omsubsys-core::keys::keysym` maps one Mac/character
string to X11 keysyms for the macOS app. This crate's `char_to_stroke`
normalises Windows layout characters to US level-zero base keysyms plus
explicit Shift, and owns layout/AltGr/dead-key/rollover state. They are
related key tables for different host layers and do not replace each other.

Bridge contract: `x11-bridge-protocol::messages::Input` has `Motion { x, y }`,
`Button { button, pressed }`, `Key { keysym, pressed }` and `ReleaseAll`. The
pinned Linux agent accepts **level-zero X11 keysyms with explicit modifier key
presses** and **core buttons 1 through 5** (4/5 are vertical wheel). It rejects
buttons 6/7 and terminates the stream. This crate therefore never sends
buttons above 5.

## Layout and mapping matrix

Fixtures are deterministic test data, not a replacement for validating the
real Windows layouts on hardware. The host suite
(`cargo test -p omsubsys-input`) runs every row on macOS. Each fixture table
defines base, Shift, AltGr and Shift+AltGr levels plus dead keys, and fixture
translation requires both the virtual key and the physical scancode to match
so dropped scancodes are caught by tests. The Windows-only fixture scenario
uses `LayoutFixture` for deterministic text; real `Win32Layout` layout
translation still needs Windows runtime validation (only a Win32 space smoke
scenario is included in the fixture harness).

| Layout fixture | Key/physical example | Host output | Bridge input (keysym as decimal/char) |
| --- | --- | --- | --- |
| US QWERTY | `a` | `a` | `Key 97` down/up |
| US QWERTY | `Shift+A` | `A` | `Shift_L` down, `Key 97` down/up, `Shift_L` up |
| US QWERTY | `Shift+1` | `!` | `Shift_L` down, `Key 49` ('1') down/up, `Shift_L` up |
| US QWERTY | `CapsLock` + `a` | `A` | Caps Lock is not sent as a lock toggle; transient `Shift_L` tap + `Key 97` |
| US QWERTY | `CapsLock` + `Shift+a` | `a` | `Shift_L` released for the key, restored while host Shift stays held |
| US QWERTY | `Ctrl+C` | shortcut | `Control_L` down, `Key 99` down/up, `Control_L` up |
| US QWERTY | `Ctrl+Alt+T` | shortcut (not AltGr) | `Control_L` down, `Alt_L` down, `Key 116` down/up, releases |
| US QWERTY | `Meta+Shift+Z` | shortcut | `Shift_L` down, `Super_L` down, `Key 122` down/up |
| UK | `Shift+'` (VK_OEM_7) | `@` | `Shift_L` down, `Key 50` ('2') down/up, `Shift_L` up |
| UK | `Shift+2` | `"` | `Shift_L` down, `Key 39` (apostrophe) down/up, `Shift_L` up |
| UK | unshifted `#` (VK_OEM_5) | `#` | transient `Shift_L` tap + `Key 51` ('3') |
| UK | `Shift+`` (VK_OEM_3) | `¬` | unsupported `Character('¬')`, nothing sent |
| German QWERTZ | `VK_Z` at scancode 0x15 (US `y` position) | `z` | `Key 122` — characters differ from US scancodes |
| German QWERTZ | `Shift+7` | `/` | `/` is unshifted on US: `Shift_L` up, `Key 47` down/up, `Shift_L` down restore |
| German QWERTZ | `AltGr+8` | `[` | synthetic Ctrl/Alt suppressed; `Key 91` down/up |
| German QWERTZ | `AltGr+7` | `{` | transient `Shift_L` + `Key 91` ('[') |
| German QWERTZ | dead acute then `e` | `é` | composed char unsupported `Character('é')`, neither sent |
| German QWERTZ | dead acute then `b` (invalid pair) | `´b` | whole key rejected atomically (`Character('´')`), nothing partially sent |
| French AZERTY | `VK_A` at scancode 0x10 (US `q` position) | `a` | `Key 97` |
| French AZERTY | unshifted `VK_1` | `&` | `Shift_L` down, `Key 55` ('7') down/up, `Shift_L` up |
| French AZERTY | `Shift+VK_1` | `1` | `Shift_L` up, `Key 49` down/up, `Shift_L` down restore |
| French AZERTY | unshifted `VK_2` | `é` | unsupported `Character('é')`, nothing sent |
| French AZERTY | unshifted `VK_3` | `"` | `Shift_L` down, apostrophe `Key 39` down/up, `Shift_L` up |
| French AZERTY | dead circumflex then `e` | `ê` | unsupported `Character('ê')`, nothing sent |
| Layout switch | same scancode 0x10 | AZERTY `a` → US `q` | `set_layout(...)` replaces the active fixture/layout |

Printable characters are normalised by **character**, not by host scancode:
the engine maps ASCII printable `0x20..=0x7e` to the US level-zero base keysym
and an explicit Shift requirement. This is why UK/French/German characters
whose US scancode differs still type correctly. Characters outside ASCII
printable (accents, `£`, `€`, CJK, dead spacing accents) cannot be represented
by the pinned agent's level-zero contract and are reported as
`UnsupportedInput::Character` instead of being sent incorrectly.

### Non-character keys

`keysym_for_vkey(vkey, extended)` maps:

- Editing/navigation: BackSpace `0xff08`, Tab `0xff09`, Return `0xff0d`,
  KP_Enter (extended Return) `0xff8d`, Escape `0xff1b`, Insert `0xff63`,
  Delete `0xffff`, Home `0xff50`, End `0xff57`, Page_Up `0xff55`,
  Page_Down `0xff56`, Left/Up/Right/Down `0xff51..0xff54`, Clear, Select,
  Print/Snapshot, Execute, Help, Menu (`VK_APPS`).
- Function: F1..F24 = `0xffbe..0xffd5`.
- Keypad: KP_0..KP_9 `0xffb0..0xffb9`, KP_Multiply `0xffaa`, KP_Add
  `0xffab`, KP_Separator `0xffac`, KP_Subtract `0xffad`, KP_Decimal `0xffae`,
  KP_Divide `0xffaf`.
- Modifier keys are owned by `ModifierState`/`set_modifiers` and emitted as
  explicit `Shift_L` `0xffe1`, `Control_L` `0xffe3`, `Alt_L` `0xffe9`,
  `Super_L` `0xffeb` presses/releases. Caps Lock and Num Lock are tracked as
  lock state for layout translation/keypad mapping, not forwarded as guest
  lock toggles; Caps Lock case is normalised into Shift. `modifier_keysym`
  exposes the left/right keysyms for callers that need the table.
- AltGr (`right Alt + Ctrl`, supplied as `ModifierState.alt_gr` by
  `windows_modifier_state`) is consumed by layout translation. Its synthetic
  Ctrl/Alt are never sent as guest modifiers; the resulting character is
  normalised to a base keysym and any required Shift tap.
- Host auto-repeat `WM_KEYDOWN` messages are ignored while the physical key is
  held (`InputState::held_keys`); duplicate key-downs and duplicate key-ups are
  ignored. X11 auto-repeat handles held keys on the guest side.

## Pointer mapping, buttons and wheel

`InputEngine::set_view(frame, ViewMetrics)` installs the current frame size and
physical client metrics. Mapping reuses the viewer's centered aspect-fit math:

- Motion/button presses inside the fitted frame use
  `ViewMetrics::pointer_to_frame` and land on the exact guest pixel shown by
  the renderer.
- Motion in letterbox/pillarbox margins without a held button is ignored.
- While a pointer button is held (drag), motion and release use `map_clamped`
  to the fitted destination edge so drags continue to the frame border and
  still release.
- A press before any motion queues `Motion` immediately before `Button`;
  identical consecutive positions are not re-sent.
- `PointerButton::Left/Middle/Right` map to X11 buttons 1/2/3. Windows side
  buttons `X1`/`X2` map to `UnsupportedInput::PointerButton` (no bridge-safe
  core number; sending 6/7 would break the pinned agent).
- Vertical wheel uses `WHEEL_DELTA = 120` units accumulated per axis:
  positive (away from user) emits X11 button 4 press/release pairs, negative
  emits button 5 pairs. Each event caps at `MAX_WHEEL_NOTCHES_PER_EVENT = 10`
  notches and discards excess to avoid flooding.
- Horizontal wheel (`delta_x != 0`) returns `UnsupportedInput::HorizontalWheel`
  and sends nothing, because the pinned agent accepts only core buttons 1–5.
- `PointerButton::from_windows_message` and `from_windows_xbutton` help the
  viewer decode `WM_*BUTTON*` messages.

## Queue, coalescing and overflow policy

`InputQueue` defaults to `DEFAULT_QUEUE_CAPACITY = 512` ordered events:

- Consecutive `Motion` coalesces into the queue tail. If the queue is full of
  ordered events, the latest motion waits in one pending slot and drains at the
  tail (or immediately before a subsequent accepted batch).
- Key, button and wheel batches are pushed atomically and never coalesced with
  or dropped by motion. Wheel notches and button press/release pairs stay
  ordered.
- If a host batch would exceed capacity, the batch is rejected with
  `QueueOverflow`; the engine synthesizes a high-priority release batch for all
  held input, appends it even past the soft capacity (ordered after already
  queued events), and latches overflow. Further input is rejected until
  `drain()` clears the latch; nothing queued is dropped.
- `drain()`/`drain_into()` return events in sending order and clear overflow.

## Held input and lifecycle release

`InputState` tracks focused, visible, detached, faulted, IME-composing flags,
host/guest modifiers, held keys and held buttons. Input is ignored while
unfocused, hidden, detached, faulted or overflowed; engines start unfocused and
the viewer must call `focus_gained()` on `WM_SETFOCUS`.

On **focus loss**, **window hide**, **detach** and **protocol error** the engine
appends synthetic release events and clears all held state, dead state and
pending motion:

1. held buttons in reverse press order;
2. held keys in reverse press order (modifiers pressed before keys are
   therefore released after keys);
3. explicit guest modifiers in reverse canonical order: `Super_L`, `Alt_L`,
   `Control_L`, `Shift_L`;
4. `Input::ReleaseAll` as the protocol safety net.

Transitions are idempotent (a repeated focus loss or detach emits nothing).
`window_shown()` and `focus_gained()` resume input after hide/focus loss;
`detach()` is terminal and `protocol_error()` blocks input until
`reset()`, which clears layout dead-key state, drops the installed
`PointerMapper` view (call `set_view` again) and returns a fresh unfocused,
visible engine for a new connection. Caps Lock / layout changes should call
`set_modifiers` again after focus gain because host modifier state is reset on
release. `set_modifiers` commits its host/guest modifier state only after the
event batch is queued, so an overflow release batch describes the previously
held modifier state. On overflow, no newly requested modifier is committed.

## Dead-key handling

- Fixture layouts return `RawTranslation::Dead(accent)`; the engine stores the
  pending accent and composes the next character through the shared Latin-1
  table (for example `´` + `e` -> `é`, invalid `´` + `b` -> `´b`, `´` + space
  -> spacing `´`). Composed non-ASCII text is reported as
  `UnsupportedInput::Character` and never sent.
- Compose-table limitation: the shared table covers only common Latin-1
  combinations for acute, grave, circumflex, diaeresis, tilde, cedilla and ring
  accents listed in `keys.rs` (`compose_dead`). It is not a full Unicode
  normalization or layout database; other dead-key/Unicode combinations fall
  back to spacing accent + base and are rejected atomically if any resulting
  character is outside ASCII printable. They are never sent as wrong plain
  ASCII.
- `Win32Layout` calls `ToUnicodeEx` with flag bit 2 (`0x04`, keyboard state is
  not changed; Windows 10 1607+) so the shared kernel dead-key buffer is never
  mutated and cannot leak across windows, tests or processes. It tracks the
  pending dead accent explicitly in `Win32Layout.pending_dead` (spacing accent
  read from the `ToUnicodeEx` buffer with a `MapVirtualKeyExW` fallback),
  returns `RawTranslation::DeadLayout`, and composes the next character key
  itself through the same compose table (`´` + `e` -> `é`, invalid pair ->
  spacing accent + base, space -> spacing accent).
- `RawTranslation::DeadLayout` tells the engine the layout owns pending dead
  state. The next character translation that returns `Text` yields the final
  composed text and clears the engine's layout-dead flag.
- Pending dead state survives **Shift and Caps Lock only** changes: Shift
  press/release/Caps Lock key events and `set_modifiers` changes that alter
  only `shift`/`caps_lock` keep pending dead state so the next character
  translation sees the updated case/modifiers. For example German dead acute +
  Shift down + `E` composes `É` (reported unsupported, no plain `e` sent);
  dead acute + Caps Lock + `E` likewise composes `É`; releasing Shift still
  leaves the dead key pending. `Win32Layout` composes the next key using the
  shifted keyboard state and the same compose table.
- Deterministic clearing: non-character keys (navigation, function, keypad,
  and Ctrl/Alt/AltGr/Meta/Super/NumLock/Scroll lock modifiers and locks),
  any `set_modifiers` change touching Ctrl/Alt/AltGr/Meta/Super/NumLock, a
  shortcut key translation, an unknown/untranslatable key
  (`RawTranslation::None`), IME activation, `text_input`, `set_layout`, focus
  loss, window hide, detach, protocol error, queue overflow and `reset()` call
  `KeyboardLayout::clear_dead_key` and clear engine pending dead state.
  Shortcut translation ignores Caps Lock (`without_shortcuts` clears
  `caps_lock`) so `Ctrl+A` with Caps Lock on sends `Control_L + a`, not
  `Control_L + Shift_L + a`; explicit host Shift is retained for Ctrl+Shift+A.
  Dead acute + Ctrl+C cancels pending dead whether Ctrl changed or was already
  held, and sends normal Ctrl+C.
- Shift rollover tracks named navigation/function/keypad keys in the same held
  stack (they use host Shift rather than a stale synthetic character Shift).
  Caps Lock `a` held while holding Left then Right and releasing Left emits no
  Shift down while Right is held, and restores Shift only after Right releases.
- Stateful `RawTranslation::DeadLayout` layouts are covered by host tests with
  a custom layout tracking `clear_dead_key` calls; clearing is tested for
  navigation, Shift/CapsLock preservation, Ctrl/modifier/lock clearing,
  space/invalid pair/next char/unknown, focus loss, hide, detach, protocol
  error, reset, IME, committed text, layout replacement and queue overflow.
- The Windows `MapVirtualKeyExW` dead-accent fallback rejects `0`/invalid
  mappings in a host-tested helper (`dead_char_from_vk_to_char`) instead of
  storing NUL in pending dead state.

## IME limitation

Full IME composition is **not supported**. `detect_ime_state(hwnd)` opens the
window's IMM context and reports `ImeStatus { open, composing }` where
`composing` is true when `GCS_COMPSTR` is non-empty. The viewer should call
`engine.set_ime_composing(true)` while a composition is active; `key_down` and
`text_input` then return `UnsupportedInput::ImeComposition` without sending
composition keys. When composition commits, clear the flag and send the final
`GCS_RESULTSTR` text through `InputEngine::text_input` (or `map_windows_text`),
which accepts ASCII printable text and rejects unsupported text atomically
instead of sending partial/wrong input. Normal Latin layout dead keys are
supported through the active layout (`ToUnicodeEx` on Windows; fixture compose
table on the host) with the deterministic clearing rules above; composed
characters outside ASCII printable are reported unsupported and never sent as
raw scancodes.

## Viewer integration notes (OMS-11 / OMS-13)

`omsubsys-viewer` was not modified and no `WndProc` hooks are implemented in
this crate. The `windows.rs` functions are helper APIs only; actual viewer
window-procedure wiring belongs to OMS-11. Recommended wiring in its `WndProc`
and backend seam:

- Store `InputEngine<Win32Layout>` per host window (UI thread only).
- `WM_SETFOCUS` -> `focus_gained()` (optionally sync `set_modifiers` from
  `windows_modifier_state()`); `WM_KILLFOCUS` -> `focus_lost()` then drain and
  send.
- `WM_SIZE` / `WM_DPICHANGED` / new frame size -> `set_view(frame_size,
  ViewMetrics::new(client_physical_size, dpi))` using the existing
  `ViewMetrics`/`Dpi` values from `omsubsys-viewer::geometry`.
- `WM_KEYDOWN` / `WM_SYSKEYDOWN` / `WM_KEYUP` / `WM_SYSKEYUP` -> decode with
  `key_event_from_lparam(wparam as u16, lparam)`, then
  `map_windows_key_event(&mut engine, vkey, scancode, extended, pressed)`.
  Shift/Ctrl/Alt/Meta snapshots come from `windows_modifier_state()` inside the
  helper.
- `WM_INPUTLANGCHANGE` -> `engine.set_layout(Win32Layout::from_hkl(wparam as HKL))`
  (or rebuild with `Win32Layout::active()`).
- `WM_MOUSEMOVE` -> `pointer_motion(client_x, client_y)`; `WM_*BUTTON*` ->
  `pointer_button(client_x, client_y, PointerButton, pressed)` (decode X1/X2
  from the high word of `wparam`); `WM_MOUSEWHEEL`/`WM_MOUSEHWHEEL` ->
  `ScreenToClient` then `pointer_wheel(x, y, delta_x, delta_y)` with deltas
  from `GET_WHEEL_DELTA_WPARAM(wparam)`. `SetCapture`/`ReleaseCapture` around
  drags keeps edge motion arriving.
- IME messages (`WM_IME_STARTCOMPOSITION`, `WM_IME_COMPOSITION`,
  `WM_IME_ENDCOMPOSITION`, `WM_IME_CHAR`) -> `detect_ime_state(hwnd)`, toggle
  `set_ime_composing`, commit `GCS_RESULTSTR` via `text_input`; do not send raw
  composition keys. Ignore ordinary `WM_CHAR` when key events are already
  translated, or route it through `text_input` only as an explicit fallback.
- After every handler call `engine.drain()` and send each `Input` through the
  OMS-11 window stream (`WindowStream::send_input` / control channel), logging
  `Err(UnsupportedInput)` rather than forcing it into the protocol.
- `TranslateMessage` caveat for OMS-11: do not call `TranslateMessage` on key
  messages already handled by `map_windows_key_event`, and do not mix its
  `WM_CHAR` output with engine key events. `TranslateMessage` also interacts
  with the Windows keyboard/dead-key buffer and would duplicate text or disturb
  the state-preserving `ToUnicodeEx` path; only route committed IME result
  strings (or an explicit fallback) through `text_input`/`map_windows_text`.
- On detach/close/protocol error -> call `detach()` or `protocol_error()`,
  drain and attempt to send the release batch (including `ReleaseAll`), then
  tear down the stream. On hide/unmap -> `window_hidden()`; on remap/show ->
  `window_shown()`.
- OMS-13 can reuse this engine's pointer geometry and release semantics for
  resize negotiation/reconnect: call `reset()` and install the new view after a
  reconnect, then `focus_gained()` on the next `WM_SETFOCUS`.

## Tests and checks

Host tests (macOS/Linux/Windows, no desktop or fixture required):

```sh
cargo test -p omsubsys-input
cargo clippy -p omsubsys-input --all-targets --locked -- -D warnings
```

Covered on the host:

- Unit tests in `keys`, `layout`, `pointer`, `queue`, `state`: every ASCII
  printable normalises, navigation/function/keypad/modifier tables, dead-key
  composition, fixture uniqueness, aspect-fit/letterbox/clamp/DPI mapping,
  queue coalescing/bounds/priority releases and release ordering.
- `tests/mapping_matrix.rs` (24 tests): the full US/UK/German/French matrix
  above including shifted chars, Caps Lock, AltGr, dead keys, layout switch,
  rollover Shift state (holding unshifted `1` while pressing `A`, Caps Lock
  `a` while pressing `1`, overlapping French `&`/`a`, character-to-navigation
  and overlapping Left/Right named-key rollover), dead-key survival across
  Shift/CapsLock changes (`dead acute + Shift + E` -> `É` rejected, Caps Lock
  composition, Shift release, Ctrl+C and non-preserving modifier clears),
  Caps Lock shortcut case, scancode matching, fixture pending dead clearing on
  navigation/non-preserving modifier/lock/space/invalid-pair/next-char/unknown/focus-loss,
  stateful `RawTranslation::DeadLayout` layouts with explicit clear tracking
  across all clear paths, shortcuts/explicit modifiers,
  navigation/function/keypad keys, duplicate key/auto-repeat handling, IME
  suppression/atomic text commit, unsupported detection, pointer
  click/drag/letterbox/wheel/sub-notch accumulation, motion coalescing around
  ordered batches, queue overflow with priority releases and uncommitted
  modifier state, reset clearing the view, and focus-loss/hide/detach/protocol-error
  release transitions. Unit tests (20) include the `MapVirtualKeyExW`
  zero/invalid fallback helper.

Windows cross-checks (compile-check the Win32 adapter and fixture tests):

```sh
cargo check -p omsubsys-input --all-targets --locked --target x86_64-pc-windows-msvc
cargo check -p omsubsys-input --all-targets --locked --target aarch64-pc-windows-msvc
cargo clippy -p omsubsys-input --all-targets --locked --target x86_64-pc-windows-msvc -- -D warnings
cargo clippy -p omsubsys-input --all-targets --locked --target aarch64-pc-windows-msvc -- -D warnings
```

### Linux input fixture integration test (Windows + Linux runtime)

`tests/windows_fixture.rs` is `#![cfg(windows)]`. It compiles on both Windows
targets; `win32_layout_adapter_is_callable` runs on plain Windows, while the
remaining five scenarios require a disposable Linux X11 fixture and skip with
a printed message when `OMSUBSYS_INPUT_FIXTURE_ADDR` is unset. **These
scenarios require Windows + a Linux fixture runtime and have not been
executed on macOS.** Four fixture scenarios drive
`InputEngine<LayoutFixture>` for deterministic typed-text/shortcut/pointer/release
checks; the fifth exercises `Win32Layout`, `map_windows_key_event` and
`windows_modifier_state` end-to-end by typing a space. Real per-layout
`Win32Layout` dead/AltGr behavior still needs Windows runtime validation.

Start the fixture on an isolated Xvfb display (never a personal desktop). The
fixture needs Python 3, Xvfb, and the X11 XTEST library (`libxtst6` on
Debian/Ubuntu, providing `libXtst.so.6`; the script loads `libXtst.so.6` via
`ctypes.util.find_library("Xtst")`/fallback):

```sh
# Debian/Ubuntu disposable container setup, if needed
apt-get update && apt-get install -y xvfb python3 libxtst6

# Linux/Xvfb side (e.g. disposable container)
Xvfb :9 -screen 0 1024x768x24 &
DISPLAY=:9 python3 crates/omsubsys-input/tests/fixtures/linux_input_fixture.py --port 45123
```

Then from Windows with TCP reachability to that port (for example an SSH local
forward to loopback):

```powershell
$env:OMSUBSYS_INPUT_FIXTURE_ADDR = "127.0.0.1:45123"
cargo test -p omsubsys-input --test windows_fixture --locked -- --nocapture
```

The fixture creates its own 320x200 X11 window at `(0, 0)` (a plain
`XCreateSimpleWindow` intended for a no-window-manager disposable Xvfb
display), focuses it, disables X11 auto-repeat for the fixture display and
injects the line-protocol commands with
XTEST/`XTestFakeKeyEvent`/`XTestFakeButtonEvent`/`XTestFakeMotionEvent`.
It reports values parsed from real X11 events plus live
`XQueryKeymap`/`XQueryPointer` state. Scenarios:

1. **Typed text** (`Hi, zoo!`) through `LayoutFixture` arrives through key
   events with explicit Shift taps and leaves no keys held.
2. **Shortcuts/modifiers** (`Ctrl+Shift+C`) show `Shift_L`, `Control_L` and
   `C` presses arriving and releasing, with three actual keys down while held.
3. **Clicks, drag, right click and wheel** produce 5 button press/release
   pairs, wheel up/down counts (buttons 4/5), drag motion at `(100, 80)`,
   pointer at `(150, 60)` and no held buttons.
4. **Focus loss** releases held modifier keys, character key and left mouse
   button via explicit releases + `ReleaseAll`; live X11 key/button counts
   return to zero.
5. **Win32 adapter space** types `" "` through `Win32Layout` and
   `map_windows_key_event`/`windows_modifier_state` and leaves no keys held.

This fixture is test plumbing and does not replace release evidence on a real
Windows interactive desktop and Linux desktop/Xvfb with the pinned
`x11-bridge-agent`.

## Not verified on macOS / follow-ups

- Real `ToUnicodeEx` output for each layout (including state-preserving dead
  composition and `Win32Layout` pending-dead clearing), AltGr/Ctrl+Alt handling
  from real `WM_KEY*` messages, `ImmGetContext`/composition detection and the
  viewer message loop wiring require Windows hardware validation. Host tests
  use layout fixtures and a stateful test layout.
- The Linux fixture scenarios require a Windows test host with TCP access to
  a disposable Xvfb fixture and still need to be run before claiming OMS-12
  fixture evidence; the fixture harness mostly drives `LayoutFixture`.
- Horizontal wheel and side mouse buttons are intentionally reported
  unsupported until the pinned bridge agent accepts more core buttons or the
  protocol adds dedicated wheel/button messages.
- Non-ASCII printable input is reported unsupported because the pinned agent
  only resolves level-zero keysyms; clipboard paste or a bridge protocol
  extension can be a follow-up for OMS-13.
- Viewer integration itself is intentionally left to OMS-11/13: actual
  `WndProc` message wiring (this crate provides helpers only), stream sending,
  capture on drags and reconnect/reset handling.
