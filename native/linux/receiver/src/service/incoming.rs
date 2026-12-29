//! The control port: pairing, unpairing, names and one control session.
use super::{
    pairing::{hung_up, Mode},
    Port, Service, Session, HANDSHAKE_LIMIT,
};
use crate::paths;
use anyhow::{bail, ensure, Result};
use extend_computer_agent::{
    cursor::NativeSink,
    device_info::DeviceInfo,
    input::{InputEvent, ShortcutPolicy},
    local_network::bind_stream_to_local_interface,
    session::{serve_connection_with_verification, CursorSink, Decision, DisplaySize},
};
use extend_computer_linux_input::SCROLL_NOTCHES;
use std::{
    fs,
    net::{SocketAddr, TcpStream},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

/// How often a session checks that it may still create input.
const ACCESS_CHECK: Duration = Duration::from_secs(1);

pub(super) fn serve(service: &Arc<Service>, socket: TcpStream, from: SocketAddr) {
    service.admit(Port::Control, socket, from.ip(), move |ticket, socket| {
        let service = &ticket.service;
        let (Ok(mode), Ok(peer_socket)) = (mode(&socket), socket.try_clone()) else {
            return;
        };
        if bind_stream_to_local_interface(&socket).is_err() {
            return;
        }
        let mut sink = Sink {
            service,
            connection: ticket.id,
            socket: &peer_socket,
            input: NativeSink::new(Some(service.config.helper.clone())),
            controlled_by: None,
            next_access_check: Instant::now(),
            access_lost: None,
        };
        let (window, mut permission) = service.pairing_window(mode).unzip();
        let served = serve_connection_with_verification(
            socket,
            &service.identity,
            &service.state.trust,
            &mut permission,
            |peer, _| match service.ask(ticket.id, window, &peer_socket, peer, None) {
                true => Decision::Remember,
                false => Decision::Deny,
            },
            &mut sink,
            |peer, symbols| service.ask(ticket.id, window, &peer_socket, peer, Some(*symbols)),
        );
        // Strangers can cause failures at will, so only those of a device that
        // got as far as controlling this computer are worth a line.
        if let (Some(name), Err(error)) = (&sink.controlled_by, &served) {
            eprintln!("The connection to {name} ended: {error:#}");
        }
        service.finish_pairing(ticket.id, window, &peer_socket, mode, &served);
    });
}

/// Reads the mode without consuming it. Only a connection that asks to pair
/// may use the pairing window, so a silent one cannot hold it.
fn mode(socket: &TcpStream) -> Result<Mode> {
    let deadline = Instant::now() + HANDSHAKE_LIMIT;
    socket.set_read_timeout(Some(HANDSHAKE_LIMIT))?;
    let mut hello = [0; 9];
    loop {
        match socket.peek(&mut hello)? {
            0 => bail!("closed"),
            9 => break,
            // The rest is on its way, or never comes.
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
        ensure!(Instant::now() < deadline, "too slow");
    }
    Ok(match hello[8] {
        b'S' => Mode::Visual,
        b'P' => Mode::Code,
        _ => Mode::Paired,
    })
}

/// Applies input through the helper while this connection is the session.
struct Sink<'a> {
    service: &'a Arc<Service>,
    connection: u64,
    socket: &'a TcpStream,
    input: NativeSink,
    /// The controlling device's name, once it has taken control.
    controlled_by: Option<String>,
    next_access_check: Instant,
    access_lost: Option<Instant>,
}

impl Sink<'_> {
    /// Open input devices keep working after udev has withdrawn this user's
    /// access, and would type into the session of whoever is at the screen now.
    fn check_access(&mut self) -> Result<()> {
        let now = Instant::now();
        if now < self.next_access_check {
            return Ok(());
        }
        self.next_access_check = now + ACCESS_CHECK;
        if self.service.uinput_ready() {
            self.access_lost = None;
            return Ok(());
        }
        let lost = *self.access_lost.get_or_insert(now);
        ensure!(
            now - lost < self.service.config.access_gap,
            "this user can no longer write to /dev/uinput"
        );
        Ok(())
    }
}

impl CursorSink for Sink<'_> {
    fn shortcut_policy(&self) -> Option<ShortcutPolicy> {
        self.input.shortcut_policy()
    }
    fn supports_text_input(&self) -> bool {
        self.input.supports_text_input()
    }
    fn supports_modifier_sides(&self) -> bool {
        self.input.supports_modifier_sides()
    }
    fn peer_device_info(&mut self, info: Option<&DeviceInfo>) {
        self.input.set_arguments(helper_arguments(info));
    }
    fn device_name(&self) -> Option<String> {
        Some(self.service.state.name())
    }
    fn peer_name(&mut self, peer: &str, name: &str) -> Result<()> {
        self.service.saw(peer, self.socket);
        self.service.state.set_peer_name(peer, name)
    }
    fn unpaired(&mut self, peer: &str) -> Result<()> {
        // Any device may say this, so only a known one is worth a line.
        let known = self.service.state.peer(peer);
        if known != Default::default() {
            eprintln!("{} removed the pairing.", known.label(peer));
        }
        self.service.end_session(peer);
        self.service.state.forget(peer)
    }
    fn start_control(&mut self, peer: &str) -> Result<bool> {
        let name = self.service.state.peer(peer).label(peer);
        if !self.service.wait_for_uinput(self.socket)? {
            // A refusal makes the device give up. While this user is not at the
            // screen, access can still come, so close the connection instead:
            // the device then tries again.
            ensure!(
                at_the_screen(&self.service.config.seat, paths::uid()),
                "no access to /dev/uinput yet"
            );
            eprintln!("Refused {name}: this user cannot write to /dev/uinput. `extend-receiver status` explains why.");
            return Ok(false);
        }
        self.service.begin_session(self.connection, peer)?;
        self.service.saw(peer, self.socket);
        self.controlled_by = Some(name.clone());
        let started = self.input.start_control(peer)?;
        if started {
            eprintln!("{name} is controlling this computer.");
        }
        Ok(started)
    }
    fn move_to(&mut self, x: f64, y: f64) -> Result<()> {
        self.input.move_to(x, y)
    }
    fn input(&mut self, event: &InputEvent) -> Result<()> {
        self.input.input(event)
    }
    fn heartbeat(&mut self) -> Result<()> {
        self.check_access()?;
        self.input.heartbeat()
    }
    fn ending(&self) -> bool {
        self.service.ending(self.connection)
    }
    fn display_size(&self) -> Result<DisplaySize> {
        self.input.display_size()
    }
    fn finish(&mut self) {
        // Input is released before another device can take over.
        self.input.finish();
        if self.service.finish_session(self.connection) {
            if let Some(name) = &self.controlled_by {
                eprintln!("{name} no longer controls this computer.");
            }
        }
    }
}

/// Windows sends parts of a wheel notch where others send pixels.
pub(super) fn helper_arguments(info: Option<&DeviceInfo>) -> Vec<String> {
    let notches = info.is_some_and(|info| info.platform == "windows");
    let argument = notches.then(|| SCROLL_NOTCHES.to_owned());
    argument.into_iter().collect()
}

/// Whether this user's session is the active one at the computer itself. Yes if
/// that is unknown, since waiting for a change would then be pointless. The
/// file is what libsystemd's sd_seat_get_active reads.
fn at_the_screen(seat: &Path, uid: u32) -> bool {
    let user = format!("ACTIVE_UID={uid}");
    fs::read_to_string(seat).map_or(true, |seat| seat.lines().any(|line| line == user))
}

impl Service {
    /// Waits out a switch between sessions. The connection's deadline ends the
    /// wait early.
    fn wait_for_uinput(&self, socket: &TcpStream) -> Result<bool> {
        let deadline = Instant::now() + self.config.access_gap;
        while !self.uinput_ready() {
            ensure!(!self.stopping() && !hung_up(socket), "closed");
            if Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(true)
    }

    /// Makes this connection the session. An error closes the connection, as
    /// it would be while another device is in control, so its device retries.
    fn begin_session(&self, connection: u64, peer: &str) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        ensure!(!self.stopping(), "the receiver is stopping");
        ensure!(inner.session.is_none(), "another device is in control");
        let Some(place) = inner.connections.get_mut(&connection) else {
            bail!("the connection is closed");
        };
        // From here on the engine ends it after 10 s of silence.
        place.deadline = None;
        inner.session = Some(Session {
            connection,
            peer: peer.into(),
            ending: false,
        });
        Ok(())
    }

    fn finish_session(&self, connection: u64) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let session = &mut inner.session;
        session.take_if(|s| s.connection == connection).is_some()
    }

    fn ending(&self, connection: u64) -> bool {
        let inner = self.inner.lock().unwrap();
        let session = inner.session.as_ref();
        session.is_some_and(|s| s.connection == connection && s.ending)
    }

    /// Remembers where a paired device is, to tell it when it is unpaired.
    pub(super) fn saw(&self, peer: &str, socket: &TcpStream) {
        let saved = socket
            .peer_addr()
            .map_err(anyhow::Error::from)
            .and_then(|from| {
                let address = SocketAddr::new(from.ip(), self.config.peer_port);
                self.state.set_peer_address(peer, address)
            });
        if let Err(error) = saved {
            eprintln!("Could not save a device's address: {error:#}");
        }
    }
}
