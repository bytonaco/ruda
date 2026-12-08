//! HEVC payload framing and Annex B conversion, the H.264 module's
//! counterpart. Every frame is an access unit of NAL units led by 4-byte
//! big-endian lengths. A keyframe's payload is led by a parameter-set
//! record, `0x02`, a count, then each VPS, SPS and PPS as a 2-byte
//! big-endian length and the NAL unit, so a Viewer can start on any IDR.
//! The `0x02` tag tells it from an access unit, which starts with the high
//! byte of a NAL length, 0.

use crate::Error;
use crate::annexb::{Packed, nals};

const TAG: u8 = 2;
const START_CODE: [u8; 4] = [0, 0, 0, 1];

const VPS: u8 = 32;
const SPS: u8 = 33;
const PPS: u8 = 34;
const AUD: u8 = 35;

/// HEVC video, sequence and picture parameter sets, without start codes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParameterSets {
    pub vps: Vec<Vec<u8>>,
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
}

impl ParameterSets {
    fn all(&self) -> impl Iterator<Item = &Vec<u8>> {
        self.vps.iter().chain(&self.sps).chain(&self.pps)
    }

    fn complete(&self) -> bool {
        !self.vps.is_empty() && !self.sps.is_empty() && !self.pps.is_empty()
    }
}

/// The NAL unit type of an HEVC NAL unit.
pub fn nal_type(nal: &[u8]) -> u8 {
    (nal[0] >> 1) & 0x3F
}

/// A parameter-set record followed by the keyframe's access unit.
pub fn keyframe_payload(sets: &ParameterSets, au: &[u8]) -> Vec<u8> {
    let mut out = vec![TAG, sets.all().count() as u8];
    for set in sets.all() {
        out.extend((set.len() as u16).to_be_bytes());
        out.extend(set);
    }
    out.extend(au);
    out
}

/// Splits a payload into its parameter sets, if it carries a record, and
/// its access unit.
pub fn split_payload(data: &[u8]) -> Result<(Option<ParameterSets>, &[u8]), Error> {
    let malformed = || Error::Backend("malformed HEVC parameter-set record".into());
    match data.first() {
        None => Err(malformed()),
        Some(&TAG) => {
            let count = *data.get(1).ok_or_else(malformed)?;
            let mut rest = &data[2..];
            let mut sets = ParameterSets::default();
            for _ in 0..count {
                let len = rest.first_chunk::<2>().ok_or_else(malformed)?;
                let len = usize::from(u16::from_be_bytes(*len));
                let nal = rest.get(2..2 + len).ok_or_else(malformed)?;
                if nal.len() < 2 {
                    return Err(malformed());
                }
                match nal_type(nal) {
                    VPS => sets.vps.push(nal.to_vec()),
                    SPS => sets.sps.push(nal.to_vec()),
                    PPS => sets.pps.push(nal.to_vec()),
                    _ => {}
                }
                rest = &rest[2 + len..];
            }
            Ok((Some(sets), rest))
        }
        Some(_) => Ok((None, data)),
    }
}

/// Turns an encoder's Annex B access units into wire payloads, keeping the
/// newest sets for IDRs the encoder sent without them.
#[derive(Clone, Debug, Default)]
pub struct Packetizer {
    params: Option<ParameterSets>,
}

impl Packetizer {
    /// The encoder's sequence header (VPS, SPS and PPS in Annex B).
    pub fn set_sequence_header(&mut self, annexb: &[u8]) {
        let mut sets = ParameterSets::default();
        for nal in nals(annexb).filter(|n| n.len() >= 2) {
            collect(&mut sets, nal);
        }
        self.keep(sets);
    }

    pub fn pack(&mut self, annexb: &[u8]) -> Result<Packed, Error> {
        let mut au = Vec::with_capacity(annexb.len());
        let mut sets = ParameterSets::default();
        let (mut idr, mut referenced) = (false, true);
        for nal in nals(annexb).filter(|n| n.len() >= 2) {
            let kind = nal_type(nal);
            if collect(&mut sets, nal) || kind == AUD {
                continue;
            }
            idr |= matches!(kind, 19 | 20);
            // A sub-layer non-reference picture (even type up to 14) on a
            // temporal layer above the base: nothing refers to it.
            let tid = (nal[1] & 7).saturating_sub(1);
            if kind <= 14 && kind.is_multiple_of(2) && tid > 0 {
                referenced = false;
            }
            au.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            au.extend_from_slice(nal);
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
            .ok_or_else(|| Error::Backend("keyframe without VPS/SPS/PPS".into()))?;
        Ok(Packed {
            keyframe: true,
            layer: 0,
            data: keyframe_payload(params, &au),
        })
    }

    fn keep(&mut self, sets: ParameterSets) {
        if sets.complete() {
            self.params = Some(sets);
        }
    }
}

/// Files a parameter-set NAL unit; whether it was one.
fn collect(sets: &mut ParameterSets, nal: &[u8]) -> bool {
    match nal_type(nal) {
        VPS => sets.vps.push(nal.to_vec()),
        SPS => sets.sps.push(nal.to_vec()),
        PPS => sets.pps.push(nal.to_vec()),
        _ => return false,
    }
    true
}

/// A wire payload as Annex B for a decoder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unpacked {
    /// The keyframe's parameter sets, if it is one.
    pub params: Option<ParameterSets>,
    /// The access unit, led by the sets on keyframes.
    pub annexb: Vec<u8>,
}

pub fn unpack(data: &[u8]) -> Result<Unpacked, Error> {
    let (params, mut au) = split_payload(data)?;
    let mut annexb = Vec::with_capacity(data.len() + 16);
    if let Some(sets) = &params {
        for nal in sets.all() {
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
