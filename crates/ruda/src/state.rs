//! What the UI sees of the Room driver, and what it asks of it (ADR 0003).
//!
//! The driver sends a [`Snapshot`] over a channel whenever it changes; the
//! main thread keeps the latest in a [`RoomStore`] entity and sends
//! [`Intent`]s back. Times are offsets from the driver's origin `Instant`.

use ruda_proto::{CloseCode, EndpointId, Invite, ShareId};
use std::collections::BTreeMap;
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
    /// Share the main Display with the Room.
    ShareScreen,
    StopSharing,
    /// Start or stop receiving another Member's Share.
    Watch(ShareId),
    Unwatch(ShareId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub phase: Phase,
    /// The transport could not start.
    pub offline: Option<String>,
    /// "<name> uses Rudá X.Y · update", after a version refusal on either side.
    pub notice: Option<String>,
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

impl Snapshot {
    /// The current Room's Invite text, if in a Room.
    pub fn invite(&self) -> Option<String> {
        match &self.phase {
            Phase::Room(room) => Some(room.invite.clone()),
            _ => None,
        }
    }
}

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
            CloseCode::Leave
            | CloseCode::DroppedAfterGrace
            | CloseCode::Superseded
            | CloseCode::InternalError => JoinOutcome::Unreachable,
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
    /// This Peer's own id.
    pub local: Option<EndpointId>,
    /// This Peer's Share is live.
    pub sharing: bool,
    /// Live Shares of other Members.
    pub shares: Vec<ShareView>,
    /// Why the last Share or Watch failed.
    pub share_error: Option<ShareProblem>,
    /// Invites offered to Known Peers from this Room, by Peer.
    pub invites: Vec<(EndpointId, InviteState)>,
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareProblem {
    /// No hardware H.264 on this device.
    NoHardware,
    /// Capture or codec failed, e.g. no Screen Recording permission.
    Failed(String),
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
}

impl RoomStore {
    /// `clock` reads the driver's clock: time since its origin.
    pub fn new(clock: impl Fn() -> Duration + 'static, intents: UnboundedSender<Intent>) -> Self {
        RoomStore {
            snapshot: Snapshot::default(),
            clock: Box::new(clock),
            intents,
        }
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn set_snapshot(&mut self, snapshot: Snapshot) {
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
