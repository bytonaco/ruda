use super::*;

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
