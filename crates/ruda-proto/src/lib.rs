//! Wire types shared by every layer.

mod close;
mod control;
mod frame;
mod ids;
mod invite;
pub mod varint;

pub use close::CloseCode;
pub use control::{
    Admitted, Caps, ControlMessage, Hello, HelloKind, PROTO, Profile, ProtoVersion, Roster,
    RosterEntry, Welcome,
};
pub use frame::{FrameDecoder, FrameError, MAX_CONTROL_MESSAGE, encode_frame};
pub use ids::{EndpointId, InviteToken, RoomId};
pub use invite::{INVITE_VERSION, Invite, InviteError};
