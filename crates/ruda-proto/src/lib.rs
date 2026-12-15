//! Wire types shared by every layer.

mod avatar;
mod bytes;
mod close;
mod compat;
mod control;
mod datagram;
mod frame;
mod ids;
mod invite;
mod limits;
mod media;
mod name;
mod ping;
pub mod varint;

pub use avatar::{
    AVATAR_SIZE, AvatarError, MAX_AVATAR_JPEG, decode_avatar_stream, encode_avatar_clear,
    encode_avatar_stream, is_avatar_clear,
};
pub use close::CloseCode;
pub use compat::{Compat, negotiate, short_version};
pub use control::{
    Admitted, Caps, Codec, ControlMessage, Delivery, Hello, HelloKind, Incompatible,
    KeyframeReason, PROTO, PauseReason, Preset, Profile, ProtoVersion, Roster, RosterEntry,
    ShareSource, ShareState, ShareStatus, SourceKind, Welcome,
};
pub use datagram::{
    AudioPacket, DATAGRAM_AUDIO, DATAGRAM_FEEDBACK, DATAGRAM_PING, DATAGRAM_PONG, Feedback,
    FrameReport, MAX_AUDIO_PACKET, MAX_FEEDBACK_FRAMES, decode_audio, decode_feedback,
    encode_audio, encode_feedback,
};
pub use frame::{FrameDecoder, FrameError, MAX_CONTROL_MESSAGE, encode_frame};
pub use ids::{EndpointId, InviteToken, RoomId, ShareId};
pub use invite::{INVITE_VERSION, Invite, InviteError};
pub use limits::{
    CLOSE_AFTER_BREACHES, FORGIVE_BREACH_AFTER, MAX_AVATAR, MAX_DATAGRAM, MAX_INCOMING_UNI_STREAMS,
    MAX_VIDEO_FRAME, RecvLimits, Verdict,
};
pub use media::{
    FrameFlags, MediaError, STREAM_AVATAR, STREAM_VIDEO_FRAME, VIDEO_HEADER_LEN, VideoFrameHeader,
    decode_video_frame, encode_video_frame,
};
pub use name::{
    MAX_NAME_GRAPHEMES, MAX_SOURCE_NAME_GRAPHEMES, initials, normalize_name, normalize_source_name,
};
pub use ping::{
    Datagram, clock_offset_us, decode_datagram, encode_ping, encode_pong, round_trip_us,
};
