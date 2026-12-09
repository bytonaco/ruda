//! Media uni-stream framing: a type varint, then a fixed little-endian
//! header led by its own length, then the codec payload.

use crate::{ShareId, varint};

/// Uni stream type of one video frame.
pub const STREAM_VIDEO_FRAME: u64 = 0;
/// Uni stream type of an avatar image.
pub const STREAM_AVATAR: u64 = 1;

/// Bytes in the `proto 1.0` video frame header, `header_len` included.
pub const VIDEO_HEADER_LEN: u16 = 40;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    #[error("media stream truncated")]
    Truncated,
    #[error("malformed media header")]
    Malformed,
    #[error("not a video frame stream")]
    NotVideo,
    #[error("not a feedback datagram")]
    NotFeedback,
    #[error("not an audio datagram")]
    NotAudio,
}

/// Video frame flag bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FrameFlags(pub u8);

impl FrameFlags {
    pub const KEYFRAME: FrameFlags = FrameFlags(1 << 0);
    pub const LTR_MARK: FrameFlags = FrameFlags(1 << 1);
    pub const REFS_LTR: FrameFlags = FrameFlags(1 << 2);
    /// Padding that measures a paused Viewer's path: reported in Feedback,
    /// never decoded.
    pub const PROBE: FrameFlags = FrameFlags(1 << 3);

    pub fn contains(self, other: FrameFlags) -> bool {
        self.0 & other.0 == other.0
    }

    /// The base sequence in bits 4–7: base-layer frames counted mod 16
    /// from the last IDR (which is 0). An enhancement frame carries the
    /// sequence of the base frame it refers to. A Viewer that sees a gap
    /// in it has lost a base frame.
    pub fn base_seq(self) -> u8 {
        self.0 >> 4
    }

    /// These flags with `seq` mod 16 as the base sequence.
    pub fn with_base_seq(self, seq: u8) -> FrameFlags {
        FrameFlags((self.0 & 0x0F) | ((seq & 0x0F) << 4))
    }
}

/// Header of one video frame. Append-only: new fields go at the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoFrameHeader {
    pub share_id: ShareId,
    pub generation: u32,
    pub frame_id: u64,
    /// Temporal layer: 0 base, 1 enhancement.
    pub layer: u8,
    pub flags: FrameFlags,
    pub capture_ts_us: u64,
    pub send_ts_us: u64,
}

impl VideoFrameHeader {
    pub fn is_keyframe(&self) -> bool {
        self.flags.contains(FrameFlags::KEYFRAME)
    }

    pub fn is_probe(&self) -> bool {
        self.flags.contains(FrameFlags::PROBE)
    }

    /// The Sharer keeps this frame as a long-term reference.
    pub fn is_ltr_mark(&self) -> bool {
        self.flags.contains(FrameFlags::LTR_MARK)
    }

    /// An LTR-P frame: it refers only to an LTR frame every Viewer acked.
    pub fn refs_ltr(&self) -> bool {
        self.flags.contains(FrameFlags::REFS_LTR)
    }

    pub fn base_seq(&self) -> u8 {
        self.flags.base_seq()
    }
}

/// The whole uni stream for one video frame.
pub fn encode_video_frame(h: &VideoFrameHeader, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + usize::from(VIDEO_HEADER_LEN) + payload.len());
    varint::write(STREAM_VIDEO_FRAME, &mut out);
    out.extend(VIDEO_HEADER_LEN.to_le_bytes());
    out.extend(h.share_id.0.to_le_bytes());
    out.extend(h.generation.to_le_bytes());
    out.extend(h.frame_id.to_le_bytes());
    out.push(h.layer);
    out.push(h.flags.0);
    out.extend(h.capture_ts_us.to_le_bytes());
    out.extend(h.send_ts_us.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Splits a video frame stream into its header and payload. Header bytes
/// past the known fields come from a newer minor and are skipped.
pub fn decode_video_frame(bytes: &[u8]) -> Result<(VideoFrameHeader, &[u8]), MediaError> {
    let (kind, used) = varint::read(bytes).ok_or(MediaError::Truncated)?;
    if kind != STREAM_VIDEO_FRAME {
        return Err(MediaError::NotVideo);
    }
    let rest = &bytes[used..];
    let len = rest
        .get(..2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or(MediaError::Truncated)?;
    if len < VIDEO_HEADER_LEN {
        return Err(MediaError::Malformed);
    }
    let header = rest.get(..usize::from(len)).ok_or(MediaError::Truncated)?;
    let mut r = Reader(&header[2..]);
    let mut read = || -> Option<VideoFrameHeader> {
        Some(VideoFrameHeader {
            share_id: ShareId(r.u64()?),
            generation: r.u32()?,
            frame_id: r.u64()?,
            layer: r.u8()?,
            flags: FrameFlags(r.u8()?),
            capture_ts_us: r.u64()?,
            send_ts_us: r.u64()?,
        })
    };
    // `header_len` was checked against the known length above.
    let h = read().ok_or(MediaError::Truncated)?;
    Ok((h, &rest[usize::from(len)..]))
}

/// Reads fixed little-endian fields; `None` once the bytes run out.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, tail) = crate::bytes::split_array(self.0)?;
        self.0 = tail;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|[b]| b)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
}
