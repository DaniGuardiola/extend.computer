//! Turns normalized positions into motion the live compositor understands.
//! KWin and other desktops take absolute positions; gamescope ignores those and
//! moves its cursor one pixel per relative unit, so there the cursor's place is
//! tracked here.
use std::time::{Duration, Instant};

/// The far end of the absolute axes, which span the whole desktop.
pub const ABSOLUTE_MAX: i32 = 65535;
/// Further than any surface is wide, so the cursor stops in the top-left corner.
const HOME: (i32, i32) = (-32768, -32768);
/// By now the cursor's reported position has caught up with the last motion.
const SETTLED: Duration = Duration::from_millis(100);
/// After this long without motion gamescope hides the cursor. To Steam's own
/// windows it also reports it in the bottom-right corner, where clicks and
/// scrolls then land. Any other hidden cursor was hidden by the app and is
/// still where it was left; going home would swing a game's camera.
const LONG_IDLE: Duration = Duration::from_secs(3);

/// What shows the pointer right now.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// Nothing, as between two sessions.
    #[default]
    None,
    Desktop,
    Gamescope(Focus),
}

/// The surface gamescope's cursor is on, and its size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Focus {
    pub display: u16,
    pub window: u32,
    pub width: i32,
    pub height: i32,
}

/// gamescope's cursor, in pixels of the focused surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    At(i32, i32),
    /// The position is what apps are told.
    Hidden(i32, i32),
}

pub trait Screens {
    fn current(&self) -> Screen;
    /// The cursor's real position, unless it can't be read right away.
    fn cursor(&self) -> Option<Cursor>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Motion {
    Absolute(i32, i32),
    /// Relative moves to apply one after the other.
    Relative(Vec<(i32, i32)>),
}

/// The last known place of gamescope's cursor.
#[derive(Debug, Clone, Copy)]
struct Tracked {
    focus: Focus,
    at: (i32, i32),
    /// The normalized point it was moved to.
    to: (f64, f64),
    /// When it last really moved, which is what gamescope counts from.
    moved: Instant,
}

#[derive(Default)]
pub struct Pointer {
    tracked: Option<Tracked>,
    /// It came to a surface, or back from the corner, and nothing was scrolled
    /// there since.
    arrived: bool,
    /// A button is down: going home now would drag what it holds along.
    pub dragging: bool,
}

impl Pointer {
    /// The motion to a normalized point, or none while nothing shows it.
    pub fn move_to(
        &mut self,
        (x, y): (f64, f64),
        now: Instant,
        screens: &impl Screens,
    ) -> Option<Motion> {
        match screens.current() {
            Screen::None => {
                self.tracked = None;
                None
            }
            Screen::Desktop => {
                self.tracked = None;
                self.arrived = false;
                Some(Motion::Absolute(
                    pixel(x, ABSOLUTE_MAX),
                    pixel(y, ABSOLUTE_MAX),
                ))
            }
            Screen::Gamescope(focus) => {
                let mut moves = Vec::new();
                let at = self.locate(focus, now, screens).unwrap_or_else(|| {
                    moves.push(HOME);
                    self.arrived = true;
                    (0, 0)
                });
                let target = (pixel(x, focus.width - 1), pixel(y, focus.height - 1));
                if target != at {
                    moves.push((target.0 - at.0, target.1 - at.1));
                }
                let moved = match self.tracked {
                    Some(tracked) if moves.is_empty() => tracked.moved,
                    _ => now,
                };
                self.tracked = Some(Tracked {
                    focus,
                    at: target,
                    to: (x, y),
                    moved,
                });
                Some(Motion::Relative(moves))
            }
        }
    }

    /// The motion that brings a parked cursor back to where it was last moved,
    /// so a click, drop or scroll after a pause lands there.
    pub fn unpark(&mut self, now: Instant, screens: &impl Screens) -> Option<Motion> {
        let tracked = self.tracked?;
        let Screen::Gamescope(focus) = screens.current() else {
            return None;
        };
        let idle = now.saturating_duration_since(tracked.moved);
        if idle < LONG_IDLE || !parked(screens.cursor(), focus) {
            return None;
        }
        self.arrived = true;
        if self.dragging {
            // Parking only tells the app; gamescope's own cursor stays put. Any
            // motion shows it there again, inwards so an edge can't stop it.
            let inwards = |at| if at > 0 { -1 } else { 1 };
            let (dx, dy) = (inwards(tracked.at.0), inwards(tracked.at.1));
            self.tracked = Some(Tracked {
                moved: now,
                ..tracked
            });
            return Some(Motion::Relative(vec![(dx, dy), (-dx, -dy)]));
        }
        self.move_to(tracked.to, now, screens)
    }

    /// Whether this is the first scroll since the cursor arrived.
    pub fn first_scroll(&mut self) -> bool {
        std::mem::take(&mut self.arrived)
    }

    /// Where the cursor is on this surface, or none if only homing can tell.
    fn locate(&self, focus: Focus, now: Instant, screens: &impl Screens) -> Option<(i32, i32)> {
        let tracked = self.tracked?;
        if tracked.focus != focus {
            if !self.dragging {
                return None;
            }
            let (x, y) = tracked.at;
            return Some(match screens.cursor() {
                Some(Cursor::At(x, y)) => (x, y),
                _ => (x.min(focus.width - 1), y.min(focus.height - 1)),
            });
        }
        let idle = now.saturating_duration_since(tracked.moved);
        if idle < SETTLED {
            return Some(tracked.at);
        }
        // A mouse on this computer, or an app, may have moved it meanwhile.
        match screens.cursor() {
            Some(Cursor::At(x, y)) => Some((x, y)),
            cursor if idle >= LONG_IDLE && !self.dragging && parked(cursor, focus) => None,
            _ => Some(tracked.at),
        }
    }
}

/// Whether gamescope reports a cursor it hid in the corner of this surface.
fn parked(cursor: Option<Cursor>, focus: Focus) -> bool {
    matches!(cursor, Some(Cursor::Hidden(x, y)) if x >= focus.width - 1 && y >= focus.height - 1)
}

fn pixel(position: f64, last: i32) -> i32 {
    (position * f64::from(last)).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const GAME: Focus = Focus {
        display: 1,
        window: 7,
        width: 1280,
        height: 800,
    };

    /// A gamescope cursor: clamped to its surface, hidden and parked when idle.
    struct Simulated {
        screen: Cell<Screen>,
        at: Cell<(i32, i32)>,
        hidden: Cell<bool>,
        answers: Cell<bool>,
        asked: Cell<u32>,
    }
    impl Simulated {
        fn new(focus: Focus) -> Self {
            Self {
                screen: Cell::new(Screen::Gamescope(focus)),
                at: Cell::new((640, 400)),
                hidden: Cell::new(false),
                answers: Cell::new(true),
                asked: Cell::new(0),
            }
        }
        fn focus(&self) -> Focus {
            match self.screen.get() {
                Screen::Gamescope(focus) => focus,
                screen => panic!("no gamescope in {screen:?}"),
            }
        }
        /// Applies one line and returns how many moves it took.
        fn play(&self, pointer: &mut Pointer, to: (f64, f64), now: Instant) -> usize {
            let Some(Motion::Relative(moves)) = pointer.move_to(to, now, self) else {
                panic!("expected relative motion");
            };
            let focus = self.focus();
            for (dx, dy) in &moves {
                let (x, y) = self.at.get();
                self.at.set((
                    (x + dx).clamp(0, focus.width - 1),
                    (y + dy).clamp(0, focus.height - 1),
                ));
                self.hidden.set(false);
            }
            moves.len()
        }
    }
    impl Screens for Simulated {
        fn current(&self) -> Screen {
            self.screen.get()
        }
        fn cursor(&self) -> Option<Cursor> {
            self.asked.set(self.asked.get() + 1);
            let (x, y) = self.at.get();
            self.answers.get().then_some(if self.hidden.get() {
                Cursor::Hidden(x, y)
            } else {
                Cursor::At(x, y)
            })
        }
    }

    fn after(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn desktop_positions_span_the_absolute_axes() {
        let screens = Simulated::new(GAME);
        screens.screen.set(Screen::Desktop);
        let mut pointer = Pointer::default();
        let now = Instant::now();
        assert_eq!(
            pointer.move_to((0.0, 1.0), now, &screens),
            Some(Motion::Absolute(0, 65535))
        );
        assert_eq!(
            pointer.move_to((0.25, 0.5), now, &screens),
            Some(Motion::Absolute(16384, 32768))
        );
        assert_eq!(screens.asked.get(), 0);
    }

    #[test]
    fn gamescope_homes_once_then_follows_without_drift() {
        let screens = Simulated::new(GAME);
        let mut pointer = Pointer::default();
        let start = Instant::now();
        assert_eq!(screens.play(&mut pointer, (0.5, 0.5), start), 2);
        assert_eq!(screens.at.get(), (640, 400));
        for step in 1..=1000_u64 {
            let part = step as f64 / 1000.0;
            let moves = screens.play(&mut pointer, (part, 1.0 - part), after(start, step * 8));
            assert!(moves <= 1, "homed during continuous motion");
            assert_eq!(
                screens.at.get(),
                (pixel(part, 1279), pixel(1.0 - part, 799))
            );
        }
        assert_eq!(screens.at.get(), (1279, 0));
        // Nothing asked the X server while the pointer kept moving.
        assert_eq!(screens.asked.get(), 0);
        assert_eq!(
            screens.play(&mut pointer, (1.0, 0.0), after(start, 8001)),
            0
        );
    }

    #[test]
    fn a_pause_corrects_a_cursor_something_else_moved() {
        let screens = Simulated::new(GAME);
        let mut pointer = Pointer::default();
        let start = Instant::now();
        screens.play(&mut pointer, (0.5, 0.5), start);
        screens.at.set((10, 700));
        assert_eq!(screens.play(&mut pointer, (0.0, 0.0), after(start, 150)), 1);
        assert_eq!(screens.at.get(), (0, 0));
        assert_eq!(screens.asked.get(), 1);
    }

    #[test]
    fn only_a_parked_cursor_homes_after_a_long_idle() {
        let screens = Simulated::new(GAME);
        let mut pointer = Pointer::default();
        let start = Instant::now();
        screens.play(&mut pointer, (0.5, 0.5), start);
        // A game hides the cursor: a move home would swing its camera.
        screens.hidden.set(true);
        assert_eq!(screens.play(&mut pointer, (0.6, 0.5), after(start, 500)), 1);
        // Nor does it go home however long the game's player waits, whether
        // the next event is a click, a scroll or a move.
        screens.hidden.set(true);
        assert_eq!(pointer.unpark(after(start, 9000), &screens), None);
        assert_eq!(
            screens.play(&mut pointer, (0.5, 0.5), after(start, 10_000)),
            1
        );
        // Steam is told that it is in the corner.
        screens.at.set((1279, 799));
        screens.hidden.set(true);
        let later = after(start, 20_000);
        assert_eq!(screens.play(&mut pointer, (0.25, 0.25), later), 2);
        assert_eq!(screens.at.get(), (320, 200));
    }

    #[test]
    fn a_parked_cursor_returns_before_a_click() {
        let screens = Simulated::new(GAME);
        let mut pointer = Pointer::default();
        let start = Instant::now();
        assert_eq!(pointer.unpark(start, &screens), None);
        screens.play(&mut pointer, (0.5, 0.5), start);
        // The same point again is no motion, so gamescope still parks it.
        assert_eq!(screens.play(&mut pointer, (0.5, 0.5), after(start, 50)), 0);
        assert_eq!(pointer.unpark(after(start, 2900), &screens), None);
        // A mouse here may have moved it: it is left alone while it shows.
        assert_eq!(pointer.unpark(after(start, 3020), &screens), None);
        screens.at.set((1279, 799));
        screens.hidden.set(true);
        let target = (pixel(0.5, 1279), pixel(0.5, 799));
        assert_eq!(
            pointer.unpark(after(start, 3020), &screens),
            Some(Motion::Relative(vec![HOME, target]))
        );
        assert_eq!(pointer.unpark(after(start, 3030), &screens), None);
        // Holding something, it neither goes home nor ends up elsewhere.
        pointer.dragging = true;
        assert_eq!(
            pointer.unpark(after(start, 6100), &screens),
            Some(Motion::Relative(vec![(-1, -1), (1, 1)]))
        );
        assert_eq!(
            pointer.move_to((0.0, 0.0), after(start, 9200), &screens),
            Some(Motion::Relative(vec![(-target.0, -target.1)]))
        );
        screens
            .screen
            .set(Screen::Gamescope(Focus { window: 8, ..GAME }));
        assert_eq!(
            pointer.move_to((0.0, 0.0), after(start, 9300), &screens),
            Some(Motion::Relative(vec![]))
        );
        pointer.dragging = false;
        screens.screen.set(Screen::Desktop);
        assert_eq!(pointer.unpark(after(start, 9000), &screens), None);
    }

    #[test]
    fn only_the_first_scroll_after_arriving_counts_as_first() {
        let screens = Simulated::new(GAME);
        let mut pointer = Pointer::default();
        let start = Instant::now();
        assert!(!pointer.first_scroll());
        screens.play(&mut pointer, (0.5, 0.5), start);
        screens.play(&mut pointer, (0.6, 0.5), after(start, 10));
        assert!(pointer.first_scroll() && !pointer.first_scroll());
        screens.play(&mut pointer, (0.5, 0.5), after(start, 500));
        assert!(!pointer.first_scroll());
        for dragging in [false, true] {
            pointer.dragging = dragging;
            screens.at.set((1279, 799));
            screens.hidden.set(true);
            let later = after(start, if dragging { 9000 } else { 4000 });
            assert!(pointer.unpark(later, &screens).is_some());
            assert!(pointer.first_scroll());
        }
        // Desktops count from the start by themselves.
        pointer.dragging = false;
        let other = Focus { window: 8, ..GAME };
        screens.screen.set(Screen::Gamescope(other));
        screens.play(&mut pointer, (0.5, 0.5), after(start, 9100));
        screens.screen.set(Screen::Desktop);
        pointer.move_to((0.5, 0.5), after(start, 9200), &screens);
        assert!(!pointer.first_scroll());
    }

    #[test]
    fn an_unanswered_question_keeps_the_tracked_position() {
        let screens = Simulated::new(GAME);
        let mut pointer = Pointer::default();
        let start = Instant::now();
        screens.play(&mut pointer, (0.5, 0.5), start);
        screens.answers.set(false);
        assert_eq!(
            screens.play(&mut pointer, (1.0, 1.0), after(start, 9000)),
            1
        );
        assert_eq!(screens.at.get(), (1279, 799));
    }

    #[test]
    fn focus_size_and_compositor_changes_home_again() {
        let screens = Simulated::new(GAME);
        let mut pointer = Pointer::default();
        let now = Instant::now();
        screens.play(&mut pointer, (1.0, 1.0), now);
        for focus in [
            Focus { display: 0, ..GAME },
            Focus { window: 8, ..GAME },
            Focus {
                width: 1920,
                height: 1080,
                ..GAME
            },
        ] {
            screens.screen.set(Screen::Gamescope(focus));
            screens.at.set((5, 5));
            assert_eq!(screens.play(&mut pointer, (1.0, 1.0), now), 2);
            assert_eq!(screens.at.get(), (focus.width - 1, focus.height - 1));
        }
        screens.screen.set(Screen::None);
        assert_eq!(pointer.move_to((0.5, 0.5), now, &screens), None);
        screens.screen.set(Screen::Gamescope(GAME));
        assert_eq!(screens.play(&mut pointer, (0.5, 0.5), now), 2);
        screens.screen.set(Screen::Desktop);
        assert!(matches!(
            pointer.move_to((0.5, 0.5), now, &screens),
            Some(Motion::Absolute(..))
        ));
        screens.screen.set(Screen::Gamescope(GAME));
        assert_eq!(screens.play(&mut pointer, (0.5, 0.5), now), 2);
    }
}
