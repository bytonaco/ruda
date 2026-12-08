//! Windows media: Windows.Graphics.Capture of the primary monitor and
//! Media Foundation hardware H.264 and HEVC, sized by the Quality Preset.

use crate::{Backend, Error, ShareSettings, encode_config};
use ruda_capture::windows::ScreenCapture;
use ruda_codec::Kind;
use ruda_codec::windows::{
    MfDecoder, MfEncoder, hardware_encode_available, hardware_encode_available_for,
    hevc_decode_probe,
};
use ruda_proto::{Caps, Codec, Preset};
use std::sync::OnceLock;

/// The launch-time probe, decision #28: HW HEVC decode only through the
/// OS decoder MFT on GPUI's adapter; encode needs an HW HEVC encoder MFT.
fn probe() -> (Caps, bool) {
    static PROBE: OnceLock<(Caps, bool)> = OnceLock::new();
    *PROBE.get_or_init(|| {
        let decode = hevc_decode_probe();
        let mut caps = 0;
        if decode.eligible() {
            caps |= Caps::HEVC_DECODE.0;
        }
        if hardware_encode_available_for(Kind::Hevc) {
            caps |= Caps::HEVC_ENCODE.0;
        }
        (Caps(caps), decode.needs_extension())
    })
}

/// The GPU lists `HEVC_VLD_MAIN` but no HEVC decoder MFT is installed:
/// the Store "HEVC Video Extensions" would make it eligible.
pub fn hevc_extension_missing() -> bool {
    probe().1
}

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
        if !hardware_encode_available() {
            return Err(ruda_codec::Error::NoHardware.into());
        }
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
    ) -> Result<MfEncoder, Error> {
        let mut config = settings.encode_config(size);
        (config.width, config.height) = size;
        Ok(MfEncoder::new(config)?)
    }

    fn encoder_for(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
        codec: Codec,
    ) -> Result<MfEncoder, Error> {
        let kind = crate::kind_of(codec).ok_or(ruda_codec::Error::NoHardware)?;
        let mut config = settings.encode_config(size);
        (config.width, config.height) = size;
        Ok(MfEncoder::with_kind(config, kind)?)
    }

    fn decoder_for(&mut self, codec: Codec) -> Result<MfDecoder, Error> {
        let kind = crate::kind_of(codec).ok_or(ruda_codec::Error::NoHardware)?;
        Ok(MfDecoder::with_kind(kind)?)
    }

    fn caps(&self) -> Caps {
        probe().0
    }

    fn decoder(&mut self) -> Result<MfDecoder, Error> {
        Ok(MfDecoder::new()?)
    }
}
