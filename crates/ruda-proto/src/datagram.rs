//! Datagrams: a type byte, then a little-endian header led by its own
//! length. Only `Feedback` is defined so far; the other types are reserved.

use crate::{MAX_DATAGRAM, MediaError, ShareId};

/// Datagram type of one Opus audio packet.
pub const DATAGRAM_AUDIO: u8 = 0;
/// Datagram type of a Viewer's [`Feedback`] to a Sharer.
pub const DATAGRAM_FEEDBACK: u8 = 1;
/// Datagram type of a diagnostics ping.
pub const DATAGRAM_PING: u8 = 2;
/// Datagram type of a diagnostics pong.
pub const DATAGRAM_PONG: u8 = 3;

/// Bytes in the `proto 1.0` Feedback header, `header_len` included.
const HEADER_LEN: u8 = 1 + 8 + 4 + 4 + 2;
/// Bytes in one `proto 1.0` frame entry.
const ENTRY_LEN: u8 = 8 + 4 + 8 + 8;

/// Most frame entries one Feedback carries, so it fits one datagram.
pub const MAX_FEEDBACK_FRAMES: usize =
    (MAX_DATAGRAM - 1 - HEADER_LEN as usize - 2) / ENTRY_LEN as usize;

/// How one video frame reached the Viewer, on the Viewer's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameReport {
    pub frame_id: u64,
    /// Bytes of the whole frame stream.
    pub bytes: u32,
    pub first_recv_us: u64,
    pub last_recv_us: u64,
}

/// Sent by a Viewer about every 50 ms while subscribed: the frames that
/// arrived since the last one, and how often the Share stalled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feedback {
    pub share_id: ShareId,
    pub generation: u32,
    /// Counts up per Feedback, so the Sharer can drop reordered ones.
    pub seq: u32,
    /// Stalls (no frame for a while) since the last Feedback.
    pub stalls: u16,
    pub frames: Vec<FrameReport>,
}

/// The datagram for `fb`. Only the newest [`MAX_FEEDBACK_FRAMES`] frames go.
pub fn encode_feedback(fb: &Feedback) -> Vec<u8> {
    let frames = &fb.frames[fb.frames.len().saturating_sub(MAX_FEEDBACK_FRAMES)..];
    let mut out = Vec::with_capacity(3 + usize::from(HEADER_LEN) + frames.len() * 28);
    out.push(DATAGRAM_FEEDBACK);
    out.push(HEADER_LEN);
    out.extend(fb.share_id.0.to_le_bytes());
    out.extend(fb.generation.to_le_bytes());
    out.extend(fb.seq.to_le_bytes());
    out.extend(fb.stalls.to_le_bytes());
    out.push(frames.len() as u8);
    out.push(ENTRY_LEN);
    for f in frames {
        out.extend(f.frame_id.to_le_bytes());
        out.extend(f.bytes.to_le_bytes());
        out.extend(f.first_recv_us.to_le_bytes());
        out.extend(f.last_recv_us.to_le_bytes());
    }
    out
}

/// Reads a Feedback datagram. Header and entry bytes past the known
/// fields come from a newer minor and are skipped.
pub fn decode_feedback(bytes: &[u8]) -> Result<Feedback, MediaError> {
    let (&kind, rest) = bytes.split_first().ok_or(MediaError::Truncated)?;
    if kind != DATAGRAM_FEEDBACK {
        return Err(MediaError::NotFeedback);
    }
    let header_len = *rest.first().ok_or(MediaError::Truncated)?;
    if header_len < HEADER_LEN {
        return Err(MediaError::Malformed);
    }
    let header = rest
        .get(1..usize::from(header_len))
        .ok_or(MediaError::Truncated)?;
    let rest = &rest[usize::from(header_len)..];
    let share_id = ShareId(le(&header[0..8]));
    let generation = le(&header[8..12]) as u32;
    let seq = le(&header[12..16]) as u32;
    let stalls = le(&header[16..18]) as u16;
    let [count, entry_len, entries @ ..] = rest else {
        return Err(MediaError::Truncated);
    };
    if *entry_len < ENTRY_LEN {
        return Err(MediaError::Malformed);
    }
    let size = usize::from(*count) * usize::from(*entry_len);
    let entries = entries.get(..size).ok_or(MediaError::Truncated)?;
    let frames = entries
        .chunks_exact(usize::from(*entry_len))
        .map(|e| FrameReport {
            frame_id: le(&e[0..8]),
            bytes: le(&e[8..12]) as u32,
            first_recv_us: le(&e[12..20]),
            last_recv_us: le(&e[20..28]),
        })
        .collect();
    Ok(Feedback {
        share_id,
        generation,
        seq,
        stalls,
        frames,
    })
}

/// A little-endian integer of up to 8 bytes.
fn le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |n, &x| n << 8 | u64::from(x))
}
