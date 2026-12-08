//! The audio datagram: golden bytes, tolerance and hostile input.

use proptest::prelude::*;
use ruda_proto::{
    AudioPacket, DATAGRAM_AUDIO, MAX_AUDIO_PACKET, MAX_DATAGRAM, MediaError, ShareId, decode_audio,
    encode_audio,
};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn packet() -> AudioPacket {
    AudioPacket {
        share_id: ShareId(0x11),
        generation: 3,
        seq: 7,
        capture_ts_us: 2_000_000,
        opus: vec![0xde, 0xad, 0xbe, 0xef],
    }
}

const AUDIO: &str = concat!(
    "00",               // type
    "19",               // header_len
    "1100000000000000", // share_id
    "03000000",         // generation
    "07000000",         // seq
    "80841e0000000000", // capture_ts_us
    "deadbeef",         // one Opus packet
);

#[test]
fn audio_golden_bytes() {
    assert_eq!(encode_audio(&packet()), unhex(AUDIO));
    assert_eq!(decode_audio(&unhex(AUDIO)), Ok(packet()));
}

#[test]
fn appended_header_fields_are_skipped() {
    let mut bytes = unhex(AUDIO);
    // A newer minor appends 2 bytes to the header.
    bytes[1] += 2;
    bytes.splice(26..26, [0xaa, 0xbb]);
    assert_eq!(decode_audio(&bytes), Ok(packet()));
}

#[test]
fn other_datagrams_and_short_ones_are_refused() {
    assert_eq!(decode_audio(&[]), Err(MediaError::Truncated));
    assert_eq!(decode_audio(&[1, 25]), Err(MediaError::NotAudio));
    assert_eq!(decode_audio(&[DATAGRAM_AUDIO]), Err(MediaError::Truncated));
    assert_eq!(
        decode_audio(&unhex(AUDIO)[..20]),
        Err(MediaError::Truncated)
    );
    let mut short_header = unhex(AUDIO);
    short_header[1] = 5;
    assert_eq!(decode_audio(&short_header), Err(MediaError::Malformed));
}

#[test]
fn an_oversized_packet_still_fits_one_datagram() {
    let mut p = packet();
    p.opus = vec![0; 5000];
    let bytes = encode_audio(&p);
    assert_eq!(bytes.len(), MAX_DATAGRAM);
    assert_eq!(decode_audio(&bytes).unwrap().opus.len(), MAX_AUDIO_PACKET);
}

proptest! {
    #[test]
    fn round_trips(
        share in any::<u64>(),
        generation in any::<u32>(),
        seq in any::<u32>(),
        ts in any::<u64>(),
        opus in proptest::collection::vec(any::<u8>(), 0..=MAX_AUDIO_PACKET),
    ) {
        let p = AudioPacket {
            share_id: ShareId(share),
            generation,
            seq,
            capture_ts_us: ts,
            opus,
        };
        prop_assert_eq!(decode_audio(&encode_audio(&p)), Ok(p));
    }

    #[test]
    fn hostile_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        let _ = decode_audio(&bytes);
    }
}
