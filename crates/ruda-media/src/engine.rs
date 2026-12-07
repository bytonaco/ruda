//! One Peer's media: its own Share (if any), a sender per Viewer, and a
//! decode per subscribed Share. Takes the Room's media commands as method
//! calls and reports `ShareState` back as events.
//!
//! [`MediaEngine::new`] runs everything on the caller's thread when it
//! calls [`step`](MediaEngine::step) and [`receive`](MediaEngine::receive):
//! how the deterministic simulation drives it. [`MediaEngine::threaded`]
//! is the app's: capture, encode and each decode get their own threads.

use crate::share::{Clock, Notify, Share, ShareHandle, ShareThreads};
use crate::viewer::{Outgoing, ReceiverThread, ShareReceiver, ViewerSender, Wake};
use crate::{Error, Slot, StallWatch, Tile};
use ruda_capture::{Capture, GpuFrame};
use ruda_codec::{Decoder, Encoder};
use ruda_proto::{
    EndpointId, KeyframeReason, Preset, ShareId, ShareState, ShareStatus, decode_video_frame,
};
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
}

/// Fake capture and codecs: frames without pixels.
#[cfg(feature = "fake")]
#[derive(Default)]
pub struct FakeBackend;

#[cfg(feature = "fake")]
impl Backend for FakeBackend {
    type Capture = ruda_capture::fake::FakeCapture;
    type Encoder = ruda_codec::fake::FakeEncoder;
    type Decoder = ruda_codec::fake::FakeDecoder;

    fn capture(&mut self, preset: Preset) -> Result<Self::Capture, Error> {
        Ok(ruda_capture::fake::FakeCapture::new(crate::preset_fps(
            preset,
        )))
    }

    fn encoder(&mut self, _: Preset, _: (u32, u32)) -> Result<Self::Encoder, Error> {
        Ok(Default::default())
    }

    fn decoder(&mut self) -> Result<Self::Decoder, Error> {
        Ok(Default::default())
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

/// What media tells the Room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaEvent {
    /// The local Share changed; the Room sends it to every Member.
    ShareState(ShareState),
    /// A watched Share needs an IDR from its Sharer.
    KeyframeNeeded {
        share_id: ShareId,
        reason: KeyframeReason,
    },
}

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
    senders: BTreeMap<EndpointId, ViewerSender>,
    receivers: BTreeMap<ShareId, Decode<B::Decoder>>,
    /// Stall UI per watched Share.
    stalls: BTreeMap<ShareId, StallWatch>,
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
            senders: BTreeMap::new(),
            receivers: BTreeMap::new(),
            stalls: BTreeMap::new(),
            past_wait: Duration::ZERO,
            events: VecDeque::new(),
        }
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
        for (share_id, decode) in &self.receivers {
            if let Decode::Thread(t) = decode
                && let Some(reason) = t.poll_keyframe_needed()
            {
                self.events.push_back(MediaEvent::KeyframeNeeded {
                    share_id: *share_id,
                    reason,
                });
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
        if self.share.is_some() {
            return Err(Error::AlreadySharing);
        }
        let capture = self.backend.capture(preset)?;
        let encoder = self.backend.encoder(preset, capture.size())?;
        let share = Share::new(share_id, preset, capture, encoder);
        self.events
            .push_back(MediaEvent::ShareState(share.handle().state()));
        self.share = Some(match &self.threads {
            None => Own::Stepped(share),
            Some(threads) => {
                if let Some(notify) = &threads.on_encoded {
                    share.handle().on_encoded(notify.clone());
                }
                Own::Running(share.spawn(threads.clock.clone()))
            }
        });
        Ok(())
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
        let mut state = handle.state();
        state.state = ShareStatus::Ended;
        self.events.push_back(MediaEvent::ShareState(state));
    }

    pub fn add_viewer(&mut self, share_id: ShareId, viewer: EndpointId) {
        if let Some(handle) = self.own(share_id) {
            let slot = handle.add_viewer(viewer);
            self.senders
                .insert(viewer, ViewerSender::new(&handle, slot));
        }
    }

    pub fn remove_viewer(&mut self, share_id: ShareId, viewer: EndpointId) {
        if let Some(handle) = self.own(share_id) {
            handle.remove_viewer(viewer);
            self.senders.remove(&viewer);
        }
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

    /// The next frame for each Viewer, ready for its connection.
    pub fn outgoing(&mut self, now: Duration) -> Vec<(EndpointId, Outgoing)> {
        self.senders
            .iter_mut()
            .filter_map(|(id, s)| s.poll(now).map(|out| (*id, out)))
            .collect()
    }

    /// Starts the one decode of a subscribed Share.
    pub fn watch(&mut self, share_id: ShareId) -> Result<(), Error> {
        if !self.receivers.contains_key(&share_id) {
            let receiver = ShareReceiver::new(share_id, self.backend.decoder()?);
            let decode = match &self.threads {
                None => Decode::Inline(receiver),
                Some(threads) => Decode::Thread(receiver.spawn(threads.wake.clone())),
            };
            self.receivers.insert(share_id, decode);
        }
        Ok(())
    }

    pub fn unwatch(&mut self, share_id: ShareId) {
        self.stalls.remove(&share_id);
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
