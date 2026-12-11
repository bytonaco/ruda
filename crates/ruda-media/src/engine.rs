//! One Peer's media: its own Share (if any), a sender per Viewer, and a
//! decode per subscribed Share. Takes the Room's media commands as method
//! calls and reports `ShareState` back as events.
//!
//! [`MediaEngine::new`] runs everything on the caller's thread when it
//! calls [`step`](MediaEngine::step) and [`receive`](MediaEngine::receive):
//! how the deterministic simulation drives it. [`MediaEngine::threaded`]
//! is the app's: capture, encode and each decode get their own threads.

use crate::audio_out::{AudioOutput, SharedMixer};
use crate::audio_send::{AudioOutbox, AudioSend, AudioThread};
use crate::share::{Clock, Factory, Notify, Share, ShareHandle, ShareThreads};
use crate::viewer::{Outgoing, ReceiveOutcome, ReceiverThread, ShareReceiver, ViewerSender, Wake};
use crate::{
    AudioMixer, Error, ShareSettings, Slot, StallRecovery, StallWatch, Tile, audio_bitrate,
};
use crate::{LayerSelector, PathSample, RateController, SharerHint};
use ruda_capture::audio::AudioCapture;
use ruda_capture::audio_apps::AppKey;
#[cfg(feature = "fake")]
use ruda_capture::fake::FakeFaults;
use ruda_capture::{Capture, GpuFrame, Source, SourceKind};
use ruda_codec::{Decoder, Encoder, Kind};
use ruda_proto::{
    Caps, Codec, DATAGRAM_AUDIO, DATAGRAM_FEEDBACK, Delivery, EndpointId, Feedback, FrameReport,
    KeyframeReason, Preset, ShareId, ShareState, ShareStatus, decode_audio, decode_feedback,
    decode_video_frame, encode_feedback,
};
use ruda_transport::Stats;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Makes the platform's capture and codecs.
pub trait Backend {
    type Capture: Capture + 'static;
    type Encoder: Encoder + 'static;
    type Decoder: Decoder + 'static;
    fn capture(&mut self, preset: Preset) -> Result<Self::Capture, Error>;
    /// An encoder for frames of `size`, the capture's.
    fn encoder(&mut self, preset: Preset, size: (u32, u32)) -> Result<Self::Encoder, Error>;
    fn decoder(&mut self) -> Result<Self::Decoder, Error>;

    /// Capture of the system's audio minus Rudá's own, for a Share with
    /// audio on. Backends without it keep this default and the Share goes
    /// out without sound.
    fn audio_capture(&mut self, _: &ShareSettings) -> Result<Box<dyn AudioCapture>, Error> {
        Err(ruda_capture::Error::Backend("no audio capture on this platform".into()).into())
    }

    /// Capture of only `apps`' sound, mixed, for a Share in per-app mode.
    /// System sounds and Rudá are never in it. Backends without it keep
    /// this default and the Share goes out without sound.
    fn app_audio_capture(
        &mut self,
        _: &ShareSettings,
        apps: &std::collections::BTreeSet<AppKey>,
    ) -> Result<Box<dyn AudioCapture>, Error> {
        let _ = apps;
        Err(ruda_capture::Error::Backend("no per-app audio on this platform".into()).into())
    }

    /// Capture for a Sharer's own settings. Backends that honour resolution,
    /// fps or cursor choices override it; the default knows presets only.
    fn capture_with(&mut self, settings: &ShareSettings) -> Result<Self::Capture, Error> {
        self.capture(settings.preset())
    }

    /// Capture of `source`, the main Display for `None`, with a Sharer's
    /// own settings. Backends that can capture a chosen Source override it.
    fn capture_source(
        &mut self,
        settings: &ShareSettings,
        source: Option<&Source>,
    ) -> Result<Self::Capture, Error> {
        let _ = source;
        self.capture_with(settings)
    }

    /// An encoder for a Sharer's own settings, see
    /// [`capture_with`](Self::capture_with).
    fn encoder_with(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
    ) -> Result<Self::Encoder, Error> {
        self.encoder(settings.preset(), size)
    }

    /// Makes a new capture like the one `capture_with` made, for a Share
    /// to recreate it after a failure. None: the Share fails at once.
    fn capture_factory(
        &mut self,
        settings: &ShareSettings,
        source: Option<&Source>,
    ) -> Option<Factory<Self::Capture>> {
        let _ = (settings, source);
        None
    }

    /// Makes a new encoder like the one `encoder_with` made, see
    /// [`capture_factory`](Self::capture_factory).
    fn encoder_factory(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
    ) -> Option<Factory<Self::Encoder>> {
        let _ = (settings, size);
        None
    }

    /// Like [`encoder_factory`](Self::encoder_factory) for an encoder making
    /// `codec`. The default covers H.264 only.
    fn encoder_factory_for(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
        codec: Codec,
    ) -> Option<Factory<Self::Encoder>> {
        match codec {
            Codec::H264 => self.encoder_factory(settings, size),
            _ => None,
        }
    }

    /// Makes a new decoder, for a watched Share to recreate its own after
    /// an error. None: the first error asks for an IDR and nothing more.
    fn decoder_factory(&mut self) -> Option<Factory<Self::Decoder>> {
        None
    }

    /// An encoder making `codec`. Backends without HEVC keep the default:
    /// H.264 only.
    fn encoder_for(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
        codec: Codec,
    ) -> Result<Self::Encoder, Error> {
        match codec {
            Codec::H264 => self.encoder_with(settings, size),
            _ => Err(ruda_codec::Error::NoHardware.into()),
        }
    }

    /// A decoder for a Share of `codec`; see [`encoder_for`](Self::encoder_for).
    fn decoder_for(&mut self, codec: Codec) -> Result<Self::Decoder, Error> {
        match codec {
            Codec::H264 => self.decoder(),
            _ => Err(ruda_codec::Error::NoHardware.into()),
        }
    }

    /// What this device can do beyond H.264, probed at launch for `Hello`.
    fn caps(&self) -> Caps {
        Caps::empty()
    }

    /// Makes a new decoder of `codec`, see
    /// [`decoder_factory`](Self::decoder_factory). Backends with HEVC
    /// override it: without a factory a Viewer never gives up on a codec.
    fn decoder_factory_for(&mut self, codec: Codec) -> Option<Factory<Self::Decoder>> {
        match codec {
            Codec::H264 => self.decoder_factory(),
            _ => None,
        }
    }
}

/// The codec crate's kind of a wire codec; `None` for one this build does
/// not know.
pub fn kind_of(codec: Codec) -> Option<Kind> {
    match codec {
        Codec::H264 => Some(Kind::H264),
        Codec::Hevc => Some(Kind::Hevc),
        Codec::Unknown => None,
    }
}

/// Fake capture and codecs: frames without pixels.
#[cfg(feature = "fake")]
#[derive(Default)]
pub struct FakeBackend;

/// [`FakeBackend`] whose capture and codecs fail as a [`FakeFaults`]
/// script says, and which recreates them after a failure.
#[cfg(feature = "fake")]
#[derive(Clone, Default)]
pub struct ScriptedBackend {
    faults: FakeFaults,
    /// Its encoders mark LTR frames and recover from acked ones.
    pub ltr: bool,
    /// Every HEVC decode fails, as on a driver that advertised HEVC but
    /// breaks when used.
    pub broken_hevc_decode: bool,
}

#[cfg(feature = "fake")]
impl ScriptedBackend {
    pub fn new(faults: FakeFaults) -> Self {
        ScriptedBackend {
            faults,
            ltr: false,
            broken_hevc_decode: false,
        }
    }
}

#[cfg(feature = "fake")]
impl Backend for ScriptedBackend {
    type Capture = ruda_capture::fake::FakeCapture;
    type Encoder = ruda_codec::fake::FakeEncoder;
    type Decoder = FlakyDecoder;

    fn capture(&mut self, preset: Preset) -> Result<Self::Capture, Error> {
        Ok(ruda_capture::fake::FakeCapture::with_faults(
            crate::preset_fps(preset),
            self.faults.clone(),
        ))
    }

    /// Frames are padded to the preset's bitrate, so links feel it.
    fn encoder(&mut self, preset: Preset, size: (u32, u32)) -> Result<Self::Encoder, Error> {
        self.encoder_with(&ShareSettings::from_preset(preset), size)
    }

    fn decoder(&mut self) -> Result<Self::Decoder, Error> {
        Ok(FlakyDecoder::Fake(
            ruda_codec::fake::FakeDecoder::with_faults(self.faults.clone()),
        ))
    }

    fn audio_capture(&mut self, _: &ShareSettings) -> Result<Box<dyn AudioCapture>, Error> {
        if self.faults.audio_fails() {
            return Err(ruda_capture::Error::Backend("fake audio loopback lost".into()).into());
        }
        Ok(Box::new(ruda_capture::fake::FakeAudioCapture::with_faults(
            self.faults.clone(),
        )))
    }

    /// The fake machine's apps all sound alike: the same fake tone.
    fn app_audio_capture(
        &mut self,
        settings: &ShareSettings,
        _: &std::collections::BTreeSet<AppKey>,
    ) -> Result<Box<dyn AudioCapture>, Error> {
        self.audio_capture(settings)
    }

    fn capture_with(&mut self, settings: &ShareSettings) -> Result<Self::Capture, Error> {
        Ok(ruda_capture::fake::FakeCapture::with_faults(
            settings.fps,
            self.faults.clone(),
        ))
    }

    fn encoder_with(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
    ) -> Result<Self::Encoder, Error> {
        let encoder = ruda_codec::fake::FakeEncoder::with_faults(
            Some(settings.encode_config(size)),
            self.faults.clone(),
        );
        Ok(if self.ltr {
            encoder.with_ltr()
        } else {
            encoder
        })
    }

    fn capture_source(
        &mut self,
        settings: &ShareSettings,
        source: Option<&Source>,
    ) -> Result<Self::Capture, Error> {
        Ok(match source {
            Some(source) => ruda_capture::fake::FakeCapture::of_with_faults(
                source,
                settings.fps,
                self.faults.clone(),
            ),
            None => self.capture_with(settings)?,
        })
    }

    fn capture_factory(
        &mut self,
        settings: &ShareSettings,
        source: Option<&Source>,
    ) -> Option<Factory<Self::Capture>> {
        let (mut backend, settings, source) = (self.clone(), *settings, source.cloned());
        Some(Box::new(move || {
            backend.capture_source(&settings, source.as_ref())
        }))
    }

    fn encoder_factory(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
    ) -> Option<Factory<Self::Encoder>> {
        let (mut backend, settings) = (self.clone(), *settings);
        Some(Box::new(move || backend.encoder_with(&settings, size)))
    }

    fn encoder_factory_for(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
        codec: Codec,
    ) -> Option<Factory<Self::Encoder>> {
        let (mut backend, settings) = (self.clone(), *settings);
        Some(Box::new(move || {
            backend.encoder_for(&settings, size, codec)
        }))
    }

    fn decoder_factory(&mut self) -> Option<Factory<Self::Decoder>> {
        let mut backend = self.clone();
        Some(Box::new(move || backend.decoder()))
    }

    fn encoder_for(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
        codec: Codec,
    ) -> Result<Self::Encoder, Error> {
        let kind = kind_of(codec).ok_or(ruda_codec::Error::NoHardware)?;
        Ok(self.encoder_with(settings, size)?.of_kind(kind))
    }

    fn decoder_for(&mut self, codec: Codec) -> Result<Self::Decoder, Error> {
        let kind = kind_of(codec).ok_or(ruda_codec::Error::NoHardware)?;
        if codec == Codec::Hevc && self.broken_hevc_decode {
            return Ok(FlakyDecoder::Broken);
        }
        Ok(FlakyDecoder::Fake(
            ruda_codec::fake::FakeDecoder::with_faults(self.faults.clone()).of_kind(kind),
        ))
    }

    fn decoder_factory_for(&mut self, codec: Codec) -> Option<Factory<Self::Decoder>> {
        let mut backend = self.clone();
        Some(Box::new(move || backend.decoder_for(codec)))
    }

    /// A fake machine decodes and encodes everything.
    fn caps(&self) -> Caps {
        Caps(Caps::HEVC_DECODE.0 | Caps::HEVC_ENCODE.0)
    }
}

#[cfg(feature = "fake")]
impl Backend for FakeBackend {
    type Capture = ruda_capture::fake::FakeCapture;
    type Encoder = ruda_codec::fake::FakeEncoder;
    type Decoder = ruda_codec::fake::FakeDecoder;

    fn capture(&mut self, preset: Preset) -> Result<Self::Capture, Error> {
        ScriptedBackend::default().capture(preset)
    }

    fn encoder(&mut self, preset: Preset, size: (u32, u32)) -> Result<Self::Encoder, Error> {
        ScriptedBackend::default().encoder(preset, size)
    }

    fn decoder(&mut self) -> Result<Self::Decoder, Error> {
        Ok(ruda_codec::fake::FakeDecoder::default())
    }

    fn audio_capture(&mut self, _: &ShareSettings) -> Result<Box<dyn AudioCapture>, Error> {
        Ok(Box::new(ruda_capture::fake::FakeAudioCapture::new()))
    }

    fn app_audio_capture(
        &mut self,
        settings: &ShareSettings,
        _: &std::collections::BTreeSet<AppKey>,
    ) -> Result<Box<dyn AudioCapture>, Error> {
        self.audio_capture(settings)
    }

    fn capture_with(&mut self, settings: &ShareSettings) -> Result<Self::Capture, Error> {
        ScriptedBackend::default().capture_with(settings)
    }

    fn encoder_with(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
    ) -> Result<Self::Encoder, Error> {
        ScriptedBackend::default().encoder_with(settings, size)
    }

    fn capture_source(
        &mut self,
        settings: &ShareSettings,
        source: Option<&Source>,
    ) -> Result<Self::Capture, Error> {
        Ok(match source {
            Some(source) => ruda_capture::fake::FakeCapture::of(source, settings.fps),
            None => ruda_capture::fake::FakeCapture::new(settings.fps),
        })
    }

    fn encoder_for(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
        codec: Codec,
    ) -> Result<Self::Encoder, Error> {
        let kind = kind_of(codec).ok_or(ruda_codec::Error::NoHardware)?;
        Ok(ruda_codec::fake::FakeEncoder::with_kind(
            settings.encode_config(size),
            kind,
        ))
    }

    fn decoder_for(&mut self, codec: Codec) -> Result<Self::Decoder, Error> {
        let kind = kind_of(codec).ok_or(ruda_codec::Error::NoHardware)?;
        Ok(ruda_codec::fake::FakeDecoder::with_kind(kind))
    }

    /// A fake machine decodes and encodes everything.
    fn caps(&self) -> Caps {
        Caps(Caps::HEVC_DECODE.0 | Caps::HEVC_ENCODE.0)
    }
}

/// What [`ScriptedBackend`] decodes with.
#[cfg(feature = "fake")]
pub enum FlakyDecoder {
    Fake(ruda_codec::fake::FakeDecoder),
    Broken,
}

#[cfg(feature = "fake")]
impl Decoder for FlakyDecoder {
    fn decode(&mut self, data: &[u8]) -> Result<GpuFrame, ruda_codec::Error> {
        match self {
            FlakyDecoder::Fake(d) => d.decode(data),
            FlakyDecoder::Broken => Err(ruda_codec::Error::Backend("HEVC decode failed".into())),
        }
    }
}

/// A platform with no hardware video: every Share and watch fails with
/// "hardware video not available".
#[derive(Clone, Copy, Debug, Default)]
pub struct NoMedia;

/// Capture and codecs that cannot exist.
pub enum Unavailable {}

impl Capture for Unavailable {
    fn size(&self) -> (u32, u32) {
        match *self {}
    }

    fn poll(&mut self, _: Duration) -> Result<Option<GpuFrame>, ruda_capture::Error> {
        match *self {}
    }
}

impl Encoder for Unavailable {
    fn encode(
        &mut self,
        _: GpuFrame,
        _: bool,
    ) -> Result<ruda_codec::EncodedFrame, ruda_codec::Error> {
        match *self {}
    }
}

impl Decoder for Unavailable {
    fn decode(&mut self, _: &[u8]) -> Result<GpuFrame, ruda_codec::Error> {
        match *self {}
    }
}

impl Backend for NoMedia {
    type Capture = Unavailable;
    type Encoder = Unavailable;
    type Decoder = Unavailable;

    fn capture(&mut self, _: Preset) -> Result<Unavailable, Error> {
        Err(ruda_codec::Error::NoHardware.into())
    }

    fn encoder(&mut self, _: Preset, _: (u32, u32)) -> Result<Unavailable, Error> {
        Err(ruda_codec::Error::NoHardware.into())
    }

    fn decoder(&mut self) -> Result<Unavailable, Error> {
        Err(ruda_codec::Error::NoHardware.into())
    }
}

/// A watching Viewer sends its Sharer Feedback this often.
pub const FEEDBACK_INTERVAL: Duration = Duration::from_millis(50);
/// No frame for this long counts as one stall in the Feedback.
pub const STALL_GAP: Duration = Duration::from_millis(250);

/// What a Viewer has seen of one watched Share since its last Feedback.
#[derive(Default)]
struct Report {
    generation: u32,
    seq: u32,
    stalls: u16,
    frames: Vec<FrameReport>,
    last_arrival: Option<Duration>,
    last_sent: Option<Duration>,
}

/// The wire form of what a Share captures.
pub fn share_source(
    share_id: ShareId,
    generation: u32,
    source: &Source,
) -> ruda_proto::ShareSource {
    ruda_proto::ShareSource {
        share_id,
        generation,
        kind: match source.kind {
            SourceKind::Display => ruda_proto::SourceKind::Display,
            SourceKind::Window => ruda_proto::SourceKind::Window,
        },
        name: ruda_proto::normalize_source_name(&source.name),
    }
}

/// What media tells the Room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaEvent {
    /// The local Share changed; the Room sends it to every Member.
    ShareState(ShareState),
    /// What the local Share captures: sent after every start and Change
    /// Source, once the `ShareState` of that generation.
    ShareSource {
        share_id: ShareId,
        generation: u32,
        source: Source,
    },
    /// A watched Share needs an IDR from its Sharer.
    KeyframeNeeded {
        share_id: ShareId,
        reason: KeyframeReason,
    },
    /// The layer policy changed what one Viewer of the local Share gets;
    /// the Room tells that Viewer.
    Delivery {
        share_id: ShareId,
        viewer: EndpointId,
        delivery: Delivery,
    },
    /// Advice for the Sharer changed. Media never changes the preset.
    SharerHint(SharerHint),
    /// A watched Share's decoder failed past its retry budget: this device
    /// cannot play its codec. The Room tells every Member.
    DecodeFailed { share_id: ShareId },
    /// The local Share stopped by itself: its encoder (or the GPU) kept
    /// failing past the recovery budget. The Room is told it ended in a
    /// `ShareState` event too.
    ShareFailed { share_id: ShareId, reason: String },
    /// The local Share stopped because capture permission was taken away
    /// (or a Windows capture stream failed): "Screen recording permission
    /// removed · Open Settings". The Room is told it ended in a
    /// `ShareState` event too.
    CaptureRevoked { share_id: ShareId },
    /// The local Share's audio stopped or never started (the loopback
    /// failed): the Sharer sees an "Audio stopped" toast. Video goes on.
    AudioStopped { share_id: ShareId },
    /// A watched Share lost a base frame: ask its Sharer for an LTR-P
    /// frame (`LtrRecovery`).
    LtrRecovery {
        share_id: ShareId,
        last_good_frame_id: u64,
    },
    /// A watched Share's LTR frame decoded: ack it to the Sharer.
    LtrAck { share_id: ShareId, frame_id: u64 },
}

impl MediaEvent {
    /// What a receive outcome asks of the Room, in order.
    fn from_outcome(share_id: ShareId, out: ReceiveOutcome) -> Vec<MediaEvent> {
        let mut events = Vec::new();
        if let Some(frame_id) = out.ltr_ack {
            events.push(MediaEvent::LtrAck { share_id, frame_id });
        }
        if let Some(last_good_frame_id) = out.ltr_recovery {
            events.push(MediaEvent::LtrRecovery {
                share_id,
                last_good_frame_id,
            });
        }
        if let Some(reason) = out.keyframe_needed {
            events.push(MediaEvent::KeyframeNeeded { share_id, reason });
        }
        events
    }
}

/// The stall rule of one watched Share, with the display puts it has seen.
#[derive(Default)]
struct Stall {
    rule: StallRecovery,
    puts: u64,
}

/// The frame id of the `n`th probe: the top bit keeps probe ids apart
/// from every id the encoder gives out. Receivers tell probes by the
/// header's probe flag, not by the id.
fn probe_frame_id(n: u64) -> u64 {
    const PROBE_IDS: u64 = 1 << 63;
    PROBE_IDS | n
}

type OwnShare<B> = Share<<B as Backend>::Capture, <B as Backend>::Encoder>;

/// A part of the engine that either steps on the caller's thread or runs
/// on its own thread.
// One per engine and never moved after it starts: boxing the big stepped
// variant would buy nothing.
#[allow(clippy::large_enum_variant)]
enum Driven<S, R> {
    Stepped(S),
    Running(R),
}

impl<S, R> Driven<S, R> {
    /// The thread of a running part, giving up ownership; a stepped part
    /// has none to stop.
    fn into_running(self) -> Option<R> {
        match self {
            Driven::Running(r) => Some(r),
            Driven::Stepped(_) => None,
        }
    }
}

/// The local Share.
type Own<B> = Driven<OwnShare<B>, ShareThreads>;

/// The local Share's audio.
type OwnAudio = Driven<AudioSend, AudioThread>;

/// A watched Share's decode.
type Decode<D> = Driven<ShareReceiver<D>, ReceiverThread>;

impl<C: Capture + 'static, E: Encoder + 'static> Driven<Share<C, E>, ShareThreads> {
    fn handle(&self) -> ShareHandle {
        match self {
            Driven::Stepped(s) => s.handle(),
            Driven::Running(t) => t.handle(),
        }
    }
}

impl<D: Decoder> Decode<D> {
    fn display(&self) -> &Arc<Slot<GpuFrame>> {
        match self {
            Driven::Stepped(r) => r.display(),
            Driven::Running(t) => t.display(),
        }
    }

    fn decode_errors(&self) -> u64 {
        match self {
            Driven::Stepped(r) => r.decode_errors(),
            Driven::Running(t) => t.decode_errors(),
        }
    }

    fn failed(&self) -> bool {
        match self {
            Driven::Stepped(r) => r.failed(),
            Driven::Running(t) => t.failed(),
        }
    }
}

/// How the app runs media on threads.
struct Threads {
    clock: Clock,
    wake: Wake,
    on_encoded: Option<Notify>,
}

pub struct MediaEngine<B: Backend> {
    backend: B,
    threads: Option<Threads>,
    share: Option<Own<B>>,
    /// Codec each watched Share is decoded as.
    codecs: BTreeMap<ShareId, Codec>,
    /// Watched Shares whose decode failure was already reported.
    failed: std::collections::BTreeSet<ShareId>,
    senders: BTreeMap<EndpointId, ViewerSender>,
    receivers: BTreeMap<ShareId, Decode<B::Decoder>>,
    /// Stall UI per watched Share.
    stalls: BTreeMap<ShareId, StallWatch>,
    /// Stall IDR rule per watched Share.
    stall_idr: BTreeMap<ShareId, Stall>,
    /// Bitrate policy of the local Share.
    rate: Option<RateController>,
    /// Settings and Source of the local Share, kept for a Change Source.
    live: Option<(ShareSettings, Source)>,
    /// Layer and pause policy of the local Share's Viewers.
    layers: Option<LayerSelector>,
    /// The `ShareState` the Room was last told of the local Share.
    announced: Option<ShareState>,
    /// Frames reset on deadline so far, by Peer.
    resets: BTreeMap<EndpointId, u64>,
    hint: SharerHint,
    probes_sent: u64,
    /// Feedback owed to the Sharer of each watched Share.
    reports: BTreeMap<ShareId, Report>,
    /// Slot waits of Shares and decodes already gone.
    past_wait: Duration,
    events: VecDeque<MediaEvent>,
    audio: Option<OwnAudio>,
    audio_outbox: Option<AudioOutbox>,
    /// The generation the audio packets carry; follows Change Source.
    audio_generation: Option<Arc<AtomicU32>>,
    /// Set by the audio thread when capture dies.
    audio_failed: Arc<AtomicBool>,
    /// Why the last audio start or run failed.
    audio_error: Option<String>,
    mixer: SharedMixer,
    output: Option<AudioOutput>,
    /// When audio last arrived for each watched Share.
    audio_heard: BTreeMap<ShareId, Duration>,
    /// Per-app mode: share only these apps' sound. `None` is all audio.
    audio_apps: Option<std::collections::BTreeSet<AppKey>>,
}

/// Audio that arrived this recently is still flowing.
const AUDIO_FLOWING: Duration = Duration::from_millis(100);

impl<B: Backend> MediaEngine<B> {
    pub fn new(backend: B) -> Self {
        MediaEngine {
            backend,
            threads: None,
            share: None,
            codecs: BTreeMap::new(),
            failed: std::collections::BTreeSet::new(),
            senders: BTreeMap::new(),
            receivers: BTreeMap::new(),
            stalls: BTreeMap::new(),
            stall_idr: BTreeMap::new(),
            rate: None,
            live: None,
            layers: None,
            announced: None,
            resets: BTreeMap::new(),
            hint: SharerHint::default(),
            probes_sent: 0,
            reports: BTreeMap::new(),
            past_wait: Duration::ZERO,
            events: VecDeque::new(),
            audio: None,
            audio_outbox: None,
            audio_generation: None,
            audio_failed: Arc::new(AtomicBool::new(false)),
            audio_error: None,
            mixer: Arc::new(Mutex::new(AudioMixer::new())),
            output: None,
            audio_heard: BTreeMap::new(),
            audio_apps: None,
        }
    }

    /// The backend, e.g. to change what a fake one does.
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// Runs the local Share and each watched Share's decode on their own
    /// threads. Each decode calls `wake` after every frame it shows.
    pub fn threaded(backend: B, clock: Clock, wake: Wake) -> Self {
        let mut engine = Self::new(backend);
        engine.threads = Some(Threads {
            clock,
            wake,
            on_encoded: None,
        });
        engine
    }

    /// Calls `notify` on the encode thread after each encoded frame, so the
    /// driver can send it at once. Threaded engines only.
    pub fn on_encoded(&mut self, notify: Notify) {
        if let Some(threads) = &mut self.threads {
            threads.on_encoded = Some(notify);
        }
    }

    pub fn poll_event(&mut self) -> Option<MediaEvent> {
        if let Some(handle) = self.share()
            && let Some(reason) = handle.failure()
        {
            let share_id = handle.state().share_id;
            let revoked = handle.revoked();
            self.stop_share(share_id);
            self.events.push_back(if revoked {
                MediaEvent::CaptureRevoked { share_id }
            } else {
                MediaEvent::ShareFailed { share_id, reason }
            });
        }
        if self.audio_failed.swap(false, Ordering::Relaxed) {
            self.stop_audio();
            self.audio_error = Some("audio capture stopped".into());
            if let Some(handle) = self.share() {
                handle.set_has_audio(false);
                self.events
                    .push_back(MediaEvent::ShareState(handle.state()));
                self.events.push_back(MediaEvent::AudioStopped {
                    share_id: handle.state().share_id,
                });
            }
        }
        for (share_id, decode) in &self.receivers {
            if let Driven::Running(t) = decode {
                while let Some(out) = t.poll_outcome() {
                    if out.failed
                        && self.codecs.get(share_id).is_some_and(|c| *c != Codec::H264)
                        && self.failed.insert(*share_id)
                    {
                        self.events.push_back(MediaEvent::DecodeFailed {
                            share_id: *share_id,
                        });
                    }
                    self.events.extend(MediaEvent::from_outcome(*share_id, out));
                }
            }
        }
        self.announce_share();
        self.events.pop_front()
    }

    /// Tells the Room when the Source closed, was minimised or restored,
    /// or was resized: the pipeline notices these on its own threads.
    fn announce_share(&mut self) {
        let Some(handle) = self.share() else { return };
        let state = handle.state();
        let Some(old) = self.announced else { return };
        if state.state != ShareStatus::Ended
            && (state.state, state.width, state.height) != (old.state, old.width, old.height)
        {
            self.announced = Some(state);
            self.events.push_back(MediaEvent::ShareState(state));
        }
    }

    /// The local Share's capture, when it runs on the caller's thread.
    /// Scripts a fake Source in the simulation.
    pub fn capture_mut(&mut self) -> Option<&mut B::Capture> {
        match &mut self.share {
            Some(Driven::Stepped(share)) => Some(share.capture_mut()),
            _ => None,
        }
    }

    /// The local Share, if one is running.
    pub fn share(&self) -> Option<ShareHandle> {
        self.share.as_ref().map(Driven::handle)
    }

    fn own(&self, share_id: ShareId) -> Option<ShareHandle> {
        self.share().filter(|h| h.state().share_id == share_id)
    }

    pub fn start_share(&mut self, share_id: ShareId, preset: Preset) -> Result<(), Error> {
        self.start_share_with(share_id, &ShareSettings::from_preset(preset))
    }

    /// Starts the local Share with a Sharer's own settings, on the main
    /// Display.
    pub fn start_share_with(
        &mut self,
        share_id: ShareId,
        settings: &ShareSettings,
    ) -> Result<(), Error> {
        self.start_share_from(share_id, settings, None)
    }

    /// Starts the local Share capturing `source`, the main Display for
    /// `None`.
    pub fn start_share_from(
        &mut self,
        share_id: ShareId,
        settings: &ShareSettings,
        source: Option<&Source>,
    ) -> Result<(), Error> {
        if self.share.is_some() {
            return Err(Error::AlreadySharing);
        }
        let capture = self.backend.capture_source(settings, source)?;
        let codec = settings.requested_codec();
        let encoder = self.backend.encoder_for(settings, capture.size(), codec)?;
        let known = source.cloned().unwrap_or_else(|| Source {
            kind: SourceKind::Display,
            id: 0,
            name: "Display 1".into(),
            app: None,
            size: capture.size(),
        });
        let (capture_factory, encoder_factory) = (
            self.backend.capture_factory(settings, source),
            self.backend
                .encoder_factory_for(settings, capture.size(), codec),
        );
        let mut share = Share::with_codec(share_id, settings, codec, capture, encoder);
        if let (Some(capture), Some(encoder)) = (capture_factory, encoder_factory) {
            share = share.with_recovery(capture, encoder);
        }
        self.rate = Some(RateController::for_settings(settings));
        self.layers = Some(LayerSelector::for_settings(settings));
        self.audio_error = None;
        if settings.audio {
            self.start_audio(share_id, settings, &share.handle());
        }
        let state = share.handle().state();
        self.announced = Some(state);
        self.events.push_back(MediaEvent::ShareState(state));
        self.events.push_back(MediaEvent::ShareSource {
            share_id,
            generation: state.generation,
            source: known.clone(),
        });
        self.live = Some((*settings, known));
        self.share = Some(self.run(share));
        Ok(())
    }

    fn run(&self, share: OwnShare<B>) -> Own<B> {
        match &self.threads {
            None => Driven::Stepped(share),
            Some(threads) => {
                if let Some(notify) = &threads.on_encoded {
                    share.handle().on_encoded(notify.clone());
                }
                Driven::Running(share.spawn(threads.clock.clone()))
            }
        }
    }

    /// Change Source: captures `source` from now on, as the same Share. The
    /// generation goes up and an IDR is forced, so Viewers drop what the old
    /// Source sent and carry on with one continuous Share. On failure the
    /// old Source keeps running.
    pub fn change_source(&mut self, share_id: ShareId, source: &Source) -> Result<(), Error> {
        let Some(old) = self.own(share_id) else {
            return Ok(());
        };
        let Some((settings, _)) = self.live.clone() else {
            return Ok(());
        };
        let capture = self.backend.capture_source(&settings, Some(source))?;
        let codec = old.state().codec;
        let encoder = self.backend.encoder_for(&settings, capture.size(), codec)?;
        let generation = old.state().generation + 1;
        let (capture_factory, encoder_factory) = (
            self.backend.capture_factory(&settings, Some(source)),
            self.backend
                .encoder_factory_for(&settings, capture.size(), codec),
        );
        let mut share = Share::with_codec(share_id, &settings, codec, capture, encoder);
        if let (Some(capture), Some(encoder)) = (capture_factory, encoder_factory) {
            share = share.with_recovery(capture, encoder);
        }
        let handle = share.handle();
        handle.set_generation(generation);
        handle.set_bitrate(old.bitrate());
        handle.set_has_audio(old.state().has_audio);
        if let Some(g) = &self.audio_generation {
            g.store(generation, Ordering::Relaxed);
        }
        // The Viewers move to the new pipeline; each gets an IDR first.
        for viewer in old.viewer_ids() {
            let slot = handle.add_viewer(viewer);
            self.senders
                .insert(viewer, ViewerSender::new(&handle, slot));
        }
        self.past_wait = self.past_wait.max(old.max_slot_wait());
        let own = self.run(share);
        if let Some(threads) = self.share.replace(own).and_then(Driven::into_running) {
            threads.stop();
        }
        let state = handle.state();
        self.announced = Some(state);
        self.live = Some((settings, source.clone()));
        self.events.push_back(MediaEvent::ShareState(state));
        self.events.push_back(MediaEvent::ShareSource {
            share_id,
            generation,
            source: source.clone(),
        });
        Ok(())
    }

    /// What the local Share captures, if it is sharing.
    pub fn source(&self) -> Option<&Source> {
        self.live.as_ref().map(|(_, source)| source)
    }

    pub fn stop_share(&mut self, share_id: ShareId) {
        let Some(handle) = self.own(share_id) else {
            return;
        };
        self.past_wait = self.past_wait.max(handle.max_slot_wait());
        if let Some(threads) = self.share.take().and_then(Driven::into_running) {
            threads.stop();
        }
        self.senders.clear();
        self.stop_audio();
        self.rate = None;
        self.live = None;
        self.layers = None;
        self.announced = None;
        self.set_hint(SharerHint::default());
        let mut state = handle.state();
        state.state = ShareStatus::Ended;
        self.events.push_back(MediaEvent::ShareState(state));
    }

    /// Starts the Share's audio. A failure leaves the Share without sound:
    /// video goes on and `has_audio` stays false.
    fn start_audio(&mut self, share_id: ShareId, settings: &ShareSettings, handle: &ShareHandle) {
        // Rudá's own audio client must exist before the tap, so the tap can
        // leave it out: start playback first.
        self.ensure_output();
        let generation = handle.state().generation;
        let capture = match &self.audio_apps {
            Some(apps) => self.backend.app_audio_capture(settings, apps),
            None => self.backend.audio_capture(settings),
        };
        let started = capture.and_then(|capture| {
            AudioSend::new(
                share_id,
                generation,
                audio_bitrate(settings.base()),
                capture,
            )
        });
        match started {
            Ok(send) => {
                self.audio_outbox = Some(send.outbox());
                self.audio_generation = Some(send.generation_handle());
                self.audio = Some(match &self.threads {
                    None => Driven::Stepped(send),
                    Some(t) => {
                        Driven::Running(send.spawn(t.clock.clone(), self.audio_failed.clone()))
                    }
                });
                handle.set_has_audio(true);
            }
            Err(e) => {
                self.audio_error = Some(e.to_string());
                self.events.push_back(MediaEvent::AudioStopped { share_id });
            }
        }
    }

    /// Picks the apps whose sound a Share carries: `Some` for per-app mode,
    /// `None` for all audio. A live Share with audio taps again at once.
    pub fn set_audio_apps(&mut self, apps: Option<std::collections::BTreeSet<AppKey>>) {
        if apps == self.audio_apps {
            return;
        }
        self.audio_apps = apps;
        if let (Some(handle), Some((settings, _))) = (self.share(), self.live.clone())
            && settings.audio
        {
            self.stop_audio();
            self.audio_error = None;
            handle.set_has_audio(false);
            self.start_audio(handle.state().share_id, &settings, &handle);
            self.events
                .push_back(MediaEvent::ShareState(handle.state()));
        }
    }

    /// The apps a Share's audio is limited to, if per-app.
    pub fn audio_apps(&self) -> Option<&std::collections::BTreeSet<AppKey>> {
        self.audio_apps.as_ref()
    }

    fn stop_audio(&mut self) {
        if let Some(t) = self.audio.take().and_then(Driven::into_running) {
            t.stop();
        }
        self.audio = None;
        self.audio_outbox = None;
        self.audio_generation = None;
    }

    /// Why the local Share has no audio though it was asked for, if so.
    pub fn audio_error(&self) -> Option<&str> {
        self.audio_error.as_deref()
    }

    /// Opens the output device (threaded engines only).
    fn ensure_output(&mut self) {
        if self.output.is_none()
            && let Some(t) = &self.threads
        {
            self.output = Some(AudioOutput::start(self.mixer.clone(), t.clock.clone()));
        }
    }

    /// The local Share's audio datagrams, one copy per subscribed Viewer.
    /// The driver sends them before video: they never wait behind it, and
    /// they go whatever state the Viewer's video is in.
    pub fn outgoing_audio(&mut self) -> Vec<(EndpointId, Vec<u8>)> {
        let Some(outbox) = &self.audio_outbox else {
            return Vec::new();
        };
        let packets = outbox.take();
        let mut out = Vec::with_capacity(packets.len() * self.senders.len());
        for packet in &packets {
            for viewer in self.senders.keys() {
                out.push((*viewer, packet.clone()));
            }
        }
        out
    }

    /// Mutes or unmutes a watched Share for this Viewer only.
    pub fn set_audio_muted(&mut self, share_id: ShareId, muted: bool) {
        self.mixer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_local_mute(share_id, muted);
    }

    pub fn audio_muted(&self, share_id: ShareId) -> bool {
        self.mixer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .local_mute(share_id)
    }

    /// Fills `out` (interleaved stereo, 48 kHz) with what the Viewer hears
    /// at `now`. The output device does this itself in a threaded engine.
    pub fn pull_audio(&mut self, now: Duration, out: &mut [f32]) {
        self.mixer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mix(now, out);
    }

    /// Jitter-buffer counters of a heard Share.
    pub fn audio_stats(&self, share_id: ShareId) -> Option<crate::JitterStats> {
        self.mixer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stats(share_id)
    }

    /// Mutes audio of Shares whose link is down, and unmutes it when it
    /// returns. Video that merely pauses leaves audio playing.
    fn sync_audio_stalls(&mut self, now: Duration) {
        let mut mixer = self.mixer.lock().unwrap_or_else(|e| e.into_inner());
        for (share_id, watch) in &self.stalls {
            let flowing = self
                .audio_heard
                .get(share_id)
                .is_some_and(|at| now < *at + AUDIO_FLOWING);
            let muted = watch.tile(now).audio_muted() && (watch.link_down() || !flowing);
            mixer.set_stall_mute(*share_id, muted);
        }
    }

    pub fn add_viewer(&mut self, share_id: ShareId, viewer: EndpointId) {
        if let Some(handle) = self.own(share_id) {
            let slot = handle.add_viewer(viewer);
            self.senders
                .insert(viewer, ViewerSender::new(&handle, slot));
            if let Some(rate) = &mut self.rate {
                rate.add_viewer(viewer);
            }
            if let Some(layers) = &mut self.layers {
                layers.add_viewer(viewer);
            }
            self.apply_rate();
        }
    }

    pub fn remove_viewer(&mut self, share_id: ShareId, viewer: EndpointId) {
        if let Some(handle) = self.own(share_id) {
            handle.remove_viewer(viewer);
            self.senders.remove(&viewer);
            if let Some(rate) = &mut self.rate {
                rate.remove_viewer(viewer);
            }
            if let Some(layers) = &mut self.layers {
                layers.remove_viewer(viewer);
                let hint = layers.hint();
                self.set_hint(hint);
            }
            self.apply_rate();
        }
    }

    /// Switches the local Share to `codec` mid-Share: a new encoder, a new
    /// generation and an IDR for every Viewer. The new `ShareState` comes
    /// back as an event.
    pub fn switch_codec(&mut self, share_id: ShareId, codec: Codec) -> Result<(), Error> {
        let (Some(handle), Some(settings)) =
            (self.own(share_id), self.live.as_ref().map(|(s, _)| *s))
        else {
            return Ok(());
        };
        let state = handle.state();
        if state.codec == codec {
            return Ok(());
        }
        let encoder = self
            .backend
            .encoder_for(&settings, (state.width, state.height), codec)?;
        let size = (state.width, state.height);
        let factory = self
            .backend
            .encoder_factory_for(&settings, size, codec)
            .map(|mut make| -> Factory<Box<dyn Encoder>> {
                Box::new(move || make().map(|e| Box::new(e) as Box<dyn Encoder>))
            });
        let state = handle.replace_encoder(codec, Box::new(encoder), factory);
        self.events.push_back(MediaEvent::ShareState(state));
        Ok(())
    }

    pub fn keyframe_request(&mut self, share_id: ShareId) {
        if let Some(handle) = self.own(share_id) {
            handle.request_keyframe();
        }
    }

    /// A Viewer of the local Share lost a base frame and asks for an
    /// LTR-P frame; an IDR if the encoder has no LTR frame every Viewer
    /// acked.
    pub fn ltr_recovery(&mut self, share_id: ShareId) {
        if let Some(handle) = self.own(share_id) {
            handle.ltr_recovery();
        }
    }

    /// `viewer` decoded the local Share's LTR frame `frame_id`.
    pub fn ltr_ack(&mut self, share_id: ShareId, viewer: EndpointId, frame_id: u64) {
        if let Some(handle) = self.own(share_id) {
            handle.ltr_ack(viewer, frame_id);
        }
    }

    /// Whether a watched Share's frames should be arriving: it is live,
    /// its Sharer's link is up and this Viewer is not paused. Only then
    /// does a stall ask for an IDR.
    pub fn expect_frames(&mut self, share_id: ShareId, on: bool, now: Duration) {
        if let Some(stall) = self.stall_idr.get_mut(&share_id) {
            stall.rule.expect(now, on);
        }
    }

    /// Runs the timers of watched Shares: a Share expected to be live
    /// with no decodable frame for [`STALL_IDR_AFTER`](crate::STALL_IDR_AFTER)
    /// asks its Sharer for one `Stall` IDR.
    pub fn tick(&mut self, now: Duration) {
        for (share_id, stall) in &mut self.stall_idr {
            let Some(decode) = self.receivers.get(share_id) else {
                continue;
            };
            let puts = decode.display().stats().puts;
            if puts > stall.puts {
                stall.puts = puts;
                stall.rule.decoded(now);
            }
            if stall.rule.poll(now) {
                self.events.push_back(MediaEvent::KeyframeNeeded {
                    share_id: *share_id,
                    reason: KeyframeReason::Stall,
                });
            }
        }
    }

    /// Runs the local Share's capture and encode once, on this thread. A
    /// threaded engine's Share runs by itself.
    pub fn step(&mut self, now: Duration) -> Result<(), Error> {
        self.sync_audio_stalls(now);
        if let Some(Driven::Stepped(audio)) = &mut self.audio
            && let Err(e) = audio.step(now)
        {
            self.audio_failed.store(true, Ordering::Relaxed);
            self.audio_error = Some(e.to_string());
        }
        match &mut self.share {
            Some(Driven::Stepped(share)) => share.step(now),
            _ => Ok(()),
        }
    }

    /// The next frame for each Viewer, ready for its connection: the
    /// layers the layer policy allows it, or a probe while it is paused.
    pub fn outgoing(&mut self, now: Duration) -> Vec<(EndpointId, Outgoing)> {
        self.select_layers(now);
        let mut out: Vec<_> = self
            .senders
            .iter_mut()
            .filter_map(|(id, s)| s.poll(now).map(|out| (*id, out)))
            .collect();
        if let Some(layers) = &mut self.layers {
            let bytes = layers.probe_bytes();
            for (id, sender) in &self.senders {
                if layers.probe_due(*id, now) {
                    let frame_id = probe_frame_id(self.probes_sent);
                    out.push((*id, sender.probe(now, frame_id, bytes)));
                    self.probes_sent += 1;
                }
            }
        }
        if let Some(rate) = &mut self.rate {
            for (viewer, o) in &out {
                rate.on_sent(*viewer, o.frame_id, o.bytes.len(), now);
            }
        }
        out
    }

    /// Takes one datagram from `from`. Feedback about the local Share
    /// feeds its rate control; other datagrams are not media's.
    pub fn receive_datagram(&mut self, now: Duration, from: EndpointId, bytes: &[u8]) {
        if bytes.first() == Some(&DATAGRAM_AUDIO) {
            if let Ok(packet) = decode_audio(bytes) {
                self.audio_heard.insert(packet.share_id, now);
                self.mixer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(now, &packet);
            }
            return;
        }
        if bytes.first() != Some(&DATAGRAM_FEEDBACK) {
            return;
        }
        let Ok(fb) = decode_feedback(bytes) else {
            return;
        };
        let Some(handle) = self.own(fb.share_id) else {
            return;
        };
        if fb.generation != handle.state().generation {
            return;
        }
        if let Some(rate) = &mut self.rate {
            rate.on_feedback(from, now, &fb);
        }
        self.apply_rate();
    }

    /// Runs the layer policy on what was measured of each Viewer's path.
    fn select_layers(&mut self, now: Duration) {
        let Some(handle) = self.share() else { return };
        let (Some(layers), Some(rate)) = (&mut self.layers, &mut self.rate) else {
            return;
        };
        let share_id = handle.state().share_id;
        let mut events = Vec::new();
        for (viewer, sender) in &mut self.senders {
            let sample = PathSample {
                estimate: rate.estimate(*viewer).unwrap_or(0),
                queue_delay: rate.queue_delay(*viewer, now).unwrap_or_default(),
                resets: self.resets.get(viewer).copied().unwrap_or(0),
            };
            let before = layers.delivery(*viewer);
            let Some(delivery) = layers.update(*viewer, now, sample) else {
                continue;
            };
            sender.set_delivery(delivery);
            rate.set_paused(*viewer, delivery == Delivery::Paused);
            if before == Some(Delivery::Paused) {
                // Resubscribed: it needs an IDR to decode again.
                handle.request_keyframe();
            }
            events.push(MediaEvent::Delivery {
                share_id,
                viewer: *viewer,
                delivery,
            });
        }
        let hint = layers.hint();
        self.events.extend(events);
        self.set_hint(hint);
        self.apply_rate();
    }

    fn set_hint(&mut self, hint: SharerHint) {
        if hint != self.hint {
            self.hint = hint;
            self.events.push_back(MediaEvent::SharerHint(hint));
        }
    }

    /// Advice for the Sharer of the local Share.
    pub fn hint(&self) -> SharerHint {
        self.hint
    }

    /// The local Share's layer policy, if it is sharing.
    pub fn layers(&self) -> Option<&LayerSelector> {
        self.layers.as_ref()
    }

    /// The connection stats of the link to `peer`; they matter when it
    /// watches the local Share.
    pub fn link_stats(&mut self, now: Duration, peer: EndpointId, stats: Stats) {
        self.resets.insert(peer, stats.resets);
        if let Some(rate) = &mut self.rate {
            rate.on_stats(peer, now, &stats);
        }
        self.apply_rate();
    }

    /// The local Share's rate control, if it is sharing.
    pub fn rate(&self) -> Option<&RateController> {
        self.rate.as_ref()
    }

    fn apply_rate(&self) {
        if let (Some(rate), Some(handle)) = (&self.rate, self.share()) {
            handle.set_bitrate(rate.bitrate());
        }
    }

    /// Feedback datagrams due now, one per watched Share, for the caller
    /// to send to that Share's Sharer.
    pub fn poll_feedback(&mut self, now: Duration) -> Vec<(ShareId, Vec<u8>)> {
        let mut out = Vec::new();
        for (share_id, r) in &mut self.reports {
            if r.last_sent
                .is_some_and(|last| now < last + FEEDBACK_INTERVAL)
            {
                continue;
            }
            r.last_sent = Some(now);
            r.seq = r.seq.wrapping_add(1);
            let fb = Feedback {
                share_id: *share_id,
                generation: r.generation,
                seq: r.seq,
                stalls: std::mem::take(&mut r.stalls),
                frames: std::mem::take(&mut r.frames),
            };
            out.push((*share_id, encode_feedback(&fb)));
        }
        out
    }

    /// Starts the one decode of a subscribed H.264 Share.
    pub fn watch(&mut self, share_id: ShareId) -> Result<(), Error> {
        self.watch_codec(share_id, Codec::H264)
    }

    /// Starts the one decode of a subscribed Share of `codec`.
    pub fn watch_codec(&mut self, share_id: ShareId, codec: Codec) -> Result<(), Error> {
        if !self.receivers.contains_key(&share_id) {
            let decode = self.new_decode(share_id, codec)?;
            self.codecs.insert(share_id, codec);
            self.receivers.insert(share_id, decode);
            self.reports.insert(share_id, Report::default());
            self.stall_idr.insert(share_id, Stall::default());
        }
        // Subscribing implies audio.
        self.mixer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .add(share_id);
        self.ensure_output();
        Ok(())
    }

    /// A watched Share changed codec: decode it with a decoder of `codec`
    /// from its next IDR. The display slot stays the same.
    pub fn retarget(&mut self, share_id: ShareId, codec: Codec) -> Result<(), Error> {
        if !self.receivers.contains_key(&share_id) {
            return Ok(());
        }
        let decoder = self.backend.decoder_for(codec)?;
        let factory = self.backend.decoder_factory_for(codec);
        self.failed.remove(&share_id);
        self.codecs.insert(share_id, codec);
        match self.receivers.get_mut(&share_id) {
            Some(Driven::Stepped(r)) => r.set_decoder(decoder, factory),
            Some(Driven::Running(t)) => t.set_decoder(decoder, factory),
            None => {}
        }
        Ok(())
    }

    /// What this device can do beyond H.264.
    pub fn caps(&self) -> Caps {
        self.backend.caps()
    }

    fn new_decode(&mut self, share_id: ShareId, codec: Codec) -> Result<Decode<B::Decoder>, Error> {
        let mut receiver = ShareReceiver::new(share_id, self.backend.decoder_for(codec)?);
        if let Some(factory) = self.backend.decoder_factory_for(codec) {
            receiver = receiver.with_recovery(factory);
        }
        Ok(match &self.threads {
            None => Driven::Stepped(receiver),
            Some(threads) => Driven::Running(receiver.spawn(threads.wake.clone())?),
        })
    }

    /// The decode of a watched Share gave out past its recovery budget:
    /// its tile shows "Can't play this Share · Retry". Other Shares are
    /// unaffected.
    pub fn decode_failed(&self, share_id: ShareId) -> bool {
        self.receivers.get(&share_id).is_some_and(Decode::failed)
    }

    /// Starts a watched Share's decode over with a fresh decoder and
    /// recovery budget, and asks its Sharer for an IDR: the tile's
    /// Retry, and what a lost GPU device does to every Share watched.
    pub fn retry(&mut self, share_id: ShareId) -> Result<(), Error> {
        if !self.receivers.contains_key(&share_id) {
            return Ok(());
        }
        let codec = self.codecs.get(&share_id).copied().unwrap_or(Codec::H264);
        let decode = self.new_decode(share_id, codec)?;
        if let Some(old) = self.receivers.insert(share_id, decode) {
            self.past_wait = self.past_wait.max(old.display().stats().max_wait);
        }
        self.events.push_back(MediaEvent::KeyframeNeeded {
            share_id,
            reason: KeyframeReason::DecoderReset,
        });
        Ok(())
    }

    /// The graphics device was lost and replaced: the local Share's
    /// capture and encoder and every decoder are recreated on the new one
    /// and every watched Share is resubscribed with an IDR. A decode that
    /// cannot start again is left failed, for its tile's Retry.
    pub fn device_lost(&mut self) {
        if let Some(handle) = self.share() {
            handle.device_lost();
        }
        let watched: Vec<_> = self.receivers.keys().copied().collect();
        for share_id in watched {
            let _ = self.retry(share_id);
        }
    }

    pub fn unwatch(&mut self, share_id: ShareId) {
        self.failed.remove(&share_id);
        self.codecs.remove(&share_id);
        self.stalls.remove(&share_id);
        self.audio_heard.remove(&share_id);
        self.mixer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(share_id);
        self.stall_idr.remove(&share_id);
        self.reports.remove(&share_id);
        if let Some(r) = self.receivers.remove(&share_id) {
            self.past_wait = self.past_wait.max(r.display().stats().max_wait);
        }
    }

    /// Decoded frames of a watched Share, newest wins.
    pub fn display(&self, share_id: ShareId) -> Option<Arc<Slot<GpuFrame>>> {
        self.receivers.get(&share_id).map(|r| r.display().clone())
    }

    /// Takes one video frame stream from a Sharer.
    pub fn receive(&mut self, now: Duration, bytes: &[u8]) {
        let Ok((header, _)) = decode_video_frame(bytes) else {
            return;
        };
        if let Some(r) = self.reports.get_mut(&header.share_id)
            && header.generation >= r.generation
        {
            if r.last_arrival.is_some_and(|last| now >= last + STALL_GAP) {
                r.stalls = r.stalls.saturating_add(1);
            }
            r.last_arrival = Some(now);
            r.generation = header.generation;
            let at = now.as_micros() as u64;
            // The transport hands over whole frames: first and last byte
            // arrive together as far as media can tell.
            r.frames.push(FrameReport {
                frame_id: header.frame_id,
                bytes: bytes.len().min(u32::MAX as usize) as u32,
                first_recv_us: at,
                last_recv_us: at,
            });
        }
        // A probe only measures the path: reported, never decoded.
        if header.is_probe() {
            return;
        }
        match self.receivers.get_mut(&header.share_id) {
            Some(Driven::Stepped(receiver)) => {
                let puts = receiver.display().stats().puts;
                let outcome = receiver.receive(now, bytes);
                if receiver.display().stats().puts > puts {
                    self.stalls.entry(header.share_id).or_default().frame(now);
                }
                if outcome.failed
                    && self
                        .codecs
                        .get(&header.share_id)
                        .is_some_and(|c| *c != Codec::H264)
                    && self.failed.insert(header.share_id)
                {
                    self.events.push_back(MediaEvent::DecodeFailed {
                        share_id: header.share_id,
                    });
                }
                self.events
                    .extend(MediaEvent::from_outcome(header.share_id, outcome));
            }
            Some(Driven::Running(thread)) => {
                // Decoded off-thread: a frame arriving ends the gap.
                self.stalls.entry(header.share_id).or_default().frame(now);
                thread.push(now, bytes.to_vec());
            }
            None => {}
        }
    }

    /// The link to a watched Share's Sharer dropped: its tile freezes.
    pub fn stalled(&mut self, share_id: ShareId, now: Duration) {
        if self.receivers.contains_key(&share_id) {
            self.stalls.entry(share_id).or_default().gap(now);
        }
    }

    /// What the tile of a watched Share shows.
    pub fn tile(&self, share_id: ShareId, now: Duration) -> Option<Tile> {
        self.receivers.contains_key(&share_id).then(|| {
            self.stalls
                .get(&share_id)
                .map_or(Tile::Live, |w| w.tile(now))
        })
    }

    pub fn decode_errors(&self) -> u64 {
        self.receivers.values().map(Decode::decode_errors).sum()
    }

    /// Longest any frame waited in one of this Peer's slots.
    pub fn max_slot_wait(&self) -> Duration {
        self.receivers
            .values()
            .map(|r| r.display().stats().max_wait)
            .chain(self.share().map(|h| h.max_slot_wait()))
            .fold(self.past_wait, Duration::max)
    }
}

impl<B: Backend> Drop for MediaEngine<B> {
    fn drop(&mut self) {
        self.stop_audio();
        if let Some(threads) = self.share.take().and_then(Driven::into_running) {
            threads.stop();
        }
    }
}
