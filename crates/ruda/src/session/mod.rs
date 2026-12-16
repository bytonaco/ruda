//! The Room driver: runs the sans-IO Room state machine over a transport.
//!
//! Synchronous and clock-free like the layers below it; the caller polls it
//! with the time since its origin. [`run`] is the tokio loop around it.

mod intents;
mod media;
mod messages;
mod offers;
mod poll;
mod views;

use crate::diagnostics::ClockSync;
use crate::peers::{KnownPeers, system_today};
use crate::state::{
    InviteOfferView, InviteState, JoinOutcome, JoinRequest, ShareProblem, UpdateNotice,
};
use ruda_media::{Backend, MediaEngine, NoMedia, ShareSettings, Source, ViewerQueue};
use ruda_proto::{Caps, Codec, EndpointId, FrameDecoder, Invite, ShareId};
use ruda_room::{Joiner, Member, OwnerRoom, Shares};
use ruda_transport::Transport;
use std::collections::{BTreeMap, BTreeSet};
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
    /// Video frames in flight to each Viewer of the local Share, on its
    /// current link.
    queues: BTreeMap<EndpointId, ViewerQueue>,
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
    /// Each link's path when last logged, and when its stats were last
    /// logged: the log shows whether a connection went direct.
    link_log: BTreeMap<EndpointId, (ruda_transport::Path, Duration)>,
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
                queues: BTreeMap::new(),
                error: None,
                audio_stopped: false,
                share_ended: false,
                settings: ShareSettings::default(),
                started: None,
                lost_hevc_decode: false,
                peer_caps: BTreeMap::new(),
                link_log: BTreeMap::new(),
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
