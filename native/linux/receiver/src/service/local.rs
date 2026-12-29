//! Answers this user's commands over the local socket.
use super::{pairing::Update, Service};
use crate::{
    ipc::{self, Reply, Request},
    symbols::symbols,
};
use anyhow::Result;
use std::{
    io::BufReader,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        mpsc::{RecvTimeoutError, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

/// The other device sends its name right after pairing.
const NAME_LIMIT: Duration = Duration::from_secs(3);

pub(super) fn serve(service: &Arc<Service>, mut stream: UnixStream) {
    let service = service.clone();
    let _ = std::thread::Builder::new().spawn(move || {
        if let Err(error) = answer(&service, &mut stream) {
            let _ = ipc::send(
                &mut stream,
                &Reply::Error {
                    message: format!("{error:#}"),
                },
            );
        }
        // Also ends the thread that reads a pairing's answers.
        let _ = stream.shutdown(Shutdown::Both);
    });
}

fn answer(service: &Arc<Service>, stream: &mut UnixStream) -> Result<()> {
    let limit = Some(Duration::from_secs(5));
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(limit)?;
    stream.set_write_timeout(limit)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    match ipc::receive(&mut reader)? {
        Some(Request::Status) => ipc::send(stream, &Reply::Status(service.status())),
        Some(Request::Unpair { id }) => {
            service.unpair(&id)?;
            ipc::send(stream, &Reply::Done)
        }
        Some(Request::Pair { code }) => pair(service, stream, reader, code),
        Some(Request::Answer { .. }) => anyhow::bail!("No device is waiting for an answer."),
        None => Ok(()),
    }
}

fn pair(
    service: &Arc<Service>,
    stream: &mut UnixStream,
    mut reader: BufReader<UnixStream>,
    by_code: bool,
) -> Result<()> {
    let (open, updates, received) = service.open_pairing(by_code)?;
    let status = service.status();
    ipc::send(
        stream,
        &Reply::Window {
            name: status.name,
            addresses: status.addresses,
        },
    )?;
    // The command may take its time, but its end must close the window.
    stream.set_read_timeout(None)?;
    std::thread::Builder::new().spawn(move || {
        while let Ok(Some(Request::Answer { question, yes })) = ipc::receive(&mut reader) {
            let _ = updates.send(Update::Answer { question, yes });
        }
        let _ = updates.send(Update::Gone);
    })?;
    let mut asked: Option<(u64, Sender<bool>)> = None;
    let result = loop {
        match received.recv_timeout(Duration::from_millis(500)) {
            Ok(Update::Code(code)) => ipc::send(stream, &Reply::Code { code })?,
            Ok(Update::Ask {
                question,
                peer,
                known,
                symbols: indices,
                reply,
            }) => {
                asked = Some((question, reply));
                ipc::send(
                    stream,
                    &match indices {
                        Some(indices) => Reply::Symbols {
                            question,
                            id: peer,
                            known,
                            symbols: symbols(&indices),
                        },
                        None => Reply::Confirm { question, id: peer },
                    },
                )?;
            }
            // An answer counts only for the question it was given to.
            Ok(Update::Answer { question, yes }) => {
                if let Some((_, reply)) = asked.take_if(|(asked, _)| *asked == question) {
                    let _ = reply.send(yes);
                }
            }
            Ok(Update::Left) => {
                asked = None;
                ipc::send(stream, &Reply::Left)?;
            }
            Ok(Update::Finished(result)) => break result,
            Ok(Update::Gone) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                if service.stopping() {
                    return Ok(());
                }
            }
        }
    };
    drop(open);
    ipc::send(
        stream,
        &match result {
            Ok(Some(peer)) => {
                let name = peer_name(service, &peer);
                Reply::Result {
                    paired: true,
                    message: format!("Paired with {name}."),
                    name: Some(name),
                    id: Some(peer),
                }
            }
            Ok(None) => Reply::Result {
                paired: true,
                id: None,
                name: None,
                message: "This device was already paired.".into(),
            },
            Err(message) => Reply::Result {
                paired: false,
                id: None,
                name: None,
                message,
            },
        },
    )
}

fn peer_name(service: &Service, peer: &str) -> String {
    let deadline = Instant::now() + NAME_LIMIT;
    loop {
        let known = service.state.peer(peer);
        if known.name.is_some() || Instant::now() >= deadline || service.stopping() {
            return known.label(peer);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
