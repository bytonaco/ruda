//! The media engine as the app runs it: capture, encode and each decode on
//! their own threads, the decode waking whoever shows the Share.

use ruda_capture::GpuFrame;
use ruda_capture::fake::FakeCapture;
use ruda_codec::fake::FakeEncoder;
use ruda_codec::{EncodedFrame, Encoder, Error as CodecError};
use ruda_media::{FakeBackend, MediaEngine, NoMedia, Share};
use ruda_proto::{EndpointId, Preset, ShareId};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const SHARE: ShareId = ShareId(9);
const VIEWER: EndpointId = EndpointId([2; 32]);
const MS: Duration = Duration::from_millis(1);

/// Drops every third frame, as a hardware encoder may.
#[derive(Default)]
struct Dropping {
    inner: FakeEncoder,
    n: u64,
}

impl Encoder for Dropping {
    fn encode(&mut self, frame: GpuFrame, keyframe: bool) -> Result<EncodedFrame, CodecError> {
        self.n += 1;
        if self.n.is_multiple_of(3) {
            return Err(CodecError::FrameDropped);
        }
        self.inner.encode(frame, keyframe)
    }
}

#[test]
fn a_dropped_frame_does_not_end_the_share() {
    let mut share = Share::new(
        SHARE,
        Preset::Balanced,
        FakeCapture::new(30),
        Dropping::default(),
    );
    let slot = share.handle().add_viewer(VIEWER);
    let mut ids = Vec::new();
    for t in (0..200).step_by(5) {
        share.step(MS * t).unwrap();
        if let Some(f) = slot.take(MS * t) {
            ids.push(f.frame_id);
        }
    }
    // Frames 2 and 5 were dropped; the rest went on.
    assert_eq!(ids, [0, 1, 3, 4]);
    // The bench reads the count to report what the encoder dropped.
    assert_eq!(share.handle().dropped_frames(), 2);
}

#[test]
fn without_hardware_a_share_and_a_watch_fail_cleanly() {
    let mut engine = MediaEngine::new(NoMedia);
    let err = engine.start_share(SHARE, Preset::Balanced).unwrap_err();
    assert!(err.is_no_hardware(), "{err}");
    assert!(engine.share().is_none());
    assert!(engine.watch(SHARE).unwrap_err().is_no_hardware());
}

#[test]
fn threaded_engines_carry_frames_and_wake_the_viewer() {
    let start = Instant::now();
    let clock = Arc::new(move || start.elapsed());
    let (woke_tx, woke) = mpsc::channel();
    let mut sharer = MediaEngine::threaded(FakeBackend, clock.clone(), Arc::new(|_, _| {}));
    let mut viewer = MediaEngine::threaded(
        FakeBackend,
        clock.clone(),
        Arc::new(move |share_id, _| {
            let _ = woke_tx.send(share_id);
        }),
    );
    sharer.start_share(SHARE, Preset::Balanced).unwrap();
    sharer.add_viewer(SHARE, VIEWER);
    viewer.watch(SHARE).unwrap();
    let display = viewer.display(SHARE).unwrap();

    // The test plays the transport: sharer outgoing to viewer receive.
    let mut shown = None;
    while start.elapsed() < Duration::from_secs(3) && shown.is_none() {
        for (to, out) in sharer.outgoing(clock()) {
            assert_eq!(to, VIEWER);
            viewer.receive(clock(), &out.bytes);
        }
        if let Ok(id) = woke.recv_timeout(5 * MS) {
            assert_eq!(id, SHARE);
            shown = display.take(clock());
        }
    }
    let shown = shown.expect("the viewer was woken with a frame");
    assert!(matches!(shown, GpuFrame::Fake { .. }));
    sharer.stop_share(SHARE);
    viewer.unwatch(SHARE);
    assert_eq!(viewer.decode_errors(), 0);
}
