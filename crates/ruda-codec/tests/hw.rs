//! Real VideoToolbox. Run with `cargo test -p ruda-codec --features hw --
//! --ignored`; each test probes first and skips with a logged reason.
#![cfg(all(feature = "hw", target_os = "macos"))]

use ruda_capture::macos::{Frame, PIXEL_420F, PixelBuffer};
use ruda_codec::avcc::split_payload;
use ruda_codec::macos::{VtDecoder, VtEncoder};
use ruda_codec::{Decoder, EncodeConfig, Encoder, Error, GpuFrame};

const BALANCED: EncodeConfig = EncodeConfig {
    width: 1280,
    height: 720,
    fps: 30,
    bitrate_bps: 5_000_000,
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
