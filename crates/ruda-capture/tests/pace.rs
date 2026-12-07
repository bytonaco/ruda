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
