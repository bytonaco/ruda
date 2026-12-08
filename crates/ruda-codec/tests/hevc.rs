//! HEVC Annex B (Media Foundation's byte stream) to and from the wire
//! format, so Windows and macOS Shares interoperate.

use ruda_codec::Error;
use ruda_codec::hevc::{Packetizer, ParameterSets, keyframe_payload, split_payload, unpack};

/// NAL header: type in bits 1..=6 of byte 0, temporal id + 1 in byte 1.
const fn nal(kind: u8, tid: u8, body: u8) -> [u8; 3] {
    [kind << 1, tid + 1, body]
}

const VPS: [u8; 3] = nal(32, 0, 0x0C);
const SPS: [u8; 3] = nal(33, 0, 0x01);
const PPS: [u8; 3] = nal(34, 0, 0x44);
const AUD: [u8; 3] = nal(35, 0, 0x50);
const IDR: [u8; 3] = nal(19, 0, 0xAF);
/// TRAIL_R at temporal layer 0: later frames refer to it.
const BASE: [u8; 3] = nal(1, 0, 0x01);
/// TRAIL_N at temporal layer 1: nothing refers to it.
const ENHANCE: [u8; 3] = nal(0, 1, 0x02);
/// TRAIL_N at layer 0: a layer 1 frame may refer to it.
const BASE_N: [u8; 3] = nal(0, 0, 0x03);

fn sets() -> ParameterSets {
    ParameterSets {
        vps: vec![VPS.to_vec()],
        sps: vec![SPS.to_vec()],
        pps: vec![PPS.to_vec()],
    }
}

fn annexb(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, nal) in nals.iter().enumerate() {
        out.extend_from_slice(if i == 0 {
            &[0, 0, 1][..]
        } else {
            &[0, 0, 0, 1]
        });
        out.extend_from_slice(nal);
    }
    out
}

fn lengths(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

#[test]
fn an_idr_with_inline_sets_becomes_a_keyframe_payload() {
    let mut p = Packetizer::default();
    let out = p.pack(&annexb(&[&AUD, &VPS, &SPS, &PPS, &IDR])).unwrap();
    assert!(out.keyframe);
    assert_eq!(out.layer, 0);
    assert_eq!(out.data, keyframe_payload(&sets(), &lengths(&[&IDR])));
}

#[test]
fn an_idr_without_sets_borrows_the_sequence_header() {
    let mut p = Packetizer::default();
    p.set_sequence_header(&annexb(&[&VPS, &SPS, &PPS]));
    let out = p.pack(&annexb(&[&IDR])).unwrap();
    assert_eq!(out.data, keyframe_payload(&sets(), &lengths(&[&IDR])));
    assert!(matches!(
        Packetizer::default().pack(&annexb(&[&IDR])),
        Err(Error::Backend(_))
    ));
}

#[test]
fn only_an_unreferenced_enhancement_frame_is_layer_one() {
    let mut p = Packetizer::default();
    let base = p.pack(&annexb(&[&BASE])).unwrap();
    let base_n = p.pack(&annexb(&[&BASE_N])).unwrap();
    let enhance = p.pack(&annexb(&[&ENHANCE])).unwrap();
    assert_eq!((base.keyframe, base.layer), (false, 0));
    assert_eq!(base_n.layer, 0);
    assert_eq!(enhance.layer, 1);
    assert_eq!(enhance.data, lengths(&[&ENHANCE]));
}

#[test]
fn unpack_gives_annexb_led_by_the_sets_on_keyframes() {
    let payload = keyframe_payload(&sets(), &lengths(&[&IDR]));
    let un = unpack(&payload).unwrap();
    assert_eq!(un.params, Some(sets()));
    let mut expected = Vec::new();
    for n in [&VPS[..], &SPS, &PPS, &IDR] {
        expected.extend([0, 0, 0, 1]);
        expected.extend(n);
    }
    assert_eq!(un.annexb, expected);

    let delta = unpack(&lengths(&[&BASE])).unwrap();
    assert_eq!(delta.params, None);
}

#[test]
fn split_payload_rejects_a_truncated_record() {
    let payload = keyframe_payload(&sets(), &lengths(&[&IDR]));
    assert!(split_payload(&payload[..4]).is_err());
    assert!(split_payload(&[]).is_err());
}
