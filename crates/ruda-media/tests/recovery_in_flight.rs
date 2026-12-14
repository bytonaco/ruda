//! While an IDR is on its way to a Viewer, that Viewer's loss or stall
//! asks for nothing new: the IDR answers it.

use ruda_media::{FakeFaults, FrameKind, MediaEngine, ScriptedBackend};
use ruda_proto::{
    EndpointId, Feedback, FrameReport, KeyframeReason, Preset, ShareId, encode_feedback,
};
use std::time::Duration;

const SHARE: ShareId = ShareId(9);
const VIEWER: EndpointId = EndpointId([2; 32]);
const MS: Duration = Duration::from_millis(1);

struct Sharer {
    engine: MediaEngine<ScriptedBackend>,
    now: Duration,
    /// Frame id of the newest IDR sent.
    idr: Option<u64>,
}

impl Sharer {
    /// A Sharer whose IDRs are 15 frames' worth, so they take long.
    fn new() -> Self {
        let faults = FakeFaults::new();
        faults.set_keyframe_frames(15);
        let mut engine = MediaEngine::new(ScriptedBackend::new(faults));
        engine.start_share(SHARE, Preset::Balanced).unwrap();
        engine.add_viewer(SHARE, VIEWER);
        Sharer {
            engine,
            now: Duration::ZERO,
            idr: None,
        }
    }

    fn run(&mut self, d: Duration) {
        let end = self.now + d;
        while self.now < end {
            self.now += 5 * MS;
            self.engine.step(self.now).unwrap();
            for (_, out) in self.engine.outgoing(self.now) {
                if out.kind == FrameKind::Keyframe {
                    self.idr = Some(out.frame_id);
                }
            }
        }
    }

    fn keyframes(&self) -> u64 {
        self.engine.share().unwrap().keyframes()
    }

    fn ask(&mut self, reason: KeyframeReason) {
        self.engine
            .keyframe_request(SHARE, VIEWER, reason, self.now);
    }

    /// The Viewer acknowledges the newest IDR.
    fn ack_idr(&mut self) {
        let fb = Feedback {
            share_id: SHARE,
            generation: self.engine.share().unwrap().state().generation,
            seq: 1,
            stalls: 0,
            frames: vec![FrameReport {
                frame_id: self.idr.unwrap(),
                bytes: 1000,
                first_recv_us: 0,
                last_recv_us: 1000,
            }],
        };
        self.engine
            .receive_datagram(self.now, VIEWER, &encode_feedback(&fb));
    }
}

#[test]
fn a_loss_or_stall_while_the_idr_is_on_its_way_asks_for_no_other() {
    for reason in [KeyframeReason::Loss, KeyframeReason::Stall] {
        let mut s = Sharer::new();
        s.run(10 * MS);
        assert!(s.idr.is_some());
        let before = s.keyframes();
        s.ask(reason);
        s.run(600 * MS);
        assert_eq!(s.keyframes(), before, "{reason:?}");
    }
}

#[test]
fn an_ltr_recovery_while_the_idr_is_on_its_way_asks_for_no_other() {
    let mut s = Sharer::new();
    s.run(10 * MS);
    let before = s.keyframes();
    s.engine.ltr_recovery(SHARE, VIEWER, s.now);
    s.run(600 * MS);
    assert_eq!(s.keyframes(), before);
}

#[test]
fn a_decoder_reset_still_gets_an_idr() {
    let mut s = Sharer::new();
    s.run(10 * MS);
    let before = s.keyframes();
    s.ask(KeyframeReason::DecoderReset);
    s.run(600 * MS);
    assert_eq!(s.keyframes(), before + 1);
}

#[test]
fn once_the_viewer_has_the_idr_a_new_loss_gets_one() {
    let mut s = Sharer::new();
    s.run(10 * MS);
    let before = s.keyframes();
    s.ack_idr();
    s.ask(KeyframeReason::Loss);
    s.run(600 * MS);
    assert_eq!(s.keyframes(), before + 1);
}
