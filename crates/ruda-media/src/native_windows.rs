//! Windows media: Windows.Graphics.Capture of the primary monitor and
//! Media Foundation hardware H.264, sized by the Quality Preset.

use crate::{Backend, Error, encode_config};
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

    fn decoder(&mut self) -> Result<MfDecoder, Error> {
        Ok(MfDecoder::new()?)
    }
}
