# Peer-to-peer media transport and NAT traversal in Rust

Type: research
Status: resolved
Blocked by: none

## Question

Which Rust stack best carries low-latency video and audio between Peers on different networks without project-hosted media servers? Compare at least `webrtc-rs`, `str0m`, `iroh` (QUIC + hole punching + n0 public relays), and plain `quinn` with hand-rolled STUN/ICE. For each: NAT traversal success rate and method, relay fallback (public relays available, self-hostable), encryption (DTLS-SRTP vs QUIC TLS) and whether peers can authenticate by Device Identity keypair, congestion control and suitability for real-time video (datagrams vs streams, head-of-line blocking), maturity, Windows/macOS support, and what (if anything) needs a signaling server, which the project would host.

## Answer

Comparison (versions as of 2026-12-04):

- **iroh 1.6** (stable 1.x since 2026-06-15; noq, a quinn fork):
  - NAT traversal: QUIC hole punching coordinated through a relay, plus multipath and a portmapper. The vendor claims about 90% of network setups connect directly; no independent study exists.
  - Encryption: QUIC TLS 1.3 with raw Ed25519 keys. The key *is* the EndpointId, so the Device Identity can be the iroh key with no extra work.
  - Media: datagrams under QUIC congestion control. Cubic is the default; there is no media bandwidth estimation, so the app adapts the encoder bitrate itself.
  - Relay path runs over WebSocket/TCP.
  - Needs no SDP signaling.
- **str0m 0.26** (sans-I/O WebRTC):
  - Media: DTLS-SRTP, RTP over UDP, NACK, TWCC and bandwidth estimation.
  - The app does candidate gathering, STUN and the TURN client itself.
  - Production use is as an SFU; peer-to-peer is "less tested".
- **webrtc-rs 0.21** (sans-I/O rewrite since 0.20, pre-1.0):
  - Full ICE with STUN/TURN, DTLS-SRTP and NACK/TWCC/bandwidth-estimation interceptors. The estimator is not named, and FEC recovery is missing on receive.
- **quinn 0.11:** solid QUIC with datagrams but no NAT traversal at all. Rudá would rebuild what iroh/noq already has.

For both WebRTC stacks, the Device Identity has to sign the DTLS fingerprint over signaling, and the project must host signaling and use STUN.

Options that fit the cloud boundary:
- **(a) iroh with n0 public relays as the third-party end-to-end-encrypted fallback.** A user's own `iroh-relay` is set via `RelayMode::Custom`. The project hosts at most address lookup, or the Invite carries the EndpointId and relay URL.
- **(b) str0m or webrtc-rs with a project-hosted signaling + STUN API.** Fallback goes through a third-party TURN service (Metered Open Relay gives 20 GB/month free; Cloudflare charges $0.05/GB) or the user's own coturn. DTLS-SRTP stays end-to-end encrypted through TURN.

Open risks:
- No free relay comes with an SLA. n0 positions its public relays for dev/test and rate-limits them.
- A project-hosted iroh-relay would carry fallback media, which breaks the cloud boundary.
- QUIC's loss-based congestion control means Rudá needs its own rate control.
- iroh's relayed path runs over TCP, so expect head-of-line latency spikes under loss.
- Rust WebRTC peer-to-peer support is immature.
- The only large NAT traversal study (libp2p, 70% hole-punch success) suggests 10–30% of Peer pairs will need a relay.

Findings: ../research/p2p-transport.md
