//! Per-user locations. Commands often arrive over ssh or from a service
//! manager, so nothing here needs a desktop session's environment.
use anyhow::{Context, Result};
use std::path::PathBuf;

pub fn uid() -> u32 {
    // geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

pub fn home() -> Result<PathBuf> {
    absolute("HOME").context("HOME is not set")
}

/// Identity, pairings and names. The engine keeps the identity here too. It
/// ignores XDG_DATA_HOME, which the service and a shell can see differently.
pub fn data() -> Result<PathBuf> {
    Ok(home()?.join(".local/share/extend.computer"))
}

/// systemd creates this directory for each user, readable only by them.
pub fn runtime() -> PathBuf {
    absolute("XDG_RUNTIME_DIR").unwrap_or_else(|| format!("/run/user/{}", uid()).into())
}

pub fn socket() -> PathBuf {
    runtime().join("extend-receiver.sock")
}

/// The XDG specification says to ignore relative paths.
fn absolute(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}
