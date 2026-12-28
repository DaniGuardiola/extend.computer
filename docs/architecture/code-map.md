# Code map

[← System overview](../overview.md) · [Index](../README.md) · [Sharing modes →](sharing-modes.md)

## Shared engine

[`engine/src/lib.rs`](../../engine/src/lib.rs) is the shared Rust engine; [`engine/src/main.rs`](../../engine/src/main.rs) is the CLI that imports it. Both targets belong to the `engine/` Cargo package. The root Cargo workspace keeps commands and build outputs at the repository root. The desktop depends on the library directly.

`session.rs` owns the encrypted protocol and authorization; `control.rs` forwards ordered input; `cursor.rs` manages the native subprocess. Identity, trust, reconnect, discovery, wire framing, input events, and AWDL leases each have separate modules. `verification.rs` implements visual-pairing commitments and bilateral confirmation; see [pairing](pairing.md) for its protocol and review limits. `error.rs` defines failures that callers classify; diagnostic text is not used as a machine-readable error code. CLI diagnostic modes and `engine/examples/` reproduce timing and recovery failures.

Shared modules expose the engine interfaces; `engine/src/platform/mod.rs` selects their implementations at compile time. macOS Keychain storage, AWDL broker, interface-scoped sockets, link classification, and hardware-kind detection live under `engine/src/platform/macos/`; Windows Credential Manager storage, link classification, and hardware-kind detection live under `engine/src/platform/windows/`, which reuses the unscoped-socket fallback and reports Wi-Fi optimization as not needed; the Linux identity file, link classification, and hardware-kind detection live under `engine/src/platform/linux/`, which shares those two fallbacks. `engine/src/identity/file.rs` keeps an identity in a private file for Linux and for development builds. Other operating systems use explicit unsupported identity storage, inactive Wi-Fi optimization, unscoped sockets, and unknown link and hardware adapters; this does not imply native desktop support. Display kernel timestamps stay inline in the media path, and small Unix file-permission guards remain with the shared storage code.

Repository-wide versioning, Changesets, and publishing entry points live in `scripts/`. macOS build, signing, permission, updater, and two-Mac diagnostic tools live in `scripts/macos/`; tools that drive a Windows test PC live in `scripts/windows/`; the Linux receiver build lives in `scripts/linux/`. Native implementations live in `native/macos/`, `native/windows/` and `native/linux/`; add future OS implementations in sibling platform directories. Shared native implementations and the protocol fixtures both platforms test against belong in `native/shared/`.

The macOS CI whitelist includes shared engine and build inputs plus the explicit macOS directories. Changes in `native/linux/`, `scripts/linux/`, or `engine/src/platform/linux/` do not trigger macOS builds; platform dispatch changes in `engine/src/platform/mod.rs` do. New platform directories need their own checks before shipping support.

## Desktop

`desktop/src/` contains React UI and the typed Tauri bridge. `usePermissions.ts` owns startup/focus checks, coalesces concurrent requests, polls while permission setup is open, and checks fresh access before connecting. `PermissionsDialog.tsx` presents effective input capabilities; Accessibility can also satisfy read access without a separate Input Monitoring grant. The native guide retains its own close-on-grant observer. `desktop/src-tauri/src/main.rs` handles application startup and IPC. The `runtime` module owns shared job state and snapshots:

- `runtime/incoming.rs`: receiver lifecycle and native input readiness checks.
- `runtime/unpair.rs`: local access removal, pinned peer notification, and persistent explicit retry.
- `runtime/outgoing.rs`: initiated pairing, code normalization, and pinned control connections.
- `runtime/display.rs`: paired/account display connections, authenticated WebRTC setup, adaptive video bitrate, and native helper lifecycle.
- `runtime/abilities.rs`: this device's display and input roles (per-platform defaults refined by the display helper's `capabilities`), which feed the Hello offers, the UI's capabilities, a source's per-peer codec and pointer, and a receiver's decline check.
- `runtime/state.rs`: typed session kinds/phases and allowed transitions, serialized with stable IPC strings.
- `runtime/activity.rs`: the receiving state and current session as the status icon shows them, and which sessions announce themselves.
- `runtime/errors.rs`: user-facing translation of typed engine errors and transport failures.
- `runtime/diagnostics.rs`: the plain-text summary behind Settings › Help › Copy diagnostic info (versions, account server host, permission, session and device states). It names no device and leaves out keys, addresses, emails and error text.
- `runtime/tests.rs`: encrypted pairing/control lifecycle tests with a fake native input helper.

`shell.rs` keeps the app running with its window closed and owns Open at login; `tray.rs` is the menu bar or notification-area icon and posts the incoming-session notices. `platform/` holds per-OS code (helper paths, computer name, startup, passkeys, window chrome, keeping the computer awake during sessions), `approval.rs` owns pending pairing confirmations, `peers.rs` device metadata, `native.rs` helper permission preflight, and `permission_flow.rs` main-thread access to native permission guidance. Device metadata never grants trust. GUI IPC exposes implemented UI actions; GUI unpair removes local trust and tracks removal metadata; CLI revocation remains a separate persistent block.

`support.rs` opens Report a problem's new GitHub issue, prefilled with only the app version and OS; the app sends nothing by itself. `accounts.rs` owns account sessions and browser sign-in; `relay.rs` bridges account WebSockets to the existing encrypted engine. `runtime/presence.rs` checks peer reachability and availability independently of control sessions. See [accounts and routing](accounts-and-routing.md).

`engine/src/device_info.rs` reports presentation-only platform and hardware kind through an optional encrypted Hello field. macOS uses hardware model identifiers and internal battery detection, and Windows reports a laptop when the system has a battery; Linux uses the firmware's chassis type, then a system battery; the Android JNI adapter uses configured application screen dimensions to distinguish phones and tablets. Pinned, trusted presence replies populate `runtime/device_info.rs`'s separate `peer-device-info.json` cache, so offline icons retain their type without changing saved names or connection settings. `desktop/src/DeviceIcon.tsx` renders desktop, laptop, tablet, and phone icons; peers without hardware metadata keep a generic platform icon. These fields never determine authorization or capabilities, and older peers remain compatible.

## macOS

`native/macos/input/` holds the Swift input adapter and small C compatibility boundary; `native/windows/input/` is its Windows counterpart. `native/macos/permissions/` contains the PermissionFlow bridge and MIT-licensed upstream modules. `native/macos/low-jitter/` contains the app-owned Wi-Fi optimization broker, service registration support, and standalone development tools.

`display/` contains virtual-display creation, ScreenCaptureKit capture, VideoToolbox H.264 encoding/decoding, and Metal presentation. The virtual-display bridge uses runtime-checked private macOS APIs; capture, codecs, and rendering use public APIs. `engine/src/display.rs` owns the WebRTC transport; `engine/src/session/display.rs` authenticates its setup against pairing or account trust before media resources start. `engine/src/helper/` types the app's contract with these helpers and their Windows counterparts; see [Native helpers](native-helpers.md).

The warp-suppression adjustment, background cursor visibility fallback, session AWDL leases, and blocking accepted sockets each address observed failures. Do not remove them as cosmetic compatibility code without reproducing their original cases. Diagnostic notes live in the milestone documents.

## Linux

In development: receives keyboard and mouse in desktop sessions and in Steam's Gaming Mode; does not send input or share displays. `native/linux/input/` is the input helper and `native/linux/receiver/` the service that accepts connections without the desktop app. They form their own Cargo workspace, as the Windows helpers do.

## Account server and website

- [Account server](../../server/README.md): standalone server setup and API.
- [Website](../../web/README.md): hosted account service and deployment.

## Checks

With Rust on PATH, run from the repository root:

```sh
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo test --manifest-path desktop/src-tauri/Cargo.toml --target aarch64-apple-darwin
cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --target aarch64-apple-darwin --all-targets -- -D warnings
npm --prefix desktop run build
bash scripts/macos/build-permission-flow.sh
```

The desktop integration test uses an isolated ephemeral listening port and does not interrupt a running app. It uses temporary trust stores and identities, and does not capture input. Native GUI permission and edge-handoff behavior still require live testing. Build outputs are ignored. Generated mobile/Windows Store icons were removed because those app targets are not configured; regenerate from `desktop/public/extend-computer.svg` when adding those targets.

To preserve existing development permission grants, source-only cleanup need not replace an already running `.app`. Ad-hoc rebuilds can require macOS approval again; the [stable development signing workflow](../development/signing.md) uses a persistent certificate to retain designated requirements.

---

[← System overview](../overview.md) · [Index](../README.md) · [Sharing modes →](sharing-modes.md)
