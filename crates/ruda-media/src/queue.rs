//! One Viewer's frames on their way: a newer frame resets those still in
//! flight that it makes useless.

use crate::viewer::{Outgoing, SEND_DEADLINE};
use ruda_transport::{Connection, Error, FrameId, Priority};
use std::collections::VecDeque;
use std::time::Duration;

/// What a frame is to the Viewer's decoder. It sets the frame's send
/// priority and which older frames it replaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FrameKind {
    /// An IDR: decodes on its own.
    Keyframe,
    /// An LTR-P frame: refers only to an LTR frame every Viewer acked.
    LtrRecovery,
    /// A base-layer delta: later base frames refer to it.
    Base,
    /// An enhancement-layer delta: nothing refers to it.
    Enhancement,
    /// Padding that measures a paused Viewer's path.
    Probe,
}

impl FrameKind {
    /// Send order on a congested link: keyframe > base > enhancement.
    pub fn priority(self) -> Priority {
        match self {
            FrameKind::Keyframe => Priority::Keyframe,
            FrameKind::LtrRecovery | FrameKind::Base | FrameKind::Probe => Priority::Base,
            FrameKind::Enhancement => Priority::Enhancement,
        }
    }

    /// Whether this frame makes an `older` one still in flight useless.
    /// Any newer frame replaces an enhancement frame. A base frame is
    /// replaced only by an IDR or an LTR-P frame, which do not refer to it;
    /// an IDR only by a newer IDR. Probes are never part of it.
    pub fn replaces(self, older: FrameKind) -> bool {
        use FrameKind::*;
        match (self, older) {
            (Probe, _) | (_, Probe) => false,
            (_, Enhancement) | (Keyframe, _) => true,
            (LtrRecovery, Base | LtrRecovery) => true,
            _ => false,
        }
    }
}

/// The frames sent to one Viewer on one connection that may still be in
/// flight. A new connection needs a new queue: frame ids are per
/// connection.
#[derive(Debug, Default)]
pub struct ViewerQueue {
    /// Oldest first, with when each was sent.
    in_flight: VecDeque<(FrameId, FrameKind, Duration)>,
}

impl ViewerQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets the frames in flight that `out` replaces, then sends it with
    /// its priority and [`SEND_DEADLINE`].
    pub fn send(
        &mut self,
        now: Duration,
        out: Outgoing,
        conn: &mut impl Connection,
    ) -> Result<FrameId, Error> {
        // Past its deadline a frame was delivered or reset already.
        while self
            .in_flight
            .front()
            .is_some_and(|(_, _, sent)| now >= *sent + SEND_DEADLINE)
        {
            self.in_flight.pop_front();
        }
        self.in_flight.retain(|&(id, kind, _)| {
            let replaced = out.kind.replaces(kind);
            if replaced {
                conn.reset_frame(id);
            }
            !replaced
        });
        let id = conn.send_frame(out.bytes, out.kind.priority(), SEND_DEADLINE)?;
        self.in_flight.push_back((id, out.kind, now));
        Ok(id)
    }
}
