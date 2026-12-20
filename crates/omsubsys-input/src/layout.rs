//! Keyboard layout abstraction and deterministic layout fixtures.
//!
//! `KeyboardLayout` is the seam between the input engine and Windows layout
//! APIs. On Windows `Win32Layout` queries the active `HKL` with
//! `ToUnicodeEx`; host tests use `LayoutFixture` tables for US, UK, German
//! (QWERTZ) and French (AZERTY) layouts. Fixture tables are test data and do
//! not replace validation with the real Windows layouts.

use crate::keys::{ModifierState, vk};

/// Result of translating one key press through a keyboard layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RawTranslation {
    /// No printable character (navigation, function, modifier or unknown key).
    None,
    /// One or more UTF-16-decoded characters produced by this key press.
    Text(String),
    /// A dead key whose composition is tracked by the engine using the shared
    /// Latin-1 compose table. The character is the spacing accent, for example
    /// `´` or `^`.
    Dead(char),
    /// A dead key whose pending composition state is owned by the layout.
    ///
    /// The engine emits nothing and marks layout-owned dead state pending.
    /// The next character key translation returning `Text` yields the final
    /// composed text. Non-character keys (navigation, function, modifier,
    /// lock), unknown keys, IME/lifecycle cancellation and `reset` call
    /// `KeyboardLayout::clear_dead_key` so pending dead state cannot leak into
    /// a later unrelated character.
    DeadLayout,
}

/// Injectable keyboard-layout translation seam.
pub trait KeyboardLayout {
    /// Translates a key press using host modifiers and lock state.
    fn translate(&self, scancode: u16, vkey: u16, modifiers: ModifierState) -> RawTranslation;

    /// Cancels any layout-owned pending dead-key composition state.
    ///
    /// Engine-owned fixture dead state is cleared separately; stateful layouts
    /// such as `Win32Layout` override this to clear their explicit pending dead
    /// key deterministically. Stateless fixtures use the no-op default.
    fn clear_dead_key(&self) {}
}

/// One key level in a fixture layout table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyOutput {
    None,
    Text(&'static str),
    Dead(char),
}

/// One fixture key across base, Shift, AltGr and Shift+AltGr levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixtureKey {
    pub vkey: u16,
    pub scancode: u16,
    pub base: KeyOutput,
    pub shift: KeyOutput,
    pub altgr: KeyOutput,
    pub shift_altgr: KeyOutput,
}

impl FixtureKey {
    /// Builds a key with only base and Shift levels defined.
    pub const fn text(vkey: u16, scancode: u16, base: &'static str, shift: &'static str) -> Self {
        Self {
            vkey,
            scancode,
            base: KeyOutput::Text(base),
            shift: KeyOutput::Text(shift),
            altgr: KeyOutput::None,
            shift_altgr: KeyOutput::None,
        }
    }

    /// Builds a key with all four levels defined.
    pub const fn full(
        vkey: u16,
        scancode: u16,
        base: KeyOutput,
        shift: KeyOutput,
        altgr: KeyOutput,
        shift_altgr: KeyOutput,
    ) -> Self {
        Self {
            vkey,
            scancode,
            base,
            shift,
            altgr,
            shift_altgr,
        }
    }

    fn caps_applies(&self) -> bool {
        [self.base, self.shift, self.altgr, self.shift_altgr]
            .iter()
            .any(|output| {
                matches!(output, KeyOutput::Text(text)
                    if text.chars().next().is_some_and(char::is_alphabetic))
            })
    }
}

/// Table-driven fixture keyboard layout for host tests.
#[derive(Clone, Debug)]
pub struct LayoutFixture {
    name: &'static str,
    keys: Vec<FixtureKey>,
}

impl LayoutFixture {
    pub fn new(name: &'static str, keys: Vec<FixtureKey>) -> Self {
        Self { name, keys }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn keys(&self) -> &[FixtureKey] {
        &self.keys
    }

    pub fn with_key(mut self, key: FixtureKey) -> Self {
        if let Some(existing) = self.keys.iter_mut().find(|item| item.vkey == key.vkey) {
            *existing = key;
        } else {
            self.keys.push(key);
        }
        self
    }

    fn set_key(&mut self, key: FixtureKey) {
        if let Some(existing) = self.keys.iter_mut().find(|item| item.vkey == key.vkey) {
            *existing = key;
        } else {
            self.keys.push(key);
        }
    }

    /// US QWERTY fixture: the baseline for level-zero keysyms and shifted
    /// punctuation.
    pub fn us() -> Self {
        let mut keys = letters();
        keys.extend([
            FixtureKey::text(vk::SPACE, 0x39, " ", " "),
            FixtureKey::text(vk::KEY_1, 0x02, "1", "!"),
            FixtureKey::text(vk::KEY_2, 0x03, "2", "@"),
            FixtureKey::text(vk::KEY_3, 0x04, "3", "#"),
            FixtureKey::text(vk::KEY_4, 0x05, "4", "$"),
            FixtureKey::text(vk::KEY_5, 0x06, "5", "%"),
            FixtureKey::text(vk::KEY_6, 0x07, "6", "^"),
            FixtureKey::text(vk::KEY_7, 0x08, "7", "&"),
            FixtureKey::text(vk::KEY_8, 0x09, "8", "*"),
            FixtureKey::text(vk::KEY_9, 0x0a, "9", "("),
            FixtureKey::text(vk::KEY_0, 0x0b, "0", ")"),
            FixtureKey::text(vk::OEM_MINUS, 0x0c, "-", "_"),
            FixtureKey::text(vk::OEM_PLUS, 0x0d, "=", "+"),
            FixtureKey::text(vk::OEM_4, 0x1a, "[", "{"),
            FixtureKey::text(vk::OEM_6, 0x1b, "]", "}"),
            FixtureKey::text(vk::OEM_5, 0x2b, "\\", "|"),
            FixtureKey::text(vk::OEM_1, 0x27, ";", ":"),
            FixtureKey::text(vk::OEM_7, 0x28, "'", "\""),
            FixtureKey::text(vk::OEM_3, 0x29, "`", "~"),
            FixtureKey::text(vk::OEM_COMMA, 0x33, ",", "<"),
            FixtureKey::text(vk::OEM_PERIOD, 0x34, ".", ">"),
            FixtureKey::text(vk::OEM_2, 0x35, "/", "?"),
        ]);
        Self::new("us", keys)
    }

    /// UK fixture: `"` and `@` move to different keys and `#`/`~` share the
    /// key next to Enter; the extra ISO key produces `\` and `|`.
    pub fn uk() -> Self {
        let mut layout = Self::us();
        layout.name = "uk";
        for key in [
            FixtureKey::text(vk::KEY_2, 0x03, "2", "\""),
            FixtureKey::text(vk::KEY_3, 0x04, "3", "£"),
            FixtureKey::text(vk::OEM_7, 0x28, "'", "@"),
            FixtureKey::text(vk::OEM_3, 0x29, "`", "¬"),
            FixtureKey::text(vk::OEM_5, 0x2b, "#", "~"),
            FixtureKey::text(vk::OEM_102, 0x56, "\\", "|"),
        ] {
            layout.set_key(key);
        }
        layout
    }

    /// German QWERTZ fixture: Y/Z are swapped relative to US scancodes,
    /// shifted punctuation differs, AltGr exposes `[ ] { } \` and the
    /// acute/circumflex keys are dead keys.
    pub fn german() -> Self {
        let mut layout = Self::us();
        layout.name = "german";
        layout.set_key(FixtureKey::text(vk::Y, 0x2c, "y", "Y"));
        layout.set_key(FixtureKey::text(vk::Z, 0x15, "z", "Z"));
        for key in [
            FixtureKey::text(vk::KEY_1, 0x02, "1", "!"),
            FixtureKey::text(vk::KEY_2, 0x03, "2", "\""),
            FixtureKey::text(vk::KEY_3, 0x04, "3", "§"),
            FixtureKey::text(vk::KEY_4, 0x05, "4", "$"),
            FixtureKey::text(vk::KEY_5, 0x06, "5", "%"),
            FixtureKey::text(vk::KEY_6, 0x07, "6", "&"),
            FixtureKey::full(
                vk::KEY_7,
                0x08,
                KeyOutput::Text("7"),
                KeyOutput::Text("/"),
                KeyOutput::Text("{"),
                KeyOutput::None,
            ),
            FixtureKey::full(
                vk::KEY_8,
                0x09,
                KeyOutput::Text("8"),
                KeyOutput::Text("("),
                KeyOutput::Text("["),
                KeyOutput::None,
            ),
            FixtureKey::full(
                vk::KEY_9,
                0x0a,
                KeyOutput::Text("9"),
                KeyOutput::Text(")"),
                KeyOutput::Text("]"),
                KeyOutput::None,
            ),
            FixtureKey::full(
                vk::KEY_0,
                0x0b,
                KeyOutput::Text("0"),
                KeyOutput::Text("="),
                KeyOutput::Text("}"),
                KeyOutput::None,
            ),
            FixtureKey::full(
                vk::OEM_4,
                0x1a,
                KeyOutput::Text("ß"),
                KeyOutput::Text("?"),
                KeyOutput::Text("\\"),
                KeyOutput::None,
            ),
            FixtureKey::full(
                vk::OEM_3,
                0x29,
                KeyOutput::Dead('^'),
                KeyOutput::Text("°"),
                KeyOutput::None,
                KeyOutput::None,
            ),
            FixtureKey::full(
                vk::OEM_6,
                0x1b,
                KeyOutput::Dead('´'),
                KeyOutput::Dead('`'),
                KeyOutput::None,
                KeyOutput::None,
            ),
        ] {
            layout.set_key(key);
        }
        layout
    }

    /// French AZERTY fixture: the top row is unshifted `& é " ' ( - è _ ç à`,
    /// shifted digits are produced with Shift, and `^` is a dead key. Letter
    /// virtual keys follow the character labels while physical scancodes
    /// differ from US positions.
    pub fn french() -> Self {
        let mut layout = Self::us();
        layout.name = "french";
        for key in [
            FixtureKey::text(vk::A, 0x10, "a", "A"),
            FixtureKey::text(vk::Z, 0x11, "z", "Z"),
            FixtureKey::text(vk::Q, 0x1e, "q", "Q"),
            FixtureKey::text(vk::M, 0x27, "m", "M"),
            FixtureKey::text(vk::W, 0x2c, "w", "W"),
            FixtureKey::text(vk::KEY_1, 0x02, "&", "1"),
            FixtureKey::text(vk::KEY_2, 0x03, "é", "2"),
            FixtureKey::text(vk::KEY_3, 0x04, "\"", "3"),
            FixtureKey::text(vk::KEY_4, 0x05, "'", "4"),
            FixtureKey::text(vk::KEY_5, 0x06, "(", "5"),
            FixtureKey::text(vk::KEY_6, 0x07, "-", "6"),
            FixtureKey::text(vk::KEY_7, 0x08, "è", "7"),
            FixtureKey::text(vk::KEY_8, 0x09, "_", "8"),
            FixtureKey::text(vk::KEY_9, 0x0a, "ç", "9"),
            FixtureKey::text(vk::KEY_0, 0x0b, "à", "0"),
            FixtureKey::full(
                vk::OEM_6,
                0x1b,
                KeyOutput::Dead('^'),
                KeyOutput::Dead('¨'),
                KeyOutput::None,
                KeyOutput::None,
            ),
        ] {
            layout.set_key(key);
        }
        layout
    }
}

impl KeyboardLayout for LayoutFixture {
    fn translate(&self, scancode: u16, vkey: u16, modifiers: ModifierState) -> RawTranslation {
        // Fixtures key on both virtual key and hardware scancode so callers
        // cannot silently drop the scancode parameter.
        let Some(key) = self
            .keys
            .iter()
            .find(|key| key.vkey == vkey && key.scancode == scancode)
        else {
            return RawTranslation::None;
        };
        let shift = modifiers.shift ^ (modifiers.caps_lock && key.caps_applies());
        let output = match (modifiers.alt_gr, shift) {
            (false, false) => key.base,
            (false, true) => key.shift,
            (true, false) => key.altgr,
            (true, true) => key.shift_altgr,
        };
        match output {
            KeyOutput::None => RawTranslation::None,
            KeyOutput::Text(text) => RawTranslation::Text(text.to_string()),
            KeyOutput::Dead(dead) => RawTranslation::Dead(dead),
        }
    }
}

/// Tests can feed the active layout fixture into this engine alias.
pub type FixtureInputEngine = crate::InputEngine<LayoutFixture>;

fn letters() -> Vec<FixtureKey> {
    const LETTERS: [(u16, u16, &str, &str); 26] = [
        (vk::A, 0x1e, "a", "A"),
        (vk::B, 0x30, "b", "B"),
        (vk::C, 0x2e, "c", "C"),
        (vk::D, 0x20, "d", "D"),
        (vk::E, 0x12, "e", "E"),
        (vk::F, 0x21, "f", "F"),
        (vk::G, 0x22, "g", "G"),
        (vk::H, 0x23, "h", "H"),
        (vk::I, 0x17, "i", "I"),
        (vk::J, 0x24, "j", "J"),
        (vk::K, 0x25, "k", "K"),
        (vk::L, 0x26, "l", "L"),
        (vk::M, 0x32, "m", "M"),
        (vk::N, 0x31, "n", "N"),
        (vk::O, 0x18, "o", "O"),
        (vk::P, 0x19, "p", "P"),
        (vk::Q, 0x10, "q", "Q"),
        (vk::R, 0x13, "r", "R"),
        (vk::S, 0x1f, "s", "S"),
        (vk::T, 0x14, "t", "T"),
        (vk::U, 0x16, "u", "U"),
        (vk::V, 0x2f, "v", "V"),
        (vk::W, 0x11, "w", "W"),
        (vk::X, 0x2d, "x", "X"),
        (vk::Y, 0x15, "y", "Y"),
        (vk::Z, 0x2c, "z", "Z"),
    ];
    LETTERS
        .into_iter()
        .map(|(vkey, scancode, base, shift)| FixtureKey::text(vkey, scancode, base, shift))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_keys(layout: &LayoutFixture) -> Vec<u16> {
        let mut keys: Vec<u16> = layout.keys().iter().map(|key| key.vkey).collect();
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    #[test]
    fn fixtures_have_unique_vkeys_and_names() {
        for (layout, name) in [
            (LayoutFixture::us(), "us"),
            (LayoutFixture::uk(), "uk"),
            (LayoutFixture::german(), "german"),
            (LayoutFixture::french(), "french"),
        ] {
            assert_eq!(layout.name(), name);
            let mut sorted: Vec<u16> = layout.keys().iter().map(|key| key.vkey).collect();
            let total = sorted.len();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), total, "{name} has duplicate vkeys");
            assert!(!fixture_keys(&layout).is_empty());
        }
    }

    #[test]
    fn fixture_translation_respects_shift_caps_and_altgr() {
        let mods = |shift, caps_lock| ModifierState {
            shift,
            caps_lock,
            ..ModifierState::default()
        };
        let us = LayoutFixture::us();
        assert_eq!(
            us.translate(0x02, vk::KEY_1, mods(false, false)),
            RawTranslation::Text("1".into())
        );
        assert_eq!(
            us.translate(0x02, vk::KEY_1, mods(true, false)),
            RawTranslation::Text("!".into())
        );
        assert_eq!(
            us.translate(0x1e, vk::A, mods(true, true)),
            RawTranslation::Text("a".into())
        );
        let german = LayoutFixture::german();
        let altgr = ModifierState {
            alt_gr: true,
            ..ModifierState::default()
        };
        assert_eq!(
            german.translate(0x09, vk::KEY_8, altgr),
            RawTranslation::Text("[".into())
        );
        assert_eq!(
            german.translate(0x1b, vk::OEM_6, mods(false, false)),
            RawTranslation::Dead('´')
        );
    }
}
