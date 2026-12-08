//! Fake capture: a frame every interval of the pipeline clock, no pixels.

use crate::{Capture, Error, GpuFrame, Source};
use std::time::Duration;

pub struct FakeCapture {
    interval: Duration,
    next_due: Duration,
    next_id: u64,
    size: (u32, u32),
}

impl FakeCapture {
    pub fn new(fps: u32) -> Self {
        FakeCapture {
            interval: Duration::from_secs(1) / fps.max(1),
            next_due: Duration::ZERO,
            next_id: 0,
            size: (2560, 1440),
        }
    }

    /// Captures `source`: the frames have its size.
    pub fn of(source: &Source, fps: u32) -> Self {
        FakeCapture {
            size: source.size,
            ..Self::new(fps)
        }
    }
}

impl Capture for FakeCapture {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn poll(&mut self, now: Duration) -> Result<Option<GpuFrame>, Error> {
        if now < self.next_due {
            return Ok(None);
        }
        let missed = ((now - self.next_due).as_nanos() / self.interval.as_nanos()) as u32;
        let due = self.next_due + self.interval * missed;
        self.next_due = due + self.interval;
        let frame_id = self.next_id;
        self.next_id += 1;
        Ok(Some(GpuFrame::Fake {
            frame_id,
            capture_ts_us: due.as_micros() as u64,
        }))
    }
}
