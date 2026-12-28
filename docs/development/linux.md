# Linux development

[← Windows development](windows.md) · [Index](../README.md)

> [!NOTE]
> Linux support is in development and covers receiving a keyboard and mouse. [Linux receiver](../operations/linux.md) describes its use.

`native/linux/` is a Cargo workspace of its own, so macOS and Windows builds never compile it:

- `input/` is the [input helper](../architecture/native-helpers.md#input-helper): it applies input through uinput.
- `receiver/` is `extend-receiver`, the background service and its commands. It reuses the engine for everything between devices and starts itself as the input helper (`extend-receiver inject-control`), so there is one file to install.

The Linux adapters for the identity, network links and hardware kind are in `engine/src/platform/linux/`.

## Build

The receiver is a static x86-64 musl binary without system dependencies. The script prints its path:

```sh
scripts/linux/build.sh
```

On Linux this needs the pinned Rust toolchain, its musl target (`rustup target add x86_64-unknown-linux-musl`) and a C compiler for musl. On a Mac it cross-compiles with `cargo-zigbuild` and Zig:

```sh
brew install zig
cargo install cargo-zigbuild
rustup target add x86_64-unknown-linux-musl
```

## Checks

Run these in `native/linux/`; on Linux, replace `zigbuild` with `build` and `cargo-zigbuild clippy` with `cargo clippy`:

```sh
cargo fmt --check
cargo-zigbuild clippy --target x86_64-unknown-linux-musl --all-targets -- -D warnings
cargo zigbuild --tests --target x86_64-unknown-linux-musl
```

The last command builds the tests but cannot run them on a Mac. Copy the test binaries it lists with `--message-format=json` to a Linux computer and run them there; they need no toolchain or source files.

The receiver's tests run the real service on loopback against the engine's client side. A script stands in for the input helper, so they never open `/dev/uinput`.

## Try it on a device

```sh
scripts/linux/deploy.sh
```

This builds the receiver, copies it over ssh to `EXTEND_LINUX_HOST` (default `steamdeck`) and runs its `install` command there. Run it again to upgrade; pairings stay.

To run the service in a terminal instead, stop the installed one first, since both use the same ports:

```sh
systemctl --user stop extend-receiver
extend-receiver run
```

## Receiver structure

One thread waits for connections and keeps time; `receiver/src/service.rs` holds it and the shared state.

| Module | Role |
| --- | --- |
| `service/incoming.rs` | Port 48177: pairing, unpairing, names and the control session |
| `service/presence.rs` | Port 48178: tells paired devices whether this computer can be controlled |
| `service/pairing.rs` | The pairing window, its code and the question to the user |
| `service/peers.rs` | Asks paired devices whether they still know this computer |
| `service/adverts.rs` | mDNS announcements |
| `service/local.rs`, `ipc.rs` | The commands' socket, `$XDG_RUNTIME_DIR/extend-receiver.sock` |
| `commands/`, `install.rs` | The command line, the systemd unit and the udev rule |

Anyone on the network can connect, so each port accepts a limited number of connections that have not authenticated, in total and per address, and closes those that have not become a session or a pairing question within 10 seconds. While a device is in control, new connections to port 48177 are closed at once; the desktop app retries them.

---

[← Windows development](windows.md) · [Index](../README.md)
