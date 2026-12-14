//! The kept frame: the last captured frame of a live Share, held so the
//! Sharer can encode it again when capture has nothing new. Capture only
//! delivers a frame when the screen changes, so without it a still Share
//! could not answer a new Viewer, a keyframe request or a recovery.

use ruda_capture::GpuFrame;
use std::time::Duration;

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
    /// Frames in a row the encoder dropped since it last took one or a
    /// new frame was captured.
    dropped: u32,
}

impl KeptFrame {
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps a frame captured and encoded at `now` in place of the old one
    /// and returns it ready to encode.
    pub fn keep(&mut self, mut frame: GpuFrame, now: Duration) -> GpuFrame {
        self.last_at = Some(now);
        self.dropped = 0;
        let id = match self.last_id {
            Some(last) => frame.frame_id().max(last + 1),
            None => frame.frame_id(),
        };
        frame.set_frame_id(id);
        self.last_id = Some(id);
        self.frame = Some(frame.clone());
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
        Some(frame)
    }

    /// Lets the frame go: it no longer shows the Source as it is, or the
    /// encoder could not take it (Change Source, resize, device loss, end).
    pub fn clear(&mut self) {
        self.frame = None;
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

    /// Whether the encoder has been given nothing for at least `interval`
    /// by `now`: capture has gone quiet, so a repeat takes no new frame's
    /// place.
    pub fn quiet(&self, now: Duration, interval: Duration) -> bool {
        self.last_at
            .is_none_or(|at| now.saturating_sub(at) >= interval)
    }
}
