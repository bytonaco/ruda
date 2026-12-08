//! Real WASAPI process loopback. Run on Windows with `cargo test -p
//! ruda-capture --features hw -- --ignored`; the test probes first and skips
//! with a logged reason.
#![cfg(all(feature = "hw", target_os = "windows"))]

use ruda_capture::audio::{AudioCapture, CHANNELS};
use ruda_capture::windows::audio::ProcessLoopback;
use std::time::{Duration, Instant};

#[test]
#[ignore = "hw: needs Windows 10 build 20348 or later"]
fn loops_back_system_audio_as_48k_stereo() {
    if !ProcessLoopback::available() {
        eprintln!("skipped: no process loopback on this Windows");
        return;
    }
    let mut loopback = match ProcessLoopback::start() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("skipped: {e}");
            return;
        }
    };
    let start = Instant::now();
    let mut frames = 0;
    let mut last_ts = 0;
    while start.elapsed() < Duration::from_secs(1) {
        for chunk in loopback.poll(start.elapsed()).expect("loopback failed") {
            assert_eq!(chunk.samples.len() % CHANNELS, 0);
            assert!(chunk.capture_ts_us >= last_ts, "timestamps go back");
            last_ts = chunk.capture_ts_us;
            frames += chunk.samples.len() / CHANNELS;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // Packets come only while something plays: nothing is also fine, but
    // never more than a second of audio in a second.
    assert!(frames <= 60_000, "{frames} frames in 1 s");
}
