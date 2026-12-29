//! Persistent device identity in a file only its owner can read.
//!
//! The desktop keyring (Secret Service) is unlocked by a graphical sign-in. A
//! service that starts at boot, or in Steam's Gaming Mode, has none to ask, so
//! the key is protected by file permissions, as SSH host and user keys are.
use crate::identity::{file, Identity};
use anyhow::{ensure, Context, Result};
use std::path::PathBuf;

pub(crate) fn load_identity(account: &str) -> Result<Identity> {
    let name = file_name(account)?;
    let directory =
        directory(std::env::home_dir()).context("no home directory for the device identity")?;
    file::load(&directory, &name)
}

fn file_name(account: &str) -> Result<String> {
    ensure!(
        (1..=64).contains(&account.len())
            && account
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "identity names use up to 64 letters, digits, dots, hyphens and underscores"
    );
    Ok(format!("identity-{account}.key"))
}

/// Always the same place. XDG_DATA_HOME is ignored because a shell, an ssh
/// login and a service started at boot can each have a different one, which
/// would give one computer several identities.
fn directory(home: Option<PathBuf>) -> Option<PathBuf> {
    home.filter(|path| path.is_absolute())
        .map(|path| path.join(".local/share/extend.computer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_leave_the_directory() {
        assert_eq!(file_name("default").unwrap(), "identity-default.key");
        assert_eq!(file_name("dev_2.a-b").unwrap(), "identity-dev_2.a-b.key");
        for account in ["", "/", "a/b", "../a", "a\0", "a b", "é", &"a".repeat(65)] {
            assert!(file_name(account).is_err(), "{account:?}");
        }
    }

    #[test]
    fn the_directory_depends_only_on_the_home_directory() {
        let directory = |home: Option<&str>| directory(home.map(Into::into));
        assert_eq!(
            directory(Some("/home/a")),
            Some("/home/a/.local/share/extend.computer".into())
        );
        assert_eq!(directory(Some("")), None);
        assert_eq!(directory(None), None);
    }
}
