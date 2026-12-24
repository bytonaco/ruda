use super::*;

/// Audio that arrived this recently is still flowing.
const AUDIO_FLOWING: Duration = Duration::from_millis(100);

impl<B: Backend> MediaEngine<B> {
    /// Starts the Share's audio. A failure leaves the Share without sound:
    /// video goes on and `has_audio` stays false.
    pub(super) fn start_audio(
        &mut self,
        share_id: ShareId,
        settings: &ShareSettings,
        handle: &ShareHandle,
    ) {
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
        if let (Some(handle), Some((settings, ..))) = (self.share(), self.live.clone())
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

    pub(super) fn stop_audio(&mut self) {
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
    pub(super) fn ensure_output(&mut self) {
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
    pub(super) fn sync_audio_stalls(&mut self, now: Duration) {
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
}
