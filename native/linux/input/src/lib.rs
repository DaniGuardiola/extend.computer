//! Linux input helper. Protocol: docs/architecture/native-helpers.md.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[cfg(target_os = "linux")]
mod compositor;
mod inject;
mod keys;
mod pointer;
mod protocol;
mod screen;
#[cfg(target_os = "linux")]
mod uinput;
#[cfg(target_os = "linux")]
mod watch;
#[cfg(target_os = "linux")]
mod x11;

/// The `inject-control` argument for a sender that scrolls in notches only.
pub const SCROLL_NOTCHES: &str = "scroll-notches";

/// Runs one helper mode, `inject-control`, on stdin and stdout.
#[cfg(target_os = "linux")]
pub fn run(arguments: &[&str]) -> anyhow::Result<()> {
    match arguments {
        ["inject-control"] => linux::receive(inject::ScrollUnit::Mixed),
        ["inject-control", SCROLL_NOTCHES] => linux::receive(inject::ScrollUnit::Notches),
        _ => anyhow::bail!("Unsupported input helper arguments: {arguments:?}"),
    }
}

#[cfg(not(target_os = "linux"))]
pub fn run(_: &[&str]) -> anyhow::Result<()> {
    anyhow::bail!("The Linux input helper only runs on Linux.")
}

#[cfg(target_os = "linux")]
mod linux {
    use crate::{
        inject::{Discard, Injector, Output, ScrollUnit},
        protocol, screen,
        uinput::Devices,
        watch::Watcher,
    };
    use anyhow::Result;
    use extend_computer_agent::helper::input::{ControlReady, Token};
    use std::{
        io::BufReader,
        sync::atomic::{AtomicBool, Ordering},
        time::Duration,
    };

    /// Compositors open a new device a moment after it appears, and would miss
    /// the events sent before.
    const DEVICE_SETTLE: Duration = Duration::from_millis(400);
    /// How long the first look at the screen may still take after that.
    const SCREEN_TIMEOUT: Duration = Duration::from_millis(600);

    static STOP: AtomicBool = AtomicBool::new(false);

    extern "C" fn stop(_: libc::c_int) {
        STOP.store(true, Ordering::Relaxed);
    }

    /// Injects input from the peer into this computer.
    pub fn receive(unit: ScrollUnit) -> Result<()> {
        let handler = stop as extern "C" fn(libc::c_int);
        for signal in [libc::SIGTERM, libc::SIGINT] {
            // SAFETY: the handler only stores to an atomic.
            unsafe { libc::signal(signal, handler as libc::sighandler_t) };
        }
        if std::env::var("EXTEND_COMPUTER_INPUT_DRY_RUN").is_ok_and(|v| v == "1") {
            return serve(Watcher::start(), Discard, unit, true);
        }
        let watcher = Watcher::start();
        let devices = Devices::create()?;
        std::thread::sleep(DEVICE_SETTLE);
        serve(watcher, devices, unit, false)
    }

    fn serve(watcher: Watcher, output: impl Output, unit: ScrollUnit, dry_run: bool) -> Result<()> {
        let root = watcher.first_size(SCREEN_TIMEOUT);
        let (width, height) = screen::ready_size(root, screen::connected_panel);
        let mut injector = Injector::new(output, watcher, unit);
        let input = protocol::lines(BufReader::new(std::io::stdin()));
        let mut out = std::io::stdout();
        let ready = ControlReady {
            width,
            height,
            tokens: vec![Token::ShortcutsControl],
        };
        protocol::reply(&mut out, &ready.to_string())?;
        protocol::receive(&mut injector, &input, &mut out, &STOP, dry_run)
    }
}
