//! Real ScreenCaptureKit. Run with `cargo test -p ruda-capture --features hw
//! -- --ignored`; each test probes first and skips with a logged reason.
#![cfg(all(feature = "hw", target_os = "macos"))]

use ruda_capture::macos::{PIXEL_420F, ScreenCapture};
use ruda_capture::{Capture, GpuFrame, SourceStatus};
use std::time::{Duration, Instant};

fn probe() -> bool {
    match ScreenCapture::probe() {
        Ok(()) => true,
        Err(e) => {
            eprintln!("skipped: {e}");
            false
        }
    }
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

#[test]
#[ignore = "hw: needs Screen Recording permission"]
fn resize_changes_the_size_of_the_next_frames() {
    if !probe() {
        return;
    }
    let mut cap = ScreenCapture::start(640, 360, 30).unwrap();
    first_frame(&mut cap);
    assert_eq!(cap.status(), SourceStatus::Live);
    let (w, h) = cap.native_size();
    assert!(w > 0 && h > 0);
    cap.resize((320, 180)).unwrap();
    assert_eq!(cap.size(), (320, 180));
    // A frame already in flight may still be the old size; the new size
    // arrives within a few frames.
    let start = Instant::now();
    loop {
        let GpuFrame::Native(frame) = first_frame(&mut cap) else {
            panic!("not a native frame")
        };
        if frame.buffer.size() == (320, 180) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(3), "no resized frame");
    }
}

#[test]
#[ignore = "hw: creates IOSurface buffers"]
fn a_buffer_made_from_luma_reads_back_the_same_picture() {
    use ruda_capture::macos::PixelBuffer;
    // A width whose rows the system pads, to catch stride mistakes.
    let (w, h) = (1366u32, 100u32);
    let luma: Vec<u8> = (0..w * h).map(|i| (i % 251) as u8).collect();
    let pb = PixelBuffer::from_luma(w, h, &luma).unwrap();
    assert_eq!(pb.size(), (w, h));
    assert_eq!(pb.pixel_format(), PIXEL_420F);
    assert!(pb.is_io_surface());
    assert_eq!(pb.luma().unwrap(), luma);
    assert!(PixelBuffer::from_luma(w, h, &luma[1..]).is_err());
}
