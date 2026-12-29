//! Finds the compositor that owns this user's screen, by who answers on its
//! socket: socket files can outlive the compositor that made them.
use std::{
    ffi::OsStr,
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Gamescope,
    Desktop,
}

/// What shows the pointer, or none between two sessions. A compositor can run
/// in a window of another one, as gamescope does around a single game; the
/// outer one, which gets the input, is the one that has run longest.
pub fn running() -> Option<Kind> {
    let outer = files(&runtime_dir())
        .filter_map(|path| {
            let kind = kind(path.file_name()?)?;
            let socket = UnixStream::connect(&path).ok()?;
            Some((started(listener(&socket)?).unwrap_or(u64::MAX), kind))
        })
        .min();
    match outer {
        Some((_, kind)) => Some(kind),
        // A desktop on X11 has no Wayland socket.
        None => files(Path::new("/tmp/.X11-unix"))
            .any(|path| UnixStream::connect(path).is_ok())
            .then_some(Kind::Desktop),
    }
}

fn files(directory: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
}

fn runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(directory) => directory.into(),
        // SAFETY: getuid has no preconditions.
        None => format!("/run/user/{}", unsafe { libc::getuid() }).into(),
    }
}

/// The compositor a socket name belongs to; `gamescope-0-ei` and
/// `wayland-0.lock` are no compositor's.
fn kind(name: &OsStr) -> Option<Kind> {
    let (prefix, number) = name.to_str()?.split_once('-')?;
    number.parse::<u32>().ok()?;
    match prefix {
        "gamescope" => Some(Kind::Gamescope),
        "wayland" => Some(Kind::Desktop),
        _ => None,
    }
}

/// The process that listens on the other end.
fn listener(socket: &UnixStream) -> Option<libc::pid_t> {
    // SAFETY: the buffer is a ucred and `size` says so.
    unsafe {
        let mut peer: libc::ucred = std::mem::zeroed();
        let mut size = size_of::<libc::ucred>() as libc::socklen_t;
        let result = libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::from_mut(&mut peer).cast(),
            &mut size,
        );
        (result == 0).then_some(peer.pid)
    }
}

/// When a process started, in clock ticks since boot.
fn started(process: libc::pid_t) -> Option<u64> {
    start_time(&std::fs::read_to_string(format!("/proc/{process}/stat")).ok()?)
}

fn start_time(stat: &str) -> Option<u64> {
    // The second field, the name, may hold spaces and parentheses.
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(19)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_compositor_sockets_count() {
        for (name, expected) in [
            ("gamescope-0", Some(Kind::Gamescope)),
            ("wayland-1", Some(Kind::Desktop)),
            ("gamescope-0-ei", None),
            ("gamescope-0.lock", None),
            ("gamescope-stats", None),
            ("wayland-0.lock", None),
            ("pipewire-0", None),
            ("bus", None),
        ] {
            assert_eq!(kind(OsStr::new(name)), expected, "{name}");
        }
    }

    #[test]
    fn a_socket_names_its_listener_and_when_it_started() {
        let path = std::env::temp_dir().join(format!("extend-socket-{}", std::process::id()));
        let server = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let client = UnixStream::connect(&path).unwrap();
        let process = listener(&client).unwrap();
        assert_eq!(process as u32, std::process::id());
        assert!(started(process).unwrap() > started(1).unwrap());
        drop(server);
        // The file is still there, but nobody answers.
        assert!(path.exists() && UnixStream::connect(&path).is_err());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            start_time("7 (a) b) S 1 7 7 0 -1 4 5 6 7 8 9 10 11 12 20 0 1 0 4242 9 9"),
            Some(4242)
        );
    }
}
