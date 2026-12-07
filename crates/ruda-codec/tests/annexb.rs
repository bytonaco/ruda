//! Annex B (Media Foundation's H.264 byte stream) to and from the shared
//! AVCC wire format, so Windows and macOS Shares interoperate.

use ruda_codec::Error;
use ruda_codec::annexb::{Packetizer, unpack};
use ruda_codec::avcc::{ParameterSets, keyframe_payload, split_payload};

const SPS: &[u8] = &[0x67, 0x64, 0x00, 0x33, 0xAC];
const PPS: &[u8] = &[0x68, 0xEE, 0x3C, 0x80];
const AUD: &[u8] = &[0x09, 0xF0];
const SEI: &[u8] = &[0x06, 0x05, 0x01];
/// IDR slice: NAL type 5, nal_ref_idc 3.
const IDR: &[u8] = &[0x65, 0x88, 0x84];
/// Reference P slice: NAL type 1, nal_ref_idc 2.
const P_REF: &[u8] = &[0x41, 0x9A, 0x02];
/// Non-reference P slice: NAL type 1, nal_ref_idc 0.
const P_DROP: &[u8] = &[0x01, 0x9E, 0x04];
/// SVC prefix NAL (type 14) some encoders put before each slice.
const PREFIX: &[u8] = &[0x6E, 0x80, 0x00, 0x20];

fn sets() -> ParameterSets {
    ParameterSets {
        sps: vec![SPS.to_vec()],
        pps: vec![PPS.to_vec()],
    }
}

/// NAL units behind 4-byte start codes, the first behind a 3-byte one.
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

/// NAL units each led by a 4-byte big-endian length.
fn avcc(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

#[test]
fn an_idr_with_inline_sets_becomes_an_avcc_keyframe() {
    let mut p = Packetizer::default();
    let out = p.pack(&annexb(&[AUD, SPS, PPS, SEI, IDR])).unwrap();
    assert!(out.keyframe);
    assert_eq!(out.layer, 0);
    assert_eq!(out.data, keyframe_payload(&sets(), &avcc(&[SEI, IDR])));
}

#[test]
fn reference_and_non_reference_frames_land_on_layers_0_and_1() {
    let mut p = Packetizer::default();
    p.pack(&annexb(&[SPS, PPS, IDR])).unwrap();
    let base = p.pack(&annexb(&[AUD, P_REF])).unwrap();
    assert!(!base.keyframe);
    assert_eq!(base.layer, 0);
    assert_eq!(base.data, avcc(&[P_REF]));
    let enhancement = p.pack(&annexb(&[PREFIX, P_DROP])).unwrap();
    assert_eq!(enhancement.layer, 1);
    assert_eq!(enhancement.data, avcc(&[P_DROP]), "prefix NAL stripped");
}

#[test]
fn an_idr_without_inline_sets_reuses_the_sequence_header() {
    let mut p = Packetizer::default();
    p.set_sequence_header(&annexb(&[SPS, PPS]));
    let out = p.pack(&annexb(&[IDR])).unwrap();
    assert!(out.keyframe);
    assert_eq!(out.data, keyframe_payload(&sets(), &avcc(&[IDR])));
}

#[test]
fn an_idr_with_no_known_sets_is_an_error() {
    let mut p = Packetizer::default();
    assert!(matches!(p.pack(&annexb(&[IDR])), Err(Error::Backend(_))));
}

#[test]
fn trailing_zero_bytes_are_not_part_of_a_nal() {
    let mut p = Packetizer::default();
    p.pack(&annexb(&[SPS, PPS, IDR])).unwrap();
    let mut bytes = annexb(&[P_REF]);
    bytes.extend_from_slice(&[0, 0]);
    assert_eq!(p.pack(&bytes).unwrap().data, avcc(&[P_REF]));
}

#[test]
fn a_keyframe_payload_unpacks_to_annexb_led_by_its_sets() {
    let payload = keyframe_payload(&sets(), &avcc(&[SEI, IDR]));
    let out = unpack(&payload).unwrap();
    assert_eq!(out.params, Some(sets()));
    let want: Vec<u8> = [SPS, PPS, SEI, IDR]
        .iter()
        .flat_map(|nal| [&[0, 0, 0, 1][..], nal].concat())
        .collect();
    assert_eq!(out.annexb, want);
}

#[test]
fn a_delta_payload_unpacks_without_sets() {
    let out = unpack(&avcc(&[P_REF])).unwrap();
    assert_eq!(out.params, None);
    assert_eq!(out.annexb, [&[0, 0, 0, 1][..], P_REF].concat());
}

#[test]
fn a_truncated_nal_length_is_malformed() {
    let mut bad = avcc(&[P_REF]);
    bad.pop();
    assert!(matches!(unpack(&bad), Err(Error::Backend(_))));
}

#[test]
fn packing_then_unpacking_round_trips_the_wire() {
    let mut p = Packetizer::default();
    let key = p.pack(&annexb(&[SPS, PPS, IDR])).unwrap();
    let (params, au) = split_payload(&key.data).unwrap();
    assert_eq!(params, Some(sets()));
    assert_eq!(au, avcc(&[IDR]));
    let back = unpack(&key.data).unwrap();
    assert_eq!(p.pack(&back.annexb).unwrap().data, key.data);
}

/// Four frames from VideoToolbox (macOS), grey levels 60, 180, 180, 120:
/// an IDR then enhancement, base and enhancement frames. Each payload is
/// led by its length (4 bytes, big endian).
const VIDEOTOOLBOX: &[u8] = include_bytes!("fixtures/videotoolbox_320x180.h264");

fn payloads(mut bytes: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    while let Some((len, rest)) = bytes.split_first_chunk::<4>() {
        let len = u32::from_be_bytes(*len) as usize;
        out.push(&rest[..len]);
        bytes = &rest[len..];
    }
    out
}

#[test]
fn a_macos_share_survives_the_trip_through_annexb() {
    let mut p = Packetizer::default();
    let frames = payloads(VIDEOTOOLBOX);
    assert_eq!(frames.len(), 4);
    let got: Vec<_> = frames
        .iter()
        .map(|payload| {
            let packed = p.pack(&unpack(payload).unwrap().annexb).unwrap();
            assert_eq!(&packed.data, payload);
            (packed.keyframe, packed.layer)
        })
        .collect();
    assert_eq!(got, [(true, 0), (false, 1), (false, 0), (false, 1)]);
}
