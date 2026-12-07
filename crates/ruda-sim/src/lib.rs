//! Deterministic simulation: N Peers in one thread, real `ruda-room`
//! state machines and `ruda-media` pipelines with fake capture and codecs
//! over `MemTransport`, virtual time and a seeded RNG.
//!
//! Scenarios run through [`check`], which prints the failing seed. Replay
//! one with `RUDA_SIM_SEED=<seed>`; widen the sweep with `RUDA_SIM_SEEDS=<n>`.

use ruda_media::{FakeBackend, MediaEngine, MediaEvent, SEND_DEADLINE};
use ruda_proto::ControlMessage;
use ruda_proto::{
    Caps, EndpointId, FrameDecoder, Invite, InviteToken, KeyframeReason, Preset, Profile, RoomId,
    Roster, ShareId, ShareState, encode_frame,
};
use ruda_room::{
    Command, JoinEvent, JoinState, Joiner, MediaCommand, OwnerConfig, OwnerEvent, OwnerRoom,
    Remote, ShareError, ShareEvent, Shares,
};
use ruda_transport::mem::{LinkConfig, MemConnection, MemEndpoint, MemNetwork};
use ruda_transport::{CloseReason, Connection, Path, Transport};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::time::Duration;

/// Index of a Peer in the simulation, in the order it was added.
pub type PeerIx = usize;

const APP_VERSION: &str = "0.1.0";
const STEP: Duration = Duration::from_millis(5);

/// Runs `scenario` once per seed and names the seed that fails.
pub fn check(name: &str, scenario: impl Fn(&mut Sim)) {
    let seeds: Vec<u64> = match std::env::var("RUDA_SIM_SEED") {
        Ok(seed) => vec![seed.parse().expect("RUDA_SIM_SEED is a u64")],
        Err(_) => {
            let n = std::env::var("RUDA_SIM_SEEDS")
                .ok()
                .and_then(|n| n.parse().ok())
                .unwrap_or(16);
            (0..n).collect()
        }
    };
    for seed in seeds {
        let mut sim = Sim::new(seed);
        if let Err(panic) = catch_unwind(AssertUnwindSafe(|| scenario(&mut sim))) {
            eprintln!(
                "ruda-sim: `{name}` failed with seed {seed}; replay with \
                 RUDA_SIM_SEED={seed} cargo test -p ruda-sim {name}"
            );
            resume_unwind(panic);
        }
    }
}

fn new_joiner(invite: Invite, profile: Profile) -> Joiner {
    Joiner::new(invite, profile, APP_VERSION.into(), Caps::empty())
}

/// Stores `link` as the connection to its Peer. A newer connection
/// supersedes an older one, which is closed without being reported.
fn replace_link(links: &mut BTreeMap<EndpointId, Link>, to: EndpointId, link: Link) {
    if let Some(mut old) = links.insert(to, link) {
        old.conn.close(ruda_proto::CloseCode::Superseded);
    }
}

/// SplitMix64: small, seedable, good enough for scheduling choices.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        std::array::from_fn(|_| self.next_u64() as u8)
    }

    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next_u64() % (hi - lo)
    }
}

enum Role {
    Owner(Box<OwnerRoom>),
    Joiner(Joiner),
}

struct Link {
    conn: MemConnection,
    decoder: FrameDecoder,
}

struct Peer {
    id: EndpointId,
    endpoint: MemEndpoint,
    role: Role,
    links: BTreeMap<EndpointId, Link>,
    /// The Invite and Profile a joiner knocks with.
    knock: Option<(Invite, Profile)>,
    /// Join requests on the Room Owner's screen.
    requests: BTreeSet<EndpointId>,
    /// Every Peer the Room Owner was ever asked about.
    asked: BTreeSet<EndpointId>,
    /// "uses Rudá X.Y · update" notices shown to the Room Owner.
    notices: Vec<String>,
    shares: Shares,
    media: MediaEngine<FakeBackend>,
    /// Roster epoch last given to `shares`.
    members_epoch: u64,
    /// Shares this Peer watches.
    watched: BTreeSet<ShareId>,
    /// Frame ids shown per watched Share, in order.
    shown: BTreeMap<ShareId, Vec<u64>>,
    /// Video frames received, by sender.
    frames_from: BTreeMap<EndpointId, u64>,
    /// Video frames handed to the transport, by Viewer.
    frames_to: BTreeMap<EndpointId, u64>,
    /// When the local Share encoded an IDR.
    keyframe_times: Vec<Duration>,
}

pub struct Sim {
    seed: u64,
    rng: Rng,
    net: MemNetwork,
    peers: Vec<Peer>,
    trace: Vec<String>,
    max_in_flight: u64,
}

impl Sim {
    pub fn new(seed: u64) -> Self {
        let mut rng = Rng(seed);
        let net = MemNetwork::new(rng.next_u64());
        Sim {
            seed,
            rng,
            net,
            peers: Vec::new(),
            trace: Vec::new(),
            max_in_flight: 0,
        }
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn now(&self) -> Duration {
        self.net.now()
    }

    /// What happened, in order: for checking that a seed replays exactly.
    pub fn trace(&self) -> &[String] {
        &self.trace
    }

    fn add_peer(&mut self, role: impl FnOnce(EndpointId, String) -> Role) -> PeerIx {
        let id = EndpointId(self.rng.bytes());
        let endpoint = self.net.endpoint(id);
        for other in &self.peers {
            let link = LinkConfig {
                delay: Duration::from_millis(self.rng.range(2, 80)),
                path: if self.rng.range(0, 4) == 0 {
                    Path::Relayed
                } else {
                    Path::Direct
                },
                ..LinkConfig::default()
            };
            self.net.set_link(id, other.id, link);
        }
        let role = role(id, endpoint.relay_url());
        self.peers.push(Peer {
            id,
            endpoint,
            role,
            links: BTreeMap::new(),
            knock: None,
            requests: BTreeSet::new(),
            asked: BTreeSet::new(),
            notices: Vec::new(),
            shares: Shares::new(id),
            media: MediaEngine::new(FakeBackend),
            members_epoch: 0,
            watched: BTreeSet::new(),
            shown: BTreeMap::new(),
            frames_from: BTreeMap::new(),
            frames_to: BTreeMap::new(),
            keyframe_times: Vec::new(),
        });
        let ix = self.peers.len() - 1;
        self.flush(ix);
        ix
    }

    /// Adds a Peer that creates a Room.
    pub fn add_owner(&mut self, name: &str) -> PeerIx {
        let room_id = RoomId(self.rng.bytes());
        let token = InviteToken(self.rng.bytes());
        self.add_peer(|id, relay_url| {
            Role::Owner(Box::new(OwnerRoom::new(OwnerConfig {
                id,
                relay_url,
                profile: Profile { name: name.into() },
                room_id,
                token,
                app_version: APP_VERSION.into(),
                caps: Caps::empty(),
            })))
        })
    }

    /// Adds a Peer that knocks with `invite` right away.
    pub fn add_joiner(&mut self, name: &str, invite: Invite) -> PeerIx {
        let profile = Profile { name: name.into() };
        let knock = (invite.clone(), profile.clone());
        let ix = self.add_peer(|_, _| Role::Joiner(new_joiner(invite, profile)));
        self.peers[ix].knock = Some(knock);
        ix
    }

    /// The joiner knocks again on a new connection, as after an app
    /// restart, while its old connection is still open.
    pub fn reknock(&mut self, joiner: PeerIx) {
        let (invite, profile) = self.peers[joiner].knock.clone().expect("peer is a joiner");
        self.peers[joiner].role = Role::Joiner(new_joiner(invite, profile));
        self.flush(joiner);
    }

    fn owner(&self, ix: PeerIx) -> &OwnerRoom {
        match &self.peers[ix].role {
            Role::Owner(room) => room,
            Role::Joiner(_) => panic!("peer {ix} is not a Room Owner"),
        }
    }

    fn ix_of(&self, id: EndpointId) -> PeerIx {
        self.peers
            .iter()
            .position(|p| p.id == id)
            .expect("known peer")
    }

    pub fn invite(&self, owner: PeerIx) -> Invite {
        self.owner(owner).invite()
    }

    /// Members of the Room, Room Owner first.
    pub fn members(&self, owner: PeerIx) -> Vec<PeerIx> {
        self.owner(owner)
            .members()
            .iter()
            .map(|m| self.ix_of(m.endpoint_id))
            .collect()
    }

    /// Join requests the Room Owner currently sees.
    pub fn requests(&self, owner: PeerIx) -> Vec<PeerIx> {
        self.peers[owner]
            .requests
            .iter()
            .map(|id| self.ix_of(*id))
            .collect()
    }

    /// Whether the Room Owner was ever asked about `peer`.
    pub fn was_asked(&self, owner: PeerIx, peer: PeerIx) -> bool {
        self.peers[owner].asked.contains(&self.peers[peer].id)
    }

    /// Incompatible-version notices the Room Owner has been shown.
    pub fn notices(&self, owner: PeerIx) -> &[String] {
        &self.peers[owner].notices
    }

    pub fn join_state(&self, joiner: PeerIx) -> &JoinState {
        match &self.peers[joiner].role {
            Role::Joiner(j) => j.state(),
            Role::Owner(_) => panic!("peer {joiner} is not a joiner"),
        }
    }

    pub fn admit(&mut self, owner: PeerIx, joiner: PeerIx) {
        let id = self.peers[joiner].id;
        self.owner_event(owner, OwnerEvent::Admit(id));
    }

    pub fn decline(&mut self, owner: PeerIx, joiner: PeerIx) {
        let id = self.peers[joiner].id;
        self.owner_event(owner, OwnerEvent::Decline(id));
    }

    /// The Peer starts a Share with the default Quality Preset.
    pub fn start_share(&mut self, peer: PeerIx) -> Result<ShareId, ShareError> {
        let share_id = ShareId(self.rng.next_u64());
        self.peers[peer]
            .shares
            .start_share(share_id, Preset::Balanced)?;
        self.flush(peer);
        Ok(share_id)
    }

    pub fn stop_share(&mut self, peer: PeerIx) {
        self.peers[peer].shares.handle(ShareEvent::Stop);
        self.flush(peer);
    }

    /// The Viewer subscribes to `share` and starts decoding it.
    pub fn watch(&mut self, viewer: PeerIx, share: ShareId) {
        let peer = &mut self.peers[viewer];
        peer.shares.handle(ShareEvent::Watch(share));
        peer.media.watch(share).expect("fake decoder");
        peer.watched.insert(share);
        self.flush(viewer);
    }

    pub fn request_keyframe(&mut self, viewer: PeerIx, share: ShareId, reason: KeyframeReason) {
        self.peers[viewer]
            .shares
            .handle(ShareEvent::RequestKeyframe {
                share_id: share,
                reason,
            });
        self.flush(viewer);
    }

    /// Other Members' Shares as this Peer knows them.
    pub fn shares_seen(&self, peer: PeerIx) -> Vec<(PeerIx, ShareState)> {
        self.peers[peer]
            .shares
            .shares()
            .into_iter()
            .map(|(id, s)| (self.ix_of(id), s))
            .collect()
    }

    /// Frame ids the Viewer has shown for `share`, in order.
    pub fn shown(&self, viewer: PeerIx, share: ShareId) -> &[u64] {
        self.peers[viewer]
            .shown
            .get(&share)
            .map_or(&[], Vec::as_slice)
    }

    /// Video frames the Peer has received from anyone.
    pub fn frames_received(&self, peer: PeerIx) -> u64 {
        self.peers[peer].frames_from.values().sum()
    }

    pub fn decode_errors(&self, peer: PeerIx) -> u64 {
        self.peers[peer].media.decode_errors()
    }

    /// When the Peer's Shares encoded an IDR.
    pub fn keyframe_times(&self, peer: PeerIx) -> &[Duration] {
        &self.peers[peer].keyframe_times
    }

    /// Longest any frame waited in any Peer's latest-wins slot.
    pub fn max_slot_wait(&self) -> Duration {
        self.peers
            .iter()
            .map(|p| p.media.max_slot_wait())
            .max()
            .unwrap_or_default()
    }

    /// Most video frames ever sent on one link and not yet received or reset.
    pub fn max_frames_in_flight(&self) -> u64 {
        self.max_in_flight
    }

    pub fn run_for(&mut self, d: Duration) {
        let end = self.now() + d;
        while self.now() < end {
            self.step();
        }
    }

    /// Steps until `cond` holds or `limit` passes; returns whether it held.
    pub fn run_until(&mut self, limit: Duration, cond: impl Fn(&Sim) -> bool) -> bool {
        let end = self.now() + limit;
        while !cond(self) {
            if self.now() >= end {
                return false;
            }
            self.step();
        }
        true
    }

    fn step(&mut self) {
        let now = self.now() + STEP;
        self.net.advance_to(now);
        for ix in 0..self.peers.len() {
            self.poll_peer(ix, now);
        }
        for ix in 0..self.peers.len() {
            self.run_media(ix, now);
        }
        self.measure_in_flight();
    }

    /// Capture, encode, send to each Viewer, and show what was decoded.
    fn run_media(&mut self, ix: PeerIx, now: Duration) {
        let peer = &mut self.peers[ix];
        let share = peer.media.share();
        let before = share.as_ref().map(|h| h.keyframes());
        peer.media.step(now).expect("fake media never fails");
        if before.is_some_and(|k| share.is_some_and(|h| h.keyframes() > k)) {
            peer.keyframe_times.push(now);
        }
        for (to, out) in peer.media.outgoing(now) {
            if let Some(link) = peer.links.get_mut(&to)
                && link
                    .conn
                    .send_frame(out.bytes, out.priority, SEND_DEADLINE)
                    .is_ok()
            {
                *peer.frames_to.entry(to).or_default() += 1;
            }
        }
        for &share in &peer.watched {
            if let Some(ruda_media::GpuFrame::Fake { frame_id, .. }) =
                peer.media.display(share).and_then(|d| d.take(now))
            {
                peer.shown.entry(share).or_default().push(frame_id);
            }
        }
        self.flush(ix);
    }

    fn measure_in_flight(&mut self) {
        for sharer in &self.peers {
            for (to, sent) in &sharer.frames_to {
                let Some(link) = sharer.links.get(to) else {
                    continue;
                };
                let viewer = &self.peers[self.ix_of(*to)];
                let received = viewer.frames_from.get(&sharer.id).copied().unwrap_or(0);
                let in_flight = sent.saturating_sub(received + link.conn.stats().resets);
                self.max_in_flight = self.max_in_flight.max(in_flight);
            }
        }
    }

    /// Gives the Room Owner's latest roster to its share tracking.
    fn sync_members(&mut self, ix: PeerIx) {
        let peer = &mut self.peers[ix];
        if let Role::Owner(room) = &peer.role {
            let roster = room.roster();
            if roster.epoch != peer.members_epoch {
                set_members(peer, &roster);
            }
        }
    }

    fn poll_peer(&mut self, ix: PeerIx, now: Duration) {
        let peer = &mut self.peers[ix];
        while let Some(conn) = peer.endpoint.accept() {
            let link = Link {
                conn,
                decoder: FrameDecoder::default(),
            };
            replace_link(&mut peer.links, link.conn.remote_id(), link);
        }
        let remotes: Vec<_> = peer.links.keys().copied().collect();
        for remote in remotes {
            let peer = &mut self.peers[ix];
            let Some(link) = peer.links.get_mut(&remote) else {
                continue;
            };
            while let Some(bytes) = link.conn.recv_control() {
                link.decoder.push(&bytes);
            }
            let frames: Vec<_> = std::iter::from_fn(|| link.conn.recv_frame()).collect();
            let relay_url = link.conn.remote_relay_url();
            let mut msgs = Vec::new();
            loop {
                match link.decoder.next_message() {
                    Ok(Some(msg)) => msgs.push(msg),
                    Ok(None) => break,
                    Err(_) => {
                        link.conn.close(ruda_proto::CloseCode::InternalError);
                        break;
                    }
                }
            }
            let closed = link.conn.close_reason();
            for msg in msgs {
                self.deliver(ix, remote, &relay_url, now, msg);
            }
            let peer = &mut self.peers[ix];
            for bytes in frames {
                *peer.frames_from.entry(remote).or_default() += 1;
                peer.media.receive(now, &bytes);
            }
            if let Some(reason) = closed {
                self.peers[ix].links.remove(&remote);
                self.disconnected(ix, remote, reason, now);
            }
        }
        if let Role::Owner(room) = &mut self.peers[ix].role {
            room.tick(now);
        }
        self.sync_members(ix);
        self.flush(ix);
    }

    fn deliver(
        &mut self,
        ix: PeerIx,
        from: EndpointId,
        relay_url: &str,
        now: Duration,
        msg: ControlMessage,
    ) {
        self.trace.push(format!("{now:?} {ix} <- {msg:?}"));
        let peer = &mut self.peers[ix];
        if let Role::Joiner(_) = peer.role
            && let ControlMessage::Admitted(ruda_proto::Admitted { roster })
            | ControlMessage::Roster(roster) = &msg
        {
            set_members(peer, roster);
        }
        peer.shares.handle(ShareEvent::Received {
            from,
            msg: msg.clone(),
        });
        match &mut self.peers[ix].role {
            Role::Owner(room) => {
                if let ControlMessage::Hello(hello) = msg {
                    let from = Remote {
                        id: from,
                        relay_url: relay_url.into(),
                    };
                    room.handle(now, OwnerEvent::Hello { from, hello });
                }
            }
            Role::Joiner(j) => j.handle(JoinEvent::Received { from, msg }),
        }
    }

    fn disconnected(&mut self, ix: PeerIx, from: EndpointId, reason: CloseReason, now: Duration) {
        self.trace
            .push(format!("{now:?} {ix} closed by {reason:?}"));
        self.peers[ix].shares.handle(ShareEvent::Disconnected(from));
        match &mut self.peers[ix].role {
            Role::Owner(room) => room.handle(now, OwnerEvent::Disconnected(from)),
            Role::Joiner(j) => {
                let code = match reason {
                    CloseReason::Closed(code) => Some(code),
                    CloseReason::Lost => None,
                };
                j.handle(JoinEvent::Closed { from, code });
            }
        }
    }

    fn owner_event(&mut self, owner: PeerIx, event: OwnerEvent) {
        let now = self.now();
        match &mut self.peers[owner].role {
            Role::Owner(room) => room.handle(now, event),
            Role::Joiner(_) => panic!("peer {owner} is not a Room Owner"),
        }
        self.flush(owner);
    }

    /// Carries out every command the Peer's state machine has queued.
    fn flush(&mut self, ix: PeerIx) {
        let now = self.now();
        loop {
            let peer = &mut self.peers[ix];
            let cmd = match &mut peer.role {
                Role::Owner(room) => room.poll_command(),
                Role::Joiner(j) => j.poll_command(),
            }
            .or_else(|| peer.shares.poll_command());
            let Some(cmd) = cmd else { return };
            self.trace.push(format!("{now:?} {ix} -> {cmd:?}"));
            match cmd {
                Command::Connect { to, relay_url } => match peer.endpoint.connect(to, &relay_url) {
                    Ok(conn) => {
                        let link = Link {
                            conn,
                            decoder: FrameDecoder::default(),
                        };
                        replace_link(&mut peer.links, to, link);
                    }
                    Err(_) => self.disconnected(ix, to, CloseReason::Lost, now),
                },
                Command::Send { to, msg } => {
                    if let Some(link) = peer.links.get_mut(&to) {
                        // A closed link drops the message, as a real one would.
                        let _ = link.conn.send_control(&encode_frame(&msg));
                    }
                }
                Command::Close { to, code } => {
                    if let Some(mut link) = peer.links.remove(&to) {
                        link.conn.close(code);
                    }
                }
                Command::AskOwner { peer: p, .. } => {
                    peer.requests.insert(p);
                    peer.asked.insert(p);
                }
                Command::DropRequest { peer: p } => {
                    peer.requests.remove(&p);
                }
                Command::NotifyIncompatible {
                    name, app_version, ..
                } => peer
                    .notices
                    .push(ruda_proto::update_notice(&name, &app_version)),
                Command::Media(cmd) => apply_media(peer, cmd),
            }
        }
    }
}

fn set_members(peer: &mut Peer, roster: &Roster) {
    peer.members_epoch = roster.epoch;
    let ids = roster.members.iter().map(|m| m.endpoint_id).collect();
    peer.shares.handle(ShareEvent::Members(ids));
}

/// Runs a Room media command, then hands media's events back to the Room.
fn apply_media(peer: &mut Peer, cmd: MediaCommand) {
    let media = &mut peer.media;
    match cmd {
        MediaCommand::StartShare { share_id, preset } => {
            // The Room already refuses a second Share.
            let _ = media.start_share(share_id, preset);
        }
        MediaCommand::StopShare { share_id } => media.stop_share(share_id),
        MediaCommand::AddViewer { share_id, viewer } => media.add_viewer(share_id, viewer),
        MediaCommand::RemoveViewer { share_id, viewer } => media.remove_viewer(share_id, viewer),
        MediaCommand::KeyframeRequest { share_id, .. } => media.keyframe_request(share_id),
    }
    while let Some(event) = peer.media.poll_event() {
        peer.shares.handle(match event {
            MediaEvent::ShareState(state) => ShareEvent::MediaState(state),
            MediaEvent::KeyframeNeeded { share_id, reason } => {
                ShareEvent::RequestKeyframe { share_id, reason }
            }
        });
    }
}
