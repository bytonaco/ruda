//! One Peer's media: its own Share (if any), a sender per Viewer, and a
//! decode per subscribed Share. Takes the Room's media commands as method
//! calls and reports `ShareState` back as events.

use crate::share::{Share, ShareHandle};
use crate::viewer::{Outgoing, ShareReceiver, ViewerSender};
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
    type Decoder: Decoder;
    fn capture(&mut self, preset: Preset) -> Result<Self::Capture, Error>;
    fn encoder(&mut self, preset: Preset) -> Result<Self::Encoder, Error>;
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

    fn encoder(&mut self, _: Preset) -> Result<Self::Encoder, Error> {
        Ok(Default::default())
    }

    fn decoder(&mut self) -> Result<Self::Decoder, Error> {
        Ok(Default::default())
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

pub struct MediaEngine<B: Backend> {
    backend: B,
    share: Option<OwnShare<B>>,
    senders: BTreeMap<EndpointId, ViewerSender>,
    receivers: BTreeMap<ShareId, ShareReceiver<B::Decoder>>,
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
            share: None,
            senders: BTreeMap::new(),
            receivers: BTreeMap::new(),
            stalls: BTreeMap::new(),
            past_wait: Duration::ZERO,
            events: VecDeque::new(),
        }
    }

    pub fn poll_event(&mut self) -> Option<MediaEvent> {
        self.events.pop_front()
    }

    /// The local Share, if one is running.
    pub fn share(&self) -> Option<ShareHandle> {
        self.share.as_ref().map(Share::handle)
    }

    fn own(&self, share_id: ShareId) -> Option<ShareHandle> {
        self.share().filter(|h| h.state().share_id == share_id)
    }

    pub fn start_share(&mut self, share_id: ShareId, preset: Preset) -> Result<(), Error> {
        if self.share.is_some() {
            return Err(Error::AlreadySharing);
        }
        let share = Share::new(
            share_id,
            preset,
            self.backend.capture(preset)?,
            self.backend.encoder(preset)?,
        );
        self.events
            .push_back(MediaEvent::ShareState(share.handle().state()));
        self.share = Some(share);
        Ok(())
    }

    pub fn stop_share(&mut self, share_id: ShareId) {
        let Some(handle) = self.own(share_id) else {
            return;
        };
        self.past_wait = self.past_wait.max(handle.max_slot_wait());
        self.share = None;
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

    /// Runs the local Share's capture and encode once, on this thread.
    pub fn step(&mut self, now: Duration) -> Result<(), Error> {
        match &mut self.share {
            Some(share) => share.step(now),
            None => Ok(()),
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
            let decoder = self.backend.decoder()?;
            self.receivers
                .insert(share_id, ShareReceiver::new(share_id, decoder));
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
        let Some(receiver) = self.receivers.get_mut(&header.share_id) else {
            return;
        };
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
        self.receivers.values().map(|r| r.decode_errors()).sum()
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
