//! The Sharer side: capture → encode → one `Arc<EncodedFrame>` per frame,
//! handed to every Viewer's latest-wins slot.

use crate::{Error, KeyframeGate, ShareSettings, Slot};
use ruda_capture::{Capture, GpuFrame};
use ruda_codec::{EncodeConfig, EncodedFrame, Encoder, Error as CodecError};
use ruda_proto::{Codec, EndpointId, Preset, ShareId, ShareState, ShareStatus};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The pipeline clock: time since an origin the driver picks.
pub type Clock = Arc<dyn Fn() -> Duration + Send + Sync>;

/// One Viewer's hand-off from the encoder.
pub type ViewerSlot = Arc<Slot<Arc<EncodedFrame>>>;

/// Frame rate of a Quality Preset.
pub fn preset_fps(preset: Preset) -> u32 {
    match preset {
        Preset::Smooth => 60,
        Preset::Balanced | Preset::Light | Preset::Custom => 30,
    }
}

/// Target bitrate of a Quality Preset, in bits per second.
pub fn preset_bitrate(preset: Preset) -> u32 {
    match preset {
        Preset::Smooth => 8_000_000,
        Preset::Balanced | Preset::Custom => 5_000_000,
        Preset::Light => 1_500_000,
    }
}

/// Encoder settings of a Quality Preset for a Source of `source` pixels:
/// fitted into the preset's box (2560x1440 for 1440p, turned for portrait
/// Sources), aspect kept, never upscaled, sides even.
pub fn encode_config(preset: Preset, source: (u32, u32)) -> EncodeConfig {
    ShareSettings::from_preset(preset).encode_config(source)
}

struct Fanout {
    state: ShareState,
    gate: KeyframeGate,
    keyframes: u64,
    viewers: BTreeMap<EndpointId, ViewerSlot>,
    /// Longest slot wait of Viewers already removed.
    removed_wait: Duration,
    /// Called after each encode, so a sender can go at once.
    on_encoded: Option<Notify>,
    /// Encoder bitrate the rate control asks for.
    bitrate: u32,
    /// Set when `bitrate` changed and the encoder has not been told yet.
    bitrate_changed: bool,
    ltr: LtrState,
}

/// LTR acks of the Share's Viewers since the last IDR, and a pending
/// recovery.
#[derive(Default)]
struct LtrState {
    acks: BTreeMap<EndpointId, BTreeSet<u64>>,
    /// Acked by every Viewer and passed to the encoder.
    told: BTreeSet<u64>,
    /// Frame id of the last IDR: older acks mean nothing.
    since: u64,
    /// A Viewer asked for an LTR-P frame.
    recover: bool,
    /// LTR-P frames encoded so far.
    recoveries: u64,
    /// Base sequence of the newest encoded base frame.
    base_seq: u8,
}

impl LtrState {
    /// LTR frames every Viewer acked that the encoder has not heard of.
    fn newly_common(&mut self) -> Vec<u64> {
        let mut sets = self.acks.values();
        let Some(first) = sets.next() else {
            return Vec::new();
        };
        let common: BTreeSet<u64> = sets.fold(first.clone(), |acc, s| &acc & s);
        let new: Vec<u64> = common.difference(&self.told).copied().collect();
        self.told.extend(&new);
        new
    }

    /// Notes an encoded frame and gives it its base sequence.
    fn encoded(&mut self, frame: &mut EncodedFrame) {
        if frame.keyframe {
            self.base_seq = 0;
            self.since = frame.frame_id;
            self.told.clear();
            for acks in self.acks.values_mut() {
                acks.clear();
            }
        } else if frame.layer == 0 {
            self.base_seq = (self.base_seq + 1) & 0x0F;
        }
        if frame.refs_ltr {
            self.recoveries += 1;
        }
        frame.base_seq = self.base_seq;
    }
}

/// A callback from a pipeline thread.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// Shared control of a running Share, usable from any thread.
#[derive(Clone)]
pub struct ShareHandle {
    fanout: Arc<Mutex<Fanout>>,
    captured: Arc<Slot<GpuFrame>>,
}

impl ShareHandle {
    fn lock(&self) -> MutexGuard<'_, Fanout> {
        self.fanout.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn state(&self) -> ShareState {
        self.lock().state
    }

    /// Starts feeding `viewer` and asks for an IDR so it can decode.
    pub fn add_viewer(&self, viewer: EndpointId) -> ViewerSlot {
        let mut f = self.lock();
        f.gate.request();
        f.ltr.acks.entry(viewer).or_default();
        f.viewers.entry(viewer).or_default().clone()
    }

    pub fn remove_viewer(&self, viewer: EndpointId) {
        let mut f = self.lock();
        f.ltr.acks.remove(&viewer);
        if let Some(slot) = f.viewers.remove(&viewer) {
            slot.close();
            f.removed_wait = f.removed_wait.max(slot.stats().max_wait);
        }
    }

    /// Calls `notify` on the encode thread after every encoded frame.
    pub fn on_encoded(&self, notify: Notify) {
        self.lock().on_encoded = Some(notify);
    }

    /// Asks the encoder for `bps` from its next frame on. Only quality
    /// changes: fps, resolution and keyframes stay as they are.
    pub fn set_bitrate(&self, bps: u32) {
        let mut f = self.lock();
        if f.bitrate != bps {
            f.bitrate = bps;
            f.bitrate_changed = true;
        }
    }

    /// The encoder bitrate in force, in bits per second.
    pub fn bitrate(&self) -> u32 {
        self.lock().bitrate
    }

    pub fn request_keyframe(&self) {
        self.lock().gate.request();
    }

    /// `viewer` decoded the LTR frame `frame_id`.
    pub fn ltr_ack(&self, viewer: EndpointId, frame_id: u64) {
        let mut f = self.lock();
        let since = f.ltr.since;
        if frame_id >= since
            && let Some(acks) = f.ltr.acks.get_mut(&viewer)
        {
            acks.insert(frame_id);
        }
    }

    /// A Viewer lost a base frame: the next frame is an LTR-P frame if
    /// the encoder has an LTR frame every Viewer acked, else an IDR.
    pub fn ltr_recovery(&self) {
        self.lock().ltr.recover = true;
    }

    /// LTR-P frames encoded so far.
    pub fn ltr_recoveries(&self) -> u64 {
        self.lock().ltr.recoveries
    }

    /// IDRs encoded so far.
    pub fn keyframes(&self) -> u64 {
        self.lock().keyframes
    }

    /// Longest any frame waited in one of this Share's slots.
    pub fn max_slot_wait(&self) -> Duration {
        let f = self.lock();
        f.viewers
            .values()
            .map(|s| s.stats().max_wait)
            .fold(f.removed_wait, Duration::max)
            .max(self.captured.stats().max_wait)
    }

    fn end(&self) {
        self.lock().state.state = ShareStatus::Ended;
        self.captured.close();
    }
}

struct CaptureStage<C> {
    capture: C,
    out: Arc<Slot<GpuFrame>>,
}

impl<C: Capture> CaptureStage<C> {
    fn run(&mut self, now: Duration) -> Result<(), Error> {
        if let Some(frame) = self.capture.poll(now)? {
            self.out.put(frame, now);
        }
        Ok(())
    }
}

struct EncodeStage<E> {
    encoder: E,
    handle: ShareHandle,
}

impl<E: Encoder> EncodeStage<E> {
    fn encode(&mut self, frame: GpuFrame, now: Duration) -> Result<(), Error> {
        let (mut keyframe, bitrate, acked, recover) = {
            let mut f = self.handle.lock();
            let bitrate = std::mem::take(&mut f.bitrate_changed).then_some(f.bitrate);
            let acked = f.ltr.newly_common();
            let recover = std::mem::take(&mut f.ltr.recover);
            (f.gate.take(now), bitrate, acked, recover)
        };
        if let Some(bps) = bitrate {
            // A refused change keeps the old bitrate; the Share goes on.
            let _ = self.encoder.set_bitrate(bps);
        }
        for frame_id in acked {
            self.encoder.ack_ltr(frame_id);
        }
        if recover && !keyframe && !self.encoder.refresh_ltr() {
            // No LTR frame every Viewer has: an IDR, merged as usual.
            let mut f = self.handle.lock();
            f.gate.request();
            keyframe = f.gate.take(now);
        }
        let encoded = match self.encoder.encode(frame, keyframe) {
            Ok(mut encoded) => {
                self.handle.lock().ltr.encoded(&mut encoded);
                Arc::new(encoded)
            }
            Err(CodecError::FrameDropped) => {
                // The IDR is still owed.
                if keyframe {
                    self.handle.lock().gate.request();
                }
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        let notify = {
            let mut f = self.handle.lock();
            if encoded.keyframe {
                f.keyframes += 1;
            }
            for slot in f.viewers.values() {
                slot.put(encoded.clone(), now);
            }
            f.on_encoded.clone()
        };
        if let Some(notify) = notify {
            notify();
        }
        Ok(())
    }
}

/// One Share's capture and encode, before it runs.
pub struct Share<C, E> {
    capture: CaptureStage<C>,
    encode: EncodeStage<E>,
}

impl<C: Capture + 'static, E: Encoder + 'static> Share<C, E> {
    pub fn new(share_id: ShareId, preset: Preset, capture: C, encoder: E) -> Self {
        Self::with_settings(
            share_id,
            &ShareSettings::from_preset(preset),
            capture,
            encoder,
        )
    }

    pub fn with_settings(
        share_id: ShareId,
        settings: &ShareSettings,
        capture: C,
        encoder: E,
    ) -> Self {
        let (width, height) = capture.size();
        let state = ShareState {
            share_id,
            generation: 0,
            state: ShareStatus::Live,
            codec: Codec::H264,
            preset: settings.preset(),
            width,
            height,
            fps: settings.fps,
            has_audio: false,
        };
        let captured = Arc::new(Slot::new());
        let handle = ShareHandle {
            fanout: Arc::new(Mutex::new(Fanout {
                state,
                gate: KeyframeGate::new(),
                keyframes: 0,
                viewers: BTreeMap::new(),
                removed_wait: Duration::ZERO,
                on_encoded: None,
                bitrate: settings.target_bitrate(),
                bitrate_changed: false,
                ltr: LtrState::default(),
            })),
            captured: captured.clone(),
        };
        Share {
            capture: CaptureStage {
                capture,
                out: captured,
            },
            encode: EncodeStage { encoder, handle },
        }
    }

    pub fn handle(&self) -> ShareHandle {
        self.encode.handle.clone()
    }

    /// Runs capture then encode once on the calling thread: how the
    /// deterministic simulation drives a Share.
    pub fn step(&mut self, now: Duration) -> Result<(), Error> {
        self.capture.run(now)?;
        if let Some(frame) = self.capture.out.take(now) {
            self.encode.encode(frame, now)?;
        }
        Ok(())
    }

    /// Runs capture and encode on dedicated threads until stopped.
    pub fn spawn(self, clock: Clock) -> ShareThreads {
        let stop = Arc::new(AtomicBool::new(false));
        let handle = self.handle();
        let Share {
            mut capture,
            mut encode,
        } = self;
        let captured = capture.out.clone();
        let capture_thread = {
            let (stop, clock, handle) = (stop.clone(), clock.clone(), handle.clone());
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if capture.run(clock()).is_err() {
                        handle.end();
                        return;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
            })
        };
        let encode_thread = {
            let (stop, handle) = (stop.clone(), handle.clone());
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let clock = clock.clone();
                    let Some(frame) = captured.wait_take(Duration::from_millis(50), &*clock) else {
                        continue;
                    };
                    if encode.encode(frame, clock()).is_err() {
                        handle.end();
                        return;
                    }
                }
            })
        };
        ShareThreads {
            handle,
            stop,
            threads: vec![capture_thread, encode_thread],
        }
    }
}

/// A Share running on its own capture and encode threads.
pub struct ShareThreads {
    handle: ShareHandle,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl ShareThreads {
    pub fn handle(&self) -> ShareHandle {
        self.handle.clone()
    }

    /// Stops both threads and waits for them.
    pub fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        self.handle.end();
        for t in self.threads {
            let _ = t.join();
        }
    }
}
