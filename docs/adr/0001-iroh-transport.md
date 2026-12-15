# iroh for peer-to-peer transport

Rudá connects Peers with iroh (QUIC with built-in hole punching) instead of a WebRTC stack (str0m or webrtc-rs). The Device Identity key is the iroh EndpointId, so the handshake authenticates Peers natively. Dialling needs no SDP or signaling step, and address discovery happens on the Relay, so the project hosts no servers at all. We accept two costs. First, Rudá must write its own delay-based rate control on top of loss-based QUIC congestion control. Second, the relayed path runs over WebSocket/TCP, where WebRTC would use TURN over UDP. Transport sits behind a seam so a WebRTC stack can replace iroh if those costs prove too high.

## Consequences

- Video goes as one prioritised, non-incremental QUIC uni stream per frame, so the older of two frames of one priority finishes first; it is reset when superseded or past deadline. Audio goes as datagrams, and control messages on one bi stream.
- The default fallback is n0's free public relays, which are best-effort with no SLA. An advanced setting replaces them with the user's own `iroh-relay`.
- n0's public address lookup is on, publishing only `EndpointId → relay URL`, so Known Peers can be dialled by key alone.
