//! Ping/Pong datagrams, for the diagnostics-only glass-to-glass readout.
//!
//! A datagram starts with a type varint, then little-endian `u64` times in
//! microseconds on each side's own clock. Type 0 is kept for audio.

use crate::varint;

/// Datagram type of a `Ping`.
pub const DATAGRAM_PING: u64 = 1;
/// Datagram type of a `Pong`.
pub const DATAGRAM_PONG: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Datagram {
    /// `t0`: the asker's clock when it sent.
    Ping { t0: u64 },
    /// `t0` echoed; `t1` and `t2`: the answerer's clock on receipt and on
    /// reply.
    Pong { t0: u64, t1: u64, t2: u64 },
}

pub fn encode_ping(t0: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    varint::write(DATAGRAM_PING, &mut out);
    out.extend(t0.to_le_bytes());
    out
}

pub fn encode_pong(t0: u64, t1: u64, t2: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(25);
    varint::write(DATAGRAM_PONG, &mut out);
    for t in [t0, t1, t2] {
        out.extend(t.to_le_bytes());
    }
    out
}

/// Reads a Ping or Pong. Anything else, including a short or unknown
/// datagram, is `None`: datagrams are lossy and a peer's problem is not ours.
/// Bytes past the known fields come from a newer minor and are skipped.
pub fn decode_datagram(bytes: &[u8]) -> Option<Datagram> {
    let (kind, used) = varint::read(bytes)?;
    let rest = &bytes[used..];
    let time = |i: usize| -> Option<u64> {
        let b = rest.get(i * 8..i * 8 + 8)?;
        Some(u64::from_le_bytes(b.try_into().ok()?))
    };
    match kind {
        DATAGRAM_PING => Some(Datagram::Ping { t0: time(0)? }),
        DATAGRAM_PONG => Some(Datagram::Pong {
            t0: time(0)?,
            t1: time(1)?,
            t2: time(2)?,
        }),
        _ => None,
    }
}

/// The answerer's clock minus ours, from one Ping/Pong exchange: `t0`
/// sent and `t3` received on our clock, `t1` and `t2` on theirs. Assumes
/// the path takes as long each way.
pub fn clock_offset_us(t0: u64, t1: u64, t2: u64, t3: u64) -> i64 {
    let (t0, t1, t2, t3) = (t0 as i128, t1 as i128, t2 as i128, t3 as i128);
    (((t1 - t0) + (t2 - t3)) / 2) as i64
}

/// Round trip time without the answerer's holding time.
pub fn round_trip_us(t0: u64, t1: u64, t2: u64, t3: u64) -> u64 {
    t3.saturating_sub(t0).saturating_sub(t2.saturating_sub(t1))
}
