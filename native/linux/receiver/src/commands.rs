//! The commands. Those that change a running service go through its socket;
//! the rest read the same files it does.
mod pair;

use crate::{
    install,
    ipc::{self, Reply, Request, Status},
    paths,
    service::{notify_unpaired, offline_status, CONTROL_PORT},
    state::{short, State},
};
use anyhow::{bail, Result};
use extend_computer_agent::identity::Identity;
pub use pair::pair;
use serde_json::json;

pub fn status(json: bool) -> Result<()> {
    let status = current_status()?;
    if json {
        println!("{}", serde_json::to_string(&status)?);
        return Ok(());
    }
    println!("Name:       {}", status.name);
    println!("Running:    {}", yes_no(status.running));
    println!("Receiving:  {}", yes_no(status.receiving));
    println!("Addresses:  {}", status.addresses.join(", "));
    println!("Paired:     {}", status.paired);
    println!(
        "Controlled: {}",
        match &status.session {
            Some(session) => format!("by {}", session.name),
            None => "no".into(),
        }
    );
    if !status.running {
        println!("\nStart the receiver with `extend-receiver install`.");
    }
    if !status.uinput {
        println!("\n{}", install::uinput_help());
    }
    Ok(())
}

pub fn current_status() -> Result<Status> {
    match ipc::ask(&paths::socket(), &Request::Status)? {
        Some(Reply::Status(status)) => Ok(status),
        Some(_) => bail!("The receiver gave an unexpected answer."),
        None => Ok(offline_status(&state()?, CONTROL_PORT)),
    }
}

pub fn devices(json: bool) -> Result<()> {
    let peers = state()?.peers()?;
    if json {
        let devices: Vec<_> = peers
            .iter()
            .map(|(id, peer)| json!({"id": id, "name": peer.label(id), "address": peer.address}))
            .collect();
        println!("{}", serde_json::to_string(&devices)?);
    } else if peers.is_empty() {
        println!("No paired devices. Pair one with `extend-receiver pair`.");
    } else {
        for (id, peer) in &peers {
            println!("{}  {}", short(id), peer.label(id));
        }
    }
    Ok(())
}

pub fn unpair(device: &str) -> Result<()> {
    let state = state()?;
    let (id, peer) = state.find(device)?;
    // Without a service there is no session to end, only access to remove.
    if ipc::ask(&paths::socket(), &Request::Unpair { id: id.clone() })?.is_none() {
        state.trust.complete_unpair(&id)?;
        state.forget(&id)?;
        if let (Some(address), Ok(identity)) = (peer.address, Identity::load_persistent("default"))
        {
            let _ = notify_unpaired(&identity, &state, &id, address);
        }
    }
    println!("Unpaired {}.", peer.label(&id));
    Ok(())
}

/// Unpairs every device while the service is stopped, and waits until those that
/// can be reached know. Best effort: the caller deletes the pairings anyway.
pub fn unpair_all() -> Result<()> {
    let state = state()?;
    let peers = state.peers()?;
    let identity = Identity::load_persistent("default")?;
    for id in peers.keys() {
        state.trust.complete_unpair(id)?;
    }
    std::thread::scope(|scope| {
        for (id, peer) in &peers {
            if let Some(address) = peer.address {
                let (identity, state) = (&identity, &state);
                scope.spawn(move || notify_unpaired(identity, state, id, address));
            }
        }
    });
    Ok(())
}

/// The running service reads the name each time it uses it.
pub fn name(name: Option<String>) -> Result<()> {
    let state = state()?;
    if let Some(name) = name {
        state.set_name(&name)?;
    }
    println!("{}", state.name());
    Ok(())
}

fn state() -> Result<State> {
    State::open(paths::data()?)
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}
