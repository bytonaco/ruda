//! Windows and macOS Sharers speak one audio format. The two captures differ
//! in how they hand over samples (the Core Audio tap resamples a 44.1 kHz
//! device in odd-sized callbacks; WASAPI loopback gives 48 kHz packets and
//! none at all while nothing plays), yet both reach a Viewer the same way:
//! `AudioSend` cuts 10 ms frames, Opus, one datagram each. No real hardware
//! here: the platform pieces are covered by their `hw` tests.

use ruda_capture::Error;
use ruda_capture::audio::{AudioCapture, CHANNELS, PcmChunk, Resampler, SAMPLE_RATE};
use ruda_media::{AudioSend, FakeBackend, MediaEngine};
use ruda_proto::{EndpointId, ShareId, decode_audio};
use std::time::Duration;

const SHARE: ShareId = ShareId(3);
const VIEWER: EndpointId = EndpointId([4; 32]);
const BITRATE: u32 = 128_000;

fn ms(t: u64) -> Duration {
    Duration::from_millis(t)
}

fn tone(rate: u32, from: u64, frames: usize) -> Vec<f32> {
    (0..frames as u64)
        .flat_map(|i| {
            let t = (from + i) as f32 / rate as f32;
            let s = (t * 440.0 * std::f32::consts::TAU).sin() * 0.5;
            [s; CHANNELS]
        })
        .collect()
}

/// The macOS shape: a 44.1 kHz device in 512-frame callbacks, resampled.
struct MacShaped {
    resampler: Resampler,
    device_frames: u64,
}

impl AudioCapture for MacShaped {
    fn poll(&mut self, now: Duration) -> Result<Vec<PcmChunk>, Error> {
        let due = now.as_micros() as u64 * 44_100 / 1_000_000;
        let mut chunks = Vec::new();
        while self.device_frames + 512 <= due {
            let mut out = Vec::new();
            self.resampler
                .process(&tone(44_100, self.device_frames, 512), &mut out);
            chunks.push(PcmChunk {
                capture_ts_us: self.device_frames * 1_000_000 / 44_100,
                samples: out,
            });
            self.device_frames += 512;
        }
        Ok(chunks)
    }
}

/// The Windows shape: 480-frame packets at 48 kHz, none while idle.
struct WindowsShaped {
    frames: u64,
    /// No packets between these times, as when nothing plays.
    idle: std::ops::Range<u64>,
}

impl AudioCapture for WindowsShaped {
    fn poll(&mut self, now: Duration) -> Result<Vec<PcmChunk>, Error> {
        let due = now.as_micros() as u64 * u64::from(SAMPLE_RATE) / 1_000_000;
        let mut chunks = Vec::new();
        while self.frames + 480 <= due {
            let at = self.frames * 1_000_000 / u64::from(SAMPLE_RATE);
            if !self.idle.contains(&(at / 1000)) {
                chunks.push(PcmChunk {
                    capture_ts_us: at,
                    samples: tone(SAMPLE_RATE, self.frames, 480),
                });
            }
            self.frames += 480;
        }
        Ok(chunks)
    }
}

/// Runs `capture` for `to_ms` into a Viewer. Returns the wire packets and
/// the energy the Viewer played, per 5 ms.
fn through_a_viewer(capture: Box<dyn AudioCapture>, to_ms: u64) -> (Vec<Vec<u8>>, Vec<f32>) {
    let mut send = AudioSend::new(SHARE, 0, BITRATE, capture).unwrap();
    let outbox = send.outbox();
    let mut viewer = MediaEngine::new(FakeBackend);
    viewer.watch(SHARE).unwrap();
    let (mut wire, mut heard) = (Vec::new(), Vec::new());
    for t in (0..to_ms).step_by(5) {
        send.step(ms(t)).unwrap();
        for bytes in outbox.take() {
            viewer.receive_datagram(ms(t) + ms(3), VIEWER, &bytes);
            wire.push(bytes);
        }
        let mut out = vec![0.0; 480];
        viewer.pull_audio(ms(t), &mut out);
        heard.push(out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32);
    }
    (wire, heard)
}

#[test]
fn both_platforms_reach_a_viewer_in_the_same_format() {
    let mac = through_a_viewer(
        Box::new(MacShaped {
            resampler: Resampler::new(44_100, SAMPLE_RATE),
            device_frames: 0,
        }),
        1000,
    );
    let windows = through_a_viewer(
        Box::new(WindowsShaped {
            frames: 0,
            idle: 10_000..10_001,
        }),
        1000,
    );
    for (name, (wire, heard)) in [("mac", &mac), ("windows", &windows)] {
        assert!(wire.len() > 80, "{name}: {} packets", wire.len());
        let tail = &heard[heard.len() / 2..];
        assert!(
            tail.iter().filter(|e| **e > 0.01).count() > tail.len() * 9 / 10,
            "{name} not heard: {tail:?}"
        );
    }
    // The same Opus configuration on the wire: the TOC byte (config, stereo,
    // frame count) matches, so either platform's Viewer decodes the other's.
    let toc = |wire: &[Vec<u8>]| decode_audio(&wire[10]).unwrap().opus[0];
    assert_eq!(toc(&mac.0), toc(&windows.0));
    // And the packet header carries the same share and a gapless sequence.
    for wire in [&mac.0, &windows.0] {
        let seqs: Vec<u32> = wire.iter().map(|b| decode_audio(b).unwrap().seq).collect();
        assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1));
    }
}

#[test]
fn a_windows_sharer_that_goes_quiet_comes_back_without_a_glitch() {
    // 300 ms with no loopback packets, as when nothing plays.
    let (wire, heard) = through_a_viewer(
        Box::new(WindowsShaped {
            frames: 0,
            idle: 400..700,
        }),
        1500,
    );
    assert!(wire.len() > 100);
    // Audible again after the pause, and nothing is NaN or out of range.
    let tail = &heard[heard.len() - 40..];
    assert!(tail.iter().all(|e| e.is_finite() && *e < 1.0));
    assert!(tail.iter().filter(|e| **e > 0.01).count() > 30, "{tail:?}");
}
