//! The Room driver: runs the sans-IO Room state machine over a transport.
//!
//! Synchronous and clock-free like the layers below it; the caller polls it
//! with the time since its origin. [`run`] is the tokio loop around it.

use crate::avatar;
use crate::diagnostics::ClockSync;
use crate::peers::{KnownPeers, display_name, system_today};
use crate::state::{
    HevcView, Intent, InviteOfferView, InviteState, JoinOutcome, JoinRequest, Joining,
    KnownPeerView, MemberLink, PeerDiag, Phase, RoomView, ShareProblem, ShareView, Snapshot,
    SourceView, UpdateNotice,
};
use ruda_media::{
    Backend, GpuFrame, MediaEngine, MediaEvent, NoMedia, SEND_DEADLINE, ShareSettings, Slot,
    Source, SourceKind,
};
use ruda_proto::{
    Caps, CloseCode, Codec, Compat, ControlMessage, Datagram, EndpointId, FrameDecoder, Hello,
    HelloKind, Incompatible, Invite, InviteToken, PROTO, Profile, RoomId, STREAM_AVATAR, ShareId,
    ShareState, ShareStatus, Welcome, decode_datagram, encode_avatar_clear, encode_avatar_stream,
    encode_frame, encode_ping, encode_pong, is_avatar_clear, negotiate, normalize_name,
    normalize_source_name,
};
use ruda_room::{
    ADMISSION_TIMEOUT, Command, JoinEnd, JoinEvent, JoinState, Joiner, MediaCommand, Member,
    MemberEvent, MemberStatus, OwnerConfig, OwnerEvent, OwnerRoom, PeerLink, Remote, ShareEvent,
    Shares,
};
use ruda_transport::{CloseReason, Connection, Priority, Transport};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

/// Supplies fresh random bytes for Room ids and Invite tokens.
pub type Entropy = Box<dyn FnMut() -> [u8; 16] + Send>;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long an avatar may take to reach a Peer before it is given up on.
const AVATAR_DEADLINE: Duration = Duration::from_secs(20);

/// How long a new connection may stay silent before it is dropped.
const FIRST_MESSAGE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long an Invite offer waits for its ack, and an acked offer for its
/// dialer to close.
const OFFER_TIMEOUT: Duration = Duration::from_secs(15);

/// An Invite offer this Peer sent and has not seen acked yet.
struct OutgoingOffer<C> {
    conn: C,
    dec: FrameDecoder,
    deadline: Duration,
}
/// How long a joiner may dial before it gives up: "Can't reach this Room".
/// The transport falls back to address lookup within this time.
pub const JOIN_DIAL_TIMEOUT: Duration = Duration::from_secs(15);

/// How often each linked Peer is sent a Ping.
pub const PING_EVERY: Duration = Duration::from_secs(2);

enum Role {
    Idle,
    Owner(Box<OwnerRoom>),
    Joiner {
        joiner: Box<Joiner>,
        /// Keeps the mesh once admitted.
        member: Option<Box<Member>>,
        owner: EndpointId,
        invite: String,
        deadline: Option<Duration>,
        /// When the first knock went out.
        started: Duration,
    },
    Ended(JoinOutcome),
}

/// The Room's Shares as this Peer runs them: the sans-IO [`Shares`] state
/// and the media engine it commands.
struct Media<B: Backend> {
    engine: MediaEngine<B>,
    /// Exists while in a Room.
    shares: Option<Shares>,
    /// Members last given to `shares`.
    members: Vec<EndpointId>,
    /// Members with a working link, as last given to `shares`.
    linked: Vec<EndpointId>,
    /// Time of the latest poll.
    now: Duration,
    /// Shares the engine decodes.
    watched: BTreeSet<ShareId>,
    error: Option<ShareProblem>,
    /// The local Share's audio stopped: the "Audio stopped" toast.
    audio_stopped: bool,
    /// A watched Share ended: the "Share ended" toast.
    share_ended: bool,
    /// Settings of the Share being started or live.
    settings: ShareSettings,
    /// When it was started.
    started: Option<Duration>,
    /// Our HEVC decode failed past its retry budget: no longer offered in
    /// `Hello`, `Welcome` or `CapsChanged`.
    lost_hevc_decode: bool,
    /// What each Peer said it can do, kept for the Shares of the Room.
    peer_caps: BTreeMap<EndpointId, Caps>,
    /// The codec each watched Share's decoder is made for.
    decoding: BTreeMap<ShareId, Codec>,
    /// The Source the Sharer picked for the next Share, or the live one.
    source: Option<Source>,
}

pub struct RoomDriver<T: Transport, B: Backend = NoMedia> {
    transport: T,
    entropy: Entropy,
    role: Role,
    links: BTreeMap<EndpointId, (T::Connection, FrameDecoder)>,
    requests: Vec<JoinRequest>,
    /// Shown after a version refusal; cleared when the Peer leaves.
    notice: Option<UpdateNotice>,
    /// The last Invite knocked with, and the name, for Rejoin.
    last_knock: Option<(Invite, String)>,
    media: Media<B>,
    /// This Peer's own Profile name; empty until the UI sends it.
    name: String,
    /// This Peer's own avatar: a 256x256 JPEG.
    avatar: Option<Vec<u8>>,
    /// Avatars Peers sent us, already checked.
    avatars: BTreeMap<EndpointId, Vec<u8>>,
    /// Every Peer this device shared a Room with.
    known: KnownPeers,
    /// Forgotten Peers still in this Room; they are not recorded again
    /// until the Room is over.
    forgotten: BTreeSet<EndpointId>,
    /// Accepted connections whose first message has not arrived: it says
    /// whether they are Room links or Invite offers.
    incoming: Vec<(T::Connection, FrameDecoder, Duration)>,
    /// Invites Known Peers offered this Peer, oldest first.
    offers: Vec<InviteOfferView>,
    /// Acked offers' connections, until their dialer closes them.
    lingering: Vec<(T::Connection, Duration)>,
    /// Offers this Room Owner sent, until acked.
    outgoing: BTreeMap<EndpointId, OutgoingOffer<T::Connection>>,
    /// How each offer from this Room went.
    invites: BTreeMap<EndpointId, InviteState>,
    /// Clock offset and round trip per Peer, from Ping/Pong.
    clocks: BTreeMap<EndpointId, ClockSync>,
    next_ping: Duration,
    /// The home Relay last seen, to notice iroh re-homing.
    home_relay: String,
}

impl<T: Transport> RoomDriver<T> {
    /// A session whose device has no media: every Share fails.
    pub fn new(transport: T, entropy: Entropy) -> Self {
        Self::with_media(transport, entropy, MediaEngine::new(NoMedia))
    }
}

impl<T: Transport, B: Backend> RoomDriver<T, B> {
    pub fn with_media(transport: T, entropy: Entropy, engine: MediaEngine<B>) -> Self {
        RoomDriver {
            transport,
            entropy,
            role: Role::Idle,
            links: BTreeMap::new(),
            requests: Vec::new(),
            notice: None,
            last_knock: None,
            name: String::new(),
            avatar: None,
            avatars: BTreeMap::new(),
            known: KnownPeers::new(system_today),
            forgotten: BTreeSet::new(),
            incoming: Vec::new(),
            offers: Vec::new(),
            lingering: Vec::new(),
            outgoing: BTreeMap::new(),
            invites: BTreeMap::new(),
            clocks: BTreeMap::new(),
            next_ping: Duration::ZERO,
            home_relay: String::new(),
            media: Media {
                engine,
                shares: None,
                members: Vec::new(),
                linked: Vec::new(),
                now: Duration::ZERO,
                watched: BTreeSet::new(),
                error: None,
                audio_stopped: false,
                share_ended: false,
                settings: ShareSettings::default(),
                started: None,
                lost_hevc_decode: false,
                peer_caps: BTreeMap::new(),
                decoding: BTreeMap::new(),
                source: None,
            },
        }
    }

    /// What this device can do: the launch-time probe, less HEVC decode once
    /// it has failed.
    fn local_caps(&self) -> Caps {
        let caps = self.media.engine.caps();
        if self.media.lost_hevc_decode {
            Caps(caps.0 & !Caps::HEVC_DECODE.0)
        } else {
            caps
        }
    }

    /// Keeps Known Peers in `known` instead of in memory only.
    pub fn with_known_peers(mut self, known: KnownPeers) -> Self {
        self.known = known;
        self
    }

    /// Room Members and their Profile names, Room Owner first, apart from
    /// this Peer; empty outside a Room.
    fn roster_names(&self) -> Vec<(EndpointId, String)> {
        let local = self.transport.local_id();
        let named = |members: &[ruda_proto::RosterEntry]| {
            members
                .iter()
                .map(|m| (m.endpoint_id, m.name.clone()))
                .collect::<Vec<_>>()
        };
        let all = match &self.role {
            Role::Owner(room) => named(room.members()),
            Role::Joiner {
                member: Some(member),
                ..
            } => member
                .roster()
                .members
                .iter()
                .map(|m| {
                    (
                        m.endpoint_id,
                        member.name_of(m.endpoint_id).unwrap_or_default(),
                    )
                })
                .collect(),
            Role::Joiner { joiner, .. } => match joiner.state() {
                JoinState::Admitted(roster) => named(&roster.members),
                _ => Vec::new(),
            },
            Role::Idle | Role::Ended(_) => Vec::new(),
        };
        all.into_iter().filter(|(id, _)| *id != local).collect()
    }

    /// Every Peer in the Room this one reached is a Known Peer with its
    /// latest Profile; roster entries never connected to are not.
    fn sync_known(&mut self) {
        let linked = self.linked();
        for (id, name) in self.roster_names() {
            if linked.contains(&id) && !self.forgotten.contains(&id) {
                let avatar = self.avatars.get(&id).map(Vec::as_slice);
                self.known.record(id, &name, avatar);
            }
        }
    }

    /// The home Relay the Room's roster lists for `id`.
    pub fn home_relay_of(&self, id: EndpointId) -> Option<String> {
        let find = |members: &[ruda_proto::RosterEntry]| {
            members
                .iter()
                .find(|m| m.endpoint_id == id)
                .map(|m| m.relay_url.clone())
        };
        match &self.role {
            Role::Owner(room) => find(room.members()),
            Role::Joiner {
                member: Some(member),
                ..
            } => find(&member.roster().members),
            Role::Joiner { joiner, .. } => match joiner.state() {
                JoinState::Admitted(roster) => find(&roster.members),
                _ => None,
            },
            Role::Idle | Role::Ended(_) => None,
        }
    }

    /// Peers whose connection to this Peer goes through a Relay.
    fn relayed_peers(&self) -> BTreeSet<EndpointId> {
        self.linked()
            .into_iter()
            .filter(|id| {
                self.links
                    .get(id)
                    .is_some_and(|(conn, _)| conn.stats().path == ruda_transport::Path::Relayed)
            })
            .collect()
    }

    /// Decoded frames of a watched Share, newest wins.
    pub fn display(&self, share_id: ShareId) -> Option<Arc<Slot<GpuFrame>>> {
        self.media.engine.display(share_id)
    }

    /// Whether a Share is live or watched, so the driver polls faster.
    pub fn media_active(&self) -> bool {
        self.media.engine.share().is_some() || !self.media.watched.is_empty()
    }

    /// Room Member ids, Room Owner first; empty outside a Room.
    fn member_ids(&self) -> Vec<EndpointId> {
        let ids = |members: &[ruda_proto::RosterEntry]| {
            members.iter().map(|m| m.endpoint_id).collect::<Vec<_>>()
        };
        match &self.role {
            Role::Owner(room) => ids(room.members()),
            Role::Joiner {
                member: Some(member),
                ..
            } => ids(&member.roster().members),
            Role::Joiner { joiner, .. } => match joiner.state() {
                JoinState::Admitted(roster) => ids(&roster.members),
                _ => Vec::new(),
            },
            Role::Idle | Role::Ended(_) => Vec::new(),
        }
    }

    /// Adds what the Room's Shares look like from here.
    fn with_shares(&self, mut view: RoomView) -> RoomView {
        view.local = Some(self.transport.local_id());
        view.sharing = self.media.engine.share().is_some();
        view.share_error = self.media.error.clone();
        view.audio_stopped = self.media.audio_stopped && view.sharing;
        view.share_ended = self.media.share_ended;
        view.share_settings = view.sharing.then_some(self.media.settings);
        view.share_audio_apps = self.media.engine.audio_apps().cloned();
        view.share_started = self.media.started.filter(|_| view.sharing);
        view.share_source = self
            .media
            .engine
            .source()
            .map(|s| source_view(s.kind, &s.name));
        view.share_status = self.media.engine.share().map(|h| h.state().state);
        view.invites = self.invites.iter().map(|(id, st)| (*id, *st)).collect();
        if let Some(shares) = &self.media.shares {
            view.audio_shares = shares
                .shares()
                .into_iter()
                .filter(|(_, state)| state.has_audio)
                .map(|(_, state)| state.share_id)
                .collect();
            view.muted_shares = view
                .audio_shares
                .iter()
                .copied()
                .filter(|id| self.media.engine.audio_muted(*id))
                .collect();
            view.shares = shares
                .shares()
                .into_iter()
                .map(|(sharer, state)| ShareView {
                    share_id: state.share_id,
                    sharer,
                    name: view
                        .member_ids
                        .iter()
                        .position(|id| *id == sharer)
                        .and_then(|i| view.members.get(i).cloned())
                        .unwrap_or_default(),
                    watching: shares.is_watching(state.share_id),
                    stall: self
                        .media
                        .engine
                        .tile(state.share_id, self.media.now)
                        .unwrap_or(ruda_media::Tile::Live),
                    delivery: shares.delivery(state.share_id),
                    codec: state.codec,
                    unsupported: state.codec == Codec::Unknown,
                    failed: self.media.engine.decode_failed(state.share_id),
                })
                .collect();
            view.statuses = shares
                .shares()
                .into_iter()
                .map(|(sharer, state)| (sharer, state.state))
                .collect();
            view.sources = shares
                .shares()
                .into_iter()
                .filter_map(|(sharer, _)| {
                    let s = shares.source_of(sharer)?;
                    Some((
                        sharer,
                        SourceView {
                            kind: s.kind,
                            name: s.name.clone(),
                        },
                    ))
                })
                .collect();
            view.hevc = HevcView {
                available: shares.can_offer_hevc(),
                encoder_missing: !shares.local_caps().contains(Caps::HEVC_ENCODE),
                blockers: shares
                    .hevc_blockers()
                    .into_iter()
                    .map(|id| {
                        view.member_ids
                            .iter()
                            .position(|m| *m == id)
                            .and_then(|i| view.members.get(i).cloned())
                            .unwrap_or_default()
                    })
                    .collect(),
                store_extension_missing: ruda_media::hevc_extension_missing(),
            };
        }
        view.hint = self.media.engine.hint();
        let relayed = self.relayed_peers();
        view.relayed = view
            .member_ids
            .iter()
            .map(|id| relayed.contains(id))
            .collect();
        view
    }

    pub fn snapshot(&self) -> Snapshot {
        let phase = match &self.role {
            Role::Idle => Phase::Home,
            Role::Ended(outcome) => Phase::JoinEnded(*outcome),
            Role::Owner(room) => Phase::Room(RoomView {
                owner: true,
                members: room.members().iter().map(|m| m.name.clone()).collect(),
                member_ids: room.members().iter().map(|m| m.endpoint_id).collect(),
                invite: room.invite().to_link(),
                requests: self.requests.clone(),
                links: room
                    .members()
                    .iter()
                    .map(|m| {
                        if room.reconnecting().contains(&m.endpoint_id) {
                            MemberLink::Reconnecting
                        } else {
                            MemberLink::Ok
                        }
                    })
                    .collect(),
                owner_away: None,
                reconnecting: false,
                ..Default::default()
            }),
            Role::Joiner {
                joiner,
                member,
                invite,
                deadline,
                ..
            } => match (member, joiner.state()) {
                (Some(member), _) => Phase::Room(RoomView {
                    owner: false,
                    members: member
                        .roster()
                        .members
                        .iter()
                        .map(|m| member.name_of(m.endpoint_id).unwrap_or_default())
                        .collect(),
                    member_ids: member
                        .roster()
                        .members
                        .iter()
                        .map(|m| m.endpoint_id)
                        .collect(),
                    invite: invite.clone(),
                    requests: Vec::new(),
                    links: member
                        .roster()
                        .members
                        .iter()
                        .map(|m| match member.peer_link(m.endpoint_id) {
                            Some(PeerLink::Reconnecting) => MemberLink::Reconnecting,
                            Some(PeerLink::Unreachable) => MemberLink::CantReach,
                            _ => MemberLink::Ok,
                        })
                        .collect(),
                    owner_away: match member.status() {
                        MemberStatus::OwnerAway { room_ends_at } => Some(room_ends_at),
                        _ => None,
                    },
                    reconnecting: matches!(member.status(), MemberStatus::Reconnecting { .. }),
                    ..Default::default()
                }),
                (None, JoinState::Admitted(roster)) => Phase::Room(RoomView {
                    owner: false,
                    members: roster.members.iter().map(|m| m.name.clone()).collect(),
                    member_ids: roster.members.iter().map(|m| m.endpoint_id).collect(),
                    invite: invite.clone(),
                    requests: Vec::new(),
                    links: vec![MemberLink::Ok; roster.members.len()],
                    owner_away: None,
                    reconnecting: false,
                    ..Default::default()
                }),
                _ => Phase::Joining(Joining {
                    deadline: *deadline,
                }),
            },
        };
        let phase = match phase {
            Phase::Room(view) => Phase::Room(self.with_shares(view)),
            other => other,
        };
        // Nicknames show wherever this device displays a Peer.
        let phase = match phase {
            Phase::Room(mut view) => {
                for (name, id) in view.members.iter_mut().zip(&view.member_ids) {
                    if let Some(known) = self.known.get(id) {
                        *name = display_name(known.nickname.as_deref(), name);
                    }
                }
                for share in &mut view.shares {
                    if let Some(known) = self.known.get(&share.sharer) {
                        share.name = display_name(known.nickname.as_deref(), &share.name);
                    }
                }
                Phase::Room(view)
            }
            other => other,
        };
        // Saved avatars first; what Peers sent this time is newer.
        let mut avatars: BTreeMap<EndpointId, Arc<[u8]>> = self
            .known
            .iter()
            .filter_map(|(id, peer)| Some((*id, peer.avatar.clone()?)))
            .collect();
        avatars.extend(
            self.avatars
                .iter()
                .map(|(id, jpeg)| (*id, Arc::from(jpeg.as_slice()))),
        );
        // Our own, so the Room shows it like anyone's.
        if let Some(jpeg) = &self.avatar {
            avatars.insert(self.transport.local_id(), Arc::from(jpeg.as_slice()));
        }
        Snapshot {
            phase,
            offline: None,
            notice: self.notice.clone(),
            avatars,
            known: self
                .known
                .iter()
                .map(|(id, peer)| KnownPeerView {
                    id: *id,
                    name: peer.name.clone(),
                    nickname: peer.nickname.clone(),
                    last_seen: peer.last_seen,
                })
                .collect(),
            local: Some(self.transport.local_id()),
            offers: self
                .offers
                .iter()
                .map(|offer| {
                    let nickname = self
                        .known
                        .get(&offer.from)
                        .and_then(|p| p.nickname.as_deref());
                    InviteOfferView {
                        name: display_name(nickname, &offer.name),
                        ..offer.clone()
                    }
                })
                .collect(),
            diagnostics: self.diagnostics(),
            relay_unreachable: self.transport.relay_unreachable(),
        }
    }

    /// What Ping/Pong and the transport know of each Peer in the Room.
    fn diagnostics(&self) -> Vec<PeerDiag> {
        self.linked()
            .into_iter()
            .filter_map(|id| {
                let (conn, _) = self.links.get(&id)?;
                let best = self.clocks.get(&id).and_then(ClockSync::best);
                Some(PeerDiag {
                    peer: id,
                    path: conn.stats().path,
                    rtt: best.map(|s| Duration::from_micros(s.rtt_us)),
                    offset_us: best.map(|s| s.offset_us),
                })
            })
            .collect()
    }

    pub fn handle(&mut self, now: Duration, intent: Intent) {
        match intent {
            Intent::CreateRoom { name } => {
                self.leave();
                let name = self.own_name(name);
                let room = OwnerRoom::new(OwnerConfig {
                    id: self.transport.local_id(),
                    relay_url: self.transport.relay_url(),
                    profile: Profile { name },
                    room_id: RoomId((self.entropy)()),
                    token: InviteToken((self.entropy)()),
                    app_version: APP_VERSION.into(),
                    caps: self.local_caps(),
                });
                self.role = Role::Owner(Box::new(room));
            }
            Intent::Join { invite, name } => {
                self.leave();
                self.offers.retain(|o| o.invite.owner != invite.owner);
                let name = self.own_name(name);
                self.last_knock = Some((invite.clone(), name.clone()));
                let owner = invite.owner;
                let text = invite.to_link();
                let joiner = Joiner::new(
                    invite,
                    Profile { name },
                    APP_VERSION.into(),
                    self.local_caps(),
                );
                self.role = Role::Joiner {
                    joiner: Box::new(joiner),
                    member: None,
                    owner,
                    invite: text,
                    deadline: None,
                    started: now,
                };
            }
            Intent::Admit(id) => self.owner_event(now, OwnerEvent::Admit(id)),
            Intent::Deny(id) => self.owner_event(now, OwnerEvent::Decline(id)),
            Intent::SetProfile { name, avatar } => self.set_profile(now, name, avatar),
            Intent::SetNickname { peer, nickname } => {
                self.known.set_nickname(peer, &nickname);
            }
            Intent::Forget(peer) => {
                self.known.forget(&peer);
                self.forgotten.insert(peer);
                self.offers.retain(|o| o.from != peer);
            }
            Intent::InviteKnownPeer(peer) => self.invite_known_peer(now, peer),
            Intent::DismissInvite(peer) => self.offers.retain(|o| o.from != peer),
            Intent::Remove(id) => self.owner_event(now, OwnerEvent::Remove(id)),
            Intent::ResetInvite => {
                let token = InviteToken((self.entropy)());
                self.owner_event(now, OwnerEvent::ResetInvite(token));
            }
            Intent::Leave => self.leave(),
            Intent::Rejoin => {
                if let (Role::Ended(JoinOutcome::Disconnected), Some((invite, name))) =
                    (&self.role, self.last_knock.clone())
                {
                    self.handle(now, Intent::Join { invite, name });
                }
            }
            Intent::ShareScreen => self.handle(now, Intent::StartShare(ShareSettings::default())),
            Intent::ApplyShare(settings) => {
                // The same settings change nothing: the Share goes on, so a
                // Change Source alone never restarts it.
                if self.media.engine.share().is_some() && settings == self.media.settings {
                    return;
                }
                // Resolution and fps never change mid-Share: restart it.
                self.share_event(ShareEvent::Stop);
                self.flush();
                self.handle(now, Intent::StartShare(settings));
            }
            Intent::PickSource(source) => {
                self.media.source = Some(source.clone());
                if let Some(handle) = self.media.engine.share() {
                    let share_id = handle.state().share_id;
                    match self.media.engine.change_source(share_id, &source) {
                        Ok(()) => self.media.error = None,
                        Err(e) => self.media.error = Some(problem(&e)),
                    }
                }
            }
            Intent::StartShare(settings) => {
                self.media.audio_stopped = false;
                self.media.settings = settings;
                self.media.started = Some(now);
                self.sync_members();
                let bytes = (self.entropy)();
                let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = bytes;
                let share_id = ShareId(u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]));
                if let Some(shares) = &mut self.media.shares
                    && shares
                        .start_share_codec(share_id, settings.preset(), settings.requested_codec())
                        .is_ok()
                {
                    self.media.error = None;
                }
            }
            Intent::StopSharing => {
                self.media.audio_stopped = false;
                self.media.source = None;
                self.share_event(ShareEvent::Stop);
            }
            Intent::Watch(share_id) => {
                let codec = self
                    .media
                    .shares
                    .as_ref()
                    .and_then(|s| {
                        s.shares()
                            .into_iter()
                            .find(|(_, st)| st.share_id == share_id)
                    })
                    .map_or(Codec::H264, |(_, st)| st.codec);
                // "Can't play this Share": a codec this build does not know.
                if codec != Codec::Unknown {
                    match self.media.engine.watch_codec(share_id, codec) {
                        Ok(()) => {
                            self.media.error = None;
                            self.media.watched.insert(share_id);
                            self.media.decoding.insert(share_id, codec);
                            self.share_event(ShareEvent::Watch(share_id));
                        }
                        Err(e) => self.media.error = Some(problem(&e)),
                    }
                }
            }
            Intent::Unwatch(share_id) => self.share_event(ShareEvent::Unwatch(share_id)),
            Intent::RetryWatch(share_id) => {
                if let Err(e) = self.media.engine.retry(share_id) {
                    self.media.error = Some(problem(&e));
                }
            }
            Intent::MuteShare(share_id, muted) => {
                self.media.engine.set_audio_muted(share_id, muted);
            }
            Intent::DismissAudioStopped => self.media.audio_stopped = false,
            Intent::SetAudioApps(apps) => {
                self.media.audio_stopped = false;
                self.media.engine.set_audio_apps(apps);
            }
            Intent::DismissShareEnded => self.media.share_ended = false,
            Intent::SystemSleep => self.sleep(now),
            Intent::SystemWake { asleep } => {
                // Members dropped this Room Owner after grace: the Room
                // is over.
                if matches!(self.role, Role::Owner(_)) && asleep > ruda_room::GRACE {
                    self.leave();
                }
            }
        }
        self.flush();
    }

    /// The system is going to sleep: the local Share stops (Viewers see
    /// "Share ended") and is not restarted on wake. Every link drops into
    /// the normal grace; Members redial after wake.
    fn sleep(&mut self, now: Duration) {
        self.media.audio_stopped = false;
        self.share_event(ShareEvent::Stop);
        self.flush();
        let ids: Vec<_> = self.links.keys().copied().collect();
        for id in ids {
            if let Some((mut conn, _)) = self.links.remove(&id) {
                // Not `Leave`: the other side keeps this Peer through grace.
                conn.close(CloseCode::InternalError);
                self.on_closed(now, id, None);
            }
        }
    }

    /// The Profile name to knock or open a Room with: the one the UI set,
    /// else the one the intent carries.
    fn own_name(&self, fallback: String) -> String {
        if self.name.is_empty() {
            fallback
        } else {
            self.name.clone()
        }
    }

    /// Stores the Profile and, in a Room, tells everyone live.
    fn set_profile(&mut self, now: Duration, name: String, avatar: Option<Vec<u8>>) {
        self.name = normalize_name(&name);
        self.avatar = avatar.filter(|a| avatar::check_decodes(a));
        let profile = Profile {
            name: self.name.clone(),
        };
        match &mut self.role {
            Role::Owner(room) => room.handle(now, OwnerEvent::SetProfile(profile)),
            Role::Joiner {
                member: Some(member),
                ..
            } => member.handle(MemberEvent::SetProfile(profile)),
            _ => {}
        }
    }

    /// Offers `peer` this Room's Invite over its own short connection,
    /// dialled by EndpointId alone: the Relay and addresses come from lookup.
    fn invite_known_peer(&mut self, now: Duration, peer: EndpointId) {
        let Role::Owner(room) = &self.role else {
            return;
        };
        if room.is_ended()
            || self.known.get(&peer).is_none()
            || room.members().iter().any(|m| m.endpoint_id == peer)
            || self.outgoing.contains_key(&peer)
        {
            return;
        }
        let invite = room.invite();
        let hello = ControlMessage::Hello(Hello {
            proto: PROTO,
            app_version: APP_VERSION.into(),
            caps: self.local_caps(),
            room_id: invite.room_id,
            kind: HelloKind::InviteOffer {
                invite,
                profile: Profile {
                    name: room.members()[0].name.clone(),
                },
            },
        });
        let sent = self.transport.connect(peer, "").and_then(|mut conn| {
            conn.send_control(&encode_frame(&hello))?;
            Ok(conn)
        });
        match sent {
            Ok(conn) => {
                self.invites.insert(peer, InviteState::Sending);
                self.outgoing.insert(
                    peer,
                    OutgoingOffer {
                        conn,
                        dec: FrameDecoder::default(),
                        deadline: now + OFFER_TIMEOUT,
                    },
                );
            }
            Err(_) => {
                self.invites.insert(peer, InviteState::Failed);
            }
        }
    }

    /// Reads the acks of the offers this Room Owner sent: `Welcome` means
    /// delivered, and the dialer then closes with `Leave`.
    fn poll_outgoing(&mut self, now: Duration) {
        let peers: Vec<_> = self.outgoing.keys().copied().collect();
        for peer in peers {
            let Some(offer) = self.outgoing.get_mut(&peer) else {
                continue;
            };
            while let Some(bytes) = offer.conn.recv_control() {
                offer.dec.push(&bytes);
            }
            let mut result = None;
            while result.is_none() {
                match offer.dec.next_message() {
                    Ok(Some(ControlMessage::Welcome(_))) => result = Some(InviteState::Sent),
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => result = Some(InviteState::Failed),
                }
            }
            if result.is_none() && (offer.conn.close_reason().is_some() || offer.deadline <= now) {
                result = Some(InviteState::Failed);
            }
            if let Some(state) = result {
                if let Some(mut offer) = self.outgoing.remove(&peer) {
                    offer.conn.close(CloseCode::Leave);
                }
                self.invites.insert(peer, state);
            }
        }
        self.lingering
            .retain_mut(|(conn, deadline)| match conn.close_reason() {
                Some(_) => false,
                None if *deadline <= now => {
                    conn.close(CloseCode::Leave);
                    false
                }
                None => true,
            });
    }

    /// Decides what each newly accepted connection is from its first message.
    fn poll_incoming(&mut self, now: Duration) {
        while let Some(conn) = self.transport.accept() {
            self.incoming.push((conn, FrameDecoder::default(), now));
        }
        for (mut conn, mut dec, since) in std::mem::take(&mut self.incoming) {
            while let Some(bytes) = conn.recv_control() {
                dec.push(&bytes);
            }
            match dec.next_message() {
                Ok(Some(msg)) => self.classify(now, conn, dec, msg),
                Ok(None) if conn.close_reason().is_none() => {
                    if now.saturating_sub(since) >= FIRST_MESSAGE_TIMEOUT {
                        conn.close(CloseCode::Refused);
                    } else {
                        self.incoming.push((conn, dec, since));
                    }
                }
                Ok(None) => {}
                Err(_) => conn.close(CloseCode::InternalError),
            }
        }
    }

    /// An Invite offer is answered whatever this Peer is doing. Any other
    /// connection is a Room link, or refused outside a Room.
    fn classify(
        &mut self,
        now: Duration,
        mut conn: T::Connection,
        dec: FrameDecoder,
        msg: ControlMessage,
    ) {
        match msg {
            ControlMessage::Hello(hello) if matches!(hello.kind, HelloKind::InviteOffer { .. }) => {
                self.on_offer(now, conn, hello)
            }
            msg if matches!(self.role, Role::Owner(_) | Role::Joiner { .. }) => {
                // A joiner may be dialed by a Member that saw it admitted first.
                let from = conn.remote_id();
                let relay_url = conn.remote_relay_url();
                self.store_link(conn, dec);
                self.on_message(now, from, &relay_url, msg);
            }
            _ => conn.close(CloseCode::Refused),
        }
    }

    /// A Known Peer's Invite: acked and shown. Anyone else's, or one for a
    /// Room its sender does not own, is refused.
    fn on_offer(&mut self, now: Duration, mut conn: T::Connection, hello: Hello) {
        let from = conn.remote_id();
        let HelloKind::InviteOffer { invite, profile } = hello.kind else {
            return;
        };
        if self.known.get(&from).is_none()
            || invite.owner != from
            || invite.room_id != hello.room_id
        {
            conn.close(CloseCode::Refused);
            return;
        }
        if let Compat::Incompatible { .. } = negotiate(PROTO, hello.proto) {
            let msg = ControlMessage::Incompatible(Incompatible {
                proto: PROTO,
                app_version: APP_VERSION.into(),
            });
            let _ = conn.send_control(&encode_frame(&msg));
            conn.close(CloseCode::ProtocolIncompatible);
            let name = normalize_name(&profile.name);
            self.notice = Some(UpdateNotice::new(Some(name), &hello.app_version));
            return;
        }
        let welcome = ControlMessage::Welcome(Welcome {
            proto: PROTO,
            app_version: APP_VERSION.into(),
            caps: self.local_caps(),
        });
        let _ = conn.send_control(&encode_frame(&welcome));
        let mut name = normalize_name(&profile.name);
        if name.is_empty() {
            name = self
                .known
                .get(&from)
                .map(|p| p.name.clone())
                .unwrap_or_default();
        }
        self.offers.retain(|o| o.from != from);
        self.offers.push(InviteOfferView { from, name, invite });
        self.lingering.push((conn, now + OFFER_TIMEOUT));
    }

    /// Sends our avatar to `to`, or, without one, the stream that says so:
    /// a cleared avatar must not linger on the other side.
    fn send_avatar(&mut self, to: EndpointId) {
        let stream = match &self.avatar {
            Some(jpeg) => match encode_avatar_stream(jpeg) {
                Ok(stream) => stream,
                Err(_) => return,
            },
            None => encode_avatar_clear(),
        };
        if let Some((conn, _)) = self.links.get_mut(&to) {
            let _ = conn.send_frame(stream, Priority::Base, AVATAR_DEADLINE);
        }
    }

    fn share_event(&mut self, event: ShareEvent) {
        if let Some(shares) = &mut self.media.shares {
            shares.handle(event);
        }
    }

    /// Starts the Room's Shares once in a Room and tells them who is in it.
    fn sync_members(&mut self) {
        let ids = self.member_ids();
        if ids.is_empty() {
            return;
        }
        let local = self.transport.local_id();
        let linked = self.linked();
        let caps = self.local_caps();
        let peer_caps = &self.media.peer_caps;
        let shares = self.media.shares.get_or_insert_with(|| {
            let mut shares = Shares::with_caps(local, caps);
            for (from, caps) in peer_caps {
                shares.handle(ShareEvent::Caps {
                    from: *from,
                    caps: *caps,
                });
            }
            shares
        });
        if ids != self.media.members {
            shares.handle(ShareEvent::Members(ids.clone()));
            self.media.members = ids;
        }
        // A dropped link keeps its Member's Share; its return resubscribes.
        if linked != self.media.linked {
            let old = std::mem::replace(&mut self.media.linked, linked.clone());
            for id in old.iter().filter(|id| !linked.contains(id)) {
                shares.handle(ShareEvent::LinkDown(*id));
            }
            for id in linked.iter().filter(|id| !old.contains(id)) {
                shares.handle(ShareEvent::LinkUp(*id));
            }
        }
    }

    /// Ends the local Share and every decode.
    fn end_media(&mut self) {
        if let Some(handle) = self.media.engine.share() {
            self.media.engine.stop_share(handle.state().share_id);
        }
        for share_id in std::mem::take(&mut self.media.watched) {
            self.media.engine.unwatch(share_id);
        }
        while self.media.engine.poll_event().is_some() {}
        self.media.shares = None;
        self.media.decoding.clear();
        self.media.source = None;
        self.media.members.clear();
        self.media.linked.clear();
        self.media.error = None;
        self.media.audio_stopped = false;
        self.media.share_ended = false;
    }

    /// Carries out one media command from the Room's Shares.
    fn apply_media(&mut self, cmd: MediaCommand) {
        let engine = &mut self.media.engine;
        match cmd {
            MediaCommand::StartShare {
                share_id,
                preset,
                codec,
            } => {
                let mut settings = self.media.settings;
                debug_assert_eq!(settings.preset(), preset);
                // The Room decided: HEVC only if every Member decodes it.
                if codec == Codec::Hevc {
                    settings.codec = ruda_media::CodecChoice::Hevc;
                } else if settings.codec == ruda_media::CodecChoice::Hevc {
                    // Asked for HEVC, but not every Member decodes it.
                    settings.codec = ruda_media::CodecChoice::H264;
                }
                if let Err(e) =
                    engine.start_share_from(share_id, &settings, self.media.source.as_ref())
                {
                    self.media.error = Some(problem(&e));
                    // Let the Room's Shares forget the Share that never ran.
                    self.share_event(ShareEvent::MediaState(ShareState {
                        share_id,
                        generation: 0,
                        state: ShareStatus::Ended,
                        codec: Codec::H264,
                        preset,
                        width: 0,
                        height: 0,
                        fps: 0,
                        has_audio: false,
                    }));
                }
            }
            MediaCommand::SwitchCodec { share_id, codec } => {
                if let Err(e) = engine.switch_codec(share_id, codec) {
                    self.media.error = Some(problem(&e));
                }
            }
            MediaCommand::StopShare { share_id } => engine.stop_share(share_id),
            MediaCommand::AddViewer { share_id, viewer } => engine.add_viewer(share_id, viewer),
            MediaCommand::RemoveViewer { share_id, viewer } => {
                engine.remove_viewer(share_id, viewer)
            }
            MediaCommand::KeyframeRequest { share_id, .. } => engine.keyframe_request(share_id),
            MediaCommand::Stalled { share_id } => engine.stalled(share_id, self.media.now),
            MediaCommand::LtrRecovery { share_id } => engine.ltr_recovery(share_id),
            MediaCommand::LtrAck {
                share_id,
                viewer,
                frame_id,
            } => engine.ltr_ack(share_id, viewer, frame_id),
        }
    }

    /// Hands media events to the Room's Shares and stops decodes of
    /// Shares no longer watched.
    fn media_events(&mut self) {
        while let Some(event) = self.media.engine.poll_event() {
            let event = match event {
                MediaEvent::ShareState(state) => ShareEvent::MediaState(state),
                MediaEvent::ShareSource {
                    share_id,
                    generation,
                    source,
                } => {
                    ShareEvent::MediaSource(ruda_media::share_source(share_id, generation, &source))
                }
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
                MediaEvent::LtrAck { share_id, frame_id } => {
                    ShareEvent::LtrAck { share_id, frame_id }
                }
                MediaEvent::DecodeFailed { .. } => {
                    self.media.lost_hevc_decode = true;
                    ShareEvent::DecodeFailed
                }
                // Read from the engine when the snapshot is taken.
                MediaEvent::SharerHint(_) => continue,
                MediaEvent::AudioStopped { .. } => {
                    self.media.audio_stopped = true;
                    continue;
                }
                MediaEvent::ShareFailed { reason, .. } => {
                    self.media.error = Some(ShareProblem::EncoderFailed(reason));
                    continue;
                }
                MediaEvent::CaptureRevoked { .. } => {
                    self.media.error = Some(ShareProblem::CaptureRevoked);
                    continue;
                }
            };
            self.share_event(event);
        }
        // A Share that changed codec gets a decoder of its new one.
        let changed: Vec<_> = self
            .media
            .shares
            .as_ref()
            .map(|s| {
                s.shares()
                    .into_iter()
                    .filter(|(_, st)| {
                        self.media
                            .decoding
                            .get(&st.share_id)
                            .is_some_and(|c| *c != st.codec)
                    })
                    .map(|(_, st)| (st.share_id, st.codec))
                    .collect()
            })
            .unwrap_or_default();
        for (share_id, codec) in changed {
            self.media.decoding.insert(share_id, codec);
            if let Err(e) = self.media.engine.retarget(share_id, codec) {
                self.media.error = Some(problem(&e));
            }
        }
        let shares = &self.media.shares;
        let gone: Vec<_> = self
            .media
            .watched
            .iter()
            .copied()
            .filter(|id| !shares.as_ref().is_some_and(|s| s.is_watching(*id)))
            .collect();
        for share_id in gone {
            // Gone from the Room, not just unwatched: "Share ended".
            if !shares
                .as_ref()
                .is_some_and(|s| s.shares().iter().any(|(_, st)| st.share_id == share_id))
            {
                self.media.share_ended = true;
            }
            self.media.watched.remove(&share_id);
            self.media.engine.unwatch(share_id);
        }
    }

    /// Moves video frames between the transport and the media engine.
    fn pump_media(&mut self, now: Duration) {
        let now_us = now.as_micros() as u64;
        for (id, (conn, _)) in self.links.iter_mut() {
            while let Some(bytes) = conn.recv_frame() {
                if bytes.first() == Some(&(STREAM_AVATAR as u8)) {
                    if is_avatar_clear(&bytes) {
                        self.avatars.remove(id);
                        self.known.clear_avatar(id);
                    // Invalid or oversize avatars are dropped without a word.
                    } else if let Some(jpeg) = avatar::accept_stream(&bytes) {
                        self.avatars.insert(*id, jpeg);
                    }
                } else {
                    self.media.engine.receive(now, &bytes);
                }
            }
            // The one place datagrams are read: Ping/Pong here, the rest
            // (Feedback) is media's.
            while let Some(bytes) = conn.recv_datagram() {
                match decode_datagram(&bytes) {
                    Some(Datagram::Ping { t0 }) => {
                        let _ = conn.send_datagram(encode_pong(t0, now_us, now_us));
                    }
                    Some(Datagram::Pong { t0, t1, t2 }) => {
                        self.clocks
                            .entry(*id)
                            .or_default()
                            .observe(t0, t1, t2, now_us);
                    }
                    None => self.media.engine.receive_datagram(now, *id, &bytes),
                }
            }
            self.media.engine.link_stats(now, *id, conn.stats());
        }
        let sharers: BTreeMap<ShareId, EndpointId> = self
            .media
            .shares
            .as_ref()
            .map(|s| {
                s.shares()
                    .into_iter()
                    .map(|(sharer, state)| (state.share_id, sharer))
                    .collect()
            })
            .unwrap_or_default();
        // A watched Share frozen while it should be live asks for one IDR.
        if let Some(shares) = &self.media.shares {
            for &share_id in &self.media.watched {
                let expect = shares.expects_frames(share_id);
                self.media.engine.expect_frames(share_id, expect, now);
            }
        }
        self.media.engine.tick(now);
        for (share_id, bytes) in self.media.engine.poll_feedback(now) {
            if let Some((conn, _)) = sharers.get(&share_id).and_then(|s| self.links.get_mut(s)) {
                let _ = conn.send_datagram(bytes);
            }
        }
        if let Err(e) = self.media.engine.step(now) {
            self.media.error = Some(problem(&e));
            if let Some(handle) = self.media.engine.share() {
                self.media.engine.stop_share(handle.state().share_id);
            }
        }
        // Audio first: it never waits behind video.
        for (to, bytes) in self.media.engine.outgoing_audio() {
            if let Some((conn, _)) = self.links.get_mut(&to) {
                let _ = conn.send_datagram(bytes);
            }
        }
        for (to, out) in self.media.engine.outgoing(now) {
            if let Some((conn, _)) = self.links.get_mut(&to) {
                let _ = conn.send_frame(out.bytes, out.priority, SEND_DEADLINE);
            }
        }
    }

    fn owner_event(&mut self, now: Duration, event: OwnerEvent) {
        if let Role::Owner(room) = &mut self.role {
            room.handle(now, event);
        }
    }

    /// Ends whatever this Peer is doing and returns Home.
    fn leave(&mut self) {
        let code = match &mut self.role {
            Role::Owner(room) => {
                room.handle(Duration::ZERO, OwnerEvent::EndRoom);
                CloseCode::RoomEnded
            }
            Role::Joiner { joiner, member, .. } => {
                match member {
                    Some(member) => member.handle(MemberEvent::Leave),
                    None => joiner.handle(JoinEvent::Cancel),
                }
                CloseCode::Leave
            }
            Role::Idle | Role::Ended(_) => CloseCode::Leave,
        };
        self.end_media();
        self.flush();
        for (_, (mut conn, _)) in std::mem::take(&mut self.links) {
            conn.close(code);
        }
        for (_, mut offer) in std::mem::take(&mut self.outgoing) {
            offer.conn.close(CloseCode::Leave);
        }
        self.invites.clear();
        self.requests.clear();
        self.avatars.clear();
        self.forgotten.clear();
        self.clocks.clear();
        self.notice = None;
        self.role = Role::Idle;
    }

    /// Peers this one has a working Room link to: as Room Owner, its
    /// Members; as a Member, the Room Owner and its mesh peers.
    pub fn linked(&self) -> Vec<EndpointId> {
        self.links
            .keys()
            .copied()
            .filter(|id| match &self.role {
                Role::Owner(room) => room.members().iter().any(|m| m.endpoint_id == *id),
                Role::Joiner {
                    member: Some(member),
                    ..
                } => member.peer_link(*id) == Some(PeerLink::Connected),
                _ => false,
            })
            .collect()
    }

    /// Keeps `conn` as the link to its Peer; a newer connection supersedes
    /// an older one.
    fn store_link(&mut self, conn: T::Connection, dec: FrameDecoder) {
        let id = conn.remote_id();
        if let Some((mut old, _)) = self.links.insert(id, (conn, dec)) {
            old.close(CloseCode::Superseded);
        }
    }

    /// Moves bytes between the transport and the Room state machine.
    pub fn poll(&mut self, now: Duration) {
        self.media.now = now;
        if let Role::Joiner {
            member: Some(member),
            ..
        } = &mut self.role
        {
            member.tick(now);
        }
        self.watch_home_relay(now);
        self.poll_incoming(now);
        self.poll_outgoing(now);
        let ids: Vec<_> = self.links.keys().copied().collect();
        for id in ids {
            let Some((conn, dec)) = self.links.get_mut(&id) else {
                continue;
            };
            while let Some(bytes) = conn.recv_control() {
                dec.push(&bytes);
            }
            let relay_url = conn.remote_relay_url();
            let mut msgs = Vec::new();
            let mut malformed = false;
            loop {
                match dec.next_message() {
                    Ok(Some(msg)) => msgs.push(msg),
                    Ok(None) => break,
                    Err(_) => {
                        malformed = true;
                        break;
                    }
                }
            }
            let closed = conn.close_reason();
            for msg in msgs {
                self.on_message(now, id, &relay_url, msg);
            }
            if malformed && let Some((mut conn, _)) = self.links.remove(&id) {
                conn.close(CloseCode::InternalError);
                self.on_closed(now, id, None);
            } else if let Some(reason) = closed {
                self.links.remove(&id);
                if let (Role::Owner(room), CloseReason::Closed(CloseCode::Leave)) =
                    (&mut self.role, &reason)
                {
                    room.handle(now, OwnerEvent::Left(id));
                    continue;
                }
                let code = match reason {
                    CloseReason::Closed(code) => Some(code),
                    CloseReason::Lost => None,
                };
                self.on_closed(now, id, code);
            }
        }
        match &mut self.role {
            Role::Owner(room) => room.tick(now),
            Role::Joiner {
                member: Some(member),
                ..
            } => member.tick(now),
            _ => {}
        }
        self.flush();
        self.send_pings(now);
        self.pump_media(now);
        self.flush();
        self.sync_known();
        self.end_if_out();
        self.end_if_dial_stuck(now);
    }

    /// When iroh re-homes this Peer, the Room hears of it: a Member tells
    /// the Room Owner, which resends the roster.
    fn watch_home_relay(&mut self, now: Duration) {
        let url = self.transport.relay_url();
        if url.is_empty() || url == self.home_relay {
            return;
        }
        let first = self.home_relay.is_empty();
        self.home_relay = url.clone();
        if first {
            return;
        }
        match &mut self.role {
            Role::Owner(room) => room.handle(now, OwnerEvent::RelayChanged(url)),
            Role::Joiner {
                member: Some(member),
                ..
            } => member.handle(MemberEvent::RelayChanged(url)),
            _ => {}
        }
    }

    /// A knock that got no `Welcome` within [`JOIN_DIAL_TIMEOUT`] ends as
    /// "Can't reach this Room".
    fn end_if_dial_stuck(&mut self, now: Duration) {
        let Role::Joiner {
            joiner,
            member: None,
            started,
            ..
        } = &self.role
        else {
            return;
        };
        if *joiner.state() != JoinState::Knocking
            || now.saturating_sub(*started) < JOIN_DIAL_TIMEOUT
        {
            return;
        }
        if let Role::Joiner { joiner, .. } = &mut self.role {
            joiner.handle(JoinEvent::Cancel);
        }
        self.flush();
        for (_, (mut conn, _)) in std::mem::take(&mut self.links) {
            conn.close(CloseCode::Leave);
        }
        self.role = Role::Ended(JoinOutcome::Unreachable);
    }

    /// Ends the Room for this Member once its state machine is out of it:
    /// past grace, or closed by the Room Owner.
    fn end_if_out(&mut self) {
        let Role::Joiner {
            member: Some(member),
            ..
        } = &self.role
        else {
            return;
        };
        let outcome = match member.status() {
            MemberStatus::Disconnected => JoinOutcome::Disconnected,
            MemberStatus::Ended(CloseCode::Removed) => JoinOutcome::Removed,
            MemberStatus::Ended(CloseCode::Leave) => return,
            MemberStatus::Ended(_) => JoinOutcome::RoomEnded,
            _ => return,
        };
        self.flush();
        for (_, (mut conn, _)) in std::mem::take(&mut self.links) {
            conn.close(CloseCode::Leave);
        }
        self.role = Role::Ended(outcome);
    }

    /// Sends our own Pings; answering and learning is in `pump_media`.
    fn send_pings(&mut self, now: Duration) {
        let now_us = now.as_micros() as u64;
        if now < self.next_ping {
            return;
        }
        self.next_ping = now + PING_EVERY;
        for id in self.linked() {
            if let Some((conn, _)) = self.links.get_mut(&id) {
                let _ = conn.send_datagram(encode_ping(now_us));
            }
        }
    }

    fn on_message(
        &mut self,
        now: Duration,
        from: EndpointId,
        relay_url: &str,
        msg: ControlMessage,
    ) {
        // Whatever a Peer says it can do is kept from its first `Hello` or
        // `Welcome`, even before the Room's Shares exist.
        let caps = match &msg {
            ControlMessage::Hello(h) => Some(h.caps),
            ControlMessage::Welcome(w) => Some(w.caps),
            ControlMessage::CapsChanged { caps } => Some(*caps),
            _ => None,
        };
        if let Some(caps) = caps {
            self.media.peer_caps.insert(from, caps);
            if !matches!(msg, ControlMessage::CapsChanged { .. }) {
                self.share_event(ShareEvent::Caps { from, caps });
            }
        }
        if matches!(
            msg,
            ControlMessage::CapsChanged { .. }
                | ControlMessage::ShareState(_)
                | ControlMessage::ShareSource(_)
                | ControlMessage::Subscribe { .. }
                | ControlMessage::Unsubscribe { .. }
                | ControlMessage::KeyframeRequest { .. }
        ) {
            self.sync_members();
            self.share_event(ShareEvent::Received { from, msg });
            return;
        }
        match &mut self.role {
            Role::Owner(room) => {
                if let ControlMessage::Hello(hello) = msg {
                    let from = Remote {
                        id: from,
                        relay_url: relay_url.to_string(),
                    };
                    room.handle(now, OwnerEvent::Hello { from, hello });
                } else {
                    room.handle(now, OwnerEvent::Received { from, msg });
                }
            }
            Role::Joiner {
                member: Some(member),
                ..
            } => member.handle(MemberEvent::Received { from, msg }),
            Role::Joiner {
                joiner,
                member,
                deadline,
                ..
            } => {
                joiner.handle(JoinEvent::Received { from, msg });
                if *joiner.state() == JoinState::Waiting && deadline.is_none() {
                    *deadline = Some(now + ADMISSION_TIMEOUT);
                }
                *member = joiner.take_member(self.transport.local_id()).map(|mut m| {
                    // An edit made while knocking has not reached the knock.
                    if !self.name.is_empty() {
                        m.set_profile(Profile {
                            name: self.name.clone(),
                        });
                    }
                    Box::new(m)
                });
            }
            Role::Idle | Role::Ended(_) => {}
        }
    }

    fn on_closed(&mut self, now: Duration, from: EndpointId, code: Option<CloseCode>) {
        self.clocks.remove(&from);
        match &mut self.role {
            Role::Owner(room) => room.handle(now, OwnerEvent::Disconnected(from)),
            Role::Joiner {
                joiner,
                member,
                owner,
                ..
            } => {
                if let Some(member) = member {
                    // Admitted: the Member keeps every link through grace.
                    member.handle(match code {
                        Some(code) => MemberEvent::ClosedWith { from, code },
                        None => MemberEvent::Closed { from },
                    });
                    if *owner != from {
                        joiner.handle(JoinEvent::Closed { from, code });
                    }
                    return;
                }
                if *owner != from {
                    joiner.handle(JoinEvent::Closed { from, code });
                    return;
                }
                joiner.handle(JoinEvent::Closed { from, code });
                let outcome = match joiner.state() {
                    JoinState::Ended(end) => outcome(end),
                    _ => return,
                };
                if outcome == JoinOutcome::Incompatible
                    && let Some(theirs) = joiner.incompatible()
                {
                    self.notice = Some(UpdateNotice::new(None, &theirs.app_version));
                }
                // The Room is over for this Peer: let go of the mesh too.
                if let Some(member) = member {
                    member.handle(MemberEvent::Leave);
                }
                self.flush();
                for (_, (mut conn, _)) in std::mem::take(&mut self.links) {
                    conn.close(CloseCode::Leave);
                }
                self.role = Role::Ended(outcome);
            }
            Role::Idle | Role::Ended(_) => {}
        }
    }

    fn flush(&mut self) {
        loop {
            let cmd = match &mut self.role {
                Role::Owner(room) => room.poll_command(),
                Role::Joiner { joiner, member, .. } => joiner
                    .poll_command()
                    .or_else(|| member.as_mut().and_then(|m| m.poll_command())),
                Role::Idle | Role::Ended(_) => None,
            };
            let cmd = match cmd {
                Some(cmd) => Some(cmd),
                None => {
                    // Roster changes reach the Shares before their commands.
                    self.sync_members();
                    self.media_events();
                    self.media.shares.as_mut().and_then(Shares::poll_command)
                }
            };
            let Some(cmd) = cmd else { return };
            match cmd {
                Command::Connect { to, relay_url } => {
                    match self.transport.connect(to, &relay_url) {
                        Ok(conn) => self.store_link(conn, FrameDecoder::default()),
                        Err(_) => match &mut self.role {
                            Role::Joiner {
                                member: Some(member),
                                ..
                            } => member.handle(MemberEvent::Closed { from: to }),
                            _ => self.role = Role::Ended(JoinOutcome::Unreachable),
                        },
                    }
                }
                Command::Send { to, msg } => {
                    if let Some((conn, _)) = self.links.get_mut(&to) {
                        let _ = conn.send_control(&encode_frame(&msg));
                    }
                }
                Command::Close { to, code } => {
                    if let Some((mut conn, _)) = self.links.remove(&to) {
                        conn.close(code);
                    }
                }
                Command::AskOwner {
                    peer,
                    profile,
                    deadline,
                } => self.requests.push(JoinRequest {
                    peer,
                    name: profile.name,
                    deadline,
                }),
                Command::DropRequest { peer } => self.requests.retain(|r| r.peer != peer),
                Command::NotifyIncompatible {
                    name, app_version, ..
                } => self.notice = Some(UpdateNotice::new(Some(name), &app_version)),
                Command::SendAvatar { to } => self.send_avatar(to),
                Command::Media(cmd) => self.apply_media(cmd),
            }
        }
    }
}

/// How a Source shows in the views.
fn source_view(kind: SourceKind, name: &str) -> SourceView {
    SourceView {
        kind: match kind {
            SourceKind::Display => ruda_proto::SourceKind::Display,
            SourceKind::Window => ruda_proto::SourceKind::Window,
        },
        name: normalize_source_name(name),
    }
}

fn problem(e: &ruda_media::Error) -> ShareProblem {
    if e.is_no_hardware() {
        ShareProblem::NoHardware
    } else if matches!(e, ruda_media::Error::Capture(c) if c.is_revoked()) {
        ShareProblem::CaptureRevoked
    } else {
        ShareProblem::Failed(e.to_string())
    }
}

fn outcome(end: &JoinEnd) -> JoinOutcome {
    match end {
        JoinEnd::Closed(code) => JoinOutcome::from_close(*code),
        JoinEnd::ConnectionLost | JoinEnd::Cancelled => JoinOutcome::Unreachable,
    }
}
