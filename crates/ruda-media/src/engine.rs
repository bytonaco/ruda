//! One Peer's media: its own Share (if any), a sender per Viewer, and a
//! decode per subscribed Share. Takes the Room's media commands as method
//! calls and reports `ShareState` back as events.
//!
//! [`MediaEngine::new`] runs everything on the caller's thread when it
//! calls [`step`](MediaEngine::step) and [`receive`](MediaEngine::receive):
//! how the deterministic simulation drives it. [`MediaEngine::threaded`]
//! is the app's: capture, encode and each decode get their own threads.

use crate::share::{Clock, Factory, Notify, Share, ShareHandle, ShareThreads};
use crate::viewer::{Outgoing, ReceiverThread, ShareReceiver, ViewerSender, Wake};
use crate::{Error, ShareSettings, Slot, StallWatch, Tile};
use crate::{LayerSelector, PathSample, RateController, SharerHint};
#[cfg(feature = "fake")]
use ruda_capture::fake::FakeFaults;
use ruda_capture::{Capture, GpuFrame, Source, SourceKind};
use ruda_codec::{Decoder, Encoder, Kind};
use ruda_proto::{
    Caps, Codec, DATAGRAM_FEEDBACK, Delivery, EndpointId, Feedback, FrameReport, KeyframeReason,
    Preset, ShareId, ShareState, ShareStatus, decode_feedback, decode_video_frame, encode_feedback,
};
use ruda_transport::Stats;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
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
    /// Every HEVC decode fails, as on a driver that advertised HEVC but
    /// breaks when used.
    pub broken_hevc_decode: bool,
}

#[cfg(feature = "fake")]
impl ScriptedBackend {
    pub fn new(faults: FakeFaults) -> Self {
        ScriptedBackend {
            faults,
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
        Ok(ruda_codec::fake::FakeEncoder::with_faults(
            Some(crate::encode_config(preset, size)),
            self.faults.clone(),
        ))
    }

    fn decoder(&mut self) -> Result<Self::Decoder, Error> {
        Ok(FlakyDecoder::Fake(
            ruda_codec::fake::FakeDecoder::with_faults(self.faults.clone()),
        ))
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
        Ok(ruda_codec::fake::FakeEncoder::with_faults(
            Some(settings.encode_config(size)),
            self.faults.clone(),
        ))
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
}

/// Probe frame ids: apart from every id the encoder gives out.
const PROBE_IDS: u64 = 1 << 63;

type OwnShare<B> = Share<<B as Backend>::Capture, <B as Backend>::Encoder>;

enum Own<B: Backend> {
    Stepped(OwnShare<B>),
    Running(ShareThreads),
}

impl<B: Backend> Own<B> {
    fn handle(&self) -> ShareHandle {
        match self {
            Own::Stepped(s) => s.handle(),
            Own::Running(t) => t.handle(),
        }
    }
}

enum Decode<D> {
    Inline(ShareReceiver<D>),
    Thread(ReceiverThread),
}

impl<D: Decoder> Decode<D> {
    fn display(&self) -> &Arc<Slot<GpuFrame>> {
        match self {
            Decode::Inline(r) => r.display(),
            Decode::Thread(t) => t.display(),
        }
    }

    fn decode_errors(&self) -> u64 {
        match self {
            Decode::Inline(r) => r.decode_errors(),
            Decode::Thread(t) => t.decode_errors(),
        }
    }

    fn failed(&self) -> bool {
        match self {
            Decode::Inline(r) => r.failed(),
            Decode::Thread(t) => t.failed(),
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
    /// Bitrate policy of the local Share.
    rate: Option<RateController>,
    /// Settings and Source of the local Share, kept for a Change Source.
    live: Option<(ShareSettings, Source)>,
    /// Layer and pause policy of the local Share's Viewers.
    layers: Option<LayerSelector>,
    /// Frames reset on deadline so far, by Peer.
    resets: BTreeMap<EndpointId, u64>,
    hint: SharerHint,
    next_probe: u64,
    /// Feedback owed to the Sharer of each watched Share.
    reports: BTreeMap<ShareId, Report>,
    /// Slot waits of Shares and decodes already gone.
    past_wait: Duration,
    events: VecDeque<MediaEvent>,
}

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
            rate: None,
            live: None,
            layers: None,
            resets: BTreeMap::new(),
            hint: SharerHint::default(),
            next_probe: PROBE_IDS,
            reports: BTreeMap::new(),
            past_wait: Duration::ZERO,
            events: VecDeque::new(),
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
            self.stop_share(share_id);
            self.events
                .push_back(MediaEvent::ShareFailed { share_id, reason });
        }
        for (share_id, decode) in &self.receivers {
            if let Decode::Thread(t) = decode {
                if let Some(reason) = t.poll_keyframe_needed() {
                    self.events.push_back(MediaEvent::KeyframeNeeded {
                        share_id: *share_id,
                        reason,
                    });
                }
                if t.failed()
                    && self.codecs.get(share_id).is_some_and(|c| *c != Codec::H264)
                    && self.failed.insert(*share_id)
                {
                    self.events.push_back(MediaEvent::DecodeFailed {
                        share_id: *share_id,
                    });
                }
            }
        }
        self.events.pop_front()
    }

    /// The local Share, if one is running.
    pub fn share(&self) -> Option<ShareHandle> {
        self.share.as_ref().map(Own::handle)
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
        let state = share.handle().state();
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
            None => Own::Stepped(share),
            Some(threads) => {
                if let Some(notify) = &threads.on_encoded {
                    share.handle().on_encoded(notify.clone());
                }
                Own::Running(share.spawn(threads.clock.clone()))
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
        // The Viewers move to the new pipeline; each gets an IDR first.
        for viewer in old.viewer_ids() {
            let slot = handle.add_viewer(viewer);
            self.senders
                .insert(viewer, ViewerSender::new(&handle, slot));
        }
        self.past_wait = self.past_wait.max(old.max_slot_wait());
        let own = self.run(share);
        if let Some(Own::Running(threads)) = self.share.replace(own) {
            threads.stop();
        }
        let state = handle.state();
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
        if let Some(Own::Running(threads)) = self.share.take() {
            threads.stop();
        }
        self.senders.clear();
        self.rate = None;
        self.live = None;
        self.layers = None;
        self.set_hint(SharerHint::default());
        let mut state = handle.state();
        state.state = ShareStatus::Ended;
        self.events.push_back(MediaEvent::ShareState(state));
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

    /// Runs the local Share's capture and encode once, on this thread. A
    /// threaded engine's Share runs by itself.
    pub fn step(&mut self, now: Duration) -> Result<(), Error> {
        match &mut self.share {
            Some(Own::Stepped(share)) => share.step(now),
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
                    out.push((*id, sender.probe(now, self.next_probe, bytes)));
                    self.next_probe += 1;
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
        }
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
            Some(Decode::Inline(r)) => r.set_decoder(decoder, factory),
            Some(Decode::Thread(t)) => t.set_decoder(decoder, factory),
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
            None => Decode::Inline(receiver),
            Some(threads) => Decode::Thread(receiver.spawn(threads.wake.clone())),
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
            Some(Decode::Inline(receiver)) => {
                let errors = receiver.decode_errors();
                let outcome = receiver.receive(now, bytes);
                if outcome.keyframe_needed.is_none() && receiver.decode_errors() == errors {
                    self.stalls.entry(header.share_id).or_default().frame(now);
                }
                if let Some(reason) = outcome.keyframe_needed {
                    self.events.push_back(MediaEvent::KeyframeNeeded {
                        share_id: header.share_id,
                        reason,
                    });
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
            }
            Some(Decode::Thread(thread)) => {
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
        if let Some(Own::Running(threads)) = self.share.take() {
            threads.stop();
        }
    }
}
