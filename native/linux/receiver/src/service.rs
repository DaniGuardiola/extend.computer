//! The running receiver. One thread accepts connections and keeps time; every
//! connection is served by a worker that is counted and has a deadline.
mod adverts;
mod incoming;
mod local;
mod pairing;
mod peers;
mod presence;
mod signals;
mod suspend;
#[cfg(test)]
mod tests;

use crate::{
    ipc::{self, Status},
    paths,
    state::State,
};
use adverts::Adverts;
use anyhow::{ensure, Context, Result};
use extend_computer_agent::{
    identity::Identity,
    protocol::{offer, set_local_offers},
    session::notify_unpair_if,
};
use pairing::Pairing;
use std::{
    collections::BTreeMap,
    io::{ErrorKind, Read, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use suspend::Suspend;

/// Control, pairing, unpairing and names. Peers assume these ports.
pub const CONTROL_PORT: u16 = 48177;
const PRESENCE_PORT: u16 = 48178;
/// How often deadlines and addresses are checked while nothing happens.
const TICK: Duration = Duration::from_secs(1);
/// A connection must have authenticated and asked for something by then. The
/// engine allows its handshake the same time.
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);
/// Unauthenticated connections per port, in total and from one address, so one
/// client on the network cannot use up every place.
const WAITING_LIMIT: usize = 16;
const WAITING_PER_ADDRESS: usize = 6;
const PEER_CHECK: Duration = Duration::from_secs(300);

pub struct Config {
    /// Started with `inject-control` for each session.
    helper: PathBuf,
    uinput: PathBuf,
    /// Where logind says whose session is on the screen.
    seat: PathBuf,
    /// How long access to uinput may be missing before that counts. A switch
    /// between two sessions of the same user takes it away for a moment.
    access_gap: Duration,
    socket: PathBuf,
    control: SocketAddr,
    presence: SocketAddr,
    /// Where paired devices listen for control and unpair requests.
    peer_port: u16,
    /// Where they answer whether they still know this computer.
    peer_presence_port: u16,
    advertise: bool,
}

pub struct Service {
    config: Config,
    identity: Identity,
    state: State,
    control_port: u16,
    inner: Mutex<Inner>,
    stopping: AtomicBool,
    wake: UnixStream,
}

#[derive(Default)]
struct Inner {
    next: u64,
    connections: BTreeMap<u64, Connection>,
    session: Option<Session>,
    pairing: Option<Pairing>,
    /// Counts the pairing windows opened and closed.
    pairing_changes: u64,
}

struct Connection {
    port: Port,
    address: IpAddr,
    socket: TcpStream,
    /// When to close it. None while its session or a question to the user has
    /// its own limit.
    deadline: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Port {
    Control,
    Presence,
}

/// The one device controlling this computer.
struct Session {
    connection: u64,
    peer: String,
    ending: bool,
}

/// Removes its connection when the worker is done, however it ends.
struct Ticket {
    service: Arc<Service>,
    id: u64,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.service
            .inner
            .lock()
            .unwrap()
            .connections
            .remove(&self.id);
    }
}

/// Runs the installed receiver until SIGTERM or SIGINT.
pub fn run() -> Result<()> {
    set_local_offers(vec![offer::INPUT_RECEIVE.into()]);
    let state = State::open(paths::data()?)?;
    let config = Config {
        // Names this process's own file, even after an upgrade replaced the
        // one it was started from.
        helper: "/proc/self/exe".into(),
        uinput: "/dev/uinput".into(),
        seat: "/run/systemd/seats/seat0".into(),
        access_gap: Duration::from_secs(5),
        socket: paths::socket(),
        control: (Ipv4Addr::UNSPECIFIED, CONTROL_PORT).into(),
        presence: (Ipv4Addr::UNSPECIFIED, PRESENCE_PORT).into(),
        peer_port: CONTROL_PORT,
        peer_presence_port: PRESENCE_PORT,
        advertise: true,
    };
    let server = Server::bind(config, state, || {
        Identity::load_persistent("default").context("Could not load this computer's identity")
    })?;
    signals::stop_on_termination(&server.service.wake)?;
    let status = server.service.status();
    eprintln!(
        "Ready as “{}”. Paired devices: {}.",
        status.name, status.paired
    );
    if !status.uinput {
        eprintln!("Not receiving yet: this user cannot write to /dev/uinput. `extend-receiver status` explains why.");
    }
    server.run()
}

struct Server {
    service: Arc<Service>,
    control: TcpListener,
    presence: TcpListener,
    presence_port: u16,
    local: ipc::Listener,
    woken: UnixStream,
}

impl Server {
    fn bind(
        config: Config,
        state: State,
        identity: impl FnOnce() -> Result<Identity>,
    ) -> Result<Self> {
        // First, so a second service stops before it touches anything else.
        let local = ipc::Listener::bind(&config.socket)?;
        let control = listen(config.control)?;
        let presence = listen(config.presence)?;
        let (wake, woken) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        woken.set_nonblocking(true)?;
        Ok(Self {
            presence_port: presence.local_addr()?.port(),
            service: Arc::new(Service {
                control_port: control.local_addr()?.port(),
                identity: identity()?,
                config,
                state,
                inner: Mutex::default(),
                stopping: AtomicBool::new(false),
                wake,
            }),
            control,
            presence,
            local,
            woken,
        })
    }

    fn run(mut self) -> Result<()> {
        let service = self.service.clone();
        let mut adverts = Adverts::new(service.control_port, self.presence_port);
        let mut next_peer_check = Instant::now();
        let mut suspend = Suspend::new();
        while !service.stopping() {
            self.wait()?;
            if self.stop_requested() {
                break;
            }
            if suspend.was_long() {
                service.end_stale_session();
            }
            // One connection per port and round keeps a flood on one port from
            // delaying the others.
            if let Some((socket, from)) = accepted(self.control.accept()) {
                incoming::serve(&service, socket, from);
            }
            if let Some((socket, from)) = accepted(self.presence.accept()) {
                presence::serve(&service, socket, from);
            }
            if let Some(stream) = accepted(self.local.accept()) {
                local::serve(&service, stream);
            }
            service.enforce_deadlines();
            if Instant::now() >= next_peer_check {
                next_peer_check = Instant::now() + PEER_CHECK;
                let service = service.clone();
                let _ = std::thread::Builder::new().spawn(move || service.check_peers());
            }
            let pairing = service.refresh_pairing();
            if service.config.advertise {
                adverts.refresh(pairing.then(|| service.state.name()), || {
                    service
                        .state
                        .trust
                        .load()
                        .is_ok_and(|records| !records.peers.is_empty())
                });
            }
        }
        drop((self.control, self.presence, self.local, adverts));
        service.stop();
        service.finish_connections(Duration::from_secs(3));
        Ok(())
    }

    /// Sleeps until a listener is ready, the service was woken or a tick passed.
    fn wait(&self) -> Result<()> {
        let mut sources = [
            self.control.as_raw_fd(),
            self.presence.as_raw_fd(),
            self.local.as_raw_fd(),
            self.woken.as_raw_fd(),
        ]
        .map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
        // The array outlives the call and its length is passed along.
        let ready = unsafe {
            libc::poll(
                sources.as_mut_ptr(),
                sources.len() as libc::nfds_t,
                TICK.as_millis() as i32,
            )
        };
        let error = std::io::Error::last_os_error();
        ensure!(
            ready >= 0 || error.kind() == ErrorKind::Interrupted,
            "waiting for connections failed: {error}"
        );
        Ok(())
    }

    fn stop_requested(&mut self) -> bool {
        let mut bytes = [0; 64];
        let count = self.woken.read(&mut bytes).unwrap_or(0);
        bytes[..count].contains(&signals::STOP)
    }
}

fn listen(address: SocketAddr) -> Result<TcpListener> {
    let listener = extend_computer_agent::local_network::bind_tcp_listener(address)
        .with_context(|| format!("Port {} is in use or unavailable", address.port()))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

fn accepted<T>(result: std::io::Result<T>) -> Option<T> {
    match result {
        Ok(connection) => Some(connection),
        Err(error) => {
            // A lasting error, such as too many open files, leaves the
            // connection waiting. Don't spin on it.
            if !matches!(
                error.kind(),
                ErrorKind::WouldBlock | ErrorKind::Interrupted | ErrorKind::ConnectionAborted
            ) {
                std::thread::sleep(Duration::from_millis(50));
            }
            None
        }
    }
}

impl Service {
    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    fn wake(&self) {
        // A full pipe already wakes the loop.
        let _ = (&self.wake).write(&[0]);
    }

    /// Ends every connection; their workers then release what they hold.
    fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        for connection in self.inner.lock().unwrap().connections.values() {
            let _ = connection.socket.shutdown(Shutdown::Both);
        }
        self.wake();
    }

    fn finish_connections(&self, limit: Duration) {
        let deadline = Instant::now() + limit;
        while !self.inner.lock().unwrap().connections.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Serves an accepted connection on its own thread, or closes it when its
    /// port has no place for it.
    fn admit(
        self: &Arc<Self>,
        port: Port,
        socket: TcpStream,
        address: IpAddr,
        work: impl FnOnce(&Ticket, TcpStream) + Send + 'static,
    ) {
        let Ok(tracked) = socket.try_clone() else {
            return;
        };
        let ticket = {
            let mut inner = self.inner.lock().unwrap();
            let waiting = || inner.connections.values().filter(|c| c.port == port);
            if self.stopping()
                || (port == Port::Control && inner.session.is_some())
                || waiting().count() >= WAITING_LIMIT
                || waiting().filter(|c| c.address == address).count() >= WAITING_PER_ADDRESS
            {
                return;
            }
            inner.next += 1;
            let id = inner.next;
            inner.connections.insert(
                id,
                Connection {
                    port,
                    address,
                    socket: tracked,
                    deadline: Some(Instant::now() + HANDSHAKE_LIMIT),
                },
            );
            Ticket {
                service: self.clone(),
                id,
            }
        };
        // A thread that cannot start drops the ticket and the socket.
        let _ = std::thread::Builder::new().spawn(move || work(&ticket, socket));
    }

    fn enforce_deadlines(&self) {
        let now = Instant::now();
        for connection in self.inner.lock().unwrap().connections.values_mut() {
            if connection.deadline.is_some_and(|deadline| deadline <= now) {
                connection.deadline = None;
                let _ = connection.socket.shutdown(Shutdown::Both);
            }
        }
    }

    fn uinput_ready(&self) -> bool {
        uinput_writable(&self.config.uinput)
    }

    fn status(&self) -> Status {
        let peer = {
            let inner = self.inner.lock().unwrap();
            inner.session.as_ref().map(|session| session.peer.clone())
        };
        let uinput = self.uinput_ready();
        Status {
            running: true,
            receiving: uinput && !self.stopping(),
            uinput,
            session: peer.map(|id| ipc::Session {
                name: self.state.peer(&id).label(&id),
                id,
            }),
            ..offline_status(&self.state, self.control_port)
        }
    }

    /// Removes a device's access at once. Its session, if any, ends with a
    /// notice so the device does not try to reconnect.
    fn unpair(self: &Arc<Self>, id: &str) -> Result<()> {
        ensure!(self.state.trusts(id), "This device is not paired.");
        let address = self.state.peer(id).address;
        let ending = self.end_session(id);
        self.state.trust.complete_unpair(id)?;
        self.state.forget(id)?;
        eprintln!("Unpaired {}.", crate::state::short(id));
        if let Some(address) = address {
            let service = self.clone();
            let id = id.to_owned();
            let _ = std::thread::Builder::new().spawn(move || {
                // The device accepts the notice once its session is over.
                let deadline = Instant::now() + ENDING_LIMIT + Duration::from_secs(2);
                while ending && service.controlled_by(&id) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let _ = notify_unpaired(&service.identity, &service.state, &id, address);
            });
        }
        Ok(())
    }

    fn controlled_by(&self, peer: &str) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.session.as_ref().is_some_and(|s| s.peer == peer)
    }

    /// The session ends at the peer's next message, at most 500 ms away; a
    /// silent peer is cut off at the limit.
    fn end_session(&self, peer: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(session) = inner.session.as_mut().filter(|s| s.peer == peer) else {
            return false;
        };
        session.ending = true;
        let id = session.connection;
        if let Some(connection) = inner.connections.get_mut(&id) {
            connection.deadline = Some(Instant::now() + ENDING_LIMIT);
        }
        true
    }

    /// The controlling device gave up while this computer slept, but its
    /// goodbye was lost, and the engine would wait 10 s more for it. Returns
    /// once the session is over, since the device's next connection may be
    /// waiting already and is refused while there is one.
    fn end_stale_session(&self) {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            {
                let inner = self.inner.lock().unwrap();
                let Some(session) = &inner.session else {
                    return;
                };
                if let Some(connection) = inner.connections.get(&session.connection) {
                    let _ = connection.socket.shutdown(Shutdown::Both);
                }
            }
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

const ENDING_LIMIT: Duration = Duration::from_secs(3);

/// Access is checked without opening the device: that alone must not happen
/// before a paired device takes control.
pub fn uinput_writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes())
        // The string is valid and NUL-terminated for the call.
        .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
}

/// What is known without a running service.
pub fn offline_status(state: &State, port: u16) -> Status {
    Status {
        uinput: uinput_writable(Path::new("/dev/uinput")),
        name: state.name(),
        addresses: adverts::addresses()
            .into_iter()
            .filter(IpAddr::is_ipv4)
            .map(|address| SocketAddr::new(address, port).to_string())
            .collect(),
        paired: state.peers().map_or(0, |peers| peers.len()),
        ..Status::default()
    }
}

/// Tells a device that it was unpaired. It also finds out by itself the next
/// time it checks on this computer.
pub fn notify_unpaired(
    identity: &Identity,
    state: &State,
    id: &str,
    address: SocketAddr,
) -> Result<()> {
    let socket =
        extend_computer_agent::local_network::connect_timeout(&address, Duration::from_secs(2))?;
    notify_unpair_if(socket, identity, id, || !state.trusts(id))
}
