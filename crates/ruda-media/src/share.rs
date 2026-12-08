//! The Sharer side: capture → encode → one `Arc<EncodedFrame>` per frame,
//! handed to every Viewer's latest-wins slot.

use crate::{Error, KeyframeGate, RecoveryBudget, ShareSettings, Slot};
use ruda_capture::{Capture, GpuFrame};
use ruda_codec::{EncodeConfig, EncodedFrame, Encoder, Error as CodecError};
use ruda_proto::{Codec, EndpointId, Preset, ShareId, ShareState, ShareStatus};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

/// Makes a fresh capture or encoder of the same Share, after a failure.
pub type Factory<T> = Box<dyn FnMut() -> Result<T, Error> + Send>;

/// An encoder a Share switches to, with the way to make it again.
pub struct Replacement {
    encoder: Box<dyn Encoder>,
    factory: Option<Factory<Box<dyn Encoder>>>,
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
    /// An encoder for a new codec, taken by the encode stage before its
    /// next frame.
    replacement: Option<Replacement>,
    /// Counts codec switches, so the encode stage drops frames an old codec
    /// finished after a switch.
    switches: u32,
    /// Why the pipeline gave up, if it did.
    failure: Option<String>,
}

/// A callback from a pipeline thread.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// Shared control of a running Share, usable from any thread.
#[derive(Clone)]
pub struct ShareHandle {
    fanout: Arc<Mutex<Fanout>>,
    captured: Arc<Slot<GpuFrame>>,
    /// Counts device losses: each stage recreates its part once per count.
    device_epoch: Arc<AtomicU64>,
}

impl ShareHandle {
    fn lock(&self) -> MutexGuard<'_, Fanout> {
        self.fanout.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn state(&self) -> ShareState {
        self.lock().state
    }

    /// Marks this handle's Share as the next generation of one that ran
    /// before: a Change Source starts a new capture and encode under the
    /// same Share, and frames of older generations are dropped.
    pub(crate) fn set_generation(&self, generation: u32) {
        self.lock().state.generation = generation;
    }

    /// Ids of the Viewers being fed.
    pub(crate) fn viewer_ids(&self) -> Vec<EndpointId> {
        self.lock().viewers.keys().copied().collect()
    }

    /// Starts feeding `viewer` and asks for an IDR so it can decode.
    pub fn add_viewer(&self, viewer: EndpointId) -> ViewerSlot {
        let mut f = self.lock();
        f.gate.request();
        f.viewers.entry(viewer).or_default().clone()
    }

    pub fn remove_viewer(&self, viewer: EndpointId) {
        let mut f = self.lock();
        if let Some(slot) = f.viewers.remove(&viewer) {
            slot.close();
            f.removed_wait = f.removed_wait.max(slot.stats().max_wait);
        }
    }

    /// Switches the Share to `encoder`'s codec: a new generation, so frames
    /// of the old encoder are dropped everywhere, and an IDR at once.
    /// Returns the new state for the Room to announce.
    /// `factory` makes the encoder again if it fails; None ends the Share.
    pub fn replace_encoder(
        &self,
        codec: Codec,
        encoder: Box<dyn Encoder>,
        factory: Option<Factory<Box<dyn Encoder>>>,
    ) -> ShareState {
        let mut f = self.lock();
        f.state.codec = codec;
        f.state.generation += 1;
        f.switches += 1;
        f.replacement = Some(Replacement { encoder, factory });
        f.bitrate_changed = true;
        f.gate.reset();
        for slot in f.viewers.values() {
            // Frames of the old codec are no use to anyone.
            let _ = slot.take(Duration::ZERO);
        }
        f.state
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

    /// The graphics device was lost: capture and encoder are recreated on
    /// a new one, then an IDR goes out. Returns the new epoch.
    pub fn device_lost(&self) -> u64 {
        self.device_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn device_epoch(&self) -> u64 {
        self.device_epoch.load(Ordering::SeqCst)
    }

    /// Why the Share stopped by itself, if a codec or the GPU gave out
    /// past its recovery budget.
    pub fn failure(&self) -> Option<String> {
        self.lock().failure.clone()
    }

    fn fail(&self, why: String) {
        self.lock().failure.get_or_insert(why);
    }

    fn end(&self) {
        self.lock().state.state = ShareStatus::Ended;
        self.captured.close();
    }
}

struct CaptureStage<C> {
    capture: C,
    out: Arc<Slot<GpuFrame>>,
    handle: ShareHandle,
    factory: Option<Factory<C>>,
    budget: RecoveryBudget,
    seen_epoch: u64,
}

impl<C: Capture> CaptureStage<C> {
    fn run(&mut self, now: Duration) -> Result<(), Error> {
        let epoch = self.handle.device_epoch();
        if epoch > self.seen_epoch {
            // Another stage lost the device: capture moves to the new one.
            self.seen_epoch = epoch;
            self.recreate(now, "graphics device lost".into())?;
        }
        match self.capture.poll(now) {
            Ok(Some(frame)) => {
                self.out.put(frame, now);
            }
            Ok(None) => {}
            Err(e) if e.is_device_lost() => {
                self.seen_epoch = self.handle.device_lost();
                self.recreate(now, e.to_string())?;
            }
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    /// Replaces the capture, within the budget; the encoder owes an IDR.
    fn recreate(&mut self, now: Duration, why: String) -> Result<(), Error> {
        let made = match &mut self.factory {
            Some(factory) if self.budget.attempt(now) => Some(factory()),
            _ => None,
        };
        match made {
            Some(Ok(capture)) => {
                self.capture = capture;
                self.handle.request_keyframe();
                Ok(())
            }
            // The attempt is spent; the next poll fails again and retries.
            Some(Err(_)) => Ok(()),
            None => {
                self.handle.fail(why.clone());
                Err(ruda_capture::Error::DeviceLost(why).into())
            }
        }
    }
}

struct EncodeStage<E> {
    encoder: E,
    /// Takes over from `encoder` after a codec switch.
    replaced: Option<Box<dyn Encoder>>,
    /// Makes `replaced` again after a failure.
    replaced_factory: Option<Factory<Box<dyn Encoder>>>,
    /// The codec switch the encoder in use belongs to.
    epoch: u32,
    handle: ShareHandle,
    factory: Option<Factory<E>>,
    budget: RecoveryBudget,
    seen_epoch: u64,
    /// Added to every id a recreated encoder gives, which restart at 0.
    id_base: u64,
    last_id: Option<u64>,
}

impl<E: Encoder> EncodeStage<E> {
    /// Replaces the encoder, within the budget. The new one starts with an
    /// IDR and the bitrate the rate control last asked for. When the budget
    /// is used up the Share fails with `why`.
    fn recreate(&mut self, now: Duration, why: Error) -> Result<(), Error> {
        let attempt = self.budget.attempt(now);
        let made = if self.replaced.is_some() {
            match &mut self.replaced_factory {
                Some(factory) if attempt => Some(factory().map(|e| {
                    self.replaced = Some(e);
                })),
                _ => None,
            }
        } else {
            match &mut self.factory {
                Some(factory) if attempt => Some(factory().map(|e| {
                    self.encoder = e;
                })),
                _ => None,
            }
        };
        match made {
            Some(Ok(())) => {
                self.id_base = self.last_id.map_or(0, |id| id + 1);
                let mut f = self.handle.lock();
                f.gate.request();
                f.bitrate_changed = true;
                Ok(())
            }
            // The attempt is spent; the next frame fails again and retries.
            Some(Err(_)) => Ok(()),
            None => {
                self.handle.fail(why.to_string());
                Err(why)
            }
        }
    }

    fn encode(&mut self, frame: GpuFrame, now: Duration) -> Result<(), Error> {
        let epoch = self.handle.device_epoch();
        if epoch > self.seen_epoch {
            // Capture lost the device: the encoder moves to the new one.
            self.seen_epoch = epoch;
            self.recreate(
                now,
                ruda_codec::Error::DeviceLost("graphics device lost".into()).into(),
            )?;
        }
        let (keyframe, bitrate) = {
            let mut f = self.handle.lock();
            if let Some(new) = f.replacement.take() {
                self.replaced = Some(new.encoder);
                self.replaced_factory = new.factory;
                self.id_base = self.last_id.map_or(0, |id| id + 1);
                self.epoch = f.switches;
            }
            let bitrate = std::mem::take(&mut f.bitrate_changed).then_some(f.bitrate);
            (f.gate.take(now), bitrate)
        };
        if let Some(bps) = bitrate {
            // A refused change keeps the old bitrate; the Share goes on.
            let _ = match &mut self.replaced {
                Some(e) => e.set_bitrate(bps),
                None => self.encoder.set_bitrate(bps),
            };
        }
        let result = match &mut self.replaced {
            Some(e) => e.encode(frame, keyframe),
            None => self.encoder.encode(frame, keyframe),
        };
        let encoded = match result {
            Ok(mut encoded) => {
                encoded.frame_id += self.id_base;
                self.last_id = Some(encoded.frame_id);
                Arc::new(encoded)
            }
            Err(CodecError::FrameDropped) => {
                // The IDR is still owed.
                if keyframe {
                    self.handle.lock().gate.request();
                }
                return Ok(());
            }
            Err(e) => {
                if e.is_device_lost() {
                    self.seen_epoch = self.handle.device_lost();
                }
                // The frame is lost; the new encoder opens with an IDR.
                return self.recreate(now, e.into());
            }
        };
        let notify = {
            let mut f = self.handle.lock();
            if self.epoch != f.switches {
                // A codec switch landed during this encode: it is the old
                // codec's frame.
                return Ok(());
            }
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
        Self::with_codec(
            share_id,
            settings,
            settings.requested_codec(),
            capture,
            encoder,
        )
    }

    /// A Share whose `encoder` makes `codec`.
    pub fn with_codec(
        share_id: ShareId,
        settings: &ShareSettings,
        codec: Codec,
        capture: C,
        encoder: E,
    ) -> Self {
        let (width, height) = capture.size();
        let state = ShareState {
            share_id,
            generation: 0,
            state: ShareStatus::Live,
            codec,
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
                replacement: None,
                switches: 0,
                failure: None,
            })),
            captured: captured.clone(),
            device_epoch: Arc::new(AtomicU64::new(0)),
        };
        Share {
            capture: CaptureStage {
                capture,
                out: captured,
                handle: handle.clone(),
                factory: None,
                budget: RecoveryBudget::new(),
                seen_epoch: 0,
            },
            encode: EncodeStage {
                encoder,
                replaced: None,
                replaced_factory: None,
                epoch: 0,
                handle,
                factory: None,
                budget: RecoveryBudget::new(),
                seen_epoch: 0,
                id_base: 0,
                last_id: None,
            },
        }
    }

    /// Lets the Share recreate its capture and encoder when they fail: up
    /// to [`RECOVERY_ATTEMPTS`](crate::RECOVERY_ATTEMPTS) in
    /// [`RECOVERY_WINDOW`](crate::RECOVERY_WINDOW) each, an IDR after every
    /// recreation. Past that the Share ends with a
    /// [`failure`](ShareHandle::failure). Without factories any codec
    /// error ends it at once.
    pub fn with_recovery(mut self, capture: Factory<C>, encoder: Factory<E>) -> Self {
        self.capture.factory = Some(capture);
        self.encode.factory = Some(encoder);
        self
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
