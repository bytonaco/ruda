//! Viewer-side loss and stall recovery. Sans-IO: the caller passes the
//! time and each frame's header.
//!
//! Loss shows as a gap in the base sequence (flag bits 4–7), never as a
//! frame-id gap: over reliable streams ids jump whenever the Sharer skips
//! frames, and a Weak Viewer gets no enhancement frames at all. A lost
//! base frame asks for an LTR-P frame when the Viewer holds an LTR frame
//! it acked, else for an IDR. Enhancement frames refer to nothing, so
//! losing one needs no recovery. A frame older than the newest decoded
//! one was overtaken by a higher-priority IDR or LTR-P frame: dropped,
//! nothing asked.

use crate::KEYFRAME_MERGE;
use ruda_proto::{KeyframeReason, VideoFrameHeader};
use std::time::Duration;

/// A live Share with no decodable frame for this long asks for one
/// `Stall` IDR.
pub const STALL_IDR_AFTER: Duration = Duration::from_secs(1);

/// What a Viewer asks its Sharer for after loss.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// `LtrRecovery`: an LTR-P frame, cheaper than an IDR.
    Ltr {
        last_good_frame_id: u64,
    },
    Keyframe(KeyframeReason),
}

/// What to do with one arrived frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    /// Hand it to the decoder; otherwise drop it, as it refers to a frame
    /// the decoder does not have.
    pub decode: bool,
    pub request: Option<Recovery>,
}

/// Base-layer loss detection for one watched Share.
#[derive(Clone, Debug, Default)]
pub struct LossRecovery {
    /// A base frame was lost: nothing decodes until an IDR or LTR-P frame.
    broken: bool,
    /// Base sequence of the newest decoded base frame.
    last_base: Option<u8>,
    /// Newest decoded frame.
    last_good: Option<u64>,
    /// An LTR frame was decoded (and acked) since the last IDR.
    has_ltr: bool,
    asked_at: Option<Duration>,
    /// This loss already asked for an LTR-P frame.
    asked_ltr: bool,
}

impl LossRecovery {
    pub fn new() -> Self {
        Self::default()
    }

    /// Judges a frame (not a probe) of the current generation.
    pub fn frame(&mut self, now: Duration, h: &VideoFrameHeader) -> Verdict {
        // Older than a frame already decoded: an IDR or LTR-P frame, sent
        // with higher priority, overtook it. The decoder has moved past
        // it, so it is dropped and nothing is lost.
        if self.last_good.is_some_and(|good| h.frame_id < good) {
            return Verdict::default();
        }
        let seq = h.base_seq();
        let decode = if h.is_keyframe() {
            true
        } else if h.refs_ltr() {
            // The Sharer only refers to LTR frames every Viewer acked.
            self.has_ltr || self.last_base.is_none()
        } else if self.broken {
            false
        } else if h.layer == 0 {
            self.last_base.is_none_or(|b| seq == (b + 1) & 0x0F)
        } else {
            self.last_base.is_none_or(|b| seq == b)
        };
        let mut verdict = Verdict {
            decode,
            request: None,
        };
        if !decode && h.layer == 0 {
            self.broken = true;
            verdict.request = self.ask(now);
        }
        verdict
    }

    /// The frame `h` decoded. Returns the frame id to ack when it is an
    /// LTR frame.
    pub fn decoded(&mut self, h: &VideoFrameHeader) -> Option<u64> {
        if h.is_keyframe() {
            self.has_ltr = false;
        }
        if h.is_keyframe() || h.refs_ltr() {
            self.broken = false;
            self.asked_ltr = false;
        }
        if h.layer == 0 {
            self.last_base = Some(h.base_seq());
        }
        self.last_good = Some(h.frame_id);
        if h.is_ltr_mark() && h.layer == 0 {
            self.has_ltr = true;
            return Some(h.frame_id);
        }
        None
    }

    /// The decoder failed on a frame: nothing decodes until an IDR. The
    /// caller asks for it itself, so this one counts as the request.
    pub fn decode_failed(&mut self, now: Duration) {
        self.broken = true;
        self.asked_at = Some(now);
    }

    /// At most one request per [`KEYFRAME_MERGE`]; an LTR-P frame first,
    /// then IDRs.
    fn ask(&mut self, now: Duration) -> Option<Recovery> {
        if self.asked_at.is_some_and(|at| now < at + KEYFRAME_MERGE) {
            return None;
        }
        self.asked_at = Some(now);
        if self.has_ltr && !self.asked_ltr {
            self.asked_ltr = true;
            if let Some(last_good_frame_id) = self.last_good {
                return Some(Recovery::Ltr { last_good_frame_id });
            }
        }
        Some(Recovery::Keyframe(KeyframeReason::Loss))
    }
}

/// The stall rule for one watched Share: while frames are expected (the
/// Share is live, its link up and the Viewer not paused), a second with
/// no decodable frame asks for one `Stall` IDR.
#[derive(Clone, Debug, Default)]
pub struct StallRecovery {
    /// Since when frames are expected, or the newest decoded frame after.
    since: Option<Duration>,
    asked: bool,
}

impl StallRecovery {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether frames should be arriving from `now` on.
    pub fn expect(&mut self, now: Duration, on: bool) {
        match (on, self.since) {
            (true, None) => {
                self.since = Some(now);
                self.asked = false;
            }
            (false, _) => self.since = None,
            (true, Some(_)) => {}
        }
    }

    /// A frame decoded at `now`.
    pub fn decoded(&mut self, now: Duration) {
        if self.since.is_some() {
            self.since = Some(now);
        }
        self.asked = false;
    }

    /// Whether to ask for a `Stall` IDR now; true once per stall.
    pub fn poll(&mut self, now: Duration) -> bool {
        let stalled = self
            .since
            .is_some_and(|since| now >= since + STALL_IDR_AFTER);
        if stalled && !self.asked {
            self.asked = true;
            return true;
        }
        false
    }
}
