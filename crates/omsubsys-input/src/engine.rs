//! Testable input engine used by the Windows viewer host.

use crate::keys::{
    GuestModifiers, KeyStroke, ModifierState, char_to_stroke, compose_dead, dead_spacing,
    is_lock_vkey, is_modifier_vkey, keysym_for_vkey, keysyms, normalize_dead,
    preserves_pending_dead_key,
};
use crate::layout::{KeyboardLayout, RawTranslation};
use crate::pointer::{
    MAX_WHEEL_NOTCHES_PER_EVENT, PixelPoint, PixelSize, PointerButton, PointerMapper, ViewMetrics,
    WHEEL_DELTA,
};
use crate::queue::{DEFAULT_QUEUE_CAPACITY, InputQueue};
use crate::state::{HeldKey, InputState, KeyEvent};
use x11_bridge_protocol::messages::Input;

/// Result of offering host input to the engine.
pub type InputResult = Result<(), UnsupportedInput>;

/// Host input the engine refuses to send incorrectly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnsupportedInput {
    /// Full IME composition is unsupported; composition keys are suppressed
    /// until the caller commits final text through `text_input`.
    ImeComposition,
    /// Character cannot be represented by a US level-zero keysym.
    Character(char),
    /// No layout character or bridge navigation/function keysym exists.
    UnknownKey { vkey: u16, scancode: u16 },
    /// Side mouse buttons have no bridge-safe X11 core button number.
    PointerButton(PointerButton),
    /// Horizontal wheel events are rejected because the pinned agent accepts
    /// only core buttons 1 through 5 and treats 6/7 as a protocol error.
    HorizontalWheel,
    /// No frame/view metrics have been installed yet.
    NoFrame,
    /// Pointer is in the letterbox margin or outside the rendered frame.
    OutsideFrame,
    /// Window is not focused.
    NotFocused,
    /// Window is hidden.
    Hidden,
    /// Window detached; input is permanently ignored until reset.
    Detached,
    /// A protocol error occurred; input is ignored until reset.
    ProtocolError,
    /// Ordered input queue is full; high-priority releases were queued and
    /// the caller must drain before sending more input.
    QueueOverflow,
}

impl std::fmt::Display for UnsupportedInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ImeComposition => write!(f, "IME composition is unsupported"),
            Self::Character(c) => write!(f, "character {c:?} is not bridge-representable"),
            Self::UnknownKey { vkey, scancode } => {
                write!(f, "unknown key vkey=0x{vkey:02x} scancode=0x{scancode:02x}")
            }
            Self::PointerButton(button) => write!(f, "pointer button {button:?} is unsupported"),
            Self::HorizontalWheel => write!(f, "horizontal wheel is unsupported"),
            Self::NoFrame => write!(f, "no remote frame geometry"),
            Self::OutsideFrame => write!(f, "pointer outside rendered frame"),
            Self::NotFocused => write!(f, "window is not focused"),
            Self::Hidden => write!(f, "window is hidden"),
            Self::Detached => write!(f, "window is detached"),
            Self::ProtocolError => write!(f, "input blocked after protocol error"),
            Self::QueueOverflow => write!(f, "input queue overflowed; drain releases"),
        }
    }
}

impl std::error::Error for UnsupportedInput {}

/// Stateful keyboard/pointer mapper and bounded bridge input queue.
pub struct InputEngine<L: KeyboardLayout> {
    layout: L,
    queue: InputQueue,
    state: InputState,
    pointer: Option<PointerMapper>,
    last_client: Option<(i32, i32)>,
    last_mapped: Option<PixelPoint>,
    wheel_y_accum: i32,
}

impl<L: KeyboardLayout> InputEngine<L> {
    /// Creates an unfocused engine with a bounded ordered queue.
    pub fn new(layout: L, queue_capacity: usize) -> Self {
        Self {
            layout,
            queue: InputQueue::new(queue_capacity),
            state: InputState::new(),
            pointer: None,
            last_client: None,
            last_mapped: None,
            wheel_y_accum: 0,
        }
    }

    /// Creates an engine with [`DEFAULT_QUEUE_CAPACITY`].
    pub fn with_default_queue(layout: L) -> Self {
        Self::new(layout, DEFAULT_QUEUE_CAPACITY)
    }

    pub fn layout(&self) -> &L {
        &self.layout
    }

    /// Replaces the active layout (for example after `WM_INPUTLANGCHANGE`) and
    /// cancels any pending dead-key state from the old layout.
    pub fn set_layout(&mut self, layout: L) {
        if self.state.layout_dead {
            self.layout.clear_dead_key();
        }
        self.layout = layout;
        self.state.pending_dead = None;
        self.state.layout_dead = false;
    }

    pub fn state(&self) -> &InputState {
        &self.state
    }

    pub fn queue_capacity(&self) -> usize {
        self.queue.capacity()
    }

    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_overflowed(&self) -> bool {
        self.queue.is_overflowed()
    }

    pub fn last_frame_point(&self) -> Option<PixelPoint> {
        self.last_mapped
    }

    pub fn last_client_position(&self) -> Option<(i32, i32)> {
        self.last_client
    }

    /// Installs the current remote frame size and physical-pixel client metrics.
    pub fn set_view(&mut self, frame: PixelSize, metrics: ViewMetrics) {
        self.pointer = Some(PointerMapper::new(frame, metrics));
        self.last_mapped = None;
        self.wheel_y_accum = 0;
        self.queue.clear_pending_motion();
    }

    /// Takes all queued bridge input in sending order and clears overflow.
    pub fn drain(&mut self) -> Vec<Input> {
        self.queue.drain()
    }

    pub fn drain_into(&mut self, out: &mut Vec<Input>) {
        self.queue.drain_into(out);
    }

    /// Resets terminal/error state for a fresh connection or window.
    ///
    /// Clears any layout-owned pending dead key and drops the installed
    /// `PointerMapper` view; the caller installs the new frame/view with
    /// `set_view` after reconnect.
    pub fn reset(&mut self) {
        let capacity = self.queue.capacity();
        self.layout.clear_dead_key();
        self.queue = InputQueue::new(capacity);
        self.state = InputState::new();
        self.pointer = None;
        self.last_client = None;
        self.last_mapped = None;
        self.wheel_y_accum = 0;
    }

    fn ready(&self) -> InputResult {
        if self.state.detached {
            return Err(UnsupportedInput::Detached);
        }
        if self.state.faulted {
            return Err(UnsupportedInput::ProtocolError);
        }
        if self.queue.is_overflowed() {
            return Err(UnsupportedInput::QueueOverflow);
        }
        if !self.state.visible {
            return Err(UnsupportedInput::Hidden);
        }
        if !self.state.focused {
            return Err(UnsupportedInput::NotFocused);
        }
        Ok(())
    }

    fn trigger_overflow(&mut self) -> InputResult {
        self.queue.clear_pending_motion();
        self.wheel_y_accum = 0;
        self.last_mapped = None;
        self.cancel_pending_dead();
        let releases = self.state.release_events();
        for event in releases {
            self.queue.push_priority(event);
        }
        self.queue.mark_overflowed();
        Err(UnsupportedInput::QueueOverflow)
    }

    fn commit_events(&mut self, events: Vec<Input>) -> InputResult {
        if events.is_empty() {
            return Ok(());
        }
        if self.queue.push_batch(&events) {
            Ok(())
        } else {
            self.trigger_overflow()
        }
    }

    /// Shift requirement of the latest visible held key: a character key
    /// contributes its character Shift requirement, a named navigation/
    /// function/keypad key contributes host Shift, and suppressed entries are
    /// skipped. This stack rule restores the right Shift state when a rollover
    /// key is released after another key with a different requirement.
    fn desired_shift_for(&self, host_shift: bool) -> bool {
        for key in self.state.held_keys.iter().rev() {
            if let Some(required) = key.char_shift {
                return required;
            }
            if key.uses_host_shift {
                return host_shift;
            }
        }
        host_shift
    }

    fn desired_shift(&self) -> bool {
        self.desired_shift_for(self.state.modifiers.shift)
    }

    /// Cancels both engine-owned fixture dead state and any layout-owned
    /// pending dead key (Windows layout state).
    fn cancel_pending_dead(&mut self) {
        if self.state.layout_dead {
            self.layout.clear_dead_key();
            self.state.layout_dead = false;
        }
        self.state.pending_dead = None;
    }

    fn apply_guest_shift(&mut self, events: &mut Vec<Input>, target: bool) {
        if self.state.guest_modifiers.shift != target {
            events.push(Input::Key {
                keysym: keysyms::SHIFT_L,
                pressed: target,
            });
            self.state.guest_modifiers.shift = target;
        }
    }

    fn keysym_active(&self, keysym: u32) -> bool {
        self.state
            .held_keys
            .iter()
            .any(|key| key.emitted && key.keysym == keysym)
    }

    fn queue_frame_motion(&mut self, point: PixelPoint) {
        if self.last_mapped != Some(point) {
            self.last_mapped = Some(point);
            self.queue.push_motion(point.x, point.y);
        }
    }

    /// Updates host modifier state and emits explicit guest modifier presses
    /// or releases. Duplicate states emit nothing.
    ///
    /// Shift and Caps Lock changes preserve pending dead-key composition so the
    /// next character composes with updated case (for example dead acute +
    /// Shift + E -> composed `É`). Ctrl, Alt, AltGr, Meta/Super and Num Lock
    /// changes are non-character transitions and cancel pending dead state.
    /// State is committed only after the event batch is queued so an overflow
    /// release batch reflects the previously held modifiers.
    pub fn set_modifiers(&mut self, modifiers: ModifierState) -> InputResult {
        self.ready()?;
        if !self.state.modifiers.preserves_pending_dead(modifiers) {
            self.cancel_pending_dead();
        }
        let targets = modifiers.guest_targets();
        let shift_target = self.desired_shift_for(modifiers.shift);
        let previous = self.state.guest_modifiers;
        let mut events = Vec::new();
        if previous.shift != shift_target {
            events.push(Input::Key {
                keysym: keysyms::SHIFT_L,
                pressed: shift_target,
            });
        }
        if previous.control != targets.control {
            events.push(Input::Key {
                keysym: keysyms::CONTROL_L,
                pressed: targets.control,
            });
        }
        if previous.alt != targets.alt {
            events.push(Input::Key {
                keysym: keysyms::ALT_L,
                pressed: targets.alt,
            });
        }
        if previous.meta != targets.meta {
            events.push(Input::Key {
                keysym: keysyms::SUPER_L,
                pressed: targets.meta,
            });
        }
        self.commit_events(events)?;
        self.state.modifiers = modifiers;
        self.state.guest_modifiers = GuestModifiers {
            shift: shift_target,
            control: targets.control,
            alt: targets.alt,
            meta: targets.meta,
        };
        Ok(())
    }

    /// Handles a Windows key press (including host auto-repeat messages).
    /// Duplicate key-downs for a held physical key are ignored. Call
    /// `set_modifiers` with the current host snapshot for modifiers and locks.
    pub fn key_down(&mut self, event: KeyEvent) -> InputResult {
        self.ready()?;
        if self.state.ime_composing {
            return Err(UnsupportedInput::ImeComposition);
        }
        if self.state.held_keys.iter().any(|key| key.physical == event) {
            return Ok(());
        }
        if is_modifier_vkey(event.vkey) || is_lock_vkey(event.vkey) {
            if !preserves_pending_dead_key(event.vkey) {
                self.cancel_pending_dead();
            }
            return Ok(());
        }
        if let Some(keysym) = keysym_for_vkey(event.vkey, event.extended) {
            self.cancel_pending_dead();
            return self.press_named_key(event, keysym);
        }
        let modifiers = self.state.modifiers;
        let translation = if modifiers.is_shortcut() {
            // A shortcut key is not a dead-key base character; cancel pending
            // dead state so Ctrl+C still behaves as Ctrl+C after a dead key.
            self.cancel_pending_dead();
            self.layout
                .translate(event.scancode, event.vkey, modifiers.without_shortcuts())
        } else {
            self.layout.translate(event.scancode, event.vkey, modifiers)
        };
        match translation {
            RawTranslation::None => {
                self.cancel_pending_dead();
                self.state.held_keys.push(HeldKey::suppressed(event));
                Err(UnsupportedInput::UnknownKey {
                    vkey: event.vkey,
                    scancode: event.scancode,
                })
            }
            RawTranslation::DeadLayout => {
                self.state.pending_dead = None;
                self.state.layout_dead = true;
                self.state.held_keys.push(HeldKey::suppressed(event));
                Ok(())
            }
            RawTranslation::Dead(dead) => {
                if self.state.layout_dead {
                    self.layout.clear_dead_key();
                    self.state.layout_dead = false;
                }
                self.state.pending_dead = Some(normalize_dead(dead));
                self.state.held_keys.push(HeldKey::suppressed(event));
                Ok(())
            }
            RawTranslation::Text(text) => {
                if self.state.layout_dead {
                    self.layout.clear_dead_key();
                    self.state.layout_dead = false;
                }
                self.press_text(event, &text)
            }
        }
    }

    /// Handles a Windows key release. Duplicate releases for unknown or
    /// already released keys are ignored.
    pub fn key_up(&mut self, event: KeyEvent) -> InputResult {
        self.ready()?;
        if is_modifier_vkey(event.vkey) || is_lock_vkey(event.vkey) {
            if !preserves_pending_dead_key(event.vkey) {
                self.cancel_pending_dead();
            }
            return Ok(());
        }
        let Some(index) = self
            .state
            .held_keys
            .iter()
            .position(|key| key.physical == event)
        else {
            return Ok(());
        };
        let held = self.state.held_keys.remove(index);
        if !held.emitted || held.keysym == 0 {
            return Ok(());
        }
        let mut events = vec![Input::Key {
            keysym: held.keysym,
            pressed: false,
        }];
        let target = self.desired_shift();
        self.apply_guest_shift(&mut events, target);
        self.commit_events(events)
    }

    fn press_named_key(&mut self, event: KeyEvent, keysym: u32) -> InputResult {
        if self.keysym_active(keysym) {
            self.state.held_keys.push(HeldKey::suppressed(event));
            return Ok(());
        }
        let mut events = Vec::new();
        // Navigation/function keys use the host Shift modifier, not a
        // synthetic Shift held for a Caps Lock character rollover.
        let target = self.state.modifiers.shift;
        self.apply_guest_shift(&mut events, target);
        events.push(Input::Key {
            keysym,
            pressed: true,
        });
        self.commit_events(events)?;
        self.state.held_keys.push(HeldKey {
            physical: event,
            keysym,
            emitted: true,
            char_shift: None,
            uses_host_shift: true,
        });
        Ok(())
    }

    fn press_text(&mut self, event: KeyEvent, text: &str) -> InputResult {
        let mut chars: Vec<char> = Vec::new();
        if let Some(dead) = self.state.pending_dead.take() {
            let mut iter = text.chars();
            if let Some(first) = iter.next() {
                if let Some(composed) = compose_dead(dead, first) {
                    chars.push(composed);
                } else {
                    chars.push(dead_spacing(dead));
                    chars.push(first);
                }
                chars.extend(iter);
            } else {
                chars.push(dead_spacing(dead));
            }
        } else {
            chars.extend(text.chars());
        }
        if chars.is_empty() {
            self.state.held_keys.push(HeldKey::suppressed(event));
            return Ok(());
        }
        let mut strokes: Vec<KeyStroke> = Vec::with_capacity(chars.len());
        for c in chars {
            match char_to_stroke(c) {
                Some(stroke) => strokes.push(stroke),
                None => {
                    self.state.held_keys.push(HeldKey::suppressed(event));
                    return Err(UnsupportedInput::Character(c));
                }
            }
        }
        if strokes.len() == 1 {
            self.press_single_stroke(event, strokes[0])
        } else {
            self.tap_strokes(event, &strokes)
        }
    }

    fn press_single_stroke(&mut self, event: KeyEvent, stroke: KeyStroke) -> InputResult {
        if self.keysym_active(stroke.keysym) {
            self.state.held_keys.push(HeldKey {
                physical: event,
                keysym: stroke.keysym,
                emitted: false,
                char_shift: None,
                uses_host_shift: false,
            });
            return Ok(());
        }
        let mut events = Vec::new();
        // The new stroke always wins over previously held rollover keys: emit
        // the Shift state required by this character before its key press.
        self.apply_guest_shift(&mut events, stroke.shift);
        events.push(Input::Key {
            keysym: stroke.keysym,
            pressed: true,
        });
        self.commit_events(events)?;
        self.state.held_keys.push(HeldKey {
            physical: event,
            keysym: stroke.keysym,
            emitted: true,
            char_shift: Some(stroke.shift),
            uses_host_shift: false,
        });
        Ok(())
    }

    fn tap_strokes(&mut self, event: KeyEvent, strokes: &[KeyStroke]) -> InputResult {
        self.state.held_keys.push(HeldKey::suppressed(event));
        let mut events = Vec::with_capacity(strokes.len() * 4 + 1);
        for stroke in strokes {
            self.apply_guest_shift(&mut events, stroke.shift);
            events.push(Input::Key {
                keysym: stroke.keysym,
                pressed: true,
            });
            events.push(Input::Key {
                keysym: stroke.keysym,
                pressed: false,
            });
        }
        let target = self.desired_shift();
        self.apply_guest_shift(&mut events, target);
        self.commit_events(events)
    }

    /// Types committed text (for example an IME result or clipboard fallback)
    /// as level-zero base keysyms with explicit Shift taps. All characters are
    /// validated first so unsupported text is never partially sent.
    pub fn text_input(&mut self, text: &str) -> InputResult {
        self.ready()?;
        if self.state.ime_composing {
            return Err(UnsupportedInput::ImeComposition);
        }
        self.cancel_pending_dead();
        if text.is_empty() {
            return Ok(());
        }
        let mut strokes = Vec::new();
        for c in text.chars() {
            match char_to_stroke(c) {
                Some(stroke) => strokes.push(stroke),
                None => return Err(UnsupportedInput::Character(c)),
            }
        }
        let mut events = Vec::with_capacity(strokes.len() * 4 + 1);
        for stroke in strokes {
            self.apply_guest_shift(&mut events, stroke.shift);
            events.push(Input::Key {
                keysym: stroke.keysym,
                pressed: true,
            });
            events.push(Input::Key {
                keysym: stroke.keysym,
                pressed: false,
            });
        }
        let target = self.desired_shift();
        self.apply_guest_shift(&mut events, target);
        self.commit_events(events)
    }

    /// Marks unsupported full IME composition active or finished. While active
    /// key presses are suppressed and reported as `ImeComposition`.
    pub fn set_ime_composing(&mut self, composing: bool) {
        self.state.ime_composing = composing;
        if composing {
            self.cancel_pending_dead();
        }
    }

    /// Maps physical client pointer motion. Motion in letterbox margins is
    /// ignored unless a pointer button is held, in which case it clamps to the
    /// frame edge to keep drags alive.
    pub fn pointer_motion(&mut self, client_x: i32, client_y: i32) -> InputResult {
        self.ready()?;
        self.last_client = Some((client_x, client_y));
        let Some(mapper) = self.pointer else {
            return Err(UnsupportedInput::NoFrame);
        };
        let dragging = !self.state.held_buttons.is_empty();
        let mapped = if dragging {
            mapper.map_clamped(client_x, client_y)
        } else {
            mapper.map_inside(client_x, client_y)
        };
        let Some(point) = mapped else {
            return Ok(());
        };
        self.queue_frame_motion(point);
        Ok(())
    }

    /// Handles a host pointer button press or release. Presses must land
    /// inside the rendered frame; releases and drags clamp to the frame edge.
    pub fn pointer_button(
        &mut self,
        client_x: i32,
        client_y: i32,
        button: PointerButton,
        pressed: bool,
    ) -> InputResult {
        self.ready()?;
        let Some(number) = button.x11_button() else {
            return Err(UnsupportedInput::PointerButton(button));
        };
        let Some(mapper) = self.pointer else {
            return Err(UnsupportedInput::NoFrame);
        };
        self.last_client = Some((client_x, client_y));
        if pressed {
            if self.state.held_buttons.contains(&number) {
                return Ok(());
            }
            let Some(point) = mapper.map_inside(client_x, client_y) else {
                return Err(UnsupportedInput::OutsideFrame);
            };
            self.queue_frame_motion(point);
            let events = [Input::Button {
                button: number,
                pressed: true,
            }];
            if !self.queue.push_batch(&events) {
                return self.trigger_overflow();
            }
            // Record the held button only after the press batch is queued so
            // overflow releases never emit a release for an unsent press.
            self.state.held_buttons.push(number);
            Ok(())
        } else {
            let Some(index) = self.state.held_buttons.iter().position(|b| *b == number) else {
                return Ok(());
            };
            // Release the engine's held state before attempting to queue the
            // release batch, matching `key_up`. If `push_batch` fails and
            // `trigger_overflow` synthesizes releases from remaining state,
            // this button is not released twice; `ReleaseAll` covers it.
            self.state.held_buttons.remove(index);
            if let Some(point) = mapper.map_clamped(client_x, client_y) {
                self.queue_frame_motion(point);
            }
            let events = [Input::Button {
                button: number,
                pressed: false,
            }];
            if !self.queue.push_batch(&events) {
                return self.trigger_overflow();
            }
            Ok(())
        }
    }

    /// Handles a Windows wheel event in `WHEEL_DELTA` (120) units.
    ///
    /// Vertical wheel notches emit X11 buttons 4 (up, positive delta) and 5
    /// (down, negative delta) as immediate press/release pairs. Sub-notch
    /// touchpad deltas accumulate. Letterbox margins ignore wheel input.
    /// Each event has a cap on whole notches to keep the queue bounded.
    /// Horizontal deltas are rejected because the
    /// pinned bridge agent accepts only core buttons 1 through 5.
    pub fn pointer_wheel(
        &mut self,
        client_x: i32,
        client_y: i32,
        delta_x: i16,
        delta_y: i16,
    ) -> InputResult {
        self.ready()?;
        if delta_x != 0 {
            return Err(UnsupportedInput::HorizontalWheel);
        }
        if delta_y == 0 {
            return Ok(());
        }
        let Some(mapper) = self.pointer else {
            return Err(UnsupportedInput::NoFrame);
        };
        self.last_client = Some((client_x, client_y));
        let Some(point) = mapper.map_inside(client_x, client_y) else {
            return Err(UnsupportedInput::OutsideFrame);
        };
        let total = self.wheel_y_accum + i32::from(delta_y);
        let signed_notches = total / WHEEL_DELTA;
        let max_notches = MAX_WHEEL_NOTCHES_PER_EVENT as i32;
        let clamped_notches = signed_notches.clamp(-max_notches, max_notches);
        let notches = clamped_notches.unsigned_abs();
        // Keep both the sub-notch remainder and any whole notches beyond the
        // per-event cap so a later wheel event emits them instead of dropping
        // guest scroll input.
        self.wheel_y_accum = total - clamped_notches * WHEEL_DELTA;
        if notches == 0 {
            return Ok(());
        }
        let button = if clamped_notches > 0 { 4 } else { 5 };
        let mut events = Vec::with_capacity(notches as usize * 2);
        for _ in 0..notches {
            events.push(Input::Button {
                button,
                pressed: true,
            });
            events.push(Input::Button {
                button,
                pressed: false,
            });
        }
        self.queue_frame_motion(point);
        if self.queue.push_batch(&events) {
            Ok(())
        } else {
            self.trigger_overflow()
        }
    }

    /// Marks the window focused. Input is ignored while unfocused.
    pub fn focus_gained(&mut self) {
        if self.state.detached || self.state.faulted {
            return;
        }
        self.state.focused = true;
    }

    /// Marks focus loss and appends synthetic release-all events.
    pub fn focus_lost(&mut self) -> InputResult {
        if !self.state.focused {
            return Ok(());
        }
        self.state.focused = false;
        self.append_release_all();
        Ok(())
    }

    /// Shows the window again after it was hidden.
    pub fn window_shown(&mut self) {
        if self.state.detached || self.state.faulted {
            return;
        }
        self.state.visible = true;
    }

    /// Marks the window hidden (minimised/unmapped) and releases held input.
    pub fn window_hidden(&mut self) -> InputResult {
        if !self.state.visible {
            return Ok(());
        }
        self.state.visible = false;
        self.append_release_all();
        Ok(())
    }

    /// Marks the window detached and releases held input. Terminal until
    /// [`InputEngine::reset`].
    pub fn detach(&mut self) -> InputResult {
        if self.state.detached {
            return Ok(());
        }
        self.state.detached = true;
        self.state.focused = false;
        self.state.visible = false;
        self.append_release_all();
        Ok(())
    }

    /// Handles a bridge/protocol error by releasing held input and blocking
    /// further input until [`InputEngine::reset`].
    pub fn protocol_error(&mut self) -> InputResult {
        if self.state.faulted {
            return Ok(());
        }
        self.state.faulted = true;
        self.state.focused = false;
        self.append_release_all();
        Ok(())
    }

    fn append_release_all(&mut self) {
        self.queue.clear_pending_motion();
        self.wheel_y_accum = 0;
        self.last_mapped = None;
        self.cancel_pending_dead();
        let events = self.state.release_events();
        for event in events {
            self.queue.push_priority(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::LayoutFixture;

    #[test]
    fn pointer_release_overflow_does_not_duplicate_button_release() {
        let mut engine = InputEngine::new(LayoutFixture::us(), 3);
        engine.set_view(
            PixelSize::new(320, 200),
            ViewMetrics::new(
                PixelSize::new(320, 200),
                omsubsys_core::geometry::Dpi::STANDARD,
            ),
        );
        engine.focus_gained();
        engine
            .pointer_button(10, 10, PointerButton::Left, true)
            .unwrap();
        engine
            .pointer_button(10, 10, PointerButton::Right, true)
            .unwrap();
        assert_eq!(engine.queue_len(), 3);
        assert_eq!(engine.state().held_buttons(), &[1, 3]);

        assert_eq!(
            engine.pointer_button(10, 10, PointerButton::Left, false),
            Err(UnsupportedInput::QueueOverflow)
        );
        assert!(!engine.state().has_held_input());
        let events = engine.drain();
        let button_one_releases = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    Input::Button {
                        button: 1,
                        pressed: false
                    }
                )
            })
            .count();
        assert_eq!(button_one_releases, 0, "release must not be duplicated");
        assert_eq!(events.last(), Some(&Input::ReleaseAll));
    }

    #[test]
    fn wheel_excess_notches_are_preserved_for_later_events() {
        let mut engine = InputEngine::new(LayoutFixture::us(), 128);
        engine.set_view(
            PixelSize::new(320, 200),
            ViewMetrics::new(
                PixelSize::new(320, 200),
                omsubsys_core::geometry::Dpi::STANDARD,
            ),
        );
        engine.focus_gained();
        engine.pointer_wheel(10, 10, 0, 15 * 120).unwrap();
        let first = engine.drain();
        let pressed = first
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    Input::Button {
                        button: 4,
                        pressed: true
                    }
                )
            })
            .count();
        assert_eq!(pressed, MAX_WHEEL_NOTCHES_PER_EVENT as usize);
        engine.pointer_wheel(10, 10, 0, 120).unwrap();
        let second = engine.drain();
        let pressed = second
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    Input::Button {
                        button: 4,
                        pressed: true
                    }
                )
            })
            .count();
        assert_eq!(pressed, 6, "excess notches plus the new notch");
    }
}
