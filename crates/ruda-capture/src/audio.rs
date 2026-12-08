//! Audio capture: what a platform hands the Share's audio pipeline.
//!
//! Capture always delivers 48 kHz stereo `f32`, interleaved: a platform
//! whose device runs at another rate resamples with [`Resampler`] first.

use crate::Error;
use std::time::Duration;

/// Samples per second, per channel.
pub const SAMPLE_RATE: u32 = 48_000;
/// Interleaved channels.
pub const CHANNELS: usize = 2;

/// Some captured audio.
#[derive(Clone, Debug, PartialEq)]
pub struct PcmChunk {
    /// When the first sample was captured, on the Sharer's pipeline clock:
    /// the clock the video frames' `capture_ts_us` is on.
    pub capture_ts_us: u64,
    /// Interleaved stereo at [`SAMPLE_RATE`].
    pub samples: Vec<f32>,
}

impl PcmChunk {
    /// How long the chunk plays.
    pub fn duration(&self) -> Duration {
        Duration::from_micros(
            (self.samples.len() / CHANNELS) as u64 * 1_000_000 / u64::from(SAMPLE_RATE),
        )
    }
}

/// A running capture of the system's audio, minus Rudá's own.
pub trait AudioCapture: Send {
    /// Everything captured since the last poll, oldest first. `now` is the
    /// pipeline clock. Never blocks.
    fn poll(&mut self, now: Duration) -> Result<Vec<PcmChunk>, Error>;
}

/// Turns interleaved stereo from one sample rate into another by linear
/// interpolation. Keeps state between calls, so chunk edges are seamless.
#[derive(Clone, Debug)]
pub struct Resampler {
    /// Input frames to advance per output frame.
    step: f64,
    /// Where the next output frame sits, in input frames from the start of
    /// the next input. -1 is the last frame of the previous input.
    pos: f64,
    last: [f32; CHANNELS],
}

impl Resampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        Resampler {
            step: f64::from(from_rate.max(1)) / f64::from(to_rate.max(1)),
            pos: 0.0,
            last: [0.0; CHANNELS],
        }
    }

    /// Whether the rates differ at all.
    pub fn is_identity(&self) -> bool {
        (self.step - 1.0).abs() < f64::EPSILON
    }

    /// Resamples `input` (interleaved stereo), appending to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let frames = input.len() / CHANNELS;
        if frames == 0 {
            return;
        }
        if self.is_identity() {
            out.extend_from_slice(&input[..frames * CHANNELS]);
            return;
        }
        let frame = |i: i64, c: usize| -> f32 {
            if i < 0 {
                self.last[c]
            } else {
                input[i as usize * CHANNELS + c]
            }
        };
        let mut produced = Vec::new();
        let mut pos = self.pos;
        while (pos.floor() as i64) + 1 < frames as i64 {
            let i = pos.floor() as i64;
            let frac = (pos - i as f64) as f32;
            for c in 0..CHANNELS {
                let (a, b) = (frame(i, c), frame(i + 1, c));
                produced.push(a + (b - a) * frac);
            }
            pos += self.step;
        }
        out.extend(produced);
        self.pos = pos - frames as f64;
        for c in 0..CHANNELS {
            self.last[c] = input[(frames - 1) * CHANNELS + c];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| [i as f32, -(i as f32)]).collect()
    }

    #[test]
    fn same_rate_passes_through() {
        let mut r = Resampler::new(48_000, 48_000);
        let mut out = Vec::new();
        r.process(&ramp(100), &mut out);
        assert_eq!(out, ramp(100));
    }

    #[test]
    fn rates_scale_the_length() {
        for (from, to) in [(44_100, 48_000), (96_000, 48_000), (24_000, 48_000)] {
            let mut r = Resampler::new(from, to);
            let mut out = Vec::new();
            // One second in 10 ms pieces.
            for _ in 0..100 {
                r.process(&ramp(from as usize / 100), &mut out);
            }
            let frames = out.len() / CHANNELS;
            assert!(
                frames.abs_diff(to as usize) <= 2,
                "{from} to {to} gave {frames} frames"
            );
        }
    }

    #[test]
    fn a_ramp_stays_a_ramp_across_chunk_edges() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        let whole = ramp(4410);
        for piece in whole.chunks(441 * CHANNELS) {
            r.process(piece, &mut out);
        }
        // Left channel rises monotonically and evenly.
        let left: Vec<f32> = out.iter().step_by(CHANNELS).copied().collect();
        let step = 44_100.0 / 48_000.0;
        for pair in left.windows(2) {
            assert!((pair[1] - pair[0] - step as f32).abs() < 1e-3);
        }
    }

    #[test]
    fn chunk_duration() {
        let chunk = PcmChunk {
            capture_ts_us: 0,
            samples: vec![0.0; 960],
        };
        assert_eq!(chunk.duration(), Duration::from_millis(10));
    }
}
