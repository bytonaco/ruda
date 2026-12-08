//! The Sharer's audio: capture, cut into 10 ms frames, Opus, one datagram
//! per frame.
//!
//! Datagrams wait in an [`AudioOutbox`] for the driver, which sends them to
//! every subscribed Viewer ahead of video. The outbox is bounded and drops
//! the oldest: audio that is late is worth nothing.

use crate::{Clock, Error};
use ruda_capture::audio::{AudioCapture, CHANNELS, PcmChunk, SAMPLE_RATE};
use ruda_codec::audio::{FRAME_LEN, FRAME_US, OpusEncoderStream};
use ruda_proto::{AudioPacket, ShareId, encode_audio};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Datagrams held for the driver; more than this and the oldest go.
const OUTBOX_LIMIT: usize = 50;
/// A chunk this far off where the last one ended starts the clock over.
const RESYNC: Duration = Duration::from_millis(20);

/// Encoded audio datagrams waiting to be sent.
#[derive(Clone, Default)]
pub struct AudioOutbox(Arc<Mutex<VecDeque<Vec<u8>>>>);

impl AudioOutbox {
    fn put(&self, datagram: Vec<u8>) {
        let mut q = self.0.lock().unwrap_or_else(|e| e.into_inner());
        q.push_back(datagram);
        while q.len() > OUTBOX_LIMIT {
            q.pop_front();
        }
    }

    /// Everything waiting, oldest first.
    pub fn take(&self) -> Vec<Vec<u8>> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }
}

/// One Share's audio capture and encode.
pub struct AudioSend {
    capture: Box<dyn AudioCapture>,
    encoder: OpusEncoderStream,
    share_id: ShareId,
    generation: Arc<AtomicU32>,
    seq: u32,
    pending: Vec<f32>,
    /// Capture time of the first sample in `pending`.
    pending_ts_us: u64,
    outbox: AudioOutbox,
}

impl AudioSend {
    pub fn new(
        share_id: ShareId,
        generation: u32,
        bitrate_bps: u32,
        capture: Box<dyn AudioCapture>,
    ) -> Result<Self, Error> {
        Ok(AudioSend {
            capture,
            encoder: OpusEncoderStream::new(bitrate_bps)?,
            share_id,
            generation: Arc::new(AtomicU32::new(generation)),
            seq: 0,
            pending: Vec::new(),
            pending_ts_us: 0,
            outbox: AudioOutbox::default(),
        })
    }

    /// The generation stamped on packets; Change Source raises it.
    pub fn generation_handle(&self) -> Arc<AtomicU32> {
        self.generation.clone()
    }

    pub fn outbox(&self) -> AudioOutbox {
        self.outbox.clone()
    }

    /// Takes what capture has and sends whole 10 ms frames to the outbox.
    pub fn step(&mut self, now: Duration) -> Result<(), Error> {
        for chunk in self.capture.poll(now)? {
            self.add(chunk);
        }
        while self.pending.len() >= FRAME_LEN {
            let packet = self.encoder.encode(&self.pending[..FRAME_LEN])?;
            self.pending.drain(..FRAME_LEN);
            self.outbox.put(encode_audio(&AudioPacket {
                share_id: self.share_id,
                generation: self.generation.load(Ordering::Relaxed),
                seq: self.seq,
                capture_ts_us: self.pending_ts_us,
                opus: packet,
            }));
            self.seq = self.seq.wrapping_add(1);
            self.pending_ts_us += FRAME_US;
        }
        Ok(())
    }

    fn add(&mut self, chunk: PcmChunk) {
        if self.pending.is_empty() {
            self.pending_ts_us = chunk.capture_ts_us;
        } else {
            let end = self.pending_ts_us
                + (self.pending.len() / CHANNELS) as u64 * 1_000_000 / u64::from(SAMPLE_RATE);
            if chunk.capture_ts_us.abs_diff(end) > RESYNC.as_micros() as u64 {
                // A gap or a jump: the partial frame is not worth keeping.
                self.pending.clear();
                self.pending_ts_us = chunk.capture_ts_us;
            }
        }
        self.pending.extend(chunk.samples);
    }

    /// Runs on its own thread until stopped; `failed` is set if capture dies.
    pub fn spawn(mut self, clock: Clock, failed: Arc<AtomicBool>) -> AudioThread {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                if self.step(clock()).is_err() {
                    failed.store(true, Ordering::Relaxed);
                    return;
                }
                thread::sleep(Duration::from_millis(2));
            }
        });
        AudioThread { stop, thread }
    }
}

/// A running [`AudioSend`] thread.
pub struct AudioThread {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl AudioThread {
    pub fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.thread.join();
    }
}

#[cfg(all(test, feature = "fake"))]
mod tests {
    use super::*;
    use ruda_capture::fake::FakeAudioCapture;
    use ruda_proto::decode_audio;

    fn send(bitrate: u32) -> AudioSend {
        AudioSend::new(ShareId(7), 0, bitrate, Box::new(FakeAudioCapture::new())).unwrap()
    }

    #[test]
    fn one_datagram_per_10_ms_with_counting_seq_and_capture_clock_stamps() {
        let mut a = send(128_000);
        let out = a.outbox();
        for ms in (0..=500).step_by(5) {
            a.step(Duration::from_millis(ms)).unwrap();
        }
        let packets: Vec<_> = out
            .take()
            .iter()
            .map(|d| decode_audio(d).unwrap())
            .collect();
        assert!((49..=50).contains(&packets.len()), "{}", packets.len());
        for (i, p) in packets.iter().enumerate() {
            assert_eq!((p.share_id, p.generation, p.seq), (ShareId(7), 0, i as u32));
            assert_eq!(p.capture_ts_us, i as u64 * 10_000);
            assert!(!p.opus.is_empty());
        }
    }

    #[test]
    fn bitrate_follows_the_preset_choice() {
        let size = |bps| {
            let mut a = send(bps);
            let out = a.outbox();
            for ms in (0..=1000).step_by(10) {
                a.step(Duration::from_millis(ms)).unwrap();
            }
            out.take().iter().map(Vec::len).sum::<usize>()
        };
        assert!(size(64_000) < size(128_000));
    }

    #[test]
    fn the_outbox_drops_the_oldest() {
        let mut a = send(128_000);
        let out = a.outbox();
        a.step(Duration::from_secs(2)).unwrap();
        let all = out.take();
        assert_eq!(all.len(), OUTBOX_LIMIT);
        let first = decode_audio(&all[0]).unwrap();
        assert_eq!(first.seq, 200 - OUTBOX_LIMIT as u32);
    }
}
