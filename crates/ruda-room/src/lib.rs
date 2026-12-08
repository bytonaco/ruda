//! Sans-IO Room state machine: events in, commands out.
//!
//! Time is a `Duration` from any fixed origin the driver picks. Nothing
//! here reads a clock, a socket or a random number generator.

mod joiner;
mod member;
mod owner;
mod shares;

pub use joiner::{JoinEnd, JoinEvent, JoinState, Joiner};
pub use member::{Member, MemberConfig, MemberEvent, MemberStatus, PeerLink};
pub use owner::{OwnerConfig, OwnerEvent, OwnerRoom};
pub use shares::{MediaCommand, ShareError, ShareEvent, Shares};

use ruda_proto::{CloseCode, ControlMessage, EndpointId, Profile, ProtoVersion};
use std::time::Duration;

/// Most Members a Room holds, Room Owner included.
pub const MAX_MEMBERS: usize = 8;

/// How long a knock waits for the Room Owner before auto-reject.
pub const ADMISSION_TIMEOUT: Duration = Duration::from_secs(120);

/// How long a dropped link may stay down before it counts as gone: the
/// Room Owner drops the Member, or a Member stops waiting for the Room Owner.
pub const GRACE: Duration = Duration::from_secs(30);

/// How long to wait before redial number `attempt` (from 0) of a lost
/// link: 0.5, 1, 2, 4, then 5 s.
pub fn redial_delay(attempt: u32) -> Duration {
    match attempt {
        0 => Duration::from_millis(500),
        1 => Duration::from_secs(1),
        2 => Duration::from_secs(2),
        3 => Duration::from_secs(4),
        _ => Duration::from_secs(5),
    }
}

/// The remote end of a connection, as the transport reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub id: EndpointId,
    pub relay_url: String,
}

/// What the driver must do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Dial a Peer.
    Connect { to: EndpointId, relay_url: String },
    /// Send a control message on the connection to `to`.
    Send { to: EndpointId, msg: ControlMessage },
    /// Send this Peer's avatar, if it has one, to `to` on its own uni
    /// stream. The Room keeps no image bytes: the driver does.
    SendAvatar { to: EndpointId },
    /// Close the connection to `to`.
    Close { to: EndpointId, code: CloseCode },
    /// Show the Room Owner a join request.
    AskOwner {
        peer: EndpointId,
        profile: Profile,
        deadline: Duration,
    },
    /// Remove a join request from the Room Owner's view.
    DropRequest { peer: EndpointId },
    /// A knock was refused for its protocol major; show
    /// "<name> uses Rudá X.Y · update", `X.Y` from `ruda_proto::short_version`.
    NotifyIncompatible {
        peer: EndpointId,
        name: String,
        proto: ProtoVersion,
        app_version: String,
    },
    /// Drive the local media engine.
    Media(MediaCommand),
}
