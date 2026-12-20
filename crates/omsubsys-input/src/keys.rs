//! Windows virtual-key constants, X11 keysyms and character normalisation.
//!
//! The Linux bridge agent accepts level-zero X11 keysyms with explicit
//! modifier key presses. Printable characters are therefore normalised from
//! the active Windows keyboard layout into a US level-zero base keysym plus an
//! optional `Shift_L` requirement, independent of the host scancode.

/// X11 keysyms used by the input layer.
pub mod keysyms {
    pub const BACK_SPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const CLEAR: u32 = 0xff0b;
    pub const RETURN: u32 = 0xff0d;
    pub const PAUSE: u32 = 0xff13;
    pub const SCROLL_LOCK: u32 = 0xff14;
    pub const ESCAPE: u32 = 0xff1b;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const SELECT: u32 = 0xff60;
    pub const PRINT: u32 = 0xff61;
    pub const EXECUTE: u32 = 0xff62;
    pub const INSERT: u32 = 0xff63;
    pub const MENU: u32 = 0xff67;
    pub const HELP: u32 = 0xff6a;
    pub const NUM_LOCK: u32 = 0xff7f;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const KP_MULTIPLY: u32 = 0xffaa;
    pub const KP_ADD: u32 = 0xffab;
    pub const KP_SEPARATOR: u32 = 0xffac;
    pub const KP_SUBTRACT: u32 = 0xffad;
    pub const KP_DECIMAL: u32 = 0xffae;
    pub const KP_DIVIDE: u32 = 0xffaf;
    pub const KP_0: u32 = 0xffb0;
    pub const KP_1: u32 = 0xffb1;
    pub const KP_2: u32 = 0xffb2;
    pub const KP_3: u32 = 0xffb3;
    pub const KP_4: u32 = 0xffb4;
    pub const KP_5: u32 = 0xffb5;
    pub const KP_6: u32 = 0xffb6;
    pub const KP_7: u32 = 0xffb7;
    pub const KP_8: u32 = 0xffb8;
    pub const KP_9: u32 = 0xffb9;
    pub const KP_EQUAL: u32 = 0xffbd;
    pub const F1: u32 = 0xffbe;
    pub const F24: u32 = 0xffd5;
    pub const SHIFT_L: u32 = 0xffe1;
    pub const SHIFT_R: u32 = 0xffe2;
    pub const CONTROL_L: u32 = 0xffe3;
    pub const CONTROL_R: u32 = 0xffe4;
    pub const CAPS_LOCK: u32 = 0xffe5;
    pub const META_L: u32 = 0xffe7;
    pub const META_R: u32 = 0xffe8;
    pub const ALT_L: u32 = 0xffe9;
    pub const ALT_R: u32 = 0xffea;
    pub const SUPER_L: u32 = 0xffeb;
    pub const SUPER_R: u32 = 0xffec;
    pub const DELETE: u32 = 0xffff;
    pub const ISO_LEVEL3_SHIFT: u32 = 0xfe03;
}

/// Windows virtual-key codes, defined platform-neutrally for host tests.
pub mod vk {
    pub const BACK: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const CLEAR: u16 = 0x0c;
    pub const RETURN: u16 = 0x0d;
    pub const SHIFT: u16 = 0x10;
    pub const CONTROL: u16 = 0x11;
    pub const MENU: u16 = 0x12;
    pub const PAUSE: u16 = 0x13;
    pub const CAPITAL: u16 = 0x14;
    pub const ESCAPE: u16 = 0x1b;
    pub const SPACE: u16 = 0x20;
    pub const PRIOR: u16 = 0x21;
    pub const NEXT: u16 = 0x22;
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const SELECT: u16 = 0x29;
    pub const PRINT: u16 = 0x2a;
    pub const EXECUTE: u16 = 0x2b;
    pub const SNAPSHOT: u16 = 0x2c;
    pub const INSERT: u16 = 0x2d;
    pub const DELETE: u16 = 0x2e;
    pub const HELP: u16 = 0x2f;
    pub const KEY_0: u16 = 0x30;
    pub const KEY_1: u16 = 0x31;
    pub const KEY_2: u16 = 0x32;
    pub const KEY_3: u16 = 0x33;
    pub const KEY_4: u16 = 0x34;
    pub const KEY_5: u16 = 0x35;
    pub const KEY_6: u16 = 0x36;
    pub const KEY_7: u16 = 0x37;
    pub const KEY_8: u16 = 0x38;
    pub const KEY_9: u16 = 0x39;
    pub const A: u16 = 0x41;
    pub const B: u16 = 0x42;
    pub const C: u16 = 0x43;
    pub const D: u16 = 0x44;
    pub const E: u16 = 0x45;
    pub const F: u16 = 0x46;
    pub const G: u16 = 0x47;
    pub const H: u16 = 0x48;
    pub const I: u16 = 0x49;
    pub const J: u16 = 0x4a;
    pub const K: u16 = 0x4b;
    pub const L: u16 = 0x4c;
    pub const M: u16 = 0x4d;
    pub const N: u16 = 0x4e;
    pub const O: u16 = 0x4f;
    pub const P: u16 = 0x50;
    pub const Q: u16 = 0x51;
    pub const R: u16 = 0x52;
    pub const S: u16 = 0x53;
    pub const T: u16 = 0x54;
    pub const U: u16 = 0x55;
    pub const V: u16 = 0x56;
    pub const W: u16 = 0x57;
    pub const X: u16 = 0x58;
    pub const Y: u16 = 0x59;
    pub const Z: u16 = 0x5a;
    pub const LWIN: u16 = 0x5b;
    pub const RWIN: u16 = 0x5c;
    pub const APPS: u16 = 0x5d;
    pub const SLEEP: u16 = 0x5f;
    pub const NUMPAD0: u16 = 0x60;
    pub const NUMPAD1: u16 = 0x61;
    pub const NUMPAD2: u16 = 0x62;
    pub const NUMPAD3: u16 = 0x63;
    pub const NUMPAD4: u16 = 0x64;
    pub const NUMPAD5: u16 = 0x65;
    pub const NUMPAD6: u16 = 0x66;
    pub const NUMPAD7: u16 = 0x67;
    pub const NUMPAD8: u16 = 0x68;
    pub const NUMPAD9: u16 = 0x69;
    pub const MULTIPLY: u16 = 0x6a;
    pub const ADD: u16 = 0x6b;
    pub const SEPARATOR: u16 = 0x6c;
    pub const SUBTRACT: u16 = 0x6d;
    pub const DECIMAL: u16 = 0x6e;
    pub const DIVIDE: u16 = 0x6f;
    pub const F1: u16 = 0x70;
    pub const F12: u16 = 0x7b;
    pub const F24: u16 = 0x87;
    pub const NUMLOCK: u16 = 0x90;
    pub const SCROLL: u16 = 0x91;
    pub const LSHIFT: u16 = 0xa0;
    pub const RSHIFT: u16 = 0xa1;
    pub const LCONTROL: u16 = 0xa2;
    pub const RCONTROL: u16 = 0xa3;
    pub const LMENU: u16 = 0xa4;
    pub const RMENU: u16 = 0xa5;
    pub const OEM_1: u16 = 0xba;
    pub const OEM_PLUS: u16 = 0xbb;
    pub const OEM_COMMA: u16 = 0xbc;
    pub const OEM_MINUS: u16 = 0xbd;
    pub const OEM_PERIOD: u16 = 0xbe;
    pub const OEM_2: u16 = 0xbf;
    pub const OEM_3: u16 = 0xc0;
    pub const OEM_4: u16 = 0xdb;
    pub const OEM_5: u16 = 0xdc;
    pub const OEM_6: u16 = 0xdd;
    pub const OEM_7: u16 = 0xde;
    pub const OEM_8: u16 = 0xdf;
    pub const OEM_102: u16 = 0xe2;
}

/// Snapshot of host modifier and lock state for a key event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ModifierState {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    /// The right Alt / AltGr composition modifier is active. On Windows this
    /// is reported as Ctrl+Alt; the engine resolves it through the layout and
    /// never forwards synthetic Ctrl or Alt for an AltGr character.
    pub alt_gr: bool,
    pub meta: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
}

impl ModifierState {
    /// True when Ctrl, Alt or the Windows key is a shortcut rather than an
    /// AltGr composition. Shortcut keys are translated without the shortcut
    /// modifiers so the guest receives a level-zero keysym plus explicit
    /// `Control_L` / `Alt_L` / `Super_L` key events.
    pub fn is_shortcut(self) -> bool {
        (self.control || self.alt || self.meta) && !self.alt_gr
    }

    /// Modifier snapshot used to translate a shortcut key's base character.
    ///
    /// Caps Lock is cleared so Ctrl+A with Caps Lock on sends `Ctrl+a`, not
    /// `Ctrl+Shift+a`; explicit host Shift is retained so Ctrl+Shift+A still
    /// carries Shift.
    pub fn without_shortcuts(self) -> Self {
        Self {
            control: false,
            alt: false,
            alt_gr: false,
            meta: false,
            caps_lock: false,
            ..self
        }
    }

    /// True when a modifier-state change should preserve pending dead state.
    ///
    /// Only Shift and Caps Lock changes preserve pending dead-key composition
    /// so the next character can compose with updated case. Ctrl, Alt, AltGr,
    /// Meta/Super and Num Lock changes are non-character transitions and cancel
    /// pending dead state.
    pub fn preserves_pending_dead(self, next: Self) -> bool {
        self.control == next.control
            && self.alt == next.alt
            && self.alt_gr == next.alt_gr
            && self.meta == next.meta
            && self.num_lock == next.num_lock
    }

    /// Explicit guest modifier targets emitted for this host state.
    ///
    /// Caps Lock and Num Lock are not forwarded as guest lock toggles; Caps
    /// Lock is normalised into character case and Shift requirements. AltGr's
    /// synthetic Ctrl/Alt are suppressed.
    pub fn guest_targets(self) -> GuestModifiers {
        GuestModifiers {
            shift: self.shift,
            control: self.control && !self.alt_gr,
            alt: self.alt && !self.alt_gr,
            meta: self.meta,
        }
    }
}

/// Explicit modifier keysyms currently held on the guest side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GuestModifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub meta: bool,
}

/// A printable character normalised to a US level-zero keysym and Shift need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyStroke {
    pub keysym: u32,
    pub shift: bool,
}

/// True for modifier/lock keys that preserve pending dead-key state when
/// pressed or released: Shift variants and Caps Lock.
///
/// Ctrl, Alt, AltGr, Windows/Super and other lock keys cancel pending dead
/// state because they are non-character transitions.
pub fn preserves_pending_dead_key(vkey: u16) -> bool {
    matches!(vkey, vk::SHIFT | vk::LSHIFT | vk::RSHIFT | vk::CAPITAL)
}

/// Converts a `MapVirtualKeyExW(MAPVK_VK_TO_CHAR)` result into a dead accent.
///
/// Returns `None` for zero/invalid mappings instead of poisoning pending dead
/// state with NUL. The high dead-key flag bit is masked off and combining
/// accents are normalised to their spacing form.
pub fn dead_char_from_vk_to_char(mapped: u32) -> Option<char> {
    if mapped == 0 {
        return None;
    }
    let code = mapped & 0x7fff;
    if code == 0 {
        return None;
    }
    char::from_u32(code).map(normalize_dead)
}

/// Returns the X11 modifier/lock keysym for a Windows modifier virtual key.
pub fn modifier_keysym(vkey: u16) -> Option<u32> {
    Some(match vkey {
        vk::SHIFT | vk::LSHIFT => keysyms::SHIFT_L,
        vk::RSHIFT => keysyms::SHIFT_R,
        vk::CONTROL | vk::LCONTROL => keysyms::CONTROL_L,
        vk::RCONTROL => keysyms::CONTROL_R,
        vk::MENU | vk::LMENU => keysyms::ALT_L,
        vk::RMENU => keysyms::ALT_R,
        vk::LWIN => keysyms::SUPER_L,
        vk::RWIN => keysyms::SUPER_R,
        vk::CAPITAL => keysyms::CAPS_LOCK,
        vk::NUMLOCK => keysyms::NUM_LOCK,
        _ => return None,
    })
}

/// True for modifier keys whose state is emitted through `set_modifiers`.
pub fn is_modifier_vkey(vkey: u16) -> bool {
    modifier_keysym(vkey).is_some()
}

/// True for lock keys consumed by the engine rather than forwarded.
pub fn is_lock_vkey(vkey: u16) -> bool {
    matches!(vkey, vk::CAPITAL | vk::NUMLOCK | vk::SCROLL)
}

/// Maps non-character Windows virtual keys (navigation, function, keypad and
/// editing keys) to the X11 keysyms accepted by the bridge.
pub fn keysym_for_vkey(vkey: u16, extended: bool) -> Option<u32> {
    Some(match vkey {
        vk::BACK => keysyms::BACK_SPACE,
        vk::TAB => keysyms::TAB,
        vk::CLEAR => keysyms::CLEAR,
        vk::RETURN if extended => keysyms::KP_ENTER,
        vk::RETURN => keysyms::RETURN,
        vk::PAUSE => keysyms::PAUSE,
        vk::ESCAPE => keysyms::ESCAPE,
        vk::PRIOR => keysyms::PAGE_UP,
        vk::NEXT => keysyms::PAGE_DOWN,
        vk::END => keysyms::END,
        vk::HOME => keysyms::HOME,
        vk::LEFT => keysyms::LEFT,
        vk::UP => keysyms::UP,
        vk::RIGHT => keysyms::RIGHT,
        vk::DOWN => keysyms::DOWN,
        vk::SELECT => keysyms::SELECT,
        vk::PRINT | vk::SNAPSHOT => keysyms::PRINT,
        vk::EXECUTE => keysyms::EXECUTE,
        vk::INSERT => keysyms::INSERT,
        vk::DELETE => keysyms::DELETE,
        vk::HELP => keysyms::HELP,
        vk::APPS => keysyms::MENU,
        vk::SCROLL => keysyms::SCROLL_LOCK,
        vk::NUMPAD0 => keysyms::KP_0,
        vk::NUMPAD1 => keysyms::KP_1,
        vk::NUMPAD2 => keysyms::KP_2,
        vk::NUMPAD3 => keysyms::KP_3,
        vk::NUMPAD4 => keysyms::KP_4,
        vk::NUMPAD5 => keysyms::KP_5,
        vk::NUMPAD6 => keysyms::KP_6,
        vk::NUMPAD7 => keysyms::KP_7,
        vk::NUMPAD8 => keysyms::KP_8,
        vk::NUMPAD9 => keysyms::KP_9,
        vk::MULTIPLY => keysyms::KP_MULTIPLY,
        vk::ADD => keysyms::KP_ADD,
        vk::SEPARATOR => keysyms::KP_SEPARATOR,
        vk::SUBTRACT => keysyms::KP_SUBTRACT,
        vk::DECIMAL => keysyms::KP_DECIMAL,
        vk::DIVIDE => keysyms::KP_DIVIDE,
        vk::F1..=vk::F24 => keysyms::F1 + u32::from(vkey - vk::F1),
        _ => return None,
    })
}

/// Normalises one printable character to a US level-zero keysym and shift.
///
/// Returns `None` for non-ASCII, control and unassigned characters. Such
/// characters cannot be injected correctly through the bridge's level-zero
/// keysym contract and are reported as unsupported by the engine.
pub fn char_to_stroke(c: char) -> Option<KeyStroke> {
    if c == ' ' {
        return Some(KeyStroke {
            keysym: 0x20,
            shift: false,
        });
    }
    if c.is_ascii_lowercase() {
        return Some(KeyStroke {
            keysym: u32::from(c),
            shift: false,
        });
    }
    if c.is_ascii_uppercase() {
        return Some(KeyStroke {
            keysym: u32::from(c.to_ascii_lowercase()),
            shift: true,
        });
    }
    const PAIRS: [(char, char); 21] = [
        ('`', '~'),
        ('1', '!'),
        ('2', '@'),
        ('3', '#'),
        ('4', '$'),
        ('5', '%'),
        ('6', '^'),
        ('7', '&'),
        ('8', '*'),
        ('9', '('),
        ('0', ')'),
        ('-', '_'),
        ('=', '+'),
        ('[', '{'),
        (']', '}'),
        ('\\', '|'),
        (';', ':'),
        ('\'', '"'),
        (',', '<'),
        ('.', '>'),
        ('/', '?'),
    ];
    for (base, shifted) in PAIRS {
        if c == base {
            return Some(KeyStroke {
                keysym: u32::from(base),
                shift: false,
            });
        }
        if c == shifted {
            return Some(KeyStroke {
                keysym: u32::from(base),
                shift: true,
            });
        }
    }
    None
}

/// Normalises combining and spacing dead-key characters to one spacing accent.
pub fn normalize_dead(dead: char) -> char {
    match dead {
        '\u{0300}' => '`',
        '\u{0301}' => '´',
        '\u{0302}' => '^',
        '\u{0303}' => '~',
        '\u{0308}' => '¨',
        '\u{0327}' => '¸',
        '\u{030a}' | '\u{02da}' => '˚',
        _ => dead,
    }
}

/// Spacing character produced when a dead key is followed by a space or an
/// incompatible base key.
pub fn dead_spacing(dead: char) -> char {
    normalize_dead(dead)
}

/// Composes a dead-key accent with a base character, if the pair is in the
/// documented Latin-1 composition table.
pub fn compose_dead(dead: char, base: char) -> Option<char> {
    let dead = normalize_dead(dead);
    if base == ' ' {
        return Some(dead_spacing(dead));
    }
    let lower = base.to_ascii_lowercase();
    let composed = match (dead, lower) {
        ('´', 'a') => 'á',
        ('´', 'e') => 'é',
        ('´', 'i') => 'í',
        ('´', 'o') => 'ó',
        ('´', 'u') => 'ú',
        ('´', 'y') => 'ý',
        ('´', 'c') => 'ć',
        ('´', 'n') => 'ń',
        ('´', 's') => 'ś',
        ('´', 'z') => 'ź',
        ('´', 'l') => 'ĺ',
        ('´', 'r') => 'ŕ',
        ('`', 'a') => 'à',
        ('`', 'e') => 'è',
        ('`', 'i') => 'ì',
        ('`', 'o') => 'ò',
        ('`', 'u') => 'ù',
        ('^', 'a') => 'â',
        ('^', 'e') => 'ê',
        ('^', 'i') => 'î',
        ('^', 'o') => 'ô',
        ('^', 'u') => 'û',
        ('¨', 'a') => 'ä',
        ('¨', 'e') => 'ë',
        ('¨', 'i') => 'ï',
        ('¨', 'o') => 'ö',
        ('¨', 'u') => 'ü',
        ('¨', 'y') => 'ÿ',
        ('~', 'a') => 'ã',
        ('~', 'n') => 'ñ',
        ('~', 'o') => 'õ',
        ('~', 'i') => 'ĩ',
        ('~', 'u') => 'ũ',
        ('¸', 'c') => 'ç',
        ('¸', 's') => 'ş',
        ('¸', 't') => 'ţ',
        ('˚', 'a') => 'å',
        ('˚', 'u') => 'ů',
        _ => return None,
    };
    if base.is_uppercase() {
        Some(composed.to_uppercase().next().unwrap_or(composed))
    } else {
        Some(composed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_printable_ascii_character_normalises() {
        for code in 0x20u8..=0x7e {
            let c = char::from(code);
            let stroke = char_to_stroke(c).unwrap_or_else(|| panic!("missing {c:?}"));
            assert!(stroke.keysym >= 0x20 && stroke.keysym <= 0x7e);
            if c.is_ascii_uppercase() || "~!@#$%^&*()_+{}|:\"<>?".contains(c) {
                assert!(stroke.shift, "{c:?} requires shift");
            } else {
                assert!(!stroke.shift, "{c:?} must not require shift");
            }
        }
        assert_eq!(
            char_to_stroke('!'),
            Some(KeyStroke {
                keysym: u32::from('1'),
                shift: true
            })
        );
        assert_eq!(char_to_stroke('é'), None);
        assert_eq!(char_to_stroke('\r'), None);
    }

    #[test]
    fn navigation_function_and_modifier_keys_map_to_bridge_keysyms() {
        assert_eq!(keysym_for_vkey(vk::LEFT, false), Some(keysyms::LEFT));
        assert_eq!(keysym_for_vkey(vk::LEFT, true), Some(keysyms::LEFT));
        assert_eq!(keysym_for_vkey(vk::F1, false), Some(0xffbe));
        assert_eq!(keysym_for_vkey(vk::F24, false), Some(0xffd5));
        assert_eq!(keysym_for_vkey(vk::RETURN, true), Some(keysyms::KP_ENTER));
        assert_eq!(keysym_for_vkey(vk::RETURN, false), Some(keysyms::RETURN));
        assert_eq!(keysym_for_vkey(vk::NUMPAD7, false), Some(keysyms::KP_7));
        assert_eq!(modifier_keysym(vk::SHIFT), Some(keysyms::SHIFT_L));
        assert_eq!(modifier_keysym(vk::RSHIFT), Some(keysyms::SHIFT_R));
        assert_eq!(modifier_keysym(vk::RCONTROL), Some(keysyms::CONTROL_R));
        assert_eq!(modifier_keysym(vk::LWIN), Some(keysyms::SUPER_L));
        assert_eq!(keysym_for_vkey(vk::A, false), None);
    }

    #[test]
    fn guest_modifier_targets_suppress_altgr_and_lock_keys() {
        let mods = ModifierState {
            shift: true,
            control: true,
            alt: true,
            alt_gr: true,
            meta: true,
            caps_lock: true,
            num_lock: true,
        };
        assert!(!mods.is_shortcut());
        assert_eq!(
            mods.guest_targets(),
            GuestModifiers {
                shift: true,
                control: false,
                alt: false,
                meta: true
            }
        );
        let shortcut = ModifierState {
            control: true,
            alt: true,
            ..ModifierState::default()
        };
        assert!(shortcut.is_shortcut());
        assert!(!shortcut.without_shortcuts().control);
        assert!(!shortcut.without_shortcuts().alt);
        let caps_shortcut = ModifierState {
            shift: true,
            control: true,
            caps_lock: true,
            ..ModifierState::default()
        }
        .without_shortcuts();
        assert!(caps_shortcut.shift);
        assert!(!caps_shortcut.caps_lock);

        let base = ModifierState::default();
        assert!(base.preserves_pending_dead(ModifierState {
            shift: true,
            ..base
        }));
        assert!(base.preserves_pending_dead(ModifierState {
            caps_lock: true,
            ..base
        }));
        for cancelling in [
            ModifierState {
                control: true,
                ..base
            },
            ModifierState { alt: true, ..base },
            ModifierState {
                alt_gr: true,
                ..base
            },
            ModifierState { meta: true, ..base },
            ModifierState {
                num_lock: true,
                ..base
            },
        ] {
            assert!(!base.preserves_pending_dead(cancelling));
        }
        for preserving in [vk::SHIFT, vk::LSHIFT, vk::RSHIFT, vk::CAPITAL] {
            assert!(preserves_pending_dead_key(preserving));
        }
        for cancelling in [
            vk::CONTROL,
            vk::LCONTROL,
            vk::RCONTROL,
            vk::MENU,
            vk::LMENU,
            vk::RMENU,
            vk::LWIN,
            vk::RWIN,
            vk::NUMLOCK,
            vk::SCROLL,
        ] {
            assert!(!preserves_pending_dead_key(cancelling));
        }
    }

    #[test]
    fn virtual_key_fallback_rejects_zero_and_normalises_dead_chars() {
        assert_eq!(dead_char_from_vk_to_char(0), None);
        assert_eq!(dead_char_from_vk_to_char(0x8000), None);
        assert_eq!(dead_char_from_vk_to_char(0x0000_00b4), Some('´'));
        assert_eq!(dead_char_from_vk_to_char(0x8000_00b4), Some('´'));
        assert_eq!(dead_char_from_vk_to_char(0x0000_005e), Some('^'));
        assert_eq!(dead_char_from_vk_to_char(0x0000_0301), Some('´'));
        assert_eq!(dead_char_from_vk_to_char(0x0000_0308), Some('¨'));
    }

    #[test]
    fn dead_keys_compose_latin_characters_and_spacing() {
        assert_eq!(compose_dead('´', 'e'), Some('é'));
        assert_eq!(compose_dead('\u{0301}', 'E'), Some('É'));
        assert_eq!(compose_dead('^', 'o'), Some('ô'));
        assert_eq!(compose_dead('¨', 'U'), Some('Ü'));
        assert_eq!(compose_dead('~', 'n'), Some('ñ'));
        assert_eq!(compose_dead('¸', 'c'), Some('ç'));
        assert_eq!(compose_dead('´', ' '), Some('´'));
        assert_eq!(compose_dead('´', 'b'), None);
        assert_eq!(normalize_dead('\u{0308}'), '¨');
    }
}
