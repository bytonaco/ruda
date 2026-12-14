//! Frame pacing: a display that refreshes faster than the Share's frame
//! rate still yields about that rate.

use ruda_capture::pace::Pacer;
use std::time::Duration;

/// Frames admitted out of `seconds` of a display refreshing at `hz`.
fn admitted(fps: u32, hz: f64, seconds: f64) -> usize {
    let mut pacer = Pacer::new(fps);
    let frames = (hz * seconds) as usize;
    (0..frames)
        .filter(|&i| pacer.admit(Duration::from_secs_f64(i as f64 / hz)))
        .count()
}

#[test]
fn a_120_hz_display_gives_60_fps() {
    assert_eq!(admitted(60, 120.0, 1.0), 60);
}

#[test]
fn a_144_hz_display_gives_about_60_fps() {
    let n = admitted(60, 144.0, 2.0);
    assert!((116..=122).contains(&n), "{n} frames in 2 s");
}

#[test]
fn a_60_hz_display_gives_30_fps_for_a_30_fps_share() {
    assert_eq!(admitted(30, 60.0, 1.0), 30);
}

#[test]
fn a_slower_display_passes_every_frame() {
    assert_eq!(admitted(60, 50.0, 1.0), 50);
}

#[test]
fn a_frame_after_a_still_screen_goes_at_once() {
    let mut pacer = Pacer::new(60);
    assert!(pacer.admit(Duration::ZERO));
    assert!(!pacer.admit(Duration::from_millis(5)));
    // Nothing changed for a while: the next frame is not held back, and
    // the one after it is paced from there.
    assert!(pacer.admit(Duration::from_secs(3)));
    assert!(!pacer.admit(Duration::from_millis(3005)));
    assert!(pacer.admit(Duration::from_millis(3017)));
}

#[test]
fn a_rejected_frame_with_nothing_after_it_is_released_once_due() {
    let mut pacer = Pacer::new(60);
    assert!(pacer.admit(Duration::ZERO));
    assert!(!pacer.admit(Duration::from_millis(5)));
    // Not due yet: the next slot is at 16.7 ms.
    assert!(!pacer.release(Duration::from_millis(10)));
    // Due, and at most one frame interval after it arrived.
    assert!(pacer.release(Duration::from_micros(16_667)));
    // Released once.
    assert!(!pacer.release(Duration::from_millis(40)));
}

#[test]
fn a_newer_admitted_frame_supersedes_the_rejected_one() {
    let mut pacer = Pacer::new(60);
    assert!(pacer.admit(Duration::ZERO));
    assert!(!pacer.admit(Duration::from_millis(5)));
    assert!(pacer.admit(Duration::from_millis(17)));
    assert!(!pacer.release(Duration::from_millis(40)));
}

#[test]
fn a_released_frame_counts_against_the_rate() {
    let mut pacer = Pacer::new(60);
    assert!(pacer.admit(Duration::ZERO));
    assert!(!pacer.admit(Duration::from_millis(5)));
    assert!(pacer.release(Duration::from_micros(16_667)));
    // The next display frame is a slot later, not at once.
    assert!(!pacer.admit(Duration::from_millis(20)));
    assert!(pacer.admit(Duration::from_micros(33_334)));
}

#[test]
fn a_frame_lost_for_want_of_a_texture_is_released_one_slot_on() {
    let mut pacer = Pacer::new(60);
    assert!(pacer.admit(Duration::ZERO));
    pacer.lost();
    assert!(!pacer.release(Duration::from_millis(10)));
    assert!(pacer.release(Duration::from_micros(16_667)));
    assert!(!pacer.release(Duration::from_millis(40)));
}

#[test]
fn a_released_frame_lost_again_is_retried_a_slot_later() {
    let mut pacer = Pacer::new(60);
    assert!(pacer.admit(Duration::ZERO));
    pacer.lost();
    assert!(pacer.release(Duration::from_micros(16_667)));
    pacer.lost();
    assert!(!pacer.release(Duration::from_millis(20)));
    assert!(pacer.release(Duration::from_micros(33_334)));
}
