//! Real VideoToolbox. Run with `cargo test -p ruda-codec --features hw --
//! --ignored`; each test probes first and skips with a logged reason.
#![cfg(all(feature = "hw", target_os = "macos"))]

use ruda_capture::macos::{Frame, PIXEL_420F, PixelBuffer};
use ruda_codec::avcc::split_payload;
use ruda_codec::macos::{VtDecoder, VtEncoder};
use ruda_codec::{Decoder, EncodeConfig, Encoder, Error, GpuFrame, Kind};

const BALANCED: EncodeConfig = EncodeConfig {
    width: 1280,
    height: 720,
    fps: 30,
    bitrate_bps: 5_000_000,
    kind: Kind::H264,
    max_qp: None,
};

fn frame(frame_id: u64, luma: u8) -> GpuFrame {
    GpuFrame::Native(Frame {
        buffer: PixelBuffer::grey(BALANCED.width, BALANCED.height, luma).unwrap(),
        frame_id,
        capture_ts_us: frame_id * 33_333,
    })
}

fn encoder() -> Option<VtEncoder> {
    match VtEncoder::new(BALANCED) {
        Ok(enc) => Some(enc),
        Err(Error::NoHardware) => {
            eprintln!("skipped: no hardware H.264 encoder");
            None
        }
        Err(e) => panic!("encoder: {e}"),
    }
}

#[test]
#[ignore = "hw: needs a hardware H.264 encoder"]
fn idr_only_when_asked_and_keyframes_carry_avcc() {
    let Some(mut enc) = encoder() else { return };
    let mut keys = Vec::new();
    for i in 0..12 {
        let out = enc.encode(frame(i, 100), i == 0 || i == 8).unwrap();
        assert_eq!(out.frame_id, i);
        assert_eq!(out.capture_ts_us, i * 33_333);
        let (params, _) = split_payload(&out.data).unwrap();
        assert_eq!(params.is_some(), out.keyframe, "frame {i}");
        keys.push(out.keyframe);
    }
    let expected: Vec<_> = (0..12).map(|i| i == 0 || i == 8).collect();
    assert_eq!(keys, expected);
}

#[test]
#[ignore = "hw: needs a hardware H.264 encoder and decoder"]
fn round_trip_decodes_to_420f_surfaces() {
    let Some(mut enc) = encoder() else { return };
    let mut dec = VtDecoder::new();
    let delta = enc.encode(frame(0, 60), false);
    // The first frame is an IDR whatever was asked.
    let first = delta.unwrap();
    assert!(first.keyframe);
    let second = enc.encode(frame(1, 180), false).unwrap();
    assert!(!second.keyframe);

    assert!(matches!(dec.decode(&second.data), Err(Error::NeedKeyframe)));
    for (out, luma) in [(&first, 60), (&second, 180)] {
        let GpuFrame::Native(img) = dec.decode(&out.data).unwrap() else {
            panic!("not a native frame")
        };
        assert_eq!(img.buffer.pixel_format(), PIXEL_420F);
        assert_eq!(img.buffer.size(), (BALANCED.width, BALANCED.height));
        assert!(img.buffer.is_io_surface());
        let got = img.buffer.mean_luma().unwrap();
        assert!(got.abs_diff(luma) < 12, "luma {got}, want {luma}");
    }
}

#[test]
#[ignore = "hw: needs a hardware H.264 encoder"]
fn a_bitrate_change_needs_no_idr() {
    let Some(mut enc) = encoder() else { return };
    assert!(enc.encode(frame(0, 100), true).unwrap().keyframe);
    enc.set_bitrate(1_500_000).unwrap();
    for i in 1..6 {
        let out = enc.encode(frame(i, 100 + i as u8 * 10), false).unwrap();
        assert!(!out.keyframe, "frame {i}");
    }
}

#[test]
#[ignore = "hw: needs a hardware H.264 encoder and decoder"]
fn two_temporal_layers_and_the_base_layer_decodes_alone() {
    let Some(mut enc) = encoder() else { return };
    assert_eq!(enc.temporal_layers(), 2);
    let luma = |i: u64| 40 + i as u8 * 15;
    let out: Vec<_> = (0..12)
        .map(|i| enc.encode(frame(i, luma(i)), i == 0).unwrap())
        .collect();
    let layers: Vec<_> = out.iter().map(|f| f.layer).collect();
    assert_eq!(layers, [0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1]);
    // A Viewer on base layer only still decodes every frame it gets.
    let mut dec = VtDecoder::new();
    for f in out.iter().filter(|f| f.layer == 0) {
        let GpuFrame::Native(img) = dec.decode(&f.data).unwrap() else {
            panic!("not a native frame")
        };
        let (got, want) = (img.buffer.mean_luma().unwrap(), luma(f.frame_id));
        assert!(
            got.abs_diff(want) < 12,
            "frame {}: {got}, want {want}",
            f.frame_id
        );
    }
}

#[test]
#[ignore = "hw: needs a hardware H.264 encoder and decoder with LTR"]
fn lost_base_frames_recover_from_an_acked_ltr_without_an_idr() {
    let Some(mut enc) = encoder() else { return };
    if !enc.ltr() {
        eprintln!("skipped: the encoder has no LTR with acks");
        return;
    }
    let luma = |i: u64| 40 + (i % 12) as u8 * 15;
    let mut dec = VtDecoder::new();
    let mut acked = None;
    // Decode in order until the encoder has marked an LTR frame and the
    // "Viewer" acked it.
    let mut i = 0;
    while acked.is_none() || i < 4 {
        assert!(i < 120, "no LTR frame marked in 120 frames");
        let out = enc.encode(frame(i, luma(i)), i == 0).unwrap();
        dec.decode(&out.data).unwrap();
        if out.ltr_mark && acked.is_none() {
            enc.ack_ltr(out.frame_id);
            acked = Some(out.frame_id);
        }
        i += 1;
    }
    // Two frames, base layer included, never reach the decoder.
    for _ in 0..2 {
        let lost = enc.encode(frame(i, luma(i)), false).unwrap();
        assert!(!lost.keyframe);
        i += 1;
    }
    assert!(enc.refresh_ltr(), "an acked LTR frame is there");
    let p = enc.encode(frame(i, luma(i)), false).unwrap();
    assert!(p.refs_ltr && !p.keyframe, "an LTR-P frame, not an IDR");
    let GpuFrame::Native(img) = dec.decode(&p.data).unwrap() else {
        panic!("not a native frame")
    };
    let (got, want) = (img.buffer.mean_luma().unwrap(), luma(i));
    assert!(got.abs_diff(want) < 12, "LTR-P frame: {got}, want {want}");
    // The chain goes on from the LTR-P frame.
    for _ in 0..4 {
        i += 1;
        let out = enc.encode(frame(i, luma(i)), false).unwrap();
        assert!(!out.keyframe);
        let GpuFrame::Native(img) = dec.decode(&out.data).unwrap() else {
            panic!("not a native frame")
        };
        let got = img.buffer.mean_luma().unwrap();
        assert!(got.abs_diff(luma(i)) < 12, "frame {i}: {got}");
    }
}

#[test]
#[ignore = "hw: probes HEVC hardware"]
fn hevc_probe_matches_what_a_session_does() {
    use ruda_codec::Kind;
    use ruda_codec::macos::{hardware_decode_available_for, hardware_encode_available_for};
    let (dec, enc) = (
        hardware_decode_available_for(Kind::Hevc),
        hardware_encode_available_for(Kind::Hevc),
    );
    eprintln!("HEVC hardware: decode {dec}, encode {enc}");
    assert_eq!(enc, VtEncoder::with_kind(BALANCED, Kind::Hevc).is_ok());
}

#[test]
#[ignore = "hw: needs a hardware HEVC encoder and decoder"]
fn hevc_round_trip_decodes_and_keyframes_carry_parameter_sets() {
    use ruda_codec::{Kind, hevc};
    let Ok(mut enc) = VtEncoder::with_kind(BALANCED, Kind::Hevc) else {
        eprintln!("skipped: no hardware HEVC encoder");
        return;
    };
    let mut dec = VtDecoder::with_kind(Kind::Hevc);
    let first = enc.encode(frame(0, 60), false).unwrap();
    assert!(first.keyframe);
    let (params, _) = hevc::split_payload(&first.data).unwrap();
    let params = params.expect("keyframes lead with the parameter sets");
    assert!(!params.vps.is_empty() && !params.sps.is_empty() && !params.pps.is_empty());
    let second = enc.encode(frame(1, 180), false).unwrap();
    assert!(!second.keyframe);
    assert!(matches!(
        VtDecoder::with_kind(Kind::Hevc).decode(&second.data),
        Err(Error::NeedKeyframe)
    ));
    for (out, luma) in [(&first, 60), (&second, 180)] {
        let GpuFrame::Native(img) = dec.decode(&out.data).unwrap() else {
            panic!("not a native frame")
        };
        assert_eq!(img.buffer.size(), (BALANCED.width, BALANCED.height));
        let got = img.buffer.mean_luma().unwrap();
        assert!(got.abs_diff(luma) < 12, "luma {got}, want {luma}");
    }
}

#[test]
#[ignore = "hw: needs a hardware HEVC encoder and decoder"]
fn a_reconfigured_hevc_encoder_gives_hevc_of_the_new_size_that_decodes() {
    use ruda_codec::{Kind, hevc};
    let Ok(mut enc) = VtEncoder::with_kind(BALANCED, Kind::Hevc) else {
        eprintln!("skipped: no hardware HEVC encoder");
        return;
    };
    enc.encode(frame(0, 60), false).unwrap();
    let small = EncodeConfig {
        width: 640,
        height: 360,
        kind: Kind::Hevc,
        max_qp: None,
        ..BALANCED
    };
    enc.reconfigure(small).unwrap();
    let grey = GpuFrame::Native(Frame {
        buffer: PixelBuffer::grey(small.width, small.height, 120).unwrap(),
        frame_id: 1,
        capture_ts_us: 33_333,
    });
    let out = enc.encode(grey, false).unwrap();
    assert!(out.keyframe, "a reconfigure opens with an IDR");
    // HEVC parameter sets lead the payload; H.264's would not parse.
    let (params, _) = hevc::split_payload(&out.data).unwrap();
    assert!(params.is_some());
    let GpuFrame::Native(img) = VtDecoder::with_kind(Kind::Hevc).decode(&out.data).unwrap() else {
        panic!("not a native frame")
    };
    assert_eq!(img.buffer.size(), (small.width, small.height));
    let got = img.buffer.mean_luma().unwrap();
    assert!(got.abs_diff(120) < 12, "luma {got}, want 120");
}
