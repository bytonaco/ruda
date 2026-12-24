//! Playback through `cpal`. One thread owns the output stream, follows the
//! OS default output device and rebuilds the stream silently when it
//! changes or fails.

use crate::{AudioMixer, Clock, Error};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use ruda_capture::audio::{CHANNELS, Resampler, SAMPLE_RATE};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How often the default output device is looked at.
const DEVICE_POLL: Duration = Duration::from_millis(500);
/// Frames per mixer call: 10 ms at 48 kHz.
const MIX_FRAMES: usize = 480;
/// How long a clip's stream stays open after its last sample was handed
/// over, so the device plays what it still buffers.
const CLIP_TAIL: Duration = Duration::from_millis(250);
/// How much longer than its length a clip may take, e.g. while a Bluetooth
/// device wakes up.
const CLIP_SLACK: Duration = Duration::from_secs(3);
/// How often a playing clip is checked for its end.
const CLIP_POLL: Duration = Duration::from_millis(20);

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
                .and_then(|device| {
                    let (mixer, clock) = (mixer.clone(), clock.clone());
                    build(device, &broken, move |feed, frames| {
                        let mut mixer = mixer.lock().unwrap_or_else(|e| e.into_inner());
                        feed.fill(frames, |out| mixer.mix(clock(), out));
                    })
                })
                .map(|stream| (id, stream));
        }
        thread::park_timeout(DEVICE_POLL);
    }
}

/// Plays `clip` (interleaved stereo, 48 kHz) once on the default output
/// device, on a stream of its own: it never touches the Shares' mixer.
/// Blocks until it has played, then closes the device.
pub fn play_clip(clip: Vec<f32>) -> Result<(), Error> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or(Error::Output("no output device"))?;
    let length = Duration::from_secs_f64((clip.len() / CHANNELS) as f64 / f64::from(SAMPLE_RATE));
    let broken = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let mut source = Clip { clip, at: 0 };
    let ended = done.clone();
    let _stream = build(&device, &broken, move |feed, frames| {
        feed.fill(frames, |out| source.read(out));
        if source.ended() {
            ended.store(true, Ordering::Relaxed);
        }
    })
    .ok_or(Error::Output("the output device would not open"))?;
    let deadline = Instant::now() + length + CLIP_SLACK;
    while !done.load(Ordering::Relaxed) {
        // `broken` is not looked at: it is also set by errors the stream
        // outlives, e.g. an underrun. A dead device meets the deadline.
        if Instant::now() >= deadline {
            return Err(Error::Output("the output device stopped"));
        }
        thread::sleep(CLIP_POLL);
    }
    thread::sleep(CLIP_TAIL);
    Ok(())
}

/// A clip being read out, then silence.
struct Clip {
    clip: Vec<f32>,
    at: usize,
}

impl Clip {
    fn read(&mut self, out: &mut [f32]) {
        for s in out {
            *s = self.clip.get(self.at).copied().unwrap_or(0.0);
            self.at += 1;
        }
    }

    fn ended(&self) -> bool {
        self.at >= self.clip.len()
    }
}

/// Opens `device` and plays what `render` readies in the feed: it is asked
/// for a number of device frames at a time, on the audio thread.
fn build(
    device: &cpal::Device,
    broken: &Arc<AtomicBool>,
    render: impl FnMut(&mut DeviceFeed, usize) + Send + 'static,
) -> Option<Stream> {
    let supported = device.default_output_config().ok()?;
    let config = supported.config();
    let stream = match supported.sample_format() {
        SampleFormat::F32 => stream::<f32>(device, config, broken, render),
        SampleFormat::I16 => stream::<i16>(device, config, broken, render),
        SampleFormat::U16 => stream::<u16>(device, config, broken, render),
        SampleFormat::I32 => stream::<i32>(device, config, broken, render),
        _ => None,
    }?;
    stream.play().ok()?;
    Some(stream)
}

fn stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    broken: &Arc<AtomicBool>,
    mut render: impl FnMut(&mut DeviceFeed, usize) + Send + 'static,
) -> Option<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let mut feed = DeviceFeed::new(config.sample_rate, channels);
    let flag = broken.clone();
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                let frames = data.len() / channels;
                render(&mut feed, frames);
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
    fn a_clip_plays_once_then_falls_silent() {
        let mut f = DeviceFeed::new(48_000, 2);
        let mut clip = Clip {
            clip: vec![0.5; 4],
            at: 0,
        };
        assert!(!clip.ended());
        f.fill(4, |out| clip.read(out));
        assert!(clip.ended());
        let got: Vec<f32> = f.take(4).collect();
        assert_eq!(got, [0.5, 0.5, 0.5, 0.5, 0.0, 0.0, 0.0, 0.0]);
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
