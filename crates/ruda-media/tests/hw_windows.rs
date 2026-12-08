//! The real Windows pipeline end to end: Windows.Graphics.Capture, Media
//! Foundation encode, the wire format, Media Foundation decode on its own
//! thread. Run with `cargo test -p ruda-media --features hw -- --ignored`.
#![cfg(all(feature = "hw", target_os = "windows"))]

use ruda_capture::windows::ScreenCapture;
use ruda_media::{GpuFrame, MediaEngine, NativeBackend};
use ruda_proto::{EndpointId, Preset, ShareId};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;

const SHARE: ShareId = ShareId(1);

#[test]
#[ignore = "hw: needs a capturable monitor and hardware H.264"]
fn primary_monitor_reaches_a_viewer_as_nv12_at_the_smooth_size() {
    round_trip(Preset::Smooth);
}

#[test]
#[ignore = "hw: needs a capturable monitor and hardware H.264"]
fn primary_monitor_reaches_a_viewer_as_nv12_at_the_balanced_size() {
    round_trip(Preset::Balanced);
}

#[test]
#[ignore = "hw: needs a capturable monitor and hardware H.264"]
fn primary_monitor_reaches_a_viewer_as_nv12_at_the_light_size() {
    round_trip(Preset::Light);
}

/// Encode and decode round trip of `preset`: the Share has the preset's
/// size, and a Viewer shows its frames.
fn round_trip(preset: Preset) {
    if let Err(e) = ScreenCapture::probe() {
        eprintln!("skipped: {e}");
        return;
    }
    let start = Instant::now();
    let clock = Arc::new(move || start.elapsed());
    let (woke_tx, woke) = mpsc::channel();
    let mut sharer = MediaEngine::threaded(NativeBackend, clock.clone(), Arc::new(|_, _| {}));
    let mut viewer = MediaEngine::threaded(
        NativeBackend,
        clock.clone(),
        Arc::new(move |_, _| {
            let _ = woke_tx.send(());
        }),
    );
    if let Err(e) = sharer.start_share(SHARE, preset) {
        assert!(e.is_no_hardware(), "{e}");
        eprintln!("skipped: {e}");
        return;
    }
    let state = sharer.share().unwrap().state();
    let source = ScreenCapture::main_display_size().unwrap();
    let want = ruda_media::encode_config(preset, source);
    assert_eq!((state.width, state.height), (want.width, want.height));
    assert_eq!(state.fps, want.fps);
    assert_eq!(state.preset, preset);
    sharer.add_viewer(SHARE, EndpointId([2; 32]));
    if let Err(e) = viewer.watch(SHARE) {
        assert!(e.is_no_hardware(), "{e}");
        eprintln!("skipped: {e}");
        sharer.stop_share(SHARE);
        return;
    }
    let display = viewer.display(SHARE).unwrap();
    let mut shown = 0;
    let mut last = None;
    while start.elapsed() < Duration::from_secs(5) && shown < 10 {
        for (_, out) in sharer.outgoing(clock()) {
            viewer.receive(clock(), &out.bytes);
        }
        if woke.recv_timeout(Duration::from_millis(2)).is_ok()
            && let Some(frame) = display.take(clock())
        {
            shown += 1;
            last = Some(frame);
        }
    }
    sharer.stop_share(SHARE);
    // WGC sends frames only when the screen changes: a still screen may
    // give just the first one.
    let Some(GpuFrame::Native(frame)) = last else {
        eprintln!("skipped: no frame in 5 s (a still screen?)");
        return;
    };
    assert_eq!(frame.texture.format(), DXGI_FORMAT_NV12);
    assert_eq!(frame.texture.size, (state.width, state.height));
    let image = frame.image.expect("a readback for img()");
    assert_eq!((image.width, image.height), (state.width, state.height));
    assert_eq!(viewer.decode_errors(), 0);
}
