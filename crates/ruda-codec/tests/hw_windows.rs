//! Real Media Foundation. Run with `cargo test -p ruda-codec --features hw
//! -- --ignored`; each test probes first and skips with a logged reason
//! (CI runners have no GPU, so they skip).
#![cfg(all(feature = "hw", target_os = "windows"))]

use ruda_capture::windows::{Device, Frame};
use ruda_codec::avcc::split_payload;
use ruda_codec::windows::{MfDecoder, MfEncoder};
use ruda_codec::{Decoder, EncodeConfig, Encoder, Error, GpuFrame, Kind};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;

const BALANCED: EncodeConfig = EncodeConfig {
    width: 1280,
    height: 720,
    fps: 30,
    bitrate_bps: 5_000_000,
    kind: Kind::H264,
    max_qp: None,
};

fn frame(frame_id: u64, luma: u8) -> GpuFrame {
    let device = Device::shared().unwrap();
    GpuFrame::Native(Frame {
        texture: device
            .grey((BALANCED.width, BALANCED.height), luma)
            .unwrap(),
        frame_id,
        capture_ts_us: frame_id * 33_333,
        image: None,
    })
}

fn encoder() -> Option<MfEncoder> {
    match MfEncoder::new(BALANCED) {
        Ok(enc) => Some(enc),
        Err(Error::NoHardware) => {
            eprintln!("skipped: no hardware H.264 encoder");
            None
        }
        Err(e) => panic!("encoder: {e}"),
    }
}

fn decoder() -> Option<MfDecoder> {
    match MfDecoder::new() {
        Ok(dec) => Some(dec),
        Err(Error::NoHardware) => {
            eprintln!("skipped: no hardware H.264 decoder");
            None
        }
        Err(e) => panic!("decoder: {e}"),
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
#[ignore = "hw: needs a hardware H.264 or HEVC encoder"]
fn a_long_run_with_no_requests_gives_exactly_one_idr() {
    let device = Device::shared().unwrap();
    eprintln!("GPU: {}", device.adapter);
    for kind in [Kind::H264, Kind::Hevc] {
        let mut enc = match MfEncoder::with_kind(BALANCED, kind) {
            Ok(enc) => enc,
            Err(Error::NoHardware) => {
                eprintln!("skipped: no hardware {kind:?} encoder");
                continue;
            }
            Err(e) => panic!("encoder: {e}"),
        };
        // One minute at 30 fps; only the first frame asks for an IDR.
        let keys: Vec<u64> = (0..1800)
            .filter_map(|i| {
                let out = enc.encode(frame(i, (i % 200) as u8 + 20), i == 0).unwrap();
                out.keyframe.then_some(i)
            })
            .collect();
        eprintln!("{kind:?}: IDRs at {keys:?}");
        assert_eq!(keys, [0], "{kind:?} on {}", device.adapter);
    }
}

#[test]
#[ignore = "hw: needs a hardware H.264 encoder and decoder"]
fn round_trip_decodes_to_nv12_textures_and_a_readback() {
    let Some(mut enc) = encoder() else { return };
    let Some(mut dec) = decoder() else { return };
    // The first frame is an IDR whatever was asked.
    let first = enc.encode(frame(0, 60), false).unwrap();
    assert!(first.keyframe);
    let second = enc.encode(frame(1, 180), false).unwrap();
    assert!(!second.keyframe);

    assert!(matches!(dec.decode(&second.data), Err(Error::NeedKeyframe)));
    for (out, luma) in [(&first, 60), (&second, 180)] {
        let GpuFrame::Native(img) = dec.decode(&out.data).unwrap() else {
            panic!("not a native frame")
        };
        assert_eq!(img.texture.format(), DXGI_FORMAT_NV12);
        assert_eq!(img.texture.size, (BALANCED.width, BALANCED.height));
        let image = img.image.expect("a readback for img()");
        assert_eq!(
            (image.width, image.height),
            (BALANCED.width, BALANCED.height)
        );
        let got = image.mean_luma();
        assert!(got.abs_diff(luma) < 12, "luma {got}, want {luma}");
    }
}

#[test]
#[ignore = "hw: needs a hardware H.264 encoder and decoder"]
fn two_temporal_layers_or_one_and_the_base_layer_decodes_alone() {
    let Some(mut enc) = encoder() else { return };
    let Some(mut dec) = decoder() else { return };
    let luma = |i: u64| 40 + i as u8 * 15;
    let out: Vec<_> = (0..12)
        .map(|i| enc.encode(frame(i, luma(i)), i == 0).unwrap())
        .collect();
    let layers: Vec<_> = out.iter().map(|f| f.layer).collect();
    match enc.temporal_layers() {
        2 => assert_eq!(layers, [0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1]),
        n => {
            eprintln!("this MFT has no temporal layers: {n} layer, deadline drops only");
            assert_eq!(n, 1);
            assert!(layers.iter().all(|l| *l == 0), "{layers:?}");
        }
    }
    // A Viewer on base layer only still decodes every frame it gets.
    for f in out.iter().filter(|f| f.layer == 0) {
        let GpuFrame::Native(img) = dec.decode(&f.data).unwrap() else {
            panic!("not a native frame")
        };
        let got = img.image.expect("a readback").mean_luma();
        let want = luma(f.frame_id);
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
    let Some(mut dec) = decoder() else { return };
    if !enc.ltr() {
        eprintln!("skipped: this MFT has no LTR with acks");
        return;
    }
    let luma = |i: u64| 40 + (i % 12) as u8 * 15;
    let mut acked = None;
    // Decode in order until an LTR frame was marked and acked.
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
        assert!(!enc.encode(frame(i, luma(i)), false).unwrap().keyframe);
        i += 1;
    }
    assert!(enc.refresh_ltr(), "an acked LTR frame is there");
    let p = enc.encode(frame(i, luma(i)), false).unwrap();
    assert!(p.refs_ltr && !p.keyframe, "an LTR-P frame, not an IDR");
    let GpuFrame::Native(img) = dec.decode(&p.data).unwrap() else {
        panic!("not a native frame")
    };
    let got = img.image.expect("a readback").mean_luma();
    assert!(got.abs_diff(luma(i)) < 12, "LTR-P frame: {got}");
    for _ in 0..4 {
        i += 1;
        let out = enc.encode(frame(i, luma(i)), false).unwrap();
        assert!(!out.keyframe);
        let GpuFrame::Native(img) = dec.decode(&out.data).unwrap() else {
            panic!("not a native frame")
        };
        let got = img.image.expect("a readback").mean_luma();
        assert!(got.abs_diff(luma(i)) < 12, "frame {i}: {got}");
    }
}

/// Four frames from VideoToolbox (macOS), grey levels 60, 180, 180, 120,
/// each led by its 4-byte big-endian length.
const VIDEOTOOLBOX: &[u8] = include_bytes!("fixtures/videotoolbox_320x180.h264");

#[test]
#[ignore = "hw: needs a hardware H.264 decoder"]
fn decodes_a_macos_share() {
    let Some(mut dec) = decoder() else { return };
    let mut bytes = VIDEOTOOLBOX;
    for luma in [60u8, 180, 180, 120] {
        let (len, rest) = bytes.split_first_chunk::<4>().unwrap();
        let len = u32::from_be_bytes(*len) as usize;
        let GpuFrame::Native(img) = dec.decode(&rest[..len]).unwrap() else {
            panic!("not a native frame")
        };
        bytes = &rest[len..];
        assert_eq!(img.texture.size, (320, 180));
        let got = img.image.expect("a readback for img()").mean_luma();
        assert!(got.abs_diff(luma) < 12, "luma {got}, want {luma}");
    }
}

#[test]
#[ignore = "hw: probes HEVC hardware"]
fn hevc_probe_reports_what_a_session_can_do() {
    use ruda_codec::Kind;
    use ruda_codec::windows::{hardware_encode_available_for, hevc_decode_probe};
    let probe = hevc_decode_probe();
    eprintln!("HEVC decode: {probe:?}");
    // Eligibility is all of its parts, and the decoder opens exactly then.
    assert_eq!(
        probe.eligible(),
        probe.gpu_profile && probe.mft && probe.mft_on_device
    );
    assert_eq!(MfDecoder::with_kind(Kind::Hevc).is_ok(), probe.eligible());
    let encode = hardware_encode_available_for(Kind::Hevc);
    assert_eq!(MfEncoder::with_kind(BALANCED, Kind::Hevc).is_ok(), encode);
}

#[test]
#[ignore = "hw: needs a hardware HEVC encoder and decoder"]
fn a_reconfigured_hevc_encoder_gives_hevc_of_the_new_size_that_decodes() {
    use ruda_codec::hevc;
    let Ok(mut enc) = MfEncoder::with_kind(BALANCED, Kind::Hevc) else {
        eprintln!("skipped: no hardware HEVC encoder");
        return;
    };
    let Ok(mut dec) = MfDecoder::with_kind(Kind::Hevc) else {
        eprintln!("skipped: no hardware HEVC decoder");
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
        texture: Device::shared().unwrap().grey((640, 360), 120).unwrap(),
        frame_id: 1,
        capture_ts_us: 33_333,
        image: None,
    });
    let out = enc.encode(grey, false).unwrap();
    assert!(out.keyframe, "a reconfigure opens with an IDR");
    let (params, _) = hevc::split_payload(&out.data).unwrap();
    assert!(params.is_some());
    let GpuFrame::Native(img) = dec.decode(&out.data).unwrap() else {
        panic!("not a native frame")
    };
    assert_eq!(img.texture.size, (small.width, small.height));
}
