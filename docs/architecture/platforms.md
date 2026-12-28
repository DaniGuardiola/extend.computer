# Platforms and adapters

[← Sharing modes](sharing-modes.md) · [Index](../README.md) · [Pairing →](pairing.md)

The shared engine manages sessions across computers and mobile devices. Platform adapters provide the input, display, permission, and credential-storage capabilities available on each operating system.

> [!NOTE]
> macOS is the shipping platform. Windows support is in development: it pairs, mirrors its screen to another device, extends its desktop onto another device through the extend.computer display driver, shows another device's extended or mirrored screen full screen, and shares keyboard and mouse with another device in both directions. Linux support is in development: it receives another device's keyboard and mouse in desktop sessions and in Steam's Gaming Mode, and does not send input or share displays. Other platforms are **not supported yet**.

## Shared responsibilities

Identity verification, trust decisions, account membership, encrypted session authorization, event ordering, and connection lifecycle live in the shared engine and runtime. A device name, platform label, or common account cannot substitute for capability checks or permission.

## Platform responsibilities

| Boundary | Platform-dependent work | Current implementation |
| --- | --- | --- |
| Identity storage | Protect device keys using the platform's credential facilities | macOS Keychain; Windows Credential Manager; a Linux file only its owner can read; separate development file identity |
| Input | Capture and inject supported events; map physical keys and modifiers | macOS native helpers; Windows SendInput injection and low-level-hook capture (`native/windows/input/`); Linux uinput injection (`native/linux/input/`) |
| Displays | Expose supported capture, virtual-display, and presentation capabilities | Experimental macOS LAN streaming: ScreenCaptureKit, VideoToolbox, Metal, and a runtime virtual-display adapter. Windows mirroring source: DXGI Desktop Duplication and Media Foundation H.264; Windows extended display: a virtual monitor from the extend.computer IddCx driver (`native/windows/driver/`), read through its shared texture and encoded the same way; Windows viewer: Media Foundation H.264 decoding and Direct3D 11 presentation (`native/windows/display/`) |
| Permissions | Determine effective access and guide users through OS approval | macOS permission bridge |
| Network optimization | Apply supported optimizations and restore resources on exit | macOS Wi-Fi/AWDL broker |
| Distribution | Package, sign, install, and update applications | macOS Developer ID and Sparkle pipeline |

## Source boundaries

`engine/src/platform/mod.rs` selects platform implementations at compile time; shared identity, session, local-network, link, and device-metadata code call them through stable engine interfaces. `engine/src/platform/macos/` holds the Keychain, Wi-Fi broker, VPN-overlap socket scoping (`IP_BOUND_IF`), SystemConfiguration link classification, and IOKit hardware-kind adapters. `engine/src/platform/windows/` holds the Credential Manager adapter and Win32 link (adapter type and physical medium) and hardware-kind (system battery) adapters, and reuses the normal socket routing fallback. `engine/src/platform/linux/` holds the identity file and sysfs link (interface type and device) and hardware-kind (chassis type, then system battery) adapters, and reuses the same fallback. A file protects the Linux identity because a service running without a desktop session has no unlocked keyring. Other operating systems currently use explicit fallback adapters, not macOS subprocesses: normal socket routing, unknown links, and unknown hardware kind. Kernel receive timestamps stay inline in the display media path. Unix file permissions remain alongside the shared storage they protect.

Native code and platform-specific tooling use matching directories: `native/macos/`, `native/windows/`, `native/linux/`, `scripts/macos/`, `scripts/windows/` and `scripts/linux/`. Keep repository-wide release/version tools in `scripts/` and shared native implementations and protocol fixtures in `native/shared/`. Add new operating systems in sibling directories, with their own checks and explicit capabilities; do not place Linux or Windows implementations in macOS directories.

CI tests the shared engine and the Linux receiver on Linux, the shipping desktop on macOS, and the engine, Windows display helper and desktop build on Windows. macOS builds run for shared engine/build changes and macOS implementation changes. Changes confined to `native/linux/`, `scripts/linux/`, or `engine/src/platform/linux/` directories do not trigger macOS builds; changing the shared platform dispatcher does.

## Capability differences

Support is per mode and role, not simply per platform name. A device might present an image without being able to create a virtual display, or accept control without being able to capture global input.

The protocol negotiates implemented capabilities. Hardware, OS restrictions, and permissions determine the available operations.

Each device also lists its roles in the encrypted Hello as `offers` ([`protocol::offer`](../../engine/src/protocol.rs)): which display sources it runs, whether it views another screen, decodes HEVC or draws a separate pointer, and whether it sends or receives keyboard and mouse input. The desktop builds them from its display helper's abilities. Offers are advisory and frozen: at most 32 tokens of lowercase letters, digits and hyphens; a peer that sends none, or a list that breaks those rules, is unknown and keeps the behaviour that predates offers, never a guess from its platform name. The device list disables actions a peer said it can't do. A display source picks its codec and pointer from the receiver's offers in that session's own handshake, and a receiver turns down an offer it can't show before starting any helper. When both ends negotiated `display-decline-v1` it says so with `Declined`; older peers see the connection end.

---

[← Sharing modes](sharing-modes.md) · [Index](../README.md) · [Pairing →](pairing.md)
