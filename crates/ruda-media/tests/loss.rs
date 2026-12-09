use ruda_media::{KEYFRAME_MERGE, LossRecovery, Recovery, STALL_IDR_AFTER, StallRecovery};
use ruda_proto::{FrameFlags, KeyframeReason, ShareId, VideoFrameHeader};
use std::time::Duration;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

const NONE: FrameFlags = FrameFlags(0);

/// A frame of the usual two-layer pattern: odd ids are enhancement.
fn frame(id: u64, seq: u8, flags: FrameFlags) -> VideoFrameHeader {
    VideoFrameHeader {
        share_id: ShareId(1),
        generation: 0,
        frame_id: id,
        layer: u8::from(id % 2 == 1 && !flags.contains(FrameFlags::REFS_LTR)),
        flags: flags.with_base_seq(seq),
        capture_ts_us: id * 33_000,
        send_ts_us: id * 33_000,
    }
}

/// An IDR the encoder keeps as an LTR frame.
fn key(id: u64) -> VideoFrameHeader {
    frame(
        id,
        0,
        FrameFlags(FrameFlags::KEYFRAME.0 | FrameFlags::LTR_MARK.0),
    )
}

/// Feeds one frame, decoding it when allowed: (decoded, request, ack).
fn feed(
    r: &mut LossRecovery,
    now: Duration,
    h: VideoFrameHeader,
) -> (bool, Option<Recovery>, Option<u64>) {
    let v = r.frame(now, &h);
    let ack = if v.decode { r.decoded(&h) } else { None };
    (v.decode, v.request, ack)
}

#[test]
fn in_order_frames_decode_without_requests_and_ltrs_are_acked() {
    let mut r = LossRecovery::new();
    assert_eq!(feed(&mut r, ms(0), key(0)), (true, None, Some(0)));
    assert_eq!(feed(&mut r, ms(33), frame(1, 0, NONE)), (true, None, None));
    assert_eq!(feed(&mut r, ms(66), frame(2, 1, NONE)), (true, None, None));
    assert_eq!(feed(&mut r, ms(99), frame(3, 1, NONE)), (true, None, None));
    assert_eq!(
        feed(&mut r, ms(132), frame(4, 2, FrameFlags::LTR_MARK)),
        (true, None, Some(4))
    );
}

#[test]
fn lost_base_frame_with_an_acked_ltr_asks_for_ltr_recovery() {
    let mut r = LossRecovery::new();
    feed(&mut r, ms(0), key(0));
    feed(&mut r, ms(33), frame(1, 0, NONE));
    // Base frame 2 (seq 1) is lost; its enhancement 3 can't decode, but
    // enhancement frames never ask for anything.
    assert_eq!(feed(&mut r, ms(99), frame(3, 1, NONE)), (false, None, None));
    // Base frame 4 shows the gap.
    assert_eq!(
        feed(&mut r, ms(132), frame(4, 2, NONE)),
        (
            false,
            Some(Recovery::Ltr {
                last_good_frame_id: 1
            }),
            None
        )
    );
    // Later frames wait for the LTR-P frame without asking again.
    assert_eq!(
        feed(&mut r, ms(198), frame(6, 3, NONE)),
        (false, None, None)
    );
    assert_eq!(
        feed(&mut r, ms(231), frame(7, 4, FrameFlags::REFS_LTR)),
        (true, None, None)
    );
    // The chain goes on from the LTR-P frame.
    assert_eq!(feed(&mut r, ms(264), frame(9, 4, NONE)), (true, None, None));
    assert_eq!(
        feed(&mut r, ms(297), frame(10, 5, NONE)),
        (true, None, None)
    );
}

#[test]
fn lost_base_frame_without_ltr_asks_for_a_loss_idr() {
    let mut r = LossRecovery::new();
    feed(&mut r, ms(0), frame(0, 0, FrameFlags::KEYFRAME));
    assert_eq!(
        feed(&mut r, ms(66), frame(4, 2, NONE)),
        (false, Some(Recovery::Keyframe(KeyframeReason::Loss)), None)
    );
    // Asked again no sooner than the merge window.
    assert_eq!(feed(&mut r, ms(400), frame(6, 3, NONE)).1, None);
    assert_eq!(
        feed(&mut r, ms(66) + KEYFRAME_MERGE, frame(8, 4, NONE)).1,
        Some(Recovery::Keyframe(KeyframeReason::Loss))
    );
    assert_eq!(
        feed(&mut r, ms(700), frame(10, 0, FrameFlags::KEYFRAME)),
        (true, None, None)
    );
}

#[test]
fn unanswered_ltr_recovery_falls_back_to_an_idr() {
    let mut r = LossRecovery::new();
    feed(&mut r, ms(0), key(0));
    assert!(matches!(
        feed(&mut r, ms(66), frame(4, 2, NONE)).1,
        Some(Recovery::Ltr { .. })
    ));
    assert_eq!(
        feed(&mut r, ms(66) + KEYFRAME_MERGE, frame(20, 9, NONE)).1,
        Some(Recovery::Keyframe(KeyframeReason::Loss))
    );
}

#[test]
fn enhancement_loss_needs_no_recovery() {
    let mut r = LossRecovery::new();
    feed(&mut r, ms(0), key(0));
    // Only base frames arrive, as for a Weak Viewer or after enhancement
    // loss: frame ids jump, nothing is asked.
    for (i, id) in [2u64, 4, 6, 8].into_iter().enumerate() {
        let out = feed(&mut r, ms(id * 33), frame(id, i as u8 + 1, NONE));
        assert_eq!(out, (true, None, None), "frame {id}");
    }
}

#[test]
fn base_sequence_wraps_at_sixteen() {
    let mut r = LossRecovery::new();
    feed(&mut r, ms(0), frame(0, 0, FrameFlags::KEYFRAME));
    for n in 1..40u64 {
        let out = feed(&mut r, ms(n * 66), frame(n * 2, (n % 16) as u8, NONE));
        assert_eq!(out, (true, None, None), "base frame {n}");
    }
}

#[test]
fn stall_asks_for_one_idr_after_a_second_without_a_decodable_frame() {
    assert_eq!(STALL_IDR_AFTER, Duration::from_secs(1));
    let mut s = StallRecovery::new();
    assert!(!s.poll(ms(5_000)), "not expecting frames");
    s.expect(ms(0), true);
    s.decoded(ms(100));
    assert!(!s.poll(ms(100) + STALL_IDR_AFTER - ms(1)));
    assert!(s.poll(ms(100) + STALL_IDR_AFTER));
    // One request per stall.
    assert!(!s.poll(ms(5_000)));
    s.decoded(ms(5_000));
    assert!(s.poll(ms(5_000) + STALL_IDR_AFTER));
}

#[test]
fn no_stall_idr_while_frames_are_not_expected() {
    let mut s = StallRecovery::new();
    s.expect(ms(0), true);
    s.expect(ms(500), false);
    assert!(!s.poll(ms(3_000)));
    // Expecting again starts a fresh second.
    s.expect(ms(3_000), true);
    assert!(!s.poll(ms(3_999)));
    assert!(s.poll(ms(4_000)));
}

#[test]
fn a_base_frame_overtaken_by_an_idr_is_dropped_without_breaking_the_chain() {
    let mut r = LossRecovery::new();
    feed(&mut r, ms(0), key(0));
    feed(&mut r, ms(66), frame(2, 1, NONE));
    // The IDR goes out ahead of the base frame queued before it.
    assert_eq!(feed(&mut r, ms(132), key(6)), (true, None, Some(6)));
    assert_eq!(
        feed(&mut r, ms(140), frame(4, 2, NONE)),
        (false, None, None)
    );
    // Frames after the IDR still decode: nothing was lost.
    assert_eq!(feed(&mut r, ms(198), frame(8, 1, NONE)), (true, None, None));
    assert_eq!(feed(&mut r, ms(231), frame(9, 1, NONE)), (true, None, None));
}
