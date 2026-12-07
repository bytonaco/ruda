use ruda_codec::Error;
use ruda_codec::avcc::{ParameterSets, keyframe_payload, split_payload};

/// Baseline-ish SPS/PPS: only the profile/level bytes matter here.
fn sets() -> ParameterSets {
    ParameterSets {
        sps: vec![vec![0x67, 0x64, 0x00, 0x33, 0xAC]],
        pps: vec![vec![0x68, 0xEE, 0x3C, 0x80]],
    }
}

/// Two NAL units, each led by a 4-byte big-endian length.
const AU: &[u8] = &[0, 0, 0, 2, 0x65, 0x88, 0, 0, 0, 1, 0x06];

#[test]
fn keyframe_payload_leads_with_an_avcc_record() {
    let payload = keyframe_payload(&sets(), AU);
    let record: &[u8] = &[
        1, 0x64, 0x00, 0x33, // version, profile, compatibility, level
        0xFF, // 4-byte NAL lengths
        0xE1, 0, 5, 0x67, 0x64, 0x00, 0x33, 0xAC, // one SPS
        1, 0, 4, 0x68, 0xEE, 0x3C, 0x80, // one PPS
    ];
    assert_eq!(&payload[..record.len()], record);
    assert_eq!(&payload[record.len()..], AU);
}

#[test]
fn split_returns_the_parameter_sets_and_access_unit() {
    let payload = keyframe_payload(&sets(), AU);
    let (params, au) = split_payload(&payload).unwrap();
    assert_eq!(params, Some(sets()));
    assert_eq!(au, AU);
}

#[test]
fn delta_frames_carry_no_record() {
    let (params, au) = split_payload(AU).unwrap();
    assert_eq!(params, None);
    assert_eq!(au, AU);
}

#[test]
fn truncated_record_is_an_error() {
    let payload = keyframe_payload(&sets(), AU);
    assert!(matches!(
        split_payload(&payload[..9]),
        Err(Error::Backend(_))
    ));
    assert!(matches!(split_payload(&[]), Err(Error::Backend(_))));
}
