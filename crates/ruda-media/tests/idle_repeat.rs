//! The idle repeat: a still Share encodes its kept frame again every
//! 500 ms, so its Viewers can tell a still screen from a stalled one.

use ruda_capture::fake::FakeCapture;
use ruda_codec::EncodedFrame;
use ruda_codec::fake::FakeEncoder;
use ruda_media::{IDLE_REPEAT, STALL_UI_AFTER, Share, SourceStatus, TINY_RUN, ViewerSlot};
use ruda_proto::{EndpointId, Preset, ShareId};
use std::sync::Arc;
use std::time::Duration;

const MS: Duration = Duration::from_millis(1);

fn viewer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn share() -> Share<FakeCapture, FakeEncoder> {
    Share::new(
        ShareId(7),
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

/// A watched Share that captured for 200 ms and then went still.
fn still_share() -> (Share<FakeCapture, FakeEncoder>, ViewerSlot) {
    let mut s = share();
    let slot = s.handle().add_viewer(viewer(1));
    run(&mut s, &slot, 0, 200);
    s.capture_mut().set_still(true);
    (s, slot)
}

fn gaps(times: &[u32]) -> Vec<u32> {
    times.windows(2).map(|w| w[1] - w[0]).collect()
}

#[test]
fn idle_repeat_is_under_the_stall_limit() {
    assert!(IDLE_REPEAT < STALL_UI_AFTER);
    assert_eq!(IDLE_REPEAT, 500 * MS);
}

#[test]
fn a_still_share_repeats_its_kept_frame_every_half_second() {
    let (mut s, slot) = still_share();
    let got = run(&mut s, &slot, 200, 10_200);
    assert!(!got.is_empty());
    assert!(got.iter().all(|(_, f)| !f.keyframe), "ordinary frames");
    // Even a Viewer on the base layer only gets one every half second.
    let base: Vec<u32> = got
        .iter()
        .filter(|(_, f)| f.layer == 0)
        .map(|(t, _)| *t)
        .collect();
    assert!(base[0] <= 200 + 600, "{base:?}");
    assert!(gaps(&base).iter().all(|g| *g <= 600), "{base:?}");
    assert!(*base.last().unwrap() >= 10_200 - 600, "{base:?}");
    // A trickle, not a stream: at most two frames per half second.
    assert!(got.len() <= 2 * 20 + 2, "{}", got.len());
    // This encoder's frames are tiny from the start: refinement stops
    // after its first tiny run.
    assert_eq!(s.handle().refines(), u64::from(TINY_RUN));
    assert_eq!(
        s.handle().idle_repeats() + s.handle().refines(),
        got.len() as u64
    );
    assert_eq!(s.handle().repeats(), 0, "nobody asked for anything");
    assert_eq!(s.handle().keyframes(), 1);
}

#[test]
fn a_moving_share_sends_no_idle_repeats() {
    let mut s = share();
    let slot = s.handle().add_viewer(viewer(1));
    let got = run(&mut s, &slot, 0, 3000);
    assert_eq!(got.len(), 90);
    assert_eq!(s.handle().idle_repeats(), 0);
}

#[test]
fn a_new_frame_is_encoded_at_once_and_stops_the_repeats() {
    let (mut s, slot) = still_share();
    run(&mut s, &slot, 200, 2000);
    let repeats = s.handle().idle_repeats();
    s.capture_mut().set_still(false);
    let got = run(&mut s, &slot, 2000, 3000);
    assert_eq!(got[0].0, 2000, "never delayed");
    // Every frame in a second of motion is a captured one.
    assert_eq!(got.len(), 30);
    assert_eq!(s.handle().idle_repeats(), repeats);
}

#[test]
fn a_paused_or_minimised_share_sends_no_idle_repeats() {
    for status in [SourceStatus::Minimised, SourceStatus::Closed] {
        let (mut s, slot) = still_share();
        s.capture_mut().set_status(status);
        assert!(run(&mut s, &slot, 200, 5000).is_empty(), "{status:?}");
        assert_eq!(s.handle().idle_repeats(), 0);
    }
}

#[test]
fn a_share_nobody_watches_sends_no_idle_repeats() {
    let mut s = share();
    for t in (0..200).step_by(5) {
        s.step(MS * t).unwrap();
    }
    s.capture_mut().set_still(true);
    for t in (200..5000).step_by(5) {
        s.step(MS * t).unwrap();
    }
    assert_eq!(s.handle().idle_repeats(), 0);
}
