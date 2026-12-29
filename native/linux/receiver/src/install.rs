//! Per-user installation: one file, one systemd user unit, no root. Lingering
//! keeps the service running without a login and between desktop sessions.
use crate::{
    commands::{current_status, unpair_all},
    paths,
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs::{self, File, Permissions},
    io::{self, ErrorKind, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const UNIT: &str = "extend-receiver.service";

/// The helper runs inside the same unit, so the limits must allow its uinput
/// device and display connection. Only settings that work without privileges
/// or user namespaces are used: any other could keep the unit from starting.
const UNIT_FILE: &str = "\
[Unit]
Description=extend.computer receiver
Documentation=https://extend.computer

[Service]
ExecStart=%h/.local/bin/extend-receiver run
Restart=on-failure
RestartSec=5
KillMode=mixed
TimeoutStopSec=10
UMask=0077
NoNewPrivileges=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
SystemCallArchitectures=native
SystemCallErrorNumber=EPERM
SystemCallFilter=@system-service

[Install]
WantedBy=default.target
";

const RULE_FILE: &str = "/etc/udev/rules.d/70-extend-receiver.rules";

const UINPUT_HELP: &str = "\
This user cannot write to /dev/uinput, so no device can control this computer.
To allow it to whoever is signed in at this computer's own screen, add this rule
as /etc/udev/rules.d/70-extend-receiver.rules:

  KERNEL==\"uinput\", SUBSYSTEM==\"misc\", TAG+=\"uaccess\", OPTIONS+=\"static_node=uinput\"

This command does that and applies it now:

  echo 'KERNEL==\"uinput\", SUBSYSTEM==\"misc\", TAG+=\"uaccess\", OPTIONS+=\"static_node=uinput\"' | sudo tee /etc/udev/rules.d/70-extend-receiver.rules && sudo modprobe uinput && sudo udevadm control --reload && sudo udevadm trigger --name-match=uinput

Signing in over ssh is not enough, and neither is a service that keeps running
after you sign out.";

const SIGN_IN_HELP: &str = "\
This user cannot write to /dev/uinput, so no device can control this computer.
The rule in /etc/udev/rules.d/70-extend-receiver.rules allows it only while you
are signed in at this computer's own screen, not over ssh. Sign in there. If you
already are, restart the computer.";

/// Why this user has no access to uinput, and what to do about it.
pub fn uinput_help() -> &'static str {
    help(Path::new(RULE_FILE).exists())
}

fn help(has_rule: bool) -> &'static str {
    if has_rule {
        SIGN_IN_HELP
    } else {
        UINPUT_HELP
    }
}

struct Files {
    binary: PathBuf,
    unit: PathBuf,
}

impl Files {
    fn new(home: &Path) -> Self {
        Self {
            binary: home.join(".local/bin/extend-receiver"),
            unit: home.join(".config/systemd/user").join(UNIT),
        }
    }

    fn write(&self, program: &mut impl io::Read) -> Result<()> {
        replace(&self.binary, 0o755, program)?;
        replace(&self.unit, 0o644, &mut UNIT_FILE.as_bytes())
    }

    /// Returns whether there was anything to remove.
    fn remove(&self) -> Result<bool> {
        let unit = removed(&self.unit, fs::remove_file(&self.unit))?;
        let binary = removed(&self.binary, fs::remove_file(&self.binary))?;
        Ok(unit || binary)
    }
}

/// Whether removing `path` did something. A missing file is not an error.
fn removed(path: &Path, result: io::Result<()>) -> Result<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| path.display().to_string()),
    }
}

/// Also replaces the file of a running program, which cannot be written to.
fn replace(path: &Path, mode: u32, content: &mut impl io::Read) -> Result<()> {
    (|| {
        let directory = path.parent().context("no directory")?;
        fs::create_dir_all(directory)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        io::copy(content, &mut file)?;
        file.flush()?;
        file.as_file()
            .set_permissions(Permissions::from_mode(mode))?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        anyhow::Ok(())
    })()
    .with_context(|| format!("Could not write {}", path.display()))
}

/// sudo changes the home directory, so it would act on another user's receiver.
fn refuse_root() -> Result<()> {
    ensure!(
        paths::uid() != 0,
        "Run this as the user who uses this computer, without sudo."
    );
    Ok(())
}

pub fn install() -> Result<()> {
    refuse_root()?;
    let files = Files::new(&paths::home()?);
    files.write(&mut File::open("/proc/self/exe")?)?;
    // First, since this also starts the user's service manager if needed.
    let lingers = linger();
    wait_for_service_manager()?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--quiet", UNIT])?;
    systemctl(&["restart", UNIT])?;
    let status = wait_for_service()?;

    println!(
        "Installed. This computer is “{}” on other devices.",
        status.name
    );
    if status.paired == 0 {
        println!("Pair a device with:\n\n  {} pair", files.binary.display());
    }
    if !lingers {
        println!(
            "\nThe receiver stops when you sign out. To keep it running, use:\n\n  sudo loginctl enable-linger {}\n\nEven then, most computers accept input only while you are signed in at their own screen.",
            paths::uid()
        );
    }
    if !status.uinput {
        println!("\n{}", uinput_help());
    }
    Ok(())
}

pub fn uninstall(purge: bool) -> Result<()> {
    refuse_root()?;
    let files = Files::new(&paths::home()?);
    if files.unit.exists() {
        systemctl(&["disable", "--now", "--quiet", UNIT])?;
    }
    let installed = files.remove()?;
    if installed {
        // Without a service manager there is nothing left to tell it.
        let _ = systemctl(&["daemon-reload"]);
        println!("Uninstalled.");
    } else {
        println!("The receiver is not installed for this user.");
    }
    let data = paths::data()?;
    if purge {
        // Otherwise they would keep an entry that can never connect again.
        if data.exists() {
            let _ = unpair_all();
        }
        if removed(&data, fs::remove_dir_all(&data))? {
            println!("Deleted this computer’s identity and pairings.");
        } else {
            println!("There was nothing to delete in {}.", data.display());
        }
    } else if data.exists() {
        println!("Kept the pairings in {}.", data.display());
    }
    if installed {
        println!(
            "Your services may still start without a login. If nothing else needs that, run `loginctl disable-linger`."
        );
    }
    Ok(())
}

/// Commands over ssh may lack the variables that locate the user's manager.
fn user_command(program: &str) -> Command {
    let runtime = paths::runtime();
    let mut command = Command::new(program);
    command.stdin(Stdio::null());
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        command.env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/bus", runtime.display()),
        );
    }
    command.env("XDG_RUNTIME_DIR", runtime);
    command
}

fn systemctl(arguments: &[&str]) -> Result<()> {
    let status = user_command("systemctl")
        .arg("--user")
        .args(arguments)
        .status()
        .context("The receiver needs systemd to run as a service")?;
    ensure!(
        status.success(),
        "`systemctl --user {}` failed.",
        arguments.join(" ")
    );
    Ok(())
}

/// Users may let their own services linger; some systems still ask for an
/// administrator, which is reported rather than prompted for.
fn linger() -> bool {
    user_command("loginctl")
        .args(["--no-ask-password", "enable-linger"])
        .arg(paths::uid().to_string())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn wait_for_service_manager() -> Result<()> {
    let runtime = paths::runtime();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !has_service_manager(&runtime) {
        ensure!(
            Instant::now() < deadline,
            "Your systemd user session is not running. Sign in to this computer and try again."
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// systemctl uses systemd's own socket, and the D-Bus one only without it. Not
/// every system has a D-Bus socket for each user.
fn has_service_manager(runtime: &Path) -> bool {
    ["systemd/private", "bus"]
        .iter()
        .any(|socket| runtime.join(socket).exists())
}

fn wait_for_service() -> Result<crate::ipc::Status> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(status) = current_status() {
            if status.running {
                return Ok(status);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!(
        "The receiver was installed but did not start. See `journalctl --user -u extend-receiver`."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn upgrades_replace_a_running_file_and_uninstall_keeps_the_rest() {
        let home = tempfile::tempdir().unwrap();
        let files = Files::new(home.path());
        files.write(&mut "one".as_bytes()).unwrap();
        // Writing in place would fail or change the running program.
        let running = File::open(&files.binary).unwrap();
        files.write(&mut "two".as_bytes()).unwrap();
        assert_eq!(io::read_to_string(running).unwrap(), "one");
        assert_eq!(fs::read_to_string(&files.binary).unwrap(), "two");
        assert_eq!(fs::metadata(&files.binary).unwrap().mode() & 0o777, 0o755);
        assert_eq!(fs::metadata(&files.unit).unwrap().mode() & 0o777, 0o644);
        let left = |path: &Path| fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!((left(&files.binary), left(&files.unit)), (1, 1));

        let other = files.binary.with_file_name("other");
        fs::write(&other, "").unwrap();
        assert!(files.remove().unwrap());
        assert!(!files.remove().unwrap());
        assert!(!files.binary.exists() && !files.unit.exists() && other.exists());
    }

    #[test]
    fn the_unit_starts_the_installed_file_without_a_desktop() {
        assert!(UNIT_FILE.contains("ExecStart=%h/.local/bin/extend-receiver run\n"));
        assert!(UNIT_FILE.contains("WantedBy=default.target\n"));
        assert!(!UNIT_FILE.contains("DISPLAY") && !UNIT_FILE.contains("graphical"));
    }

    #[test]
    fn the_printed_command_writes_the_printed_rule() {
        let rule = UINPUT_HELP
            .lines()
            .find_map(|line| line.trim().strip_prefix("KERNEL"))
            .unwrap();
        assert_eq!(help(false).matches(rule).count(), 2);
        assert_eq!(help(false).matches(RULE_FILE).count(), 2);
        // Adding the same rule again would not help.
        assert!(!help(true).contains(rule) && help(true).contains(RULE_FILE));
    }

    #[test]
    fn the_service_manager_needs_no_d_bus() {
        for socket in ["systemd/private", "bus"] {
            let runtime = tempfile::tempdir().unwrap();
            fs::create_dir(runtime.path().join("systemd")).unwrap();
            assert!(!has_service_manager(runtime.path()));
            fs::write(runtime.path().join(socket), "").unwrap();
            assert!(has_service_manager(runtime.path()));
        }
    }
}
