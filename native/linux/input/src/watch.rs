//! Watches the live compositor on a thread of its own, so a slow socket or X
//! server never holds up input.
use crate::{
    compositor::{self, Kind},
    pointer::{Cursor, Screen, Screens},
    screen::Size,
    x11::{self, Gamescope},
};
use std::{
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

const REFRESH: Duration = Duration::from_millis(500);
/// The longest a pointer move waits for the cursor's real position.
const ANSWER: Duration = Duration::from_millis(2);

pub struct Watcher {
    screen: Arc<Mutex<Screen>>,
    size: mpsc::Receiver<Option<Size>>,
    /// Holds one question, so a stuck X server collects no more.
    questions: mpsc::SyncSender<mpsc::Sender<Cursor>>,
}

impl Watcher {
    pub fn start() -> Self {
        let screen = Arc::new(Mutex::new(Screen::None));
        let (send_size, size) = mpsc::channel();
        let (questions, asked) = mpsc::sync_channel(1);
        let shared = screen.clone();
        std::thread::spawn(move || watch(&shared, &send_size, &asked));
        Self {
            screen,
            size,
            questions,
        }
    }

    /// The size of the screen at the first look.
    pub fn first_size(&self, timeout: Duration) -> Option<Size> {
        self.size.recv_timeout(timeout).ok().flatten()
    }
}

impl Screens for Watcher {
    fn current(&self) -> Screen {
        *self.screen.lock().unwrap()
    }

    fn cursor(&self) -> Option<Cursor> {
        let (reply, answer) = mpsc::channel();
        self.questions.try_send(reply).ok()?;
        answer.recv_timeout(ANSWER).ok()
    }
}

fn watch(
    shared: &Mutex<Screen>,
    size: &mpsc::Sender<Option<Size>>,
    questions: &mpsc::Receiver<mpsc::Sender<Cursor>>,
) {
    let mut gamescope = None;
    let mut started = false;
    loop {
        let screen = look(&mut gamescope);
        *shared.lock().unwrap() = screen;
        if !started {
            started = true;
            let _ = size.send(match (&gamescope, screen) {
                (Some(gamescope), _) => gamescope.size(),
                (None, Screen::Desktop) => x11::desktop_size(),
                _ => None,
            });
        }
        let next = Instant::now() + REFRESH;
        loop {
            match questions.recv_timeout(next.saturating_duration_since(Instant::now())) {
                // Dropping the question unanswered says the position is unknown.
                Ok(reply) => {
                    if let Some(Ok(cursor)) = gamescope.as_ref().map(Gamescope::cursor) {
                        let _ = reply.send(cursor);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// What shows the pointer now, keeping the connections to a gamescope that
/// still runs.
fn look(gamescope: &mut Option<Gamescope>) -> Screen {
    match compositor::running() {
        Some(Kind::Gamescope) => {
            if gamescope.is_none() {
                *gamescope = Gamescope::connect();
            }
            if let Some(Ok(focus)) = gamescope.as_mut().map(Gamescope::focus) {
                return Screen::Gamescope(focus);
            }
            // It is starting or ending: try again at the next look.
            *gamescope = None;
            Screen::None
        }
        other => {
            *gamescope = None;
            other.map_or(Screen::None, |_| Screen::Desktop)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unanswered_question_is_bounded() {
        let (_size, size) = mpsc::channel();
        let (questions, asked) = mpsc::sync_channel(1);
        let watcher = Watcher {
            screen: Arc::default(),
            size,
            questions,
        };
        let start = Instant::now();
        // The first waits its time; the others see it still queued.
        for _ in 0..1000 {
            assert_eq!(watcher.cursor(), None);
        }
        assert!(start.elapsed() < Duration::from_millis(500));
        // Answering a question nobody waits for any more does no harm.
        assert!(asked.recv().unwrap().send(Cursor::Hidden(0, 0)).is_err());
    }
}
