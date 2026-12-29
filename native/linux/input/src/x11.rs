//! Reads screen sizes and gamescope's focus and cursor from Xwayland. Nothing
//! here changes anything on the server.
use crate::{
    pointer::{Cursor, Focus},
    screen::Size,
};
use anyhow::{ensure, Context, Result};
use std::{
    ffi::{OsStr, OsString},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
        net::UnixStream,
    },
    path::{Path, PathBuf},
};
use x11rb::{
    connection::Connection,
    errors::ReplyError,
    protocol::xproto::{AtomEnum, ConnectionExt, Window},
    rust_connection::{DefaultStream, RustConnection},
};

const COOKIE: &[u8] = b"MIT-MAGIC-COOKIE-1";

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        GAMESCOPE_MOUSE_FOCUS_DISPLAY,
        GAMESCOPE_FOCUS_DISPLAY,
        GAMESCOPE_FOCUSED_WINDOW,
        GAMESCOPE_CURSOR_VISIBLE_FEEDBACK,
    }
}

/// How to reach one Xwayland server.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Address {
    display: u16,
    authority: Option<PathBuf>,
}

/// This user's Xwayland servers, lowest display first. Their command lines
/// name the display and authority file they really use; the environment of the
/// session is often missing here, or left over from the last one.
fn servers() -> Vec<Address> {
    // SAFETY: getuid has no preconditions.
    let user = unsafe { libc::getuid() };
    let mut servers: Vec<_> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            entry.file_name().to_str()?.parse::<u32>().ok()?;
            if entry.metadata().ok()?.uid() != user {
                return None;
            }
            parse_command(&std::fs::read(entry.path().join("cmdline")).ok()?)
        })
        .collect();
    servers.sort_by_key(|server| server.display);
    servers
}

fn parse_command(command: &[u8]) -> Option<Address> {
    let mut arguments = command.split(|&byte| byte == 0);
    let program = Path::new(OsStr::from_bytes(arguments.next()?));
    if program.file_name()? != "Xwayland" {
        return None;
    }
    let (mut display, mut authority) = (None, None);
    while let Some(argument) = arguments.next() {
        if argument == b"-auth" {
            authority = Some(OsString::from_vec(arguments.next()?.to_vec()).into());
        } else if display.is_none() {
            display = display_number(argument);
        }
    }
    Some(Address {
        display: display?,
        authority,
    })
}

/// The number in a display name such as `:0`.
fn display_number(name: &[u8]) -> Option<u16> {
    let number = std::str::from_utf8(name).ok()?.strip_prefix(':')?;
    number.parse().ok()
}

/// The cookie for a display in an authority file: records of a family and four
/// length-prefixed strings, the address, display number, scheme and cookie.
fn cookie(mut file: &[u8], display: u16) -> Option<Vec<u8>> {
    fn string<'a>(file: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (length, rest) = file.split_first_chunk()?;
        let (value, rest) = rest.split_at_checked(u16::from_be_bytes(*length).into())?;
        *file = rest;
        Some(value)
    }
    let display = display.to_string();
    loop {
        file = file.get(2..)?;
        string(&mut file)?;
        let number = string(&mut file)?;
        let scheme = string(&mut file)?;
        let cookie = string(&mut file)?;
        if scheme == COOKIE && (number.is_empty() || number == display.as_bytes()) {
            return Some(cookie.to_vec());
        }
    }
}

struct Server {
    display: u16,
    connection: RustConnection,
    root: Window,
    atoms: Atoms,
}

impl Server {
    fn connect(address: &Address) -> Result<Self> {
        let display = address.display;
        let cookie = address
            .authority
            .as_ref()
            .and_then(|path| cookie(&std::fs::read(path).ok()?, display));
        let (name, data) = match cookie {
            Some(cookie) => (COOKIE.to_vec(), cookie),
            None => Default::default(),
        };
        let stream = UnixStream::connect(format!("/tmp/.X11-unix/X{display}"))?;
        let (stream, _) = DefaultStream::from_unix_stream(stream)?;
        let connection = RustConnection::connect_to_stream_with_auth_info(stream, 0, name, data)?;
        let atoms = Atoms::new(&connection)?.reply()?;
        Ok(Self {
            display,
            root: connection.setup().roots[0].root,
            atoms,
            connection,
        })
    }

    fn size(&self, window: Window) -> Result<Size, ReplyError> {
        let geometry = self.connection.get_geometry(window)?.reply()?;
        Ok((geometry.width.into(), geometry.height.into()))
    }

    /// A list of numbers gamescope keeps on the root window.
    fn numbers(&self, property: u32) -> Result<Vec<u32>, ReplyError> {
        let reply = self
            .connection
            .get_property(false, self.root, property, AtomEnum::CARDINAL, 0, 64)?
            .reply()?;
        Ok(reply.value32().into_iter().flatten().collect())
    }

    fn display_in(&self, property: u32) -> Result<Option<u16>, ReplyError> {
        Ok(packed_display(&self.numbers(property)?))
    }
}

/// A display name gamescope stores as numbers, four bytes in each. It ends at
/// the first zero; what follows is not part of it.
fn packed_display(numbers: &[u32]) -> Option<u16> {
    let bytes: Vec<u8> = numbers.iter().flat_map(|n| n.to_le_bytes()).collect();
    display_number(bytes.split(|&byte| byte == 0).next()?)
}

/// The size of the desktop, all of its monitors together.
pub fn desktop_size() -> Option<Size> {
    servers().iter().find_map(|address| {
        let server = Server::connect(address).ok()?;
        server.size(server.root).ok()
    })
}

/// gamescope's Xwayland servers. The first one's root window says where the
/// focus is; the focused surface may belong to another.
pub struct Gamescope {
    first: Server,
    other: Option<Server>,
    /// The focused surface's window.
    window: Window,
}

impl Gamescope {
    pub fn connect() -> Option<Self> {
        servers().iter().find_map(|address| {
            let first = Server::connect(address).ok()?;
            first
                .display_in(first.atoms.GAMESCOPE_MOUSE_FOCUS_DISPLAY)
                .ok()??;
            Some(Self {
                window: first.root,
                first,
                other: None,
            })
        })
    }

    fn focused(&self) -> &Server {
        self.other.as_ref().unwrap_or(&self.first)
    }

    /// The surface the cursor is on. Fails once a server is gone.
    pub fn focus(&mut self) -> Result<Focus> {
        let atoms = &self.first.atoms;
        let display = self
            .first
            .display_in(atoms.GAMESCOPE_MOUSE_FOCUS_DISPLAY)?
            .context("gamescope names no focused display")?;
        // The focused window's number is only known for its own server, and an
        // overlay can have the cursor while a game on another keeps the focus.
        let window = match self.first.display_in(atoms.GAMESCOPE_FOCUS_DISPLAY)? {
            Some(focus) if focus == display => self
                .first
                .numbers(atoms.GAMESCOPE_FOCUSED_WINDOW)?
                .first()
                .copied(),
            _ => None,
        };
        if display == self.first.display {
            self.other = None;
        } else if self.focused().display != display {
            self.other = Some(Server::connect(&Address {
                display,
                authority: None,
            })?);
        }
        let server = self.focused();
        let (window, (width, height)) = match window.map(|window| (window, server.size(window))) {
            Some((window, Ok(size))) => (window, size),
            // It has closed, or is no X11 window.
            None | Some((_, Err(ReplyError::X11Error(_)))) => {
                (server.root, server.size(server.root)?)
            }
            Some((_, Err(error))) => return Err(error.into()),
        };
        ensure!(width > 0 && height > 0, "The focused surface is empty");
        self.window = window;
        Ok(Focus {
            display,
            window,
            width: width as i32,
            height: height as i32,
        })
    }

    /// The size of the focused display, whatever its window covers.
    pub fn size(&self) -> Option<Size> {
        let server = self.focused();
        server.size(server.root).ok()
    }

    pub fn cursor(&self) -> Result<Cursor> {
        let server = self.focused();
        let position = server.connection.query_pointer(self.window)?.reply()?;
        // Read last: a cursor hidden meanwhile may already be parked.
        let visible = server.numbers(server.atoms.GAMESCOPE_CURSOR_VISIBLE_FEEDBACK)?;
        let (x, y) = (position.win_x.into(), position.win_y.into());
        Ok(if visible.first() == Some(&1) {
            Cursor::At(x, y)
        } else {
            Cursor::Hidden(x, y)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_name_the_display_and_authority() {
        let parse = |command: &str| parse_command(command.replace(' ', "\0").as_bytes());
        assert_eq!(
            parse("Xwayland :0 -rootless -core -listenfd 76 -displayfd 83"),
            Some(Address {
                display: 0,
                authority: None
            })
        );
        assert_eq!(
            parse("/usr/bin/Xwayland :12 -auth /run/user/1000/xauth_a -rootless"),
            Some(Address {
                display: 12,
                authority: Some("/run/user/1000/xauth_a".into())
            })
        );
        assert_eq!(parse("Xwayland -rootless"), None);
        assert_eq!(parse("grep Xwayland :0"), None);
    }

    #[test]
    fn packed_display_names_end_at_the_first_zero() {
        // As read from gamescope, which stores more than the name.
        assert_eq!(packed_display(&[12346, 0, 76]), Some(0));
        assert_eq!(packed_display(&[12602, 0, 78]), Some(1));
        assert_eq!(packed_display(&[u32::from_le_bytes(*b":123")]), Some(123));
        assert_eq!(packed_display(&[]), None);
        assert_eq!(packed_display(&[0]), None);
    }

    #[test]
    fn cookies_are_found_by_display() {
        let entry = |number: &str, scheme: &[u8], cookie: &[u8]| {
            let mut bytes = vec![1, 0];
            for value in [b"steamdeck", number.as_bytes(), scheme, cookie] {
                bytes.extend_from_slice(&(value.len() as u16).to_be_bytes());
                bytes.extend_from_slice(value);
            }
            bytes
        };
        let file = [
            entry("1", COOKIE, b"one"),
            entry("0", b"XDM-AUTHORIZATION-1", b"xdm"),
            entry("0", COOKIE, b"zero"),
        ]
        .concat();
        assert_eq!(cookie(&file, 0), Some(b"zero".to_vec()));
        assert_eq!(cookie(&file, 1), Some(b"one".to_vec()));
        assert_eq!(cookie(&file, 2), None);
        assert_eq!(cookie(&file[..file.len() - 1], 0), None);
        assert_eq!(cookie(&entry("", COOKIE, b"any"), 7), Some(b"any".to_vec()));
    }

    /// Looks at whatever session is running, without touching it.
    #[test]
    #[ignore = "needs a running gamescope session"]
    fn live_gamescope_reports_its_focus_and_cursor() {
        let mut gamescope = Gamescope::connect().unwrap();
        for _ in 0..3 {
            let start = std::time::Instant::now();
            let focus = gamescope.focus().unwrap();
            let looked = start.elapsed();
            let cursor = gamescope.cursor().unwrap();
            println!(
                "{focus:?} in {looked:?}, {cursor:?} in {:?}, root {:?}",
                start.elapsed() - looked,
                gamescope.size()
            );
        }
    }
}
