//! The kept frame: the last captured frame of a live Share, held so the
//! Sharer can encode it again when capture has nothing new. Capture only
//! delivers a frame when the screen changes, so without it a still Share
//! could not answer a new Viewer, a keyframe request or a recovery.

use ruda_capture::GpuFrame;
use std::time::Duration;

/// How often a still, watched Share encodes its kept frame again on the
/// base layer, well under [`STALL_UI_AFTER`](crate::STALL_UI_AFTER): its
/// Viewers then tell a still screen from a stalled one, with no protocol
/// change.
pub const IDLE_REPEAT: Duration = Duration::from_millis(500);

/// How long after a change a still picture is refined at most: the time
/// since the last captured frame, or the last IDR.
pub const REFINE_LIMIT: Duration = Duration::from_secs(1);

/// Frame intervals of the preset's fps capture must be quiet before a
/// refine or idle repeat: content slower than the fps (a scroll at 12
/// fps on a 30 fps preset) is not refined between its own frames.
pub const SETTLE_INTERVALS: u32 = 3;

/// An encoded frame of at most this many bytes is tiny: encoding the
/// picture again changes next to nothing. Repeats of a converged picture
/// were 84 to 150 bytes on VideoToolbox at 1080p.
pub const TINY_FRAME: usize = 512;

/// Refinement ends early after this many tiny repeats in a row, so a
/// tiny frame on one temporal layer alone does not end it.
pub const TINY_RUN: u32 = 3;

/// Why the kept frame is encoded again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    /// An IDR is owed: a new Viewer, a keyframe request, an encoder that
    /// was recreated or switched, a restored Source.
    Keyframe,
    /// A Viewer asked for an LTR-P frame.
    Recovery,
    /// The encoder dropped the last frame it was given and nothing newer
    /// has come: the Viewers would stay a change behind a still screen.
    Dropped,
    /// The screen settled: the kept frame is encoded again at the frame
    /// rate so the encoder sharpens it, until its frames are tiny or
    /// [`REFINE_LIMIT`] passes.
    Refine,
    /// The screen is still: nothing is owed, but the Viewers' stall watch
    /// needs a frame (see [`IDLE_REPEAT`]).
    Idle,
}

/// How many times in a row the kept frame is encoded again after the
/// encoder dropped it, so an encoder that refuses it cannot spin.
pub const REDO_LIMIT: u32 = 3;

/// The last captured frame, and the frame ids the encoder is given.
///
/// Every frame the encoder sees goes through [`keep`](Self::keep) or
/// [`repeat`](Self::repeat), so ids stay unique and increasing across
/// repeats: a repeat takes the next id, and a captured frame whose id it
/// took moves past it.
#[derive(Debug, Default)]
pub struct KeptFrame {
    frame: Option<GpuFrame>,
    last_id: Option<u64>,
    /// When the encoder was last given a frame, captured or repeated.
    last_at: Option<Duration>,
    /// When the encoder was last given a captured frame.
    last_captured: Option<Duration>,
    /// Frames in a row the encoder dropped since it last took one or a
    /// new frame was captured.
    dropped: u32,
    /// When the encoder last put out a base-layer frame: a Viewer on the
    /// base layer only sees nothing else.
    last_base: Option<Duration>,
    /// The kept frame is being refined.
    refine: Option<Refining>,
    /// The frame last given to the encoder was a repeat.
    repeated: bool,
}

/// A refinement under way.
#[derive(Debug, Clone, Copy)]
struct Refining {
    /// The last captured frame or IDR: when the picture became worth
    /// refining.
    since: Duration,
    /// Tiny repeats in a row.
    tiny: u32,
}

impl KeptFrame {
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps a frame captured and encoded at `now` in place of the old one
    /// and returns it ready to encode.
    pub fn keep(&mut self, mut frame: GpuFrame, now: Duration) -> GpuFrame {
        self.last_at = Some(now);
        self.last_captured = Some(now);
        self.dropped = 0;
        let id = match self.last_id {
            Some(last) => frame.frame_id().max(last + 1),
            None => frame.frame_id(),
        };
        frame.set_frame_id(id);
        self.last_id = Some(id);
        self.frame = Some(frame.clone());
        self.refine = Some(Refining {
            since: now,
            tiny: 0,
        });
        self.repeated = false;
        frame
    }

    /// The kept frame again, as a new frame captured at `now`; `None` if
    /// none is kept.
    pub fn repeat(&mut self, now: Duration) -> Option<GpuFrame> {
        let mut frame = self.frame.clone()?;
        let id = self.last_id.map_or(0, |last| last + 1);
        frame.set_frame_id(id);
        frame.set_capture_ts_us(now.as_micros() as u64);
        self.last_id = Some(id);
        self.last_at = Some(now);
        self.repeated = true;
        Some(frame)
    }

    /// Lets the frame go: it no longer shows the Source as it is, or the
    /// encoder could not take it (Change Source, resize, device loss, end).
    pub fn clear(&mut self) {
        self.frame = None;
        self.refine = None;
        self.dropped = 0;
    }

    /// The encoder dropped the frame it was last given.
    pub fn dropped(&mut self) {
        self.dropped += 1;
    }

    /// The encoder took the frame it was last given.
    pub fn accepted(&mut self) {
        self.dropped = 0;
    }

    /// Whether the encoder dropped the last frame and may be given the
    /// kept one again.
    pub fn redo_due(&self) -> bool {
        self.frame.is_some() && (1..=REDO_LIMIT).contains(&self.dropped)
    }

    pub fn is_kept(&self) -> bool {
        self.frame.is_some()
    }

    /// The encoder put out a base-layer frame at `now`, captured or
    /// repeated.
    pub fn base_encoded(&mut self, now: Duration) {
        self.last_base = Some(now);
    }

    /// The encoder put out a frame of `bytes` at `now`. An IDR makes the
    /// picture worth refining again; a run of [`TINY_RUN`] tiny repeats
    /// ends refinement.
    pub fn encoded(&mut self, now: Duration, keyframe: bool, bytes: usize) {
        if keyframe {
            self.refine = Some(Refining {
                since: now,
                tiny: 0,
            });
            return;
        }
        let Some(refine) = &mut self.refine else {
            return;
        };
        if !self.repeated {
            return;
        }
        if bytes <= TINY_FRAME {
            refine.tiny += 1;
            if refine.tiny >= TINY_RUN {
                self.refine = None;
            }
        } else {
            refine.tiny = 0;
        }
    }

    /// Whether the kept frame is due again at `now` to sharpen it: it
    /// changed or was sent as an IDR less than [`REFINE_LIMIT`] ago, its
    /// repeats are not tiny yet, and the encoder took the last frame it
    /// was given (a dropped one is [`redo_due`](Self::redo_due) instead).
    pub fn refine_due(&self, now: Duration) -> bool {
        self.is_kept()
            && self.dropped == 0
            && self
                .refine
                .is_some_and(|r| now.saturating_sub(r.since) < REFINE_LIMIT)
    }

    /// Whether the kept frame is due again at `now` only to show it is
    /// still there: no base-layer frame for [`IDLE_REPEAT`]. Repeating on
    /// the enhancement layer is not enough, so a repeat that lands there
    /// is followed by another a frame interval later.
    pub fn idle_due(&self, now: Duration) -> bool {
        self.is_kept()
            && self
                .last_base
                .is_none_or(|at| now.saturating_sub(at) >= IDLE_REPEAT)
    }

    /// Whether the encoder has been given nothing for at least `interval`
    /// by `now`: capture has gone quiet, so a repeat takes no new frame's
    /// place.
    pub fn quiet(&self, now: Duration, interval: Duration) -> bool {
        self.last_at
            .is_none_or(|at| now.saturating_sub(at) >= interval)
    }

    /// Whether capture has had nothing new for [`SETTLE_INTERVALS`] frame
    /// intervals of `interval` by `now`: the picture has settled, and a
    /// refine or idle repeat is no longer just a gap between frames.
    pub fn settled(&self, now: Duration, interval: Duration) -> bool {
        self.last_captured
            .is_none_or(|at| now.saturating_sub(at) >= interval * SETTLE_INTERVALS)
    }
}
