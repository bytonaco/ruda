use super::*;

impl<B: Backend> MediaEngine<B> {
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

    /// Takes one video frame stream from a Sharer, handed over by the
    /// transport at `now`; Feedback reports when its first and last bytes
    /// arrived.
    pub fn receive_frame(&mut self, now: Duration, frame: &ruda_transport::ReceivedFrame) {
        let first = now.saturating_sub(frame.first_byte_ago);
        let last = now.saturating_sub(frame.last_byte_ago);
        self.receive_timed(now, &frame.bytes, first, last);
    }

    /// Takes one video frame stream from a Sharer whose bytes all arrived
    /// at `now`.
    pub fn receive(&mut self, now: Duration, bytes: &[u8]) {
        self.receive_timed(now, bytes, now, now);
    }

    fn receive_timed(&mut self, now: Duration, bytes: &[u8], first: Duration, last: Duration) {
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
            r.frames.push(FrameReport {
                frame_id: header.frame_id,
                bytes: bytes.len().min(u32::MAX as usize) as u32,
                first_recv_us: first.as_micros() as u64,
                last_recv_us: last.as_micros() as u64,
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
