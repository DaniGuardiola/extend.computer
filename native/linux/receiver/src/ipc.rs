//! The commands' connection to the running service: one JSON object per line
//! over a socket only this user can reach.
use crate::{paths, symbols::Symbol};
use anyhow::{bail, ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, BufRead, BufReader, ErrorKind, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    time::Duration,
};

const LINE_LIMIT: u64 = 4096;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Status,
    Unpair {
        id: String,
    },
    /// Keeps pairing open until this connection closes.
    Pair {
        /// With a manual code only, or with symbols only.
        code: bool,
    },
    /// Answers the `symbols` or `confirm` with the same question number.
    Answer {
        question: u64,
        yes: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Status(Status),
    Done,
    Error {
        message: String,
    },
    /// Pairing is open under this name.
    Window {
        name: String,
        addresses: Vec<String>,
    },
    /// The current manual code; each works once, for two minutes.
    Code {
        code: String,
    },
    /// A device connected. Its screen must show the same symbols.
    Symbols {
        question: u64,
        id: String,
        /// The device's name if it is already paired.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        known: Option<String>,
        symbols: Vec<Symbol>,
    },
    /// A device entered the manual code.
    Confirm {
        question: u64,
        id: String,
    },
    /// The device of the last question left before it was answered. Pairing
    /// stays open for another one.
    Left,
    /// The last message of a pairing.
    Result {
        paired: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        message: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub running: bool,
    /// A paired device can take control now.
    pub receiving: bool,
    pub uinput: bool,
    pub name: String,
    pub addresses: Vec<String>,
    pub paired: usize,
    /// The device controlling this computer.
    pub session: Option<Session>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub name: String,
}

pub struct Listener {
    listener: UnixListener,
    path: PathBuf,
    // Held for the service's lifetime, so a second one cannot start and any
    // socket found while holding it is stale.
    _lock: File,
}

impl Listener {
    pub fn bind(path: &Path) -> Result<Self> {
        let directory = path.parent().context("socket path has no directory")?;
        let metadata = fs::metadata(directory)
            .with_context(|| format!("runtime directory {}", directory.display()))?;
        ensure!(
            metadata.is_dir() && metadata.uid() == paths::uid() && metadata.mode() & 0o077 == 0,
            "{} must be a directory only you can access",
            directory.display()
        );
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path.with_extension("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => bail!("The receiver is already running."),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        match fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let listener = UnixListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            path: path.into(),
            _lock: lock,
        })
    }

    pub fn accept(&self) -> io::Result<UnixStream> {
        let (stream, _) = self.listener.accept()?;
        if peer_uid(&stream)? != paths::uid() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(stream)
    }
}

impl AsRawFd for Listener {
    fn as_raw_fd(&self) -> i32 {
        self.listener.as_raw_fd()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut length = size_of::<libc::ucred>() as libc::socklen_t;
    // The kernel writes at most `length` bytes into the ucred.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &mut length,
        )
    };
    if result == 0 {
        Ok(credentials.uid)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The running service, or None if there is none.
pub fn connect(path: &Path) -> Result<Option<UnixStream>> {
    match UnixStream::connect(path) {
        Ok(stream) => {
            stream.set_write_timeout(Some(Duration::from_secs(5)))?;
            Ok(Some(stream))
        }
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

/// Ask the running service one question, or None if there is none.
pub fn ask(path: &Path, request: &Request) -> Result<Option<Reply>> {
    let Some(mut stream) = connect(path)? else {
        return Ok(None);
    };
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    send(&mut stream, request)?;
    match receive(&mut BufReader::new(stream))? {
        Some(Reply::Error { message }) => bail!(message),
        Some(reply) => Ok(Some(reply)),
        None => bail!("The receiver stopped before it answered."),
    }
}

pub fn send(stream: &mut UnixStream, message: &impl Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    Ok(stream.write_all(&line)?)
}

/// The next message, or None once the other side has closed.
pub fn receive<T: DeserializeOwned>(reader: &mut impl BufRead) -> Result<Option<T>> {
    let mut line = String::new();
    reader.by_ref().take(LINE_LIMIT).read_line(&mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    ensure!(line.ends_with('\n'), "incomplete message");
    Ok(Some(serde_json::from_str(&line)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(mode: u32) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(mode)).unwrap();
        root
    }

    #[test]
    fn one_private_socket_per_user() {
        let root = runtime(0o700);
        let path = root.path().join("test.sock");
        let first = Listener::bind(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
        let error = Listener::bind(&path).err().unwrap();
        assert!(error.to_string().contains("already running"));
        // The refused start must not take the running service's socket away.
        let _client = connect(&path).unwrap().unwrap();
        assert!(first.accept().is_ok());
        drop(first);
        assert!(connect(&path).unwrap().is_none());
    }

    #[test]
    fn stale_sockets_are_replaced() {
        let root = runtime(0o700);
        let path = root.path().join("test.sock");
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists() && connect(&path).unwrap().is_none());
        let _listener = Listener::bind(&path).unwrap();
        assert!(connect(&path).unwrap().is_some());
    }

    #[test]
    fn shared_directories_are_refused() {
        let root = runtime(0o755);
        assert!(Listener::bind(&root.path().join("test.sock")).is_err());
    }

    #[test]
    fn messages_are_bounded_lines() {
        let read = |text: &str| receive::<Request>(&mut text.as_bytes());
        assert!(matches!(
            read("{\"type\":\"status\"}\n"),
            Ok(Some(Request::Status))
        ));
        assert!(matches!(read(""), Ok(None)));
        assert!(read("{\"type\":\"status\"}").is_err());
        assert!(read(&format!("\"{}\"\n", "x".repeat(5000))).is_err());
    }
}
