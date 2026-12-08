use ruda_proto::{
    Codec, ControlMessage, FrameDecoder, FrameFlags, KeyframeReason, MediaError, PauseReason,
    Preset, ShareId, ShareState, ShareStatus, VideoFrameHeader, decode_video_frame, encode_frame,
    encode_video_frame,
};

fn share_state(state: ShareStatus) -> ShareState {
    ShareState {
        share_id: ShareId(0x0102_0304_0506_0708),
        generation: 2,
        state,
        codec: Codec::H264,
        preset: Preset::Balanced,
        width: 2560,
        height: 1440,
        fps: 30,
        has_audio: true,
    }
}

#[test]
fn share_messages_round_trip_through_frames() {
    let share_id = ShareId(9);
    let msgs = vec![
        ControlMessage::ShareState(share_state(ShareStatus::Live)),
        ControlMessage::ShareState(share_state(ShareStatus::Paused(PauseReason::SourceClosed))),
        ControlMessage::ShareState(share_state(ShareStatus::Minimised)),
        ControlMessage::ShareState(share_state(ShareStatus::Ended)),
        ControlMessage::Subscribe { share_id },
        ControlMessage::Unsubscribe { share_id },
        ControlMessage::KeyframeRequest {
            share_id,
            reason: KeyframeReason::Subscribe,
        },
        ControlMessage::KeyframeRequest {
            share_id,
            reason: KeyframeReason::DecoderReset,
        },
    ];
    let mut decoder = FrameDecoder::default();
    for msg in &msgs {
        decoder.push(&encode_frame(msg));
    }
    let decoded: Vec<_> = std::iter::from_fn(|| decoder.next_message().unwrap()).collect();
    assert_eq!(decoded, msgs);
}

#[test]
fn subscribe_golden_bytes() {
    // Wire freeze: changing an index or field order breaks this vector.
    let bytes = encode_frame(&ControlMessage::Subscribe {
        share_id: ShareId(7),
    });
    assert_eq!(bytes, [0x04, 0x82, 0x05, 0x81, 0x07]);
}

fn header() -> VideoFrameHeader {
    VideoFrameHeader {
        share_id: ShareId(0x11),
        generation: 3,
        frame_id: 0x0102,
        layer: 1,
        flags: FrameFlags::KEYFRAME,
        capture_ts_us: 1_000,
        send_ts_us: 1_500,
    }
}

#[test]
fn video_frame_golden_bytes() {
    let bytes = encode_video_frame(&header(), b"xy");
    let expected: Vec<u8> = [
        &[0x00][..],                     // uni stream type varint: VideoFrame
        &[40, 0],                        // header_len u16
        &[0x11, 0, 0, 0, 0, 0, 0, 0],    // share_id u64
        &[3, 0, 0, 0],                   // generation u32
        &[0x02, 0x01, 0, 0, 0, 0, 0, 0], // frame_id u64
        &[1],                            // layer
        &[0x01],                         // flags: keyframe
        &[0xe8, 0x03, 0, 0, 0, 0, 0, 0], // capture_ts_us
        &[0xdc, 0x05, 0, 0, 0, 0, 0, 0], // send_ts_us
        b"xy",
    ]
    .concat();
    assert_eq!(bytes, expected);
    assert_eq!(decode_video_frame(&bytes), Ok((header(), &b"xy"[..])));
}

#[test]
fn longer_header_from_newer_minor_is_skipped() {
    let mut bytes = encode_video_frame(&header(), b"p");
    // Append two unknown header bytes before the payload.
    bytes[1] = 42;
    bytes.splice(41..41, [0xaa, 0xbb]);
    assert_eq!(decode_video_frame(&bytes), Ok((header(), &b"p"[..])));
}

#[test]
fn bad_video_frames_are_rejected() {
    let bytes = encode_video_frame(&header(), b"p");
    assert_eq!(decode_video_frame(&bytes[..20]), Err(MediaError::Truncated));
    let mut short = bytes.clone();
    short[1] = 39;
    assert_eq!(decode_video_frame(&short), Err(MediaError::Malformed));
    let mut other = bytes;
    other[0] = 0x01;
    assert_eq!(decode_video_frame(&other), Err(MediaError::NotVideo));
}

#[test]
fn base_seq_rides_in_the_high_flag_bits() {
    let flags = FrameFlags::REFS_LTR.with_base_seq(11);
    assert_eq!(flags.0, 0b1011_0100);
    assert_eq!(flags.base_seq(), 11);
    assert!(flags.contains(FrameFlags::REFS_LTR));
    // Only four bits: the sequence wraps at 16.
    assert_eq!(FrameFlags::KEYFRAME.with_base_seq(17).base_seq(), 1);
    let h = VideoFrameHeader {
        flags: FrameFlags::LTR_MARK.with_base_seq(3),
        ..header()
    };
    assert!(h.is_ltr_mark() && !h.refs_ltr() && !h.is_keyframe());
    assert_eq!(h.base_seq(), 3);
}
