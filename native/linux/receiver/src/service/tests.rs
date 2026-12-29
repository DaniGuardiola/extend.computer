//! A real service on loopback, talked to by the engine's own client side: the
//! same calls the desktop app makes. Input goes to a script, never to uinput.
use super::*;
use crate::ipc::{Reply, Request};
use extend_computer_agent::{
    device_info::DeviceInfo,
    error::EngineError,
    input::InputEvent,
    session::{
        self, exchange_device_name, notify_unpair, pair_visually, pairing_status, query_presence,
        serve_presence, Client, Decision, Presence,
    },
    trust::TrustStore,
};
use std::{
    fs,
    io::BufReader,
    os::unix::fs::{symlink, PermissionsExt},
    sync::{mpsc, OnceLock},
    thread::{self, sleep, spawn, JoinHandle},
};

/// Records its input beside the path it was started as. One script serves all
/// tests, written before any of them starts a process: Linux refuses to run a
/// file that another test's fork still holds open for writing (ETXTBSY).
fn helper_script() -> &'static Path {
    static SCRIPT: OnceLock<PathBuf> = OnceLock::new();
    SCRIPT.get_or_init(|| {
        let path = tempfile::tempdir().unwrap().keep().join("helper");
        let script = r#"#!/bin/sh
events="$(dirname "$0")/events"
echo "START $*" >> "$events"
echo 'READY 1280 800 input-text-v1 input-shortcuts-control-v1'
while IFS= read -r line; do echo "$line" >> "$events"; echo OK; done
echo END >> "$events"
"#;
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    })
}

struct Receiver {
    root: tempfile::TempDir,
    service: Arc<Service>,
    control: SocketAddr,
    presence: SocketAddr,
    worker: Option<JoinHandle<Result<()>>>,
}

impl Receiver {
    fn start() -> Self {
        Self::with(|_, _| {})
    }

    fn with(prepare: impl FnOnce(&mut Config, &State)) -> Self {
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("run");
        fs::create_dir(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(helper_script(), root.path().join("helper")).unwrap();
        fs::write(root.path().join("uinput"), "").unwrap();
        let state = State::open(root.path().join("state")).unwrap();
        state.set_name("Deck").unwrap();
        let seat = root.path().join("seat0");
        fs::write(&seat, format!("ACTIVE_UID={}\n", paths::uid())).unwrap();
        let mut config = Config {
            helper: root.path().join("helper"),
            uinput: root.path().join("uinput"),
            seat,
            access_gap: Duration::from_millis(300),
            socket: runtime.join("receiver.sock"),
            control: "127.0.0.1:0".parse().unwrap(),
            presence: "127.0.0.1:0".parse().unwrap(),
            peer_port: 9,
            peer_presence_port: 9,
            advertise: false,
        };
        prepare(&mut config, &state);
        let server = Server::bind(config, state, || Ok(Identity::generate())).unwrap();
        Self {
            service: server.service.clone(),
            control: server.control.local_addr().unwrap(),
            presence: server.presence.local_addr().unwrap(),
            worker: Some(spawn(move || server.run())),
            root,
        }
    }

    fn id(&self) -> String {
        self.service.identity.fingerprint()
    }

    fn events(&self) -> String {
        fs::read_to_string(self.root.path().join("events")).unwrap_or_default()
    }

    fn connect(&self) -> TcpStream {
        TcpStream::connect(self.control).unwrap()
    }

    fn ask(&self, request: &Request) -> Result<Reply> {
        Ok(ipc::ask(&self.service.config.socket, request)?.unwrap())
    }

    fn status(&self) -> Status {
        match self.ask(&Request::Status).unwrap() {
            Reply::Status(status) => status,
            other => panic!("{other:?}"),
        }
    }

    fn set_access(&self, access: bool) {
        let uinput = self.root.path().join("uinput");
        if access {
            fs::write(uinput, "").unwrap();
        } else {
            fs::remove_file(uinput).unwrap();
        }
    }

    /// The user whose session is on the screen; None while there is none.
    fn set_active_user(&self, uid: Option<u32>) {
        let seat = uid.map_or(String::new(), |uid| format!("ACTIVE_UID={uid}\n"));
        fs::write(
            self.root.path().join("seat0"),
            format!("IS_SEAT0=1\n{seat}"),
        )
        .unwrap();
    }

    fn open_pairing(&self) -> Window {
        self.open_window(false)
    }

    fn open_window(&self, code: bool) -> Window {
        let mut stream = ipc::connect(&self.service.config.socket).unwrap().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        ipc::send(&mut stream, &Request::Pair { code }).unwrap();
        let mut window = Window {
            replies: BufReader::new(stream.try_clone().unwrap()),
            stream,
            question: 0,
        };
        assert!(matches!(window.next(), Reply::Window { name, .. } if name == "Deck"));
        window
    }

    fn stop(&mut self) {
        self.service.stop();
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap().unwrap();
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.service.stop();
    }
}

/// The connection a `pair` command holds.
struct Window {
    replies: BufReader<UnixStream>,
    stream: UnixStream,
    question: u64,
}

impl Window {
    fn next(&mut self) -> Reply {
        let reply = ipc::receive(&mut self.replies).unwrap().unwrap();
        if let Reply::Symbols { question, .. } | Reply::Confirm { question, .. } = &reply {
            self.question = *question;
        }
        reply
    }

    fn code(&mut self) -> String {
        match self.next() {
            Reply::Code { code } => code,
            other => panic!("{other:?}"),
        }
    }

    fn answer(&mut self, yes: bool) {
        let question = self.question;
        ipc::send(&mut self.stream, &Request::Answer { question, yes }).unwrap();
    }
}

struct Mac {
    _root: tempfile::TempDir,
    identity: Arc<Identity>,
    trust: TrustStore,
}

impl Mac {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        Self {
            identity: Arc::new(Identity::generate()),
            trust: TrustStore::open(root.path()).unwrap(),
            _root: root,
        }
    }

    fn paired_with(receiver: &Receiver) -> Self {
        let mac = Self::new();
        mac.trust.remember(&receiver.id()).unwrap();
        receiver.service.state.trust.remember(&mac.id()).unwrap();
        mac
    }

    fn id(&self) -> String {
        self.identity.fingerprint()
    }

    /// Runs the desktop's pairing call; the shown symbols come back first.
    fn pair(
        &self,
        receiver: &Receiver,
        accept: bool,
    ) -> (mpsc::Receiver<[u8; 8]>, JoinHandle<Result<String>>) {
        let (shown, symbols) = mpsc::channel();
        let (identity, trust) = (self.identity.clone(), self.trust.clone());
        let socket = receiver.connect();
        let pairing = spawn(move || {
            pair_visually(socket, &identity, &trust, |_, symbols| {
                shown.send(*symbols).unwrap();
                accept
            })
        });
        (symbols, pairing)
    }

    /// Runs the desktop's pairing call with a manual code.
    fn enter(&self, receiver: &Receiver, code: &str) -> JoinHandle<Result<()>> {
        let (identity, trust) = (self.identity.clone(), self.trust.clone());
        let (socket, code) = (receiver.connect(), code.to_owned());
        spawn(move || {
            Client::connect(socket, &identity, &trust, Some(&code), None, |_, _| {
                Decision::Remember
            })
            .and_then(Client::close)
        })
    }

    /// Answers one presence check, as the desktop app does all the time.
    fn answer_presence(&self, listener: &TcpListener, name: &str) -> JoinHandle<Result<()>> {
        let (identity, trust) = (self.identity.clone(), self.trust.clone());
        let (listener, name) = (listener.try_clone().unwrap(), name.to_owned());
        spawn(move || {
            let (socket, _) = listener.accept()?;
            serve_presence(socket, &identity, &trust, || Presence {
                receiving: false,
                port: 48177,
                name,
            })
        })
    }

    fn client(&self, receiver: &Receiver) -> Result<Client> {
        Client::connect(
            receiver.connect(),
            &self.identity,
            &self.trust,
            None,
            Some(&receiver.id()),
            |_, _| Decision::Deny,
        )
    }

    fn control(&self, receiver: &Receiver) -> Result<Client> {
        let mut client = self.client(receiver)?;
        client.request_control()?;
        Ok(client)
    }

    fn presence(&self, receiver: &Receiver) -> Result<Option<session::Presence>> {
        let socket = TcpStream::connect(receiver.presence)?;
        query_presence(socket, &self.identity, &receiver.id())
    }
}
#[track_caller]
fn wait(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out");
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn both_users_compare_the_same_symbols_before_trust_is_saved() {
    let receiver = Receiver::start();
    let mac = Mac::new();
    let mut window = receiver.open_pairing();
    let (symbols, pairing) = mac.pair(&receiver, true);
    let Reply::Symbols {
        id,
        symbols: shown,
        known: None,
        ..
    } = window.next()
    else {
        panic!("no symbols")
    };
    assert_eq!(id, mac.id());
    assert_eq!(
        shown,
        crate::symbols::symbols(&symbols.recv_timeout(Duration::from_secs(5)).unwrap())
    );
    // The other user already agreed; this one has not.
    sleep(Duration::from_millis(200));
    assert!(!receiver.service.state.trusts(&id));
    window.answer(true);
    assert_eq!(pairing.join().unwrap().unwrap(), receiver.id());
    // The desktop app sends its name next.
    let name = exchange_device_name(
        receiver.connect(),
        &mac.identity,
        &receiver.id(),
        "Sam’s Mac",
    )
    .unwrap();
    assert_eq!(name, "Deck");
    assert_eq!(
        window.next(),
        Reply::Result {
            paired: true,
            id: Some(mac.id()),
            name: Some("Sam’s Mac".into()),
            message: "Paired with Sam’s Mac.".into(),
        }
    );
    let (_, known) = receiver.service.state.find("Sam’s Mac").unwrap();
    assert_eq!(known.address, Some("127.0.0.1:9".parse().unwrap()));
    // One device per window.
    assert!(receiver.service.inner.lock().unwrap().pairing.is_none());
    assert!(pairing_status(receiver.connect(), &mac.identity, &receiver.id()).unwrap());
    assert!(!receiver.events().contains("START"));
}

#[test]
fn either_user_can_refuse() {
    for (here, there) in [(false, true), (true, false)] {
        let receiver = Receiver::start();
        let mac = Mac::new();
        let mut window = receiver.open_pairing();
        // An answer from before the question does not count.
        window.answer(true);
        let (_symbols, pairing) = mac.pair(&receiver, there);
        assert!(matches!(window.next(), Reply::Symbols { .. }));
        window.answer(here);
        assert!(pairing.join().unwrap().is_err());
        assert!(matches!(window.next(), Reply::Result { paired: false, .. }));
        assert!(!receiver.service.state.trusts(&mac.id()));
        assert!(receiver.service.state.peers().unwrap().is_empty());
        assert!(!mac.trust.load().unwrap().peers.contains_key(&receiver.id()));
    }
}

#[test]
fn the_manual_code_pairs_once_and_still_asks() {
    let receiver = Receiver::start();
    let mut window = receiver.open_window(true);
    let code = window.code();
    let mac = Mac::new();
    // A wrong code uses up the shown one, and the user is never asked.
    let wrong = mac.enter(&receiver, "0000-0000-0000-0000");
    assert!(wrong.join().unwrap().is_err());
    let renewed = window.code();
    assert_ne!(code, renewed);
    let pairing = mac.enter(&receiver, &renewed);
    assert!(matches!(window.next(), Reply::Confirm { id, .. } if id == mac.id()));
    assert!(!receiver.service.state.trusts(&mac.id()));
    window.answer(true);
    pairing.join().unwrap().unwrap();
    assert!(matches!(window.next(), Reply::Result { paired: true, .. }));
    assert!(receiver.service.state.trusts(&mac.id()));
}

#[test]
fn pairing_needs_an_open_window() {
    let receiver = Receiver::start();
    let mac = Mac::new();
    assert!(mac.pair(&receiver, true).1.join().unwrap().is_err());
    let mut window = receiver.open_window(true);
    let first = window.code();
    // Codes are renewed while the window stays open.
    if let Some(pairing) = &mut receiver.service.inner.lock().unwrap().pairing {
        pairing.expire();
    }
    receiver.service.wake();
    assert_ne!(window.code(), first);
    let mut second = ipc::connect(&receiver.service.config.socket)
        .unwrap()
        .unwrap();
    ipc::send(&mut second, &Request::Pair { code: false }).unwrap();
    assert!(matches!(
        ipc::receive(&mut BufReader::new(second)).unwrap(),
        Some(Reply::Error { .. })
    ));
    drop(window);
    wait(|| receiver.service.inner.lock().unwrap().pairing.is_none());
    assert!(mac.pair(&receiver, true).1.join().unwrap().is_err());
    assert!(receiver.service.state.peers().unwrap().is_empty());
}

#[test]
fn ending_the_command_cancels_a_waiting_device() {
    let receiver = Receiver::start();
    let mac = Mac::new();
    let mut window = receiver.open_pairing();
    let (_symbols, pairing) = mac.pair(&receiver, true);
    assert!(matches!(window.next(), Reply::Symbols { .. }));
    let started = Instant::now();
    drop(window);
    assert!(pairing.join().unwrap().is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(!receiver.service.state.trusts(&mac.id()));
}

#[test]
fn a_device_that_leaves_makes_room_for_another() {
    let receiver = Receiver::start();
    let mut window = receiver.open_pairing();
    let (_symbols, pairing) = Mac::new().pair(&receiver, false);
    assert!(matches!(window.next(), Reply::Symbols { .. }));
    assert!(pairing.join().unwrap().is_err());
    assert_eq!(window.next(), Reply::Left);
    // Nobody is asked about until late answers have arrived.
    let mac = Mac::new();
    assert!(mac.pair(&receiver, true).1.join().unwrap().is_err());
    wait(|| receiver.service.refresh_pairing());
    let left = window.question;
    let (_symbols, pairing) = mac.pair(&receiver, true);
    assert!(matches!(window.next(), Reply::Symbols { .. }));
    // An answer to the first device says nothing about the second.
    let asked = std::mem::replace(&mut window.question, left);
    window.answer(true);
    sleep(Duration::from_millis(300));
    assert!(!receiver.service.state.trusts(&mac.id()));
    window.question = asked;
    window.answer(true);
    assert_eq!(pairing.join().unwrap().unwrap(), receiver.id());
    assert!(matches!(window.next(), Reply::Result { paired: true, .. }));
}

#[test]
fn symbols_never_appear_while_a_code_is_expected() {
    let receiver = Receiver::start();
    let mut window = receiver.open_window(true);
    let code = window.code();
    let stranger = Mac::new();
    assert!(stranger.pair(&receiver, true).1.join().unwrap().is_err());
    // It has neither asked anything nor used up the code, and nothing invites
    // devices that would compare symbols.
    assert!(!receiver.service.refresh_pairing());
    let mac = Mac::new();
    let pairing = mac.enter(&receiver, &code);
    assert!(matches!(window.next(), Reply::Confirm { id, .. } if id == mac.id()));
    window.answer(true);
    pairing.join().unwrap().unwrap();
    assert!(!receiver.service.state.trusts(&stranger.id()));
}

#[test]
fn a_device_let_in_by_a_closed_window_cannot_ask_in_the_next() {
    let receiver = Receiver::start();
    let service = &receiver.service;
    let socket = receiver.connect();
    let window = receiver.open_pairing();
    let (old, _) = service.pairing_window(pairing::Mode::Visual).unwrap();
    drop(window);
    wait(|| service.inner.lock().unwrap().pairing.is_none());
    for code in [true, false] {
        let mut window = receiver.open_window(code);
        if code {
            window.code();
        }
        assert!(!service.ask(99, Some(old), &socket, "stranger", Some([0; 8])));
        // Nor does its end count as this window's.
        service.finish_pairing(99, Some(old), &socket, pairing::Mode::Code, &Ok(()));
        let inner = service.inner.lock().unwrap();
        assert!(inner.pairing.as_ref().unwrap().free());
        drop(inner);
        let stream = &window.stream;
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        assert!(ipc::receive::<Reply>(&mut window.replies).is_err());
        drop(window);
        wait(|| service.inner.lock().unwrap().pairing.is_none());
    }
}

#[test]
fn the_helper_is_told_how_the_sender_scrolls() {
    let arguments = |platform: &str| {
        incoming::helper_arguments(Some(&DeviceInfo {
            platform: platform.into(),
            kind: Default::default(),
        }))
    };
    assert_eq!(arguments("windows"), ["scroll-notches"]);
    assert!(arguments("macos").is_empty());
    assert!(incoming::helper_arguments(None).is_empty());
}

#[test]
fn an_expired_code_is_refused_but_a_late_answer_is_not() {
    let receiver = Receiver::start();
    let mut window = receiver.open_window(true);
    window.code();
    // The engine must still accept its window when the last answer can come.
    let service = &receiver.service;
    let (_, mut claimed) = service.pairing_window(pairing::Mode::Code).unwrap();
    let (_, end) = claimed.claim().unwrap();
    assert!(end > Instant::now() + Duration::from_secs(120 + 90));
    // The next one is not offered once it is past its end.
    window.code();
    let mut inner = service.inner.lock().unwrap();
    let pairing = inner.pairing.as_mut().unwrap();
    pairing.expire();
    assert!(pairing.take_code().is_none());
}

#[test]
fn refusing_a_paired_device_says_that_it_keeps_its_access() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    let state = &receiver.service.state;
    state.set_peer_name(&mac.id(), "Mac").unwrap();
    let mut window = receiver.open_pairing();
    let (_symbols, pairing) = mac.pair(&receiver, true);
    assert!(matches!(window.next(), Reply::Symbols { known: Some(name), .. } if name == "Mac"));
    window.answer(false);
    assert!(pairing.join().unwrap().is_err());
    let Reply::Result {
        paired: false,
        message,
        ..
    } = window.next()
    else {
        panic!("no result")
    };
    let command = format!("extend-receiver unpair {}", crate::state::short(&mac.id()));
    assert!(message.contains("still has access") && message.contains(&command));
    assert!(state.trusts(&mac.id()));
}

#[test]
fn a_paired_device_controls_and_reconnects() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    receiver
        .service
        .state
        .set_peer_name(&mac.id(), "Mac")
        .unwrap();
    for _ in 0..2 {
        let mut client = mac.client(&receiver).unwrap();
        let display = client.request_control().unwrap();
        assert_eq!((display.width, display.height), (1280., 800.));
        assert!(client.supports_text_input());
        client.queue_cursor(0.25, 0.5).unwrap();
        client
            .queue_input(InputEvent::Text {
                value: "Café".into(),
            })
            .unwrap();
        client.probe().unwrap();
        assert_eq!(receiver.status().session.unwrap().name, "Mac");
        client.close().unwrap();
        wait(|| receiver.status().session.is_none());
    }
    let events = receiver.events();
    let lines: Vec<_> = events.lines().collect();
    assert_eq!(lines.len(), 10, "{events}");
    assert_eq!(lines[..5], lines[5..]);
    assert_eq!(lines[0], "START inject-control");
    assert_eq!(lines[1], "0.25 0.5");
    assert!(lines[2].contains("Café"));
    assert_eq!(lines[3..5], ["ALIVE", "END"]);
}

#[test]
fn after_a_sleep_the_device_can_take_control_again_at_once() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    // The device is gone, but nothing told the receiver.
    let _stale = mac.control(&receiver).unwrap();
    assert!(mac.control(&receiver).is_err());
    receiver.service.end_stale_session();
    assert!(receiver.status().session.is_none());
    assert!(receiver.events().ends_with("END\n"));
    let client = mac.control(&receiver).unwrap();
    client.close().unwrap();
    // Without a session there is nothing to end.
    wait(|| receiver.status().session.is_none());
    receiver.service.end_stale_session();
}

#[test]
fn strangers_get_neither_control_nor_metadata() {
    let receiver = Receiver::start();
    let mac = Mac::new();
    mac.trust.remember(&receiver.id()).unwrap();
    assert!(mac.presence(&receiver).unwrap().is_none());
    assert_eq!(
        mac.client(&receiver).err().unwrap().downcast_ref(),
        Some(&EngineError::PeerUnpaired)
    );
    assert!(
        exchange_device_name(receiver.connect(), &mac.identity, &receiver.id(), "Mac").is_err()
    );
    assert!(receiver.service.state.peers().unwrap().is_empty());
    assert_eq!(receiver.events(), "");
}

#[test]
fn one_device_controls_while_presence_answers() {
    let receiver = Receiver::start();
    let (first, second) = (Mac::paired_with(&receiver), Mac::paired_with(&receiver));
    let mut client = first.control(&receiver).unwrap();
    let started = Instant::now();
    let error = second.control(&receiver).err().unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    // The desktop app retries this kind of error only.
    assert!(
        extend_computer_agent::error::is_connection_failure(&error),
        "{error:#}"
    );
    for mac in [&first, &second] {
        let presence = mac.presence(&receiver).unwrap().unwrap();
        assert!(presence.receiving);
        assert_eq!(presence.port, receiver.control.port());
        assert_eq!(presence.name, "Deck");
    }
    client.probe().unwrap();
    // A connection that authenticated before the session began is refused too.
    client.close().unwrap();
    wait(|| receiver.status().session.is_none());
    let mut late = second.client(&receiver).unwrap();
    let mut client = first.control(&receiver).unwrap();
    let error = late.request_control().err().unwrap();
    assert!(
        extend_computer_agent::error::is_connection_failure(&error),
        "{error:#}"
    );
    client.probe().unwrap();
}

#[test]
fn silent_connections_block_neither_port_and_expire() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    let mut silent: Vec<_> = (0..WAITING_PER_ADDRESS - 1)
        .flat_map(|_| [receiver.control, receiver.presence])
        .map(|address| TcpStream::connect(address).unwrap())
        .collect();
    let started = Instant::now();
    assert!(mac.presence(&receiver).unwrap().is_some());
    mac.control(&receiver).unwrap().close().unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    // Beyond its share an address is turned away at once.
    wait(|| receiver.service.inner.lock().unwrap().connections.len() == silent.len());
    let _last = receiver.connect();
    let mut refused = receiver.connect();
    refused
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    assert!(matches!(refused.read(&mut [0]), Ok(0)));
    // One that never says anything is closed at its deadline.
    let inner = &receiver.service.inner;
    for connection in inner.lock().unwrap().connections.values_mut() {
        connection.deadline = Some(Instant::now());
    }
    receiver.service.wake();
    for socket in &mut silent {
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert!(matches!(socket.read(&mut [0]), Ok(0)));
    }
    wait(|| inner.lock().unwrap().connections.is_empty());
}

#[test]
fn a_paired_device_that_asks_for_nothing_is_closed() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    let mut idle = mac.client(&receiver).unwrap();
    idle.probe().unwrap();
    for connection in receiver
        .service
        .inner
        .lock()
        .unwrap()
        .connections
        .values_mut()
    {
        assert!(connection.deadline.is_some());
        connection.deadline = Some(Instant::now());
    }
    receiver.service.wake();
    wait(|| {
        receiver
            .service
            .inner
            .lock()
            .unwrap()
            .connections
            .is_empty()
    });
    assert!(idle.request_control().is_err());
}

#[test]
fn without_uinput_control_is_refused_and_presence_says_so() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    receiver.set_access(false);
    let error = mac.control(&receiver).err().unwrap();
    assert_eq!(
        error.downcast_ref(),
        Some(&EngineError::RemoteConsentDenied)
    );
    assert!(!mac.presence(&receiver).unwrap().unwrap().receiving);
    let status = receiver.status();
    assert!(status.running && !status.receiving && !status.uinput);
    assert_eq!(receiver.events(), "");
    // Access is checked each time, so it works without a restart.
    receiver.set_access(true);
    mac.control(&receiver).unwrap().close().unwrap();
}

#[test]
fn a_device_retries_while_access_can_still_come() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    receiver.set_access(false);
    // At boot, or while somebody else is at the screen.
    for user in [None, Some(paths::uid() + 1)] {
        receiver.set_active_user(user);
        let error = mac.control(&receiver).err().unwrap();
        assert!(
            extend_computer_agent::error::is_connection_failure(&error),
            "{error:#}"
        );
    }
    // A short gap is waited out.
    let mut client = mac.client(&receiver).unwrap();
    thread::scope(|scope| {
        scope.spawn(|| {
            sleep(Duration::from_millis(100));
            receiver.set_access(true);
        });
        client.request_control().unwrap();
    });
    client.close().unwrap();
}

#[test]
fn a_session_ends_when_access_is_withdrawn() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    let mut client = mac.control(&receiver).unwrap();
    client.probe().unwrap();
    receiver.set_access(false);
    let started = Instant::now();
    let error = loop {
        match client.probe() {
            Ok(_) => sleep(Duration::from_millis(50)),
            Err(error) => break error,
        }
        assert!(started.elapsed() < Duration::from_secs(5));
    };
    assert!(started.elapsed() >= receiver.service.config.access_gap);
    assert!(
        extend_computer_agent::error::is_connection_failure(&error),
        "{error:#}"
    );
    wait(|| receiver.events().ends_with("END\n"));
}

#[test]
fn a_session_survives_a_short_loss_of_access() {
    let receiver = Receiver::with(|config, _| config.access_gap = Duration::from_secs(5));
    let mac = Mac::paired_with(&receiver);
    let mut client = mac.control(&receiver).unwrap();
    receiver.set_access(false);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(2500) {
        // Long enough to be noticed.
        if started.elapsed() > Duration::from_millis(1500) {
            fs::write(receiver.root.path().join("uinput"), "").unwrap();
        }
        client.probe().unwrap();
        sleep(Duration::from_millis(50));
    }
    client.close().unwrap();
}

#[test]
fn a_device_that_forgot_this_computer_loses_its_access() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mac = Mac::new();
    let answered = mac.answer_presence(&listener, "Mac");
    // The first check runs when the service starts.
    let receiver = Receiver::with(|config, state| {
        config.peer_presence_port = listener.local_addr().unwrap().port();
        state.trust.remember(&mac.id()).unwrap();
        let address = "127.0.0.1:9".parse().unwrap();
        state.set_peer_address(&mac.id(), address).unwrap();
    });
    answered.join().unwrap().unwrap();
    let state = &receiver.service.state;
    wait(|| !state.trusts(&mac.id()) && state.peer(&mac.id()).address.is_none());
}

#[test]
fn only_a_devices_own_answer_changes_its_pairing() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let receiver = Receiver::with(|config, _| config.peer_presence_port = port);
    let (service, address) = (&receiver.service, IpAddr::from([127, 0, 0, 1]));
    let mac = Mac::paired_with(&receiver);

    // A new name arrives with the answer.
    let answered = mac.answer_presence(&listener, "Renamed");
    service.check_peer(&mac.id(), address).unwrap();
    answered.join().unwrap().unwrap();
    assert_eq!(service.state.peer(&mac.id()).label(&mac.id()), "Renamed");

    // Another device now has the address, and doesn't know this computer.
    let answered = Mac::new().answer_presence(&listener, "Other");
    assert!(service.check_peer(&mac.id(), address).is_err());
    let _ = answered.join().unwrap();
    assert!(service.state.trusts(&mac.id()));

    // The device forgot this computer, but may be pairing with it again.
    mac.trust.complete_unpair(&receiver.id()).unwrap();
    let window = receiver.open_pairing();
    let answered = mac.answer_presence(&listener, "Mac");
    assert!(service.check_peer(&mac.id(), address).is_err());
    answered.join().unwrap().unwrap();
    assert!(service.state.trusts(&mac.id()));
    drop(window);
    wait(|| service.inner.lock().unwrap().pairing.is_none());
    let answered = mac.answer_presence(&listener, "Mac");
    service.check_peer(&mac.id(), address).unwrap();
    answered.join().unwrap().unwrap();
    assert!(!service.state.trusts(&mac.id()));
}

#[test]
fn the_other_device_can_unpair() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    exchange_device_name(receiver.connect(), &mac.identity, &receiver.id(), "Mac").unwrap();
    let other = Mac::paired_with(&receiver);
    notify_unpair(receiver.connect(), &mac.identity, &receiver.id()).unwrap();
    let peers = receiver.service.state.peers().unwrap();
    assert_eq!(peers.keys().collect::<Vec<_>>(), [&other.id()]);
    wait(|| receiver.service.state.peer(&mac.id()).name.is_none());
    assert!(mac.presence(&receiver).unwrap().is_none());
}

#[test]
fn unpairing_here_ends_the_session_and_tells_the_device() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let receiver = Receiver::with(|config, _| config.peer_port = port);
    let mac = Mac::paired_with(&receiver);
    // The desktop app accepts the notice like any incoming connection.
    let (identity, trust) = (mac.identity.clone(), mac.trust.clone());
    let notice = spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        session::serve_connection(socket, &identity, &trust, &mut None, |_, _| Decision::Deny)
    });
    let mut client = mac.control(&receiver).unwrap();
    client.probe().unwrap();
    let id = mac.id();
    assert_eq!(
        receiver.ask(&Request::Unpair { id: id.clone() }).unwrap(),
        Reply::Done
    );
    assert!(!receiver.service.state.trusts(&id));
    let error = client.probe().err().unwrap();
    assert_eq!(error.downcast_ref(), Some(&EngineError::RemoteEnded));
    drop(client);
    notice.join().unwrap().unwrap();
    assert!(!mac.trust.load().unwrap().peers.contains_key(&receiver.id()));
    wait(|| receiver.events().ends_with("END\n"));
    assert!(receiver.ask(&Request::Unpair { id }).is_err());
}

#[test]
fn a_silent_session_still_ends_when_unpaired() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    let _client = mac.control(&receiver).unwrap();
    receiver.ask(&Request::Unpair { id: mac.id() }).unwrap();
    let limit = Instant::now() + ENDING_LIMIT + TICK * 2;
    wait(|| receiver.status().session.is_none());
    assert!(Instant::now() < limit);
    assert!(receiver.events().ends_with("END\n"));
}

#[test]
fn a_new_name_is_used_at_once() {
    let receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    receiver.service.state.set_name("Couch").unwrap();
    assert_eq!(mac.presence(&receiver).unwrap().unwrap().name, "Couch");
    let name =
        exchange_device_name(receiver.connect(), &mac.identity, &receiver.id(), "Mac").unwrap();
    assert_eq!(name, "Couch");
}

#[test]
fn stopping_releases_input_promptly() {
    let mut receiver = Receiver::start();
    let mac = Mac::paired_with(&receiver);
    let mut client = mac.control(&receiver).unwrap();
    client.probe().unwrap();
    let _silent = receiver.connect();
    let started = Instant::now();
    receiver.stop();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(receiver.events().ends_with("END\n"));
    assert!(client.probe().is_err());
    assert!(ipc::connect(&receiver.service.config.socket)
        .unwrap()
        .is_none());
}
