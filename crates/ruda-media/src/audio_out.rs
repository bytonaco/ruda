//! Playback through `cpal`. One thread owns the output stream, follows the
//! OS default output device and rebuilds the stream silently when it
//! changes or fails.

use crate::{AudioMixer, Clock};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use ruda_capture::audio::{CHANNELS, Resampler, SAMPLE_RATE};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// How often the default output device is looked at.
const DEVICE_POLL: Duration = Duration::from_millis(500);
/// Frames per mixer call: 10 ms at 48 kHz.
const MIX_FRAMES: usize = 480;

/// The mixer, shared with the output thread.
pub type SharedMixer = Arc<Mutex<AudioMixer>>;

/// Plays the mixer on the default output device until dropped.
pub struct AudioOutput {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioOutput {
    pub fn start(mixer: SharedMixer, clock: Clock) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = thread::spawn(move || run(mixer, clock, flag));
        AudioOutput {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

fn run(mixer: SharedMixer, clock: Clock, stop: Arc<AtomicBool>) {
    let host = cpal::default_host();
    let broken = Arc::new(AtomicBool::new(false));
    let mut current: Option<(Option<String>, Stream)> = None;
    while !stop.load(Ordering::Relaxed) {
        let device = host.default_output_device();
        let id = device
            .as_ref()
            .and_then(|d| d.id().ok())
            .map(|id| id.to_string());
        let stale = current.as_ref().is_none_or(|(have, _)| *have != id)
            || broken.swap(false, Ordering::Relaxed);
        if stale {
            // No device, or it would not open: look again soon.
            current = device
                .as_ref()
                .and_then(|device| build(device, &mixer, &clock, &broken))
                .map(|stream| (id, stream));
        }
        thread::park_timeout(DEVICE_POLL);
    }
}

fn build(
    device: &cpal::Device,
    mixer: &SharedMixer,
    clock: &Clock,
    broken: &Arc<AtomicBool>,
) -> Option<Stream> {
    let supported = device.default_output_config().ok()?;
    let config = supported.config();
    let stream = match supported.sample_format() {
        SampleFormat::F32 => stream::<f32>(device, config, mixer, clock, broken),
        SampleFormat::I16 => stream::<i16>(device, config, mixer, clock, broken),
        SampleFormat::U16 => stream::<u16>(device, config, mixer, clock, broken),
        SampleFormat::I32 => stream::<i32>(device, config, mixer, clock, broken),
        _ => None,
    }?;
    stream.play().ok()?;
    Some(stream)
}

fn stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mixer: &SharedMixer,
    clock: &Clock,
    broken: &Arc<AtomicBool>,
) -> Option<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let mut feed = DeviceFeed::new(config.sample_rate, channels);
    let (mixer, clock, flag) = (mixer.clone(), clock.clone(), broken.clone());
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                let frames = data.len() / channels;
                let mut mixer = mixer.lock().unwrap_or_else(|e| e.into_inner());
                feed.fill(frames, |out| mixer.mix(clock(), out));
                drop(mixer);
                for (dst, src) in data.iter_mut().zip(feed.take(frames)) {
                    *dst = T::from_sample(src);
                }
            },
            move |_| flag.store(true, Ordering::Relaxed),
            None,
        )
        .ok()
}

/// Turns the mixer's 48 kHz stereo into what a device asks for: any rate,
/// any channel count.
struct DeviceFeed {
    channels: usize,
    resampler: Resampler,
    scratch: Vec<f32>,
    /// Device-rate stereo waiting to go out.
    ready: VecDeque<f32>,
    /// The device buffer being built, interleaved.
    out: Vec<f32>,
}

impl DeviceFeed {
    fn new(device_rate: u32, channels: usize) -> Self {
        DeviceFeed {
            channels,
            resampler: Resampler::new(SAMPLE_RATE, device_rate),
            scratch: vec![0.0; MIX_FRAMES * CHANNELS],
            ready: VecDeque::new(),
            out: Vec::new(),
        }
    }

    /// Readies `frames` device frames, asking `mix` for 10 ms at a time.
    fn fill(&mut self, frames: usize, mut mix: impl FnMut(&mut [f32])) {
        let mut resampled = Vec::new();
        while self.ready.len() / CHANNELS < frames {
            mix(&mut self.scratch);
            resampled.clear();
            self.resampler.process(&self.scratch, &mut resampled);
            self.ready.extend(resampled.drain(..));
        }
        self.out.clear();
        for _ in 0..frames {
            let l = self.ready.pop_front().unwrap_or(0.0);
            let r = self.ready.pop_front().unwrap_or(0.0);
            match self.channels {
                1 => self.out.push((l + r) / 2.0),
                n => {
                    self.out.extend([l, r]);
                    self.out.extend(std::iter::repeat_n(0.0, n - 2));
                }
            }
        }
    }

    fn take(&self, frames: usize) -> impl Iterator<Item = f32> + '_ {
        self.out.iter().copied().take(frames * self.channels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(out: &mut [f32]) {
        for (i, s) in out.iter_mut().enumerate() {
            *s = (i / 2) as f32;
        }
    }

    #[test]
    fn same_rate_stereo_passes_through() {
        let mut f = DeviceFeed::new(48_000, 2);
        f.fill(480, ramp);
        let got: Vec<f32> = f.take(480).collect();
        assert_eq!(got.len(), 960);
        assert_eq!(&got[..4], &[0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn mono_averages_and_surround_pads() {
        let mut f = DeviceFeed::new(48_000, 1);
        f.fill(10, |o| {
            for (i, s) in o.iter_mut().enumerate() {
                *s = if i % 2 == 0 { 1.0 } else { 0.0 };
            }
        });
        assert!(f.take(10).all(|s| s == 0.5));
        let mut f = DeviceFeed::new(48_000, 6);
        f.fill(4, ramp);
        assert_eq!(f.take(4).count(), 24);
    }

    #[test]
    fn other_rates_get_the_right_number_of_frames_in_the_long_run() {
        let mut f = DeviceFeed::new(44_100, 2);
        let mut asked = 0;
        for _ in 0..100 {
            f.fill(441, |o| {
                asked += 1;
                ramp(o)
            });
            assert_eq!(f.take(441).count(), 882);
        }
        // 44,100 device frames need 48,000 mixer frames: 100 of 480.
        assert!((99..=101).contains(&asked), "{asked}");
    }
}
