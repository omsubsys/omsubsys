//! Maps host keyboard and pointer input to x11-bridge events.
//!
//! The bridge takes level-zero X11 keysyms and separate modifier events. The
//! engine maps printable ASCII to US base keysyms with explicit Shift and
//! supports core mouse buttons and vertical wheel events.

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
