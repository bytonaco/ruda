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

/// A window that grows past its starting size is captured to its far
/// edge: the frame pool follows the content size (Microsoft: larger
/// content is clipped unless the pool is recreated).
#[test]
#[ignore = "hw: needs a capturable monitor and a desktop session"]
fn a_window_that_grows_is_captured_to_its_far_edge() {
    use ruda_capture::{Source, SourceKind};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, EndPaint, FillRect, PAINTSTRUCT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    if !probe() {
        return;
    }
    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_PAINT {
            // SAFETY: standard paint sequence on our own window; the
            // whole client area is painted pure red.
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x0000FF));
                FillRect(dc, &ps.rcPaint, brush);
                let _ = EndPaint(h, &ps);
            }
            return LRESULT(0);
        }
        // SAFETY: default handling.
        unsafe { DefWindowProcW(h, m, w, l) }
    }
    // SAFETY: a throwaway top-level window owned by this thread.
    let hwnd = unsafe {
        let inst = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst.into(),
            lpszClassName: w!("ruda_hw_grow"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("ruda_hw_grow"),
            w!("ruda hw grow"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            50,
            50,
            400,
            300,
            None,
            None,
            Some(inst.into()),
            None,
        )
        .unwrap();
        hwnd
    };
    let pump = || unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    };
    let source = Source {
        kind: SourceKind::Window,
        id: hwnd.0 as isize as u64,
        name: String::new(),
        app: None,
        size: (400, 300),
    };
    let started = Instant::now();
    let mut cap = ScreenCapture::start_source(Some(&source), 800, 600, 30, false).unwrap();
    while started.elapsed() < Duration::from_millis(500) {
        pump();
        std::thread::sleep(Duration::from_millis(10));
    }
    // Grow well past the starting size.
    unsafe {
        let _ = SetWindowPos(hwnd, None, 50, 50, 800, 600, SWP_NOZORDER);
    }
    let (w0, h0) = cap.native_size();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && cap.native_size() == (w0, h0) {
        pump();
        std::thread::sleep(Duration::from_millis(10));
    }
    let (nw, nh) = cap.native_size();
    assert!(nw > 400 && nh > 300, "window did not grow: {nw}x{nh}");
    // Let frames of the new size arrive, then read the newest frame back.
    let device = ruda_capture::windows::Device::shared().unwrap();
    let mut readback = ruda_capture::windows::Readback::default();
    let mut last = None;
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        pump();
        if let Some(GpuFrame::Native(f)) = cap.poll(started.elapsed()).expect("capture failed") {
            last = Some(f);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let Some(frame) = last else {
        eprintln!("skipped: no frame after growing");
        return;
    };
    let image = readback.read(device, &frame.texture).unwrap();
    // Far edge, just inside the bottom-right corner of the client area:
    // red if the whole window was captured, black/stale if clipped.
    let (w, h) = (image.width as usize, image.height as usize);
    let px = |x: usize, y: usize| &image.bgra[(y * w + x) * 4..(y * w + x) * 4 + 3];
    let far = px(w - 12, h - 12);
    assert!(far[2] > 200 && far[0] < 60, "far edge is not red: {far:?}");
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}
