//! An identity seed in a file only its owner can read. It never replaces an
//! existing file: a damaged or exposed key is an error for the user to settle,
//! not a new identity that every paired device would reject.
use super::Identity;
use anyhow::{ensure, Context, Result};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};
use zeroize::Zeroizing;

/// Load the seed `name` in `directory`, creating both on first use.
pub(crate) fn load(directory: &Path, name: &str) -> Result<Identity> {
    let folder = private_directory(directory)
        .with_context(|| format!("identity directory {}", directory.display()))?;
    let path = directory.join(name);
    let label = || format!("identity file {}", path.display());
    if let Some(identity) = read(&path).with_context(label)? {
        return Ok(identity);
    }
    create(directory, &path).with_context(label)?;
    // Peers pin this key, so the new name must survive a power loss too.
    folder.sync_all()?;
    read(&path)
        .and_then(|identity| identity.context("removed while being created"))
        .with_context(label)
}

fn private_directory(path: &Path) -> Result<File> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .context("must be a directory, not a symlink")?;
    ensure_own(&directory.metadata()?)?;
    directory.set_permissions(fs::Permissions::from_mode(0o700))?;
    Ok(directory)
}

fn read(path: &Path) -> Result<Option<Identity>> {
    // Every check is on the opened file, so it cannot be swapped in between.
    // O_NONBLOCK keeps a FIFO from blocking the open.
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "not a regular file");
    ensure_own(&metadata)?;
    ensure!(
        metadata.mode() & 0o077 == 0,
        "other users can access it; refusing to use it"
    );
    ensure!(
        metadata.len() == 32,
        "not a 32-byte key; refusing replacement"
    );
    let mut bytes = Zeroizing::new([0; 32]);
    file.read_exact(&mut *bytes)?;
    Ok(Some(Identity::from_secret(*bytes)))
}

/// Only a complete key ever takes the final name: a crash cannot leave an empty
/// one behind, and when two processes start at once the first name wins.
fn create(directory: &Path, path: &Path) -> Result<()> {
    // Temporary files are created with mode 0600.
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(Identity::generate().secret())?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(path) {
        Err(error) if error.error.kind() != io::ErrorKind::AlreadyExists => Err(error.error.into()),
        _ => Ok(()),
    }
}

fn ensure_own(metadata: &Metadata) -> Result<()> {
    // geteuid has no preconditions and cannot fail.
    ensure!(
        metadata.uid() == unsafe { libc::geteuid() },
        "belongs to another user"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeSet, sync::Barrier};

    const NAME: &str = "identity-test.key";

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().mode() & 0o777
    }

    #[test]
    fn creates_a_private_key_once() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("new/extend.computer");
        let first = load(&directory, NAME).unwrap();
        assert_eq!(mode(&directory), 0o700);
        assert_eq!(mode(&directory.join(NAME)), 0o600);
        let second = load(&directory, NAME).unwrap();
        assert_eq!(first.fingerprint(), second.fingerprint());
        // No temporary copy of the key stays behind.
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
    }

    #[test]
    fn simultaneous_first_starts_share_one_identity() {
        for _ in 0..20 {
            let root = tempfile::tempdir().unwrap();
            let start = Barrier::new(8);
            let identities: BTreeSet<_> = std::thread::scope(|scope| {
                let starts: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            load(root.path(), NAME).unwrap().fingerprint()
                        })
                    })
                    .collect();
                starts.into_iter().map(|t| t.join().unwrap()).collect()
            });
            assert_eq!(identities.len(), 1);
        }
    }

    #[test]
    fn creation_never_replaces_an_existing_key() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(NAME);
        fs::write(&path, [7; 32]).unwrap();
        create(root.path(), &path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), [7; 32]);
    }

    #[test]
    fn unsafe_keys_are_refused_and_kept() {
        let refused = |content: &[u8], mode| {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join(NAME);
            fs::write(&path, content).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert!(load(root.path(), NAME).is_err());
            assert_eq!(fs::read(&path).unwrap(), content);
        };
        refused(&[], 0o600);
        refused(&[1; 31], 0o600);
        refused(&[1; 33], 0o600);
        refused(&[1; 32], 0o640);
        refused(&[1; 32], 0o604);
    }

    #[test]
    fn links_and_foreign_directories_are_refused() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        load(&real, NAME).unwrap();

        let linked = root.path().join("linked");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        assert!(load(&linked, NAME).is_err());

        let other = root.path().join("other");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(real.join(NAME), other.join(NAME)).unwrap();
        assert!(load(&other, NAME).is_err());

        let foreign = Path::new("/");
        if ensure_own(&fs::metadata(foreign).unwrap()).is_err() {
            assert!(private_directory(foreign).is_err());
        }
    }
}
