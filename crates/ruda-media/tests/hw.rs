//! The real macOS pipeline end to end: ScreenCaptureKit, VideoToolbox
//! encode, the wire format, VideoToolbox decode on its own thread. Run with
//! `cargo test -p ruda-media --features hw -- --ignored`.
#![cfg(all(feature = "hw", target_os = "macos"))]

use ruda_capture::macos::{PIXEL_420F, ScreenCapture};
use ruda_media::{GpuFrame, MediaEngine, NativeBackend};
use ruda_proto::{EndpointId, Preset, ShareId};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const SHARE: ShareId = ShareId(1);

#[test]
#[ignore = "hw: needs Screen Recording permission and hardware H.264"]
fn main_display_reaches_a_viewer_as_420f_at_the_smooth_size() {
    round_trip(Preset::Smooth);
}

#[test]
#[ignore = "hw: needs Screen Recording permission and hardware H.264"]
fn main_display_reaches_a_viewer_as_420f_at_the_balanced_size() {
    round_trip(Preset::Balanced);
}

#[test]
#[ignore = "hw: needs Screen Recording permission and hardware H.264"]
fn main_display_reaches_a_viewer_as_420f_at_the_light_size() {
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
    viewer.watch(SHARE).unwrap();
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
    assert!(shown >= 10, "only {shown} frames shown");
    let Some(GpuFrame::Native(frame)) = last else {
        panic!("no native frame")
    };
    assert_eq!(frame.buffer.pixel_format(), PIXEL_420F);
    assert_eq!(frame.buffer.size(), (state.width, state.height));
    assert_eq!(viewer.decode_errors(), 0);
}
