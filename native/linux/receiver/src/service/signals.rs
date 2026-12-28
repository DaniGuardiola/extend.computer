//! SIGTERM and SIGINT stop the service through its wake pipe, since a signal
//! handler may do little more than write a byte.
use anyhow::{ensure, Result};
use std::{
    os::{fd::AsRawFd, unix::net::UnixStream},
    sync::atomic::{AtomicI32, Ordering},
};

pub(super) const STOP: u8 = b'S';
static WAKE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn stop(_: libc::c_int) {
    // write is async-signal-safe; the code it interrupts keeps its errno.
    unsafe {
        let errno = *libc::__errno_location();
        libc::write(WAKE.load(Ordering::SeqCst), [STOP].as_ptr().cast(), 1);
        *libc::__errno_location() = errno;
    }
}

/// `wake` must stay open for the rest of the process.
pub(super) fn stop_on_termination(wake: &UnixStream) -> Result<()> {
    WAKE.store(wake.as_raw_fd(), Ordering::SeqCst);
    for signal in [libc::SIGTERM, libc::SIGINT] {
        // A zeroed sigaction is an empty mask without flags.
        let installed = unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = stop as *const () as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            libc::sigaction(signal, &action, std::ptr::null_mut())
        };
        ensure!(installed == 0, "could not handle signal {signal}");
    }
    Ok(())
}
