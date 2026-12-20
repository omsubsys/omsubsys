//! Host mapping matrix: US, UK, German and French layout fixtures.
//!
//! The matrix covers shifted characters, Caps Lock, AltGr, dead keys,
//! layouts whose characters differ from US scancodes, multiple layouts,
//! navigation/function/keypad keys, explicit modifiers, IME suppression,
//! pointer geometry, wheel input, queue overflow and release-on-lifecycle.

use omsubsys_input::keys::dead_spacing;
use omsubsys_input::{
    FixtureInputEngine, InputEngine, KeyEvent, KeyboardLayout, LayoutFixture, ModifierState,
    PixelPoint, PixelSize, PointerButton, RawTranslation, UnsupportedInput, ViewMetrics, vk,
};
use omsubsys_viewer::geometry::Dpi;
use std::cell::Cell;
use std::rc::Rc;
use x11_bridge_protocol::messages::Input;

fn key(keysym: u32, pressed: bool) -> Input {
    Input::Key { keysym, pressed }
}

fn button(button: u8, pressed: bool) -> Input {
    Input::Button { button, pressed }
}

fn motion(x: u32, y: u32) -> Input {
    Input::Motion { x, y }
}

fn new_engine(layout: LayoutFixture) -> FixtureInputEngine {
    let mut engine = InputEngine::new(layout, 128);
    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    engine.focus_gained();
    engine
}

fn tap(engine: &mut FixtureInputEngine, vkey: u16, scancode: u16, extended: bool) {
    let event = KeyEvent::new(vkey, scancode, extended);
    engine.key_down(event).expect("key down");
    engine.key_up(event).expect("key up");
}

fn modifiers_only(shift: bool, control: bool, alt: bool, meta: bool) -> ModifierState {
    ModifierState {
        shift,
        control,
        alt,
        meta,
        ..ModifierState::default()
    }
}

#[test]
fn us_shifted_characters_and_explicit_shift_state() {
    let mut engine = new_engine(LayoutFixture::us());
    tap(&mut engine, vk::A, 0x1e, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), true), key(u32::from('a'), false)]
    );

    // Shift is sent explicitly; the shifted character is base keysym + Shift.
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, true)]);
    tap(&mut engine, vk::A, 0x1e, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), true), key(u32::from('a'), false)]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, false)]);

    // Shift+1 on a US layout yields '!', normalised to Shift + '1'.
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    engine.drain();
    tap(&mut engine, vk::KEY_1, 0x02, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('1'), true), key(u32::from('1'), false)]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    engine.drain();

    // Duplicate modifier snapshots emit nothing.
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, true)]);
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert!(engine.drain().is_empty());
}

#[test]
fn caps_lock_normalises_case_into_shift_taps() {
    let mut engine = new_engine(LayoutFixture::us());
    let caps = ModifierState {
        caps_lock: true,
        ..ModifierState::default()
    };
    engine.set_modifiers(caps).unwrap();
    assert!(
        engine.drain().is_empty(),
        "Caps Lock is not forwarded as a lock toggle"
    );
    tap(&mut engine, vk::A, 0x1e, false);
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe1, true),
            key(u32::from('a'), true),
            key(u32::from('a'), false),
            key(0xffe1, false),
        ]
    );

    // Caps Lock + Shift yields lowercase: Shift_L is released for the key and
    // restored afterwards because the host Shift key remains held.
    engine
        .set_modifiers(ModifierState {
            shift: true,
            caps_lock: true,
            ..ModifierState::default()
        })
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, true)]);
    tap(&mut engine, vk::A, 0x1e, false);
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe1, false),
            key(u32::from('a'), true),
            key(u32::from('a'), false),
            key(0xffe1, true),
        ]
    );
    engine.set_modifiers(caps).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, false)]);
}

#[test]
fn shortcuts_keep_explicit_modifier_key_events() {
    let mut engine = new_engine(LayoutFixture::us());
    engine
        .set_modifiers(modifiers_only(false, true, false, false))
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe3, true)]);
    tap(&mut engine, vk::C, 0x2e, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('c'), true), key(u32::from('c'), false)]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe3, false)]);

    // Ctrl+Alt+T is a shortcut, not AltGr: both explicit modifiers are sent.
    engine
        .set_modifiers(modifiers_only(false, true, true, false))
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe3, true), key(0xffe9, true)]);
    tap(&mut engine, vk::T, 0x14, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('t'), true), key(u32::from('t'), false)]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe3, false), key(0xffe9, false)]);

    // Meta + Shift + Z: Super_L and Shift_L explicit, base 'z' lowercase key.
    engine
        .set_modifiers(modifiers_only(true, false, false, true))
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, true), key(0xffeb, true)]);
    tap(&mut engine, vk::Z, 0x2c, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('z'), true), key(u32::from('z'), false)]
    );

    // Caps Lock must not turn Ctrl+A into Ctrl+Shift+a: shortcuts clear the
    // Caps Lock synthetic case, while explicit host Shift is retained.
    let mut engine = new_engine(LayoutFixture::us());
    engine
        .set_modifiers(ModifierState {
            control: true,
            caps_lock: true,
            ..ModifierState::default()
        })
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe3, true)]);
    tap(&mut engine, vk::A, 0x1e, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), true), key(u32::from('a'), false)]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe3, false)]);

    let mut engine = new_engine(LayoutFixture::us());
    engine
        .set_modifiers(ModifierState {
            shift: true,
            control: true,
            caps_lock: true,
            ..ModifierState::default()
        })
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, true), key(0xffe3, true)]);
    tap(&mut engine, vk::A, 0x1e, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), true), key(u32::from('a'), false)]
    );
}

#[test]
fn uk_layout_translates_characters_instead_of_us_scancodes() {
    let mut engine = new_engine(LayoutFixture::uk());
    // UK Shift+' produces '@', which normalises to US Shift+2.
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    engine.drain();
    tap(&mut engine, vk::OEM_7, 0x28, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('2'), true), key(u32::from('2'), false)]
    );
    // UK Shift+2 produces '"', which normalises to US Shift+' (apostrophe).
    tap(&mut engine, vk::KEY_2, 0x03, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('\''), true), key(u32::from('\''), false)]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    engine.drain();

    // UK unshifted '#' normalises to US Shift+3 with a transient Shift tap.
    tap(&mut engine, vk::OEM_5, 0x2b, false);
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe1, true),
            key(u32::from('3'), true),
            key(u32::from('3'), false),
            key(0xffe1, false),
        ]
    );

    // UK '¬' has no US level-zero keysym; nothing is sent.
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    engine.drain();
    let event = KeyEvent::new(vk::OEM_3, 0x29, false);
    assert_eq!(
        engine.key_down(event),
        Err(UnsupportedInput::Character('¬'))
    );
    assert!(engine.drain().is_empty());
    assert_eq!(engine.key_up(event), Ok(()));
    engine.set_modifiers(ModifierState::default()).unwrap();
}

#[test]
fn german_qwertz_altgr_and_dead_keys() {
    let mut engine = new_engine(LayoutFixture::german());
    // German physical scancode 0x15 is VK_Z on QWERTZ and yields 'z', not US 'y'.
    tap(&mut engine, vk::Z, 0x15, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('z'), true), key(u32::from('z'), false)]
    );
    tap(&mut engine, vk::Y, 0x2c, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('y'), true), key(u32::from('y'), false)]
    );

    // German Shift+7 yields '/', which is an unshifted US level-zero keysym.
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    engine.drain();
    tap(&mut engine, vk::KEY_7, 0x08, false);
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe1, false),
            key(u32::from('/'), true),
            key(u32::from('/'), false),
            key(0xffe1, true),
        ]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    engine.drain();

    // AltGr+8 yields '['. Synthetic Ctrl+Alt are suppressed, not sent as a shortcut.
    engine
        .set_modifiers(ModifierState {
            control: true,
            alt: true,
            alt_gr: true,
            ..ModifierState::default()
        })
        .unwrap();
    assert!(engine.drain().is_empty());
    tap(&mut engine, vk::KEY_8, 0x09, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('['), true), key(u32::from('['), false)]
    );

    // AltGr+7 yields '{', normalised to Shift + '['.
    tap(&mut engine, vk::KEY_7, 0x08, false);
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe1, true),
            key(u32::from('['), true),
            key(u32::from('['), false),
            key(0xffe1, false),
        ]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    engine.drain();

    // Dead acute followed by 'e' composes 'é', which is unsupported and not sent.
    let dead = KeyEvent::new(vk::OEM_6, 0x1b, false);
    assert_eq!(engine.key_down(dead), Ok(()));
    assert_eq!(engine.key_up(dead), Ok(()));
    assert!(engine.drain().is_empty());
    let e = KeyEvent::new(vk::E, 0x12, false);
    assert_eq!(engine.key_down(e), Err(UnsupportedInput::Character('é')));
    assert!(engine.drain().is_empty());
    assert_eq!(engine.key_up(e), Ok(()));
    // The next key is independent and types normally.
    tap(&mut engine, vk::A, 0x1e, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), true), key(u32::from('a'), false)]
    );

    // Dead acute + incompatible 'b' produces two characters; atomic rejection
    // sends neither the spacing accent nor the base character.
    assert_eq!(engine.key_down(dead), Ok(()));
    assert_eq!(engine.key_up(dead), Ok(()));
    let b = KeyEvent::new(vk::B, 0x30, false);
    assert_eq!(engine.key_down(b), Err(UnsupportedInput::Character('´')));
    assert!(engine.drain().is_empty());
    assert_eq!(engine.key_up(b), Ok(()));
    tap(&mut engine, vk::A, 0x1e, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), true), key(u32::from('a'), false)]
    );
}

#[test]
fn french_azerty_maps_unshifted_ampersand_to_shift_seven() {
    let mut engine = new_engine(LayoutFixture::french());
    // French physical scancode 0x10 is VK_A and yields 'a' (US scancode 0x10 is 'q').
    tap(&mut engine, vk::A, 0x10, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), true), key(u32::from('a'), false)]
    );

    // Unshifted French '&' normalises to US Shift+7.
    tap(&mut engine, vk::KEY_1, 0x02, false);
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe1, true),
            key(u32::from('7'), true),
            key(u32::from('7'), false),
            key(0xffe1, false),
        ]
    );

    // Shifted French '1' is an unshifted US level-zero keysym: Shift_L is
    // temporarily released for the key and restored while Shift remains held.
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, true)]);
    tap(&mut engine, vk::KEY_1, 0x02, false);
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe1, false),
            key(u32::from('1'), true),
            key(u32::from('1'), false),
            key(0xffe1, true),
        ]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, false)]);

    // French '"' normalises to US Shift+' (apostrophe).
    tap(&mut engine, vk::KEY_3, 0x04, false);
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe1, true),
            key(u32::from('\''), true),
            key(u32::from('\''), false),
            key(0xffe1, false),
        ]
    );

    // French unshifted 'é' is not ASCII and is reported unsupported.
    let e_acute = KeyEvent::new(vk::KEY_2, 0x03, false);
    assert_eq!(
        engine.key_down(e_acute),
        Err(UnsupportedInput::Character('é'))
    );
    assert!(engine.drain().is_empty());
    assert_eq!(engine.key_up(e_acute), Ok(()));

    // French dead circumflex + e composes 'ê', reported unsupported.
    let dead = KeyEvent::new(vk::OEM_6, 0x1b, false);
    assert_eq!(engine.key_down(dead), Ok(()));
    assert_eq!(engine.key_up(dead), Ok(()));
    let e = KeyEvent::new(vk::E, 0x12, false);
    assert_eq!(engine.key_down(e), Err(UnsupportedInput::Character('ê')));
    assert!(engine.drain().is_empty());
    assert_eq!(engine.key_up(e), Ok(()));
    tap(&mut engine, vk::E, 0x12, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('e'), true), key(u32::from('e'), false)]
    );
}

#[test]
fn switching_layouts_changes_character_translation() {
    let mut engine = new_engine(LayoutFixture::french());
    let us_q_position = KeyEvent::new(vk::A, 0x10, false);
    engine.key_down(us_q_position).unwrap();
    engine.key_up(us_q_position).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), true), key(u32::from('a'), false)]
    );

    engine.set_layout(LayoutFixture::us());
    let us_q = KeyEvent::new(vk::Q, 0x10, false);
    engine.key_down(us_q).unwrap();
    engine.key_up(us_q).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('q'), true), key(u32::from('q'), false)]
    );

    engine.set_layout(LayoutFixture::german());
    let german_z = KeyEvent::new(vk::Z, 0x15, false);
    engine.key_down(german_z).unwrap();
    engine.key_up(german_z).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('z'), true), key(u32::from('z'), false)]
    );
}

#[test]
fn navigation_function_and_keypad_keys_cover_the_mapped_table() {
    let mut engine = new_engine(LayoutFixture::us());
    for (vkey, scancode, extended, expected) in [
        (vk::ESCAPE, 0x01, false, 0xff1b),
        (vk::TAB, 0x0f, false, 0xff09),
        (vk::RETURN, 0x1c, false, 0xff0d),
        (vk::RETURN, 0x1c, true, 0xff8d),
        (vk::BACK, 0x0e, false, 0xff08),
        (vk::INSERT, 0x52, true, 0xff63),
        (vk::DELETE, 0x53, true, 0xffff),
        (vk::HOME, 0x47, true, 0xff50),
        (vk::END, 0x4f, true, 0xff57),
        (vk::PRIOR, 0x49, true, 0xff55),
        (vk::NEXT, 0x51, true, 0xff56),
        (vk::LEFT, 0x4b, true, 0xff51),
        (vk::UP, 0x48, true, 0xff52),
        (vk::RIGHT, 0x4d, true, 0xff53),
        (vk::DOWN, 0x50, true, 0xff54),
        (vk::F1, 0x3b, false, 0xffbe),
        (vk::F12, 0x58, false, 0xffc9),
        (vk::F24, 0x76, false, 0xffd5),
        (vk::NUMPAD0, 0x52, false, 0xffb0),
        (vk::NUMPAD9, 0x61, false, 0xffb9),
        (vk::ADD, 0x4e, false, 0xffab),
        (vk::SUBTRACT, 0x4a, false, 0xffad),
        (vk::MULTIPLY, 0x37, false, 0xffaa),
        (vk::DIVIDE, 0x35, true, 0xffaf),
        (vk::DECIMAL, 0x53, false, 0xffae),
    ] {
        assert_eq!(
            omsubsys_input::keys::keysym_for_vkey(vkey, extended),
            Some(expected),
            "vkey=0x{vkey:02x}"
        );
        tap(&mut engine, vkey, scancode, extended);
        assert_eq!(
            engine.drain(),
            vec![key(expected, true), key(expected, false)]
        );
    }

    // Shift+Left sends Shift_L explicitly, so selection shortcuts work.
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, true)]);
    tap(&mut engine, vk::LEFT, 0x4b, true);
    assert_eq!(engine.drain(), vec![key(0xff51, true), key(0xff51, false)]);
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, false)]);

    // Modifier/lock vkeys fed as key events are consumed; set_modifiers owns them.
    let shift = KeyEvent::new(vk::SHIFT, 0x2a, false);
    assert_eq!(engine.key_down(shift), Ok(()));
    assert_eq!(engine.key_up(shift), Ok(()));
    assert!(engine.drain().is_empty());
    let caps = KeyEvent::new(vk::CAPITAL, 0x3a, false);
    assert_eq!(engine.key_down(caps), Ok(()));
    assert_eq!(engine.key_up(caps), Ok(()));
    assert!(engine.drain().is_empty());
}

#[test]
fn duplicate_key_down_up_and_auto_repeat_are_ignored() {
    let mut engine = new_engine(LayoutFixture::us());
    let a = KeyEvent::new(vk::A, 0x1e, false);
    engine.key_down(a).unwrap();
    assert_eq!(engine.drain(), vec![key(u32::from('a'), true)]);
    // Host auto-repeat / duplicate down while held emits nothing.
    engine.key_down(a).unwrap();
    assert!(engine.drain().is_empty());
    engine.key_up(a).unwrap();
    assert_eq!(engine.drain(), vec![key(u32::from('a'), false)]);
    // Duplicate up is ignored.
    engine.key_up(a).unwrap();
    assert!(engine.drain().is_empty());

    // A duplicate down from another physical key producing the same keysym is
    // suppressed until the first key releases.
    let right_shift = KeyEvent::new(vk::RSHIFT, 0x36, false);
    assert_eq!(engine.key_down(right_shift), Ok(()));
    let left_shift = KeyEvent::new(vk::LSHIFT, 0x2a, false);
    assert_eq!(engine.key_down(left_shift), Ok(()));
    assert_eq!(engine.key_up(left_shift), Ok(()));
    assert!(engine.drain().is_empty());
}

#[test]
fn ime_composition_suppresses_keys_and_text_commit_is_atomic() {
    let mut engine = new_engine(LayoutFixture::us());
    engine.set_ime_composing(true);
    let a = KeyEvent::new(vk::A, 0x1e, false);
    assert_eq!(engine.key_down(a), Err(UnsupportedInput::ImeComposition));
    assert_eq!(
        engine.text_input("a"),
        Err(UnsupportedInput::ImeComposition)
    );
    assert!(engine.drain().is_empty());
    engine.set_ime_composing(false);
    assert_eq!(engine.key_up(a), Ok(()));

    // Committed text types supported characters with explicit Shift taps.
    engine.text_input("Hi!").unwrap();
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe1, true),
            key(u32::from('h'), true),
            key(u32::from('h'), false),
            key(0xffe1, false),
            key(u32::from('i'), true),
            key(u32::from('i'), false),
            key(0xffe1, true),
            key(u32::from('1'), true),
            key(u32::from('1'), false),
            key(0xffe1, false),
        ]
    );

    // Unsupported text rejects the whole commit without partial events.
    assert_eq!(
        engine.text_input("aé"),
        Err(UnsupportedInput::Character('é'))
    );
    assert!(engine.drain().is_empty());
}

#[test]
fn unsupported_input_is_reported_without_sending_events() {
    let mut engine = new_engine(LayoutFixture::us());
    assert_eq!(
        engine.text_input("€"),
        Err(UnsupportedInput::Character('€'))
    );
    assert!(engine.drain().is_empty());

    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    assert_eq!(
        engine.pointer_button(10, 10, PointerButton::X1, true),
        Err(UnsupportedInput::PointerButton(PointerButton::X1))
    );
    assert_eq!(
        engine.pointer_wheel(10, 10, 120, 0),
        Err(UnsupportedInput::HorizontalWheel)
    );
    assert!(engine.drain().is_empty());
}

#[test]
fn pointer_motion_letterbox_click_drag_and_wheel() {
    let mut engine = InputEngine::new(LayoutFixture::us(), 128);
    engine.set_view(
        PixelSize::new(640, 360),
        ViewMetrics::new(PixelSize::new(800, 600), Dpi::STANDARD),
    );
    engine.focus_gained();

    // 640x360 in 800x600: dest (0, 75, 800, 450).
    engine.pointer_motion(400, 300).unwrap();
    assert_eq!(
        engine.last_frame_point(),
        Some(PixelPoint { x: 320, y: 180 })
    );
    // Letterbox motion without a button is ignored.
    engine.pointer_motion(400, 10).unwrap();
    assert_eq!(engine.drain(), vec![motion(320, 180)]);

    // Click at the top-left frame pixel: press emits Motion+Button, release only Button.
    engine
        .pointer_button(0, 75, PointerButton::Left, true)
        .unwrap();
    assert_eq!(engine.drain(), vec![motion(0, 0), button(1, true),]);
    // Duplicate press is ignored.
    engine
        .pointer_button(0, 75, PointerButton::Left, true)
        .unwrap();
    assert!(engine.drain().is_empty());
    // Drag outside the letterbox clamps to the frame edge.
    engine.pointer_motion(400, 1000).unwrap();
    assert_eq!(engine.drain(), vec![motion(320, 359)]);
    // Release clamps too and emits the button release.
    engine
        .pointer_button(900, -50, PointerButton::Left, false)
        .unwrap();
    assert_eq!(engine.drain(), vec![motion(639, 0), button(1, false)]);
    // Duplicate release and release of an unpressed button are ignored.
    engine
        .pointer_button(900, -50, PointerButton::Left, false)
        .unwrap();
    engine
        .pointer_button(10, 100, PointerButton::Right, false)
        .unwrap();
    assert!(engine.drain().is_empty());

    // Middle/right buttons map to X11 buttons 2 and 3.
    engine
        .pointer_button(10, 100, PointerButton::Middle, true)
        .unwrap();
    engine
        .pointer_button(10, 100, PointerButton::Middle, false)
        .unwrap();
    engine
        .pointer_button(10, 100, PointerButton::Right, true)
        .unwrap();
    engine
        .pointer_button(10, 100, PointerButton::Right, false)
        .unwrap();
    assert_eq!(
        engine.drain(),
        vec![
            motion(8, 20),
            button(2, true),
            button(2, false),
            button(3, true),
            button(3, false),
        ]
    );

    // A press in the letterbox is rejected without sending a button.
    assert_eq!(
        engine.pointer_button(400, 10, PointerButton::Left, true),
        Err(UnsupportedInput::OutsideFrame)
    );
    assert_eq!(
        engine.pointer_button(0, 0, PointerButton::Right, false),
        Ok(())
    );
    assert!(engine.drain().is_empty());

    // Vertical wheel notches emit buttons 4 (up) and 5 (down) press/release pairs.
    engine.pointer_wheel(400, 300, 0, 120).unwrap();
    assert_eq!(
        engine.drain(),
        vec![motion(320, 180), button(4, true), button(4, false),]
    );
    engine.pointer_wheel(400, 300, 0, -240).unwrap();
    assert_eq!(
        engine.drain(),
        vec![
            button(5, true),
            button(5, false),
            button(5, true),
            button(5, false),
        ]
    );
    // Sub-notch deltas accumulate before emitting a notch.
    engine.pointer_wheel(400, 300, 0, 60).unwrap();
    assert!(engine.drain().is_empty());
    engine.pointer_wheel(400, 300, 0, 60).unwrap();
    assert_eq!(engine.drain(), vec![button(4, true), button(4, false)]);
    // Horizontal wheel is rejected without touching vertical state.
    assert_eq!(
        engine.pointer_wheel(400, 300, 120, 0),
        Err(UnsupportedInput::HorizontalWheel)
    );
    assert!(engine.drain().is_empty());
}

#[test]
fn motion_coalesces_without_dropping_ordered_key_or_button_batches() {
    let mut engine = new_engine(LayoutFixture::us());
    engine.pointer_motion(1, 1).unwrap();
    engine.pointer_motion(2, 2).unwrap();
    engine.pointer_motion(3, 3).unwrap();
    let a = KeyEvent::new(vk::A, 0x1e, false);
    engine.key_down(a).unwrap();
    engine.pointer_motion(4, 4).unwrap();
    engine.pointer_motion(5, 5).unwrap();
    engine
        .pointer_button(6, 6, PointerButton::Left, true)
        .unwrap();
    engine
        .pointer_button(6, 6, PointerButton::Left, false)
        .unwrap();
    engine.pointer_motion(7, 7).unwrap();
    engine.key_up(a).unwrap();
    assert_eq!(
        engine.drain(),
        vec![
            motion(3, 3),
            key(u32::from('a'), true),
            motion(6, 6),
            button(1, true),
            button(1, false),
            motion(7, 7),
            key(u32::from('a'), false),
        ]
    );
}

#[test]
fn queue_overflow_is_bounded_and_queues_releases_in_order() {
    let mut engine = InputEngine::new(LayoutFixture::us(), 4);
    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    engine.focus_gained();
    let a = KeyEvent::new(vk::A, 0x1e, false);
    engine.key_down(a).unwrap();
    engine
        .pointer_button(10, 20, PointerButton::Left, true)
        .unwrap();
    engine
        .pointer_button(10, 20, PointerButton::Right, true)
        .unwrap();
    assert_eq!(engine.queue_len(), 4);
    assert_eq!(engine.state().held_buttons(), &[1, 3]);
    assert_eq!(engine.state().held_keys().len(), 1);

    let b = KeyEvent::new(vk::B, 0x30, false);
    assert_eq!(engine.key_down(b), Err(UnsupportedInput::QueueOverflow));
    assert!(engine.is_overflowed());
    assert!(!engine.state().has_held_input());
    // While overflowed, new input is rejected without dropping queued events.
    assert_eq!(engine.key_down(b), Err(UnsupportedInput::QueueOverflow));
    assert!(engine.is_overflowed());

    let events = engine.drain();
    assert!(!engine.is_overflowed());
    assert_eq!(
        events,
        vec![
            key(u32::from('a'), true),
            motion(10, 20),
            button(1, true),
            button(3, true),
            button(3, false),
            button(1, false),
            key(u32::from('a'), false),
            Input::ReleaseAll,
        ]
    );
    assert_eq!(events.len(), 8);
    // After drain, input resumes.
    engine.key_down(b).unwrap();
    engine.key_up(b).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('b'), true), key(u32::from('b'), false)]
    );
}

#[test]
fn lifecycle_transitions_release_held_input_in_safe_order() {
    #[derive(Clone, Copy, Debug)]
    enum Transition {
        FocusLost,
        WindowHidden,
        Detach,
        ProtocolError,
    }

    for transition in [
        Transition::FocusLost,
        Transition::WindowHidden,
        Transition::Detach,
        Transition::ProtocolError,
    ] {
        let mut engine = new_engine(LayoutFixture::us());
        engine
            .set_modifiers(modifiers_only(false, true, false, false))
            .unwrap();
        engine.drain();
        let a = KeyEvent::new(vk::A, 0x1e, false);
        engine.key_down(a).unwrap();
        engine
            .pointer_button(10, 20, PointerButton::Left, true)
            .unwrap();
        engine.drain();

        let result = match transition {
            Transition::FocusLost => engine.focus_lost(),
            Transition::WindowHidden => engine.window_hidden(),
            Transition::Detach => engine.detach(),
            Transition::ProtocolError => engine.protocol_error(),
        };
        assert_eq!(result, Ok(()));
        assert_eq!(
            engine.drain(),
            vec![
                button(1, false),
                key(u32::from('a'), false),
                key(0xffe3, false),
                Input::ReleaseAll,
            ],
            "transition {transition:?}"
        );
        assert!(!engine.state().has_held_input());
        assert_eq!(engine.state().held_keys().len(), 0);
        assert_eq!(engine.state().held_buttons().len(), 0);
        assert_eq!(engine.state().guest_modifiers(), Default::default());

        // Repeating the same transition emits nothing.
        let repeat = match transition {
            Transition::FocusLost => engine.focus_lost(),
            Transition::WindowHidden => engine.window_hidden(),
            Transition::Detach => engine.detach(),
            Transition::ProtocolError => engine.protocol_error(),
        };
        assert_eq!(repeat, Ok(()));
        assert!(engine.drain().is_empty());
    }
}

#[test]
fn lifecycle_states_gate_input_and_can_reset() {
    let mut engine = InputEngine::new(LayoutFixture::us(), 16);
    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    let a = KeyEvent::new(vk::A, 0x1e, false);
    assert_eq!(engine.key_down(a), Err(UnsupportedInput::NotFocused));
    assert!(engine.drain().is_empty());
    assert_eq!(engine.focus_lost(), Ok(()));
    assert!(engine.drain().is_empty());

    engine.focus_gained();
    engine.key_down(a).unwrap();
    engine.window_hidden().unwrap();
    assert!(engine.drain().contains(&Input::ReleaseAll));
    assert_eq!(engine.key_down(a), Err(UnsupportedInput::Hidden));
    engine.window_shown();
    engine.drain();
    engine.focus_gained();
    engine.key_down(a).unwrap();
    engine.detach().unwrap();
    engine.drain();
    assert_eq!(engine.key_down(a), Err(UnsupportedInput::Detached));
    engine.reset();
    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    engine.focus_gained();
    engine.key_down(a).unwrap();
    engine.protocol_error().unwrap();
    engine.drain();
    assert_eq!(engine.key_down(a), Err(UnsupportedInput::ProtocolError));
    engine.reset();
    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    engine.focus_gained();
    engine.key_down(a).unwrap();
    engine.key_up(a).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), true), key(u32::from('a'), false)]
    );
}

#[test]
fn view_change_and_no_frame_errors_are_reported() {
    let mut engine = InputEngine::new(LayoutFixture::us(), 8);
    engine.focus_gained();
    assert_eq!(engine.pointer_motion(1, 1), Err(UnsupportedInput::NoFrame));
    assert_eq!(
        engine.pointer_button(1, 1, PointerButton::Left, true),
        Err(UnsupportedInput::NoFrame)
    );
    assert_eq!(
        engine.pointer_wheel(1, 1, 0, 120),
        Err(UnsupportedInput::NoFrame)
    );
    engine.set_view(
        PixelSize::new(100, 100),
        ViewMetrics::new(PixelSize::new(100, 100), Dpi::STANDARD),
    );
    engine.pointer_motion(50, 50).unwrap();
    assert_eq!(engine.drain(), vec![motion(50, 50)]);
    // Replacing the view clears last mapped point so the next click resends motion.
    engine.set_view(
        PixelSize::new(200, 200),
        ViewMetrics::new(PixelSize::new(200, 200), Dpi::STANDARD),
    );
    engine
        .pointer_button(50, 50, PointerButton::Left, true)
        .unwrap();
    assert_eq!(engine.drain(), vec![motion(50, 50), button(1, true)]);
}

#[test]
fn layout_fixture_trait_is_directly_testable() {
    let german = LayoutFixture::german();
    let mods = ModifierState {
        alt_gr: true,
        ..ModifierState::default()
    };
    assert_eq!(
        german.translate(0x09, vk::KEY_8, mods),
        RawTranslation::Text("[".into())
    );
    assert_eq!(german.name(), "german");
    assert!(LayoutFixture::uk().keys().len() > 45);
    assert!(LayoutFixture::us().keys().len() > 45);
    assert!(LayoutFixture::german().keys().len() > 45);
    assert!(LayoutFixture::french().keys().len() > 45);
}

#[test]
fn fixtures_require_matching_scancode() {
    let default = ModifierState::default();
    let us = LayoutFixture::us();
    assert_eq!(
        us.translate(0x1e, vk::A, default),
        RawTranslation::Text("a".into())
    );
    assert_eq!(us.translate(0x1f, vk::A, default), RawTranslation::None);
    let french = LayoutFixture::french();
    assert_eq!(
        french.translate(0x10, vk::A, default),
        RawTranslation::Text("a".into())
    );
    assert_eq!(french.translate(0x1e, vk::A, default), RawTranslation::None);
    let german = LayoutFixture::german();
    assert_eq!(
        german.translate(0x15, vk::Z, default),
        RawTranslation::Text("z".into())
    );
    assert_eq!(german.translate(0x2c, vk::Z, default), RawTranslation::None);

    // Engine calls must pass the scancode through to the layout.
    let mut engine = new_engine(LayoutFixture::us());
    let wrong = KeyEvent::new(vk::A, 0x1f, false);
    assert_eq!(
        engine.key_down(wrong),
        Err(UnsupportedInput::UnknownKey {
            vkey: vk::A,
            scancode: 0x1f
        })
    );
    assert!(engine.drain().is_empty());
    assert_eq!(engine.key_up(wrong), Ok(()));
    tap(&mut engine, vk::A, 0x1e, false);
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), true), key(u32::from('a'), false)]
    );
}

#[test]
fn rollover_new_stroke_shift_wins_and_key_up_restores() {
    // French host Shift held: hold VK_1 (explicitly unshifted '1') then press
    // VK_A ('A') while VK_1 is still held. The new stroke must receive Shift,
    // and releasing either key must restore Shift for the remaining held key.
    let mut engine = new_engine(LayoutFixture::french());
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, true)]);

    let vk1 = KeyEvent::new(vk::KEY_1, 0x02, false);
    let va = KeyEvent::new(vk::A, 0x10, false);
    engine.key_down(vk1).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(0xffe1, false), key(u32::from('1'), true)]
    );
    engine.key_down(va).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(0xffe1, true), key(u32::from('a'), true)]
    );
    engine.key_up(va).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), false), key(0xffe1, false)]
    );
    engine.key_up(vk1).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('1'), false), key(0xffe1, true)]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, false)]);

    // US Caps Lock on: hold 'a' (guest Shift_L down) then press '1' (needs no
    // Shift). '1' must not become '!' and Shift must return for held 'a'.
    let mut engine = new_engine(LayoutFixture::us());
    engine
        .set_modifiers(ModifierState {
            caps_lock: true,
            ..ModifierState::default()
        })
        .unwrap();
    assert!(engine.drain().is_empty());
    let va = KeyEvent::new(vk::A, 0x1e, false);
    let one = KeyEvent::new(vk::KEY_1, 0x02, false);
    engine.key_down(va).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(0xffe1, true), key(u32::from('a'), true)]
    );
    engine.key_down(one).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(0xffe1, false), key(u32::from('1'), true)]
    );
    engine.key_up(one).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('1'), false), key(0xffe1, true)]
    );
    engine.key_up(va).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), false), key(0xffe1, false)]
    );

    // French unshifted '&' forces Shift for '7', then 'a' releases Shift; the
    // older held key does not turn Shift back on while the newer key is held.
    let mut engine = new_engine(LayoutFixture::french());
    let va = KeyEvent::new(vk::A, 0x10, false);
    engine.key_down(vk1).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(0xffe1, true), key(u32::from('7'), true)]
    );
    engine.key_down(va).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(0xffe1, false), key(u32::from('a'), true)]
    );
    engine.key_up(vk1).unwrap();
    assert_eq!(engine.drain(), vec![key(u32::from('7'), false)]);
    engine.key_up(va).unwrap();
    assert_eq!(engine.drain(), vec![key(u32::from('a'), false)]);

    // Caps Lock character rollover into a navigation key: arrow uses host
    // Shift (off), then releasing the arrow restores the held character Shift.
    let mut engine = new_engine(LayoutFixture::us());
    engine
        .set_modifiers(ModifierState {
            caps_lock: true,
            ..ModifierState::default()
        })
        .unwrap();
    let va = KeyEvent::new(vk::A, 0x1e, false);
    let left = KeyEvent::new(vk::LEFT, 0x4b, true);
    engine.key_down(va).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(0xffe1, true), key(u32::from('a'), true)]
    );
    engine.key_down(left).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, false), key(0xff51, true)]);
    engine.key_up(left).unwrap();
    assert_eq!(engine.drain(), vec![key(0xff51, false), key(0xffe1, true)]);
    engine.key_up(va).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), false), key(0xffe1, false)]
    );

    // Named keys stay visible to the Shift rollover stack: overlapping
    // Left/Right keys do not inherit the older Caps Lock character Shift, and
    // releasing Left while Right is held emits no synthetic Shift down.
    let mut engine = new_engine(LayoutFixture::us());
    engine
        .set_modifiers(ModifierState {
            caps_lock: true,
            ..ModifierState::default()
        })
        .unwrap();
    let va = KeyEvent::new(vk::A, 0x1e, false);
    let left = KeyEvent::new(vk::LEFT, 0x4b, true);
    let right = KeyEvent::new(vk::RIGHT, 0x4d, true);
    engine.key_down(va).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(0xffe1, true), key(u32::from('a'), true)]
    );
    engine.key_down(left).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, false), key(0xff51, true)]);
    engine.key_down(right).unwrap();
    assert_eq!(engine.drain(), vec![key(0xff53, true)]);
    engine.key_up(left).unwrap();
    assert_eq!(engine.drain(), vec![key(0xff51, false)]);
    engine.key_up(right).unwrap();
    assert_eq!(engine.drain(), vec![key(0xff53, false), key(0xffe1, true)]);
    engine.key_up(va).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('a'), false), key(0xffe1, false)]
    );
}

#[test]
fn fixture_pending_dead_clears_on_non_character_keys_and_space() {
    let dead = KeyEvent::new(vk::OEM_6, 0x1b, false);
    let e = KeyEvent::new(vk::E, 0x12, false);
    let check_e_types_normally = |engine: &mut FixtureInputEngine| {
        assert_eq!(engine.state().pending_dead(), None);
        engine.key_down(e).unwrap();
        engine.key_up(e).unwrap();
        assert_eq!(
            engine.drain(),
            vec![key(u32::from('e'), true), key(u32::from('e'), false)]
        );
    };

    // Dead key then navigation: navigation arrives and pending dead is cleared.
    let mut engine = new_engine(LayoutFixture::german());
    engine.key_down(dead).unwrap();
    engine.key_up(dead).unwrap();
    assert_eq!(engine.state().pending_dead(), Some('´'));
    let left = KeyEvent::new(vk::LEFT, 0x4b, true);
    engine.key_down(left).unwrap();
    engine.key_up(left).unwrap();
    assert_eq!(engine.drain(), vec![key(0xff51, true), key(0xff51, false)]);
    check_e_types_normally(&mut engine);

    // Dead key then Shift/CapsLock modifier key events preserve pending dead;
    // a non-preserving modifier key (Ctrl) clears it.
    let mut engine = new_engine(LayoutFixture::german());
    engine.key_down(dead).unwrap();
    engine.key_up(dead).unwrap();
    let shift = KeyEvent::new(vk::SHIFT, 0x2a, false);
    engine.key_down(shift).unwrap();
    assert_eq!(engine.state().pending_dead(), Some('´'));
    engine.key_up(shift).unwrap();
    assert_eq!(engine.state().pending_dead(), Some('´'));
    let caps = KeyEvent::new(vk::CAPITAL, 0x3a, false);
    engine.key_down(caps).unwrap();
    engine.key_up(caps).unwrap();
    assert_eq!(engine.state().pending_dead(), Some('´'));
    let control = KeyEvent::new(vk::CONTROL, 0x1d, false);
    engine.key_down(control).unwrap();
    assert_eq!(engine.state().pending_dead(), None);
    engine.key_up(control).unwrap();
    assert!(engine.drain().is_empty());
    check_e_types_normally(&mut engine);

    // Dead key then Shift-only modifier-state changes preserve pending dead so
    // the next character can compose with updated case; Ctrl change cancels.
    let mut engine = new_engine(LayoutFixture::german());
    engine.key_down(dead).unwrap();
    engine.key_up(dead).unwrap();
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert_eq!(engine.state().pending_dead(), Some('´'));
    assert_eq!(engine.drain(), vec![key(0xffe1, true)]);
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.state().pending_dead(), Some('´'));
    assert_eq!(engine.drain(), vec![key(0xffe1, false)]);
    engine
        .set_modifiers(modifiers_only(false, true, false, false))
        .unwrap();
    assert_eq!(engine.state().pending_dead(), None);
    assert_eq!(engine.drain(), vec![key(0xffe3, true)]);
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe3, false)]);
    check_e_types_normally(&mut engine);

    // Dead key then space composes to a spacing accent (unsupported, not sent).
    let mut engine = new_engine(LayoutFixture::german());
    engine.key_down(dead).unwrap();
    engine.key_up(dead).unwrap();
    let space = KeyEvent::new(vk::SPACE, 0x39, false);
    assert_eq!(
        engine.key_down(space),
        Err(UnsupportedInput::Character('´'))
    );
    assert!(engine.drain().is_empty());
    engine.key_up(space).unwrap();
    check_e_types_normally(&mut engine);

    // Dead key then invalid base pair rejects atomically and clears pending.
    let mut engine = new_engine(LayoutFixture::german());
    engine.key_down(dead).unwrap();
    engine.key_up(dead).unwrap();
    let b = KeyEvent::new(vk::B, 0x30, false);
    assert_eq!(engine.key_down(b), Err(UnsupportedInput::Character('´')));
    assert!(engine.drain().is_empty());
    engine.key_up(b).unwrap();
    check_e_types_normally(&mut engine);

    // Dead key then next character composes and reports unsupported; the
    // following character is independent.
    let mut engine = new_engine(LayoutFixture::german());
    engine.key_down(dead).unwrap();
    engine.key_up(dead).unwrap();
    assert_eq!(engine.key_down(e), Err(UnsupportedInput::Character('é')));
    assert!(engine.drain().is_empty());
    engine.key_up(e).unwrap();
    check_e_types_normally(&mut engine);

    // Unknown key also clears pending dead instead of leaking it.
    let mut engine = new_engine(LayoutFixture::german());
    engine.key_down(dead).unwrap();
    engine.key_up(dead).unwrap();
    let unknown = KeyEvent::new(vk::OEM_102, 0x56, false);
    assert_eq!(
        engine.key_down(unknown),
        Err(UnsupportedInput::UnknownKey {
            vkey: vk::OEM_102,
            scancode: 0x56
        })
    );
    engine.key_up(unknown).unwrap();
    check_e_types_normally(&mut engine);

    // Focus loss cancels pending dead state and restores normal typing.
    let mut engine = new_engine(LayoutFixture::german());
    engine.key_down(dead).unwrap();
    engine.key_up(dead).unwrap();
    engine.focus_lost().unwrap();
    assert_eq!(engine.state().pending_dead(), None);
    assert!(engine.drain().contains(&Input::ReleaseAll));
    engine.focus_gained();
    engine.set_modifiers(ModifierState::default()).unwrap();
    engine.drain();
    check_e_types_normally(&mut engine);
}

#[test]
fn dead_key_survives_shift_and_caps_lock_changes() {
    let dead = KeyEvent::new(vk::OEM_6, 0x1b, false);
    let e = KeyEvent::new(vk::E, 0x12, false);
    let press_dead = |engine: &mut FixtureInputEngine| {
        engine.key_down(dead).unwrap();
        engine.key_up(dead).unwrap();
        assert_eq!(engine.state().pending_dead(), Some('´'));
        assert!(engine.drain().is_empty());
    };

    // Dead acute + Shift down + E composes uppercase É (unsupported); plain
    // lowercase 'e' is never sent.
    let mut engine = new_engine(LayoutFixture::german());
    press_dead(&mut engine);
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert_eq!(engine.state().pending_dead(), Some('´'));
    assert_eq!(engine.drain(), vec![key(0xffe1, true)]);
    assert_eq!(engine.key_down(e), Err(UnsupportedInput::Character('É')));
    assert_eq!(engine.state().pending_dead(), None);
    assert!(engine.drain().is_empty());
    assert_eq!(engine.key_up(e), Ok(()));
    assert!(engine.drain().is_empty());
    // The following E with Shift still held is an ordinary uppercase E.
    engine.key_down(e).unwrap();
    engine.key_up(e).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('e'), true), key(u32::from('e'), false)]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, false)]);

    // Dead acute + Caps Lock + E composes uppercase É (unsupported).
    let mut engine = new_engine(LayoutFixture::german());
    press_dead(&mut engine);
    engine
        .set_modifiers(ModifierState {
            caps_lock: true,
            ..ModifierState::default()
        })
        .unwrap();
    assert_eq!(engine.state().pending_dead(), Some('´'));
    assert!(engine.drain().is_empty());
    assert_eq!(engine.key_down(e), Err(UnsupportedInput::Character('É')));
    assert!(engine.drain().is_empty());
    engine.key_up(e).unwrap();
    engine.key_down(e).unwrap();
    engine.key_up(e).unwrap();
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe1, true),
            key(u32::from('e'), true),
            key(u32::from('e'), false),
            key(0xffe1, false),
        ]
    );

    // Dead acute then Shift press and release still preserves pending dead.
    let mut engine = new_engine(LayoutFixture::german());
    press_dead(&mut engine);
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, true)]);
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.state().pending_dead(), Some('´'));
    assert_eq!(engine.drain(), vec![key(0xffe1, false)]);
    assert_eq!(engine.key_down(e), Err(UnsupportedInput::Character('é')));
    assert!(engine.drain().is_empty());
    engine.key_up(e).unwrap();
    engine.key_down(e).unwrap();
    engine.key_up(e).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('e'), true), key(u32::from('e'), false)]
    );

    // Dead acute + Shift/CapsLock modifier key events alone keep pending dead.
    let mut engine = new_engine(LayoutFixture::german());
    press_dead(&mut engine);
    let shift = KeyEvent::new(vk::SHIFT, 0x2a, false);
    engine.key_down(shift).unwrap();
    engine.key_up(shift).unwrap();
    let caps = KeyEvent::new(vk::CAPITAL, 0x3a, false);
    engine.key_down(caps).unwrap();
    engine.key_up(caps).unwrap();
    assert_eq!(engine.state().pending_dead(), Some('´'));
    assert!(engine.drain().is_empty());

    // Dead acute + Ctrl+C clears pending dead on the control change/shortcut.
    let mut engine = new_engine(LayoutFixture::german());
    press_dead(&mut engine);
    engine
        .set_modifiers(modifiers_only(false, true, false, false))
        .unwrap();
    assert_eq!(engine.state().pending_dead(), None);
    assert_eq!(engine.drain(), vec![key(0xffe3, true)]);
    let c = KeyEvent::new(vk::C, 0x2e, false);
    engine.key_down(c).unwrap();
    engine.key_up(c).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('c'), true), key(u32::from('c'), false)]
    );
    engine.set_modifiers(ModifierState::default()).unwrap();
    engine.drain();
    engine.key_down(e).unwrap();
    engine.key_up(e).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('e'), true), key(u32::from('e'), false)]
    );

    // Ctrl held before the dead key: Ctrl+C itself (no modifier change) is a
    // shortcut and cancels pending dead without sending a composed character.
    let mut engine = new_engine(LayoutFixture::german());
    engine
        .set_modifiers(modifiers_only(false, true, false, false))
        .unwrap();
    engine.drain();
    press_dead(&mut engine);
    assert_eq!(engine.state().pending_dead(), Some('´'));
    engine.key_down(c).unwrap();
    assert_eq!(engine.state().pending_dead(), None);
    assert_eq!(engine.drain(), vec![key(u32::from('c'), true)]);
    engine.key_up(c).unwrap();
    assert_eq!(engine.drain(), vec![key(u32::from('c'), false)]);
    engine.set_modifiers(ModifierState::default()).unwrap();
    engine.drain();
    engine.key_down(e).unwrap();
    engine.key_up(e).unwrap();
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('e'), true), key(u32::from('e'), false)]
    );

    // Ctrl, Alt, AltGr, Meta/Super and Num Lock changes cancel pending dead.
    for mods in [
        modifiers_only(false, true, false, false),
        modifiers_only(false, false, true, false),
        ModifierState {
            alt_gr: true,
            ..ModifierState::default()
        },
        modifiers_only(false, false, false, true),
        ModifierState {
            num_lock: true,
            ..ModifierState::default()
        },
    ] {
        let mut engine = new_engine(LayoutFixture::german());
        press_dead(&mut engine);
        engine.set_modifiers(mods).unwrap();
        assert_eq!(engine.state().pending_dead(), None, "{mods:?}");
        engine.drain();
    }

    // Non-preserving modifier/lock key events cancel pending dead.
    for vkey in [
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
        let mut engine = new_engine(LayoutFixture::german());
        press_dead(&mut engine);
        let event = KeyEvent::new(vkey, 0x1d, false);
        engine.key_down(event).unwrap();
        assert_eq!(engine.state().pending_dead(), None, "vkey=0x{vkey:02x}");
        engine.key_up(event).unwrap();
        engine.drain();
    }
}

#[derive(Clone)]
struct StatefulDeadLayout {
    pending: Rc<Cell<Option<char>>>,
    clears: Rc<Cell<u32>>,
}

impl StatefulDeadLayout {
    fn new() -> Self {
        Self {
            pending: Rc::new(Cell::new(None)),
            clears: Rc::new(Cell::new(0)),
        }
    }

    fn clears(&self) -> u32 {
        self.clears.get()
    }

    fn clears_handle(&self) -> Rc<Cell<u32>> {
        Rc::clone(&self.clears)
    }
}

impl KeyboardLayout for StatefulDeadLayout {
    fn translate(&self, _scancode: u16, vkey: u16, _modifiers: ModifierState) -> RawTranslation {
        if vkey == vk::OEM_3 {
            self.pending.set(Some('´'));
            return RawTranslation::DeadLayout;
        }
        let base = match vkey {
            vk::A => 'a',
            vk::B => 'b',
            vk::E => 'e',
            vk::SPACE => ' ',
            _ => return RawTranslation::None,
        };
        if let Some(dead) = self.pending.take() {
            if let Some(composed) = omsubsys_input::compose_dead(dead, base) {
                RawTranslation::Text(composed.to_string())
            } else {
                RawTranslation::Text(format!("{}{base}", dead_spacing(dead)))
            }
        } else {
            RawTranslation::Text(base.to_string())
        }
    }

    fn clear_dead_key(&self) {
        if self.pending.take().is_some() {
            self.clears.set(self.clears.get() + 1);
        }
    }
}

#[test]
fn raw_dead_layout_clears_pending_on_non_character_keys_and_space() {
    let dead = KeyEvent::new(vk::OEM_3, 0x29, false);
    let e = KeyEvent::new(vk::E, 0x12, false);
    let fresh = || {
        let mut engine = InputEngine::new(StatefulDeadLayout::new(), 64);
        engine.focus_gained();
        engine
    };
    let press_dead = |engine: &mut InputEngine<StatefulDeadLayout>| {
        engine.key_down(dead).unwrap();
        engine.key_up(dead).unwrap();
        assert!(engine.drain().is_empty());
        assert!(engine.state().layout_dead_pending());
    };
    let check_e = |engine: &mut InputEngine<StatefulDeadLayout>| {
        assert!(!engine.state().layout_dead_pending());
        engine.key_down(e).unwrap();
        engine.key_up(e).unwrap();
        assert_eq!(
            engine.drain(),
            vec![key(u32::from('e'), true), key(u32::from('e'), false)]
        );
    };

    // Navigation key clears layout dead state.
    let mut engine = fresh();
    press_dead(&mut engine);
    let left = KeyEvent::new(vk::LEFT, 0x4b, true);
    engine.key_down(left).unwrap();
    engine.key_up(left).unwrap();
    assert_eq!(engine.layout().clears(), 1);
    assert_eq!(engine.drain(), vec![key(0xff51, true), key(0xff51, false)]);
    check_e(&mut engine);

    // Shift/CapsLock key events preserve layout dead state; Ctrl key clears it.
    let mut engine = fresh();
    press_dead(&mut engine);
    let shift = KeyEvent::new(vk::SHIFT, 0x2a, false);
    engine.key_down(shift).unwrap();
    engine.key_up(shift).unwrap();
    let caps = KeyEvent::new(vk::CAPITAL, 0x3a, false);
    engine.key_down(caps).unwrap();
    engine.key_up(caps).unwrap();
    assert_eq!(engine.layout().clears(), 0);
    assert!(engine.state().layout_dead_pending());
    let control = KeyEvent::new(vk::CONTROL, 0x1d, false);
    engine.key_down(control).unwrap();
    assert_eq!(engine.layout().clears(), 1);
    engine.key_up(control).unwrap();
    check_e(&mut engine);

    // Shift-only modifier changes preserve layout dead state; Ctrl change clears.
    let mut engine = fresh();
    press_dead(&mut engine);
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert_eq!(engine.layout().clears(), 0);
    assert!(engine.state().layout_dead_pending());
    engine.set_modifiers(ModifierState::default()).unwrap();
    assert_eq!(engine.layout().clears(), 0);
    assert!(engine.state().layout_dead_pending());
    engine.drain();
    engine
        .set_modifiers(modifiers_only(false, true, false, false))
        .unwrap();
    assert_eq!(engine.layout().clears(), 1);
    engine.set_modifiers(ModifierState::default()).unwrap();
    engine.drain();
    check_e(&mut engine);

    // Caps Lock key preserves layout dead state; Num Lock clears it.
    let mut engine = fresh();
    press_dead(&mut engine);
    let caps = KeyEvent::new(vk::CAPITAL, 0x3a, false);
    engine.key_down(caps).unwrap();
    engine.key_up(caps).unwrap();
    assert_eq!(engine.layout().clears(), 0);
    assert!(engine.state().layout_dead_pending());
    let numlock = KeyEvent::new(vk::NUMLOCK, 0x45, false);
    engine.key_down(numlock).unwrap();
    engine.key_up(numlock).unwrap();
    assert_eq!(engine.layout().clears(), 1);
    check_e(&mut engine);

    // Space is translated through the layout; composed spacing accent is
    // unsupported and nothing is sent.
    let mut engine = fresh();
    press_dead(&mut engine);
    let space = KeyEvent::new(vk::SPACE, 0x39, false);
    assert_eq!(
        engine.key_down(space),
        Err(UnsupportedInput::Character('´'))
    );
    assert!(engine.drain().is_empty());
    engine.key_up(space).unwrap();
    check_e(&mut engine);

    // Invalid pair returns two chars, atomically rejected as unsupported.
    let mut engine = fresh();
    press_dead(&mut engine);
    let b = KeyEvent::new(vk::B, 0x30, false);
    assert_eq!(engine.key_down(b), Err(UnsupportedInput::Character('´')));
    assert!(engine.drain().is_empty());
    engine.key_up(b).unwrap();
    check_e(&mut engine);

    // Next character composes 'á', unsupported and not sent; following e is normal.
    let mut engine = fresh();
    press_dead(&mut engine);
    let a = KeyEvent::new(vk::A, 0x1e, false);
    assert_eq!(engine.key_down(a), Err(UnsupportedInput::Character('á')));
    assert!(engine.drain().is_empty());
    engine.key_up(a).unwrap();
    check_e(&mut engine);

    // Unknown key clears layout dead state.
    let mut engine = fresh();
    press_dead(&mut engine);
    let unknown = KeyEvent::new(vk::SLEEP, 0x5f, false);
    assert_eq!(
        engine.key_down(unknown),
        Err(UnsupportedInput::UnknownKey {
            vkey: vk::SLEEP,
            scancode: 0x5f
        })
    );
    assert_eq!(engine.layout().clears(), 1);
    engine.key_up(unknown).unwrap();
    check_e(&mut engine);

    // Focus loss clears layout dead state.
    let mut engine = fresh();
    press_dead(&mut engine);
    engine.focus_lost().unwrap();
    assert_eq!(engine.layout().clears(), 1);
    assert!(!engine.state().layout_dead_pending());
    assert!(engine.drain().contains(&Input::ReleaseAll));
    engine.focus_gained();
    check_e(&mut engine);

    // Window hide clears layout dead state and resumes after show.
    let mut engine = fresh();
    press_dead(&mut engine);
    engine.window_hidden().unwrap();
    assert_eq!(engine.layout().clears(), 1);
    assert!(!engine.state().layout_dead_pending());
    assert!(engine.drain().contains(&Input::ReleaseAll));
    engine.window_shown();
    check_e(&mut engine);

    // Detach clears layout dead state.
    let mut engine = fresh();
    press_dead(&mut engine);
    engine.detach().unwrap();
    assert_eq!(engine.layout().clears(), 1);
    assert!(!engine.state().layout_dead_pending());
    assert!(engine.drain().contains(&Input::ReleaseAll));
    engine.reset();
    engine.focus_gained();
    check_e(&mut engine);

    // Protocol error clears layout dead state.
    let mut engine = fresh();
    press_dead(&mut engine);
    engine.protocol_error().unwrap();
    assert_eq!(engine.layout().clears(), 1);
    assert!(!engine.state().layout_dead_pending());
    assert!(engine.drain().contains(&Input::ReleaseAll));
    engine.reset();
    engine.focus_gained();
    check_e(&mut engine);

    // Reset clears layout dead state.
    let mut engine = fresh();
    press_dead(&mut engine);
    engine.reset();
    assert_eq!(engine.layout().clears(), 1);
    assert!(!engine.state().layout_dead_pending());
    engine.focus_gained();
    check_e(&mut engine);

    // IME composition activation clears layout dead state.
    let mut engine = fresh();
    press_dead(&mut engine);
    engine.set_ime_composing(true);
    assert_eq!(engine.layout().clears(), 1);
    assert!(!engine.state().layout_dead_pending());
    engine.set_ime_composing(false);
    check_e(&mut engine);

    // Committed text input clears layout dead state before typing.
    let mut engine = fresh();
    press_dead(&mut engine);
    engine.text_input("e").unwrap();
    assert_eq!(engine.layout().clears(), 1);
    assert!(!engine.state().layout_dead_pending());
    assert_eq!(
        engine.drain(),
        vec![key(u32::from('e'), true), key(u32::from('e'), false)]
    );

    // Replacing the active layout clears the old layout's pending dead state.
    let old_layout = StatefulDeadLayout::new();
    let old_clears = old_layout.clears_handle();
    let mut engine = InputEngine::new(old_layout, 64);
    engine.focus_gained();
    press_dead(&mut engine);
    engine.set_layout(StatefulDeadLayout::new());
    assert_eq!(old_clears.get(), 1);
    assert!(!engine.state().layout_dead_pending());
    check_e(&mut engine);

    // Overflow releases held input and clears layout dead state.
    let layout = StatefulDeadLayout::new();
    let clears = layout.clears_handle();
    let mut engine = InputEngine::new(layout, 4);
    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    engine.focus_gained();
    press_dead(&mut engine);
    engine
        .pointer_button(10, 10, PointerButton::Left, true)
        .unwrap();
    engine
        .pointer_button(10, 10, PointerButton::Right, true)
        .unwrap();
    engine
        .pointer_button(10, 10, PointerButton::Middle, true)
        .unwrap();
    assert_eq!(engine.queue_len(), 4);
    assert_eq!(
        engine.pointer_wheel(10, 10, 0, 120),
        Err(UnsupportedInput::QueueOverflow)
    );
    assert_eq!(clears.get(), 1);
    assert!(!engine.state().layout_dead_pending());
    assert!(engine.drain().contains(&Input::ReleaseAll));
}

#[test]
fn reset_clears_view_and_modifier_overflow_releases_old_state() {
    let mut engine = InputEngine::new(LayoutFixture::us(), 4);
    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    engine.focus_gained();
    engine.reset();
    engine.focus_gained();
    assert_eq!(engine.pointer_motion(1, 1), Err(UnsupportedInput::NoFrame));

    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    engine
        .set_modifiers(modifiers_only(false, true, false, false))
        .unwrap();
    let left = KeyEvent::new(vk::LEFT, 0x4b, true);
    engine.key_down(left).unwrap();
    engine
        .pointer_button(10, 10, PointerButton::Left, true)
        .unwrap();
    assert_eq!(engine.queue_len(), 4);
    // Adding Shift would overflow; releases must describe the old held state
    // (Control_L, not the uncommitted Shift_L).
    assert_eq!(
        engine.set_modifiers(modifiers_only(true, true, false, false)),
        Err(UnsupportedInput::QueueOverflow)
    );
    assert_eq!(engine.state().modifiers(), ModifierState::default());
    assert_eq!(engine.state().guest_modifiers(), Default::default());
    assert!(!engine.state().has_held_input());
    assert_eq!(
        engine.drain(),
        vec![
            key(0xffe3, true),
            key(0xff51, true),
            motion(10, 10),
            button(1, true),
            button(1, false),
            key(0xff51, false),
            key(0xffe3, false),
            Input::ReleaseAll,
        ]
    );
    engine
        .set_modifiers(modifiers_only(true, false, false, false))
        .unwrap();
    assert_eq!(engine.drain(), vec![key(0xffe1, true)]);
}
