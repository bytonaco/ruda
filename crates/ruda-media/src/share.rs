//! The Sharer side: capture → encode → one `Arc<EncodedFrame>` per frame,
//! handed to every Viewer's latest-wins slot.

use crate::{Error, KeptFrame, KeyframeGate, RecoveryBudget, Repeat, ShareSettings, Slot};
use ruda_capture::{Capture, GpuFrame, SourceStatus};
use ruda_codec::{EncodeConfig, EncodedFrame, Encoder, Error as CodecError, Kind};
use ruda_proto::{Codec, EndpointId, PauseReason, Preset, ShareId, ShareState, ShareStatus};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

/// How often a waiting encode thread checks whether the kept frame is owed
/// again: the most a still Share adds to answering a request.
pub const REPEAT_POLL: Duration = Duration::from_millis(10);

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
    /// Kept frames encoded again so far to answer a request.
    repeats: u64,
    /// Kept frames encoded again so far to sharpen a settled picture.
    refines: u64,
    /// Kept frames encoded again so far only because the screen was still.
    idle_repeats: u64,
    /// Frames the encoder skipped.
    dropped: u64,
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
    /// An encoder for a new codec, taken by the encode stage before its
    /// next frame.
    replacement: Option<Replacement>,
    /// Counts codec switches, so the encode stage drops frames an old codec
    /// finished after a switch.
    switches: u32,
    /// Why the pipeline gave up, if it did.
    failure: Option<String>,
    /// It gave up because capture permission was taken away.
    revoked: bool,
    ltr: LtrState,
}

impl Fanout {
    /// Why the kept frame should be encoded again at `now`, if it should.
    /// Only a Live Share repeats, and never with a resize pending: its
    /// kept frame has the old size.
    fn repeat_due(&self, now: Duration) -> Option<Repeat> {
        if self.state.state != ShareStatus::Live || self.reconfigure.is_some() {
            return None;
        }
        if self.force_idr || self.gate.due(now) {
            Some(Repeat::Keyframe)
        } else if self.ltr.recover {
            Some(Repeat::Recovery)
        } else {
            None
        }
    }
}

/// LTR acks of the Share's Viewers since the last IDR, and a pending
/// recovery. Only Viewers receiving video count: a `Paused` one gets none
/// and so acks nothing.
#[derive(Default)]
struct LtrState {
    /// Acks of each Viewer receiving video.
    acks: BTreeMap<EndpointId, BTreeSet<u64>>,
    /// Viewers that left `Paused`: they count again from the next IDR,
    /// the first frame they get.
    rejoining: BTreeSet<EndpointId>,
    /// Acked by every Viewer receiving video and passed to the encoder.
    told: BTreeSet<u64>,
    /// Frame id of the last IDR: older acks mean nothing.
    since: Option<u64>,
    /// A Viewer asked for an LTR-P frame.
    recover: bool,
    /// LTR-P frames encoded so far.
    recoveries: u64,
    /// Base sequence of the newest encoded base frame.
    base_seq: u8,
}

impl LtrState {
    /// LTR frames every Viewer receiving video acked that the encoder has
    /// not heard of.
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
            self.since = Some(frame.frame_id);
            self.told.clear();
            for acks in self.acks.values_mut() {
                acks.clear();
            }
            for viewer in std::mem::take(&mut self.rejoining) {
                self.acks.insert(viewer, BTreeSet::new());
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
        f.ltr.acks.entry(viewer).or_default();
        f.viewers.entry(viewer).or_default().clone()
    }

    pub fn remove_viewer(&self, viewer: EndpointId) {
        let mut f = self.lock();
        f.ltr.acks.remove(&viewer);
        f.ltr.rejoining.remove(&viewer);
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

    /// Whether the Share carries audio now; the Room hears of it through
    /// the next `ShareState`.
    pub fn set_has_audio(&self, on: bool) {
        self.lock().state.has_audio = on;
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
    fn reconfigure(&self, mut config: EncodeConfig) {
        let mut f = self.lock();
        // The Share keeps its codec: Viewers decode what they were told.
        config.kind = match f.state.codec {
            Codec::Hevc => Kind::Hevc,
            _ => Kind::H264,
        };
        f.state.width = config.width;
        f.state.height = config.height;
        f.reconfigure = Some(config);
        f.force_idr = true;
    }

    pub fn request_keyframe(&self) {
        self.lock().gate.request();
    }

    /// `viewer` decoded the LTR frame `frame_id`. A `Paused` Viewer's acks,
    /// or one's still waiting for its IDR, mean nothing.
    pub fn ltr_ack(&self, viewer: EndpointId, frame_id: u64) {
        let mut f = self.lock();
        let since = f.ltr.since;
        if since.is_some_and(|since| frame_id >= since)
            && let Some(acks) = f.ltr.acks.get_mut(&viewer)
        {
            acks.insert(frame_id);
        }
    }

    /// `viewer` is `Paused`: it gets no video, so the LTR frames the
    /// encoder may refer to no longer wait for its acks.
    pub fn pause_viewer(&self, viewer: EndpointId) {
        let mut f = self.lock();
        f.ltr.acks.remove(&viewer);
        f.ltr.rejoining.remove(&viewer);
    }

    /// `viewer` left `Paused`: asks for an IDR, and the Viewer counts
    /// towards LTR frames again from the first IDR encoded after this.
    /// Returns the frame id of the last IDR before it: the Viewer must
    /// start at a later one (see [`ViewerSender::start_after`]).
    ///
    /// [`ViewerSender::start_after`]: crate::ViewerSender::start_after
    pub fn resume_viewer(&self, viewer: EndpointId) -> Option<u64> {
        let mut f = self.lock();
        if f.viewers.contains_key(&viewer) {
            f.ltr.acks.remove(&viewer);
            f.ltr.rejoining.insert(viewer);
            f.gate.request();
        }
        f.ltr.since
    }

    /// A Viewer lost a base frame: the next frame is an LTR-P frame if
    /// the encoder has an LTR frame every Viewer receiving video acked,
    /// else an IDR.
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

    /// Kept frames encoded again so far to answer a keyframe or recovery
    /// request, because capture had nothing new.
    pub fn repeats(&self) -> u64 {
        self.lock().repeats
    }

    /// Kept frames encoded again so far only to show Viewers a still
    /// screen is still live (see [`IDLE_REPEAT`](crate::IDLE_REPEAT)).
    pub fn idle_repeats(&self) -> u64 {
        self.lock().idle_repeats
    }

    /// Kept frames encoded again so far to sharpen a settled picture.
    pub fn refines(&self) -> u64 {
        self.lock().refines
    }

    /// Frames the encoder skipped (hardware encoders do under a rate
    /// limit); none of them reached a Viewer.
    pub fn dropped_frames(&self) -> u64 {
        self.lock().dropped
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

    /// Whether the Share stopped because capture permission was taken
    /// away (or, on Windows, its capture stream failed).
    pub fn revoked(&self) -> bool {
        self.lock().revoked
    }

    fn revoke(&self, why: String) {
        let mut f = self.lock();
        if f.failure.is_none() {
            f.failure = Some(why);
            f.revoked = true;
        }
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
        let status = self.capture.status();
        self.handle.set_source_status(status);
        if status != SourceStatus::Live {
            // Nothing to capture: the pipeline idles, with no timeout.
            self.resizing = None;
            return Ok(());
        }
        self.watch_size(now)?;
        match self.capture.poll(now) {
            Ok(Some(frame)) => {
                self.out.put(frame, now);
            }
            Ok(None) => {}
            Err(e) if e.is_device_lost() => {
                self.seen_epoch = self.handle.device_lost();
                self.recreate(now, e.to_string())?;
            }
            Err(e) if e.is_revoked() => {
                // Never retried: capture is not allowed any more.
                self.handle.revoke(e.to_string());
                return Err(e.into());
            }
            Err(e) => return Err(e.into()),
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
    /// The last captured frame, encoded again when capture has nothing new.
    kept: KeptFrame,
}

impl<E: Encoder> EncodeStage<E> {
    /// The encoder frames go to: the codec switch's, once there is one.
    fn active(&mut self) -> &mut dyn Encoder {
        match &mut self.replaced {
            Some(e) => e.as_mut(),
            None => &mut self.encoder,
        }
    }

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

    /// Encodes a newly captured frame, and keeps it.
    fn encode(&mut self, frame: GpuFrame, now: Duration) -> Result<(), Error> {
        let frame = self.kept.keep(frame, now);
        self.encode_frame(frame, now, false)
    }

    /// Encodes the kept frame again if the Share owes a frame that only a
    /// new picture would otherwise answer, once capture has been quiet for
    /// a frame interval: while the screen moves the next captured frame
    /// answers instead. With nothing owed, a still, watched, Live Share
    /// repeats at the frame rate while the picture is refined (see
    /// [`Repeat::Refine`]), and then every
    /// [`IDLE_REPEAT`](crate::IDLE_REPEAT) on the base layer. Returns why
    /// it repeated.
    fn repeat(&mut self, now: Duration) -> Result<Option<Repeat>, Error> {
        let due = {
            let f = self.handle.lock();
            if f.state.state == ShareStatus::Ended
                || f.reconfigure.is_some()
                || self.handle.device_epoch() > self.seen_epoch
            {
                // The kept frame no longer fits the Source or the device.
                self.kept.clear();
            }
            let interval = Duration::from_secs(1) / f.state.fps.max(1);
            if !self.kept.quiet(now, interval) {
                return Ok(None);
            }
            f.repeat_due(now).or_else(|| {
                let live = f.state.state == ShareStatus::Live && f.reconfigure.is_none();
                if live && self.kept.redo_due() {
                    return Some(Repeat::Dropped);
                }
                let watched = f.state.state == ShareStatus::Live && !f.viewers.is_empty();
                if !watched || !self.kept.settled(now, interval) {
                    None
                } else if self.kept.refine_due(now) {
                    Some(Repeat::Refine)
                } else {
                    self.kept.idle_due(now).then_some(Repeat::Idle)
                }
            })
        };
        let Some(why) = due else {
            return Ok(None);
        };
        let Some(frame) = self.kept.repeat(now) else {
            return Ok(None);
        };
        {
            let mut f = self.handle.lock();
            match why {
                Repeat::Idle => f.idle_repeats += 1,
                Repeat::Refine => f.refines += 1,
                Repeat::Keyframe | Repeat::Recovery | Repeat::Dropped => f.repeats += 1,
            }
        }
        self.encode_frame(frame, now, why == Repeat::Idle)?;
        Ok(Some(why))
    }

    fn encode_frame(
        &mut self,
        frame: GpuFrame,
        now: Duration,
        idle_repeat: bool,
    ) -> Result<(), Error> {
        let epoch = self.handle.device_epoch();
        if epoch > self.seen_epoch {
            // Capture lost the device: the encoder moves to the new one.
            self.seen_epoch = epoch;
            self.recreate(
                now,
                ruda_codec::Error::DeviceLost("graphics device lost".into()).into(),
            )?;
        }
        let (mut keyframe, bitrate, acked, recover, reconfigure) = {
            let mut f = self.handle.lock();
            if let Some(new) = f.replacement.take() {
                self.replaced = Some(new.encoder);
                self.replaced_factory = new.factory;
                self.id_base = self.last_id.map_or(0, |id| id + 1);
                self.epoch = f.switches;
            }
            let bitrate = std::mem::take(&mut f.bitrate_changed).then_some(f.bitrate);
            let acked = f.ltr.newly_common();
            let recover = std::mem::take(&mut f.ltr.recover);
            let forced = std::mem::take(&mut f.force_idr);
            if forced {
                f.gate.force(now);
            }
            (
                f.gate.take(now) || forced,
                bitrate,
                acked,
                recover,
                f.reconfigure.take(),
            )
        };
        if let Some(config) = reconfigure
            && let Err(e) = self.active().reconfigure(config)
        {
            // The recovery budget decides; a new encoder owes an IDR and
            // gets the new size on the next frame.
            self.handle.lock().reconfigure = Some(config);
            return self.recreate(now, e.into());
        }
        if let Some(bps) = bitrate {
            // A refused change keeps the old bitrate; the Share goes on.
            let _ = self.active().set_bitrate(bps);
        }
        // The encoder counts frames from its own start; a recreated one
        // starts past `id_base`, with an IDR that voids older acks.
        let id_base = self.id_base;
        for frame_id in acked.into_iter().filter(|id| *id >= id_base) {
            self.active().ack_ltr(frame_id - id_base);
        }
        if recover && !keyframe && !self.active().refresh_ltr() {
            // No LTR frame every Viewer receiving video has: an IDR,
            // merged as usual.
            let mut f = self.handle.lock();
            f.gate.request();
            keyframe = f.gate.take(now);
        }
        let result = self.active().encode(frame, keyframe);
        let encoded = match result {
            Ok(mut encoded) => {
                self.kept.accepted();
                encoded.frame_id += self.id_base;
                self.last_id = Some(encoded.frame_id);
                encoded.idle_repeat = idle_repeat;
                if encoded.layer == 0 {
                    self.kept.base_encoded(now);
                }
                self.kept.encoded(now, encoded.keyframe, encoded.data.len());
                self.handle.lock().ltr.encoded(&mut encoded);
                Arc::new(encoded)
            }
            Err(CodecError::FrameDropped) => {
                self.kept.dropped();
                self.handle.lock().dropped += 1;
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
                repeats: 0,
                refines: 0,
                idle_repeats: 0,
                dropped: 0,
                viewers: BTreeMap::new(),
                removed_wait: Duration::ZERO,
                on_encoded: None,
                bitrate: settings.target_bitrate(),
                bitrate_changed: false,
                ltr: LtrState::default(),
                reconfigure: None,
                force_idr: false,
                replacement: None,
                switches: 0,
                failure: None,
                revoked: false,
            })),
            captured: captured.clone(),
            device_epoch: Arc::new(AtomicU64::new(0)),
        };
        Share {
            capture: CaptureStage {
                capture,
                out: captured,
                handle: handle.clone(),
                settings: *settings,
                resizing: None,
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
                kept: KeptFrame::new(),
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

    /// The capture, for scripting a fake Source.
    pub fn capture_mut(&mut self) -> &mut C {
        &mut self.capture.capture
    }

    /// Runs capture then encode once on the calling thread: how the
    /// deterministic simulation drives a Share.
    pub fn step(&mut self, now: Duration) -> Result<(), Error> {
        self.capture.run(now)?;
        match self.capture.out.take(now) {
            Some(frame) => self.encode.encode(frame, now)?,
            None => {
                self.encode.repeat(now)?;
            }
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
                    let done = match captured.wait_take(REPEAT_POLL, &*clock) {
                        Some(frame) => encode.encode(frame, clock()),
                        None => encode.repeat(clock()).map(|_| ()),
                    };
                    if done.is_err() {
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
