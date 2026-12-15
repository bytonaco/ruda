//! The transport seam. [`iroh`] implements it on iroh; `mem` gives an
//! in-memory one with virtual time for tests and `ruda-sim`.

pub mod identity;
pub mod iroh;
#[cfg(feature = "mem")]
pub mod mem;

use ruda_proto::CloseCode;
pub use ruda_proto::EndpointId as PeerId;
use std::time::Duration;

/// A connection sends a keep-alive after this long without traffic.
pub const KEEP_ALIVE: Duration = Duration::from_secs(2);
/// A connection that hears nothing for this long is lost.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("connection closed")]
    Closed,
    #[error("peer unreachable")]
    Unreachable,
    #[error("could not bind the endpoint: {0}")]
    Bind(String),
}

/// Send order on a congested link: lower goes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    Keyframe,
    Base,
    Enhancement,
}

/// How a connection currently reaches the Peer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Path {
    #[default]
    Direct,
    Relayed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub rtt: Duration,
    /// Frame bytes that reached the Peer.
    pub delivered_bytes: u64,
    /// Frames reset because they missed their deadline: a sign of
    /// congestion.
    pub resets: u64,
    /// Frames the caller reset with [`Connection::reset_frame`] because a
    /// newer one replaced them. Not a deadline miss.
    pub superseded: u64,
    pub path: Path,
}

/// A received frame and when its bytes arrived, as ages at the moment it
/// was handed over, so they hold on any clock the caller keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedFrame {
    pub bytes: Vec<u8>,
    /// How long before the hand-over its first byte arrived.
    pub first_byte_ago: Duration,
    /// How long before the hand-over its last byte arrived.
    pub last_byte_ago: Duration,
}

/// Handle to a frame passed to `send_frame`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FrameId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    /// Closed by either side with a code.
    Closed(CloseCode),
    /// Timed out or failed without a code.
    Lost,
}

/// One connection to one Peer. Every call is non-blocking.
pub trait Connection {
    fn remote_id(&self) -> PeerId;
    fn remote_relay_url(&self) -> String;
    /// Appends bytes to the ordered, reliable control channel.
    fn send_control(&mut self, bytes: &[u8]) -> Result<(), Error>;
    /// The next chunk of control bytes, in order.
    fn recv_control(&mut self) -> Option<Vec<u8>>;
    /// Sends one frame on its own stream. It is reset if it cannot be
    /// delivered within `deadline` of now. Among frames of one priority
    /// the older one is sent whole first; a higher priority goes ahead.
    fn send_frame(
        &mut self,
        bytes: Vec<u8>,
        priority: Priority,
        deadline: Duration,
    ) -> Result<FrameId, Error>;
    /// Resets a frame not yet delivered because a newer one supersedes it;
    /// counted in [`Stats::superseded`]. Does nothing once it arrived.
    fn reset_frame(&mut self, id: FrameId);
    /// The next whole frame, with when its first and last bytes arrived,
    /// stamped as they arrived.
    fn recv_frame_timed(&mut self) -> Option<ReceivedFrame>;
    fn recv_frame(&mut self) -> Option<Vec<u8>> {
        self.recv_frame_timed().map(|f| f.bytes)
    }
    /// Unreliable, unordered.
    fn send_datagram(&mut self, bytes: Vec<u8>) -> Result<(), Error>;
    fn recv_datagram(&mut self) -> Option<Vec<u8>>;
    fn stats(&self) -> Stats;
    fn close(&mut self, code: CloseCode);
    /// `Some` once the connection is closed, by either side.
    fn close_reason(&self) -> Option<CloseReason>;
}

/// The local endpoint: dials and accepts connections.
pub trait Transport {
    type Connection: Connection;
    fn local_id(&self) -> PeerId;
    /// This endpoint's home Relay.
    fn relay_url(&self) -> String;
    /// The user's own Relays are set and none is reachable: no home Relay,
    /// and no fallback to n0's.
    fn relay_unreachable(&self) -> bool {
        false
    }
    fn connect(&mut self, to: PeerId, relay_url: &str) -> Result<Self::Connection, Error>;
    fn accept(&mut self) -> Option<Self::Connection>;
}
