//! H.264 payload framing. Every frame is an AVCC access unit (NAL units led
//! by 4-byte big-endian lengths). A keyframe's payload is led by an
//! `AVCDecoderConfigurationRecord` (ISO/IEC 14496-15 `avcC`) carrying the
//! SPS and PPS, so a Viewer can start decoding from any IDR.
//!
//! The two are told apart by the first byte: an `avcC` starts with its
//! version, 1, while an access unit starts with the high byte of a NAL
//! length, which is 0 for any NAL under 16 MiB.

use crate::Error;

const AVCC_VERSION: u8 = 1;
/// `lengthSizeMinusOne` = 3, with the reserved bits set.
const NAL_LENGTH_4: u8 = 0xFF;

/// H.264 sequence and picture parameter sets, without start codes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParameterSets {
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
}

/// An `avcC` record followed by the keyframe's access unit.
pub fn keyframe_payload(sets: &ParameterSets, au: &[u8]) -> Vec<u8> {
    let first = sets.sps.first().map(Vec::as_slice).unwrap_or_default();
    let byte = |i: usize| first.get(i).copied().unwrap_or_default();
    let mut out = vec![AVCC_VERSION, byte(1), byte(2), byte(3), NAL_LENGTH_4];
    out.push(0xE0 | (sets.sps.len() as u8 & 0x1F));
    for sps in &sets.sps {
        out.extend((sps.len() as u16).to_be_bytes());
        out.extend(sps);
    }
    out.push(sets.pps.len() as u8);
    for pps in &sets.pps {
        out.extend((pps.len() as u16).to_be_bytes());
        out.extend(pps);
    }
    out.extend(au);
    out
}

/// Splits a payload into its parameter sets, if it carries an `avcC`, and
/// its access unit.
pub fn split_payload(data: &[u8]) -> Result<(Option<ParameterSets>, &[u8]), Error> {
    match data.first() {
        None => Err(malformed()),
        Some(&AVCC_VERSION) => {
            let mut r = Reader(data);
            r.take(5)?;
            let n_sps = r.u8()? & 0x1F;
            let sps = (0..n_sps).map(|_| r.set()).collect::<Result<_, _>>()?;
            let n_pps = r.u8()?;
            let pps = (0..n_pps).map(|_| r.set()).collect::<Result<_, _>>()?;
            Ok((Some(ParameterSets { sps, pps }), r.0))
        }
        Some(_) => Ok((None, data)),
    }
}

fn malformed() -> Error {
    Error::Backend("malformed avcC record".into())
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.0.len() < n {
            return Err(malformed());
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn set(&mut self) -> Result<Vec<u8>, Error> {
        let len = self.take(2)?;
        let len = u16::from_be_bytes([len[0], len[1]]);
        Ok(self.take(usize::from(len))?.to_vec())
    }
}
