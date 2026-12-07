//! The `Feedback` datagram: golden bytes, tolerance and hostile input.

use proptest::prelude::*;
use ruda_proto::{
    DATAGRAM_AUDIO, DATAGRAM_FEEDBACK, DATAGRAM_PING, DATAGRAM_PONG, Feedback, FrameReport,
    MAX_DATAGRAM, MAX_FEEDBACK_FRAMES, MediaError, ShareId, decode_feedback, encode_feedback,
};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn feedback() -> Feedback {
    Feedback {
        share_id: ShareId(0x11),
        generation: 3,
        seq: 7,
        stalls: 1,
        frames: vec![FrameReport {
            frame_id: 0x0102_0304_0506_0708,
            bytes: 1000,
            first_recv_us: 2_000_000,
            last_recv_us: 2_000_250,
        }],
    }
}

const FEEDBACK: &str = concat!(
    "01",               // type
    "13",               // header_len
    "1100000000000000", // share_id
    "03000000",         // generation
    "07000000",         // seq
    "0100",             // stalls
    "01",               // count
    "1c",               // entry_len
    "0807060504030201", // frame_id
    "e8030000",         // bytes
    "80841e0000000000", // first_recv_us
    "7a851e0000000000", // last_recv_us
);

#[test]
fn feedback_golden_bytes() {
    assert_eq!(encode_feedback(&feedback()), unhex(FEEDBACK));
    assert_eq!(decode_feedback(&unhex(FEEDBACK)), Ok(feedback()));
}

#[test]
fn datagram_types_are_frozen() {
    assert_eq!(
        [
            DATAGRAM_AUDIO,
            DATAGRAM_FEEDBACK,
            DATAGRAM_PING,
            DATAGRAM_PONG
        ],
        [0, 1, 2, 3]
    );
}

#[test]
fn appended_header_and_entry_fields_are_skipped() {
    let mut bytes = unhex(FEEDBACK);
    // A newer minor appends 2 bytes to the header and 1 to each entry.
    bytes[1] += 2;
    bytes.splice(20..20, [0xaa, 0xbb]);
    bytes[23] += 1;
    bytes.push(0xcc);
    assert_eq!(decode_feedback(&bytes), Ok(feedback()));
}

#[test]
fn short_lengths_and_truncation_are_refused() {
    let bytes = unhex(FEEDBACK);
    assert_eq!(
        decode_feedback(&bytes[..bytes.len() - 1]),
        Err(MediaError::Truncated)
    );
    let mut short_header = bytes.clone();
    short_header[1] = 18;
    assert_eq!(decode_feedback(&short_header), Err(MediaError::Malformed));
    let mut short_entry = bytes.clone();
    short_entry[21] = 27;
    assert_eq!(decode_feedback(&short_entry), Err(MediaError::Malformed));
    let mut other = bytes;
    other[0] = DATAGRAM_AUDIO;
    assert_eq!(decode_feedback(&other), Err(MediaError::NotFeedback));
}

#[test]
fn a_full_report_fits_one_datagram_and_keeps_the_newest_frames() {
    let mut fb = feedback();
    fb.frames = (0..100)
        .map(|i| FrameReport {
            frame_id: i,
            bytes: 1,
            first_recv_us: i,
            last_recv_us: i,
        })
        .collect();
    let bytes = encode_feedback(&fb);
    assert!(bytes.len() <= MAX_DATAGRAM);
    let back = decode_feedback(&bytes).unwrap();
    assert_eq!(back.frames.len(), MAX_FEEDBACK_FRAMES);
    assert_eq!(back.frames.last().unwrap().frame_id, 99);
}

proptest! {
    #[test]
    fn feedback_decoder_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
        let _ = decode_feedback(&bytes);
    }

    #[test]
    fn feedback_round_trips(
        share in any::<u64>(), generation in any::<u32>(), seq in any::<u32>(),
        stalls in any::<u16>(),
        frames in proptest::collection::vec(
            (any::<u64>(), any::<u32>(), any::<u64>(), any::<u64>()), 0..=MAX_FEEDBACK_FRAMES),
    ) {
        let fb = Feedback {
            share_id: ShareId(share),
            generation,
            seq,
            stalls,
            frames: frames
                .into_iter()
                .map(|(frame_id, bytes, first_recv_us, last_recv_us)| FrameReport {
                    frame_id, bytes, first_recv_us, last_recv_us,
                })
                .collect(),
        };
        prop_assert_eq!(decode_feedback(&encode_feedback(&fb)), Ok(fb));
    }
}
