//! What the UI sees of the Room driver, and what it asks of it (ADR 0003).
//!
//! The driver sends a [`Snapshot`] over a channel whenever it changes; the
//! main thread keeps the latest in a [`RoomStore`] entity and sends
//! [`Intent`]s back. Times are offsets from the driver's origin `Instant`.

use ruda_capture::audio_apps::AppKey;
use ruda_media::{ShareSettings, Source};
use ruda_proto::{CloseCode, EndpointId, Invite, ShareId, SourceKind};
use ruda_transport::Path;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    CreateRoom {
        name: String,
    },
    Join {
        invite: Invite,
        name: String,
    },
    Admit(EndpointId),
    Deny(EndpointId),
    /// This Peer's own Profile, at startup and whenever it is edited. The
    /// avatar is the 256x256 JPEG, if any. Sent to everyone live.
    SetProfile {
        name: String,
        avatar: Option<Vec<u8>>,
    },
    /// Gives a Known Peer a local Nickname; blank clears it. Never sent.
    SetNickname {
        peer: EndpointId,
        nickname: String,
    },
    /// Deletes a Known Peer's record and avatar.
    Forget(EndpointId),
    /// Room Owner: offer a Known Peer this Room's Invite, in the app.
    InviteKnownPeer(EndpointId),
    /// Drop the Invite a Known Peer offered, without joining.
    DismissInvite(EndpointId),
    /// Room Owner: remove a Member from the Room.
    Remove(EndpointId),
    /// Room Owner: replace the Invite; the old one stops working.
    ResetInvite,
    /// Cancel a knock, leave or end the Room, or dismiss a join outcome.
    Leave,
    /// Out of the Room after grace: knock again with the stored Invite.
    Rejoin,
    /// Share the main Display with the Room.
    ShareScreen,
    /// Start sharing with the Share dialog's settings.
    StartShare(ShareSettings),
    /// Capture this Source: while sharing it is a Change Source, the same
    /// Share carries on; otherwise the next Share starts on it.
    PickSource(Source),
    /// While sharing: carry on with new settings.
    ApplyShare(ShareSettings),
    StopSharing,
    /// Start or stop receiving another Member's Share.
    Watch(ShareId),
    Unwatch(ShareId),
    /// A tile that can't play its Share: start its decode over.
    RetryWatch(ShareId),
    /// Mute or unmute a watched Share's audio, for this Peer only.
    MuteShare(ShareId, bool),
    /// Close the "Audio stopped" toast.
    DismissAudioStopped,
    /// Share only these apps' sound (`None`: all audio but Rudá's). Sent
    /// before Start sharing or Apply; a live Share taps again at once.
    SetAudioApps(Option<BTreeSet<AppKey>>),
    /// Close the "Share ended" toast.
    DismissShareEnded,
    /// The system is about to sleep: the local Share stops and every link
    /// drops into the normal grace.
    SystemSleep,
    /// The system woke after sleeping for `asleep` (wall-clock time). The
    /// Share stays stopped; a Room Owner asleep past grace ends the Room.
    SystemWake {
        asleep: Duration,
    },
}

/// Who must update after a version refusal, worded by the UI language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateNotice {
    /// The Peer's Profile name; `None` for the Room Owner, whose name a
    /// refused joiner never learns.
    pub name: Option<String>,
    /// The Peer's app version cut to `X.Y`.
    pub version: String,
}

impl UpdateNotice {
    pub fn new(name: Option<String>, peer_app_version: &str) -> Self {
        UpdateNotice {
            name,
            version: ruda_proto::short_version(peer_app_version),
        }
    }

    /// "<name> uses Rudá X.Y · update".
    pub fn text(&self) -> String {
        let version = self.version.as_str();
        match &self.name {
            Some(name) => crate::fl!("update-notice", name = name.as_str(), version = version),
            None => crate::fl!("update-notice-owner", version = version),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub phase: Phase,
    /// The transport could not start.
    pub offline: Option<String>,
    /// "<name> uses Rudá X.Y · update", after a version refusal on either side.
    pub notice: Option<UpdateNotice>,
    /// Avatars received so far (JPEG bytes) by Peer, for Members and for
    /// join requests. A Peer without one shows its initials.
    /// Known Peers' avatars are included, so Home can show them too.
    pub avatars: BTreeMap<EndpointId, Arc<[u8]>>,
    /// Every Known Peer, by EndpointId.
    pub known: Vec<KnownPeerView>,
    /// This Peer's own id.
    pub local: Option<EndpointId>,
    /// Invites Known Peers offered this Peer, newest last.
    pub offers: Vec<InviteOfferView>,
    /// What Ping/Pong and the transport know of each linked Peer.
    pub diagnostics: Vec<PeerDiag>,
    /// The user's own Relays are set and none is reachable: "Your relay is
    /// unreachable · Settings". n0's Relays are never a fallback.
    pub relay_unreachable: bool,
}

/// An Invite a Known Peer sent this Peer in the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteOfferView {
    /// The Room Owner who offered it.
    pub from: EndpointId,
    /// Their Profile name, with the Nickname this device gave them.
    pub name: String,
    /// Joining it knocks like any Invite: the Room Owner still admits.
    pub invite: Invite,
}

/// How an Invite this Room Owner offered a Known Peer went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InviteState {
    /// Dialling, or waiting for the ack.
    Sending,
    /// The Peer acked it.
    Sent,
    /// The Peer was unreachable or refused it.
    Failed,
}

/// One Known Peer as the Home list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPeerView {
    pub id: EndpointId,
    /// The latest Profile name received.
    pub name: String,
    pub nickname: Option<String>,
    /// Days since 1970-01-01 (UTC).
    pub last_seen: u64,
}

/// How one linked Peer looks from here. Diagnostics only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerDiag {
    pub peer: EndpointId,
    pub path: Path,
    /// From Ping/Pong; `None` until the first Pong.
    pub rtt: Option<Duration>,
    /// The Peer's clock minus ours, in microseconds; `None` until measured.
    pub offset_us: Option<i64>,
}

impl Snapshot {
    /// The current Room's Invite text, if in a Room.
    pub fn invite(&self) -> Option<String> {
        match &self.phase {
            Phase::Room(room) => Some(room.invite.clone()),
            _ => None,
        }
    }
}

// One `Phase` lives in each snapshot, sent only when the Room changes.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Home,
    /// Knocking on a Room, waiting for its Room Owner.
    Joining(Joining),
    /// Why a knock or a Room ended for this joiner.
    JoinEnded(JoinOutcome),
    Room(RoomView),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Joining {
    /// When the request times out; `None` until the Room Owner has it.
    pub deadline: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinOutcome {
    Declined,
    RoomFull,
    TimedOut,
    Unreachable,
    Incompatible,
    RoomEnded,
    /// The Room Owner removed this Member.
    Removed,
    /// The Invite is wrong, reset or no longer usable.
    Refused,
    /// This Member's link was down past grace: "Disconnected from Room",
    /// with Rejoin.
    Disconnected,
}

impl JoinOutcome {
    /// The end message a close code stands for; only codes are on the wire.
    pub fn from_close(code: CloseCode) -> Self {
        match code {
            CloseCode::Declined => JoinOutcome::Declined,
            CloseCode::RoomFull => JoinOutcome::RoomFull,
            CloseCode::AdmissionTimeout => JoinOutcome::TimedOut,
            CloseCode::ProtocolIncompatible => JoinOutcome::Incompatible,
            CloseCode::RoomEnded => JoinOutcome::RoomEnded,
            CloseCode::Removed => JoinOutcome::Removed,
            CloseCode::Refused => JoinOutcome::Refused,
            CloseCode::DroppedAfterGrace => JoinOutcome::Disconnected,
            CloseCode::Leave | CloseCode::Superseded | CloseCode::InternalError => {
                JoinOutcome::Unreachable
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomView {
    /// This Peer is the Room Owner.
    pub owner: bool,
    /// Member names, Room Owner first.
    pub members: Vec<String>,
    /// The EndpointId of each entry of `members`.
    pub member_ids: Vec<EndpointId>,
    pub invite: String,
    /// Pending join requests, oldest first. Only the Room Owner has any.
    pub requests: Vec<JoinRequest>,
    /// How this Peer reaches each entry of `members`; itself is `Ok`.
    pub links: Vec<MemberLink>,
    /// Whether the connection to each entry of `members` goes through a
    /// Relay; itself and Members not yet linked are `false`.
    pub relayed: Vec<bool>,
    /// The Room Owner's link is down: the Room ends at this time unless
    /// it comes back.
    pub owner_away: Option<Duration>,
    /// Every link of this Member is down; silent redials are running.
    pub reconnecting: bool,
    /// This Peer's own id.
    pub local: Option<EndpointId>,
    /// This Peer's Share is live.
    pub sharing: bool,
    /// Live Shares of other Members.
    pub shares: Vec<ShareView>,
    /// Shares in `shares` that carry audio.
    pub audio_shares: Vec<ShareId>,
    /// Shares this Peer muted.
    pub muted_shares: Vec<ShareId>,
    /// Why the last Share or Watch failed.
    pub share_error: Option<ShareProblem>,
    /// This Peer's Share lost its audio (the loopback failed) and went on
    /// with video: the "Audio stopped" toast, until dismissed.
    pub audio_stopped: bool,
    /// A Share this Peer watched ended: the "Share ended" toast, until
    /// dismissed.
    pub share_ended: bool,
    /// The settings of this Peer's live Share.
    pub share_settings: Option<ShareSettings>,
    /// The apps this Peer's Share audio is limited to; `None` is all audio.
    pub share_audio_apps: Option<BTreeSet<AppKey>>,
    /// What this Peer's live Share captures.
    pub share_source: Option<SourceView>,
    /// Whether this Peer's own live Share is live, paused (its Source
    /// closed) or minimised.
    pub share_status: Option<ruda_proto::ShareStatus>,
    /// The state of each other Member's live Share.
    pub statuses: Vec<(EndpointId, ruda_proto::ShareStatus)>,
    /// What each other Sharer's Share captures, once it has said.
    pub sources: Vec<(EndpointId, SourceView)>,
    /// When this Peer's live Share started, on the driver's clock.
    pub share_started: Option<Duration>,
    /// Members watching this Peer's own live Share.
    pub viewers: usize,
    /// Advice about this Peer's own Share's Viewers.
    pub hint: ruda_media::SharerHint,
    /// Whether the Share dialog may offer HEVC, and why not.
    pub hevc: HevcView,
    /// Invites offered to Known Peers from this Room, by Peer.
    pub invites: Vec<(EndpointId, InviteState)>,
}

/// Whether HEVC can be the Codec of this Peer's next Share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HevcView {
    /// Every Member decodes it and this device encodes it.
    pub available: bool,
    /// This device has no hardware HEVC encode.
    pub encoder_missing: bool,
    /// Members whose caps lack hardware HEVC decode, or are not known yet.
    pub blockers: Vec<String>,
    /// Windows: the GPU could decode HEVC but the Store "HEVC Video
    /// Extensions" are missing; the tooltip links `STORE_HEVC_URL`.
    pub store_extension_missing: bool,
}

/// The Store listing of the "HEVC Video Extensions".
pub const STORE_HEVC_URL: &str = "https://apps.microsoft.com/detail/9NMZLZ57R3T7";

/// A Members sidebar row's link state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemberLink {
    #[default]
    Ok,
    /// Lost, within grace: redialing silently.
    Reconnecting,
    /// A Member↔Member link down past grace: "Can't reach <name>".
    CantReach,
}

/// What a Share captures, as a Member shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceView {
    pub kind: SourceKind,
    /// The window title or Display name.
    pub name: String,
}

/// Another Member's live Share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareView {
    pub share_id: ShareId,
    pub sharer: EndpointId,
    /// The Sharer's Profile name.
    pub name: String,
    /// This Peer receives it.
    pub watching: bool,
    /// What its tile shows while frames stop: frozen, then dimmed with
    /// "Reconnecting…". Audio follows `stall.audio_muted()`.
    pub stall: ruda_media::Tile,
    /// How much of it our path gets, as its Sharer says: a "weak
    /// connection" badge, or a paused tile.
    pub delivery: ruda_proto::Delivery,
    /// What the Sharer encodes it with now.
    pub codec: ruda_proto::Codec,
    /// Its codec is one this build does not know: the tile says "can't
    /// play this Share".
    pub unsupported: bool,
    /// Its decoder gave out: "Can't play this Share · Retry".
    pub failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareProblem {
    /// No hardware H.264 on this device.
    NoHardware,
    /// Capture or codec failed, e.g. no Screen Recording permission.
    Failed(String),
    /// The encoder kept failing: "Video encoder failed · Copy diagnostics".
    EncoderFailed(String),
    /// Capture permission was taken away mid-Share (or a Windows capture
    /// stream failed): "Screen recording permission removed · Open
    /// Settings".
    CaptureRevoked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinRequest {
    pub peer: EndpointId,
    pub name: String,
    pub deadline: Duration,
}

/// The main thread's copy of the driver state.
pub struct RoomStore {
    snapshot: Snapshot,
    clock: Box<dyn Fn() -> Duration>,
    intents: UnboundedSender<Intent>,
    glass_to_glass: BTreeMap<ShareId, Duration>,
}

impl RoomStore {
    /// `clock` reads the driver's clock: time since its origin.
    pub fn new(clock: impl Fn() -> Duration + 'static, intents: UnboundedSender<Intent>) -> Self {
        RoomStore {
            snapshot: Snapshot::default(),
            clock: Box::new(clock),
            intents,
            glass_to_glass: BTreeMap::new(),
        }
    }

    /// A decoded frame of `share_id`, captured at `capture_ts_us` on its
    /// Sharer's clock, is shown now. Diagnostics only: needs the Sharer's
    /// clock offset from Ping/Pong, and does nothing without it.
    pub fn frame_shown(&mut self, share_id: ShareId, capture_ts_us: u64) {
        let snapshot = &self.snapshot;
        let Phase::Room(room) = &snapshot.phase else {
            return;
        };
        let Some(sharer) = room.shares.iter().find(|s| s.share_id == share_id) else {
            return;
        };
        let Some(offset) = snapshot
            .diagnostics
            .iter()
            .find(|d| d.peer == sharer.sharer)
            .and_then(|d| d.offset_us)
        else {
            return;
        };
        let shown_at = (self.clock)().as_micros() as u64;
        self.glass_to_glass.insert(
            share_id,
            crate::diagnostics::glass_to_glass(capture_ts_us, shown_at, offset),
        );
    }

    /// The latest glass-to-glass of each watched Share, by its Sharer's name.
    pub fn glass_to_glass(&self) -> Vec<(String, Duration)> {
        let Phase::Room(room) = &self.snapshot.phase else {
            return Vec::new();
        };
        room.shares
            .iter()
            .filter_map(|s| Some((s.name.clone(), *self.glass_to_glass.get(&s.share_id)?)))
            .collect()
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn set_snapshot(&mut self, snapshot: Snapshot) {
        let watching: Vec<_> = match &snapshot.phase {
            Phase::Room(room) => room
                .shares
                .iter()
                .filter(|s| s.watching)
                .map(|s| s.share_id)
                .collect(),
            _ => Vec::new(),
        };
        self.glass_to_glass.retain(|id, _| watching.contains(id));
        self.snapshot = snapshot;
    }

    /// Time on the driver's clock.
    pub fn now(&self) -> Duration {
        (self.clock)()
    }

    pub fn send(&self, intent: Intent) {
        // Fails only once the driver is gone, at shutdown.
        let _ = self.intents.send(intent);
    }
}
