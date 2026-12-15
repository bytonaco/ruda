# Rudá

Peer-to-peer screen sharing for macOS 14.2+ and Windows 11. No accounts, no servers, no telemetry.

Peers connect directly, on the same network or across the internet. Someone creates a Room, sends an Invite link, admits the people who ask to join, and anyone in the Room can share a screen or a window, with audio, at low latency.

## Screenshots

<p align="center">
  <img src="docs/images/home.png" alt="Home: start a Room or join with an Invite" width="49%">
  <img src="docs/images/room.png" alt="A Room with its Members and the Share button" width="49%">
</p>
<p align="center">
  <img src="docs/images/settings.png" alt="Settings: language, profile, updates and relays" width="49%">
</p>

## Features

- **Rooms of up to 8 people.** The Room Owner creates it and admits each person who asks to join. A Room exists only while its Owner is in it.
- **Share a display or a window**, with system audio or the audio of chosen apps. Change the source without ending the Share.
- **Watch several Shares at once**, in a grid, full screen or a separate window.
- **Latency first.** Video moves through latest-wins frame slots, never queues. Hardware H.264 and HEVC, with delay-based rate control and per-viewer layers, so a slow viewer does not slow anyone else down.
- **Quality presets** (Smooth, Balanced, Light) and advanced settings for resolution, frame rate and codec.
- **Direct connections** over QUIC with NAT hole punching. When two peers cannot connect directly, traffic goes through a relay that only sees encrypted data. You can run your own relay.
- **Private by design.** A Profile (name and avatar) is stored only on your device. A device identity key proves who is who, and a short emoji Fingerprint tells two people with the same name apart.
- **Invite links.** `ruda://` links open Rudá at the join step. Known Peers can be invited again from inside the app.
- **Self-updating** from GitHub Releases, and localized in English, Spanish and Brazilian Portuguese.

Viewers can only watch. Nobody can control another person's device.

## Install

Download from the [latest release](../../releases/latest):

- macOS: `Ruda-osx-Setup.pkg` or the portable zip.
- Windows: `Ruda-win-Setup.exe` (installs for your user, no admin prompt) or the portable zip.

Rudá updates itself from GitHub Releases.

Rudá is not paid-signed or notarized, so both systems warn on first launch. The steps below get past it once.

### macOS: Privacy & Security > Open Anyway

1. Open the installer (or the app). macOS says it cannot verify it. Click Done.
2. Open System Settings > Privacy & Security and scroll to Security.
3. Click **Open Anyway** next to the Rudá message and confirm with your password.

On first share, grant Screen Recording (and audio) when asked. The grants survive updates.

### Windows: SmartScreen > Run anyway

1. Run `Setup.exe`. SmartScreen shows "Windows protected your PC". Click **More info**.
2. Click **Run anyway**.

Rudá cannot run under Smart App Control, which blocks every unsigned app with no override. Turning Smart App Control off is permanent until Windows is reset, so decide whether you want that before installing.

## Using Rudá

1. Open Rudá and pick a name.
2. **Create Room**, then send the Invite (a `ruda://` link, or the same text) to the people you want in it. Or paste an Invite you received and **Join**.
3. The Room Owner admits each person who asks to join.
4. Anyone in the Room can start a Share. Everyone else can choose to watch it.

Anyone who has the Invite can ask to join until the Room ends or the Owner resets the Invite, and every request still waits for the Owner to admit it.

## Privacy and security

- No accounts, no backend, no telemetry. The project runs no servers.
- Connections are end-to-end encrypted. A relay, when one is needed, forwards encrypted traffic and cannot read it.
- **Members of a Room can see each other's IP addresses**, as with any direct peer-to-peer connection. Rudá says so on the join screen.
- Only join Rooms from people you trust. Admission is the access control.
- Settings lets you use your own relays and switch off port mapping. [examples/relay](examples/relay) has Docker Compose files and instructions to host one.

## Building from source

You need:

- The pinned Rust toolchain. `rustup` picks it up from [rust-toolchain.toml](rust-toolchain.toml).
- `cmake` and a C compiler. libopus is built from bundled source and linked statically.
- macOS 14.2+ with Xcode command line tools, or Windows 11 with the MSVC build tools.

```sh
cargo run -p ruda          # run the app
cargo test -p ruda         # UI view-model tests
cargo test --workspace     # everything that runs without capture hardware
```

Screenshots of the main screens, rendered off-screen on macOS:

```sh
RUDA_SHOTS=/some/dir cargo test -p ruda --test visual
```

Linux is not a supported target. CI builds and tests on macOS and Windows, and runs the platform-independent crates on Linux as well.

Optional faster local builds with Forge: see [docs/forge.md](docs/forge.md).

### Project layout

Rudá is a Cargo workspace layered along its seams. Logic that decides things does no IO, so it is tested deterministically without a network, clock or GPU.

| Crate | Role |
| --- | --- |
| `ruda-proto` | Wire contract: control messages, framing, limits. No IO. |
| `ruda-room` | Room, admission, roster and subscriptions as a sans-IO state machine. |
| `ruda-transport` | iroh behind a trait: QUIC, hole punching, relays, device identity. |
| `ruda-capture` | Screen and audio capture (ScreenCaptureKit, Windows Graphics Capture, WASAPI). |
| `ruda-codec` | Hardware encode and decode (VideoToolbox, Media Foundation) and Opus. |
| `ruda-media` | Share pipelines, rate control, keyframe merging, per-viewer layers. |
| `ruda-sim` | Deterministic multi-peer simulation on virtual time. |
| `ruda-bench` | Latency bench with per-preset budgets. |
| `ruda` | The app: GPUI interface built on [gpui-component](https://github.com/longbridge/gpui-component), wiring and updates. |

## Documentation

- [GLOSSARY.md](GLOSSARY.md): the terms used in code and UI (Peer, Room, Invite, Share, ...).
- [docs/protocol.md](docs/protocol.md): the frozen `proto 1.0` wire protocol.
- [docs/testing.md](docs/testing.md): test layers and what CI covers.
- [docs/adr](docs/adr): decisions: [iroh transport](docs/adr/0001-iroh-transport.md), [Windows zero-copy video](docs/adr/0002-patch-gpui-windows-zero-copy-video.md), [workspace layering](docs/adr/0003-sans-io-core-layered-workspace.md).
- [docs/release.md](docs/release.md) and [docs/release-checklist.md](docs/release-checklist.md): how a release is built, signed and checked.

## Known limitations

- Builds are unsigned (macOS self-signed, Windows unsigned), so first launch needs the steps above.
- Windows Viewers read each decoded frame back to the CPU. A zero-copy path was explored and dropped ([ADR 0002](docs/adr/0002-patch-gpui-windows-zero-copy-video.md)).
- macOS 14.2+ and Windows 11 only.

## Releasing

See [docs/release.md](docs/release.md).

## License

Dual-licensed under MIT or Apache-2.0, at your option.
