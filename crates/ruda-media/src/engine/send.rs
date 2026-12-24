use super::*;
use crate::KEYFRAME_MERGE;
use crate::queue::FrameKind;

/// The newest IDR or LTR-P frame sent to one Viewer. Until the Viewer
/// reports it, a loss or stall of that Viewer is answered by it; a loss
/// of a base frame sent after it is not.
#[derive(Debug)]
pub(super) struct InFlightRecovery {
    frame_id: u64,
    /// When its deadline passes.
    until: Duration,
    /// The Viewer reported it, or a frame after it.
    arrived: bool,
    /// Base deltas sent after it that the Viewer has not reported.
    base_after: Vec<u64>,
    /// Newest frame the Viewer reported since it was sent.
    newest: Option<u64>,
    /// When the Viewer asked for an IDR for `Loss` while it was on its
    /// way. The request may have crossed the Feedback that reports it:
    /// it is answered if a base delta sent after it turns out lost.
    loss_asked: Option<Duration>,
}

impl InFlightRecovery {
    fn new(frame_id: u64, until: Duration) -> Self {
        Self {
            frame_id,
            until,
            arrived: false,
            base_after: Vec::new(),
            newest: None,
            loss_asked: None,
        }
    }

    /// On its way: sent, not reported and not past its deadline.
    fn on_its_way(&self, now: Duration) -> bool {
        !self.arrived && now < self.until
    }

    /// A base delta sent after it never arrived while a newer frame did:
    /// it cannot repair that loss.
    fn lost_after(&self) -> bool {
        self.newest
            .is_some_and(|newest| self.base_after.iter().any(|b| *b < newest))
    }

    /// Takes the frames a Feedback reports, probes aside.
    fn reported(&mut self, frames: impl Iterator<Item = u64>) {
        for id in frames {
            if id >= self.frame_id {
                self.arrived = true;
                self.base_after.retain(|b| *b != id);
                self.newest = self.newest.max(Some(id));
            }
        }
    }

    /// Whether it still has a say in that Viewer's requests.
    fn live(&self, now: Duration) -> bool {
        self.on_its_way(now)
            || (self.arrived && self.loss_asked.is_some_and(|at| now < at + KEYFRAME_MERGE))
    }
}

impl<B: Backend> MediaEngine<B> {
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
            self.recovering.remove(&viewer);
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
            (self.own(share_id), self.live.as_ref().map(|(s, ..)| *s))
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

    /// `viewer` asks for an IDR of the local Share. A stall while an IDR
    /// or LTR-P frame is still on its way to it asks for nothing new: that
    /// frame answers it. So does a loss, unless a base delta sent after
    /// that frame turns out lost: the request may have been sent after
    /// the frame arrived, before the Feedback that says so.
    pub fn keyframe_request(
        &mut self,
        share_id: ShareId,
        viewer: EndpointId,
        reason: KeyframeReason,
        now: Duration,
    ) {
        if self.own(share_id).is_none() {
            return;
        }
        if let Some(r) = self
            .recovering
            .get_mut(&viewer)
            .filter(|r| r.on_its_way(now))
        {
            match reason {
                KeyframeReason::Stall => return,
                KeyframeReason::Loss if !r.lost_after() => {
                    r.loss_asked = Some(now);
                    return;
                }
                _ => {}
            }
        }
        if let Some(handle) = self.own(share_id) {
            handle.request_keyframe();
        }
    }

    /// `viewer` lost a base frame of the local Share and asks for an
    /// LTR-P frame; an IDR if the encoder has no LTR frame every Viewer
    /// receiving video acked. Nothing new while an IDR or LTR-P frame
    /// newer than `last_good_frame_id`, the newest frame it decoded, is
    /// still on its way to it.
    pub fn ltr_recovery(
        &mut self,
        share_id: ShareId,
        viewer: EndpointId,
        last_good_frame_id: u64,
        now: Duration,
    ) {
        let answered = self
            .recovering
            .get(&viewer)
            .is_some_and(|r| r.on_its_way(now) && last_good_frame_id < r.frame_id);
        if let Some(handle) = self.own(share_id)
            && !answered
        {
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
            for (viewer, o) in &mut out {
                // An IDR or LTR-P frame gets the time its size needs on
                // this Viewer's path, unless even its base frames miss
                // their deadline: then the layer policy must see it fail
                // and pause it.
                let very_weak = self
                    .layers
                    .as_ref()
                    .is_some_and(|l| l.delivery(*viewer) == Some(Delivery::VeryWeak));
                if let Some(estimate) = rate.estimate(*viewer)
                    && !very_weak
                {
                    let rtt = self.rtts.get(viewer).copied().unwrap_or_default();
                    o.deadline = o.kind.deadline(o.bytes.len(), estimate, rtt);
                }
                rate.on_sent(*viewer, o.frame_id, o.bytes.len(), now);
                if o.idle_repeat {
                    rate.not_judged(*viewer, o.frame_id);
                }
            }
        }
        self.recovering.retain(|_, r| r.live(now));
        for (viewer, o) in &out {
            if o.kind.is_recovery() {
                self.recovering
                    .insert(*viewer, InFlightRecovery::new(o.frame_id, now + o.deadline));
            } else if o.kind == FrameKind::Base
                && let Some(r) = self.recovering.get_mut(viewer)
            {
                r.base_after.push(o.frame_id);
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
        // Whether the Viewer has the IDR or LTR-P frame, and lost a base
        // delta after it. Probes are numbered apart and say nothing of it.
        if let Some(r) = self.recovering.get_mut(&from) {
            r.reported(
                fb.frames
                    .iter()
                    .map(|f| f.frame_id)
                    .filter(|id| *id < probe_frame_id(0)),
            );
            if r.arrived {
                let lost = r.loss_asked.is_some() && r.lost_after();
                if lost || r.loss_asked.is_none() {
                    self.recovering.remove(&from);
                }
                if lost {
                    handle.request_keyframe();
                }
            }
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
            if delivery == Delivery::Paused {
                // No video, no acks: LTR recovery no longer waits for it.
                handle.pause_viewer(*viewer);
            } else if before == Some(Delivery::Paused) {
                // Resubscribed: it needs a fresh IDR to decode again, and
                // its acks count from there.
                sender.start_after(handle.resume_viewer(*viewer));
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

    pub(super) fn set_hint(&mut self, hint: SharerHint) {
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
        self.rtts.insert(peer, stats.rtt);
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
}
