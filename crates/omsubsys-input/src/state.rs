//! Held-input and lifecycle state for the Windows input engine.

use crate::keys::{GuestModifiers, ModifierState, keysyms};
use x11_bridge_protocol::messages::Input;

/// Platform-neutral Windows key event fields from `WM_KEY*`/`WM_SYSKEY*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyEvent {
    pub vkey: u16,
    pub scancode: u16,
    pub extended: bool,
}

impl KeyEvent {
    pub const fn new(vkey: u16, scancode: u16, extended: bool) -> Self {
        Self {
            vkey,
            scancode,
            extended,
        }
    }
}

/// A host key currently held by the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldKey {
    pub physical: KeyEvent,
    /// Guest keysym emitted for this physical key, or zero when the key was
    /// consumed without a guest press (dead key, suppressed duplicate or
    /// multi-character tap).
    pub keysym: u32,
    /// True when the guest received a press for `keysym` and needs a release.
    pub emitted: bool,
    /// Shift requirement of a printable character key while it is held.
    pub char_shift: Option<bool>,
    /// True for named navigation/function/keypad keys whose Shift state
    /// follows host Shift rather than an inherited synthetic character Shift.
    pub uses_host_shift: bool,
}

impl HeldKey {
    pub(crate) const fn suppressed(physical: KeyEvent) -> Self {
        Self {
            physical,
            keysym: 0,
            emitted: false,
            char_shift: None,
            uses_host_shift: false,
        }
    }
}

/// Tracks focus/visibility lifecycle and all input held on the guest side.
#[derive(Clone, Debug, Default)]
pub struct InputState {
    pub(crate) focused: bool,
    pub(crate) visible: bool,
    pub(crate) detached: bool,
    pub(crate) faulted: bool,
    pub(crate) ime_composing: bool,
    pub(crate) modifiers: ModifierState,
    pub(crate) guest_modifiers: GuestModifiers,
    pub(crate) pending_dead: Option<char>,
    /// True when the layout owns pending dead-key composition state
    /// (`RawTranslation::DeadLayout`).
    pub(crate) layout_dead: bool,
    pub(crate) held_keys: Vec<HeldKey>,
    pub(crate) held_buttons: Vec<u8>,
}

impl InputState {
    pub fn new() -> Self {
        Self {
            visible: true,
            ..Self::default()
        }
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn detached(&self) -> bool {
        self.detached
    }

    pub fn faulted(&self) -> bool {
        self.faulted
    }

    pub fn ime_composing(&self) -> bool {
        self.ime_composing
    }

    pub fn modifiers(&self) -> ModifierState {
        self.modifiers
    }

    pub fn guest_modifiers(&self) -> GuestModifiers {
        self.guest_modifiers
    }

    pub fn pending_dead(&self) -> Option<char> {
        self.pending_dead
    }

    /// True when the active layout owns a pending dead-key composition.
    pub fn layout_dead_pending(&self) -> bool {
        self.layout_dead
    }

    pub fn held_keys(&self) -> &[HeldKey] {
        &self.held_keys
    }

    pub fn held_buttons(&self) -> &[u8] {
        &self.held_buttons
    }

    pub fn has_held_input(&self) -> bool {
        !self.held_keys.is_empty() || !self.held_buttons.is_empty() || self.guest_modifiers.any()
    }

    /// Builds the synthetic release-all sequence in safe order: held buttons
    /// in reverse press order, held keys in reverse press order (so modifiers
    /// are released after keys), explicit held modifiers in reverse canonical
    /// order, then the protocol `ReleaseAll` safety net. Clears all held state.
    pub(crate) fn release_events(&mut self) -> Vec<Input> {
        let mut events = Vec::new();
        for button in self.held_buttons.iter().rev().copied() {
            events.push(Input::Button {
                button,
                pressed: false,
            });
        }
        for key in self.held_keys.iter().rev() {
            if key.emitted && key.keysym != 0 {
                events.push(Input::Key {
                    keysym: key.keysym,
                    pressed: false,
                });
            }
        }
        let guest = self.guest_modifiers;
        if guest.meta {
            events.push(Input::Key {
                keysym: keysyms::SUPER_L,
                pressed: false,
            });
        }
        if guest.alt {
            events.push(Input::Key {
                keysym: keysyms::ALT_L,
                pressed: false,
            });
        }
        if guest.control {
            events.push(Input::Key {
                keysym: keysyms::CONTROL_L,
                pressed: false,
            });
        }
        if guest.shift {
            events.push(Input::Key {
                keysym: keysyms::SHIFT_L,
                pressed: false,
            });
        }
        events.push(Input::ReleaseAll);
        self.held_keys.clear();
        self.held_buttons.clear();
        self.guest_modifiers = GuestModifiers::default();
        self.pending_dead = None;
        self.layout_dead = false;
        self.modifiers = ModifierState::default();
        events
    }
}

impl GuestModifiers {
    pub fn any(self) -> bool {
        self.shift || self.control || self.alt || self.meta
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_events_are_ordered_and_clear_state() {
        let mut state = InputState::new();
        state.guest_modifiers = GuestModifiers {
            shift: true,
            control: true,
            alt: true,
            meta: true,
        };
        state.held_buttons = vec![1, 3];
        state.held_keys = vec![
            HeldKey {
                physical: KeyEvent::new(0x21, 0x49, true),
                keysym: 0xff55,
                emitted: true,
                char_shift: None,
                uses_host_shift: true,
            },
            HeldKey {
                physical: KeyEvent::new(0x41, 0x1e, false),
                keysym: u32::from('a'),
                emitted: true,
                char_shift: Some(false),
                uses_host_shift: false,
            },
            HeldKey::suppressed(KeyEvent::new(0x42, 0x30, false)),
        ];
        let events = state.release_events();
        assert_eq!(
            events,
            vec![
                Input::Button {
                    button: 3,
                    pressed: false
                },
                Input::Button {
                    button: 1,
                    pressed: false
                },
                Input::Key {
                    keysym: u32::from('a'),
                    pressed: false
                },
                Input::Key {
                    keysym: 0xff55,
                    pressed: false
                },
                Input::Key {
                    keysym: keysyms::SUPER_L,
                    pressed: false
                },
                Input::Key {
                    keysym: keysyms::ALT_L,
                    pressed: false
                },
                Input::Key {
                    keysym: keysyms::CONTROL_L,
                    pressed: false
                },
                Input::Key {
                    keysym: keysyms::SHIFT_L,
                    pressed: false
                },
                Input::ReleaseAll,
            ]
        );
        assert!(!state.has_held_input());
        assert!(state.held_keys().is_empty());
        assert!(state.held_buttons().is_empty());
        assert_eq!(state.guest_modifiers(), GuestModifiers::default());
    }
}
