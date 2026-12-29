//! What the receiver keeps between runs: the engine's trust store, a name and
//! address for each paired device, and this computer's own name.
use anyhow::{bail, ensure, Result};
use extend_computer_agent::{session::validate_device_name, trust::TrustStore};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const PEERS: &str = "peers.json";
const NAME: &str = "device-name.json";

/// Names and addresses only describe a device; trust lives in the trust store.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    #[serde(default)]
    pub name: Option<String>,
    /// Where the device last connected from, with its own control port.
    #[serde(default)]
    pub address: Option<SocketAddr>,
}

impl Peer {
    pub fn label(&self, id: &str) -> String {
        match (&self.name, self.address) {
            (Some(name), _) => name.clone(),
            (None, Some(address)) => format!("Device · {}", address.ip()),
            (None, None) => format!("Device {}", short(id)),
        }
    }
}

pub fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

#[derive(Clone)]
pub struct State {
    root: PathBuf,
    pub trust: TrustStore,
    editing: Arc<Mutex<()>>,
}

impl State {
    pub fn open(root: PathBuf) -> Result<Self> {
        Ok(Self {
            trust: TrustStore::open(&root)?,
            root,
            editing: Arc::default(),
        })
    }

    pub fn trusts(&self, id: &str) -> bool {
        self.trust.peer(id).is_ok_and(|peer| peer.is_some())
    }

    /// Every paired device, including one whose name never arrived.
    pub fn peers(&self) -> Result<BTreeMap<String, Peer>> {
        let mut known = self.metadata();
        Ok(self
            .trust
            .load()?
            .peers
            .into_keys()
            .map(|id| {
                let peer = known.remove(&id).unwrap_or_default();
                (id, peer)
            })
            .collect())
    }

    pub fn peer(&self, id: &str) -> Peer {
        self.metadata().remove(id).unwrap_or_default()
    }

    /// Find one paired device by its name or the start of its id.
    pub fn find(&self, query: &str) -> Result<(String, Peer)> {
        let query = query.trim();
        ensure!(!query.is_empty(), "Enter a device name or id.");
        let id = query.to_ascii_lowercase();
        let mut matches: Vec<_> = self
            .peers()?
            .into_iter()
            .filter(|(peer, known)| known.label(peer) == query || peer.starts_with(&id))
            .collect();
        match matches.len() {
            0 => bail!("No paired device matches “{query}”. Run `extend-receiver devices`."),
            1 => Ok(matches.remove(0)),
            _ => bail!("Several paired devices match “{query}”. Use more of the id."),
        }
    }

    pub fn set_peer_name(&self, id: &str, name: &str) -> Result<()> {
        validate_device_name(name)?;
        self.edit(|peers| peers.entry(id.into()).or_default().name = Some(name.into()))
    }

    pub fn set_peer_address(&self, id: &str, address: SocketAddr) -> Result<()> {
        self.edit(|peers| peers.entry(id.into()).or_default().address = Some(address))
    }

    pub fn forget(&self, id: &str) -> Result<()> {
        self.edit(|peers| {
            peers.remove(id);
        })
    }

    pub fn name(&self) -> String {
        read::<Option<String>>(&self.root.join(NAME))
            .ok()
            .flatten()
            .flatten()
            .into_iter()
            .chain(computer_name())
            .find(|name| validate_device_name(name).is_ok())
            .unwrap_or_else(|| "extend.computer device".into())
    }

    /// An empty name restores the computer's own.
    pub fn set_name(&self, name: &str) -> Result<()> {
        let name = name.trim();
        ensure!(
            name.is_empty() || validate_device_name(name).is_ok(),
            "Enter a name of at most 100 characters."
        );
        self.write(NAME, &(!name.is_empty()).then_some(name))
    }

    /// Losing names must not stop paired devices from connecting.
    fn metadata(&self) -> BTreeMap<String, Peer> {
        read(&self.root.join(PEERS))
            .unwrap_or_else(|error| {
                eprintln!("Ignoring {PEERS}: {error:#}");
                None
            })
            .unwrap_or_default()
    }

    fn edit(&self, change: impl FnOnce(&mut BTreeMap<String, Peer>)) -> Result<()> {
        let _editing = self.editing.lock().unwrap();
        let before = self.metadata();
        let mut after = before.clone();
        change(&mut after);
        if after != before {
            self.write(PEERS, &after)?;
        }
        Ok(())
    }

    fn write(&self, name: &str, value: &impl Serialize) -> Result<()> {
        // Temporary files are created with mode 0600.
        let mut file = tempfile::NamedTempFile::new_in(&self.root)?;
        file.write_all(&serde_json::to_vec_pretty(value)?)?;
        file.as_file().sync_all()?;
        file.persist(self.root.join(name))?;
        Ok(())
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => {
            ensure!(bytes.len() < 1024 * 1024, "file is too large");
            Ok(Some(serde_json::from_slice(&bytes)?))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The names this computer has, best first.
fn computer_name() -> Vec<String> {
    let file = |path| fs::read_to_string(path).unwrap_or_default();
    [
        pretty_hostname(&file("/etc/machine-info")),
        Some(file("/etc/hostname").trim().into()),
        Some(file("/proc/sys/kernel/hostname").trim().into()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// machine-info holds shell-style assignments, quoted when they need to be.
fn pretty_hostname(machine_info: &str) -> Option<String> {
    let value = machine_info
        .lines()
        .find_map(|line| line.trim().strip_prefix("PRETTY_HOSTNAME="))?;
    let quoted = ['"', '\'']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote));
    let mut name = String::new();
    let mut characters = quoted.unwrap_or(value).chars();
    while let Some(character) = characters.next() {
        name.extend(if character == '\\' {
            characters.next()
        } else {
            Some(character)
        });
    }
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn state() -> (tempfile::TempDir, State) {
        let root = tempfile::tempdir().unwrap();
        let state = State::open(root.path().join("state")).unwrap();
        (root, state)
    }

    #[test]
    fn pretty_hostname_is_unquoted() {
        for (text, expected) in [
            ("", None),
            ("ICON_NAME=computer\n", None),
            ("PRETTY_HOSTNAME=deck\n", Some("deck")),
            ("A=1\nPRETTY_HOSTNAME=\"Sam's Deck\"\n", Some("Sam's Deck")),
            ("PRETTY_HOSTNAME='a b'", Some("a b")),
            (r#"PRETTY_HOSTNAME="say \"hi\"""#, Some("say \"hi\"")),
        ] {
            assert_eq!(pretty_hostname(text).as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn own_name_is_validated_kept_private_and_can_be_reset() {
        let (_root, state) = state();
        let default = state.name();
        assert!(validate_device_name(&default).is_ok());
        state.set_name("  Living room ").unwrap();
        assert_eq!(state.name(), "Living room");
        let mode = fs::metadata(state.root.join(NAME)).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
        assert!(state.set_name("a\nb").is_err());
        assert!(state.set_name(&"x".repeat(101)).is_err());
        assert_eq!(state.name(), "Living room");
        state.set_name("").unwrap();
        assert_eq!(state.name(), default);
    }

    #[test]
    fn devices_are_found_by_name_or_unambiguous_id() {
        let (_root, state) = state();
        let (first, second) = ("a1".repeat(32), "a2".repeat(32));
        state.trust.remember(&first).unwrap();
        state.trust.remember(&second).unwrap();
        state.set_peer_name(&first, "Mac").unwrap();
        assert_eq!(state.find("Mac").unwrap().0, first);
        assert_eq!(state.find("A2a2").unwrap().0, second);
        for unclear in ["a", "", "mac mini", "b"] {
            assert!(state.find(unclear).is_err(), "{unclear}");
        }
        // Metadata alone never makes a device paired.
        state.trust.complete_unpair(&first).unwrap();
        assert!(state.find("Mac").is_err());
        assert_eq!(state.peers().unwrap().len(), 1);
    }

    #[test]
    fn unreadable_names_do_not_lose_pairings() {
        let (_root, state) = state();
        let id = "ab".repeat(32);
        state.trust.remember(&id).unwrap();
        fs::write(state.root.join(PEERS), "{").unwrap();
        assert_eq!(state.peers().unwrap()[&id], Peer::default());
        state
            .set_peer_address(&id, "10.0.0.2:48177".parse().unwrap())
            .unwrap();
        assert_eq!(state.peer(&id).label(&id), "Device · 10.0.0.2");
        state.forget(&id).unwrap();
        assert_eq!(state.peer(&id).label(&id), "Device abababab");
    }
}
