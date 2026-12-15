# Protocol reference (`proto 1.0`)

The wire contract between Peers. It lives in `crates/ruda-proto`. This page
lists what is frozen. The golden vectors in `crates/ruda-proto/tests/golden.rs`
fail CI when any of it changes.

## Transport

One QUIC connection per Peer pair, ALPN `ruda`. The dialer opens one bi
stream for control. Each video frame and each avatar goes on its own uni
stream. Audio goes as datagrams.

## Control channel

Each message is a LEB128 length, then one CBOR body (`minicbor`). A body is
`[variant index, [field 0, field 1, ...]]`. Fields are CBOR arrays addressed by
index.

| Index | Message          | Direction                  |
| ----- | ---------------- | -------------------------- |
| 0     | `Hello`          | dialer to acceptor         |
| 1     | `Welcome`        | acceptor to dialer         |
| 2     | `Admitted`       | Room Owner to joiner       |
| 3     | `Roster`         | Room Owner to Members      |
| 4     | `ShareState`     | Sharer to every Member     |
| 5     | `Subscribe`      | Viewer to Sharer           |
| 6     | `Unsubscribe`    | Viewer to Sharer           |
| 7     | `KeyframeRequest`| Viewer to Sharer           |
| 8     | `Incompatible`   | acceptor to dialer         |
| 9     | `Profile`        | either side, any link      |
| 10    | `Delivery`       | Sharer to one Viewer       |
| 11    | `ShareSource`    | Sharer to every Member     |
| 12    | `RelayChanged`   | Member to Room Owner       |
| 13    | `LtrRecovery`    | Viewer to Sharer           |
| 14    | `LtrAck`         | Viewer to Sharer           |
| 15    | `CapsChanged`    | either side, any link      |

`CapsChanged { caps }` carries a Peer's full new capability set after it
changed, e.g. a Viewer whose HEVC decode failed clears `HEVC_DECODE`. It goes to
every linked Peer; a Sharer on HEVC then falls back to H.264 (new
`generation`, IDR) if any Member lacks `HEVC_DECODE`.

`Codec` decodes an index it does not know as `Unknown` instead of failing the
`ShareState`; the Viewer shows "can't play this Share". `Unknown` is never sent.
HEVC keyframe payloads lead with `0x02`, a count and length-prefixed VPS, SPS
and PPS NAL units; the access unit is length-prefixed HEVC NAL units.

`ShareSource { share_id, generation, kind: Display | Window, name }` follows
the `ShareState` of the same generation, on start and on every Change Source.
A Member shows it as the Sharer's Source; the name is cut to 64 graphemes.

When a link comes back, the Sharer sends its live Share's `ShareState`, or,
with no Share running, the `Ended` `ShareState` of its last Share: the Peer may
have missed the end while the link was down (e.g. the Sharer's system slept).

Enum members that are indexed too (`HelloKind`, `ShareStatus`, `Codec`,
`Preset`, `KeyframeReason`, `PauseReason`, `Delivery`, `SourceKind`) follow the
same rule: an index is never reused or renumbered.

## Invite offers

`HelloKind::InviteOffer { invite, profile }` (index 3) lets a Room Owner send
a Known Peer its Invite in the app. The dialer reaches the Peer by
EndpointId alone (address lookup), sends the `Hello` with `room_id` set to the
Invite's, and the acceptor acks with `Welcome`; the dialer then closes with
`0 Leave`. The acceptor closes with `8 Refused` when the dialer is not one of
its Known Peers or `invite.owner` is not the dialer. The offer opens no Room
link: the recipient still knocks and the Room Owner still admits. The Invite
travels as one CBOR byte string holding its binary layout.

## Media streams

A uni stream starts with a type varint.

| Type | Stream        |
| ---- | ------------- |
| 0    | video frame   |
| 1    | avatar image  |

A video frame is the type, then a little-endian header, then the codec
payload. The header begins with `header_len: u16` (counting itself), so a
reader skips any bytes past the fields it knows. `proto 1.0` writes 40 bytes:
`header_len`, `share_id u64`, `generation u32`, `frame_id u64`, `layer u8`,
`flags u8`, `capture_ts_us u64`, `send_ts_us u64`. New fields are appended.
Flag bits: 0 keyframe, 1 LTR mark, 2 refers to LTR, 3 probe, 4–7 base
sequence. A probe frame is padding a Sharer sends a paused Viewer to measure
its path; the Viewer reports it in `Feedback` and never decodes it. The base
sequence counts base-layer frames mod 16 from the last IDR (which is 0); an
enhancement frame carries the sequence of the base frame it refers to.

## Temporal layers and Delivery

Encoders produce two temporal layers: base (layer 0) on every other frame
with about 60% of the bitrate, and enhancement (layer 1) that nothing refers
to. An encoder without layers puts every frame on layer 0 and relies on
deadline drops. The Sharer's `LayerSelector` (`ruda-media`) decides per
Viewer from measured delay and capacity, never from the path kind, and sends
that Viewer `Delivery` on each change:

| Index | `Delivery` | Viewer gets                                                  |
| ----- | ---------- | ------------------------------------------------------------ |
| 0     | `Full`     | both layers                                                  |
| 1     | `Weak`     | base only: estimate under the preset floor for over 2 s      |
| 2     | `VeryWeak` | base only, and base frames are reset on their deadline       |
| 3     | `Paused`   | no video: queueing delay over 500 ms for 2 s on base only    |

Each frame goes on its own uni stream with a send priority: IDR over
base (LTR-P frames included) over enhancement. Frame streams are
non-incremental and opened in send order, so among frames of one priority
the older one is sent whole before the next. A delta (base or enhancement)
is reset if it is not delivered within 250 ms. An IDR or LTR-P frame gets
one and a half times its size at that Viewer's estimated bitrate plus the
round trip, never less than 250 ms nor more than 1 s: a large IDR on a slow
link would otherwise always be reset and asked for again. A `VeryWeak`
Viewer gets 250 ms for these too, so a path that cannot carry the base
layer still pauses. A frame sent to a Viewer while such a longer IDR or
LTR-P frame is in flight to it waits behind that frame, so its 250 ms
count from that frame's deadline. This is the one exception to a delta's
250 ms, and it is deliberate: the deltas after the IDR refer to it, and
reset 250 ms after they were sent, while still behind it, they leave the
Viewer a gap right after the IDR, which asks for another IDR, which is
just as large: an IDR loop (`ruda-sim`, `tests/large_idr.rs`). Deadlines are
per Viewer: one slow Viewer's IDR delays nothing sent to the others. Before sending a frame to a Viewer, the Sharer
resets that Viewer's frames still in flight that it makes useless: any
enhancement frame; base frames only when the new frame is an IDR or an
LTR-P frame; an IDR only when the new frame is an IDR. These resets are
not deadline misses; rate control counts a frame that never arrived while
a newer one did as shed by a congested link, unless the path's wire rate
shows room to spare (see `Feedback`).

`Weak` returns to `Full` after the estimate holds at 1.2 × floor for 5 s.
A paused Viewer gets probe bursts and returns to base layer with a fresh IDR once probes arrive on time for 5 s.

## Loss and stall recovery

The GOP is infinite: IDRs come on subscribe, after real loss, or after a
stall, merged to at most one per 500 ms on both sides. A Viewer sees loss
only as a gap in the base sequence, never as a frame-id gap: over reliable
streams ids jump whenever the Sharer skips frames, and a `Weak` Viewer gets
no enhancement frames at all. A path change asks for nothing.

- Enhancement frame whose base frame is missing (or already passed): dropped,
  nothing asked. Nothing refers to enhancement frames.
- Frame older than the newest decoded frame (an IDR or LTR-P frame, sent
  with higher priority, overtook it): dropped, nothing asked.
- Base frame after a gap: dropped, and so is every frame after it until an
  IDR or an LTR-P frame. If the Viewer acked an LTR frame since the last
  IDR it sends `LtrRecovery { share_id, last_good_frame_id }` (newest frame
  it decoded); otherwise, or when that went unanswered for 500 ms,
  `KeyframeRequest { reason: Loss }`.
- A Viewer acks each decoded LTR-marked frame (flag 1) with
  `LtrAck { share_id, frame_id }`. The Sharer's encoder may refer to an LTR
  frame only once every Viewer currently receiving video acked it, since one
  encode serves all of them. A `Paused` Viewer gets no video and acks
  nothing, so it does not count. A Viewer leaving `Paused` gets nothing until
  an IDR encoded after it left, and counts again from that IDR on: its acks
  from before mean nothing. On `LtrRecovery` the Sharer sends an LTR-P frame
  (flag 2) that refers only to the newest such frame, or an IDR if there is
  none. An IDR voids every LTR frame and ack before it.
- A live Share on a link that is up, with the Viewer not `Paused`, that
  decodes nothing for 1 s sends one `KeyframeRequest { reason: Stall }`,
  and no other until a frame decodes again. The same 1 s without a
  decoded frame dims its tile with "Reconnecting…".
- While an IDR or LTR-P frame is in flight to a Viewer (sent, not yet
  acknowledged in `Feedback` and not past its deadline), the Sharer answers
  that Viewer's `KeyframeRequest { reason: Stall }`, and its `LtrRecovery`
  whose `last_good_frame_id` is older than that frame, with nothing new:
  the frame on its way recovers it. A `KeyframeRequest { reason: Loss }`
  can cross the `Feedback` that reports the frame arrived, so the Sharer
  holds it: if a later `Feedback` shows a base frame sent after that frame
  missing while a newer frame arrived, the frame cannot repair it and the
  Sharer sends an IDR. Otherwise the request is dropped 500 ms after it
  came, or when the frame misses its deadline.
- A still screen is not a stall. While capture has nothing new, a Sharer
  with a live, watched Share encodes its last captured frame again so that
  a base-layer frame goes out at least every 500 ms (a repeat that lands
  on the enhancement layer is followed by another a frame interval later).
  Repeats are ordinary frames, so this needs no wire change and Viewers of
  any version stay `Live`, and only a link that really drops reaches the
  1 s rule. Repeats stop as soon as a new frame is captured; a `Paused` or
  `Minimised` Share sends none.

## Hello kinds

| Index | `HelloKind` | Sent by                                                   |
| ----- | ----------- | --------------------------------------------------------- |
| 0     | `Knock`     | a joiner, with the Invite token and its `Profile`         |
| 1     | `Resume`    | a Member redialing the Room Owner within grace, no token  |
| 2     | `Mesh`      | the Member with the smaller EndpointId, to another Member |

## Reconnect and grace

Connections send a keep-alive every 2 s and are lost after 10 s idle. A lost
link is redialed with backoff 0.5, 1, 2, 4, then 5 s: the Room Owner's link by
the Member (`Resume { roster_epoch }`), a Member link by the smaller
EndpointId (`Mesh`). Within 30 s the redial needs no admission; the Room Owner
answers `Resume` with `Welcome` and its current `Roster`. After 30 s the Room
Owner drops the Member, sends a new roster, and answers a late `Resume` with
`3 DroppedAfterGrace`. A Member whose Room Owner stays away 30 s while its
mesh holds treats the Room as ended. A newer connection to the same Peer
closes the older with `9 Superseded`.

## Profile and avatar

`Knock` carries the joiner's `Profile { name }`. After the handshake each side
sends `Profile` as its first control message on every Mesh connection, and
again on every edit. Each side also sends `Profile`, then its avatar, to the
Room Owner's link once it is admitted, and the Room Owner does the same for
each Member. The avatar goes on its own uni stream (type 1): the type varint,
then one JPEG, 256x256 at most, no more than 64 KiB in all. The sender
centre-crops and resizes to 256x256, q80, with no animation or transparency.
A Peer with no avatar sends the type varint alone instead; the receiver then
drops any avatar it holds for that Peer, saved ones included. Receivers that
predate this drop it as an invalid JPEG.

A receiver applies `normalize_name` to every name (strip control, newline and
bidi characters, NFC, trim, cut to 32 grapheme clusters) and truncates rather
than rejects. It checks an avatar stream with `decode_avatar_stream` (type,
size, baseline JPEG header, dimensions) and then decodes within 256x256;
anything invalid is dropped silently. The Room Owner's roster carries names and
re-sends with a higher epoch when one changes. A `Profile` received directly
overrides the roster's name. Avatars only travel on direct links.

## Datagrams

A datagram starts with a type byte.

| Type | Datagram   |
| ---- | ---------- |
| 0    | audio      |
| 1    | `Feedback` |
| 2    | `Ping`     |
| 3    | `Pong`     |

Audio is one Opus packet per datagram: 48 kHz stereo, 10 ms, in-band FEC, 128
kbps (64 kbps for Light). After the type comes a little-endian header led by
`header_len: u8` (counting itself; `proto 1.0` writes 25): `share_id u64`,
`generation u32`, `seq u32`, `capture_ts_us u64`; the rest is the Opus packet,
at most 1174 bytes. `seq` counts up per packet and wraps. `capture_ts_us` is
the packet's first sample on the Sharer's pipeline clock, the same clock as
the video frames', so a Viewer plays audio against it and never delays video.
A Sharer sends audio to every subscribed Viewer, ahead of video on the same
connection (QUIC sends datagrams before stream data) and whatever the video's
state. Packets of an older generation are dropped.

`Feedback` goes from a Viewer to the Sharer about every 50 ms while
subscribed. After the type comes a little-endian header led by
`header_len: u8` (counting itself; `proto 1.0` writes 19): `share_id u64`,
`generation u32`, `seq u32`, `stalls u16`. Then `count u8`, `entry_len u8`
(`proto 1.0` writes 28) and `count` entries of `frame_id u64`, `bytes u32`,
`first_recv_us u64`, `last_recv_us u64` on the Viewer's clock: when the
frame's first and last bytes arrived, stamped by the transport as they
arrive. Readers skip bytes past the fields they know in the header and in
each entry. At most 42 entries, so it fits one datagram. The Sharer's
`RateController` (`ruda-media`) turns it into a delay-based estimate per
Viewer. Its delay trend uses the first byte, so a big frame's own transfer
is not read as queueing; the two times give the path's wire rate, and a
frame shed while that rate is at least 1.25 times the send rate was a
burst, not a congested link, and cuts nothing. An older Peer writes the
same time in both fields: the delay trend then uses it, and every shed
frame cuts, as before.

`Ping` and `Pong` carry little-endian `u64` microseconds on the sender's own
clock after the type byte: `Ping` is `t0`; `Pong` is `t0` echoed, `t1`, `t2`.
Every 2 s each Member sends a `Ping` to every Member it has a link to. The
answerer replies at once with a `Pong`: `t1` when the `Ping` arrived, `t2`
when the `Pong` left, both on its clock. With `t3` the asker's clock on
arrival, `offset = ((t1 - t0) + (t2 - t3)) / 2` and
`rtt = (t3 - t0) - (t2 - t1)`. The offset feeds only the diagnostics
glass-to-glass readout (a frame's `capture_ts_us` on the Sharer's clock
against the Viewer's clock when it is shown); nothing else depends on it.
Short, unknown or lost datagrams are ignored.

## Close codes

Sent as the QUIC application close code. No reason text travels.

| Code | Name                  |
| ---- | --------------------- |
| 0    | `Leave`               |
| 1    | `RoomEnded`           |
| 2    | `Removed`             |
| 3    | `DroppedAfterGrace`   |
| 4    | `ProtocolIncompatible`|
| 5    | `Declined`            |
| 6    | `RoomFull`            |
| 7    | `AdmissionTimeout`    |
| 8    | `Refused`             |
| 9    | `Superseded`          |
| 10   | `InternalError`       |

## Compatibility rules

- **Major mismatch.** The acceptor sends `Incompatible { proto, app_version }`
  and closes with `4 ProtocolIncompatible`. Both sides show
  "<name> uses Rudá X.Y · update" (`X.Y` from `ruda_proto::short_version`; the app words it per locale). The dialer's
  name comes from its `Hello`. The dialer only learns the acceptor's version.
- **Minor is additive.** A pair speaks `min(minor)` (`ruda_proto::negotiate`).
  A feature gates on a `caps` flag both sides set, never on a version number
  (`Caps::intersect`).
- **Unknown fields** after the last known field of a message are skipped.
- **Unknown message variants** are skipped, and the stream carries on. A
  malformed message is not skipped: the decoder reports it and the caller
  closes with `10 InternalError`.
- **Media headers** are read through `header_len`, so older readers ignore
  appended fields. A `header_len` below the known length is malformed.
- **Never** reuse or renumber an index, reorder header fields, or change a
  field's type. Add a message or an appended field instead.

## Receive limits

Enforced by `ruda_proto::RecvLimits`, which transports call on every incoming
item. Sizes count a whole uni stream.

| Item                         | Limit             |
| ---------------------------- | ----------------- |
| Control message body         | 16 KiB            |
| Avatar stream                | 64 KiB            |
| Video frame stream           | 4 MiB             |
| Concurrent incoming uni streams | 32             |
| Datagram                     | 1200 bytes        |

A breach drops the item. After 8 breaches on one connection (`CLOSE_AFTER_BREACHES`)
the connection closes with `10 InternalError`. An oversize or malformed control
message poisons the control decoder, and the driver closes with
`10 InternalError` at once. Unknown stream types pass the limits and are
ignored by the reader.

## Keeping the contract

- `tests/golden.rs`: golden bytes for every control message, the video
  frame (`tests/feedback.rs` holds the `Feedback` datagram's), the invite text, and the index of every message. Never edit a vector
  to make it pass.
- `tests/frozen/proto_1_0.rs`: a frozen copy of the last released minor's
  wire types. `tests/frozen_compat.rs` runs the current build against it in
  both directions, including a handshake. When a release bumps the minor,
  copy the released types to `tests/frozen/proto_1_<n>.rs` and keep the older
  copies running.
- `tests/tolerance.rs`: unknown fields and variants from a newer minor.
- `tests/hostile_input.rs`: random bytes never panic a decoder.
- `crates/ruda-proto/fuzz`: `cargo-fuzz` targets for every decoder
  (`control_frames`, `video_frame`, `invite`, `recv_limits`, `varint`, `avatar`,
  `feedback`). The
  `fuzz` workflow runs each for two minutes every night. Locally:
  `cd crates/ruda-proto && cargo +nightly fuzz run control_frames`.
- `ruda-transport/tests/iroh.rs`: a real iroh `Incompatible` refusal and the
  receive limits over a live connection.
