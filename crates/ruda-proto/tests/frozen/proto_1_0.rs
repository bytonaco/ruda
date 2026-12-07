//! FROZEN copy of the `proto 1.0` control wire types. Never edit: it stands in for
//! the last released minor. On a release that bumps the minor, replace this with
//! the released types and keep the older one next to it (docs/protocol.md).
#![allow(dead_code)]
use minicbor::{Decode, Decoder, Encode, Encoder, decode, encode};
use std::fmt;

macro_rules! byte_id {
    ($(#[$meta:meta])* $name:ident, $len:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub [u8; $len]);

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}(", stringify!($name))?;
                for b in &self.0[..4] {
                    write!(f, "{b:02x}")?;
                }
                write!(f, "…)")
            }
        }

        impl<C> Encode<C> for $name {
            fn encode<W: encode::Write>(
                &self,
                e: &mut Encoder<W>,
                _: &mut C,
            ) -> Result<(), encode::Error<W::Error>> {
                e.bytes(&self.0)?.ok()
            }
        }

        impl<'b, C> Decode<'b, C> for $name {
            fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
                let bytes = d.bytes()?;
                bytes
                    .try_into()
                    .map($name)
                    .map_err(|_| decode::Error::message(concat!("bad ", stringify!($name), " length")))
            }
        }
    };
}

byte_id!(
    /// A Peer's public key: its Device Identity as seen on the wire.
    EndpointId,
    32
);
byte_id!(
    /// Random id of one Room.
    RoomId,
    16
);
byte_id!(
    /// Random 128-bit secret that lets a joiner knock.
    InviteToken,
    16
);

/// Random id of one Share, picked by its Sharer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(transparent)]
pub struct ShareId(#[n(0)] pub u64);


/// `(major, minor)`. Major mismatch is incompatible; minor is additive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct ProtoVersion {
    #[n(0)]
    pub major: u16,
    #[n(1)]
    pub minor: u16,
}

/// Protocol version spoken by this build.
pub const PROTO: ProtoVersion = ProtoVersion { major: 1, minor: 0 };

/// Capability flags. Features gate on these only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(transparent)]
pub struct Caps(#[n(0)] pub u64);

impl Caps {
    pub const HEVC_DECODE: Caps = Caps(1 << 0);
    pub const HEVC_ENCODE: Caps = Caps(1 << 1);

    pub fn empty() -> Self {
        Caps(0)
    }

    pub fn contains(self, other: Caps) -> bool {
        self.0 & other.0 == other.0
    }

    /// Flags both sides have: the only ones a pair may use.
    pub fn intersect(self, other: Caps) -> Caps {
        Caps(self.0 & other.0)
    }
}

/// What a Peer shows to others. The avatar travels on its own stream.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Profile {
    #[n(0)]
    pub name: String,
}

/// First message from the dialer on a new connection.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Hello {
    #[n(0)]
    pub proto: ProtoVersion,
    #[n(1)]
    pub app_version: String,
    #[n(2)]
    pub caps: Caps,
    #[n(3)]
    pub room_id: RoomId,
    #[n(4)]
    pub kind: HelloKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum HelloKind {
    /// A joiner asks the Room Owner to be admitted.
    #[n(0)]
    Knock {
        #[n(0)]
        invite_token: InviteToken,
        #[n(1)]
        profile: Profile,
    },
}

/// Acceptor's reply to a `Hello` it does not refuse.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Welcome {
    #[n(0)]
    pub proto: ProtoVersion,
    #[n(1)]
    pub app_version: String,
    #[n(2)]
    pub caps: Caps,
}

/// One Member as the Room Owner lists it.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct RosterEntry {
    #[n(0)]
    pub endpoint_id: EndpointId,
    #[n(1)]
    pub relay_url: String,
    #[n(2)]
    pub name: String,
}

/// Full Member list from the Room Owner. `epoch` only increases.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Roster {
    #[n(0)]
    pub epoch: u64,
    #[n(1)]
    pub members: Vec<RosterEntry>,
}

/// The Room Owner let the joiner in.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Admitted {
    #[n(0)]
    pub roster: Roster,
}

/// The acceptor's refusal of a major version it cannot speak. It is
/// followed by a close with `CloseCode::ProtocolIncompatible`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Incompatible {
    #[n(0)]
    pub proto: ProtoVersion,
    #[n(1)]
    pub app_version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum ControlMessage {
    #[n(0)]
    Hello(#[n(0)] Hello),
    #[n(1)]
    Welcome(#[n(0)] Welcome),
    #[n(2)]
    Admitted(#[n(0)] Admitted),
    /// New roster snapshot for existing Members.
    #[n(3)]
    Roster(#[n(0)] Roster),
    /// A Sharer's current Share, sent directly to every Member.
    #[n(4)]
    ShareState(#[n(0)] ShareState),
    /// A Viewer asks a Sharer for its media.
    #[n(5)]
    Subscribe {
        #[n(0)]
        share_id: ShareId,
    },
    #[n(6)]
    Unsubscribe {
        #[n(0)]
        share_id: ShareId,
    },
    /// A Viewer needs an IDR to decode.
    #[n(7)]
    KeyframeRequest {
        #[n(0)]
        share_id: ShareId,
        #[n(1)]
        reason: KeyframeReason,
    },
    /// The acceptor cannot speak the dialer's major version.
    #[n(8)]
    Incompatible(#[n(0)] Incompatible),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum PauseReason {
    #[n(0)]
    SourceClosed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum ShareStatus {
    #[n(0)]
    Live,
    #[n(1)]
    Paused(#[n(0)] PauseReason),
    #[n(2)]
    Minimised,
    #[n(3)]
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum Codec {
    #[n(0)]
    H264,
    #[n(1)]
    Hevc,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum Preset {
    #[n(0)]
    Smooth,
    #[default]
    #[n(1)]
    Balanced,
    #[n(2)]
    Light,
    #[n(3)]
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum KeyframeReason {
    #[n(0)]
    Subscribe,
    #[n(1)]
    Loss,
    #[n(2)]
    Stall,
    #[n(3)]
    DecoderReset,
}

/// What a Sharer tells every Member about its Share.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct ShareState {
    #[n(0)]
    pub share_id: ShareId,
    /// Bumps on Source change; older media is dropped.
    #[n(1)]
    pub generation: u32,
    #[n(2)]
    pub state: ShareStatus,
    #[n(3)]
    pub codec: Codec,
    #[n(4)]
    pub preset: Preset,
    #[n(5)]
    pub width: u32,
    #[n(6)]
    pub height: u32,
    #[n(7)]
    pub fps: u32,
    #[n(8)]
    pub has_audio: bool,
}
