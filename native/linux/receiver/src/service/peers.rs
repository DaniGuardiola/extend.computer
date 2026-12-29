//! Asks paired devices whether they still know this computer. A device sends
//! its unpair notice only once, which a sleeping or busy computer misses.
use super::Service;
use anyhow::{ensure, Result};
use extend_computer_agent::{local_network::connect_timeout, session::query_presence};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

impl Service {
    pub(super) fn check_peers(&self) {
        for (id, peer) in self.state.peers().unwrap_or_default() {
            let Some(address) = peer.address.filter(|_| !self.controlled_by(&id)) else {
                continue;
            };
            if self.stopping() {
                return;
            }
            // Most devices are often away. Only their own answer counts.
            let _ = self.check_peer(&id, address.ip());
        }
    }

    pub(super) fn check_peer(&self, id: &str, address: IpAddr) -> Result<()> {
        let pairing_changes = self.inner.lock().unwrap().pairing_changes;
        let address = SocketAddr::new(address, self.config.peer_presence_port);
        let socket = connect_timeout(&address, Duration::from_secs(2))?;
        // The engine accepts an answer only from the device with this id.
        let answer = query_presence(socket, &self.identity, id)?;
        ensure!(self.state.trusts(id), "unpaired here meanwhile");
        if let Some(presence) = answer {
            return self.state.set_peer_name(id, &presence.name);
        }
        // Held until trust is removed, so that no pairing can start meanwhile.
        let inner = self.inner.lock().unwrap();
        ensure!(
            inner.pairing.is_none() && inner.pairing_changes == pairing_changes,
            "it may have been paired again since it answered"
        );
        self.state.trust.complete_unpair(id)?;
        drop(inner);
        let name = self.state.peer(id).label(id);
        eprintln!("{name} no longer has this computer paired, so its access was removed.");
        self.state.forget(id)
    }
}
