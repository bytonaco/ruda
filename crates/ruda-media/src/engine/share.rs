use super::*;

impl<B: Backend> MediaEngine<B> {
    /// Tells the Room when the Source closed, was minimised or restored,
    /// or was resized: the pipeline notices these on its own threads.
    pub(super) fn announce_share(&mut self) {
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

    pub(super) fn own(&self, share_id: ShareId) -> Option<ShareHandle> {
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
}
