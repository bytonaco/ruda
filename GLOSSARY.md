# Rudá

Rudá is a peer-to-peer screen sharing app for macOS and Windows. Peers connect directly, on the same network or across the internet, with no account or app backend.

## Language

### People and devices

**Peer**:
A running Rudá app on one device, reachable on the local network or across the internet.
_Avoid_: Client, node, user

**Profile**:
The display name and avatar a Peer shows to others. It is stored only on that device.
_Avoid_: Account, user

**Device Identity**:
The keypair a Peer generates once and keeps as its stable identity across sessions.
_Avoid_: User ID, account ID

**Fingerprint**:
A short row of emoji derived from a Peer's Device Identity, so people can tell that Peer apart from another one using the same Profile. Every language shows the same emoji; only their spoken names are translated.
_Avoid_: Safety number, verification code, word list

**Nickname**:
A local name this device gives a Known Peer. It is never sent to anyone, and it is shown alongside that Peer's Profile name wherever this device displays them.
_Avoid_: Alias, contact name

### Rooms

**Room**:
A named group of Peers that can share with each other. It exists only while its Room Owner is in it.
_Avoid_: Session, call, channel, lobby

**Room Owner**:
The Member who created a Room. The Room Owner admits each Peer that asks to join.
_Avoid_: Host, admin

**Member**:
A Peer that has been admitted to a Room.
_Avoid_: Participant, user

**Invite**:
A `ruda://` link, or the same text copied, that the Room Owner sends to someone through another channel so they can ask to join the Room. It is the only way to find a Room. Anyone may use it until the Room ends or the Room Owner resets it, and each use still waits for the Room Owner to admit the joiner.
_Avoid_: Link, room code, discovery, password

**Known Peer**:
A Peer this device has been in a Room with, remembered locally. A Room Owner can send a Known Peer an Invite directly in the app; joining still needs admission.
_Avoid_: Friend, contact

### Sharing

**Share**:
One Member's live stream of a single screen source, with optional audio, inside a Room. A Member has at most one Share at a time.
_Avoid_: Stream, broadcast, presentation

**Source**:
The single display or window a Share captures. A Sharer can change it without ending the Share. Audio is not part of the Source.
_Avoid_: Target, input, capture

**Sharer**:
A Member whose Share is live.
_Avoid_: Host, broadcaster, presenter

**Viewer**:
A Member watching one or more Shares. Viewers can only watch; they never control the Sharer's device.
_Avoid_: Client, guest, spectator

**Kept Frame**:
The last frame a Sharer captured for a live Share. Capture delivers frames only when the screen changes, so the Sharer encodes the Kept Frame again to answer a new Viewer or a recovery while the screen is still, and every 500 ms anyway so its Viewers see a still Share as live, not stalled. Right after a change or an IDR it is first encoded again at the frame rate, for up to a second, so the still picture sharpens; this refinement stops early once three repeats in a row are tiny (512 bytes or less). It is dropped on Change Source, resize, device loss and when the Share ends.
_Avoid_: Last frame, cached frame, still frame

**Quality Preset**:
A named level a Sharer picks for a Share (Smooth, Balanced or Light) that trades smoothness, sharpness and bandwidth. Changing any advanced setting makes the Share's preset Custom.
_Avoid_: Profile, quality mode, quality level

### Connections

**Relay**:
A third-party server, or one the user runs themselves, that forwards end-to-end encrypted traffic between two Peers when they cannot connect directly. It never sees the content it forwards.
_Avoid_: Server, proxy, TURN
