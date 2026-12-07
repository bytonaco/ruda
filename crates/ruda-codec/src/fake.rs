//! Fake codec: the "bitstream" is the frame's id, capture time, layer and
//! keyframe flag, so a decoder can read back exactly what was encoded.

use crate::{Decoder, EncodedFrame, Encoder, Error, GpuFrame};

const MAGIC: &[u8; 4] = b"FAKE";
const LEN: usize = 4 + 8 + 8 + 1 + 1;

/// Two temporal layers: base on every other frame, counted from each IDR.
#[derive(Default)]
pub struct FakeEncoder {
    since_keyframe: u64,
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
        Ok(EncodedFrame {
            frame_id,
            capture_ts_us,
            layer,
            keyframe,
            data,
        })
    }
}

/// Refuses delta frames until it has seen a keyframe.
#[derive(Default)]
pub struct FakeDecoder {
    has_reference: bool,
}

impl Decoder for FakeDecoder {
    fn decode(&mut self, data: &[u8]) -> Result<GpuFrame, Error> {
        if data.len() != LEN || &data[..4] != MAGIC {
            return Err(Error::Backend("not a fake access unit".into()));
        }
        let u64_at = |i: usize| u64::from_le_bytes(data[i..i + 8].try_into().expect("8 bytes"));
        let keyframe = data[LEN - 1] == 1;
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
