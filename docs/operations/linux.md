# Linux receiver

[← Custom account servers](account-servers.md) · [Index](../README.md)

> [!NOTE]
> Linux support is in development. A Linux computer can receive another device's keyboard and mouse. It cannot share its own, and it does not share or show displays.

`extend-receiver` runs in the background and needs no desktop, so it also works in the Steam Deck's Gaming Mode. It is one file that you install for your own user, without administrator rights. It needs an x86-64 Linux with systemd.

There is no download yet. [Build it](../development/linux.md) on another computer or on this one.

## Install

Copy `extend-receiver` to the Linux computer and run it once from a terminal there or over ssh:

```sh
chmod +x extend-receiver
./extend-receiver install
```

This copies it to `~/.local/bin/extend-receiver` and starts it as a systemd user service that also starts with the computer. You can delete the copy you downloaded. To upgrade, run `install` from the new file; your paired devices stay.

The receiver needs access to `/dev/uinput`, the kernel's virtual input device. SteamOS already allows it. If your system does not, `install` prints a udev rule and the `sudo` command that adds it. It never runs `sudo` itself.

The rule gives access only to the person signed in at the computer's own screen, as SteamOS does. A login over ssh does not count. If someone else signs in there, a device that controls the computer through your receiver is disconnected, and it can reconnect once you are back at the screen.

If the computer has a firewall, allow TCP ports 48177 and 48178, and UDP port 5353 so other devices can find it.

The commands below assume that `~/.local/bin` is in your `PATH`. If it is not, as on SteamOS, write `~/.local/bin/extend-receiver` instead.

## Pair

1. On the Linux computer, run `extend-receiver pair`.
2. On the other device, open extend.computer, choose **Pair device** and select the Linux computer.
3. Both show eight symbols. If they are the same and in the same order, type `y` on the Linux computer and choose **They match** on the other device.

Nothing is paired until both sides confirm. Pairing closes when the command ends.

If the Linux computer isn't listed, run `extend-receiver pair --code`. On the other device choose **Pair manually** and enter the address and code it shows. Only a device with the code can pair then; no symbols are shown.

If a device leaves before you answer, pairing stays open. Your answer to a device ends it, and a `no` does not remove a device that was already paired.

For scripts, `pair --json` prints one JSON object per line and reads `yes` or `no` from standard input after a `symbols` line, or with `--code` after a `confirm` line. After a `left` line the question no longer counts, and another one can follow. Someone still has to compare the symbols: answering without looking lets another device on the network take the place of yours.

## Daily use

On the other device, connect to the Linux computer and move the pointer across the shared edge of the screen. One device can control the computer at a time.

| Command | Effect |
| --- | --- |
| `extend-receiver status` | Shows whether the computer can be controlled, and by whom it is |
| `extend-receiver devices` | Lists the paired devices |
| `extend-receiver unpair <name or id>` | Removes a device and ends its session |
| `extend-receiver name [new name]` | Shows or changes the name other devices see |
| `extend-receiver uninstall` | Removes the receiver; `--purge` also deletes its identity and pairings |

`status` and `devices` accept `--json`. The service writes to the journal: `journalctl --user -u extend-receiver`. It never logs what you type.

Keys follow their position on the keyboard, and the Linux computer's keyboard layout decides what they type. If letters come out wrong, set the layout there. Keypad digits move the cursor while Num Lock is off on the Linux computer; the Clear key on a Mac's keypad toggles it.

The receiver asks paired devices every few minutes whether they still know this computer. One that removed the pairing while this computer was off or asleep loses its access then. A device that was in control when this computer fell asleep reconnects by itself within seconds of it waking.

The identity and pairings are always in `~/.local/share/extend.computer`, whatever `XDG_DATA_HOME` says, and readable only by you. Don't copy that folder to another computer: the two would share one identity.

`install` also allows your services to run while you are signed out (systemd calls this lingering). Paired devices then still see the computer, but can control it only while you are signed in at its screen. `uninstall` leaves that on, because something else may use it. `loginctl disable-linger` turns it off.

## If the other device says “Not accepting connections”

The receiver runs but cannot write to `/dev/uinput`. The app may advise you to turn on **Allow connections**, but Linux has no such switch. Run `extend-receiver status` on the Linux computer: it shows what is missing. Often it is only that nobody is signed in at the computer's screen.

## Steam Deck

- Run the commands in Desktop Mode's Konsole, or over ssh.
- Control continues when you switch between Gaming Mode and Desktop Mode, with a pause of a few seconds while neither is on screen.
- In Gaming Mode, the first wheel step after a few seconds without moving the pointer may do nothing.
- A sleeping Deck cannot be reached. Wake it with its power button.
- SteamOS updates replace the system but keep your home folder, so the receiver stays installed.

---

[← Custom account servers](account-servers.md) · [Index](../README.md)
