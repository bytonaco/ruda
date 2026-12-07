//! Wire types shared by every layer.

mod close;
mod control;
mod frame;
mod ids;
mod invite;
mod media;
pub mod varint;

pub use close::CloseCode;
pub use control::{
    Admitted, Caps, Codec, ControlMessage, Hello, HelloKind, KeyframeReason, PROTO, PauseReason,
    Preset, Profile, ProtoVersion, Roster, RosterEntry, ShareState, ShareStatus, Welcome,
};
pub use frame::{FrameDecoder, FrameError, MAX_CONTROL_MESSAGE, encode_frame};
pub use ids::{EndpointId, InviteToken, RoomId, ShareId};
pub use invite::{INVITE_VERSION, Invite, InviteError};
pub use media::{
    FrameFlags, MediaError, STREAM_AVATAR, STREAM_VIDEO_FRAME, VIDEO_HEADER_LEN, VideoFrameHeader,
    decode_video_frame, encode_video_frame,
};
