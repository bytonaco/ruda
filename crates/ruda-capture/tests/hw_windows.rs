//! Real Windows.Graphics.Capture. Run with `cargo test -p ruda-capture
//! --features hw -- --ignored`; each test probes first and skips with a
//! logged reason (CI runners have no capturable monitor).
#![cfg(all(feature = "hw", target_os = "windows"))]

use ruda_capture::windows::ScreenCapture;
use ruda_capture::{Capture, GpuFrame, SourceStatus};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;

fn probe() -> bool {
    match ScreenCapture::probe() {
        Ok(()) => true,
        Err(e) => {
            eprintln!("skipped: {e}");
            false
        }
    }
}

/// Polls until a frame arrives or 3 s pass. WGC sends frames only when
/// the screen changes, so a still screen may give none: skip then.
fn first_frame(cap: &mut ScreenCapture) -> Option<GpuFrame> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if let Some(frame) = cap.poll(start.elapsed()).expect("capture failed") {
            return Some(frame);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("skipped: no frame in 3 s (a still screen?)");
    None
}

#[test]
#[ignore = "hw: needs a capturable monitor"]
fn captures_the_primary_monitor_as_nv12_at_the_asked_size() {
    if !probe() {
        return;
    }
    let (w, h) = ScreenCapture::main_display_size().unwrap();
    assert!(w > 0 && h > 0);
    let mut cap = ScreenCapture::start(640, 360, 30).unwrap();
    assert_eq!(cap.size(), (640, 360));
    let Some(GpuFrame::Native(frame)) = first_frame(&mut cap) else {
        return;
    };
    assert_eq!(frame.texture.format(), DXGI_FORMAT_NV12);
    assert_eq!(frame.texture.size, (640, 360));
    assert!(frame.image.is_none());
}

#[test]
#[ignore = "hw: needs a capturable monitor"]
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
#[ignore = "hw: needs a capturable monitor"]
fn resize_changes_the_size_of_the_next_frames() {
    if !probe() {
        return;
    }
    let mut cap = ScreenCapture::start(640, 360, 30).unwrap();
    if first_frame(&mut cap).is_none() {
        return;
    }
    assert_eq!(cap.status(), SourceStatus::Live);
    let (w, h) = cap.native_size();
    assert!(w > 0 && h > 0);
    cap.resize((320, 180)).unwrap();
    assert_eq!(cap.size(), (320, 180));
    let Some(GpuFrame::Native(frame)) = first_frame(&mut cap) else {
        return;
    };
    assert_eq!(frame.texture.size, (320, 180));
}

#[test]
#[ignore = "hw: creates D3D11 textures"]
fn a_texture_made_from_luma_reads_back_close_to_the_same_picture() {
    use ruda_capture::windows::{Device, Readback};
    let Ok(device) = Device::shared() else {
        eprintln!("skipped: no D3D11 device");
        return;
    };
    let (w, h) = (256u32, 128u32);
    let luma: Vec<u8> = (0..w * h)
        .map(|i| if i % 16 < 8 { 30 } else { 220 })
        .collect();
    let texture = device.nv12_from_luma((w, h), &luma).unwrap();
    let image = Readback::default().read(device, &texture).unwrap();
    let back = image.luma();
    assert_eq!(back.len(), luma.len());
    // The NV12 to BGRA to luma trip rounds, so allow a few levels.
    assert!(
        back.iter().zip(&luma).all(|(a, b)| a.abs_diff(*b) <= 6),
        "luma drifted"
    );
    assert!(device.nv12_from_luma((w, h), &luma[1..]).is_err());
}
