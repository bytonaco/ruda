# Map: Rudá

Label: wayfinder:map

## Destination

A buildable spec for Rudá, a Rust + GPUI peer-to-peer screen sharing app for macOS and Windows. Every decision is locked (capture, codecs, transport, Rooms and security, UI, packaging), so the spec is ready to split into implementation tickets.

## Notes

- **Domain**: desktop app engineering (Rust, GPUI, OS capture APIs, real-time media, NAT traversal). Vocabulary lives in `/GLOSSARY.md` (Peer, Profile, Device Identity, Room, Room Owner, Member, Invite, Known Peer, Share, Sharer, Viewer). Use those terms exactly.
- **Skills**: grilling tickets call `grilling` + `domain-modeling`; research tickets call `research`; prototype tickets call `prototype`.
- **Tracker**: local markdown. Tickets are `.scratch/ruda/issues/NN-<slug>.md` with `Type:`, `Status:` (`open`/`claimed`/`resolved`) and `Blocked by:` lines. Research findings go in `.scratch/ruda/research/<slug>.md` (local git only, no remote, no branches pushed).
- **Standing priority** for every trade-off: latency > CPU/GPU/battery use > bandwidth > image quality ("faster and lighter").
- **Cloud boundary**: no accounts and no cloud database. The project may host a small API (signaling, Invite resolution, STUN), but media never flows through project-hosted servers. When direct connection fails, media falls back to a free third-party public relay (end-to-end encrypted); advanced settings let the user point at their own relay.
- **Platforms**: macOS and Windows only. Recent OS versions are acceptable; no legacy fallbacks.
- **Settled scope** (from the charting session):
  - Rooms hold up to 8 Members.
  - The Room Owner admits each joiner, and the Room ends when the Owner leaves.
  - Invites are the only way to find a Room (no mDNS/LAN discovery).
  - One Share per Member at a time; the Sharer's settings apply to all Viewers (single encode, no simulcast).
  - Basic settings: Source plus a quality preset. Advanced settings: resolution, fps, bitrate, codec, cursor, per-app audio.
  - Viewer: grid, fullscreen, pop-out.
  - Profile (name + avatar) and Known Peers are local only.
  - Auto-update from GitHub Releases, with an off toggle.
  - Installer in scope. Stable self-signed identity; no paid code signing.

## Decisions so far

<!-- one line per closed ticket: [title](issues/NN-slug.md): gist -->
- [GPUI video rendering, Windows support and app shell](issues/05-gpui-video-rendering.md): macOS zero-copy via `surface(CVPixelBuffer)` (NV12 full-range only); Windows has no surface path upstream (CPU convert + `img()` upload) so zero-copy needs a `gpui_windows` patch; use GPUI as a pinned Zed git rev (crates.io 0.2.2 stale, Apache-2.0); multi-window/fullscreen yes, no tray API upstream.
- [Windows screen and per-app audio capture from Rust](issues/02-windows-capture-audio.md): WGC for monitor+window as D3D11 textures (cursor toggle 19041+, border removable 20348+/Win11 but unpackaged consent undocumented; secondary windows 24H2), DDA monitor-only fallback, no native whole-app capture; exclude Rudá via `WDA_EXCLUDEFROMCAPTURE`; per-app audio via WASAPI process loopback include/exclude-tree (documented 20348, OBS 19041), one client per app mixed in-app; zero-copy D3D11→NV12→HW MFT/vendor SDK; `windows-capture` 2.0.1 + `wasapi` 0.28 on `windows` 0.62 (0.101 just out).
- [Peer-to-peer media transport and NAT traversal in Rust](issues/04-p2p-transport.md): iroh 1.6 (stable; QUIC hole punch ~90% vendor claim, Ed25519 key = Device Identity, n0 free E2E relays but dev/test + rate-limited, relay path WebSocket/TCP, Cubic CC so own rate control) vs str0m 0.26 / webrtc-rs 0.21 (DTLS-SRTP RTP/UDP with TWCC+BWE, needs project signaling+STUN, third-party TURN fallback, Rust P2P less mature) vs quinn (no NAT traversal); no free relay has an SLA.
- [macOS screen and per-app audio capture from Rust](issues/01-macos-capture-audio.md): ScreenCaptureKit (12.3+) for display/window/app video, self-excluded by app filter, live filter updates, `420f` IOSurface CVPixelBuffer → VideoToolbox + GPUI `surface()` zero-copy; SCK audio (13.0) is app-level and tied to the video filter, so per-app toggles fit Core Audio process taps (14.2+, live-editable process list, bundle-ID targeting 26.0+, separate un-queryable audio TCC grant, silent on denial); 15+ monthly "bypass picker" re-consent unless `SCContentSharingPicker`; objc2 0.3.2 family (as GPUI uses) covers all, `screencapturekit` 12.0.1 is a Swift-bridged alternative.
- [Hardware video encode/decode and audio codec from Rust](issues/03-media-codecs.md): H.264 is the only universal HW encode+decode codec with documented low-latency mode (VT `EnableLowLatencyRateControl` macOS 11.3+; MF `AVLowLatencyMode`/NVENC ULL/AMF ULL/oneVPL AsyncDepth=1); HEVC HW-wide but Windows decode may need Store extension; AV1 no Mac HW encode, decode M3+ only; options native `objc2-video-toolbox`+`windows` (zero-copy) vs `ffmpeg-next` 9.1 (maintenance mode, LGPL DLLs) vs GStreamer vs libwebrtc; `openh264` fallback (Cisco binary needed for patent cover); Opus via `opus` 0.4/libopus 1.6.1, mix per-app audio on Sharer, shared capture clock for A/V sync.
- [Installers, auto-update and stable macOS permission identity without paid signing](issues/06-packaging-update-identity.md): Velopack 1.2 (Rust SDK, GithubSource, per-user Setup.exe/.pkg, deltas, any-identity signing, no notarize) vs cargo-packager 0.11 + updater (DMG/NSIS/MSI, minisign, static latest.json); self-signed cert gives stable DR (`certificate leaf = H"…"`, verified) so TCC grants should survive updates while ad-hoc `cdhash` resets them, but no Gatekeeper/SmartScreen trust: first run needs Privacy & Security › Open Anyway (macOS 15+) and SmartScreen Run anyway; Smart App Control blocks unsigned outright; cert loss = re-grant; E2E TCC-over-update still to prototype.

## Not yet specified

- **End-to-end latency spike**: a capture → encode → send → decode → render loop to measure real latency and CPU against the standing priority. Likely a prototype once transport, codecs and GPUI rendering are decided.
- **Real-machine validation**: research left claims that only a real run can settle. Can an unpackaged Windows app turn off the WGC capture border without user consent? Does `WDA_EXCLUDEFROMCAPTURE` work with WGC? Do macOS TCC grants survive a real self-signed auto-update? Do Core Audio taps match browser/Electron helper processes? How many Shares can a Viewer hardware-decode at once (up to 7)? Likely folds into the latency spike, or becomes its own prototype.
- **Codec licensing**: whether using only OS/driver H.264 encoders and decoders fully covers patent exposure. A legal question, not an engineering one.
- **Crate and process architecture**: workspace layout, the seams between capture / media / transport / UI, and the threading model. Depends on most research landing.
- **Failure and reconnect behaviour**: what happens when a Sharer's network drops, the Owner leaves, a relay fails, or a Source window closes or minimises.
- **Profile and avatar exchange**: how Profile data travels to other Members (size limits, caching against Known Peers).
- **The API itself**: whether one is needed at all after transport is chosen, plus its hosting, language and abuse limits.
- **Testing strategy**: how to test capture, media and NAT traversal on two OSes without real networks.

## Out of scope

- Remote control or any input from Viewers.
- Microphone, voice chat, text chat, annotations, recording.
- Linux and mobile.
- Paid code signing and notarization.
- Accounts, cloud profiles, cloud database.
- Project-hosted media servers (SFU/TURN run by the project).
- mDNS or any LAN discovery.
