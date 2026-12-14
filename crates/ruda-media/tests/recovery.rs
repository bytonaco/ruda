//! Codec and GPU failures: recreate and carry on within a budget of three
//! in ten seconds, then fail clearly and locally.

use ruda_media::{FakeFaults, MediaEngine, MediaEvent, ScriptedBackend};
use ruda_proto::{EndpointId, KeyframeReason, Preset, ShareId, ShareStatus};
use std::time::Duration;

const SHARE: ShareId = ShareId(9);
const OTHER: ShareId = ShareId(10);
const VIEWER: EndpointId = EndpointId([2; 32]);
const MS: Duration = Duration::from_millis(1);

/// A Sharer streaming to one Viewer, both on fake media with `faults`.
struct Pair {
    sharer: MediaEngine<ScriptedBackend>,
    viewer: MediaEngine<ScriptedBackend>,
    now: Duration,
    /// (frame id, keyframe) of everything sent.
    sent: Vec<(u64, bool)>,
    events: Vec<MediaEvent>,
}

impl Pair {
    fn new(faults: &FakeFaults) -> Self {
        let mut sharer = MediaEngine::new(ScriptedBackend::new(faults.clone()));
        let mut viewer = MediaEngine::new(ScriptedBackend::new(faults.clone()));
        sharer.start_share(SHARE, Preset::Balanced).unwrap();
        sharer.add_viewer(SHARE, VIEWER);
        viewer.watch(SHARE).unwrap();
        viewer.watch(OTHER).unwrap();
        Pair {
            sharer,
            viewer,
            now: Duration::ZERO,
            sent: Vec::new(),
            events: Vec::new(),
        }
    }

    fn run(&mut self, d: Duration) {
        let end = self.now + d;
        while self.now < end {
            self.now += 5 * MS;
            let _ = self.sharer.step(self.now);
            for (_, out) in self.sharer.outgoing(self.now) {
                let (header, _) = ruda_proto::decode_video_frame(&out.bytes).unwrap();
                self.sent.push((header.frame_id, header.is_keyframe()));
                self.viewer.receive(self.now, &out.bytes);
            }
            while let Some(e) = self.sharer.poll_event() {
                self.events.push(e);
            }
            while let Some(e) = self.viewer.poll_event() {
                if let MediaEvent::KeyframeNeeded { share_id, reason } = e {
                    assert_eq!(reason, KeyframeReason::DecoderReset);
                    if share_id == SHARE {
                        self.sharer
                            .keyframe_request(SHARE, VIEWER, reason, self.now);
                    }
                }
                self.events.push(e);
            }
        }
    }

    fn keyframes(&self) -> usize {
        self.sent.iter().filter(|(_, k)| *k).count()
    }

    fn shown(&self) -> u64 {
        self.viewer.display(SHARE).unwrap().stats().puts
    }
}

#[test]
fn an_encoder_error_is_recreated_and_the_next_frame_is_an_idr_with_ids_still_rising() {
    let faults = FakeFaults::new();
    let mut p = Pair::new(&faults);
    p.run(300 * MS);
    let keyframes = p.keyframes();
    faults.fail_encodes(1);
    p.run(300 * MS);
    assert!(p.sharer.share().is_some(), "the Share goes on");
    assert_eq!(p.keyframes(), keyframes + 1);
    assert!(p.sent.windows(2).all(|w| w[0].0 < w[1].0));
}

#[test]
fn three_encoder_errors_in_ten_seconds_recover_and_a_fourth_stops_the_share() {
    let faults = FakeFaults::new();
    let mut p = Pair::new(&faults);
    p.run(200 * MS);
    for _ in 0..3 {
        faults.fail_encodes(1);
        p.run(200 * MS);
    }
    assert!(p.sharer.share().is_some());
    faults.fail_encodes(1);
    p.run(200 * MS);
    assert!(p.sharer.share().is_none());
    assert!(p.events.iter().any(|e| matches!(
        e,
        MediaEvent::ShareFailed { share_id, .. } if *share_id == SHARE
    )));
    assert!(p.events.iter().any(|e| matches!(
        e,
        MediaEvent::ShareState(s) if s.state == ShareStatus::Ended
    )));
}

#[test]
fn encoder_attempts_older_than_ten_seconds_are_forgiven() {
    let faults = FakeFaults::new();
    let mut p = Pair::new(&faults);
    for _ in 0..6 {
        faults.fail_encodes(1);
        p.run(Duration::from_secs(4));
    }
    assert!(p.sharer.share().is_some());
}

#[test]
fn a_revoked_capture_stops_the_share_at_once_and_says_why() {
    let faults = FakeFaults::new();
    let mut p = Pair::new(&faults);
    p.run(200 * MS);
    faults.revoke_capture();
    p.run(50 * MS);
    assert!(p.sharer.share().is_none(), "no retry: the Share stops");
    assert!(p.events.iter().any(|e| matches!(
        e,
        MediaEvent::CaptureRevoked { share_id } if *share_id == SHARE
    )));
    assert!(
        !p.events
            .iter()
            .any(|e| matches!(e, MediaEvent::ShareFailed { .. })),
        "not an encoder failure"
    );
    assert!(p.events.iter().any(|e| matches!(
        e,
        MediaEvent::ShareState(s) if s.state == ShareStatus::Ended
    )));
}

#[test]
fn a_decoder_error_is_recreated_and_asks_for_an_idr() {
    let faults = FakeFaults::new();
    let mut p = Pair::new(&faults);
    p.run(300 * MS);
    let keyframes = p.keyframes();
    faults.fail_decodes(1);
    p.run(300 * MS);
    assert!(!p.viewer.decode_failed(SHARE));
    assert_eq!(p.keyframes(), keyframes + 1, "the IDR it asked for");
    let shown = p.shown();
    p.run(300 * MS);
    assert!(p.shown() > shown);
}

#[test]
fn a_decoder_that_keeps_failing_fails_only_its_tile_and_retry_brings_it_back() {
    let faults = FakeFaults::new();
    let mut p = Pair::new(&faults);
    p.run(200 * MS);
    faults.fail_decodes(1000);
    p.run(Duration::from_secs(4));
    faults.fail_decodes(0);
    assert!(p.viewer.decode_failed(SHARE));
    assert!(!p.viewer.decode_failed(OTHER));
    assert!(p.sharer.share().is_some(), "the Sharer is unaffected");

    p.viewer.retry(SHARE).unwrap();
    p.run(300 * MS);
    assert!(!p.viewer.decode_failed(SHARE));
    let shown = p.shown();
    p.run(300 * MS);
    assert!(p.shown() > shown);
}

#[test]
fn a_lost_device_recreates_capture_encoder_and_decoder_with_an_idr() {
    let faults = FakeFaults::new();
    let mut p = Pair::new(&faults);
    p.run(300 * MS);
    let keyframes = p.keyframes();
    let shown = p.shown();
    faults.lose_device();
    p.run(500 * MS);
    assert!(p.sharer.share().is_some());
    assert!(!p.viewer.decode_failed(SHARE));
    assert!(p.keyframes() > keyframes);
    assert!(p.shown() > shown + 3);
}

#[test]
fn a_device_lost_call_resubscribes_every_watched_share() {
    let faults = FakeFaults::new();
    let mut p = Pair::new(&faults);
    p.run(100 * MS);
    p.viewer.device_lost();
    let mut asked = Vec::new();
    while let Some(e) = p.viewer.poll_event() {
        if let MediaEvent::KeyframeNeeded { share_id, reason } = e {
            assert_eq!(reason, KeyframeReason::DecoderReset);
            asked.push(share_id);
        }
    }
    asked.sort();
    assert_eq!(asked, [SHARE, OTHER]);
}
