//! The avatar uni stream: the stream type varint, then one baseline JPEG.
//!
//! Receivers check the bytes and the JPEG header (dimensions, components)
//! before anything decodes the image. Nothing here decodes pixels.

use crate::{MAX_AVATAR, STREAM_AVATAR, varint};

/// Avatars are square, this many pixels a side.
pub const AVATAR_SIZE: u16 = 256;
/// Largest JPEG: the stream cap less the one-byte type varint.
pub const MAX_AVATAR_JPEG: usize = MAX_AVATAR - 1;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AvatarError {
    #[error("not an avatar stream")]
    NotAvatar,
    #[error("avatar over the byte limit")]
    TooBig,
    #[error("not a baseline JPEG")]
    NotJpeg,
    #[error("avatar dimensions out of range")]
    Dimensions,
}

/// The whole uni stream for one avatar. The sender's own JPEG must pass
/// the same checks a receiver applies.
pub fn encode_avatar_stream(jpeg: &[u8]) -> Result<Vec<u8>, AvatarError> {
    check_jpeg(jpeg)?;
    let mut out = Vec::with_capacity(1 + jpeg.len());
    varint::write(STREAM_AVATAR, &mut out);
    out.extend_from_slice(jpeg);
    Ok(out)
}

/// The avatar stream that says the sender has no avatar any more: the type
/// varint alone. Older receivers drop it as an invalid JPEG.
pub fn encode_avatar_clear() -> Vec<u8> {
    let mut out = Vec::with_capacity(1);
    varint::write(STREAM_AVATAR, &mut out);
    out
}

/// Whether `bytes` is the stream [`encode_avatar_clear`] makes.
pub fn is_avatar_clear(bytes: &[u8]) -> bool {
    varint::read(bytes).is_some_and(|(kind, used)| kind == STREAM_AVATAR && used == bytes.len())
}

/// The JPEG inside an avatar stream, once it passes the limits.
pub fn decode_avatar_stream(bytes: &[u8]) -> Result<&[u8], AvatarError> {
    let (kind, used) = varint::read(bytes).ok_or(AvatarError::NotAvatar)?;
    if kind != STREAM_AVATAR {
        return Err(AvatarError::NotAvatar);
    }
    let jpeg = &bytes[used..];
    check_jpeg(jpeg)?;
    Ok(jpeg)
}

/// Walks the JPEG markers to the frame header. Accepts only 8-bit baseline
/// or extended sequential frames, 1 or 3 components, sides in `1..=256`.
fn check_jpeg(jpeg: &[u8]) -> Result<(), AvatarError> {
    if jpeg.len() > MAX_AVATAR_JPEG {
        return Err(AvatarError::TooBig);
    }
    if jpeg.get(..2) != Some(&[0xFF, 0xD8]) {
        return Err(AvatarError::NotJpeg);
    }
    let mut at = 2;
    loop {
        // Skip fill bytes, then read the marker.
        while jpeg.get(at) == Some(&0xFF) && jpeg.get(at + 1) == Some(&0xFF) {
            at += 1;
        }
        let (Some(0xFF), Some(&marker)) = (jpeg.get(at), jpeg.get(at + 1)) else {
            return Err(AvatarError::NotJpeg);
        };
        at += 2;
        match marker {
            // Standalone markers carry no length.
            0x01 | 0xD0..=0xD7 => continue,
            // Frame headers: only baseline and extended sequential.
            0xC0 | 0xC1 => {
                let seg = jpeg.get(at..).ok_or(AvatarError::NotJpeg)?;
                let len = seg
                    .get(..2)
                    .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
                    .ok_or(AvatarError::NotJpeg)?;
                let body = seg.get(2..len).ok_or(AvatarError::NotJpeg)?;
                if body.len() < 6 {
                    return Err(AvatarError::NotJpeg);
                }
                let (precision, h, w, comps) = (
                    body[0],
                    u16::from_be_bytes([body[1], body[2]]),
                    u16::from_be_bytes([body[3], body[4]]),
                    body[5],
                );
                if precision != 8 || !matches!(comps, 1 | 3) {
                    return Err(AvatarError::NotJpeg);
                }
                if !(1..=AVATAR_SIZE).contains(&w) || !(1..=AVATAR_SIZE).contains(&h) {
                    return Err(AvatarError::Dimensions);
                }
                return Ok(());
            }
            // Progressive, lossless, arithmetic and hierarchical frames.
            0xC2..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                return Err(AvatarError::NotJpeg);
            }
            // The frame header never follows these.
            0xD8..=0xDA => return Err(AvatarError::NotJpeg),
            _ => {
                let len = jpeg
                    .get(at..at + 2)
                    .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
                    .ok_or(AvatarError::NotJpeg)?;
                if len < 2 {
                    return Err(AvatarError::NotJpeg);
                }
                at += len;
            }
        }
    }
}
