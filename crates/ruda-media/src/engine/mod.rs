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

mod audio;
mod backend;
mod driven;
mod events;
#[cfg(feature = "fake")]
mod fake;
mod receive;
mod send;
mod share;

pub use backend::{Backend, NoMedia, Unavailable, kind_of};
use driven::{Decode, Driven, Own, OwnAudio, OwnShare, Threads};
pub use events::{MediaEvent, share_source};
#[cfg(feature = "fake")]
pub use fake::{FakeBackend, FlakyDecoder, ScriptedBackend};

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
    /// The local Share's settings, Source and the Source the Sharer picked
    /// (`None` is the main Display), kept to restart its pipeline.
    live: Option<(ShareSettings, Source, Option<Source>)>,
    /// Layer and pause policy of the local Share's Viewers.
    layers: Option<LayerSelector>,
    /// The `ShareState` the Room was last told of the local Share.
    announced: Option<ShareState>,
    /// Frames reset on deadline so far, by Peer.
    resets: BTreeMap<EndpointId, u64>,
    /// Round trip of the link to each Peer, as last measured.
    rtts: BTreeMap<EndpointId, Duration>,
    /// The newest IDR or LTR-P frame sent to each Viewer, while it may
    /// still answer that Viewer's loss.
    recovering: BTreeMap<EndpointId, send::InFlightRecovery>,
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
            rtts: BTreeMap::new(),
            recovering: BTreeMap::new(),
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
}

impl<B: Backend> Drop for MediaEngine<B> {
    fn drop(&mut self) {
        self.stop_audio();
        if let Some(threads) = self.share.take().and_then(Driven::into_running) {
            threads.stop();
        }
    }
}
