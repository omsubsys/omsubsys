//! Windows keyboard, pointer and held-input mapping for omsubsys viewers.
//!
//! The crate is a platform-neutral input engine with injectable layout and
//! geometry seams. Host tests exercise the full mapping matrix with US, UK,
//! German and French layout fixtures and the viewer's aspect-fit geometry.
//! Windows-only modules add the `ToUnicodeEx` layout adapter, modifier-state
//! snapshot, IME detection and `WndProc` message hooks.
//!
//! The bridge protocol accepts level-zero X11 keysyms with explicit modifier
//! key presses, core pointer buttons 1 through 5 (4/5 are vertical wheel) and
//! `ReleaseAll`. Printable characters are translated from the active Windows
//! layout into a US level-zero base keysym plus explicit `Shift_L`; characters
//! outside ASCII printable and horizontal wheel/side buttons are reported as
//! unsupported instead of being sent incorrectly.

pub mod engine;
pub mod keys;
pub mod layout;
pub mod pointer;
pub mod queue;
pub mod state;

#[cfg(windows)]
pub mod windows;

pub use engine::{InputEngine, InputResult, UnsupportedInput};
pub use keys::{
    GuestModifiers, KeyStroke, ModifierState, char_to_stroke, compose_dead, keysyms,
    modifier_keysym, vk,
};
pub use layout::{FixtureInputEngine, KeyOutput, KeyboardLayout, LayoutFixture, RawTranslation};
pub use pointer::{
    MAX_WHEEL_NOTCHES_PER_EVENT, PixelPoint, PixelSize, PointerButton, PointerMapper, ViewMetrics,
    WHEEL_DELTA,
};
pub use queue::{DEFAULT_QUEUE_CAPACITY, InputQueue};
pub use state::{HeldKey, InputState, KeyEvent};

#[cfg(windows)]
pub use windows::{
    ImeStatus, Win32Layout, detect_ime_state, map_windows_key_event, map_windows_text,
    windows_modifier_state, windows_vkey,
};

/// Decodes `WM_KEY*`/`WM_SYSKEY*` `lparam` into a platform-neutral key event.
pub const fn key_event_from_lparam(vkey: u16, lparam: isize) -> KeyEvent {
    let scancode = ((lparam >> 16) & 0xff) as u16;
    let extended = (lparam & (1 << 24)) != 0;
    KeyEvent::new(vkey, scancode, extended)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lparam_decodes_scancode_and_extended_flag() {
        let lparam = (0x2a << 16) | (1 << 24) | 1;
        assert_eq!(
            key_event_from_lparam(0x21, lparam),
            KeyEvent::new(0x21, 0x2a, true)
        );
        assert_eq!(
            key_event_from_lparam(0x41, 0x1e << 16),
            KeyEvent::new(0x41, 0x1e, false)
        );
    }
}
