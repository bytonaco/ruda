//! Frame pacing for capture APIs that deliver at the display's refresh
//! rate (Windows.Graphics.Capture before 24H2 has no frame interval).

use std::time::Duration;

/// Admits frames at up to a target rate. Frames come on the display's
/// refresh, so each is admitted if it is due within a quarter interval;
/// the schedule restarts after a still screen instead of bursting.
#[derive(Clone, Debug)]
pub struct Pacer {
    interval: Duration,
    next: Option<Duration>,
}

impl Pacer {
    pub fn new(fps: u32) -> Self {
        Pacer {
            interval: Duration::from_secs(1) / fps.max(1),
            next: None,
        }
    }

    /// Whether a frame that arrived at `now` should go on.
    pub fn admit(&mut self, now: Duration) -> bool {
        let next = match self.next {
            Some(next) if now + self.interval / 4 < next => return false,
            // Fell behind (a still screen): pace from this frame.
            Some(next) if now <= next + self.interval => next,
            _ => now,
        };
        self.next = Some(next + self.interval);
        true
    }
}
