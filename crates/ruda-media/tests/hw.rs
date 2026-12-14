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

/// A Source that shows one still picture: one frame, then nothing, as
/// ScreenCaptureKit does once the screen stops changing.
struct StillPage {
    size: (u32, u32),
    frame: Option<GpuFrame>,
}

impl ruda_capture::Capture for StillPage {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn poll(&mut self, _: Duration) -> Result<Option<GpuFrame>, ruda_capture::Error> {
        Ok(self.frame.take())
    }
}

/// Luma of an editor-like page: dark glyphs in lines on a light ground.
fn page(width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut luma = vec![235u8; w * h];
    let mut seed = 0x2545_f491_u32;
    for line in (24..h - 24).step_by(22) {
        let mut x = 40;
        while x < w - 40 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let glyph = 4 + (seed >> 28) as usize;
            if !(seed >> 8).is_multiple_of(7) {
                for y in line..line + 14 {
                    for px in x..(x + glyph).min(w - 40) {
                        luma[y * w + px] = 16 + ((seed >> (px % 16)) & 0x3f) as u8;
                    }
                }
            }
            x += glyph + 2;
        }
    }
    luma
}

#[test]
#[ignore = "hw: needs hardware H.264"]
fn repeats_of_a_still_page_converge_to_tiny_frames_within_the_limit() {
    use ruda_capture::macos::{Frame, PixelBuffer};
    use ruda_codec::macos::VtEncoder;
    use ruda_media::{REFINE_LIMIT, Share, TINY_FRAME, TINY_RUN};
    for preset in [Preset::Smooth, Preset::Balanced, Preset::Light] {
        let config = ruda_media::encode_config(preset, (1920, 1080));
        let encoder = match VtEncoder::new(config) {
            Ok(e) => e,
            Err(ruda_codec::Error::NoHardware) => {
                eprintln!("skipped: no hardware H.264 encoder");
                return;
            }
            Err(e) => panic!("encoder: {e}"),
        };
        let (w, h) = (config.width, config.height);
        let frame = GpuFrame::Native(Frame {
            buffer: PixelBuffer::from_luma(w, h, &page(w, h)).unwrap(),
            frame_id: 0,
            capture_ts_us: 0,
        });
        let capture = StillPage {
            size: (w, h),
            frame: Some(frame),
        };
        let mut share = Share::new(SHARE, preset, capture, encoder);
        let slot = share.handle().add_viewer(EndpointId([2; 32]));
        let mut sizes = Vec::new();
        let ms = Duration::from_millis(1);
        for t in (0..2000).step_by(5) {
            share.step(ms * t).unwrap();
            if let Some(f) = slot.take(ms * t) {
                sizes.push(f.data.len());
            }
        }
        let refines = share.handle().refines() as usize;
        eprintln!("{preset:?}: {refines} refines, sizes {sizes:?}");
        assert!(sizes[0] > 10 * TINY_FRAME, "the IDR carries the page");
        // The repeats got small: refinement ended on tiny frames, before
        // the time limit.
        let limit = (REFINE_LIMIT.as_secs_f64() * f64::from(config.fps)) as usize;
        assert!(
            refines < limit,
            "{preset:?}: {refines} refines, no convergence"
        );
        let refined = &sizes[1..=refines];
        assert!(
            refined[refines - TINY_RUN as usize..]
                .iter()
                .all(|n| *n <= TINY_FRAME),
            "{preset:?}: {refined:?}"
        );
    }
}
