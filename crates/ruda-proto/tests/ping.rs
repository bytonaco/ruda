//! Ping/Pong datagrams: golden bytes, round trip, hostile input.

use ruda_proto::{
    Datagram, MAX_DATAGRAM, clock_offset_us, decode_datagram, encode_ping, encode_pong,
};

#[test]
fn ping_golden_bytes() {
    let bytes = encode_ping(0x0102);
    assert_eq!(bytes, [2, 0x02, 0x01, 0, 0, 0, 0, 0, 0]);
    assert_eq!(decode_datagram(&bytes), Some(Datagram::Ping { t0: 0x0102 }));
}

#[test]
fn pong_golden_bytes() {
    let bytes = encode_pong(1, 2, 3);
    let mut want = vec![3];
    for v in [1u64, 2, 3] {
        want.extend(v.to_le_bytes());
    }
    assert_eq!(bytes, want);
    assert_eq!(
        decode_datagram(&bytes),
        Some(Datagram::Pong {
            t0: 1,
            t1: 2,
            t2: 3
        })
    );
}

#[test]
fn bad_datagrams_are_ignored() {
    assert_eq!(decode_datagram(&[]), None);
    assert_eq!(decode_datagram(&[2, 0, 0]), None);
    assert_eq!(decode_datagram(&[3; 24]), None);
    // Audio, Feedback (not ours) or a newer minor.
    assert_eq!(decode_datagram(&[0, 1, 2, 3]), None);
    assert_eq!(decode_datagram(&[99; 9]), None);
}

#[test]
fn trailing_bytes_from_a_newer_minor_are_skipped() {
    let mut bytes = encode_ping(7);
    bytes.extend([9, 9, 9]);
    assert_eq!(decode_datagram(&bytes), Some(Datagram::Ping { t0: 7 }));
}

#[test]
fn both_fit_in_one_datagram() {
    assert!(encode_pong(u64::MAX, u64::MAX, u64::MAX).len() <= MAX_DATAGRAM);
}

#[test]
fn offset_of_a_remote_clock_that_runs_ahead() {
    // Remote clock = local + 1000 us; one-way delay 50 us each way;
    // the remote holds the ping for 10 us.
    let (t0, t3) = (100, 100 + 50 + 10 + 50);
    let (t1, t2) = (t0 + 50 + 1000, t0 + 50 + 10 + 1000);
    assert_eq!(clock_offset_us(t0, t1, t2, t3), 1000);
}

#[test]
fn offset_can_be_negative() {
    let (t0, t1, t2, t3) = (5_000, 4_100, 4_100, 5_200);
    assert_eq!(clock_offset_us(t0, t1, t2, t3), -1000);
}
