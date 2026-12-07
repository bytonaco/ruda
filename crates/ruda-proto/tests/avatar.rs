use proptest::prelude::*;
use ruda_proto::{
    AVATAR_SIZE, AvatarError, MAX_AVATAR, MAX_AVATAR_JPEG, STREAM_AVATAR, decode_avatar_stream,
    encode_avatar_stream,
};

/// SOI, an APP0 segment, a frame header, then filler: enough for the checks.
fn jpeg(marker: u8, precision: u8, w: u16, h: u16, comps: u8) -> Vec<u8> {
    let mut b = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x4A, 0x46];
    b.extend([0xFF, marker, 0x00, 0x0B, precision]);
    b.extend(h.to_be_bytes());
    b.extend(w.to_be_bytes());
    b.push(comps);
    b.extend([0; 12]);
    b
}

#[test]
fn a_256_baseline_jpeg_round_trips() {
    let j = jpeg(0xC0, 8, AVATAR_SIZE, AVATAR_SIZE, 3);
    let stream = encode_avatar_stream(&j).unwrap();
    assert_eq!(stream[0], STREAM_AVATAR as u8);
    assert_eq!(decode_avatar_stream(&stream), Ok(j.as_slice()));
}

#[test]
fn smaller_and_grey_are_fine() {
    assert!(encode_avatar_stream(&jpeg(0xC0, 8, 64, 32, 1)).is_ok());
}

#[test]
fn oversize_dimensions_are_refused() {
    assert_eq!(
        encode_avatar_stream(&jpeg(0xC0, 8, 257, 256, 3)),
        Err(AvatarError::Dimensions)
    );
    assert_eq!(
        encode_avatar_stream(&jpeg(0xC0, 8, 0, 256, 3)),
        Err(AvatarError::Dimensions)
    );
    assert_eq!(
        encode_avatar_stream(&jpeg(0xC0, 8, 65535, 65535, 3)),
        Err(AvatarError::Dimensions)
    );
}

#[test]
fn progressive_deep_or_odd_component_jpegs_are_refused() {
    assert_eq!(
        encode_avatar_stream(&jpeg(0xC2, 8, 256, 256, 3)),
        Err(AvatarError::NotJpeg)
    );
    assert_eq!(
        encode_avatar_stream(&jpeg(0xC0, 12, 256, 256, 3)),
        Err(AvatarError::NotJpeg)
    );
    assert_eq!(
        encode_avatar_stream(&jpeg(0xC0, 8, 256, 256, 4)),
        Err(AvatarError::NotJpeg)
    );
}

#[test]
fn bytes_over_the_limit_are_refused() {
    let mut j = jpeg(0xC0, 8, 256, 256, 3);
    j.resize(MAX_AVATAR_JPEG + 1, 0);
    assert_eq!(encode_avatar_stream(&j), Err(AvatarError::TooBig));
    let mut ok = jpeg(0xC0, 8, 256, 256, 3);
    ok.resize(MAX_AVATAR_JPEG, 0);
    assert_eq!(encode_avatar_stream(&ok).unwrap().len(), MAX_AVATAR);
}

#[test]
fn other_stream_types_and_non_jpeg_are_refused() {
    assert_eq!(
        decode_avatar_stream(&[0, 1, 2]),
        Err(AvatarError::NotAvatar)
    );
    assert_eq!(decode_avatar_stream(&[]), Err(AvatarError::NotAvatar));
    assert_eq!(
        decode_avatar_stream(&[1, 1, 2, 3]),
        Err(AvatarError::NotJpeg)
    );
    assert_eq!(decode_avatar_stream(&[1]), Err(AvatarError::NotJpeg));
}

proptest! {
    #[test]
    fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
        let _ = decode_avatar_stream(&bytes);
        let mut with_head = vec![1u8, 0xFF, 0xD8];
        with_head.extend(bytes);
        let _ = decode_avatar_stream(&with_head);
    }
}
