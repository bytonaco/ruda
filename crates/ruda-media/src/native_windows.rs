//! Windows media: Windows.Graphics.Capture of a monitor or window and
//! Media Foundation hardware H.264, sized by the Quality Preset.

use crate::{Backend, Error, Factory, ShareSettings, encode_config};
use ruda_capture::Source;
use ruda_capture::windows::ScreenCapture;
use ruda_codec::windows::{MfDecoder, MfEncoder, hardware_encode_available};
use ruda_proto::Preset;

#[derive(Clone, Copy, Debug, Default)]
pub struct NativeBackend;

impl Backend for NativeBackend {
    type Capture = ScreenCapture;
    type Encoder = MfEncoder;
    type Decoder = MfDecoder;

    fn capture(&mut self, preset: Preset) -> Result<ScreenCapture, Error> {
        // Say "hardware video not available" before asking to capture.
        if !hardware_encode_available() {
            return Err(ruda_codec::Error::NoHardware.into());
        }
        let config = encode_config(preset, ScreenCapture::main_display_size()?);
        Ok(ScreenCapture::start(
            config.width,
            config.height,
            config.fps,
        )?)
    }

    fn encoder(&mut self, preset: Preset, size: (u32, u32)) -> Result<MfEncoder, Error> {
        let mut config = encode_config(preset, size);
        (config.width, config.height) = size;
        Ok(MfEncoder::new(config)?)
    }

    fn capture_with(&mut self, settings: &ShareSettings) -> Result<ScreenCapture, Error> {
        self.capture_source(settings, None)
    }

    fn capture_source(
        &mut self,
        settings: &ShareSettings,
        source: Option<&Source>,
    ) -> Result<ScreenCapture, Error> {
        if !hardware_encode_available() {
            return Err(ruda_codec::Error::NoHardware.into());
        }
        let config = settings.encode_config(ScreenCapture::source_size(source)?);
        Ok(ScreenCapture::start_source(
            source,
            config.width,
            config.height,
            config.fps,
            settings.cursor,
        )?)
    }

    fn encoder_with(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
    ) -> Result<MfEncoder, Error> {
        let mut config = settings.encode_config(size);
        (config.width, config.height) = size;
        Ok(MfEncoder::new(config)?)
    }

    fn audio_capture(
        &mut self,
        _: &ShareSettings,
    ) -> Result<Box<dyn ruda_capture::audio::AudioCapture>, Error> {
        Ok(Box::new(
            ruda_capture::windows::audio::ProcessLoopback::start()?,
        ))
    }

    fn decoder(&mut self) -> Result<MfDecoder, Error> {
        Ok(MfDecoder::new()?)
    }

    fn capture_factory(
        &mut self,
        settings: &ShareSettings,
        source: Option<&Source>,
    ) -> Option<Factory<Self::Capture>> {
        let (settings, source) = (*settings, source.cloned());
        Some(Box::new(move || {
            NativeBackend.capture_source(&settings, source.as_ref())
        }))
    }

    fn encoder_factory(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
    ) -> Option<Factory<Self::Encoder>> {
        let settings = *settings;
        Some(Box::new(move || {
            NativeBackend.encoder_with(&settings, size)
        }))
    }

    fn decoder_factory(&mut self) -> Option<Factory<Self::Decoder>> {
        Some(Box::new(|| NativeBackend.decoder()))
    }
}
