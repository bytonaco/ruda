//! Refinement: once the screen settles, the kept frame is encoded again at
//! the preset's frame rate so a still picture sharpens, until its frames
//! become tiny or [`REFINE_LIMIT`] passes. Then only the idle repeat
//! remains.

use ruda_capture::fake::{FakeCapture, FakeFaults};
use ruda_codec::EncodedFrame;
use ruda_codec::fake::{CONVERGE_AFTER, FakeEncoder};
use ruda_media::{
    IDLE_REPEAT, REFINE_LIMIT, SETTLE_INTERVALS, Share, TINY_RUN, ViewerSlot, encode_config,
};
use ruda_proto::{EndpointId, Preset, ShareId};
use std::sync::Arc;
use std::time::Duration;

const MS: Duration = Duration::from_millis(1);

type FakeShare = Share<FakeCapture, FakeEncoder>;

fn viewer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

/// A Balanced Share whose encoder sizes frames to its bitrate; `dense`
/// pictures never converge.
fn share(dense: bool) -> FakeShare {
    let faults = FakeFaults::new();
    faults.set_dense(dense);
    let config = encode_config(Preset::Balanced, (2560, 1440));
    Share::new(
        ShareId(7),
        Preset::Balanced,
        FakeCapture::new(30),
        FakeEncoder::with_faults(Some(config), faults),
    )
}

/// Steps the Share every 5 ms over `from..to` ms, collecting what `slot`
/// got.
fn run(s: &mut FakeShare, slot: &ViewerSlot, from: u32, to: u32) -> Vec<(u32, Arc<EncodedFrame>)> {
    let mut got = Vec::new();
    for t in (from..to).step_by(5) {
        s.step(MS * t).unwrap();
        if let Some(f) = slot.take(MS * t) {
            got.push((t, f));
        }
    }
    got
}

/// A watched Share that captured for 200 ms and then went still.
fn still_share(dense: bool) -> (FakeShare, ViewerSlot) {
    let mut s = share(dense);
    let slot = s.handle().add_viewer(viewer(1));
    run(&mut s, &slot, 0, 200);
    s.capture_mut().set_still(true);
    (s, slot)
}

fn times(got: &[(u32, Arc<EncodedFrame>)]) -> Vec<u32> {
    got.iter().map(|(t, _)| *t).collect()
}

fn gaps(times: &[u32]) -> Vec<u32> {
    times.windows(2).map(|w| w[1] - w[0]).collect()
}

const LIMIT_MS: u32 = REFINE_LIMIT.as_millis() as u32;

#[test]
fn refinement_lasts_about_a_second_at_most() {
    assert_eq!(REFINE_LIMIT, 1000 * MS);
    assert!(REFINE_LIMIT > IDLE_REPEAT);
}

#[test]
fn a_settled_screen_is_refined_at_the_frame_rate_until_its_frames_become_tiny() {
    let (mut s, slot) = still_share(false);
    let got = run(&mut s, &slot, 200, 200 + LIMIT_MS + 200);
    let refines = s.handle().refines();
    // The encoder converges on the picture after CONVERGE_AFTER frames of
    // it; refinement ends after TINY_RUN tiny ones.
    assert_eq!(
        refines,
        CONVERGE_AFTER - 1 + u64::from(TINY_RUN),
        "{:?}",
        times(&got)
    );
    let refined = times(&got[..refines as usize]);
    // It starts SETTLE_INTERVALS frame intervals after the last captured
    // frame, and goes on at the frame rate.
    assert!(
        refined[0] <= 200 + SETTLE_INTERVALS * 34 + 10,
        "{refined:?}"
    );
    assert!(gaps(&refined).iter().all(|g| *g <= 40), "{refined:?}");
    assert!(got.iter().all(|(_, f)| !f.keyframe));
    assert_eq!(s.handle().repeats(), 0, "nobody asked for anything");
    // Then nothing for the idle repeat's half second.
    let rest = times(&got[refines as usize..]);
    let last = *refined.last().unwrap();
    assert!(rest.iter().all(|t| t - last >= 400), "{refined:?} {rest:?}");
}

#[test]
fn a_dense_picture_is_refined_until_the_time_limit() {
    let (mut s, slot) = still_share(true);
    let got = run(&mut s, &slot, 200, 200 + LIMIT_MS + 400);
    let refines = s.handle().refines() as usize;
    assert!((25..=31).contains(&refines), "{refines}");
    let refined = times(&got[..refines]);
    let last = *refined.last().unwrap();
    assert!(last < 200 + LIMIT_MS, "{refined:?}");
    assert!(last >= 200 + LIMIT_MS - 70, "{refined:?}");
    // Nothing but idle repeats after.
    assert_eq!(got.len(), refines + s.handle().idle_repeats() as usize);
}

#[test]
fn after_refinement_only_the_idle_repeat_remains() {
    for dense in [false, true] {
        let (mut s, slot) = still_share(dense);
        run(&mut s, &slot, 200, 200 + LIMIT_MS + 100);
        let refines = s.handle().refines();
        let idle = s.handle().idle_repeats();
        let got = run(&mut s, &slot, 1300, 11_300);
        assert_eq!(s.handle().refines(), refines, "dense {dense}");
        assert_eq!(s.handle().idle_repeats() - idle, got.len() as u64);
        assert!(got.len() <= 2 * 20 + 2, "dense {dense}: {}", got.len());
    }
}

#[test]
fn an_idr_sent_during_stillness_starts_refinement_again() {
    let (mut s, slot) = still_share(false);
    run(&mut s, &slot, 200, 3000);
    let refines = s.handle().refines();
    s.handle().request_keyframe();
    let got = run(&mut s, &slot, 3000, 3000 + LIMIT_MS + 200);
    assert!(got[0].1.keyframe, "the IDR first");
    assert_eq!(
        s.handle().refines() - refines,
        CONVERGE_AFTER - 1 + u64::from(TINY_RUN)
    );
    let refined = times(&got[1..]);
    assert!(
        gaps(&refined[..CONVERGE_AFTER as usize])
            .iter()
            .all(|g| *g <= 40)
    );
}

#[test]
fn a_new_frame_stops_refinement_at_once_and_is_never_delayed() {
    let (mut s, slot) = still_share(true);
    run(&mut s, &slot, 200, 500);
    let refines = s.handle().refines();
    assert!(refines > 0);
    s.capture_mut().set_still(false);
    let got = run(&mut s, &slot, 500, 1500);
    assert_eq!(got[0].0, 500, "never delayed");
    // Every frame in a second of motion is a captured one.
    assert_eq!(got.len(), 30);
    assert_eq!(s.handle().refines(), refines);
}

#[test]
fn a_share_nobody_watches_is_not_refined() {
    let mut s = share(true);
    for t in (0..200).step_by(5) {
        s.step(MS * t).unwrap();
    }
    s.capture_mut().set_still(true);
    for t in (200..3000).step_by(5) {
        s.step(MS * t).unwrap();
    }
    assert_eq!(s.handle().refines(), 0);
}
