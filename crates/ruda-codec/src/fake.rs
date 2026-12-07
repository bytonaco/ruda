//! Fake codec: the "bitstream" is the frame's id, capture time, layer and
//! keyframe flag, so a decoder can read back exactly what was encoded.

use crate::{Decoder, EncodeConfig, EncodedFrame, Encoder, Error, GpuFrame};

const MAGIC: &[u8; 4] = b"FAKE";
const LEN: usize = 4 + 8 + 8 + 1 + 1;

/// Two temporal layers: base on every other frame, counted from each IDR.
/// Opened with a config, it pads each frame to `bitrate / fps`, so a
/// bandwidth-capped link feels the bitrate.
#[derive(Default)]
pub struct FakeEncoder {
    since_keyframe: u64,
    /// (bits per second, frames per second)
    rate: Option<(u32, u32)>,
}

impl FakeEncoder {
    pub fn new(config: EncodeConfig) -> Self {
        FakeEncoder {
            since_keyframe: 0,
            rate: Some((config.bitrate_bps, config.fps.max(1))),
        }
    }
}

impl Encoder for FakeEncoder {
    fn encode(&mut self, frame: GpuFrame, keyframe: bool) -> Result<EncodedFrame, Error> {
        #[allow(irrefutable_let_patterns)]
        let GpuFrame::Fake {
            frame_id,
            capture_ts_us,
        } = frame
        else {
            return Err(Error::Backend("not a fake frame".into()));
        };
        if keyframe {
            self.since_keyframe = 0;
        }
        let layer = (self.since_keyframe % 2) as u8;
        self.since_keyframe += 1;
        let mut data = Vec::with_capacity(LEN);
        data.extend(MAGIC);
        data.extend(frame_id.to_le_bytes());
        data.extend(capture_ts_us.to_le_bytes());
        data.push(layer);
        data.push(u8::from(keyframe));
        if let Some((bps, fps)) = self.rate {
            data.resize((bps / 8 / fps).max(LEN as u32) as usize, 0);
        }
        Ok(EncodedFrame {
            frame_id,
            capture_ts_us,
            layer,
            keyframe,
            data,
        })
    }

    fn set_bitrate(&mut self, bps: u32) -> Result<(), Error> {
        if let Some((rate, _)) = &mut self.rate {
            *rate = bps;
        }
        Ok(())
    }
}

/// Refuses delta frames until it has seen a keyframe.
#[derive(Default)]
pub struct FakeDecoder {
    has_reference: bool,
}

impl Decoder for FakeDecoder {
    fn decode(&mut self, data: &[u8]) -> Result<GpuFrame, Error> {
        if data.len() < LEN || &data[..4] != MAGIC {
            return Err(Error::Backend("not a fake access unit".into()));
        }
        let u64_at = |i: usize| u64::from_le_bytes(data[i..i + 8].try_into().expect("8 bytes"));
        let keyframe = data[LEN - 1] == 1;
        // Bytes past LEN are padding.
        if !keyframe && !self.has_reference {
            return Err(Error::NeedKeyframe);
        }
        self.has_reference = true;
        Ok(GpuFrame::Fake {
            frame_id: u64_at(4),
            capture_ts_us: u64_at(12),
        })
    }
}
