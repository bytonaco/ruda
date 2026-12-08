//! The Sharer side: capture → encode → one `Arc<EncodedFrame>` per frame,
//! handed to every Viewer's latest-wins slot.

use crate::{Error, KeyframeGate, ShareSettings, Slot};
use ruda_capture::{Capture, GpuFrame, SourceStatus};
use ruda_codec::{EncodeConfig, EncodedFrame, Encoder, Error as CodecError};
use ruda_proto::{Codec, EndpointId, PauseReason, Preset, ShareId, ShareState, ShareStatus};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The pipeline clock: time since an origin the driver picks.
pub type Clock = Arc<dyn Fn() -> Duration + Send + Sync>;

/// One Viewer's hand-off from the encoder.
pub type ViewerSlot = Arc<Slot<Arc<EncodedFrame>>>;

/// A resized Source must hold its new size this long before the encoder is
/// reconfigured; frames are scaled into the old size meanwhile.
pub const RESIZE_DEBOUNCE: Duration = Duration::from_millis(250);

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
    /// The encoder must reopen for this before its next frame.
    reconfigure: Option<EncodeConfig>,
    /// The next frame is an IDR whatever the merge window says.
    force_idr: bool,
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

    /// Records what the capture last saw of the Source. Minimised and
    /// closed Sources idle the encoder; restoring one sends an IDR.
    fn set_source_status(&self, status: SourceStatus) {
        let mut f = self.lock();
        let next = match status {
            SourceStatus::Live => ShareStatus::Live,
            SourceStatus::Minimised => ShareStatus::Minimised,
            SourceStatus::Closed => ShareStatus::Paused(PauseReason::SourceClosed),
        };
        if f.state.state == next || f.state.state == ShareStatus::Ended {
            return;
        }
        if next == ShareStatus::Live {
            f.force_idr = true;
        }
        f.state.state = next;
    }

    /// The Source settled at a new size: the encoder reopens for `config`
    /// with an IDR.
    fn reconfigure(&self, config: EncodeConfig) {
        let mut f = self.lock();
        f.state.width = config.width;
        f.state.height = config.height;
        f.reconfigure = Some(config);
        f.force_idr = true;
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

    fn end(&self) {
        self.lock().state.state = ShareStatus::Ended;
        self.captured.close();
    }
}

struct CaptureStage<C> {
    capture: C,
    out: Arc<Slot<GpuFrame>>,
    handle: ShareHandle,
    settings: ShareSettings,
    /// The size the Source changed to, and since when.
    resizing: Option<((u32, u32), Duration)>,
}

impl<C: Capture> CaptureStage<C> {
    fn run(&mut self, now: Duration) -> Result<(), Error> {
        let status = self.capture.status();
        self.handle.set_source_status(status);
        if status != SourceStatus::Live {
            // Nothing to capture: the pipeline idles, with no timeout.
            self.resizing = None;
            return Ok(());
        }
        self.watch_size(now)?;
        if let Some(frame) = self.capture.poll(now)? {
            self.out.put(frame, now);
        }
        Ok(())
    }

    /// Debounces the Source's size: once it holds a new size for
    /// [`RESIZE_DEBOUNCE`], capture and encoder move to it.
    fn watch_size(&mut self, now: Duration) -> Result<(), Error> {
        let native = self.capture.native_size();
        let want = self.settings.encode_config(native);
        let have = self.capture.size();
        if (want.width, want.height) == have {
            self.resizing = None;
            return Ok(());
        }
        let since = match self.resizing {
            Some((size, since)) if size == native => since,
            _ => {
                self.resizing = Some((native, now));
                now
            }
        };
        if now < since + RESIZE_DEBOUNCE {
            return Ok(());
        }
        self.resizing = None;
        let mut config = want;
        config.bitrate_bps = self.handle.bitrate();
        self.handle.reconfigure(config);
        self.capture.resize((config.width, config.height))?;
        // A frame of the old size would not fit the new encoder.
        let _ = self.out.take(now);
        Ok(())
    }
}

struct EncodeStage<E> {
    encoder: E,
    handle: ShareHandle,
}

impl<E: Encoder> EncodeStage<E> {
    fn encode(&mut self, frame: GpuFrame, now: Duration) -> Result<(), Error> {
        let (keyframe, bitrate, reconfigure) = {
            let mut f = self.handle.lock();
            let bitrate = std::mem::take(&mut f.bitrate_changed).then_some(f.bitrate);
            let forced = std::mem::take(&mut f.force_idr);
            if forced {
                f.gate.force(now);
            }
            (f.gate.take(now) || forced, bitrate, f.reconfigure.take())
        };
        if let Some(config) = reconfigure {
            self.encoder.reconfigure(config)?;
        }
        if let Some(bps) = bitrate {
            // A refused change keeps the old bitrate; the Share goes on.
            let _ = self.encoder.set_bitrate(bps);
        }
        let encoded = match self.encoder.encode(frame, keyframe) {
            Ok(encoded) => Arc::new(encoded),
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
                reconfigure: None,
                force_idr: false,
            })),
            captured: captured.clone(),
        };
        Share {
            capture: CaptureStage {
                capture,
                out: captured,
                handle: handle.clone(),
                settings: *settings,
                resizing: None,
            },
            encode: EncodeStage { encoder, handle },
        }
    }

    pub fn handle(&self) -> ShareHandle {
        self.encode.handle.clone()
    }

    /// The capture, for scripting a fake Source.
    pub fn capture_mut(&mut self) -> &mut C {
        &mut self.capture.capture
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
