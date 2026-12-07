use ruda_capture::GpuFrame;
use ruda_codec::fake::{FakeDecoder, FakeEncoder};
use ruda_codec::{Decoder, Encoder, Error};

fn frame(frame_id: u64) -> GpuFrame {
    GpuFrame::Fake {
        frame_id,
        capture_ts_us: frame_id * 1_000,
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
    };
    let mut enc = FakeEncoder::new(config);
    let mut dec = FakeDecoder::default();
    let key = enc.encode(frame(1), true).unwrap();
    assert_eq!(key.data.len(), 10_000);
    assert_eq!(dec.decode(&key.data).unwrap(), frame(1));
    enc.set_bitrate(1_200_000).unwrap();
    assert_eq!(enc.encode(frame(2), false).unwrap().data.len(), 5_000);
}
