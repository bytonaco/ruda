//! One Viewer's frames on their way: a newer frame resets those still in
//! flight that it makes useless.

use crate::viewer::{Outgoing, SEND_DEADLINE};
use ruda_transport::{Connection, Error, FrameId, Priority};
use std::collections::VecDeque;
use std::time::Duration;

/// Longest an IDR or LTR-P frame may take to be delivered, whatever its
/// size: past this the link cannot carry it in time to be of use.
pub const MAX_RECOVERY_DEADLINE: Duration = Duration::from_secs(1);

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

    /// An IDR or LTR-P frame: what a Viewer recovers from loss or a stall
    /// with.
    pub fn is_recovery(self) -> bool {
        matches!(self, FrameKind::Keyframe | FrameKind::LtrRecovery)
    }

    /// How long a frame of `bytes` may take to be delivered to a Viewer
    /// whose path carries `estimate_bps` with a round trip of `rtt`.
    /// Deltas and probes get [`SEND_DEADLINE`]. An IDR or LTR-P frame
    /// gets one and a half times its time on the wire at that rate plus
    /// the round trip, never less than [`SEND_DEADLINE`] nor more than
    /// [`MAX_RECOVERY_DEADLINE`]: a large one on a slow path would
    /// otherwise always be reset and asked for again.
    pub fn deadline(self, bytes: usize, estimate_bps: u32, rtt: Duration) -> Duration {
        if !self.is_recovery() {
            return SEND_DEADLINE;
        }
        let wire = bytes as f64 * 8.0 / f64::from(estimate_bps.max(1));
        let needed = Duration::from_secs_f64(wire * 1.5) + rtt;
        needed.clamp(SEND_DEADLINE, MAX_RECOVERY_DEADLINE)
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
    /// Oldest first.
    in_flight: VecDeque<InFlight>,
}

#[derive(Debug)]
struct InFlight {
    id: FrameId,
    kind: FrameKind,
    /// When its deadline passes.
    until: Duration,
    /// An IDR or LTR-P frame given longer than [`SEND_DEADLINE`] for its
    /// size.
    large: bool,
}

impl ViewerQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets the frames in flight that `out` replaces, then sends it with
    /// its priority and deadline.
    pub fn send(
        &mut self,
        now: Duration,
        out: Outgoing,
        conn: &mut impl Connection,
    ) -> Result<FrameId, Error> {
        // Past its deadline a frame was delivered or reset already.
        self.in_flight.retain(|f| now < f.until);
        self.in_flight.retain(|f| {
            let replaced = out.kind.replaces(f.kind);
            if replaced {
                conn.reset_frame(f.id);
            }
            !replaced
        });
        let deadline = self.waiting(now, out.kind) + out.deadline;
        let id = conn.send_frame(out.bytes, out.kind.priority(), deadline)?;
        self.in_flight.push_back(InFlight {
            id,
            kind: out.kind,
            until: now + deadline,
            large: out.kind.is_recovery() && out.deadline > SEND_DEADLINE,
        });
        Ok(id)
    }

    /// How long a frame of `kind` sent now may wait behind a large IDR or
    /// LTR-P frame still in flight, which goes first: until that one's
    /// deadline. Its own deadline counts from then, else the frames that
    /// refer to the IDR would be reset behind it and the Viewer would ask
    /// for another.
    fn waiting(&self, now: Duration, kind: FrameKind) -> Duration {
        if matches!(kind, FrameKind::Keyframe | FrameKind::Probe) {
            return Duration::ZERO;
        }
        self.in_flight
            .iter()
            .filter(|f| f.large)
            .map(|f| f.until.saturating_sub(now))
            .max()
            .unwrap_or_default()
    }
}
