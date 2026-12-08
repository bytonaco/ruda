//! Real Core Audio process tap. Run with `cargo test -p ruda-capture
//! --features hw -- --ignored`; the test probes first and skips with a
//! logged reason.
#![cfg(all(feature = "hw", target_os = "macos"))]

use ruda_capture::audio::{AudioCapture, CHANNELS};
use ruda_capture::macos::audio::ProcessTap;
use std::time::{Duration, Instant};

#[test]
#[ignore = "hw: needs System Audio Recording permission and macOS 14.2"]
fn taps_system_audio_as_48k_stereo() {
    if !ProcessTap::available() {
        eprintln!("skipped: no process taps on this macOS");
        return;
    }
    let mut tap = match ProcessTap::start() {
        Ok(tap) => tap,
        Err(e) => {
            eprintln!("skipped: {e}");
            return;
        }
    };
    let start = Instant::now();
    let mut frames = 0;
    let mut last_ts = 0;
    while start.elapsed() < Duration::from_secs(1) {
        for chunk in tap.poll(start.elapsed()).expect("tap failed") {
            assert_eq!(chunk.samples.len() % CHANNELS, 0);
            assert!(chunk.capture_ts_us >= last_ts, "timestamps go back");
            last_ts = chunk.capture_ts_us;
            frames += chunk.samples.len() / CHANNELS;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if frames == 0 {
        // Without the permission the HAL accepts the tap and delivers nothing.
        eprintln!("skipped: no audio delivered; System Audio Recording not granted?");
        return;
    }
    // About a second of audio at 48 kHz, silent or not.
    assert!(
        (20_000..=60_000).contains(&frames),
        "{frames} frames in 1 s"
    );
}
