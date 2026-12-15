use ruda_proto::{
    CLOSE_AFTER_BREACHES, CloseCode, FORGIVE_BREACH_AFTER, MAX_AVATAR, MAX_DATAGRAM,
    MAX_INCOMING_UNI_STREAMS, MAX_VIDEO_FRAME, RecvLimits, STREAM_AVATAR, STREAM_VIDEO_FRAME,
    Verdict, varint,
};

fn stream(kind: u64, total: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    varint::write(kind, &mut bytes);
    bytes.resize(total, 0);
    bytes
}

#[test]
fn the_documented_limits() {
    assert_eq!(MAX_AVATAR, 64 * 1024);
    assert_eq!(MAX_VIDEO_FRAME, 4 * 1024 * 1024);
    assert_eq!(MAX_INCOMING_UNI_STREAMS, 32);
    assert_eq!(MAX_DATAGRAM, 1200);
}

#[test]
fn video_frame_up_to_the_cap_is_accepted_and_one_byte_over_dropped() {
    let mut l = RecvLimits::default();
    assert_eq!(
        l.check_stream(&stream(STREAM_VIDEO_FRAME, MAX_VIDEO_FRAME)),
        Verdict::Accept
    );
    assert_eq!(
        l.check_stream(&stream(STREAM_VIDEO_FRAME, MAX_VIDEO_FRAME + 1)),
        Verdict::Drop
    );
}

#[test]
fn avatar_cap_is_64_kib() {
    let mut l = RecvLimits::default();
    assert_eq!(
        l.check_stream(&stream(STREAM_AVATAR, MAX_AVATAR)),
        Verdict::Accept
    );
    assert_eq!(
        l.check_stream(&stream(STREAM_AVATAR, MAX_AVATAR + 1)),
        Verdict::Drop
    );
}

#[test]
fn unknown_stream_types_pass_for_the_reader_to_ignore() {
    let mut l = RecvLimits::default();
    assert_eq!(l.check_stream(&stream(99, 100)), Verdict::Accept);
    assert_eq!(
        l.check_stream(&stream(99, MAX_VIDEO_FRAME + 1)),
        Verdict::Drop
    );
}

#[test]
fn a_stream_with_no_type_is_dropped() {
    assert_eq!(RecvLimits::default().check_stream(&[]), Verdict::Drop);
}

#[test]
fn datagram_cap_is_1200_bytes() {
    let mut l = RecvLimits::default();
    assert_eq!(l.check_datagram(MAX_DATAGRAM), Verdict::Accept);
    assert_eq!(l.check_datagram(MAX_DATAGRAM + 1), Verdict::Drop);
}

#[test]
fn the_33rd_concurrent_stream_is_dropped_until_one_finishes() {
    let mut l = RecvLimits::default();
    for _ in 0..MAX_INCOMING_UNI_STREAMS {
        assert_eq!(l.stream_opened(), Verdict::Accept);
    }
    assert_eq!(l.stream_opened(), Verdict::Drop);
    l.stream_finished();
    assert_eq!(l.stream_opened(), Verdict::Accept);
}

#[test]
fn repeated_breaches_close_with_internal_error() {
    let mut l = RecvLimits::default();
    let too_big = MAX_DATAGRAM + 1;
    for _ in 1..CLOSE_AFTER_BREACHES {
        assert_eq!(l.check_datagram(too_big), Verdict::Drop);
    }
    assert_eq!(
        l.check_datagram(too_big),
        Verdict::Close(CloseCode::InternalError)
    );
}

#[test]
fn breaches_of_every_kind_add_up() {
    let mut l = RecvLimits::default();
    for _ in 0..MAX_INCOMING_UNI_STREAMS {
        l.stream_opened();
    }
    let mut last = Verdict::Accept;
    for _ in 0..CLOSE_AFTER_BREACHES {
        last = l.stream_opened();
    }
    assert_eq!(last, Verdict::Close(CloseCode::InternalError));
}

#[test]
fn good_traffic_never_closes() {
    let mut l = RecvLimits::default();
    for _ in 0..1000 {
        assert_eq!(l.check_datagram(100), Verdict::Accept);
        assert_eq!(l.stream_opened(), Verdict::Accept);
        l.stream_finished();
    }
}

#[test]
fn good_traffic_forgives_breaches_so_a_long_share_is_not_closed() {
    let mut l = RecvLimits::default();
    let too_big = MAX_DATAGRAM + 1;
    // One breach short of a close, then enough good traffic to forgive
    // each, over and over: a connection that breaches now and then lives.
    for _ in 0..CLOSE_AFTER_BREACHES * 4 {
        assert_eq!(l.check_datagram(too_big), Verdict::Drop);
        for _ in 0..FORGIVE_BREACH_AFTER {
            assert_eq!(l.check_datagram(100), Verdict::Accept);
        }
    }
}

#[test]
fn breaches_in_a_row_still_close_whatever_came_before() {
    let mut l = RecvLimits::default();
    for _ in 0..10_000 {
        l.check_datagram(100);
    }
    let too_big = MAX_DATAGRAM + 1;
    for _ in 1..CLOSE_AFTER_BREACHES {
        assert_eq!(l.check_datagram(too_big), Verdict::Drop);
    }
    assert_eq!(
        l.check_datagram(too_big),
        Verdict::Close(CloseCode::InternalError)
    );
}
