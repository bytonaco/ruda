//! Control messages. Indexed fields: never reuse or renumber an index.

use crate::{EndpointId, InviteToken, RoomId};
use minicbor::{Decode, Encode};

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
}
