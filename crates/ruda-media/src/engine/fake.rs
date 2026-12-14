use super::*;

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
    /// Its encoders run under this max QP (the preset's own is not used).
    pub max_qp: Option<u8>,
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
            max_qp: None,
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
        let mut config = settings.encode_config(size);
        config.max_qp = self.max_qp;
        let encoder = ruda_codec::fake::FakeEncoder::with_faults(Some(config), self.faults.clone());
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
