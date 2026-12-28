//! An open pairing window. It lasts as long as the command that opened it and
//! ends with the first device the user gave an answer about.
use super::{Service, HANDSHAKE_LIMIT};
use crate::state::short;
use anyhow::{ensure, Result};
use extend_computer_agent::pairing::PairingWindow;
use std::{
    net::{Shutdown, TcpStream},
    os::fd::AsRawFd,
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

const LIFETIME: Duration = Duration::from_secs(120);
/// As long as the desktop app waits for its user.
const ANSWER_LIMIT: Duration = Duration::from_secs(90);
/// How long no other device is let in after one left its question, so an
/// answer that was on its way to the old question cannot meet a new one.
const PAUSE: Duration = Duration::from_secs(2);

/// The connection mode a peer announces after the engine's magic bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// Pairing with symbols to compare.
    Visual,
    /// Pairing with the manual code.
    Code,
    /// Everything that needs an existing pairing.
    Paired,
}

pub(super) enum Update {
    Code(String),
    Ask {
        question: u64,
        peer: String,
        /// Its name if it is already paired.
        known: Option<String>,
        /// None when the device entered the code.
        symbols: Option<[u8; 8]>,
        reply: Sender<bool>,
    },
    /// The device left before the user answered.
    Left,
    /// The paired device, if the engine names it, or why there is none.
    Finished(Result<Option<String>, String>),
    /// The command's answer.
    Answer {
        question: u64,
        yes: bool,
    },
    /// The command ended.
    Gone,
}

pub(super) struct Pairing {
    /// Tells this window from earlier ones. A connection that one of those let
    /// in may only now get to its question, and nobody here expects it.
    number: u64,
    updates: Sender<Update>,
    /// Pair with a manual code only, or with symbols only. A stranger needs
    /// nothing to reach the symbols, so they must not appear to someone who
    /// expects the device that has the code.
    by_code: bool,
    code: Option<(PairingWindow, Instant)>,
    asking: Option<Asking>,
    paused_until: Option<Instant>,
}

impl Pairing {
    /// Whether another device may pair or be asked about now.
    pub(super) fn free(&self) -> bool {
        self.asking.is_none() && self.paused_until.is_none_or(|end| end <= Instant::now())
    }

    /// One attempt per code, right or wrong.
    pub fn take_code(&mut self) -> Option<PairingWindow> {
        let (window, end) = self.code.take()?;
        (Instant::now() < end).then_some(window)
    }
}

#[cfg(test)]
impl Pairing {
    pub fn expire(&mut self) {
        if let Some((_, end)) = &mut self.code {
            *end = Instant::now();
        }
    }
}

#[derive(Clone)]
struct Asking {
    /// Also the question's number.
    connection: u64,
    peer: String,
    already_paired: bool,
    answered: bool,
}

/// Closes the window when the command that opened it is done.
pub(super) struct Open(Arc<Service>);

impl Drop for Open {
    fn drop(&mut self) {
        let mut inner = self.0.inner.lock().unwrap();
        inner.pairing_changes += 1;
        let asking = inner.pairing.take().and_then(|pairing| pairing.asking);
        // Unfinished: the other device must not complete it on its own.
        if let Some(connection) = asking.and_then(|a| inner.connections.get(&a.connection)) {
            let _ = connection.socket.shutdown(Shutdown::Both);
        }
        drop(inner);
        self.0.wake();
    }
}

impl Service {
    pub(super) fn open_pairing(
        self: &Arc<Self>,
        by_code: bool,
    ) -> Result<(Open, Sender<Update>, Receiver<Update>)> {
        let (updates, received) = mpsc::channel();
        let mut inner = self.inner.lock().unwrap();
        ensure!(
            inner.pairing.is_none(),
            "Pairing is already open in another terminal."
        );
        ensure!(
            inner.session.is_none(),
            "Disconnect the device controlling this computer first."
        );
        inner.pairing_changes += 1;
        inner.pairing = Some(Pairing {
            number: inner.pairing_changes,
            updates: updates.clone(),
            by_code,
            code: None,
            asking: None,
            paused_until: None,
        });
        drop(inner);
        self.wake();
        Ok((Open(self.clone()), updates, received))
    }

    /// Replaces a used or expired code. Returns whether devices should find
    /// this computer to pair with it.
    pub(super) fn refresh_pairing(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let busy = inner.session.is_some();
        let Some(pairing) = inner.pairing.as_mut().filter(|p| p.free()) else {
            return false;
        };
        if !pairing.by_code {
            return !busy;
        }
        let now = Instant::now();
        if pairing.code.as_ref().is_none_or(|(_, end)| *end <= now) {
            // The engine also holds the user's answer to the window's end. The
            // code itself is refused from `end` on.
            let window = PairingWindow::new(LIFETIME + HANDSHAKE_LIMIT + ANSWER_LIMIT);
            let code = window.code().unwrap_or_default().to_owned();
            pairing.code = Some((window, now + LIFETIME));
            let _ = pairing.updates.send(Update::Code(code));
        }
        // Devices that find it would offer to compare symbols.
        false
    }

    /// The engine's permission to pair on one connection, and the number of the
    /// window that gave it.
    pub(super) fn pairing_window(&self, mode: Mode) -> Option<(u64, PairingWindow)> {
        let mut inner = self.inner.lock().unwrap();
        let pairing = inner.pairing.as_mut().filter(|p| p.free())?;
        let permission = match mode {
            Mode::Paired => None,
            // The engine wants a window with a code, but ignores the code.
            Mode::Visual => (!pairing.by_code).then(|| PairingWindow::new(LIFETIME)),
            Mode::Code => pairing.take_code(),
        }?;
        Some((pairing.number, permission))
    }

    /// Asks the user about the device on this connection. Once the window that
    /// let it in has closed, or with another device already waiting, the answer
    /// is no.
    pub(super) fn ask(
        &self,
        connection: u64,
        window: Option<u64>,
        socket: &TcpStream,
        peer: &str,
        symbols: Option<[u8; 8]>,
    ) -> bool {
        let (reply, answer) = mpsc::channel();
        let already_paired = self.state.trusts(peer);
        let known = already_paired.then(|| self.state.peer(peer).label(peer));
        {
            let mut inner = self.inner.lock().unwrap();
            let pairing = inner.pairing.as_mut();
            let Some(pairing) = pairing.filter(|p| p.free() && Some(p.number) == window) else {
                return false;
            };
            let question = Update::Ask {
                question: connection,
                peer: peer.into(),
                known,
                symbols,
                reply,
            };
            if pairing.updates.send(question).is_err() {
                return false;
            }
            pairing.asking = Some(Asking {
                connection,
                peer: peer.into(),
                already_paired,
                answered: false,
            });
            if let Some(connection) = inner.connections.get_mut(&connection) {
                connection.deadline = None;
            }
        }
        self.wake();
        let deadline = Instant::now() + ANSWER_LIMIT;
        let answer = loop {
            match answer.recv_timeout(Duration::from_millis(100)) {
                Ok(answer) => break Some(answer),
                // The command that would have answered is gone.
                Err(RecvTimeoutError::Disconnected) => break None,
                Err(RecvTimeoutError::Timeout) => {
                    if self.stopping() || Instant::now() >= deadline || hung_up(socket) {
                        break None;
                    }
                }
            }
        };
        let mut inner = self.inner.lock().unwrap();
        // The engine now waits up to two minutes for the other device.
        if let Some(connection) = inner.connections.get_mut(&connection) {
            connection.deadline = Some(Instant::now() + LIFETIME);
        }
        let asking = inner.pairing.as_mut().and_then(|p| p.asking.as_mut());
        if let Some(asking) = asking.filter(|a| a.connection == connection) {
            asking.answered = answer.is_some();
        }
        answer == Some(true)
    }

    /// Reports the result of a connection that pairing was waiting for.
    /// Failures before the user has answered leave the window open.
    pub(super) fn finish_pairing(
        &self,
        connection: u64,
        window: Option<u64>,
        socket: &TcpStream,
        mode: Mode,
        served: &Result<()>,
    ) {
        let asked = {
            let mut inner = self.inner.lock().unwrap();
            let pairing = inner.pairing.as_mut();
            let Some(pairing) = pairing.filter(|p| Some(p.number) == window) else {
                return;
            };
            let asked = pairing
                .asking
                .clone()
                .filter(|a| a.connection == connection);
            if asked.as_ref().is_some_and(|a| !a.answered) {
                pairing.asking = None;
                pairing.paused_until = Some(Instant::now() + PAUSE);
                let _ = pairing.updates.send(Update::Left);
                return;
            }
            // Left in place: this window asks about no further device.
            asked
        };
        let result = match asked {
            Some(Asking {
                peer,
                already_paired,
                ..
            }) => {
                // The code flow saves trust before it ends, so what follows
                // cannot undo the pairing.
                let paired = match mode {
                    Mode::Visual => served.is_ok(),
                    _ => self.state.trusts(&peer),
                };
                if paired {
                    self.saw(&peer, socket);
                    eprintln!("Paired with {}.", self.state.peer(&peer).label(&peer));
                    Ok(Some(peer))
                } else if already_paired {
                    Err(format!(
                        "Not paired again, but {} still has access from before. To remove it, run `extend-receiver unpair {}`.",
                        self.state.peer(&peer).label(&peer),
                        short(&peer)
                    ))
                } else {
                    Err("Not paired. The devices did not both confirm.".into())
                }
            }
            // The engine asks nothing when a paired device uses the code.
            None if mode == Mode::Code && served.is_ok() => Ok(None),
            None => return,
        };
        let inner = self.inner.lock().unwrap();
        let pairing = inner.pairing.as_ref();
        if let Some(pairing) = pairing.filter(|p| Some(p.number) == window) {
            let _ = pairing.updates.send(Update::Finished(result));
        }
    }
}

/// The peer closed the connection. Peeking takes nothing from the engine and
/// leaves the socket's blocking mode and timeouts alone.
pub(super) fn hung_up(socket: &TcpStream) -> bool {
    let mut byte = 0u8;
    // One byte is writable for the call.
    let count = unsafe {
        libc::recv(
            socket.as_raw_fd(),
            (&raw mut byte).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    count == 0
        || (count < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::WouldBlock)
}
