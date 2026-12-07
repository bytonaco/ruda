//! Real ScreenCaptureKit. Run with `cargo test -p ruda-capture --features hw
//! -- --ignored`; each test probes first and skips with a logged reason.
#![cfg(all(feature = "hw", target_os = "macos"))]

use ruda_capture::macos::{PIXEL_420F, ScreenCapture};
use ruda_capture::{Capture, GpuFrame};
use std::time::{Duration, Instant};

fn probe() -> bool {
    if !ScreenCapture::has_permission() {
        eprintln!("skipped: no Screen Recording permission for this process");
        return false;
    }
    true
}

/// Polls until a frame arrives or 3 s pass.
fn first_frame(cap: &mut ScreenCapture) -> GpuFrame {
    let start = Instant::now();
    loop {
        if let Some(frame) = cap.poll(start.elapsed()).expect("capture failed") {
            return frame;
        }
        assert!(start.elapsed() < Duration::from_secs(3), "no frame in 3 s");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "hw: needs Screen Recording permission"]
fn captures_the_main_display_as_420f_at_the_asked_size() {
    if !probe() {
        return;
    }
    let (w, h) = ScreenCapture::main_display_size().unwrap();
    assert!(w > 0 && h > 0);
    let mut cap = ScreenCapture::start(640, 360, 30).unwrap();
    assert_eq!(cap.size(), (640, 360));
    let GpuFrame::Native(frame) = first_frame(&mut cap) else {
        panic!("not a native frame")
    };
    assert_eq!(frame.buffer.pixel_format(), PIXEL_420F);
    assert_eq!(frame.buffer.size(), (640, 360));
    assert!(frame.buffer.is_io_surface());
}

#[test]
#[ignore = "hw: needs Screen Recording permission"]
fn stops_and_starts_again() {
    if !probe() {
        return;
    }
    for _ in 0..2 {
        let mut cap = ScreenCapture::start(320, 180, 30).unwrap();
        first_frame(&mut cap);
        drop(cap);
    }
}
