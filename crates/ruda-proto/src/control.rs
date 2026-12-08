//! Control messages. Indexed fields: never reuse or renumber an index.

use crate::{EndpointId, Invite, InviteToken, RoomId, ShareId};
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
    /// An admitted Member redials the Room Owner within the grace period.
    /// No token: its key is already in the roster.
    #[n(1)]
    Resume {
        /// Epoch of the latest roster the Member holds.
        #[n(0)]
        roster_epoch: u64,
    },
    /// A Member dials another Member listed in the Room Owner's roster.
    #[n(2)]
    Mesh {
        /// Epoch of the roster the dialer saw the acceptor in.
        #[n(0)]
        roster_epoch: u64,
    },
    /// A Room Owner offers a Known Peer an Invite. The acceptor acks with
    /// `Welcome`, the dialer closes with `Leave`, and the acceptor decides
    /// whether to knock. A dialer that is not the acceptor's Known Peer is
    /// closed with `Refused`.
    #[n(3)]
    InviteOffer {
        #[n(0)]
        invite: Invite,
        /// The Room Owner's Profile, so the recipient sees who invited them.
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
    /// A Peer's own Profile name, sent on connect and whenever it changes.
    /// The avatar follows on its own uni stream.
    #[n(9)]
    Profile(#[n(0)] Profile),
    /// A Sharer tells one Viewer how much of its Share that Viewer's path
    /// gets, on every change.
    #[n(10)]
    Delivery {
        #[n(0)]
        share_id: ShareId,
        #[n(1)]
        delivery: Delivery,
    },
    /// What a Sharer's Share captures, sent to every Member right after the
    /// `ShareState` of the same generation.
    #[n(11)]
    ShareSource(#[n(0)] ShareSource),
    /// A Member's home Relay changed: sent to the Room Owner, which
    /// updates the roster entry and resends the roster.
    #[n(12)]
    RelayChanged {
        #[n(0)]
        url: String,
    },
    /// A Viewer lost a base-layer frame and asks for an LTR-P frame that
    /// refers only to an LTR frame it has acked. `last_good_frame_id` is
    /// the newest frame it decoded.
    #[n(13)]
    LtrRecovery {
        #[n(0)]
        share_id: ShareId,
        #[n(1)]
        last_good_frame_id: u64,
    },
    /// A Viewer decoded an LTR-marked frame; the Sharer may refer to it in
    /// a recovery once every Viewer has acked it.
    #[n(14)]
    LtrAck {
        #[n(0)]
        share_id: ShareId,
        #[n(1)]
        frame_id: u64,
    },
    /// A Peer's capabilities changed, e.g. its HEVC decode failed: the
    /// full new set. Sent to every linked Peer.
    #[n(15)]
    CapsChanged {
        #[n(0)]
        caps: Caps,
    },
}

/// How much of a Share one Viewer gets, as its Sharer measures the path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum Delivery {
    /// Every frame.
    #[default]
    #[n(0)]
    Full,
    /// Base layer only: "weak connection".
    #[n(1)]
    Weak,
    /// Base layer only, and base frames miss their deadline: "very weak".
    #[n(2)]
    VeryWeak,
    /// No video, only metadata, while the path is probed: "Connection too
    /// slow for this Share".
    #[n(3)]
    Paused,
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

/// The video codec of a Share.
///
/// An index this build does not know decodes as [`Codec::Unknown`] instead
/// of failing the whole `ShareState`: the Viewer shows "can't play this
/// Share" on that tile. `Unknown` is never sent; it encodes as the reserved
/// index 255.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Unknown,
}

impl<C> Encode<C> for Codec {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut minicbor::Encoder<W>,
        _: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.u8(match self {
            Codec::H264 => 0,
            Codec::Hevc => 1,
            Codec::Unknown => 255,
        })?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for Codec {
    fn decode(d: &mut minicbor::Decoder<'b>, _: &mut C) -> Result<Self, minicbor::decode::Error> {
        Ok(match d.u32()? {
            0 => Codec::H264,
            1 => Codec::Hevc,
            _ => Codec::Unknown,
        })
    }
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

/// What a Source is: a whole Display or one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum SourceKind {
    #[n(0)]
    Display,
    #[n(1)]
    Window,
}

/// The Source of a Share, as Members show it. The name is the window title
/// or Display name; receivers normalise it again.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct ShareSource {
    #[n(0)]
    pub share_id: ShareId,
    /// The `ShareState` generation this Source goes with.
    #[n(1)]
    pub generation: u32,
    #[n(2)]
    pub kind: SourceKind,
    #[n(3)]
    pub name: String,
}
