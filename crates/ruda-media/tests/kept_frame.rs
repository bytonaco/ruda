//! The kept frame: a still Share answers IDR and recovery requests by
//! encoding its last captured frame again.

use ruda_capture::GpuFrame;
use ruda_capture::fake::FakeCapture;
use ruda_codec::fake::FakeEncoder;
use ruda_codec::{EncodedFrame, Encoder, Error as CodecError};
use ruda_media::{Share, SourceStatus, ViewerSlot};
use ruda_proto::{EndpointId, Preset, ShareId};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const MS: Duration = Duration::from_millis(1);
const SHARE: ShareId = ShareId(7);

fn viewer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn share() -> Share<FakeCapture, FakeEncoder> {
    Share::new(
        SHARE,
        Preset::Balanced,
        FakeCapture::new(30),
        FakeEncoder::default(),
    )
}

/// Steps the Share every 5 ms over `from..to` ms, collecting what `slot`
/// got.
fn run(
    s: &mut Share<FakeCapture, FakeEncoder>,
    slot: &ViewerSlot,
    from: u32,
    to: u32,
) -> Vec<(u32, Arc<EncodedFrame>)> {
    let mut got = Vec::new();
    for t in (from..to).step_by(5) {
        s.step(MS * t).unwrap();
        if let Some(f) = slot.take(MS * t) {
            got.push((t, f));
        }
    }
    got
}

/// A Share that captured for 200 ms and then went still.
fn still_share() -> (Share<FakeCapture, FakeEncoder>, ViewerSlot) {
    let mut s = share();
    let first = s.handle().add_viewer(viewer(1));
    run(&mut s, &first, 0, 200);
    s.capture_mut().set_still(true);
    run(&mut s, &first, 200, 1000);
    (s, first)
}

#[test]
fn a_new_viewer_of_a_still_share_gets_an_idr_from_the_kept_frame() {
    let (mut s, _) = still_share();
    let idrs = s.handle().keyframes();
    let refines = s.handle().refines();
    let late = s.handle().add_viewer(viewer(2));
    let got = run(&mut s, &late, 1000, 1100);
    // The IDR's refinement follows it.
    let refined = s.handle().refines() - refines;
    assert_eq!(got.len() as u64, 1 + refined, "one repeat, then refinement");
    assert_eq!(s.handle().repeats(), 1);
    let (t, frame) = &got[0];
    assert_eq!(*t, 1000, "at once");
    assert!(frame.keyframe);
    assert_eq!(s.handle().keyframes(), idrs + 1);
}

fn keyframe_times(got: &[(u32, Arc<EncodedFrame>)]) -> Vec<u32> {
    got.iter()
        .filter(|(_, f)| f.keyframe)
        .map(|(t, _)| *t)
        .collect()
}

#[test]
fn keyframe_requests_on_a_still_share_are_answered_and_merged() {
    let (mut s, first) = still_share();
    let h = s.handle();
    let refines = h.refines();
    h.request_keyframe();
    let mut got = run(&mut s, &first, 1000, 1100);
    h.request_keyframe();
    got.extend(run(&mut s, &first, 1100, 2000));
    h.request_keyframe();
    got.extend(run(&mut s, &first, 2000, 2100));
    assert_eq!(keyframe_times(&got), [1000, 1500, 2000]);
    assert_eq!(
        got.len() as u64,
        3 + h.refines() - refines,
        "nothing but the answers and their refinement"
    );
    assert_eq!(h.repeats(), 3);
}

#[test]
fn ltr_recovery_on_a_still_share_is_answered_from_the_kept_frame() {
    let mut s = Share::new(
        SHARE,
        Preset::Balanced,
        FakeCapture::new(30),
        FakeEncoder::default().with_ltr(),
    );
    let h = s.handle();
    let slot = h.add_viewer(viewer(1));
    let got = run(&mut s, &slot, 0, 200);
    let ltr = got.iter().find(|(_, f)| f.ltr_mark).expect("an LTR frame");
    h.ltr_ack(viewer(1), ltr.1.frame_id);
    run(&mut s, &slot, 200, 300);
    s.capture_mut().set_still(true);
    run(&mut s, &slot, 300, 1000);
    h.ltr_recovery();
    let got = run(&mut s, &slot, 1000, 1100);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, 1000);
    assert!(got[0].1.refs_ltr && !got[0].1.keyframe);
    assert_eq!(h.ltr_recoveries(), 1);
}

#[test]
fn repeats_get_new_frame_ids_and_the_time_they_were_sent() {
    let (mut s, first) = still_share();
    let before = run(&mut s, &first, 1000, 1001);
    assert!(before.is_empty());
    s.handle().request_keyframe();
    let repeat = run(&mut s, &first, 1000, 1001).remove(0).1;
    // 30 fps for 200 ms: frames 0 to 5 were captured, then refinement
    // and the idle repeats took the next ids.
    assert_eq!(
        repeat.frame_id,
        6 + s.handle().refines() + s.handle().idle_repeats()
    );
    assert_eq!(repeat.capture_ts_us, 1_000_000);
    s.capture_mut().set_still(false);
    let moving = run(&mut s, &first, 1005, 1100);
    let ids: Vec<u64> = moving.iter().map(|(_, f)| f.frame_id).collect();
    assert!(
        ids.first().is_some_and(|id| *id > repeat.frame_id),
        "{ids:?}"
    );
    assert!(ids.windows(2).all(|w| w[1] > w[0]), "{ids:?}");
}

#[test]
fn a_newer_captured_frame_wins_over_a_repeat() {
    let (mut s, first) = still_share();
    s.handle().request_keyframe();
    s.capture_mut().set_still(false);
    let got = run(&mut s, &first, 1000, 1001);
    assert_eq!(got.len(), 1);
    assert!(got[0].1.keyframe);
    assert_eq!(s.handle().repeats(), 0, "the new frame carried the IDR");
}

#[test]
fn a_paused_or_minimised_source_sends_nothing_from_the_kept_frame() {
    for status in [SourceStatus::Minimised, SourceStatus::Closed] {
        let (mut s, first) = still_share();
        s.capture_mut().set_status(status);
        run(&mut s, &first, 1000, 1010);
        let late = s.handle().add_viewer(viewer(2));
        s.handle().ltr_recovery();
        assert!(run(&mut s, &late, 1010, 3000).is_empty(), "{status:?}");
        assert_eq!(s.handle().repeats(), 0);
    }
}

#[test]
fn a_restored_source_answers_from_the_kept_frame() {
    let (mut s, first) = still_share();
    s.capture_mut().set_status(SourceStatus::Minimised);
    run(&mut s, &first, 1000, 1500);
    s.capture_mut().set_status(SourceStatus::Live);
    let got = run(&mut s, &first, 1500, 2000);
    assert_eq!(keyframe_times(&got), [1500]);
}

#[test]
fn a_resize_drops_the_kept_frame() {
    let (mut s, first) = still_share();
    s.capture_mut().set_native_size((1280, 720));
    // Past the resize debounce the encoder owes a reopen; the kept frame
    // has the old size.
    run(&mut s, &first, 1000, 1300);
    s.handle().request_keyframe();
    assert!(run(&mut s, &first, 1300, 2000).is_empty());
    assert_eq!(s.handle().repeats(), 0);
    // The first frame of the new size is kept in its place.
    s.capture_mut().set_still(false);
    run(&mut s, &first, 2000, 2010);
    s.capture_mut().set_still(true);
    run(&mut s, &first, 2010, 2600);
    s.handle().request_keyframe();
    let got = run(&mut s, &first, 2600, 2700);
    assert!(got[0].1.keyframe, "{:?}", got[0]);
    assert_eq!(s.handle().repeats(), 1);
}

#[test]
fn a_device_loss_drops_the_kept_frame() {
    let still = || {
        let mut c = FakeCapture::new(30);
        c.set_still(true);
        Ok(c)
    };
    let mut s = share().with_recovery(Box::new(still), Box::new(|| Ok(FakeEncoder::default())));
    let first = s.handle().add_viewer(viewer(1));
    run(&mut s, &first, 0, 200);
    s.capture_mut().set_still(true);
    run(&mut s, &first, 200, 1000);
    s.handle().device_lost();
    // The new capture owes an IDR; the kept frame was on the old device.
    assert!(run(&mut s, &first, 1000, 2000).is_empty());
    assert_eq!(s.handle().repeats(), 0);
    // The new capture's first frame is kept in its place.
    s.capture_mut().set_still(false);
    run(&mut s, &first, 2000, 2010);
    s.capture_mut().set_still(true);
    run(&mut s, &first, 2010, 2600);
    s.handle().request_keyframe();
    let got = run(&mut s, &first, 2600, 2700);
    assert!(got[0].1.keyframe, "{:?}", got[0]);
    assert_eq!(s.handle().repeats(), 1);
}

#[test]
fn an_ended_share_sends_nothing_from_the_kept_frame() {
    let mut s = share();
    let h = s.handle();
    let first = h.add_viewer(viewer(1));
    let threads = {
        run(&mut s, &first, 0, 200);
        s.capture_mut().set_still(true);
        s.spawn(Arc::new(|| Duration::from_secs(1)))
    };
    threads.stop();
    while first.take(Duration::ZERO).is_some() {}
    h.request_keyframe();
    std::thread::sleep(3 * ruda_media::REPEAT_POLL);
    assert!(first.take(Duration::ZERO).is_none());
}

#[test]
fn a_moving_share_answers_requests_with_new_frames_only() {
    let mut s = share();
    let h = s.handle();
    let first = h.add_viewer(viewer(1));
    let mut got = Vec::new();
    for t in (0..3000).step_by(5) {
        if t % 700 == 10 {
            h.add_viewer(viewer((t / 700) as u8 + 2));
        }
        if t % 900 == 20 {
            h.ltr_recovery();
        }
        s.step(MS * t).unwrap();
        got.extend(first.take(MS * t));
    }
    assert_eq!(h.repeats(), 0);
    // 30 fps for 3 s, every captured frame encoded once.
    assert_eq!(got.len(), 90);
}

/// Drops every encode from the `from`th on (counting from 1) up to
/// `until`, and counts the encodes it was given.
struct Refusing {
    inner: FakeEncoder,
    calls: Arc<AtomicU32>,
    from: u32,
    until: u32,
}

impl Encoder for Refusing {
    fn encode(&mut self, frame: GpuFrame, keyframe: bool) -> Result<EncodedFrame, CodecError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if (self.from..=self.until).contains(&n) {
            return Err(CodecError::FrameDropped);
        }
        self.inner.encode(frame, keyframe)
    }
}

/// A Share whose encoder drops the encodes `from..=until`; capture went
/// still right after the 6th frame, the one at 170 ms.
fn refusing_share(
    from: u32,
    until: u32,
) -> (Share<FakeCapture, Refusing>, ViewerSlot, Arc<AtomicU32>) {
    let calls = Arc::new(AtomicU32::new(0));
    let mut s = Share::new(
        SHARE,
        Preset::Balanced,
        FakeCapture::new(30),
        Refusing {
            inner: FakeEncoder::default(),
            calls: calls.clone(),
            from,
            until,
        },
    );
    let slot = s.handle().add_viewer(viewer(1));
    for t in (0..175).step_by(5) {
        s.step(MS * t).unwrap();
        slot.take(MS * t);
    }
    s.capture_mut().set_still(true);
    (s, slot, calls)
}

fn run_refusing(
    s: &mut Share<FakeCapture, Refusing>,
    slot: &ViewerSlot,
    from: u32,
    to: u32,
) -> Vec<(u32, Arc<EncodedFrame>)> {
    let mut got = Vec::new();
    for t in (from..to).step_by(5) {
        s.step(MS * t).unwrap();
        if let Some(f) = slot.take(MS * t) {
            got.push((t, f));
        }
    }
    got
}

#[test]
fn the_last_frame_before_stillness_is_encoded_again_when_the_encoder_drops_it() {
    // The 6th encode is the last captured frame.
    let (mut s, slot, calls) = refusing_share(6, 6);
    assert_eq!(s.handle().dropped_frames(), 1);
    // Before the idle repeat, which a still Share sends on its own.
    let got = run_refusing(&mut s, &slot, 175, 500);
    // Refinement follows, as after any change.
    let refines = s.handle().refines();
    assert_eq!(u64::from(calls.load(Ordering::SeqCst)), 7 + refines);
    assert_eq!(got.len() as u64, 1 + refines, "once, then refinement");
    let (t, frame) = &got[0];
    // One frame interval (33 ms) after the drop, to the 5 ms step.
    assert!(*t <= 170 + 33 + 5, "at most a frame interval late: {t}");
    assert!(!frame.keyframe, "nothing else was owed");
    assert_eq!(frame.frame_id, 6);
}

#[test]
fn an_encoder_that_keeps_dropping_is_asked_a_bounded_number_of_times() {
    let (mut s, slot, calls) = refusing_share(6, u32::MAX);
    let mut attempts = vec![];
    let mut seen = calls.load(Ordering::SeqCst);
    for t in (175..600).step_by(5) {
        s.step(MS * t).unwrap();
        slot.take(MS * t);
        let now = calls.load(Ordering::SeqCst);
        if now > seen {
            attempts.push(t);
            seen = now;
        }
    }
    assert!(!attempts.is_empty(), "it tried again");
    assert!(attempts.len() <= 5, "{attempts:?}");
    // Never faster than the preset's 30 fps.
    assert!(
        attempts.windows(2).all(|w| w[1] - w[0] >= 33),
        "{attempts:?}"
    );
}

#[test]
fn a_dropped_frame_with_a_newer_capture_is_not_encoded_again() {
    let (mut s, slot, calls) = refusing_share(6, 6);
    s.capture_mut().set_still(false);
    let got = run_refusing(&mut s, &slot, 175, 400);
    assert!(got.iter().all(|(_, f)| f.frame_id >= 6));
    assert_eq!(s.handle().repeats(), 0);
    let _ = calls;
}

#[test]
fn content_slower_than_the_preset_fps_is_not_refined_between_its_frames() {
    // 12 frames a second on a 30 fps preset: capture is quiet for two
    // frame intervals between frames, but the picture keeps changing.
    let mut s = Share::new(
        SHARE,
        Preset::Balanced,
        FakeCapture::new(12),
        FakeEncoder::default(),
    );
    let slot = s.handle().add_viewer(viewer(1));
    run(&mut s, &slot, 0, 2000);
    assert_eq!(s.handle().refines(), 0);
    assert_eq!(s.handle().idle_repeats(), 0);
}
