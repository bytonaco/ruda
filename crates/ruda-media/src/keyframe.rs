use std::time::Duration;

/// Shortest gap between two requested IDRs.
pub const KEYFRAME_MERGE: Duration = Duration::from_millis(500);

/// Decides which frames are IDRs. The first frame always is; later
/// requests (subscribe, loss, stall) merge into at most one IDR per
/// [`KEYFRAME_MERGE`]. Sans-IO: the caller passes the time.
#[derive(Debug)]
pub struct KeyframeGate {
    pending: bool,
    last: Option<Duration>,
}

impl Default for KeyframeGate {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyframeGate {
    pub fn new() -> Self {
        KeyframeGate {
            pending: true,
            last: None,
        }
    }

    /// Asks for an IDR as soon as the merge window allows.
    pub fn request(&mut self) {
        self.pending = true;
    }

    /// An IDR is being sent regardless of the merge window, so none stays
    /// owed and the next request merges against `now`.
    pub fn force(&mut self, now: Duration) {
        self.pending = false;
        self.last = Some(now);
    }

    /// Asks for an IDR at once, merge window or not: a new encoder starts
    /// on one.
    pub fn reset(&mut self) {
        self.pending = true;
        self.last = None;
    }

    /// Whether a frame encoded at `now` would be an IDR, without taking it.
    pub fn due(&self, now: Duration) -> bool {
        self.pending && self.last.is_none_or(|last| now >= last + KEYFRAME_MERGE)
    }

    /// Whether the frame encoded at `now` must be an IDR.
    pub fn take(&mut self, now: Duration) -> bool {
        if self.due(now) {
            self.pending = false;
            self.last = Some(now);
            return true;
        }
        false
    }
}
