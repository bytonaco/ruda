use ruda_capture::GpuFrame;
use ruda_codec::fake::{FakeDecoder, FakeEncoder};
use ruda_codec::{Decoder, Encoder, Error};

fn frame(frame_id: u64) -> GpuFrame {
    GpuFrame::Fake {
        frame_id,
        capture_ts_us: frame_id * 1_000,
        picture: frame_id,
    }
}

#[test]
fn decoder_reads_back_what_the_encoder_wrote() {
    let mut enc = FakeEncoder::default();
    let mut dec = FakeDecoder::default();
    let encoded = enc.encode(frame(7), true).unwrap();
    assert_eq!(
        (encoded.frame_id, encoded.capture_ts_us, encoded.keyframe),
        (7, 7_000, true)
    );
    assert_eq!(dec.decode(&encoded.data).unwrap(), frame(7));
}

#[test]
fn two_temporal_layers_restart_at_each_keyframe() {
    let mut enc = FakeEncoder::default();
    let layers: Vec<_> = [true, false, false, false, true, false]
        .into_iter()
        .enumerate()
        .map(|(i, key)| enc.encode(frame(i as u64), key).unwrap().layer)
        .collect();
    assert_eq!(layers, [0, 1, 0, 1, 0, 1]);
}

#[test]
fn decoder_needs_a_keyframe_first() {
    let mut enc = FakeEncoder::default();
    let mut dec = FakeDecoder::default();
    let key = enc.encode(frame(1), true).unwrap();
    let delta = enc.encode(frame(2), false).unwrap();
    assert!(matches!(dec.decode(&delta.data), Err(Error::NeedKeyframe)));
    assert_eq!(dec.decode(&key.data).unwrap(), frame(1));
    assert_eq!(dec.decode(&delta.data).unwrap(), frame(2));
}

#[test]
fn garbage_is_a_decode_error() {
    let mut dec = FakeDecoder::default();
    assert!(matches!(dec.decode(b"nope"), Err(Error::Backend(_))));
}

#[test]
fn a_configured_encoder_sizes_frames_to_its_bitrate() {
    let config = ruda_codec::EncodeConfig {
        width: 1280,
        height: 720,
        fps: 30,
        bitrate_bps: 2_400_000,
        kind: ruda_codec::Kind::H264,
        max_qp: None,
    };
    let mut enc = FakeEncoder::new(config);
    let mut dec = FakeDecoder::default();
    let key = enc.encode(frame(1), true).unwrap();
    // Base frames are 1.2x the mean, enhancement frames 0.8x.
    assert_eq!(key.data.len(), 12_000);
    assert_eq!(dec.decode(&key.data).unwrap(), frame(1));
    enc.set_bitrate(1_200_000).unwrap();
    assert_eq!(enc.encode(frame(2), false).unwrap().data.len(), 4_000);
}

#[test]
fn the_base_layer_carries_sixty_percent_of_the_bitrate() {
    let config = ruda_codec::EncodeConfig {
        width: 1280,
        height: 720,
        fps: 30,
        bitrate_bps: 2_400_000,
        kind: ruda_codec::Kind::H264,
        max_qp: None,
    };
    let mut enc = FakeEncoder::new(config);
    assert_eq!(enc.temporal_layers(), 2);
    let sizes: Vec<_> = (0..30)
        .map(|i| {
            let out = enc.encode(frame(i), i == 0).unwrap();
            (out.layer, out.data.len())
        })
        .collect();
    let base: usize = sizes.iter().filter(|(l, _)| *l == 0).map(|(_, n)| n).sum();
    let all: usize = sizes.iter().map(|(_, n)| n).sum();
    // 2.4 Mbps at 30 fps is 300 kB a second; 60% of it is base layer.
    assert_eq!(all, 300_000);
    assert_eq!(base, 180_000);
}

#[test]
fn encoders_have_no_ltr_unless_they_say_so() {
    let mut enc = FakeEncoder::default();
    assert!(!enc.ltr());
    let key = enc.encode(frame(0), true).unwrap();
    assert!(!key.ltr_mark);
    enc.ack_ltr(0);
    assert!(!enc.refresh_ltr());
}

#[test]
fn ltr_encoder_marks_base_frames_and_recovers_from_an_acked_one() {
    let mut enc = FakeEncoder::default().with_ltr();
    assert!(enc.ltr());
    let out: Vec<_> = (0..10)
        .map(|i| enc.encode(frame(i), i == 0).unwrap())
        .collect();
    let marked: Vec<_> = out
        .iter()
        .filter(|f| f.ltr_mark)
        .map(|f| f.frame_id)
        .collect();
    // The IDR and every eighth frame after it, all on the base layer.
    assert_eq!(marked, [0, 8]);
    assert!(out.iter().filter(|f| f.ltr_mark).all(|f| f.layer == 0));
    // Nothing acked yet: no recovery possible.
    assert!(!enc.refresh_ltr());
    enc.ack_ltr(8);
    assert!(enc.refresh_ltr());
    let p = enc.encode(frame(10), false).unwrap();
    assert!(p.refs_ltr && !p.keyframe);
    assert_eq!(p.layer, 0);
    // Only the frame after the refresh refers to the LTR.
    assert!(!enc.encode(frame(11), false).unwrap().refs_ltr);
}

#[test]
fn a_decoder_refuses_an_ltr_p_frame_whose_ltr_frame_it_never_decoded() {
    let mut enc = FakeEncoder::default().with_ltr();
    let out: Vec<_> = (0..10)
        .map(|i| enc.encode(frame(i), i == 0).unwrap())
        .collect();
    enc.ack_ltr(8);
    assert!(enc.refresh_ltr());
    let p = enc.encode(frame(10), false).unwrap();
    let mut missed = FakeDecoder::default();
    let mut whole = FakeDecoder::default();
    for f in &out {
        if f.frame_id != 8 {
            missed.decode(&f.data).unwrap();
        }
        whole.decode(&f.data).unwrap();
    }
    assert!(missed.decode(&p.data).is_err());
    assert!(whole.decode(&p.data).is_ok());
}

#[test]
fn an_idr_forgets_acked_ltrs() {
    let mut enc = FakeEncoder::default().with_ltr();
    enc.encode(frame(0), true).unwrap();
    enc.ack_ltr(0);
    enc.encode(frame(1), true).unwrap();
    assert!(!enc.refresh_ltr());
}

#[test]
fn a_decoder_refuses_the_other_codecs_bitstream() {
    use ruda_codec::Kind;
    let config = ruda_codec::EncodeConfig {
        width: 1280,
        height: 720,
        fps: 30,
        bitrate_bps: 1_000_000,
        kind: Kind::Hevc,
        max_qp: None,
    };
    let hevc = FakeEncoder::with_kind(config, Kind::Hevc)
        .encode(frame(1), true)
        .unwrap();
    assert!(FakeDecoder::default().decode(&hevc.data).is_err());
    assert_eq!(
        FakeDecoder::with_kind(Kind::Hevc)
            .decode(&hevc.data)
            .unwrap(),
        frame(1)
    );
}

/// Frame `frame_id` showing `picture`, as a kept frame encoded again is.
fn showing(frame_id: u64, picture: u64) -> GpuFrame {
    GpuFrame::Fake {
        frame_id,
        capture_ts_us: frame_id * 1_000,
        picture,
    }
}

fn config() -> ruda_codec::EncodeConfig {
    ruda_codec::EncodeConfig {
        width: 1280,
        height: 720,
        fps: 30,
        bitrate_bps: 2_400_000,
        kind: ruda_codec::Kind::H264,
        max_qp: None,
    }
}

#[test]
fn repeats_of_one_picture_become_tiny_and_an_idr_or_a_new_picture_restarts() {
    use ruda_codec::fake::CONVERGE_AFTER;
    let mut enc = FakeEncoder::new(config());
    let sizes = |enc: &mut FakeEncoder, from: u64, key: bool| -> Vec<usize> {
        (0..=CONVERGE_AFTER)
            .map(|i| {
                enc.encode(showing(from + i, 1), key && i == 0)
                    .unwrap()
                    .data
                    .len()
            })
            .collect()
    };
    let first = sizes(&mut enc, 0, true);
    assert!(
        first[..CONVERGE_AFTER as usize].iter().all(|n| *n >= 4_000),
        "{first:?}"
    );
    assert!(*first.last().unwrap() < 64, "{first:?}");
    // An IDR of the same picture is big again, and so are its repeats.
    let again = sizes(&mut enc, 100, true);
    assert_eq!(again, first);
    // So is a new picture.
    let moved = enc.encode(showing(200, 2), false).unwrap();
    assert!(moved.data.len() >= 4_000);
}

#[test]
fn a_dense_picture_never_converges() {
    let faults = ruda_capture::fake::FakeFaults::new();
    faults.set_dense(true);
    let mut enc = FakeEncoder::with_faults(Some(config()), faults);
    let sizes: Vec<usize> = (0..60)
        .map(|i| enc.encode(showing(i, 1), i == 0).unwrap().data.len())
        .collect();
    assert!(sizes.iter().all(|n| *n >= 4_000), "{sizes:?}");
}
