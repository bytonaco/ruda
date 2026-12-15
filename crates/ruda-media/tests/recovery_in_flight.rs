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
    /// Every frame sent, oldest first.
    sent: Vec<(u64, FrameKind)>,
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
            sent: Vec::new(),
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
                self.sent.push((out.frame_id, out.kind));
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
        self.report(&[self.idr.unwrap()]);
    }

    /// The Viewer reports it received `frames`.
    fn report(&mut self, frames: &[u64]) {
        let fb = Feedback {
            share_id: SHARE,
            generation: self.engine.share().unwrap().state().generation,
            seq: 1,
            stalls: 0,
            frames: frames
                .iter()
                .map(|&frame_id| FrameReport {
                    frame_id,
                    bytes: 1000,
                    first_recv_us: 0,
                    last_recv_us: 1000,
                })
                .collect(),
        };
        self.engine
            .receive_datagram(self.now, VIEWER, &encode_feedback(&fb));
    }

    /// The first `n` base frames sent after the newest IDR.
    fn base_after_idr(&self, n: usize) -> Vec<u64> {
        let idr = self.idr.unwrap();
        let base: Vec<u64> = self
            .sent
            .iter()
            .filter(|(id, kind)| *id > idr && *kind == FrameKind::Base)
            .map(|(id, _)| *id)
            .take(n)
            .collect();
        assert_eq!(base.len(), n, "too few base frames sent");
        base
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
    s.ack_idr();
    s.run(600 * MS);
    // A second IDR, so the Viewer has decoded frames before it.
    s.ask(KeyframeReason::DecoderReset);
    s.run(40 * MS);
    let before = s.keyframes();
    let last_good = s.idr.unwrap() - 1;
    s.engine.ltr_recovery(SHARE, VIEWER, last_good, s.now);
    s.run(600 * MS);
    assert_eq!(s.keyframes(), before);
}

#[test]
fn an_ltr_recovery_from_past_the_idr_gets_an_answer() {
    // The Viewer decoded the IDR, so the IDR cannot repair what it lost
    // after it, though no Feedback has said so yet.
    let mut s = Sharer::new();
    s.run(10 * MS);
    let before = s.keyframes();
    let last_good = s.idr.unwrap();
    s.engine.ltr_recovery(SHARE, VIEWER, last_good, s.now);
    s.run(600 * MS);
    assert_eq!(s.keyframes(), before + 1);
}

#[test]
fn a_loss_of_a_frame_sent_after_the_idr_gets_another() {
    // The loss reaches the Sharer before the Feedback that shows the IDR
    // arrived and the base frame after it did not.
    let mut s = Sharer::new();
    s.run(10 * MS);
    s.run(200 * MS);
    let before = s.keyframes();
    let base = s.base_after_idr(2);
    s.ask(KeyframeReason::Loss);
    s.run(20 * MS);
    s.report(&[s.idr.unwrap(), base[1]]);
    s.run(600 * MS);
    assert_eq!(s.keyframes(), before + 1);
}

#[test]
fn a_loss_the_idr_answers_asks_for_no_other_once_it_arrives() {
    // The loss came before the IDR: once it is in, with every frame sent
    // after it, nothing more is needed.
    let mut s = Sharer::new();
    s.run(10 * MS);
    s.run(200 * MS);
    let before = s.keyframes();
    let base = s.base_after_idr(2);
    s.ask(KeyframeReason::Loss);
    s.run(20 * MS);
    s.report(&[s.idr.unwrap(), base[0], base[1]]);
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
