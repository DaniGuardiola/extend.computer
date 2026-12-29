//! Turns wire events into input device events and remembers everything it
//! holds down, so every exit path can release it.
use crate::{
    keys,
    pointer::{Motion, Pointer, Screens},
};
use anyhow::{bail, ensure, Result};
use extend_computer_agent::input::InputEvent;
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

pub const EV_KEY: u16 = 1;
pub const EV_REL: u16 = 2;
pub const EV_ABS: u16 = 3;
pub const REL_X: u16 = 0;
pub const REL_Y: u16 = 1;
pub const REL_HWHEEL: u16 = 6;
pub const REL_WHEEL: u16 = 8;
pub const REL_WHEEL_HI_RES: u16 = 11;
pub const REL_HWHEEL_HI_RES: u16 = 12;
pub const ABS_X: u16 = 0;
pub const ABS_Y: u16 = 1;
/// Left, right and middle, in the wire's order.
pub const BUTTONS: [u16; 3] = [0x110, 0x111, 0x112];

/// High-resolution wheel units in one notch.
const NOTCH: i32 = 120;
/// Scrolling arrives as macOS pixels. A wheel notch counts as 10 of them. An
/// Apple trackpad sends the pixels its content should move, which takes 60 or
/// more of them to be worth a notch here.
const NOTCH_PIXELS: i32 = 10;
const WHEEL_PER_PIXEL: i32 = NOTCH / NOTCH_PIXELS;
const TRACKPAD_PER_PIXEL: i32 = NOTCH / 60;
/// Scroll events further apart belong to separate gestures.
const GESTURE_GAP: Duration = Duration::from_millis(500);

/// One evdev event: type, code and value.
pub type Event = (u16, u16, i32);

/// X11 reports how far each wheel has turned in total, so when the pointer has
/// just arrived, Steam and other apps take the first turn only as the place to
/// count from. This one, too small to see, is theirs to lose.
const FIRST_TURN: [Event; 2] = [
    (EV_REL, REL_WHEEL_HI_RES, 1),
    (EV_REL, REL_HWHEEL_HI_RES, 1),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    Keyboard,
    Pointer,
}

pub trait Output {
    /// Applies events that happen at once.
    fn send(&mut self, device: Device, events: &[Event]) -> Result<()>;
}

/// The output of a dry run.
pub struct Discard;
impl Output for Discard {
    fn send(&mut self, _: Device, _: &[Event]) -> Result<()> {
        Ok(())
    }
}

/// Whole notches for apps that don't read the high-resolution wheel.
#[derive(Default)]
struct Wheel {
    remainder: i32,
}
impl Wheel {
    fn notches(&mut self, units: i32) -> i32 {
        if self.remainder.signum() == -units.signum() {
            self.remainder = 0;
        }
        let total = self.remainder + units;
        self.remainder = total % NOTCH;
        total / NOTCH
    }
}

/// What the controlling device sends when it scrolls.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ScrollUnit {
    /// Notches from a wheel and content pixels from a trackpad.
    #[default]
    Mixed,
    /// Notches and parts of them from every device, as Windows does.
    Notches,
}

/// Tells a trackpad from a wheel, which the wire doesn't: only a trackpad sends
/// anything but whole notches.
#[derive(Default)]
struct Gesture {
    unit: ScrollUnit,
    last: Option<Instant>,
    trackpad: bool,
}
impl Gesture {
    fn per_pixel(&mut self, dx: i32, dy: i32, now: Instant) -> i32 {
        if self.unit == ScrollUnit::Notches {
            return WHEEL_PER_PIXEL;
        }
        let continues = self
            .last
            .replace(now)
            .is_some_and(|last| now.saturating_duration_since(last) < GESTURE_GAP);
        self.trackpad =
            (continues && self.trackpad) || [dx, dy].iter().any(|d| d % NOTCH_PIXELS != 0);
        if self.trackpad {
            TRACKPAD_PER_PIXEL
        } else {
            WHEEL_PER_PIXEL
        }
    }
}

pub struct Injector<O: Output, S: Screens> {
    output: O,
    screens: S,
    pointer: Pointer,
    vertical: Wheel,
    horizontal: Wheel,
    gesture: Gesture,
    keys: BTreeSet<u16>,
    /// Released because the connection stalled, though maybe still held.
    stalled: BTreeSet<u16>,
    buttons: BTreeSet<u8>,
    modifiers: u8,
    held_modifier_keys: Vec<u16>,
}

impl<O: Output, S: Screens> Injector<O, S> {
    pub fn new(output: O, screens: S, unit: ScrollUnit) -> Self {
        Self {
            output,
            screens,
            pointer: Pointer::default(),
            vertical: Wheel::default(),
            horizontal: Wheel::default(),
            gesture: Gesture {
                unit,
                ..Gesture::default()
            },
            keys: BTreeSet::new(),
            stalled: BTreeSet::new(),
            buttons: BTreeSet::new(),
            modifiers: 0,
            held_modifier_keys: Vec::new(),
        }
    }

    /// Moves to a normalized point on the screen.
    pub fn move_to(&mut self, x: f64, y: f64) -> Result<()> {
        ensure!(
            (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y),
            "Invalid pointer position"
        );
        let motion = self.pointer.move_to((x, y), Instant::now(), &self.screens);
        self.play(motion)
    }

    fn unpark(&mut self) -> Result<()> {
        let motion = self.pointer.unpark(Instant::now(), &self.screens);
        self.play(motion)
    }

    fn play(&mut self, motion: Option<Motion>) -> Result<()> {
        match motion {
            None => Ok(()),
            Some(Motion::Absolute(x, y)) => self
                .output
                .send(Device::Pointer, &[(EV_ABS, ABS_X, x), (EV_ABS, ABS_Y, y)]),
            Some(Motion::Relative(moves)) => moves.into_iter().try_for_each(|(dx, dy)| {
                self.output
                    .send(Device::Pointer, &[(EV_REL, REL_X, dx), (EV_REL, REL_Y, dy)])
            }),
        }
    }

    fn button(&mut self, button: u8, down: bool) -> Result<()> {
        // Ignore repeats so a held button is released exactly once.
        if down == self.buttons.contains(&button) {
            return Ok(());
        }
        self.unpark()?;
        let code = BUTTONS[usize::from(button)];
        self.output
            .send(Device::Pointer, &[(EV_KEY, code, down.into())])?;
        if down {
            self.buttons.insert(button);
        } else {
            self.buttons.remove(&button);
        }
        self.pointer.dragging = !self.buttons.is_empty();
        Ok(())
    }

    fn scroll(&mut self, dx: i32, dy: i32) -> Result<()> {
        let per_pixel = self.gesture.per_pixel(dx, dy, Instant::now());
        let mut events = Vec::new();
        let mut turn = |wheel: &mut Wheel, hi_res, legacy, units| {
            if units != 0 {
                events.push((EV_REL, hi_res, units));
                match wheel.notches(units) {
                    0 => {}
                    notches => events.push((EV_REL, legacy, notches)),
                }
            }
        };
        turn(
            &mut self.vertical,
            REL_WHEEL_HI_RES,
            REL_WHEEL,
            dy * per_pixel,
        );
        // macOS scrolls content left for positive dx; Linux tilts right.
        turn(
            &mut self.horizontal,
            REL_HWHEEL_HI_RES,
            REL_HWHEEL,
            -dx * per_pixel,
        );
        if events.is_empty() {
            return Ok(());
        }
        self.unpark()?;
        if self.pointer.first_scroll() {
            self.output.send(Device::Pointer, &FIRST_TURN)?;
        }
        self.output.send(Device::Pointer, &events)
    }

    fn key(&mut self, code: u16, down: bool, repeat: bool) -> Result<()> {
        // Keys with no Linux equivalent are accepted and dropped.
        let Some(key) = keys::mac_to_key(code) else {
            return Ok(());
        };
        // Compositors repeat held keys themselves. A repeat only matters for a
        // key that a stall released: it is still held after all.
        let stalled = self.stalled.remove(&key);
        if (repeat && !stalled) || down == self.keys.contains(&key) {
            return Ok(());
        }
        self.output
            .send(Device::Keyboard, &[(EV_KEY, key, down.into())])?;
        if down {
            self.keys.insert(key);
        } else {
            self.keys.remove(&key);
        }
        Ok(())
    }

    fn modifiers(&mut self, mask: u8) -> Result<()> {
        let wanted = keys::modifier_keys(mask);
        let held = &self.held_modifier_keys;
        // Release first so switching sides never holds both keys.
        let released = held.iter().filter(|key| !wanted.contains(key));
        let pressed = wanted.iter().filter(|key| !held.contains(key));
        let events: Vec<Event> = released
            .map(|&key| (EV_KEY, key, 0))
            .chain(pressed.map(|&key| (EV_KEY, key, 1)))
            .collect();
        if !events.is_empty() {
            self.output.send(Device::Keyboard, &events)?;
        }
        self.held_modifier_keys = wanted;
        self.modifiers = mask;
        Ok(())
    }

    /// Applies one wire event after the engine's own validation.
    pub fn event(&mut self, event: &InputEvent) -> Result<()> {
        event.validate()?;
        match event {
            InputEvent::Button { button, down, .. } => self.button(*button, *down),
            InputEvent::Scroll { dx, dy } => self.scroll(*dx, *dy),
            InputEvent::MacKey { code, down, repeat } => self.key(*code, *down, *repeat),
            InputEvent::Modifiers { mask } => self.modifiers(*mask),
            // A keyboard device types keys, not text, so READY doesn't offer it.
            InputEvent::Text { .. } => bail!("Text input is not supported"),
            InputEvent::Release => self.release(),
        }
    }

    /// Releases held keys, but not buttons or modifiers, until they are known
    /// to be held still.
    pub fn stall(&mut self) -> Result<()> {
        self.stalled.extend(&self.keys);
        self.release_keys()
    }

    fn release_keys(&mut self) -> Result<()> {
        let mut result = Ok(());
        for key in std::mem::take(&mut self.keys) {
            if let Err(error) = self.output.send(Device::Keyboard, &[(EV_KEY, key, 0)]) {
                result = Err(error);
            }
        }
        result
    }

    /// Releases keys, then buttons, then modifiers.
    pub fn release(&mut self) -> Result<()> {
        self.stalled.clear();
        let mut result = self.release_keys();
        for button in self.buttons.clone() {
            if let Err(error) = self.button(button, false) {
                self.buttons.remove(&button);
                result = Err(error);
            }
        }
        if let Err(error) = self.modifiers(0) {
            self.held_modifier_keys.clear();
            self.modifiers = 0;
            result = Err(error);
        }
        result
    }

    pub fn summary(&self) -> String {
        format!(
            "keys={} buttons={} modifiers={}",
            self.keys.len(),
            self.buttons.len(),
            self.modifiers
        )
    }
}

impl<O: Output, S: Screens> Drop for Injector<O, S> {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::pointer::{Cursor, Focus, Screen};
    use std::{cell::RefCell, rc::Rc};

    pub type Sent = Rc<RefCell<Vec<(Device, Vec<Event>)>>>;

    #[derive(Default, Clone)]
    pub struct Recorder(pub Sent);
    impl Output for Recorder {
        fn send(&mut self, device: Device, events: &[Event]) -> Result<()> {
            self.0.borrow_mut().push((device, events.to_vec()));
            Ok(())
        }
    }

    pub struct Fixed(pub Screen);
    impl Screens for Fixed {
        fn current(&self) -> Screen {
            self.0
        }
        fn cursor(&self) -> Option<Cursor> {
            None
        }
    }

    fn injector(screen: Screen) -> (Injector<Recorder, Fixed>, Sent) {
        let output = Recorder::default();
        let sent = output.0.clone();
        let injector = Injector::new(output, Fixed(screen), ScrollUnit::Mixed);
        (injector, sent)
    }

    fn mac_key(code: u16, down: bool, repeat: bool) -> InputEvent {
        InputEvent::MacKey { code, down, repeat }
    }

    #[test]
    fn shared_fixture_events_are_applied_or_refused() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../shared/fixtures/input-events.json"))
                .unwrap();
        let (mut injector, sent) = injector(Screen::Desktop);
        let mut apply = |line: &str| -> Result<()> {
            let event: InputEvent = serde_json::from_str(line)?;
            injector.event(&event)
        };
        for event in fixture["valid"].as_array().unwrap() {
            let applied = apply(&event.to_string());
            assert_eq!(applied.is_ok(), event["kind"] != "text", "{event}");
        }
        assert!(!sent.borrow().is_empty());
        sent.borrow_mut().clear();
        for entry in fixture["invalid"].as_array().unwrap() {
            let event = &entry["event"];
            assert!(apply(&event.to_string()).is_err(), "{event}");
        }
        for entry in fixture["invalid_lines"].as_array().unwrap() {
            let line = entry["line"].as_str().unwrap();
            assert!(apply(line).is_err(), "{line}");
        }
        assert!(sent.borrow().is_empty());
    }

    #[test]
    fn repeats_duplicates_and_unknown_keys_send_nothing() {
        let (mut injector, sent) = injector(Screen::Desktop);
        for event in [
            mac_key(0, false, false),
            mac_key(0, true, true),
            mac_key(0, true, false),
            mac_key(0, true, false),
            mac_key(0, true, true),
            mac_key(127, true, false),
            mac_key(0, false, false),
            mac_key(0, false, false),
        ] {
            injector.event(&event).unwrap();
        }
        assert_eq!(
            *sent.borrow(),
            [
                (Device::Keyboard, vec![(EV_KEY, 30, 1)]),
                (Device::Keyboard, vec![(EV_KEY, 30, 0)]),
            ]
        );
    }

    #[test]
    fn a_key_still_held_after_a_stall_is_pressed_again() {
        let (mut injector, sent) = injector(Screen::Desktop);
        injector.event(&mac_key(0, true, false)).unwrap();
        injector.stall().unwrap();
        for event in [
            mac_key(0, true, true),
            mac_key(0, true, true),
            mac_key(0, false, false),
        ] {
            injector.event(&event).unwrap();
        }
        let press = |down| (Device::Keyboard, vec![(EV_KEY, 30, down)]);
        assert_eq!(*sent.borrow(), [press(1), press(0), press(1), press(0)]);
        // Let go during the stall, or by a release: late repeats do nothing.
        for end in [mac_key(0, false, false), InputEvent::Release] {
            sent.borrow_mut().clear();
            injector.event(&mac_key(0, true, false)).unwrap();
            injector.stall().unwrap();
            injector.event(&end).unwrap();
            injector.event(&mac_key(0, true, true)).unwrap();
            assert_eq!(*sent.borrow(), [press(1), press(0)]);
        }
    }

    #[test]
    fn switching_modifier_sides_releases_before_pressing() {
        let (mut injector, sent) = injector(Screen::Desktop);
        for mask in [0x01, 0x01, 0x11, 0x19] {
            injector.event(&InputEvent::Modifiers { mask }).unwrap();
        }
        assert_eq!(
            *sent.borrow(),
            [
                (Device::Keyboard, vec![(EV_KEY, 42, 1)]),
                (Device::Keyboard, vec![(EV_KEY, 42, 0), (EV_KEY, 54, 1)]),
                (Device::Keyboard, vec![(EV_KEY, 125, 1)]),
            ]
        );
    }

    #[test]
    fn everything_held_is_released_in_order_on_drop() {
        let (mut injector, sent) = injector(Screen::None);
        injector
            .event(&InputEvent::Modifiers { mask: 0x02 })
            .unwrap();
        injector
            .event(&InputEvent::Button {
                button: 1,
                down: true,
                clicks: 1,
            })
            .unwrap();
        injector.event(&mac_key(8, true, false)).unwrap();
        assert_eq!(injector.summary(), "keys=1 buttons=1 modifiers=2");
        sent.borrow_mut().clear();
        drop(injector);
        assert_eq!(
            *sent.borrow(),
            [
                (Device::Keyboard, vec![(EV_KEY, 46, 0)]),
                (Device::Pointer, vec![(EV_KEY, BUTTONS[1], 0)]),
                (Device::Keyboard, vec![(EV_KEY, 29, 0)]),
            ]
        );
    }

    #[test]
    fn wheel_notches_keep_a_remainder_until_the_direction_changes() {
        let mut wheel = Wheel::default();
        let turned: Vec<i32> = [60, 48, 24, 240, -24, -96, 120]
            .into_iter()
            .map(|units| wheel.notches(units))
            .collect();
        assert_eq!(turned, [0, 0, 1, 2, 0, -1, 1]);
    }

    #[test]
    fn a_trackpad_is_known_for_its_whole_gesture() {
        let mut gesture = Gesture::default();
        let start = Instant::now();
        let mut at = |ms, dy| gesture.per_pixel(0, dy, start + Duration::from_millis(ms));
        assert_eq!(at(0, 10), WHEEL_PER_PIXEL);
        assert_eq!(at(100, -30), WHEEL_PER_PIXEL);
        assert_eq!(at(700, 1), TRACKPAD_PER_PIXEL);
        assert_eq!(at(1100, 40), TRACKPAD_PER_PIXEL);
        assert_eq!(at(1500, 10), TRACKPAD_PER_PIXEL);
        assert_eq!(at(2000, 10), WHEEL_PER_PIXEL);
    }

    #[test]
    fn parts_of_a_notch_keep_their_size_when_the_sender_counts_notches() {
        let mut gesture = Gesture {
            unit: ScrollUnit::Notches,
            ..Gesture::default()
        };
        for dy in [3, 10, -7] {
            assert_eq!(gesture.per_pixel(0, dy, Instant::now()), WHEEL_PER_PIXEL);
        }
    }

    #[test]
    fn scrolling_sends_both_wheels_with_the_wire_signs() {
        let (mut injector, sent) = injector(Screen::Desktop);
        for (dx, dy) in [(0, 0), (10, -20), (0, 3), (0, 60)] {
            injector.event(&InputEvent::Scroll { dx, dy }).unwrap();
        }
        assert_eq!(
            *sent.borrow(),
            [
                (
                    Device::Pointer,
                    vec![
                        (EV_REL, REL_WHEEL_HI_RES, -240),
                        (EV_REL, REL_WHEEL, -2),
                        (EV_REL, REL_HWHEEL_HI_RES, -120),
                        (EV_REL, REL_HWHEEL, -1),
                    ]
                ),
                (Device::Pointer, vec![(EV_REL, REL_WHEEL_HI_RES, 6)]),
                (
                    Device::Pointer,
                    vec![(EV_REL, REL_WHEEL_HI_RES, 120), (EV_REL, REL_WHEEL, 1)]
                ),
            ]
        );
    }

    #[test]
    fn a_tiny_turn_precedes_the_first_scroll_under_gamescope() {
        let (mut injector, sent) = injector(Screen::Gamescope(Focus {
            display: 0,
            window: 1,
            width: 101,
            height: 51,
        }));
        injector.move_to(0.5, 1.0).unwrap();
        sent.borrow_mut().clear();
        for dy in [0, -10, -10] {
            injector.event(&InputEvent::Scroll { dx: 0, dy }).unwrap();
        }
        let notch = vec![(EV_REL, REL_WHEEL_HI_RES, -120), (EV_REL, REL_WHEEL, -1)];
        let turns = [FIRST_TURN.to_vec(), notch.clone(), notch];
        assert_eq!(*sent.borrow(), turns.map(|turn| (Device::Pointer, turn)));
    }

    #[test]
    fn homing_and_the_move_after_it_are_separate_events() {
        let (mut injector, sent) = injector(Screen::Gamescope(Focus {
            display: 0,
            window: 1,
            width: 101,
            height: 51,
        }));
        injector.move_to(0.5, 1.0).unwrap();
        let sent = sent.borrow();
        assert_eq!(sent.len(), 2);
        assert_eq!(
            sent[1],
            (
                Device::Pointer,
                vec![(EV_REL, REL_X, 50), (EV_REL, REL_Y, 50)]
            )
        );
        assert!(injector.move_to(1.01, 0.0).is_err());
        assert!(injector.move_to(f64::NAN, 0.0).is_err());
    }
}
