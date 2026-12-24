//! Deterministic simulation: N Peers in one thread, real `ruda-room`
//! state machines and `ruda-media` pipelines with fake capture and codecs
//! over `MemTransport`, virtual time and a seeded RNG.
//!
//! Scenarios run through [`check`], which prints the failing seed. Replay
//! one with `RUDA_SIM_SEED=<seed>`; widen the sweep with `RUDA_SIM_SEEDS=<n>` and move its first seed with
//! `RUDA_SIM_SEED_START=<seed>`.

use ruda_media::{
    CodecChoice, FakeFaults, MediaEngine, MediaEvent, ScriptedBackend, SharerHint, ViewerQueue,
};
use ruda_media::{ShareSettings, Tile};
use ruda_proto::{
    Caps, CloseCode, Codec, ControlMessage, Delivery, EndpointId, FrameDecoder, Hello, HelloKind,
    Invite, InviteToken, KeyframeReason, PROTO, Preset, Profile, RoomId, Roster, ShareId,
    ShareState, encode_frame,
};
use ruda_room::{
    Command, JoinEvent, JoinState, Joiner, MediaCommand, Member, MemberEvent, MemberStatus,
    OwnerConfig, OwnerEvent, OwnerRoom, PeerLink, Remote, ShareError, ShareEvent, Shares,
};
use ruda_transport::mem::{LinkConfig, MemConnection, MemEndpoint, MemNetwork};
use ruda_transport::{CloseReason, Connection, Path, Transport};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::time::Duration;

/// Which frames the next send to a Viewer drops before the transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lose {
    /// The next base-layer delta frame.
    Base,
    /// The next enhancement-layer frame.
    Enhancement,
    /// Every video frame, IDRs too, until [`Sim::restore_video`]; the
    /// connection itself stays up.
    All,
}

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
            // The nightly chaos job starts at a fresh seed each day.
            let start: u64 = std::env::var("RUDA_SIM_SEED_START")
                .ok()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            (start..start + n).collect()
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

fn new_joiner(invite: Invite, profile: Profile, caps: Caps) -> Joiner {
    Joiner::new(invite, profile, APP_VERSION.into(), caps)
}

/// Stores `link` as the connection to its Peer. A newer connection
/// supersedes an older one, which is closed without being reported to
/// the Room state machine.
fn replace_link(peer: &mut Peer, to: EndpointId, link: Link) {
    if let Some(mut old) = peer.links.insert(to, link) {
        old.conn.close(CloseCode::Superseded);
        peer.closes.push((to, CloseCode::Superseded));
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
    /// Knocking, then, once admitted, a Member of the mesh too.
    Joiner(Box<Joiner>, Option<Box<Member>>),
}

struct Link {
    conn: MemConnection,
    decoder: FrameDecoder,
    /// Video frames to this Peer still in flight on `conn`.
    queue: ViewerQueue,
}

impl Link {
    fn new(conn: MemConnection) -> Self {
        Link {
            conn,
            decoder: FrameDecoder::default(),
            queue: ViewerQueue::new(),
        }
    }
}

struct Peer {
    id: EndpointId,
    endpoint: MemEndpoint,
    role: Role,
    links: BTreeMap<EndpointId, Link>,
    /// The Invite and Profile a joiner knocks with.
    knock: Option<(Invite, Profile)>,
    /// Connections that ended with a close code, by remote, in order.
    closes: Vec<(EndpointId, CloseCode)>,
    /// Join requests on the Room Owner's screen.
    requests: BTreeSet<EndpointId>,
    /// Every Peer the Room Owner was ever asked about.
    asked: BTreeSet<EndpointId>,
    /// "<name> uses Rudá X.Y · update" notices shown to the Room Owner, as
    /// the name and `X.Y`.
    notices: Vec<(String, String)>,
    /// What this Peer's device can do, as its `Hello` says.
    caps: Caps,
    shares: Shares,
    media: MediaEngine<ScriptedBackend>,
    /// The codec each watched Share's decoder was made for.
    decoding: BTreeMap<ShareId, Codec>,
    /// Failures scripted into this Peer's fake capture and codecs.
    faults: FakeFaults,
    /// Frames to drop on their way to a Viewer.
    lose: BTreeMap<EndpointId, Vec<Lose>>,
    /// Recovery messages this Peer sent: `KeyframeRequest` and
    /// `LtrRecovery`, with when.
    recoveries_sent: Vec<(Duration, ControlMessage)>,
    /// Roster last given to `shares`.
    roster_seen: Vec<EndpointId>,
    /// Members with a working link, as last given to `shares`.
    members_seen: Vec<EndpointId>,
    /// Shares this Peer watches.
    watched: BTreeSet<ShareId>,
    /// Frame ids shown per watched Share, in order.
    shown: BTreeMap<ShareId, Vec<u64>>,
    /// Capture to shown, per frame shown, per watched Share.
    delays: BTreeMap<ShareId, Vec<Duration>>,
    /// Video frames received, by sender.
    frames_from: BTreeMap<EndpointId, u64>,
    /// Video frames handed to the transport, by Viewer.
    frames_to: BTreeMap<EndpointId, u64>,
    /// When the local Share encoded an IDR.
    keyframe_times: Vec<Duration>,
    /// Why the local Share ended by itself.
    share_failure: Option<String>,
    /// The Peer's own Share stopped because capture permission was taken
    /// away.
    capture_revoked: bool,
    /// The next Share this Peer starts carries audio.
    audio: bool,
    /// Playback steps with sound, per watched Share.
    sounding: BTreeMap<ShareId, u64>,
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

    fn add_peer(&mut self, caps: Caps, role: impl FnOnce(EndpointId, String) -> Role) -> PeerIx {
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
        let faults = FakeFaults::new();
        self.peers.push(Peer {
            id,
            endpoint,
            role,
            links: BTreeMap::new(),
            knock: None,
            closes: Vec::new(),
            requests: BTreeSet::new(),
            asked: BTreeSet::new(),
            notices: Vec::new(),
            caps,
            shares: Shares::with_caps(id, caps),
            media: MediaEngine::new(ScriptedBackend::new(faults.clone())),
            decoding: BTreeMap::new(),
            faults,
            lose: BTreeMap::new(),
            recoveries_sent: Vec::new(),
            roster_seen: Vec::new(),
            members_seen: Vec::new(),
            watched: BTreeSet::new(),
            shown: BTreeMap::new(),
            delays: BTreeMap::new(),
            frames_from: BTreeMap::new(),
            frames_to: BTreeMap::new(),
            keyframe_times: Vec::new(),
            share_failure: None,
            capture_revoked: false,
            audio: false,
            sounding: BTreeMap::new(),
        });
        let ix = self.peers.len() - 1;
        self.flush(ix);
        ix
    }

    /// Adds a Peer that creates a Room.
    pub fn add_owner(&mut self, name: &str) -> PeerIx {
        self.add_owner_with_caps(name, Caps::empty())
    }

    /// Adds a Room Owner whose device has `caps`.
    pub fn add_owner_with_caps(&mut self, name: &str, caps: Caps) -> PeerIx {
        let room_id = RoomId(self.rng.bytes());
        let token = InviteToken(self.rng.bytes());
        self.add_peer(caps, |id, relay_url| {
            Role::Owner(Box::new(OwnerRoom::new(OwnerConfig {
                id,
                relay_url,
                profile: Profile { name: name.into() },
                room_id,
                token,
                app_version: APP_VERSION.into(),
                caps,
            })))
        })
    }

    /// Adds a Peer that knocks with `invite` right away.
    pub fn add_joiner(&mut self, name: &str, invite: Invite) -> PeerIx {
        self.add_joiner_with_caps(name, invite, Caps::empty())
    }

    /// Adds a joiner whose device has `caps`.
    pub fn add_joiner_with_caps(&mut self, name: &str, invite: Invite, caps: Caps) -> PeerIx {
        let profile = Profile { name: name.into() };
        let knock = (invite.clone(), profile.clone());
        let ix = self.add_peer(caps, |_, _| {
            Role::Joiner(Box::new(new_joiner(invite, profile, caps)), None)
        });
        self.peers[ix].knock = Some(knock);
        ix
    }

    /// The joiner knocks again on a new connection, as after an app
    /// restart, while its old connection is still open.
    pub fn reknock(&mut self, joiner: PeerIx) {
        let (invite, profile) = self.peers[joiner].knock.clone().expect("peer is a joiner");
        let caps = self.peers[joiner].caps;
        self.peers[joiner].role = Role::Joiner(Box::new(new_joiner(invite, profile, caps)), None);
        self.flush(joiner);
    }

    fn owner(&self, ix: PeerIx) -> &OwnerRoom {
        match &self.peers[ix].role {
            Role::Owner(room) => room,
            Role::Joiner(..) => panic!("peer {ix} is not a Room Owner"),
        }
    }

    pub fn id(&self, ix: PeerIx) -> EndpointId {
        self.peers[ix].id
    }

    /// The roster as this Peer trusts it: its own as Room Owner, else the
    /// latest from the Room Owner.
    pub fn roster(&self, ix: PeerIx) -> Option<Roster> {
        match &self.peers[ix].role {
            Role::Owner(room) => Some(room.roster()),
            Role::Joiner(_, member) => member.as_ref().map(|m| m.roster().clone()),
        }
    }

    /// Whether `a` and `b` each hold a working Room link to the other.
    pub fn linked(&self, a: PeerIx, b: PeerIx) -> bool {
        self.link_up(a, b) && self.link_up(b, a)
    }

    fn link_up(&self, from: PeerIx, to: PeerIx) -> bool {
        link_up(&self.peers[from], self.peers[to].id)
    }

    /// Connections of this Peer that ended with a close code, either side's.
    pub fn closes(&self, ix: PeerIx) -> Vec<(PeerIx, CloseCode)> {
        self.peers[ix]
            .closes
            .iter()
            .map(|(id, code)| (self.ix_of(*id), *code))
            .collect()
    }

    /// Takes the link between two Peers down, or brings it back up.
    pub fn set_down(&mut self, a: PeerIx, b: PeerIx, down: bool) {
        self.net.set_down(self.peers[a].id, self.peers[b].id, down);
    }

    /// Takes every link of a Peer down, or brings them back up, as when
    /// its network drops.
    pub fn set_offline(&mut self, ix: PeerIx, offline: bool) {
        for other in 0..self.peers.len() {
            if other != ix {
                self.set_down(ix, other, offline);
            }
        }
    }

    /// A Member's standing in its Room; `None` before admission.
    pub fn member_status(&self, ix: PeerIx) -> Option<MemberStatus> {
        match &self.peers[ix].role {
            Role::Joiner(_, Some(member)) => Some(member.status()),
            _ => None,
        }
    }

    /// How a Member sees its link to another Member, Room Owner included.
    pub fn peer_link(&self, ix: PeerIx, other: PeerIx) -> Option<PeerLink> {
        match &self.peers[ix].role {
            Role::Joiner(_, Some(member)) => member.peer_link(self.peers[other].id),
            _ => None,
        }
    }

    /// Members the Room Owner keeps through their grace.
    pub fn reconnecting(&self, owner: PeerIx) -> Vec<PeerIx> {
        self.owner(owner)
            .reconnecting()
            .into_iter()
            .map(|id| self.ix_of(id))
            .collect()
    }

    /// What the Viewer's tile for a watched Share shows.
    pub fn tile(&self, viewer: PeerIx, share: ShareId) -> Option<Tile> {
        self.peers[viewer].media.tile(share, self.now())
    }

    /// A Member out of its Room after grace knocks again with its stored
    /// Invite.
    pub fn rejoin(&mut self, ix: PeerIx) {
        assert_eq!(
            self.member_status(ix),
            Some(MemberStatus::Disconnected),
            "Rejoin is offered once disconnected"
        );
        self.reknock(ix);
    }

    /// `from` opens a new connection to `to` and sends a mesh Hello with
    /// its latest roster epoch, as after a redial.
    pub fn dial_mesh(&mut self, from: PeerIx, to: PeerIx) {
        let to_id = self.peers[to].id;
        let relay_url = self.peers[to].endpoint.relay_url();
        let epoch = self.roster(from).map_or(0, |r| r.epoch);
        let peer = &mut self.peers[from];
        let room_id = peer.knock.as_ref().expect("peer is a joiner").0.room_id;
        let conn = peer
            .endpoint
            .connect(to_id, &relay_url)
            .expect("mem connect");
        let mut link = Link::new(conn);
        let hello = ControlMessage::Hello(Hello {
            proto: PROTO,
            app_version: APP_VERSION.into(),
            caps: peer.caps,
            room_id,
            kind: HelloKind::Mesh {
                roster_epoch: epoch,
            },
        });
        let _ = link.conn.send_control(&encode_frame(&hello));
        replace_link(peer, to_id, link);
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
    pub fn notices(&self, owner: PeerIx) -> &[(String, String)] {
        &self.peers[owner].notices
    }

    pub fn join_state(&self, joiner: PeerIx) -> &JoinState {
        match &self.peers[joiner].role {
            Role::Joiner(j, _) => j.state(),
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

    /// The Room Owner ends the Room.
    pub fn end_room(&mut self, owner: PeerIx) {
        self.owner_event(owner, OwnerEvent::EndRoom);
    }

    /// The Room Owner removes a Member.
    pub fn remove(&mut self, owner: PeerIx, member: PeerIx) {
        let id = self.peers[member].id;
        self.owner_event(owner, OwnerEvent::Remove(id));
    }

    /// The Room Owner resets the Invite.
    pub fn reset_invite(&mut self, owner: PeerIx) {
        let token = InviteToken(self.rng.bytes());
        self.owner_event(owner, OwnerEvent::ResetInvite(token));
    }

    /// An admitted Member leaves the Room.
    pub fn leave(&mut self, ix: PeerIx) {
        match &mut self.peers[ix].role {
            Role::Joiner(_, Some(member)) => member.handle(MemberEvent::Leave),
            _ => panic!("peer {ix} is not a Member"),
        }
        self.flush(ix);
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

    /// Whether the Peer's next Share carries audio.
    pub fn set_share_audio(&mut self, peer: PeerIx, on: bool) {
        self.peers[peer].audio = on;
    }

    /// Playback steps (5 ms) of `viewer` with sound, over every Share it
    /// watches.
    pub fn audio_steps(&self, viewer: PeerIx, share: ShareId) -> u64 {
        self.peers[viewer]
            .sounding
            .get(&share)
            .copied()
            .unwrap_or(0)
    }

    /// Jitter-buffer counters of a Share `viewer` hears.
    pub fn audio_stats(&self, viewer: PeerIx, share: ShareId) -> Option<ruda_media::JitterStats> {
        self.peers[viewer].media.audio_stats(share)
    }

    /// The Sharer applies `preset` to its live Share.
    pub fn apply_preset(&mut self, peer: PeerIx, preset: Preset) {
        let p = &mut self.peers[peer];
        if let Some(handle) = p.media.share() {
            let state = handle.state();
            let mut settings = ShareSettings::from_preset(preset);
            settings.audio = p.audio;
            p.media
                .apply_settings(state.share_id, &settings, state.codec)
                .expect("fake capture");
        }
        media_events(p);
        self.flush(peer);
    }

    /// The Peer changes what its live Share captures, without ending it.
    pub fn change_source(&mut self, peer: PeerIx, source: ruda_media::Source) {
        let p = &mut self.peers[peer];
        if let Some(handle) = p.media.share() {
            let share_id = handle.state().share_id;
            p.media
                .change_source(share_id, &source)
                .expect("fake capture");
        }
        media_events(p);
        self.flush(peer);
    }

    /// Scripts the Source of the Peer's live Share: closed, minimised or
    /// restored.
    pub fn set_source_status(&mut self, peer: PeerIx, status: ruda_media::SourceStatus) {
        if let Some(capture) = self.peers[peer].media.capture_mut() {
            capture.set_status(status);
        }
    }

    /// Scripts the screen of the Peer's Source going still, or moving
    /// again: a still screen captures nothing.
    pub fn set_source_still(&mut self, peer: PeerIx, still: bool) {
        if let Some(capture) = self.peers[peer].media.capture_mut() {
            capture.set_still(still);
        }
    }

    /// Scripts the Peer's Source showing a picture too detailed for the
    /// bitrate: refining it never makes its frames tiny.
    pub fn set_source_dense(&mut self, peer: PeerIx, dense: bool) {
        self.peers[peer].faults.set_dense(dense);
    }

    /// Scripts the Peer's Source being resized to `size`.
    pub fn resize_source(&mut self, peer: PeerIx, size: (u32, u32)) {
        if let Some(capture) = self.peers[peer].media.capture_mut() {
            capture.set_native_size(size);
        }
    }

    /// What `sharer`'s Share captures, as `peer` was told.
    pub fn source_seen(&self, peer: PeerIx, sharer: PeerIx) -> Option<ruda_proto::ShareSource> {
        self.peers[peer]
            .shares
            .source_of(self.peers[sharer].id)
            .cloned()
    }

    /// The Peer starts a Share asking for `codec`; the Room decides.
    pub fn start_share_codec(&mut self, peer: PeerIx, codec: Codec) -> Result<ShareId, ShareError> {
        let share_id = ShareId(self.rng.next_u64());
        self.peers[peer]
            .shares
            .start_share_codec(share_id, Preset::Balanced, codec)?;
        self.flush(peer);
        Ok(share_id)
    }

    /// Members keeping HEVC from the Peer's Share, as it sees them.
    pub fn hevc_blockers(&self, peer: PeerIx) -> Vec<EndpointId> {
        self.peers[peer].shares.hevc_blockers()
    }

    /// From now on this Peer's HEVC decoders fail, though its `Hello` said
    /// it can decode HEVC.
    pub fn break_hevc_decode(&mut self, peer: PeerIx) {
        self.peers[peer].media.backend_mut().broken_hevc_decode = true;
    }

    pub fn stop_share(&mut self, peer: PeerIx) {
        self.peers[peer].shares.handle(ShareEvent::Stop);
        self.flush(peer);
    }

    /// The Viewer subscribes to `share` and starts decoding it.
    pub fn watch(&mut self, viewer: PeerIx, share: ShareId) {
        let peer = &mut self.peers[viewer];
        peer.shares.handle(ShareEvent::Watch(share));
        let codec = peer
            .shares
            .shares()
            .iter()
            .find(|(_, s)| s.share_id == share)
            .map_or(Codec::H264, |(_, s)| s.codec);
        peer.media.watch_codec(share, codec).expect("fake decoder");
        peer.decoding.insert(share, codec);
        peer.watched.insert(share);
        self.flush(viewer);
    }

    /// Whether the Peer's next Share has an encoder with LTR and acks.
    pub fn set_ltr(&mut self, peer: PeerIx, on: bool) {
        self.peers[peer].media.backend_mut().ltr = on;
    }

    /// Whether the Peer's next Share has an encoder under a max QP, whose
    /// IDRs are far larger.
    pub fn set_max_qp(&mut self, peer: PeerIx, qp: Option<u8>) {
        self.peers[peer].media.backend_mut().max_qp = qp;
    }

    /// Drops the next frame of that kind from `sharer` to `viewer`, as if
    /// the transport lost it.
    pub fn lose_next(&mut self, sharer: PeerIx, viewer: PeerIx, what: Lose) {
        let to = self.peers[viewer].id;
        self.peers[sharer].lose.entry(to).or_default().push(what);
    }

    /// Delivers video from `sharer` to `viewer` again after
    /// [`Lose::All`].
    pub fn restore_video(&mut self, sharer: PeerIx, viewer: PeerIx) {
        let to = self.peers[viewer].id;
        if let Some(queue) = self.peers[sharer].lose.get_mut(&to) {
            queue.retain(|l| *l != Lose::All);
        }
    }

    /// `KeyframeRequest` and `LtrRecovery` messages the Peer sent, with
    /// when.
    pub fn recoveries_sent(&self, peer: PeerIx) -> &[(Duration, ControlMessage)] {
        &self.peers[peer].recoveries_sent
    }

    /// LTR-P frames the Peer's Share encoded.
    pub fn ltr_recoveries(&self, sharer: PeerIx) -> u64 {
        self.peers[sharer]
            .media
            .share()
            .map_or(0, |h| h.ltr_recoveries())
    }

    /// Kept frames the Peer's Share encoded again, capture having nothing
    /// new.
    pub fn repeats(&self, sharer: PeerIx) -> u64 {
        self.peers[sharer].media.share().map_or(0, |h| h.repeats())
    }

    /// Kept frames the Peer's Share encoded again only because its screen
    /// was still.
    pub fn idle_repeats(&self, sharer: PeerIx) -> u64 {
        self.peers[sharer]
            .media
            .share()
            .map_or(0, |h| h.idle_repeats())
    }

    /// Kept frames the Peer's Share encoded again to sharpen a settled
    /// picture.
    pub fn refines(&self, sharer: PeerIx) -> u64 {
        self.peers[sharer].media.share().map_or(0, |h| h.refines())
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

    /// Capture-to-shown delay of each frame the Viewer has shown for
    /// `share`, in order.
    pub fn frame_delays(&self, viewer: PeerIx, share: ShareId) -> &[Duration] {
        self.peers[viewer]
            .delays
            .get(&share)
            .map_or(&[], Vec::as_slice)
    }

    /// Frames reset because they missed their deadline, and frames reset
    /// because a newer one replaced them, on the link from `sharer` to
    /// `viewer`.
    pub fn resets(&self, sharer: PeerIx, viewer: PeerIx) -> (u64, u64) {
        let to = self.peers[viewer].id;
        self.peers[sharer].links.get(&to).map_or((0, 0), |l| {
            let stats = l.conn.stats();
            (stats.resets, stats.superseded)
        })
    }

    /// Video frames the Peer has received from anyone.
    pub fn frames_received(&self, peer: PeerIx) -> u64 {
        self.peers[peer].frames_from.values().sum()
    }

    /// The Peer's next `n` encodes fail.
    pub fn fail_encodes(&mut self, peer: PeerIx, n: u32) {
        self.peers[peer].faults.fail_encodes(n);
    }

    /// The Peer's IDRs from now on are `n` average frames' worth at the
    /// bitrate, as a complex picture makes them.
    pub fn set_keyframe_frames(&mut self, peer: PeerIx, n: u32) {
        self.peers[peer].faults.set_keyframe_frames(n);
    }

    /// The Peer's next `n` captured frames are rejected by capture pacing.
    pub fn reject_captures(&mut self, peer: PeerIx, n: u32) {
        self.peers[peer].faults.reject_captures(n);
    }

    /// The Peer's next `n` captured frames are lost for want of a texture.
    pub fn lose_captures(&mut self, peer: PeerIx, n: u32) {
        self.peers[peer].faults.lose_captures(n);
    }

    /// One frame in every `n` the Peer encodes is complex and big; the
    /// others shrink so the bitrate holds.
    pub fn complex_every(&mut self, peer: PeerIx, n: u32) {
        self.peers[peer].faults.complex_every(n);
    }

    /// The Peer's next `n` encodes drop their frame.
    pub fn drop_encodes(&mut self, peer: PeerIx, n: u32) {
        self.peers[peer].faults.drop_encodes(n);
    }

    /// Frames capture pacing rejected on the Peer so far.
    pub fn captures_rejected(&self, peer: PeerIx) -> u32 {
        self.peers[peer].faults.captures_rejected()
    }

    /// Frames lost for want of a texture on the Peer so far.
    pub fn captures_lost(&self, peer: PeerIx) -> u32 {
        self.peers[peer].faults.captures_lost()
    }

    /// Encodes dropped on the Peer so far.
    pub fn encodes_dropped(&self, peer: PeerIx) -> u32 {
        self.peers[peer].faults.encodes_dropped()
    }

    /// The Peer's next `n` encoder reconfigures fail.
    pub fn fail_reconfigures(&mut self, peer: PeerIx, n: u32) {
        self.peers[peer].faults.fail_reconfigures(n);
    }

    /// The Peer's next `n` decodes fail.
    pub fn fail_decodes(&mut self, peer: PeerIx, n: u32) {
        self.peers[peer].faults.fail_decodes(n);
    }

    /// The Peer's audio loopback fails: its Share loses audio, video goes on.
    pub fn fail_audio(&mut self, peer: PeerIx) {
        self.peers[peer].faults.fail_audio();
    }

    /// The Peer's graphics device is lost; everything made on it fails
    /// until recreated.
    pub fn lose_device(&mut self, peer: PeerIx) {
        self.peers[peer].faults.lose_device();
    }

    /// The user takes away the Peer's screen capture permission: its
    /// capture fails from the next frame on.
    pub fn revoke_capture(&mut self, peer: PeerIx) {
        self.peers[peer].faults.revoke_capture();
    }

    /// The Peer's own Share stopped because capture permission was taken
    /// away: "Screen recording permission removed · Open Settings".
    pub fn capture_revoked(&self, peer: PeerIx) -> bool {
        self.peers[peer].capture_revoked
    }

    /// The Peer's own Share is running.
    pub fn sharing(&self, peer: PeerIx) -> bool {
        self.peers[peer].media.share().is_some()
    }

    /// Why the Peer's own Share stopped by itself, if it did.
    pub fn share_failure(&self, peer: PeerIx) -> Option<&str> {
        self.peers[peer].share_failure.as_deref()
    }

    /// The Viewer's decode of `share` gave out: "Can't play this Share".
    pub fn decode_failed(&self, viewer: PeerIx, share: ShareId) -> bool {
        self.peers[viewer].media.decode_failed(share)
    }

    /// The Viewer's Retry on a failed tile.
    pub fn retry_watch(&mut self, viewer: PeerIx, share: ShareId) {
        let peer = &mut self.peers[viewer];
        let _ = peer.media.retry(share);
        media_events(peer);
    }

    pub fn decode_errors(&self, peer: PeerIx) -> u64 {
        self.peers[peer].media.decode_errors()
    }

    /// When the Peer's Shares encoded an IDR.
    pub fn keyframe_times(&self, peer: PeerIx) -> &[Duration] {
        &self.peers[peer].keyframe_times
    }

    /// Changes the link between `a` and `b` for traffic sent from now on,
    /// e.g. to cap its bandwidth or move it to another path.
    pub fn set_link(&mut self, a: PeerIx, b: PeerIx, link: LinkConfig) {
        self.net.set_link(self.peers[a].id, self.peers[b].id, link);
    }

    /// The link between `a` and `b` as it is now.
    pub fn link(&self, a: PeerIx, b: PeerIx) -> LinkConfig {
        self.net.link(self.peers[a].id, self.peers[b].id)
    }

    /// The encoder bitrate of the Peer's Share, if it is sharing.
    pub fn bitrate(&self, sharer: PeerIx) -> Option<u32> {
        self.peers[sharer].media.share().map(|h| h.bitrate())
    }

    /// The Sharer's delay-based estimate of its path to `viewer`.
    pub fn rate_estimate(&self, sharer: PeerIx, viewer: PeerIx) -> Option<u32> {
        let viewer = self.peers[viewer].id;
        self.peers[sharer]
            .media
            .rate()
            .and_then(|r| r.estimate(viewer))
    }

    /// What `viewer`'s path to `sharer` gets, as the Sharer's layer policy
    /// decided it.
    pub fn delivery_sent(&self, sharer: PeerIx, viewer: PeerIx) -> Option<Delivery> {
        let viewer = self.peers[viewer].id;
        self.peers[sharer]
            .media
            .layers()
            .and_then(|l| l.delivery(viewer))
    }

    /// What the Viewer was told its path to a watched Share gets.
    pub fn delivery(&self, viewer: PeerIx, share: ShareId) -> Delivery {
        self.peers[viewer].shares.delivery(share)
    }

    /// The Sharer's current advice.
    pub fn sharer_hint(&self, sharer: PeerIx) -> SharerHint {
        self.peers[sharer].media.hint()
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
        // A Share whose codec gave out ended itself; media tells the Room.
        let _ = peer.media.step(now);
        if before.is_some_and(|k| share.is_some_and(|h| h.keyframes() > k)) {
            peer.keyframe_times.push(now);
        }
        // Audio goes first, ahead of video.
        for (to, bytes) in peer.media.outgoing_audio() {
            if let Some(link) = peer.links.get_mut(&to) {
                let _ = link.conn.send_datagram(bytes);
            }
        }
        for (to, out) in peer.media.outgoing(now) {
            if lost(&mut peer.lose, to, &out.bytes) {
                continue;
            }
            if let Some(link) = peer.links.get_mut(&to)
                && link.queue.send(now, out, &mut link.conn).is_ok()
            {
                *peer.frames_to.entry(to).or_default() += 1;
            }
        }
        for (to, link) in &peer.links {
            peer.media.link_stats(now, *to, link.conn.stats());
        }
        for &share in &peer.watched {
            let expect = peer.shares.expects_frames(share);
            peer.media.expect_frames(share, expect, now);
        }
        peer.media.tick(now);
        media_events(peer);
        let sharers: BTreeMap<ShareId, EndpointId> = peer
            .shares
            .shares()
            .into_iter()
            .map(|(sharer, state)| (state.share_id, sharer))
            .collect();
        for (share, bytes) in peer.media.poll_feedback(now) {
            if let Some(link) = sharers.get(&share).and_then(|s| peer.links.get_mut(s)) {
                let _ = link.conn.send_datagram(bytes);
            }
        }
        // The Viewer plays one step of audio.
        if !peer.watched.is_empty() {
            let mut out = vec![0.0; 480 * 2 * STEP.as_millis() as usize / 10];
            peer.media.pull_audio(now, &mut out);
            if out.iter().any(|s| s.abs() > 0.01) {
                for share in &peer.watched {
                    *peer.sounding.entry(*share).or_default() += 1;
                }
            }
        }
        // A Share that changed codec gets a decoder of its new one.
        for (_, state) in peer.shares.shares() {
            if peer
                .decoding
                .get(&state.share_id)
                .is_some_and(|c| *c != state.codec)
            {
                peer.decoding.insert(state.share_id, state.codec);
                let _ = peer.media.retarget(state.share_id, state.codec);
            }
        }
        for &share in &peer.watched {
            if let Some(ruda_media::GpuFrame::Fake {
                frame_id,
                capture_ts_us,
                ..
            }) = peer.media.display(share).and_then(|d| d.take(now))
            {
                peer.shown.entry(share).or_default().push(frame_id);
                let delay = now.saturating_sub(Duration::from_micros(capture_ts_us));
                peer.delays.entry(share).or_default().push(delay);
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
                let stats = link.conn.stats();
                let in_flight = sent.saturating_sub(received + stats.resets + stats.superseded);
                self.max_in_flight = self.max_in_flight.max(in_flight);
            }
        }
    }

    /// Gives the trusted roster, and which of its links work, to the
    /// Peer's share tracking.
    fn sync_members(&mut self, ix: PeerIx) {
        let roster: Vec<_> = self
            .roster(ix)
            .map(|r| r.members.iter().map(|m| m.endpoint_id).collect())
            .unwrap_or_default();
        let peer = &mut self.peers[ix];
        if roster != peer.roster_seen {
            peer.roster_seen = roster.clone();
            peer.shares.handle(ShareEvent::Members(roster));
        }
        let linked: Vec<_> = peer
            .links
            .keys()
            .copied()
            .filter(|id| link_up(peer, *id))
            .collect();
        if linked != peer.members_seen {
            let old = std::mem::replace(&mut peer.members_seen, linked.clone());
            for id in old.iter().filter(|id| !linked.contains(id)) {
                peer.shares.handle(ShareEvent::LinkDown(*id));
            }
            for id in linked.iter().filter(|id| !old.contains(id)) {
                peer.shares.handle(ShareEvent::LinkUp(*id));
            }
        }
    }

    fn poll_peer(&mut self, ix: PeerIx, now: Duration) {
        let peer = &mut self.peers[ix];
        while let Some(conn) = peer.endpoint.accept() {
            let link = Link::new(conn);
            replace_link(peer, link.conn.remote_id(), link);
        }
        if let Role::Joiner(_, Some(member)) = &mut peer.role {
            member.tick(now);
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
            let frames: Vec<_> = std::iter::from_fn(|| link.conn.recv_frame_timed()).collect();
            let datagrams: Vec<_> = std::iter::from_fn(|| link.conn.recv_datagram()).collect();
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
            for frame in frames {
                *peer.frames_from.entry(remote).or_default() += 1;
                peer.media.receive_frame(now, &frame);
            }
            for bytes in datagrams {
                peer.media.receive_datagram(now, remote, &bytes);
            }
            if let Some(reason) = closed {
                self.peers[ix].links.remove(&remote);
                self.disconnected(ix, remote, reason, now);
            }
        }
        match &mut self.peers[ix].role {
            Role::Owner(room) => room.tick(now),
            Role::Joiner(_, Some(member)) => member.tick(now),
            Role::Joiner(_, None) => {}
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
        match &msg {
            ControlMessage::Hello(h) => peer.shares.handle(ShareEvent::Caps { from, caps: h.caps }),
            ControlMessage::Welcome(w) => {
                peer.shares.handle(ShareEvent::Caps { from, caps: w.caps })
            }
            _ => {}
        }
        peer.shares.handle(ShareEvent::Received {
            from,
            msg: msg.clone(),
        });
        let id = peer.id;
        match &mut peer.role {
            Role::Owner(room) => {
                if let ControlMessage::Hello(hello) = msg {
                    let from = Remote {
                        id: from,
                        relay_url: relay_url.into(),
                    };
                    room.handle(now, OwnerEvent::Hello { from, hello });
                }
            }
            Role::Joiner(_, Some(member)) => member.handle(MemberEvent::Received { from, msg }),
            Role::Joiner(j, member) => {
                j.handle(JoinEvent::Received { from, msg });
                *member = j.take_member(id).map(Box::new);
            }
        }
        self.sync_members(ix);
    }

    fn disconnected(&mut self, ix: PeerIx, from: EndpointId, reason: CloseReason, now: Duration) {
        self.trace
            .push(format!("{now:?} {ix} closed by {reason:?}"));
        if let CloseReason::Closed(code) = reason {
            self.peers[ix].closes.push((from, code));
        }
        match &mut self.peers[ix].role {
            Role::Owner(room) => room.handle(
                now,
                match reason {
                    CloseReason::Closed(CloseCode::Leave) => OwnerEvent::Left(from),
                    _ => OwnerEvent::Disconnected(from),
                },
            ),
            Role::Joiner(j, member) => {
                if let Some(member) = member {
                    member.handle(match reason {
                        CloseReason::Closed(code) => MemberEvent::ClosedWith { from, code },
                        CloseReason::Lost => MemberEvent::Closed { from },
                    });
                }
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
            Role::Joiner(..) => panic!("peer {owner} is not a Room Owner"),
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
                Role::Joiner(j, member) => j
                    .poll_command()
                    .or_else(|| member.as_mut().and_then(|m| m.poll_command())),
            }
            .or_else(|| peer.shares.poll_command());
            let Some(cmd) = cmd else { return };
            self.trace.push(format!("{now:?} {ix} -> {cmd:?}"));
            match cmd {
                Command::Connect { to, relay_url } => match peer.endpoint.connect(to, &relay_url) {
                    Ok(conn) => {
                        let link = Link::new(conn);
                        replace_link(peer, to, link);
                    }
                    Err(_) => self.disconnected(ix, to, CloseReason::Lost, now),
                },
                Command::Send { to, msg } => {
                    if matches!(
                        msg,
                        ControlMessage::KeyframeRequest { .. } | ControlMessage::LtrRecovery { .. }
                    ) {
                        peer.recoveries_sent.push((now, msg.clone()));
                    }
                    if let Some(link) = peer.links.get_mut(&to) {
                        // A closed link drops the message, as a real one would.
                        let _ = link.conn.send_control(&encode_frame(&msg));
                    }
                }
                Command::Close { to, code } => {
                    if let Some(mut link) = peer.links.remove(&to) {
                        link.conn.close(code);
                        peer.closes.push((to, code));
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
                    .push((name, ruda_proto::short_version(&app_version))),
                // Avatars are the driver's: the simulation has no images.
                Command::SendAvatar { .. } => {}
                Command::Media(cmd) => apply_media(peer, cmd, now),
            }
        }
    }
}

/// Whether `peer` holds an open link to `to` that its Room state trusts:
/// the Room Owner's link to a Member, or a Member's to the Room Owner or a
/// mesh peer.
fn link_up(peer: &Peer, to: EndpointId) -> bool {
    let open = peer
        .links
        .get(&to)
        .is_some_and(|l| l.conn.close_reason().is_none());
    open && match &peer.role {
        Role::Owner(room) => room.members().iter().any(|m| m.endpoint_id == to),
        Role::Joiner(_, Some(member)) => member.peer_link(to) == Some(PeerLink::Connected),
        Role::Joiner(_, None) => false,
    }
}

/// Whether to drop this frame to `to`, by the queued losses.
fn lost(lose: &mut BTreeMap<EndpointId, Vec<Lose>>, to: EndpointId, bytes: &[u8]) -> bool {
    let Some(queue) = lose.get_mut(&to) else {
        return false;
    };
    let Ok((h, _)) = ruda_proto::decode_video_frame(bytes) else {
        return false;
    };
    if queue.contains(&Lose::All) {
        return true;
    }
    if h.is_keyframe() || h.is_probe() {
        return false;
    }
    let kind = if h.layer == 0 {
        Lose::Base
    } else {
        Lose::Enhancement
    };
    match queue.iter().position(|l| *l == kind) {
        Some(i) => {
            queue.remove(i);
            true
        }
        None => false,
    }
}

/// Runs a Room media command, then hands media's events back to the Room.
fn apply_media(peer: &mut Peer, cmd: MediaCommand, now: Duration) {
    let media = &mut peer.media;
    match cmd {
        MediaCommand::StartShare {
            share_id,
            preset,
            codec,
        } => {
            // The Room already refuses a second Share.
            let mut settings = ShareSettings::from_preset(preset);
            settings.audio = peer.audio;
            settings.codec = if codec == Codec::Hevc {
                CodecChoice::Hevc
            } else {
                CodecChoice::Auto
            };
            let _ = media.start_share_with(share_id, &settings);
        }
        MediaCommand::SwitchCodec { share_id, codec } => {
            let _ = media.switch_codec(share_id, codec);
        }
        MediaCommand::ApplyShare { share_id, codec } => {
            if let Some(mut settings) = media.settings().copied() {
                settings.codec = if codec == Codec::Hevc {
                    CodecChoice::Hevc
                } else {
                    CodecChoice::Auto
                };
                let _ = media.apply_settings(share_id, &settings, codec);
            }
        }
        MediaCommand::StopShare { share_id } => media.stop_share(share_id),
        MediaCommand::AddViewer { share_id, viewer } => media.add_viewer(share_id, viewer),
        MediaCommand::RemoveViewer { share_id, viewer } => media.remove_viewer(share_id, viewer),
        MediaCommand::KeyframeRequest {
            share_id,
            viewer,
            reason,
        } => media.keyframe_request(share_id, viewer, reason, now),
        MediaCommand::Stalled { share_id } => media.stalled(share_id, now),
        MediaCommand::LtrRecovery {
            share_id,
            viewer,
            last_good_frame_id,
        } => media.ltr_recovery(share_id, viewer, last_good_frame_id, now),
        MediaCommand::LtrAck {
            share_id,
            viewer,
            frame_id,
        } => media.ltr_ack(share_id, viewer, frame_id),
    }
    media_events(peer);
}

/// Hands media's events to the Room's Shares; Sharer hints stay with the
/// Peer, as the app shows them.
fn media_events(peer: &mut Peer) {
    while let Some(event) = peer.media.poll_event() {
        peer.shares.handle(match event {
            MediaEvent::ShareState(state) => ShareEvent::MediaState(state),
            MediaEvent::ShareSource {
                share_id,
                generation,
                source,
            } => ShareEvent::MediaSource(ruda_media::share_source(share_id, generation, &source)),
            MediaEvent::KeyframeNeeded { share_id, reason } => {
                ShareEvent::RequestKeyframe { share_id, reason }
            }
            MediaEvent::Delivery {
                share_id,
                viewer,
                delivery,
            } => ShareEvent::Delivery {
                share_id,
                viewer,
                delivery,
            },
            MediaEvent::LtrRecovery {
                share_id,
                last_good_frame_id,
            } => ShareEvent::LtrRecovery {
                share_id,
                last_good_frame_id,
            },
            MediaEvent::LtrAck { share_id, frame_id } => ShareEvent::LtrAck { share_id, frame_id },
            MediaEvent::DecodeFailed { .. } => ShareEvent::DecodeFailed,
            MediaEvent::SharerHint(_) | MediaEvent::AudioStopped { .. } => continue,
            MediaEvent::ShareFailed { reason, .. } => {
                peer.share_failure = Some(reason);
                continue;
            }
            MediaEvent::CaptureRevoked { .. } => {
                peer.capture_revoked = true;
                continue;
            }
        });
    }
}
