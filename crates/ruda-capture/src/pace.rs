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
    /// A frame was rejected or lost and nothing newer has come: it is
    /// owed once the schedule reaches `next`.
    held: bool,
}

impl Pacer {
    pub fn new(fps: u32) -> Self {
        Pacer {
            interval: Duration::from_secs(1) / fps.max(1),
            next: None,
            held: false,
        }
    }

    /// Whether a frame that arrived at `now` should go on.
    pub fn admit(&mut self, now: Duration) -> bool {
        let next = match self.next {
            Some(next) if now + self.interval / 4 < next => {
                self.held = true;
                return false;
            }
            // Fell behind (a still screen): pace from this frame.
            Some(next) if now <= next + self.interval => next,
            _ => now,
        };
        self.next = Some(next + self.interval);
        // A newer frame goes on: it supersedes one that was held.
        self.held = false;
        true
    }

    /// A frame [`admit`](Self::admit) let through was lost afterwards (no
    /// texture was free): it is owed like a rejected one.
    pub fn lost(&mut self) {
        self.held = true;
    }

    /// Whether the frame held back is due at `now`. The display only
    /// delivers on a change, so a rejected frame with nothing after it
    /// would never go; it goes at the next slot, less than a frame
    /// interval after it arrived. True once, and the slot is spent.
    pub fn release(&mut self, now: Duration) -> bool {
        match self.next {
            Some(next) if self.held && now >= next => {
                self.held = false;
                self.next = Some(next + self.interval);
                true
            }
            _ => false,
        }
    }
}
