# Research: peer-to-peer media transport and NAT traversal in Rust

Ticket: [04-p2p-transport](../issues/04-p2p-transport.md). Researched 2026-12-04. Facts only; no product decision is made here.

Question: which Rust stack best carries low-latency video and audio between Peers on different networks without project-hosted media servers? Candidates compared: `webrtc-rs`, `str0m`, `iroh`, and plain `quinn` with hand-rolled STUN/ICE.

## Versions checked (crates.io API, 2026-12-04)

| Crate | Latest | Released | Note |
|---|---|---|---|
| `iroh` | 1.6.0 | 2026-12-02 | Stable 1.x since 1.0 on 2026-06-15 ([iroh 1.0 post](https://iroh.computer/blog/v1)). Built on `noq` 1.6.0 ([crates.io/noq](https://crates.io/crates/noq)). |
| `str0m` | 0.26.0 | 2026-11-22 | Pre-1.0, frequent minor releases ([crates.io/str0m](https://crates.io/crates/str0m)). |
| `webrtc` (webrtc-rs) | 0.21.2 | 2026-11-30 | Sans-I/O rewrite since 0.20; 0.17.x is bug-fix-only ([README](https://github.com/webrtc-rs/webrtc)). |
| `quinn` | 0.11.12 | quinn-proto 0.11.19 on 2026-09-30 | [docs.rs/quinn](https://docs.rs/quinn/latest/quinn/), [releases](https://github.com/quinn-rs/quinn/releases). |

## 1. iroh (n0): QUIC + hole punching + relays

- **What it is.** You dial by public key. iroh tries a direct path and falls back to "an open ecosystem of public relay servers" ([repo README](https://github.com/n0-computer/iroh)). 1.0 stabilises the wire protocol: "an iroh v1 endpoint will be able to communicate with another iroh v1 endpoint, regardless of minor version or language" ([iroh 1.0](https://iroh.computer/blog/v1)).
- **QUIC stack.** iroh runs on `noq`, which "started out as a fork of the excellent Quinn project". noq adds QUIC Multipath, QUIC Address Discovery (QAD), and NAT traversal using QUIC (QNT) ([noq README](https://github.com/n0-computer/noq)). The NAT traversal is the IETF individual draft [draft-seemann-quic-nat-traversal-04](https://datatracker.ietf.org/doc/draft-seemann-quic-nat-traversal/) (2026-11-02, not WG-adopted). In that draft, peers connect over a relayed path first, exchange address candidates in QUIC frames, then probe with PATH_CHALLENGE and migrate to the direct path once it validates.
- **NAT traversal method.** The relay is "a meeting point where peers can coordinate" and "observes each node's public IP address and port" (a reflexive address, like STUN). Both sides then send packets at the same time to punch the hole ([docs: NAT traversal](https://docs.iroh.computer/concepts/nat-traversal)). iroh also has an optional portmapper (UPnP, PCP, NAT-PMP) ([source](https://github.com/n0-computer/iroh/blob/main/iroh/src/portmapper.rs)). Multipath lets one connection swap between relay and direct paths.
- **Success rate (vendor claim).** "roughly 9 out of 10 network configurations allow a direct connection" ([docs](https://docs.iroh.computer/concepts/nat-traversal)). The 1.0 post says "95% of data transferred in a connection pass directly between devices" ([iroh 1.0](https://iroh.computer/blog/v1)). No independent measurement of iroh was found. ProbeLab notes that such >90% claims have no published study behind them ([ProbeLab](https://probelab.io/blog/can-libp2p-punch-through-nats/)).
- **Relay fallback.**
  - The defaults are n0 public relays in four regions (`use1-1`, `usw1-1`, `euc1-1`, `aps1-1` `.relay.n0.iroh.link`) ([defaults.rs](https://github.com/n0-computer/iroh/blob/main/iroh/src/defaults.rs)).
  - They are "free to use", but they "Rate-limit traffic", "Carry no uptime or performance guarantees" and "are suitable for development and testing". For production, n0 recommends its paid Shared Relays ([docs: relays](https://docs.iroh.computer/concepts/relays)). The 1.0 post says relay rate limits "can change at any time" ([iroh 1.0](https://iroh.computer/blog/v1)).
  - Self-hosting: run the open-source `iroh-relay` binary or Docker image `n0computer/iroh-relay` on ports 80/443 with automatic Let's Encrypt ([self-hosted guide](https://docs.iroh.computer/iroh-services/relays/self-hosted.md)), then set `RelayMode::Custom(RelayMap)` ([dedicated infra](https://docs.iroh.computer/deployment/dedicated-infrastructure)). This fits a user-configured own relay.
  - **Relay transport is WebSocket over HTTPS (TCP)**: "Relaying connections are made over websockets" ([iroh-relay/src/http.rs](https://github.com/n0-computer/iroh/blob/main/iroh-relay/src/http.rs)). A relayed path therefore carries TCP head-of-line blocking on the relay legs, even for QUIC datagrams.
  - The relay optionally runs a QUIC Address Discovery endpoint ([docs.rs iroh-relay 1.6.0](https://docs.rs/iroh-relay/latest/iroh_relay/)).
- **Encryption and identity.**
  - QUIC TLS 1.3 with **raw public keys (RFC 7250)** ([iroh/src/tls.rs](https://github.com/n0-computer/iroh/blob/main/iroh/src/tls.rs)).
  - The endpoint key is **Ed25519** (`ed25519_dalek`, [iroh-base key.rs](https://github.com/n0-computer/iroh/blob/main/iroh-base/src/key.rs)), and `PublicKey` *is* the `EndpointId` ([docs.rs iroh](https://docs.rs/iroh/latest/iroh/)).
  - `SecretKey::from_bytes([u8;32])` loads a persisted key ([docs.rs SecretKey](https://docs.rs/iroh/latest/iroh/struct.SecretKey.html)). So the Device Identity keypair can *be* the iroh key, and peers are authenticated by it in the handshake.
  - Relays "cannot read any of the traffic they handle; it's encrypted end-to-end" ([docs: relays](https://docs.iroh.computer/concepts/relays)).
- **Real-time suitability.**
  - `Connection` exposes `send_datagram`, described as "unreliable, unordered application datagram". It also has `send_datagram_wait`, `max_datagram_size`, streams (`open_uni`/`open_bi`), per-path `rtt()`, `stats()`, `congestion_state()` and `paths()`. Under congestion, `send_datagram` may drop older queued datagrams ([docs.rs Connection](https://docs.rs/iroh/latest/iroh/endpoint/struct.Connection.html)).
  - Per [RFC 9221 §5.4](https://www.rfc-editor.org/rfc/rfc9221.html), QUIC datagrams "employ the QUIC connection's congestion controller" and are not retransmitted.
  - noq ships NewReno, Cubic and BBRv3, and the **default is Cubic** ([noq-proto congestion](https://github.com/n0-computer/noq/tree/main/noq-proto/src/congestion), [transport.rs](https://github.com/n0-computer/noq/blob/main/noq-proto/src/config/transport.rs)). Cubic is loss-based, so it fills buffers before backing off. There is no media-oriented, delay-based rate controller (GCC/SCReAM-like); the app must adapt encoder bitrate from RTT and stats itself.
- **Media over iroh (n0 projects).**
  - `iroh-live` is real-time audio and video over Media-over-QUIC: "Peers connect directly, with no media server in the middle." It is labelled "Early tech preview. Expect frequent API changes" and depends on unreleased `moq` from git ([iroh-live](https://github.com/n0-computer/iroh-live)).
  - `iroh-roq` carries RTP-over-QUIC (used by the `callme` audio demo) ([docs: streaming](https://docs.iroh.computer/protocols/streaming)).
  - RoQ itself is [draft-ietf-avtcore-rtp-over-quic-14](https://datatracker.ietf.org/doc/draft-ietf-avtcore-rtp-over-quic/), in WG Last Call and expired.
- **Address lookup and signaling.**
  - No SDP or offer/answer step: dialing needs only the EndpointId plus a relay URL and/or direct addresses.
  - The default lookup publishes to n0's public pkarr/DNS service ([address_lookup.rs](https://github.com/n0-computer/iroh/blob/main/iroh/src/address_lookup.rs)). It is replaceable: an Invite could carry the EndpointId and relay URL directly, or the project could host `iroh-dns-server` (in the iroh workspace).
  - Hole-punch coordination runs **through the relay**. A project-hosted relay would therefore also carry fallback media, unless media fallback is routed elsewhere. See risks.
- **Maturity and platforms.**
  - Stable 1.x with a published support policy. More than 200 million endpoints were created on public relays in 30 days (n0 claim, [iroh 1.0](https://iroh.computer/blog/v1)).
  - Security point releases have shipped: 1.0.2 fixed an iroh-relay issue, and 1.1.0 fixed advisories including "UDP datagrams could be directed to unrelated peers" ([1.1.0 post](https://iroh.computer/blog/iroh-1-1-0)).
  - noq claims "Linux, Windows, macOS, android, iOS and wasm" ([noq README](https://github.com/n0-computer/noq)). Tokio-based.

## 2. str0m: sans-I/O WebRTC

- **Design.** Fully sync and sans-I/O: "the `Rtc` instance itself is not doing any network talking", with "no internal threads or async tasks" ([docs.rs str0m 0.26.0](https://docs.rs/str0m/latest/str0m/)). The app owns sockets, timers and the poll loop.
- **NAT traversal.**
  - str0m is the ICE agent (pairs candidates, picks the best one, and has an `ice_lite` toggle intended for public servers) ([RtcConfig](https://docs.rs/str0m/latest/str0m/struct.RtcConfig.html)).
  - **Candidate gathering is the app's job.** TURN and network-interface enumeration are listed as unsupported, and the docs don't describe server-reflexive (STUN) gathering ([README](https://github.com/algesten/str0m)). Rudá would need its own STUN query plus a TURN client feeding `Candidate`s.
  - The method is standard ICE ([RFC 8445](https://www.rfc-editor.org/rfc/rfc8445)) over STUN ([RFC 8489](https://www.rfc-editor.org/rfc/rfc8489)) and TURN ([RFC 8656](https://www.rfc-editor.org/rfc/rfc8656)).
- **Encryption and identity.**
  - DTLS-SRTP. Crypto backends: `aws-lc-rs` (default), `rust-crypto`, `openssl` (DTLS 1.2 only), `apple-crypto` (CryptoKit), `wincrypto` (Windows CNG). The README also has a footnote that Windows needs OpenSSL, which contradicts the `wincrypto` option; verify before relying on it ([README](https://github.com/algesten/str0m)).
  - `set_dtls_cert()` takes a pregenerated certificate, and fingerprint verification is on by default ([RtcConfig](https://docs.rs/str0m/latest/str0m/struct.RtcConfig.html)).
  - Device Identity binding is not native. The DTLS fingerprint travels in SDP over signaling, so Rudá would sign the fingerprint (or a persistent certificate) with the Device Identity key.
- **Real-time suitability.** Media goes as RTP over SRTP/UDP, so there is no transport head-of-line blocking. The README lists support for NACK, Transport-Wide CC, Bandwidth Estimation (`enable_bwe()`), Sender/Receiver Reports, simulcast, data channels and RTP mode. An adaptive jitter buffer and capture/encode/decode are not included ([README](https://github.com/algesten/str0m), [RtcConfig](https://docs.rs/str0m/latest/str0m/struct.RtcConfig.html)). The BWE algorithm is not named on docs.rs.
- **Maturity and platforms.** Used in production as "a server SFU" (Lookback). For peer-to-peer, "that aspect has received less testing" ([README](https://github.com/algesten/str0m)). Tested on x86_64 and aarch64 macOS and Windows (MSVC).
- **Signaling.** Needs SDP offer/answer and candidate exchange over a channel Rudá provides (the project API or a relay).

## 3. webrtc-rs (`webrtc` / `rtc`)

- **Design.** v0.20+ is "a clean, ergonomic, runtime-agnostic rewrite on top of a Sans-I/O core" (`rtc`). The async `webrtc` crate adds a `PeerConnection` whose driver owns the sockets. It is "largely rewriting the Pion stack", claims 95%+ W3C API compliance, and runs on Tokio, smol or a custom runtime. Crypto is ring (default) or aws-lc-rs. It is pre-1.0, and "a minor bump may carry breaking changes" ([README](https://github.com/webrtc-rs/webrtc)). 0.17.x is maintenance-only.
- **NAT traversal.** "NAT traversal with STUN/TURN, plus mDNS candidates", trickle ICE, ICE restart, ICE-TCP. The `rtc-ice`, `rtc-stun` and `rtc-turn` crates exist. The sans-I/O core "does no candidate gathering"; the async `webrtc` layer drives sockets ([rtc README](https://github.com/webrtc-rs/rtc)).
- **Encryption and identity.** DTLS-SRTP (RFC 5764). Device Identity binding works the same way as for str0m (sign the fingerprint over signaling).
- **Real-time suitability.** RTP/SRTP over UDP. `rtc-interceptor` provides "NACK, TWCC, reports, bandwidth estimation", but the estimator algorithm is not named. ULPFEC was removed from default codecs because "the receive path does not recover media from ULPFEC packets" ([rtc README](https://github.com/webrtc-rs/rtc), [webrtc README](https://github.com/webrtc-rs/webrtc)).
- **Maturity and platforms.** Most-downloaded Rust WebRTC crate (≈4.3M recent downloads, crates.io). The new architecture is only about a year old (v0.20 in 2026). Pure Rust, so macOS and Windows are plausible, though no OS test matrix is published on the README.
- **Signaling.** SDP plus candidate exchange, provided by Rudá.

## 4. Plain `quinn` + hand-rolled STUN/ICE

- **Provides.** QUIC over TLS 1.3 via rustls, unreliable datagrams, and congestion controllers `NewReno`, `Cubic`, and `Bbr` (BBR marked experimental, "at your own risk"). The default is Cubic ([docs.rs quinn::congestion](https://docs.rs/quinn/latest/quinn/congestion/index.html), [transport.rs](https://github.com/quinn-rs/quinn/blob/main/quinn-proto/src/config/transport.rs)).
- **Missing.** Any NAT traversal (not mentioned in the [docs](https://docs.rs/quinn/latest/quinn/)). Rudá would build:
  - STUN reflexive discovery;
  - candidate exchange over signaling;
  - simultaneous-open punching;
  - a relay fallback (TURN client under a custom UDP socket, or its own relay protocol);
  - path migration.

  That is essentially re-implementing what noq/iroh already ships.
- **Identity.** Possible via a custom rustls verifier or raw public keys (iroh does RFC 7250 on rustls), but Rudá would have to write it.
- **Real-time suitability.** Same QUIC trade-offs as iroh (loss-based CC by default, app-level rate adaptation), without multipath.

## Cross-cutting facts

- **NAT traversal success data.**
  - The largest published measurement: libp2p DCUtR across 4.4M attempts from 85k+ networks in 167 countries. Hole-punch success was **70% ± 7.1%**, conditional on relay reservation and address discovery succeeding, with no statistical difference between TCP and QUIC. 97.6% of successes came on the first attempt ([arXiv 2510.27500](https://arxiv.org/html/2510.27500v1); accepted at IMC '26 per [ProbeLab](https://probelab.io/publications/large-scale-measurement-of-nat-traversal-for-the-decentralized-web-a-case-study-of-dcutr-in-ipfs/)).
  - Port-restricted cone NATs reached 82.9% ([ProbeLab blog](https://probelab.io/blog/can-libp2p-punch-through-nats/)).
  - Tailscale estimates basic techniques give "a direct connection over 90% of the time". It shows that hard (endpoint-dependent-mapping) NATs on *both* sides are effectively un-punchable for interactive use, at 0.01% after 20 s with birthday probing ([Tailscale](https://tailscale.com/blog/how-nat-traversal-works)).
  - No independent ICE or WebRTC success-rate study was found. Whatever the stack, roughly 10–30% of Peer pairs should be expected to need a relay.
- **Free third-party relays.**
  - n0 public iroh relays: free, end-to-end encrypted by design, rate-limited, dev/test positioning, no SLA ([docs](https://docs.iroh.computer/concepts/relays)).
  - Metered Open Relay (TURN, also on ports 80/443 and over TLS): 20 GB/month free, needs an account and API key, no SLA ([Open Relay](https://www.metered.ca/tools/openrelay/)).
  - Cloudflare TURN: free only with Cloudflare's SFU, otherwise $0.05/GB ([Cloudflare](https://developers.cloudflare.com/realtime/turn/)).
  - Through TURN, DTLS-SRTP stays end-to-end between Peers. For a user's own relay: `iroh-relay` (iroh), or any TURN server such as coturn (WebRTC stacks).
- **Fan-out.** Rooms are a mesh of up to 8 Members, and a Sharer sends one encode to up to 7 Viewers. Relayed Viewers multiply relay bandwidth, so free-relay rate and volume limits matter: Open Relay's 20 GB is about 11 hours at 4 Mbps for a single Viewer.

## Comparison summary

| | iroh 1.6 | str0m 0.26 | webrtc-rs 0.21 | quinn 0.11 + DIY |
|---|---|---|---|---|
| NAT traversal | QAD + QUIC-NAT-traversal draft, relay-coordinated, multipath, portmapper; vendor ~90% direct | ICE agent; app gathers srflx/relay | Full ICE + STUN/TURN (async layer gathers) | None; build all |
| Relay fallback | n0 public relays (free, rate-limited, dev/test) or self-host `iroh-relay`; WebSocket/TCP | Any TURN (app-side client needed) | Any TURN (built-in client) | Build own |
| Encryption | QUIC TLS 1.3, RFC 7250 raw Ed25519 keys | DTLS-SRTP | DTLS-SRTP | QUIC TLS 1.3 |
| Device Identity auth | Native (key = EndpointId) | Sign DTLS fingerprint via signaling | Same as str0m | Custom verifier |
| Real-time transport | Datagrams (unreliable, CC-governed) or streams; Cubic default, no media BWE; relay path TCP | RTP/UDP, NACK, TWCC, BWE | RTP/UDP, NACK, TWCC, BWE interceptor (algo unnamed), no ULPFEC recovery | Datagrams/streams; Cubic default |
| Maturity | Stable 1.x (since 2026-06); media layers (iroh-live, roq) preview | Production as SFU; P2P "less tested" | Large user base; new sans-I/O core since 2026 | Mature QUIC, no P2P |
| macOS/Windows | Yes (noq claim) | Tested both | Pure Rust, untested matrix | Yes |
| Project-hosted pieces | Optional: address lookup (or put it in the Invite); relay for coordination | Signaling + STUN | Signaling + STUN | Signaling + STUN + punch coordination |

## Open risks

1. **Free relay durability.** n0 calls public relays dev/test with changeable rate limits. Open Relay caps at 20 GB/month and needs an API key embedded in the app. Neither carries an SLA, so the third-party relay fallback in the cloud boundary has no free, guaranteed option.
2. **iroh coordination vs the cloud boundary.** iroh coordinates hole punching through the relay. Using n0 relays keeps the project's servers out of the media path. A *project-hosted* iroh-relay would carry fallback media, which the boundary forbids.
3. **QUIC congestion control for real-time video.** Loss-based Cubic plus datagram drop-on-congestion means Rudá must write its own encoder rate control. RoQ is an expired draft; iroh-live/MoQ is a preview.
4. **Relayed iroh path runs over TCP.** Expect latency spikes under loss on the relayed path. TURN-over-UDP avoids this.
5. **WebRTC P2P maturity in Rust.** str0m's P2P mode is less tested and leaves gathering and TURN to the app. webrtc-rs's core was rewritten in 2026, its BWE algorithm is unnamed, and its FEC receive path is incomplete.
6. **No independent iroh success-rate data.** The ~90% figure is a vendor claim; the only large study (libp2p, 70%) covers a different protocol. A two-OS NAT test matrix is needed (see the map's "Testing strategy").
