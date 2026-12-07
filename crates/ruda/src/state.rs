//! What the UI sees of the Room driver, and what it asks of it (ADR 0003).
//!
//! The driver sends a [`Snapshot`] over a channel whenever it changes; the
//! main thread keeps the latest in a [`RoomStore`] entity and sends
//! [`Intent`]s back. Times are offsets from the driver's origin `Instant`.

use ruda_proto::{CloseCode, EndpointId, Invite};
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
    /// Room Owner: remove a Member from the Room.
    Remove(EndpointId),
    /// Room Owner: replace the Invite; the old one stops working.
    ResetInvite,
    /// Cancel a knock, leave or end the Room, or dismiss a join outcome.
    Leave,
    /// Out of the Room after grace: knock again with the stored Invite.
    Rejoin,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub phase: Phase,
    /// The transport could not start.
    pub offline: Option<String>,
    /// "<name> uses Rudá X.Y · update", after a version refusal on either side.
    pub notice: Option<String>,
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
    /// The Room Owner's link is down: the Room ends at this time unless
    /// it comes back.
    pub owner_away: Option<Duration>,
    /// Every link of this Member is down; silent redials are running.
    pub reconnecting: bool,
}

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
