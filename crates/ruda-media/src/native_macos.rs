//! macOS media: ScreenCaptureKit of the main Display and VideoToolbox
//! H.264, sized by the Quality Preset.

use crate::{Backend, Error, Factory, ShareSettings, encode_config};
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
        let config = settings.encode_config(ScreenCapture::main_display_size()?);
        Ok(ScreenCapture::start_with(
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

    fn decoder(&mut self) -> Result<VtDecoder, Error> {
        if !hardware_decode_available() {
            return Err(ruda_codec::Error::NoHardware.into());
        }
        Ok(VtDecoder::new())
    }

    fn capture_factory(&mut self, settings: &ShareSettings) -> Option<Factory<Self::Capture>> {
        let settings = *settings;
        Some(Box::new(move || NativeBackend.capture_with(&settings)))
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
