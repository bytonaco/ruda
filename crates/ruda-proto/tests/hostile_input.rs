//! Malformed input never panics a decoder or grows a buffer without bound.
//! The `cargo-fuzz` targets in `fuzz/` explore the same space far deeper.

use proptest::prelude::*;
use ruda_proto::{
    FrameDecoder, Invite, MAX_CONTROL_MESSAGE, RecvLimits, decode_video_frame, varint,
};

proptest! {
    #[test]
    fn control_decoder_never_panics(chunks in proptest::collection::vec(
        proptest::collection::vec(any::<u8>(), 0..64), 0..16)) {
        let mut d = FrameDecoder::default();
        for c in chunks {
            d.push(&c);
            while let Ok(Some(_)) = d.next_message() {}
        }
    }

    #[test]
    fn video_decoder_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
        let _ = decode_video_frame(&bytes);
    }

    #[test]
    fn invite_parser_never_panics(text in "\\PC{0,200}") {
        let _ = Invite::parse(&text);
    }

    #[test]
    fn varint_reader_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..16)) {
        let _ = varint::read(&bytes);
    }

    #[test]
    fn stream_check_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..128)) {
        let _ = RecvLimits::default().check_stream(&bytes);
    }
}

#[test]
fn oversize_length_prefix_is_refused_before_the_body_arrives() {
    let mut d = FrameDecoder::default();
    let mut prefix = Vec::new();
    varint::write(u64::MAX, &mut prefix);
    d.push(&prefix);
    assert!(d.next_message().is_err());
    let mut d = FrameDecoder::default();
    prefix.clear();
    varint::write(MAX_CONTROL_MESSAGE as u64 + 1, &mut prefix);
    d.push(&prefix);
    assert!(d.next_message().is_err());
}
