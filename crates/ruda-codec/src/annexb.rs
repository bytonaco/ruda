//! Annex B, the H.264 byte stream Media Foundation reads and writes
//! (NAL units behind `00 00 01` start codes), to and from the shared AVCC
//! wire format of [`crate::avcc`]. Platform-neutral, so a Windows Share
//! and a macOS one put the same bytes on the wire.

use crate::Error;
use crate::avcc::{ParameterSets, keyframe_payload, split_payload};

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// One encoder output, ready for the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packed {
    pub keyframe: bool,
    /// Temporal layer: 0 base, 1 enhancement (nothing refers to it).
    pub layer: u8,
    /// AVCC access unit, led by an `avcC` record on keyframes.
    pub data: Vec<u8>,
}

/// Turns an encoder's Annex B access units into wire payloads. It keeps
/// the newest SPS and PPS, so an IDR the encoder sent without them still
/// goes out with them.
#[derive(Clone, Debug, Default)]
pub struct Packetizer {
    params: Option<ParameterSets>,
}

impl Packetizer {
    /// The encoder's sequence header (its SPS and PPS in Annex B), used
    /// until the stream carries its own.
    pub fn set_sequence_header(&mut self, annexb: &[u8]) {
        self.keep(parameter_sets(nals(annexb)));
    }

    pub fn pack(&mut self, annexb: &[u8]) -> Result<Packed, Error> {
        let mut au = Vec::with_capacity(annexb.len());
        let mut sets = ParameterSets::default();
        let (mut idr, mut referenced) = (false, false);
        for nal in nals(annexb) {
            match nal[0] & 0x1F {
                7 => sets.sps.push(nal.to_vec()),
                8 => sets.pps.push(nal.to_vec()),
                // Access unit delimiters and SVC prefix/extension NALs:
                // the macOS decoder needs neither.
                9 | 14 | 20 => {}
                kind => {
                    idr |= kind == 5;
                    // nal_ref_idc > 0: a later frame may refer to it.
                    referenced |= matches!(kind, 1 | 5) && nal[0] & 0x60 != 0;
                    au.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                    au.extend_from_slice(nal);
                }
            }
        }
        self.keep(sets);
        if !idr {
            return Ok(Packed {
                keyframe: false,
                layer: u8::from(!referenced),
                data: au,
            });
        }
        let params = self
            .params
            .as_ref()
            .ok_or_else(|| Error::Backend("keyframe without SPS/PPS".into()))?;
        Ok(Packed {
            keyframe: true,
            layer: 0,
            data: keyframe_payload(params, &au),
        })
    }

    fn keep(&mut self, sets: ParameterSets) {
        if !sets.sps.is_empty() && !sets.pps.is_empty() {
            self.params = Some(sets);
        }
    }
}

/// A wire payload as Annex B for a decoder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unpacked {
    /// The keyframe's SPS and PPS, if it is one.
    pub params: Option<ParameterSets>,
    /// The access unit, led by the SPS and PPS on keyframes.
    pub annexb: Vec<u8>,
}

pub fn unpack(data: &[u8]) -> Result<Unpacked, Error> {
    let (params, mut au) = split_payload(data)?;
    let mut annexb = Vec::with_capacity(data.len() + 16);
    if let Some(sets) = &params {
        for nal in sets.sps.iter().chain(&sets.pps) {
            annexb.extend_from_slice(&START_CODE);
            annexb.extend_from_slice(nal);
        }
    }
    let malformed = || Error::Backend("malformed access unit".into());
    while !au.is_empty() {
        let (len, rest) = au.split_first_chunk::<4>().ok_or_else(malformed)?;
        let len = u32::from_be_bytes(*len) as usize;
        let nal = rest.get(..len).ok_or_else(malformed)?;
        annexb.extend_from_slice(&START_CODE);
        annexb.extend_from_slice(nal);
        au = &rest[len..];
    }
    Ok(Unpacked { params, annexb })
}

/// The SPS and PPS among `nals`.
fn parameter_sets<'a>(nals: impl Iterator<Item = &'a [u8]>) -> ParameterSets {
    let mut sets = ParameterSets::default();
    for nal in nals {
        match nal[0] & 0x1F {
            7 => sets.sps.push(nal.to_vec()),
            8 => sets.pps.push(nal.to_vec()),
            _ => {}
        }
    }
    sets
}

/// The non-empty NAL units of an Annex B stream, without start codes or
/// trailing zero bytes.
pub(crate) fn nals(b: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let ends: Vec<usize> = starts
        .iter()
        .skip(1)
        .map(|&s| s - 3)
        .chain([b.len()])
        .collect();
    starts.into_iter().zip(ends).filter_map(move |(s, mut e)| {
        while e > s && b[e - 1] == 0 {
            e -= 1;
        }
        (e > s).then(|| &b[s..e])
    })
}
