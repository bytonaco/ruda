//! Fake capture: a frame every interval of the pipeline clock, no pixels.

use crate::pace::Pacer;
use crate::{Capture, Error, GpuFrame, Source, SourceStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

/// Failures a test or the simulation scripts into fake capture and codecs.
/// Clones share one script.
#[derive(Clone, Debug, Default)]
pub struct FakeFaults(Arc<Script>);

#[derive(Debug, Default)]
struct Script {
    encodes: AtomicU32,
    reconfigures: AtomicU32,
    decodes: AtomicU32,
    device: AtomicU64,
    audio: AtomicBool,
    revoked: AtomicBool,
    dense: AtomicBool,
    rejects: AtomicU32,
    losses: AtomicU32,
    drops: AtomicU32,
    rejected: AtomicU32,
    lost: AtomicU32,
    dropped: AtomicU32,
    keyframe_frames: AtomicU32,
    complex_every: AtomicU32,
}

impl FakeFaults {
    pub fn new() -> Self {
        Self::default()
    }

    /// The next `n` encodes fail with a backend error.
    pub fn fail_encodes(&self, n: u32) {
        self.0.encodes.store(n, Ordering::SeqCst);
    }

    /// The next `n` encoder reconfigures fail with a backend error.
    pub fn fail_reconfigures(&self, n: u32) {
        self.0.reconfigures.store(n, Ordering::SeqCst);
    }

    /// The next `n` decodes fail with a backend error.
    pub fn fail_decodes(&self, n: u32) {
        self.0.decodes.store(n, Ordering::SeqCst);
    }

    /// Audio capture fails: a running one at its next poll, a new one at
    /// once. The loopback went away.
    pub fn fail_audio(&self) {
        self.0.audio.store(true, Ordering::SeqCst);
    }

    /// The user takes away screen capture permission: every capture fails
    /// with [`Error::Revoked`] from its next poll on.
    pub fn revoke_capture(&self) {
        self.0.revoked.store(true, Ordering::SeqCst);
    }

    /// Whether screen capture permission is scripted as taken away.
    pub fn capture_revoked(&self) -> bool {
        self.0.revoked.load(Ordering::SeqCst)
    }

    /// The Source shows a picture too detailed for the bitrate: encoding
    /// it again never makes it sharp, so its repeats never become tiny.
    pub fn set_dense(&self, dense: bool) {
        self.0.dense.store(dense, Ordering::SeqCst);
    }

    /// Whether the Source is scripted to show a dense picture.
    pub fn dense(&self) -> bool {
        self.0.dense.load(Ordering::SeqCst)
    }

    /// Whether audio capture is scripted to fail.
    pub fn audio_fails(&self) -> bool {
        self.0.audio.load(Ordering::SeqCst)
    }

    /// The graphics device is lost: every capture, encoder and decoder
    /// made before now fails until it is recreated.
    pub fn lose_device(&self) {
        self.0.device.fetch_add(1, Ordering::SeqCst);
    }

    /// The device generation a new component is made on.
    pub fn device(&self) -> u64 {
        self.0.device.load(Ordering::SeqCst)
    }

    /// Whether a component made on device `generation` is lost.
    pub fn is_lost(&self, generation: u64) -> bool {
        self.device() > generation
    }

    /// The next `n` captured frames reach capture pacing just after a frame
    /// it passed, so it rejects them, as Windows capture does on a display
    /// faster than the Share.
    pub fn reject_captures(&self, n: u32) {
        self.0.rejects.store(n, Ordering::SeqCst);
    }

    /// The next `n` captured frames are lost for want of a free texture.
    pub fn lose_captures(&self, n: u32) {
        self.0.losses.store(n, Ordering::SeqCst);
    }

    /// The next `n` encodes drop their frame, as a hardware encoder may.
    pub fn drop_encodes(&self, n: u32) {
        self.0.drops.store(n, Ordering::SeqCst);
    }

    /// Fake IDRs from now on are `n` average frames' worth at the bitrate,
    /// as a complex picture makes them; 0 sizes them as a base frame.
    pub fn set_keyframe_frames(&self, n: u32) {
        self.0.keyframe_frames.store(n, Ordering::SeqCst);
    }

    /// Average frames' worth of a fake IDR; 0 means a base frame's.
    pub fn keyframe_frames(&self) -> u32 {
        self.0.keyframe_frames.load(Ordering::SeqCst)
    }

    /// One frame in every `n` is complex, and big: it carries as many
    /// bytes as `(n + 1) / 2` ordinary frames, the other `n - 1` half as
    /// many, so the bitrate holds. 0 or 1 turns it off.
    pub fn complex_every(&self, n: u32) {
        self.0.complex_every.store(n, Ordering::SeqCst);
    }

    /// How much bigger than nominal frame `frame_id` is, in halves.
    pub fn size_halves(&self, frame_id: u64) -> u64 {
        match u64::from(self.0.complex_every.load(Ordering::SeqCst)) {
            0 | 1 => 2,
            n if frame_id.is_multiple_of(n) => n + 1,
            _ => 1,
        }
    }

    /// Frames capture pacing has rejected so far.
    pub fn captures_rejected(&self) -> u32 {
        self.0.rejected.load(Ordering::SeqCst)
    }

    /// Frames lost for want of a free texture so far.
    pub fn captures_lost(&self) -> u32 {
        self.0.lost.load(Ordering::SeqCst)
    }

    /// Encodes dropped so far.
    pub fn encodes_dropped(&self) -> u32 {
        self.0.dropped.load(Ordering::SeqCst)
    }

    /// Takes one scripted capture rejection, if any is left.
    fn take_capture_reject(&self) -> bool {
        let taken = take(&self.0.rejects);
        if taken {
            self.0.rejected.fetch_add(1, Ordering::SeqCst);
        }
        taken
    }

    /// Takes one scripted capture loss, if any is left.
    fn take_capture_loss(&self) -> bool {
        let taken = take(&self.0.losses);
        if taken {
            self.0.lost.fetch_add(1, Ordering::SeqCst);
        }
        taken
    }

    /// Takes one scripted encode drop, if any is left.
    pub fn take_encode_drop(&self) -> bool {
        let taken = take(&self.0.drops);
        if taken {
            self.0.dropped.fetch_add(1, Ordering::SeqCst);
        }
        taken
    }

    /// Takes one scripted encode failure, if any is left.
    pub fn take_encode_failure(&self) -> bool {
        take(&self.0.encodes)
    }

    /// Takes one scripted reconfigure failure, if any is left.
    pub fn take_reconfigure_failure(&self) -> bool {
        take(&self.0.reconfigures)
    }

    /// Takes one scripted decode failure, if any is left.
    pub fn take_decode_failure(&self) -> bool {
        take(&self.0.decodes)
    }
}

fn take(n: &AtomicU32) -> bool {
    n.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| v.checked_sub(1))
        .is_ok()
}

pub struct FakeCapture {
    interval: Duration,
    next_due: Duration,
    next_id: u64,
    size: (u32, u32),
    native: (u32, u32),
    status: SourceStatus,
    faults: FakeFaults,
    device: u64,
    /// The screen does not change: capture delivers nothing.
    still: bool,
    /// Capture pacing, as the Windows capture has it.
    pacer: Pacer,
    /// A frame pacing rejected or the texture pool lost; it goes once the
    /// pacer says it is due, unless a newer one comes first.
    held: Option<GpuFrame>,
}

impl FakeCapture {
    pub fn new(fps: u32) -> Self {
        Self::with_faults(fps, FakeFaults::new())
    }

    pub fn with_faults(fps: u32, faults: FakeFaults) -> Self {
        FakeCapture {
            device: faults.device(),
            faults,
            interval: Duration::from_secs(1) / fps.max(1),
            next_due: Duration::ZERO,
            next_id: 0,
            size: (2560, 1440),
            native: (2560, 1440),
            status: SourceStatus::Live,
            still: false,
            pacer: Pacer::new(fps),
            held: None,
        }
    }

    /// Scripts the screen going still, or moving again: a still screen
    /// delivers no frames, as ScreenCaptureKit and WGC do.
    pub fn set_still(&mut self, still: bool) {
        self.still = still;
    }

    /// Scripts the Source: closed, minimised or live again. A closed
    /// Source stays closed.
    pub fn set_status(&mut self, status: SourceStatus) {
        if self.status != SourceStatus::Closed {
            self.status = status;
        }
    }

    /// Scripts the Source being resized to `size`.
    pub fn set_native_size(&mut self, size: (u32, u32)) {
        self.native = size;
    }

    /// Captures `source`: the frames have its size.
    pub fn of(source: &Source, fps: u32) -> Self {
        Self::of_with_faults(source, fps, FakeFaults::new())
    }

    /// [`of`](Self::of) with scripted failures.
    pub fn of_with_faults(source: &Source, fps: u32, faults: FakeFaults) -> Self {
        FakeCapture {
            size: source.size,
            native: source.size,
            ..Self::with_faults(fps, faults)
        }
    }
}

impl Capture for FakeCapture {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn status(&mut self) -> SourceStatus {
        self.status
    }

    fn native_size(&mut self) -> (u32, u32) {
        self.native
    }

    fn resize(&mut self, size: (u32, u32)) -> Result<(), Error> {
        self.size = size;
        Ok(())
    }

    fn poll(&mut self, now: Duration) -> Result<Option<GpuFrame>, Error> {
        if self.faults.capture_revoked() {
            return Err(Error::Revoked("fake capture permission removed".into()));
        }
        if self.faults.is_lost(self.device) {
            return Err(Error::DeviceLost("fake device lost".into()));
        }
        if self.held.is_some() && self.pacer.release(now) {
            return Ok(self.held.take());
        }
        if now < self.next_due {
            return Ok(None);
        }
        if self.still {
            // Frames stay due: moving again delivers one at once.
            return Ok(None);
        }
        let missed = ((now - self.next_due).as_nanos() / self.interval.as_nanos()) as u32;
        let due = self.next_due + self.interval * missed;
        self.next_due = due + self.interval;
        let frame_id = self.next_id;
        self.next_id += 1;
        let frame = GpuFrame::Fake {
            frame_id,
            capture_ts_us: due.as_micros() as u64,
            picture: frame_id,
        };
        if self.faults.take_capture_reject() {
            // The display delivered one frame just before this one.
            self.pacer.admit(due.saturating_sub(self.interval / 8));
        }
        if !self.pacer.admit(due) {
            self.held = Some(frame);
            return Ok(None);
        }
        if self.faults.take_capture_loss() {
            self.pacer.lost();
            self.held = Some(frame);
            return Ok(None);
        }
        self.held = None;
        Ok(Some(frame))
    }
}

/// Fake audio capture: a 440 Hz tone, cut into chunks as the pipeline
/// clock advances.
pub struct FakeAudioCapture {
    /// Samples per channel delivered so far.
    delivered: u64,
    faults: FakeFaults,
}

impl FakeAudioCapture {
    pub fn new() -> Self {
        Self::with_faults(FakeFaults::new())
    }

    /// A capture that fails as `faults` scripts.
    pub fn with_faults(faults: FakeFaults) -> Self {
        FakeAudioCapture {
            delivered: 0,
            faults,
        }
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
        if self.faults.audio_fails() {
            return Err(Error::Backend("fake audio loopback lost".into()));
        }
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
