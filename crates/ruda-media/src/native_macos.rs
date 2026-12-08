//! macOS media: ScreenCaptureKit of a Display or window and VideoToolbox
//! H.264 and HEVC, sized by the Quality Preset.

use crate::{Backend, Error, Factory, ShareSettings, encode_config};
use ruda_capture::Source;
use ruda_capture::macos::ScreenCapture;
use ruda_codec::Kind;
use ruda_codec::macos::{
    VtDecoder, VtEncoder, hardware_decode_available, hardware_decode_available_for,
    hardware_encode_available_for,
};
use ruda_proto::{Caps, Codec, Preset};
use std::sync::OnceLock;

/// The launch-time probe: HW HEVC decode and encode.
fn probe() -> Caps {
    static CAPS: OnceLock<Caps> = OnceLock::new();
    *CAPS.get_or_init(|| {
        let mut caps = 0;
        if hardware_decode_available_for(Kind::Hevc) {
            caps |= Caps::HEVC_DECODE.0;
        }
        if hardware_encode_available_for(Kind::Hevc) {
            caps |= Caps::HEVC_ENCODE.0;
        }
        Caps(caps)
    })
}

/// Whether the Store extension is missing: never on macOS.
pub fn hevc_extension_missing() -> bool {
    false
}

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

    fn app_audio_capture(
        &mut self,
        _: &ShareSettings,
        apps: &std::collections::BTreeSet<ruda_capture::audio_apps::AppKey>,
    ) -> Result<Box<dyn ruda_capture::audio::AudioCapture>, Error> {
        if !ruda_capture::macos::audio::ProcessTap::available() {
            return Err(
                ruda_capture::Error::Backend("audio capture needs macOS 14.2".into()).into(),
            );
        }
        Ok(Box::new(ruda_capture::audio_apps::PerAppCapture::new(
            ruda_capture::macos::audio_apps::MacApps,
            apps.clone(),
            std::process::id(),
        )))
    }

    fn encoder_for(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
        codec: Codec,
    ) -> Result<VtEncoder, Error> {
        let kind = crate::kind_of(codec).ok_or(ruda_codec::Error::NoHardware)?;
        let mut config = settings.encode_config(size);
        (config.width, config.height) = size;
        Ok(VtEncoder::with_kind(config, kind)?)
    }

    fn decoder_for(&mut self, codec: Codec) -> Result<VtDecoder, Error> {
        let kind = crate::kind_of(codec).ok_or(ruda_codec::Error::NoHardware)?;
        if !hardware_decode_available_for(kind) {
            return Err(ruda_codec::Error::NoHardware.into());
        }
        Ok(VtDecoder::with_kind(kind))
    }

    fn caps(&self) -> Caps {
        probe()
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

    fn encoder_factory_for(
        &mut self,
        settings: &ShareSettings,
        size: (u32, u32),
        codec: Codec,
    ) -> Option<Factory<Self::Encoder>> {
        let settings = *settings;
        Some(Box::new(move || {
            NativeBackend.encoder_for(&settings, size, codec)
        }))
    }

    fn decoder_factory(&mut self) -> Option<Factory<Self::Decoder>> {
        Some(Box::new(|| NativeBackend.decoder()))
    }

    fn decoder_factory_for(&mut self, codec: Codec) -> Option<Factory<Self::Decoder>> {
        Some(Box::new(move || NativeBackend.decoder_for(codec)))
    }
}
