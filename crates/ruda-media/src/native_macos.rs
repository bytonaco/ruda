//! macOS media: ScreenCaptureKit of a Display or window and VideoToolbox
//! H.264, sized by the Quality Preset.

use crate::{Backend, Error, Factory, ShareSettings, encode_config};
use ruda_capture::Source;
use ruda_capture::macos::ScreenCapture;
use ruda_codec::macos::{VtDecoder, VtEncoder, hardware_decode_available};
use ruda_proto::Preset;

#[derive(Clone, Copy, Debug, Default)]
pub struct NativeBackend;

impl Backend for NativeBackend {
    type Capture = ScreenCapture;
    type Encoder = VtEncoder;
    type Decoder = VtDecoder;

    fn capture(&mut self, preset: Preset) -> Result<ScreenCapture, Error> {
        let config = encode_config(preset, ScreenCapture::main_display_size()?);
        Ok(ScreenCapture::start(
            config.width,
            config.height,
            config.fps,
        )?)
    }

    fn encoder(&mut self, preset: Preset, size: (u32, u32)) -> Result<VtEncoder, Error> {
        let mut config = encode_config(preset, size);
        (config.width, config.height) = size;
        Ok(VtEncoder::new(config)?)
    }

    fn capture_with(&mut self, settings: &ShareSettings) -> Result<ScreenCapture, Error> {
        self.capture_source(settings, None)
    }

    fn capture_source(
        &mut self,
        settings: &ShareSettings,
        source: Option<&Source>,
    ) -> Result<ScreenCapture, Error> {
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
    ) -> Result<VtEncoder, Error> {
        let mut config = settings.encode_config(size);
        (config.width, config.height) = size;
        Ok(VtEncoder::new(config)?)
    }

    fn audio_capture(
        &mut self,
        _: &ShareSettings,
    ) -> Result<Box<dyn ruda_capture::audio::AudioCapture>, Error> {
        Ok(Box::new(ruda_capture::macos::audio::ProcessTap::start()?))
    }

    fn decoder(&mut self) -> Result<VtDecoder, Error> {
        if !hardware_decode_available() {
            return Err(ruda_codec::Error::NoHardware.into());
        }
        Ok(VtDecoder::new())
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
