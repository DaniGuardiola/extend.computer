//! What this computer announces on the local network: its presence while a
//! device is paired, and pairing only while a pairing window is open.
use extend_computer_agent::discovery::Advertisement;
use extend_computer_agent::identity::Identity;
use std::{
    collections::BTreeSet,
    net::IpAddr,
    time::{Duration, Instant},
};

const PAIRED_CHECK: Duration = Duration::from_secs(5);
const ADDRESS_CHECK: Duration = Duration::from_secs(2);
/// A new address is announced once the change has settled.
const SETTLE: Duration = Duration::from_millis(1500);
const PRESENCE_LIFETIME: Duration = Duration::from_secs(300);

pub(super) struct Adverts {
    control_port: u16,
    presence_port: u16,
    /// Lets a device recognize its own announcement. It never identifies it.
    discovery_id: String,
    presence: Option<(Advertisement, Instant)>,
    pairing: Option<(Advertisement, String)>,
    next_paired_check: Instant,
    addresses: BTreeSet<IpAddr>,
    next_address_check: Instant,
    settled_at: Option<Instant>,
}

impl Adverts {
    pub fn new(control_port: u16, presence_port: u16) -> Self {
        let now = Instant::now();
        Self {
            control_port,
            presence_port,
            discovery_id: Identity::generate().fingerprint(),
            presence: None,
            pairing: None,
            next_paired_check: now,
            addresses: addresses(),
            next_address_check: now,
            settled_at: None,
        }
    }

    /// `pairing` is this computer's name while it can be paired.
    pub fn refresh(&mut self, pairing: Option<String>, paired: impl FnOnce() -> bool) {
        let now = Instant::now();
        // mDNS does not announce on an interface that comes back with a new
        // address, as after sleep or a change of network. Start over.
        if now >= self.next_address_check {
            self.next_address_check = now + ADDRESS_CHECK;
            let current = addresses();
            if current != self.addresses {
                self.addresses = current;
                self.settled_at = Some(now + SETTLE);
            }
        }
        if self.settled_at.is_some_and(|at| now >= at) {
            self.settled_at = None;
            self.presence = None;
            self.pairing = None;
            self.next_paired_check = now;
        }
        if now >= self.next_paired_check {
            self.next_paired_check = now + PAIRED_CHECK;
            self.presence
                .take_if(|(_, since)| now.duration_since(*since) > PRESENCE_LIFETIME);
            if !paired() {
                self.presence = None;
            } else if self.presence.is_none() {
                self.presence = Advertisement::start_presence(self.presence_port)
                    .ok()
                    .map(|advertisement| (advertisement, now));
            }
        }
        if self.pairing.as_ref().map(|(_, name)| name) != pairing.as_ref() {
            self.pairing = pairing.and_then(|name| {
                Advertisement::start_pairing(self.control_port, &name, &self.discovery_id)
                    .inspect_err(|error| eprintln!("Could not announce pairing: {error:#}"))
                    .ok()
                    .map(|advertisement| (advertisement, name))
            });
        }
    }
}

/// The local addresses in use.
pub(super) fn addresses() -> BTreeSet<IpAddr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|interface| !interface.is_loopback())
        .map(|interface| interface.ip())
        .collect()
}
