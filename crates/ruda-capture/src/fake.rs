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

/// Fake audio capture: a 440 Hz tone, cut into chunks as the pipeline
/// clock advances.
pub struct FakeAudioCapture {
    /// Samples per channel delivered so far.
    delivered: u64,
}

impl FakeAudioCapture {
    pub fn new() -> Self {
        FakeAudioCapture { delivered: 0 }
    }
}

impl Default for FakeAudioCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl crate::audio::AudioCapture for FakeAudioCapture {
    fn poll(&mut self, now: Duration) -> Result<Vec<crate::audio::PcmChunk>, Error> {
        use crate::audio::{CHANNELS, PcmChunk, SAMPLE_RATE};
        let due = (now.as_micros() as u64) * u64::from(SAMPLE_RATE) / 1_000_000;
        if due <= self.delivered {
            return Ok(Vec::new());
        }
        let first = self.delivered;
        let samples = (first..due)
            .flat_map(|i| {
                let t = i as f32 / SAMPLE_RATE as f32;
                let s = (t * 440.0 * std::f32::consts::TAU).sin() * 0.5;
                [s; CHANNELS]
            })
            .collect();
        self.delivered = due;
        Ok(vec![PcmChunk {
            capture_ts_us: first * 1_000_000 / u64::from(SAMPLE_RATE),
            samples,
        }])
    }
}
