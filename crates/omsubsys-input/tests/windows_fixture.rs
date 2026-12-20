//! Windows-only integration test against a disposable Linux X11 input fixture.
//!
//! Set `OMSUBSYS_INPUT_FIXTURE_ADDR=host:port` to a running
//! `tests/fixtures/linux_input_fixture.py` on an isolated Xvfb display. When
//! the variable is absent the fixture scenarios skip cleanly; the hosted
//! Windows checks still compile them and run the `Win32Layout` smoke test.
//! These tests require Windows + a Linux X11 fixture runtime and are
//! compile-checked from macOS, not executed there.

#![cfg(windows)]

use omsubsys_input::{
    InputEngine, KeyEvent, KeyOutput, KeyboardLayout, LayoutFixture, ModifierState, PixelSize,
    PointerButton, ViewMetrics, Win32Layout, map_windows_key_event, vk, windows_modifier_state,
};
use omsubsys_viewer::geometry::Dpi;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;
use x11_bridge_protocol::messages::Input;

const FIXTURE_ADDR_ENV: &str = "OMSUBSYS_INPUT_FIXTURE_ADDR";

struct FixtureClient {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
}

impl FixtureClient {
    fn connect(addr: &str) -> Self {
        let stream =
            TcpStream::connect(addr).unwrap_or_else(|error| panic!("connect {addr}: {error}"));
        stream.set_nodelay(true).expect("TCP_NODELAY");
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .expect("read timeout");
        let reader_stream = stream.try_clone().expect("clone fixture stream");
        Self {
            writer: stream,
            reader: BufReader::new(reader_stream),
        }
    }

    fn command(&mut self, line: &str) -> String {
        self.writer
            .write_all(line.as_bytes())
            .and_then(|()| self.writer.write_all(b"\n"))
            .and_then(|()| self.writer.flush())
            .unwrap_or_else(|error| panic!("send fixture command {line}: {error}"));
        let mut reply = String::new();
        self.reader
            .read_line(&mut reply)
            .unwrap_or_else(|error| panic!("read fixture reply for {line}: {error}"));
        let reply = reply.trim_end_matches(['\r', '\n']).to_string();
        assert!(
            !reply.starts_with("ERR"),
            "fixture rejected {line}: {reply}"
        );
        reply
            .strip_prefix("OK")
            .map(|rest| rest.trim_start().to_string())
            .unwrap_or(reply)
    }

    fn reset(&mut self) {
        self.command("RESET");
    }

    fn send_events(&mut self, events: &[Input]) {
        for event in events {
            let line = match *event {
                Input::Motion { x, y } => format!("MOTION {x} {y}"),
                Input::Button { button, pressed } => {
                    format!("BUTTON {button} {}", u8::from(pressed))
                }
                Input::Key { keysym, pressed } => {
                    format!("KEY {keysym} {}", u8::from(pressed))
                }
                Input::ReleaseAll => "RELEASEALL".to_string(),
            };
            self.command(&line);
        }
    }

    fn text(&mut self) -> String {
        let reply = self.command("TEXT");
        let hex = reply
            .strip_prefix("hex=")
            .unwrap_or_else(|| panic!("unexpected TEXT reply: {reply}"));
        decode_hex(hex)
    }

    fn observed(&mut self) -> Observed {
        let reply = self.command("OBSERVED");
        let fields = reply
            .split_whitespace()
            .filter_map(|token| token.split_once('='))
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        Observed { fields }
    }
}

struct Observed {
    fields: HashMap<String, String>,
}

impl Observed {
    fn int(&self, key: &str) -> i64 {
        self.fields
            .get(key)
            .unwrap_or_else(|| panic!("missing fixture field {key}"))
            .parse()
            .unwrap_or_else(|_| panic!("non-integer fixture field {key}"))
    }

    fn text(&self) -> String {
        decode_hex(self.fields.get("text").expect("fixture text field"))
    }

    fn log(&self, key: &str) -> Vec<u32> {
        self.fields
            .get(key)
            .expect("fixture log field")
            .split(',')
            .filter(|token| !token.is_empty())
            .map(|token| token.parse().expect("integer keysym log"))
            .collect()
    }
}

fn decode_hex(hex: &str) -> String {
    let bytes = hex
        .as_bytes()
        .chunks(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).expect("hex ascii");
            u8::from_str_radix(text, 16).expect("hex byte")
        })
        .collect();
    String::from_utf8(bytes).expect("fixture text is UTF-8")
}

fn fixture_engine(layout: LayoutFixture) -> InputEngine<LayoutFixture> {
    let mut engine = InputEngine::new(layout, 256);
    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    engine.focus_gained();
    engine
}

fn key_for_char(fixture: &LayoutFixture, character: char) -> (u16, u16, bool) {
    for key in fixture.keys() {
        if matches!(key.base, KeyOutput::Text(text) if text.starts_with(character)) {
            return (key.vkey, key.scancode, false);
        }
        if matches!(key.shift, KeyOutput::Text(text) if text.starts_with(character)) {
            return (key.vkey, key.scancode, true);
        }
    }
    panic!("fixture {fixture:?} has no key for {character:?}");
}

fn type_text_with_layout(
    client: &mut FixtureClient,
    engine: &mut InputEngine<LayoutFixture>,
    fixture: &LayoutFixture,
    text: &str,
) {
    for character in text.chars() {
        let (vkey, scancode, shift) = key_for_char(fixture, character);
        engine
            .set_modifiers(ModifierState {
                shift,
                ..ModifierState::default()
            })
            .unwrap();
        client.send_events(&engine.drain());
        let event = KeyEvent::new(vkey, scancode, false);
        engine.key_down(event).unwrap();
        engine.key_up(event).unwrap();
        client.send_events(&engine.drain());
    }
    engine.set_modifiers(ModifierState::default()).unwrap();
    client.send_events(&engine.drain());
}

fn fixture_connection() -> Option<FixtureClient> {
    let Ok(addr) = std::env::var(FIXTURE_ADDR_ENV) else {
        println!(
            "skipping Linux input fixture test: set {FIXTURE_ADDR_ENV}=host:port with \
             tests/fixtures/linux_input_fixture.py running on a disposable Xvfb display"
        );
        return None;
    };
    Some(FixtureClient::connect(&addr))
}

fn fixture_scenarios() -> Option<(FixtureClient, InputEngine<LayoutFixture>, LayoutFixture)> {
    let client = fixture_connection()?;
    let fixture = LayoutFixture::us();
    let engine = fixture_engine(fixture.clone());
    Some((client, engine, fixture))
}

#[test]
fn win32_layout_adapter_is_callable() {
    // Hosted Windows runners have no interactive desktop requirement for
    // GetKeyboardLayout/ToUnicodeEx with an injected keyboard state.
    let layout = Win32Layout::active();
    let _ = layout.hkl();
    let _ = layout.translate(0x1e, vk::A, ModifierState::default());
    layout.clear_dead_key();
    assert_eq!(layout.pending_dead(), None);
    let state = windows_modifier_state();
    let _ = (state.shift, state.control, state.alt, state.caps_lock);
}

#[test]
fn win32_layout_adapter_types_space_at_linux_fixture() {
    let Some(mut client) = fixture_connection() else {
        return;
    };
    client.reset();
    let mut engine: InputEngine<Win32Layout> = InputEngine::new(Win32Layout::active(), 256);
    engine.set_view(
        PixelSize::new(320, 200),
        ViewMetrics::new(PixelSize::new(320, 200), Dpi::STANDARD),
    );
    engine.focus_gained();
    engine.set_modifiers(ModifierState::default()).unwrap();
    map_windows_key_event(&mut engine, vk::SPACE, 0x39, false, true).unwrap();
    client.send_events(&engine.drain());
    map_windows_key_event(&mut engine, vk::SPACE, 0x39, false, false).unwrap();
    client.send_events(&engine.drain());
    assert_eq!(client.text(), " ");
    let observed = client.observed();
    assert_eq!(observed.int("held_keys"), 0);
    assert_eq!(observed.int("x11_keys_down"), 0);
}

#[test]
fn typed_text_arrives_at_linux_fixture() {
    let Some((mut client, mut engine, fixture)) = fixture_scenarios() else {
        return;
    };
    client.reset();
    type_text_with_layout(&mut client, &mut engine, &fixture, "Hi, zoo!");
    assert_eq!(client.text(), "Hi, zoo!");
    let observed = client.observed();
    assert_eq!(observed.text(), "Hi, zoo!");
    assert_eq!(observed.int("x11_keys_down"), 0);
    assert_eq!(observed.int("held_keys"), 0);
}

#[test]
fn shortcuts_and_modifiers_arrive_and_release_at_linux_fixture() {
    let Some((mut client, mut engine, _fixture)) = fixture_scenarios() else {
        return;
    };
    client.reset();
    engine
        .set_modifiers(ModifierState {
            shift: true,
            control: true,
            ..ModifierState::default()
        })
        .unwrap();
    let c = KeyEvent::new(vk::C, 0x2e, false);
    engine.key_down(c).unwrap();
    client.send_events(&engine.drain());

    let held = client.observed();
    assert_eq!(held.int("held_keys"), 3);
    assert_eq!(held.int("x11_keys_down"), 3);
    let press_log = held.log("key_press_log");
    assert!(
        press_log.contains(&0xffe1),
        "Shift_L press missing: {press_log:?}"
    );
    assert!(
        press_log.contains(&0xffe3),
        "Control_L press missing: {press_log:?}"
    );
    assert!(
        press_log.contains(&u32::from('C')),
        "Shift-held C press missing: {press_log:?}"
    );

    engine.key_up(c).unwrap();
    engine.set_modifiers(ModifierState::default()).unwrap();
    client.send_events(&engine.drain());
    let released = client.observed();
    assert_eq!(released.int("held_keys"), 0);
    assert_eq!(released.int("x11_keys_down"), 0);
    let release_log = released.log("key_release_log");
    assert!(release_log.contains(&u32::from('C')));
    assert!(release_log.contains(&0xffe3));
    assert!(release_log.contains(&0xffe1));
}

#[test]
fn clicks_drags_and_wheel_arrive_at_linux_fixture() {
    let Some((mut client, mut engine, _fixture)) = fixture_scenarios() else {
        return;
    };
    client.reset();
    engine
        .pointer_button(50, 50, PointerButton::Left, true)
        .unwrap();
    engine
        .pointer_button(50, 50, PointerButton::Left, false)
        .unwrap();
    engine
        .pointer_button(20, 30, PointerButton::Left, true)
        .unwrap();
    engine.pointer_motion(100, 80).unwrap();
    engine
        .pointer_button(100, 80, PointerButton::Left, false)
        .unwrap();
    engine
        .pointer_button(150, 60, PointerButton::Right, true)
        .unwrap();
    engine
        .pointer_button(150, 60, PointerButton::Right, false)
        .unwrap();
    engine.pointer_wheel(150, 60, 0, 120).unwrap();
    engine.pointer_wheel(150, 60, 0, -120).unwrap();
    client.send_events(&engine.drain());

    let observed = client.observed();
    assert_eq!(observed.int("buttons_pressed"), 5);
    assert_eq!(observed.int("buttons_released"), 5);
    assert_eq!(observed.int("wheel_up"), 1);
    assert_eq!(observed.int("wheel_down"), 1);
    assert_eq!(observed.int("drag_x"), 100);
    assert_eq!(observed.int("drag_y"), 80);
    assert_eq!(observed.int("pointer_x"), 150);
    assert_eq!(observed.int("pointer_y"), 60);
    assert_eq!(observed.int("held_buttons"), 0);
    assert_eq!(observed.int("x11_buttons_down"), 0);
}

#[test]
fn focus_loss_releases_held_input_at_linux_fixture() {
    let Some((mut client, mut engine, _fixture)) = fixture_scenarios() else {
        return;
    };
    client.reset();
    engine
        .set_modifiers(ModifierState {
            shift: true,
            control: true,
            ..ModifierState::default()
        })
        .unwrap();
    engine.key_down(KeyEvent::new(vk::A, 0x1e, false)).unwrap();
    engine
        .pointer_button(40, 40, PointerButton::Left, true)
        .unwrap();
    client.send_events(&engine.drain());

    let held = client.observed();
    assert_eq!(held.int("held_keys"), 3);
    assert_eq!(held.int("held_buttons"), 1);
    assert_eq!(held.int("x11_keys_down"), 3);
    assert_eq!(held.int("x11_buttons_down"), 1);

    engine.focus_lost().unwrap();
    client.send_events(&engine.drain());
    let released = client.observed();
    assert_eq!(released.int("held_keys"), 0);
    assert_eq!(released.int("held_buttons"), 0);
    assert_eq!(released.int("x11_keys_down"), 0);
    assert_eq!(released.int("x11_buttons_down"), 0);
    let release_log = released.log("key_release_log");
    assert!(release_log.contains(&u32::from('A')));
    assert!(release_log.contains(&0xffe3));
    assert!(release_log.contains(&0xffe1));
}
