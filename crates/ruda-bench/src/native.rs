//! The platform's real encoder and decoder as a [`Pipeline`] of generated
//! pictures: no capture, so no Screen Recording permission.

use crate::scenario::{Pipeline, Pushed};
use ruda_codec::{Decoder, Encoder, Error as CodecError, GpuFrame};
use ruda_media::{Backend, NativeBackend};
use ruda_proto::Preset;

#[cfg(target_os = "macos")]
use ruda_capture::macos::{Frame, PixelBuffer};
#[cfg(target_os = "windows")]
use ruda_capture::windows::{Device, Frame, Readback};

type Enc = <NativeBackend as Backend>::Encoder;
type Dec = <NativeBackend as Backend>::Decoder;

/// Encodes and decodes pictures of `size` the way a Share of `preset`
/// does: the preset's frame rate and bitrate, hardware codecs.
pub struct NativePipeline {
    encoder: Enc,
    decoder: Dec,
    size: (u32, u32),
    fps: u32,
    frames: u64,
    #[cfg(target_os = "windows")]
    readback: Readback,
}

impl NativePipeline {
    /// `Err` when this machine has no hardware encoder or decoder. The
    /// encoder gets the preset's own max QP, if it has one.
    pub fn new(preset: Preset, size: (u32, u32)) -> Result<Self, ruda_media::Error> {
        Self::with_max_qp(preset, size, ruda_media::encode_config(preset, size).max_qp)
    }

    /// [`NativePipeline::new`] with `max_qp` in place of the preset's: the
    /// way to measure a cap before it ships, or without it.
    pub fn with_max_qp(
        preset: Preset,
        size: (u32, u32),
        max_qp: Option<u8>,
    ) -> Result<Self, ruda_media::Error> {
        let fps = ruda_media::preset_fps(preset);
        let mut backend = NativeBackend;
        let mut config = ruda_media::encode_config(preset, size);
        (config.width, config.height) = size;
        config.max_qp = max_qp;
        Ok(NativePipeline {
            encoder: Enc::new(config).map_err(ruda_media::Error::from)?,
            decoder: backend.decoder()?,
            size,
            fps,
            frames: 0,
            #[cfg(target_os = "windows")]
            readback: Readback::default(),
        })
    }

    /// The preset's frame rate.
    pub fn fps(&self) -> u32 {
        self.fps
    }

    #[cfg(target_os = "macos")]
    fn frame(&self, luma: &[u8], frame_id: u64, ts: u64) -> Result<GpuFrame, String> {
        let buffer =
            PixelBuffer::from_luma(self.size.0, self.size.1, luma).map_err(|e| e.to_string())?;
        Ok(GpuFrame::Native(Frame {
            buffer,
            frame_id,
            capture_ts_us: ts,
        }))
    }

    #[cfg(target_os = "windows")]
    fn frame(&self, luma: &[u8], frame_id: u64, ts: u64) -> Result<GpuFrame, String> {
        let device = Device::shared().map_err(|e| e.to_string())?;
        let texture = device
            .nv12_from_luma(self.size, luma)
            .map_err(|e| e.to_string())?;
        Ok(GpuFrame::Native(Frame {
            texture,
            frame_id,
            capture_ts_us: ts,
            image: None,
        }))
    }

    /// The decoded picture's luma, `None` where it cannot be read back.
    #[cfg(target_os = "macos")]
    fn read(&mut self, frame: &GpuFrame) -> Option<Vec<u8>> {
        frame.as_native()?.buffer.luma().ok()
    }

    #[cfg(target_os = "windows")]
    fn read(&mut self, frame: &GpuFrame) -> Option<Vec<u8>> {
        let device = Device::shared().ok()?;
        let image = self
            .readback
            .read(device, &frame.as_native()?.texture)
            .ok()?;
        Some(image.luma())
    }
}

impl Pipeline for NativePipeline {
    fn push(&mut self, luma: &[u8], keyframe: bool) -> Result<Pushed, String> {
        let id = self.frames;
        self.frames += 1;
        let ts = id * 1_000_000 / u64::from(self.fps);
        let frame = self.frame(luma, id, ts)?;
        let encoded = match self.encoder.encode(frame, keyframe) {
            Ok(encoded) => encoded,
            Err(CodecError::FrameDropped) => return Ok(Pushed::Dropped),
            Err(e) => return Err(format!("encode: {e}")),
        };
        let decoded = self
            .decoder
            .decode(&encoded.data)
            .map_err(|e| format!("decode: {e}"))?;
        Ok(Pushed::Frame {
            bytes: encoded.data.len(),
            decoded: self.read(&decoded),
        })
    }
}
