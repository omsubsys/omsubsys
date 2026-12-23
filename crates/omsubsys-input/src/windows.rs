//! Win32 keyboard layout, modifier state and window message adapters.
//!
//! During IME composition, suppress individual keystrokes. Send committed text
//! through [`crate::InputEngine::text_input`].

use crate::engine::{InputEngine, InputResult};
use crate::keys::{
    ModifierState, compose_dead, dead_char_from_vk_to_char, dead_spacing, normalize_dead,
};
use crate::layout::{KeyboardLayout, RawTranslation};
use crate::state::KeyEvent;
use std::cell::Cell;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::Ime::{
    GCS_COMPSTR, ImmGetCompositionStringW, ImmGetContext, ImmGetOpenStatus, ImmReleaseContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, HKL, MAPVK_VK_TO_VSC, MapVirtualKeyExW, ToUnicodeEx,
    VK_CAPITAL, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NUMLOCK,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};

/// `ToUnicodeEx` flag bit 2: do not change keyboard state (Windows 10 1607+).
///
/// Using this flag prevents `ToUnicodeEx` from mutating the kernel/shared
/// dead-key buffer. `Win32Layout` tracks the pending dead key explicitly in
/// `pending_dead` instead, so windows, tests and other processes cannot leak
/// dead state into later translations.
const TO_UNICODE_NO_STATE_CHANGE: u32 = 0x04;

/// Windows keyboard layout backed by an `HKL` and `ToUnicodeEx`.
#[derive(Clone, Debug)]
pub struct Win32Layout {
    hkl: HKL,
    /// Explicit pending dead-key spacing accent (for example `´` or `^`).
    pending_dead: Cell<Option<char>>,
}

impl Win32Layout {
    /// Uses the calling thread's active keyboard layout.
    ///
    /// # Safety
    /// Calls Win32 `GetKeyboardLayout`; must be called on a thread with a
    /// normal Windows message queue context.
    pub fn active() -> Self {
        // SAFETY: GetKeyboardLayout(0) queries the current thread's layout.
        let hkl = unsafe { GetKeyboardLayout(0) };
        Self::from_hkl(hkl)
    }

    /// Wraps an `HKL` received from `WM_INPUTLANGCHANGE` or `GetKeyboardLayout`.
    pub fn from_hkl(hkl: HKL) -> Self {
        Self {
            hkl,
            pending_dead: Cell::new(None),
        }
    }

    pub const fn hkl(&self) -> HKL {
        self.hkl
    }

    /// Pending dead-key spacing accent owned by this adapter, if any.
    pub fn pending_dead(&self) -> Option<char> {
        self.pending_dead.get()
    }
}

/// Builds the 256-byte keyboard state array `ToUnicodeEx` consumes.
fn layout_keyboard_state(modifiers: ModifierState) -> [u8; 256] {
    let mut state = [0u8; 256];
    let control = modifiers.control || modifiers.alt_gr;
    let alt = modifiers.alt || modifiers.alt_gr;
    if modifiers.shift {
        state[usize::from(VK_SHIFT)] = 0x80;
        state[usize::from(VK_LSHIFT)] = 0x80;
    }
    if control {
        state[usize::from(VK_CONTROL)] = 0x80;
        state[usize::from(VK_LCONTROL)] = 0x80;
    }
    if alt {
        state[usize::from(VK_MENU)] = 0x80;
        if modifiers.alt_gr {
            state[usize::from(VK_RMENU)] = 0x80;
        } else {
            state[usize::from(VK_LMENU)] = 0x80;
        }
    }
    if modifiers.caps_lock {
        state[usize::from(VK_CAPITAL)] = 0x01;
    }
    if modifiers.num_lock {
        state[usize::from(VK_NUMLOCK)] = 0x01;
    }
    state
}

impl KeyboardLayout for Win32Layout {
    fn translate(&self, scancode: u16, vkey: u16, modifiers: ModifierState) -> RawTranslation {
        let state = layout_keyboard_state(modifiers);
        let scancode = if scancode == 0 {
            // SAFETY: MapVirtualKeyExW is a pure layout query for the HKL.
            unsafe { MapVirtualKeyExW(u32::from(vkey), MAPVK_VK_TO_VSC, self.hkl) as u16 }
        } else {
            scancode
        };
        let mut buffer = [0u16; 8];
        // SAFETY: `state`, `buffer` and their lengths are valid for the call;
        // `self.hkl` is an HKL owned by the OS. TO_UNICODE_NO_STATE_CHANGE
        // keeps dead keys out of the shared kernel keyboard buffer; this
        // adapter tracks the pending dead accent itself.
        let written = unsafe {
            ToUnicodeEx(
                u32::from(vkey),
                u32::from(scancode),
                state.as_ptr(),
                buffer.as_mut_ptr(),
                buffer.len() as i32,
                TO_UNICODE_NO_STATE_CHANGE,
                self.hkl,
            )
        };
        if written > 0 {
            let len = usize::try_from(written).unwrap_or(0).min(buffer.len());
            let text = String::from_utf16_lossy(&buffer[..len]);
            if let Some(dead) = self.pending_dead.take() {
                let mut chars = text.chars();
                if let Some(first) = chars.next() {
                    let mut composed = String::new();
                    if let Some(combined) = compose_dead(dead, first) {
                        composed.push(combined);
                    } else {
                        composed.push(dead_spacing(dead));
                        composed.push(first);
                    }
                    composed.extend(chars);
                    RawTranslation::Text(composed)
                } else {
                    RawTranslation::Text(dead_spacing(dead).to_string())
                }
            } else {
                RawTranslation::Text(text)
            }
        } else if written < 0 {
            // ToUnicodeEx writes the spacing version of the dead accent into
            // `buffer` when possible; fall back to MapVirtualKeyExW for
            // layouts that leave the buffer empty.
            let dead = buffer
                .iter()
                .copied()
                .find(|unit| *unit != 0)
                .and_then(|unit| char::from_u32(u32::from(unit)))
                .or_else(|| {
                    // SAFETY: MapVirtualKeyExW is a pure layout query.
                    let mapped = unsafe {
                        MapVirtualKeyExW(
                            u32::from(vkey),
                            windows_sys::Win32::UI::Input::KeyboardAndMouse::MAPVK_VK_TO_CHAR,
                            self.hkl,
                        )
                    };
                    dead_char_from_vk_to_char(mapped)
                })
                .map(normalize_dead);
            self.pending_dead.set(dead);
            if dead.is_some() {
                RawTranslation::DeadLayout
            } else {
                RawTranslation::None
            }
        } else {
            // No translation: clear any pending dead accent so a dead key
            // followed by a non-character key cannot leak into a later key.
            self.pending_dead.set(None);
            RawTranslation::None
        }
    }

    fn clear_dead_key(&self) {
        self.pending_dead.set(None);
    }
}

/// Snapshot of Windows modifier state from the calling thread's message queue.
///
/// Right Alt combined with Ctrl is treated as AltGr so its synthetic Ctrl/Alt
/// are not forwarded as guest shortcuts; a bare right Alt stays Alt.
pub fn windows_modifier_state() -> ModifierState {
    // SAFETY: GetKeyState only reads thread keyboard state for the virtual key.
    unsafe {
        let down = |key: u16| GetKeyState(i32::from(key)) < 0;
        let toggled = |key: u16| GetKeyState(i32::from(key)) & 1 != 0;
        let right_alt = down(VK_RMENU);
        let control = down(VK_CONTROL) || down(VK_LCONTROL);
        let alt = down(VK_MENU) || down(VK_LMENU) || right_alt;
        ModifierState {
            shift: down(VK_SHIFT) || down(VK_LSHIFT) || down(VK_RSHIFT),
            control,
            alt,
            alt_gr: right_alt && control,
            meta: down(VK_LWIN) || down(VK_RWIN),
            caps_lock: toggled(VK_CAPITAL),
            num_lock: toggled(VK_NUMLOCK),
        }
    }
}

/// Maps one viewer key message through the active Windows layout and emits
/// bridge input into `engine`.
///
/// The viewer passes the message virtual key, scancode (`(lparam >> 16) & 0xff`)
/// and extended flag (`lparam & (1 << 24) != 0`) for `WM_KEYDOWN`,
/// `WM_KEYUP`, `WM_SYSKEYDOWN` and `WM_SYSKEYUP`. Host auto-repeat messages
/// are deduplicated by the engine's held-key tracker.
pub fn map_windows_key_event(
    engine: &mut InputEngine<Win32Layout>,
    vkey: u16,
    scancode: u16,
    extended: bool,
    pressed: bool,
) -> InputResult {
    let event = KeyEvent::new(vkey, scancode, extended);
    let modifier_result = engine.set_modifiers(windows_modifier_state());
    if pressed {
        modifier_result?;
        return engine.key_down(event);
    }
    // Always attempt the release even when the modifier snapshot update failed
    // (for example due to queue overflow), so a held key cannot stick merely
    // because the modifier batch was rejected. The modifier error still takes
    // precedence in the return value.
    let release_result = engine.key_up(event);
    match (modifier_result, release_result) {
        (Err(error), _) => Err(error),
        (Ok(()), result) => result,
    }
}

/// IME state for a viewer window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImeStatus {
    /// An input context is open for the window (`ImmGetOpenStatus`).
    pub open: bool,
    /// A non-empty composition string exists (`GCS_COMPSTR`).
    pub composing: bool,
}

/// Detects IME composition on `hwnd` for the viewer's IME suppression path.
///
/// Full composition is unsupported: while `composing` is true the viewer calls
/// `InputEngine::set_ime_composing(true)` and does not send key presses. It
/// clears the flag and commits `GCS_RESULTSTR` text through
/// `InputEngine::text_input` when composition ends.
///
/// # Safety
/// `hwnd` must be a live window handle owned by the calling UI thread.
pub unsafe fn detect_ime_state(hwnd: HWND) -> ImeStatus {
    // SAFETY: All IMM calls use the window's input context and release it
    // before returning; NULL contexts (no IME) are handled explicitly.
    unsafe {
        let context = ImmGetContext(hwnd);
        if context.is_null() {
            return ImeStatus::default();
        }
        let open = ImmGetOpenStatus(context) != 0;
        let composition_bytes =
            ImmGetCompositionStringW(context, GCS_COMPSTR, std::ptr::null_mut(), 0);
        let _ = ImmReleaseContext(hwnd, context);
        ImeStatus {
            open,
            composing: composition_bytes > 0,
        }
    }
}

/// Convenience wrapper around `InputEngine::text_input` for IME result text
/// or `WM_CHAR` output.
pub fn map_windows_text(engine: &mut InputEngine<Win32Layout>, text: &str) -> InputResult {
    engine.text_input(text)
}

/// Extracts the virtual key from a Windows keyboard message.
pub const fn windows_vkey(wparam: usize) -> u16 {
    wparam as u16
}
