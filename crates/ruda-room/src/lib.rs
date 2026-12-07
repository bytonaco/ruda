//! Sans-IO Room state machine: events in, commands out.
//!
//! Time is a `Duration` from any fixed origin the driver picks. Nothing
//! here reads a clock, a socket or a random number generator.

mod joiner;
mod member;
mod owner;
mod shares;

pub use joiner::{JoinEnd, JoinEvent, JoinState, Joiner};
pub use member::{Member, MemberConfig, MemberEvent};
pub use owner::{OwnerConfig, OwnerEvent, OwnerRoom};
pub use shares::{MediaCommand, ShareError, ShareEvent, Shares};

use ruda_proto::{CloseCode, ControlMessage, EndpointId, Profile, ProtoVersion};
use std::time::Duration;

/// Most Members a Room holds, Room Owner included.
pub const MAX_MEMBERS: usize = 8;

/// How long a knock waits for the Room Owner before auto-reject.
pub const ADMISSION_TIMEOUT: Duration = Duration::from_secs(120);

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
    /// `ruda_proto::update_notice(name, app_version)`.
    NotifyIncompatible {
        peer: EndpointId,
        name: String,
        proto: ProtoVersion,
        app_version: String,
    },
    /// Drive the local media engine.
    Media(MediaCommand),
}
