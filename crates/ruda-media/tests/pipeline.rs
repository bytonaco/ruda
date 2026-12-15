use ruda_capture::GpuFrame;
use ruda_capture::fake::FakeCapture;
use ruda_codec::fake::{FakeDecoder, FakeEncoder};
use ruda_media::{Share, ShareReceiver, ViewerSender, priority};
use ruda_proto::{Delivery, EndpointId, Preset, ShareId, decode_video_frame};
use ruda_transport::Priority;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MS: Duration = Duration::from_millis(1);
const SHARE: ShareId = ShareId(5);

fn viewer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn share() -> Share<FakeCapture, FakeEncoder> {
    Share::new(
        SHARE,
        Preset::Balanced,
        FakeCapture::new(30),
        FakeEncoder::default(),
    )
}

#[test]
fn share_state_describes_the_live_share() {
    let s = share();
    let state = s.handle().state();
    assert_eq!(state.share_id, SHARE);
    assert_eq!((state.width, state.height, state.fps), (2560, 1440, 30));
    assert_eq!(state.preset, Preset::Balanced);
}

#[test]
fn one_encode_fans_out_to_every_viewer() {
    let mut s = share();
    let a = s.handle().add_viewer(viewer(1));
    let b = s.handle().add_viewer(viewer(2));
    s.step(Duration::ZERO).unwrap();
    let fa = a.take(MS).expect("frame for a");
    let fb = b.take(MS).expect("frame for b");
    assert!(Arc::ptr_eq(&fa, &fb));
    assert!(fa.keyframe);
}

#[test]
fn removed_viewer_gets_nothing_more() {
    let mut s = share();
    let a = s.handle().add_viewer(viewer(1));
    s.handle().remove_viewer(viewer(1));
    s.step(Duration::ZERO).unwrap();
    assert!(a.take(MS).is_none());
    assert!(a.is_closed());
}

#[test]
fn subscribing_asks_for_an_idr() {
    let mut s = share();
    let a = s.handle().add_viewer(viewer(1));
    let mut keys = Vec::new();
    for t in (0..2000).step_by(5) {
        if t == 700 {
            s.handle().add_viewer(viewer(2));
        }
        s.step(MS * t).unwrap();
        if let Some(f) = a.take(MS * t) {
            keys.push((f.frame_id, f.keyframe));
        }
    }
    let idrs: Vec<_> = keys.iter().filter(|(_, k)| *k).map(|(id, _)| *id).collect();
    // 30 fps: the frame at 700 ms is frame 21.
    assert_eq!(idrs, [0, 21]);
    assert_eq!(s.handle().keyframes(), 2);
}

#[test]
fn priority_puts_keyframes_first_and_base_before_enhancement() {
    let mut s = share();
    let a = s.handle().add_viewer(viewer(1));
    let mut prios = Vec::new();
    for t in [0, 34, 67] {
        s.step(MS * t).unwrap();
        prios.push(priority(&a.take(MS * t).unwrap()));
    }
    assert_eq!(
        prios,
        [Priority::Keyframe, Priority::Enhancement, Priority::Base]
    );
}

#[test]
fn sender_waits_for_a_keyframe_then_receiver_decodes_every_frame() {
    let mut s = share();
    s.handle().add_viewer(viewer(1));
    // Viewer 2 joins mid-stream: deltas until the next IDR are not sent.
    s.step(Duration::ZERO).unwrap();
    let slot = s.handle().add_viewer(viewer(2));
    let mut sender = ViewerSender::new(&s.handle(), slot);
    let mut receiver = ShareReceiver::new(SHARE, FakeDecoder::default());
    let mut shown = Vec::new();
    for t in (34..1200).step_by(5) {
        let now = MS * t;
        s.step(now).unwrap();
        if let Some(out) = sender.poll(now) {
            let out = receiver.receive(now, &out.bytes);
            assert_eq!(out.keyframe_needed, None);
        }
        if let Some(GpuFrame::Fake { frame_id, .. }) = receiver.display().take(now) {
            shown.push(frame_id);
        }
    }
    // First IDR for viewer 2 is merged to 500 ms after frame 0: frame 15.
    assert_eq!(shown.first(), Some(&15));
    assert!(shown.windows(2).all(|w| w[1] == w[0] + 1));
    assert_eq!(receiver.decode_errors(), 0);
}

#[test]
fn frames_carry_the_share_header() {
    let mut s = share();
    let slot = s.handle().add_viewer(viewer(1));
    let mut sender = ViewerSender::new(&s.handle(), slot);
    s.step(10 * MS).unwrap();
    let sent = sender.poll(12 * MS).unwrap();
    assert_eq!(sent.priority(), Priority::Keyframe);
    let (h, _) = decode_video_frame(&sent.bytes).unwrap();
    assert_eq!(h.share_id, SHARE);
    assert_eq!(h.frame_id, 0);
    assert!(h.is_keyframe());
    assert_eq!((h.capture_ts_us, h.send_ts_us), (0, 12_000));
}

#[test]
fn receiver_drops_frames_of_other_shares_and_older_generations() {
    let mut s = share();
    let slot = s.handle().add_viewer(viewer(1));
    let mut sender = ViewerSender::new(&s.handle(), slot);
    s.step(Duration::ZERO).unwrap();
    let bytes = sender.poll(Duration::ZERO).unwrap().bytes;
    let mut other = ShareReceiver::new(ShareId(6), FakeDecoder::default());
    other.receive(MS, &bytes);
    assert!(other.display().take(MS).is_none());
    let mut newer = ShareReceiver::new(SHARE, FakeDecoder::default());
    newer.set_generation(1);
    newer.receive(MS, &bytes);
    assert!(newer.display().take(MS).is_none());
}

#[test]
fn capture_and_encode_run_on_their_own_threads() {
    let s = share();
    let handle = s.handle();
    let slot = handle.add_viewer(viewer(1));
    let start = Instant::now();
    let running = s.spawn(Arc::new(move || start.elapsed()));
    let first = slot.wait_take(Duration::from_secs(2), || start.elapsed());
    let second = slot.wait_take(Duration::from_secs(2), || start.elapsed());
    running.stop();
    assert!(first.expect("a frame").keyframe);
    assert!(second.expect("another frame").frame_id > 0);
}

/// Runs the Share for 1 s at 30 fps, passing what `sender` yields to a
/// receiver; returns the (frame id, layer) of each frame sent.
fn sent_for_a_second(
    s: &mut Share<FakeCapture, FakeEncoder>,
    sender: &mut ViewerSender,
    receiver: &mut ShareReceiver<FakeDecoder>,
    from: u32,
) -> Vec<(u64, u8)> {
    let mut sent = Vec::new();
    for t in (from..from + 1000).step_by(5) {
        let now = MS * t;
        s.step(now).unwrap();
        if let Some(out) = sender.poll(now) {
            let (h, _) = decode_video_frame(&out.bytes).unwrap();
            sent.push((h.frame_id, h.layer));
            assert_eq!(receiver.receive(now, &out.bytes).keyframe_needed, None);
        }
    }
    sent
}

#[test]
fn a_weak_viewer_gets_the_base_layer_and_a_paused_one_nothing_until_an_idr() {
    let mut s = share();
    let slot = s.handle().add_viewer(viewer(1));
    let mut sender = ViewerSender::new(&s.handle(), slot);
    let mut receiver = ShareReceiver::new(SHARE, FakeDecoder::default());
    let full = sent_for_a_second(&mut s, &mut sender, &mut receiver, 0);
    assert!(full.iter().any(|(_, l)| *l == 1));

    sender.set_delivery(Delivery::Weak);
    let weak = sent_for_a_second(&mut s, &mut sender, &mut receiver, 1000);
    assert!((14..=16).contains(&weak.len()), "{weak:?}");
    assert!(weak.iter().all(|(_, l)| *l == 0));

    sender.set_delivery(Delivery::Paused);
    assert!(sent_for_a_second(&mut s, &mut sender, &mut receiver, 2000).is_empty());

    // Resubscribed: nothing until the IDR it asks for, then base layer.
    sender.set_delivery(Delivery::Weak);
    let resumed = sent_for_a_second(&mut s, &mut sender, &mut receiver, 3000);
    assert!(resumed.is_empty());
    s.handle().request_keyframe();
    let resumed = sent_for_a_second(&mut s, &mut sender, &mut receiver, 4000);
    assert!(!resumed.is_empty());
    assert_eq!(receiver.decode_errors(), 0);
}

#[test]
fn a_probe_is_reported_but_never_decoded() {
    let mut s = share();
    let slot = s.handle().add_viewer(viewer(1));
    let sender = ViewerSender::new(&s.handle(), slot);
    s.step(Duration::ZERO).unwrap();
    let probe = sender.probe(5 * MS, 1 << 63, 6_000);
    assert_eq!(probe.frame_id, 1 << 63);
    assert_eq!(probe.priority(), Priority::Base);
    let (h, payload) = decode_video_frame(&probe.bytes).unwrap();
    assert!(h.is_probe() && !h.is_keyframe());
    assert_eq!(payload.len(), 6_000);
    let mut receiver = ShareReceiver::new(SHARE, FakeDecoder::default());
    let out = receiver.receive(6 * MS, &probe.bytes);
    assert_eq!(out.keyframe_needed, None);
    assert!(receiver.display().take(6 * MS).is_none());
    assert_eq!(receiver.decode_errors(), 0);
}

/// A decoder like VideoToolbox's: its frames say nothing of when they were
/// captured.
struct Unstamped;

impl ruda_codec::Decoder for Unstamped {
    fn decode(&mut self, _: &[u8]) -> Result<GpuFrame, ruda_codec::Error> {
        Ok(GpuFrame::Fake {
            frame_id: 0,
            capture_ts_us: 0,
            picture: 0,
        })
    }
}

#[test]
fn decoded_frames_carry_the_capture_time_of_their_header() {
    let mut s = share();
    let slot = s.handle().add_viewer(viewer(1));
    let mut sender = ViewerSender::new(&s.handle(), slot);
    s.step(40 * MS).unwrap();
    let out = sender.poll(42 * MS).unwrap();
    let (h, _) = decode_video_frame(&out.bytes).unwrap();
    let mut receiver = ShareReceiver::new(SHARE, Unstamped);
    receiver.receive(50 * MS, &out.bytes);
    let frame = receiver.display().take(50 * MS).unwrap();
    assert_eq!(frame.capture_ts_us(), h.capture_ts_us);
    assert_ne!(h.capture_ts_us, 0);
}

fn ltr_share() -> Share<FakeCapture, FakeEncoder> {
    Share::new(
        SHARE,
        Preset::Balanced,
        FakeCapture::new(30),
        FakeEncoder::default().with_ltr(),
    )
}

/// Runs a Sharer and one Viewer for `until` ms, dropping the frames
/// `lose` picks before the receiver sees them. Acks and recovery requests
/// go back at once. Returns the ids shown and the receiver's requests.
fn run_lossy(
    s: &mut Share<FakeCapture, FakeEncoder>,
    until: u32,
    lose: impl Fn(&ruda_proto::VideoFrameHeader) -> bool,
) -> (Vec<u64>, Vec<ruda_media::ReceiveOutcome>) {
    let slot = s.handle().add_viewer(viewer(1));
    let mut sender = ViewerSender::new(&s.handle(), slot);
    let mut receiver = ShareReceiver::new(SHARE, FakeDecoder::default());
    let (mut shown, mut asked) = (Vec::new(), Vec::new());
    for t in (0..until).step_by(5) {
        let now = MS * t;
        s.step(now).unwrap();
        let Some(out) = sender.poll(now) else {
            continue;
        };
        let (h, _) = decode_video_frame(&out.bytes).unwrap();
        if lose(&h) {
            continue;
        }
        let o = receiver.receive(now, &out.bytes);
        if let Some(id) = o.ltr_ack {
            s.handle().ltr_ack(viewer(1), id);
        }
        if o.ltr_recovery.is_some() {
            s.handle().ltr_recovery();
        }
        if o.keyframe_needed.is_some() {
            s.handle().request_keyframe();
        }
        if o.keyframe_needed.is_some() || o.ltr_recovery.is_some() {
            asked.push(o);
        }
        if let Some(GpuFrame::Fake { frame_id, .. }) = receiver.display().take(now) {
            shown.push(frame_id);
        }
    }
    (shown, asked)
}

#[test]
fn lost_base_frame_recovers_with_an_ltr_p_frame_not_an_idr() {
    let mut s = ltr_share();
    // Frame 20 is a base frame (even, after the IDR at 0).
    let (shown, asked) = run_lossy(&mut s, 2_000, |h| h.frame_id == 20);
    assert_eq!(asked.len(), 1);
    assert!(asked[0].ltr_recovery.is_some());
    assert_eq!(s.handle().keyframes(), 1, "no IDR after the first");
    assert_eq!(s.handle().ltr_recoveries(), 1);
    // Frames referring to the lost one are not shown; the rest are.
    assert!(!shown.contains(&20) && !shown.contains(&21));
    assert!(shown.contains(&19) && shown.last() > Some(&50));
}

#[test]
fn lost_base_frame_without_ltr_recovers_with_one_loss_idr() {
    let mut s = share();
    let (shown, asked) = run_lossy(&mut s, 2_000, |h| h.frame_id == 20);
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].keyframe_needed,
        Some(ruda_proto::KeyframeReason::Loss)
    );
    assert_eq!(s.handle().keyframes(), 2);
    assert_eq!(s.handle().ltr_recoveries(), 0);
    assert!(shown.last() > Some(&50));
}

#[test]
fn lost_enhancement_frames_need_no_recovery() {
    let mut s = ltr_share();
    let (shown, asked) = run_lossy(&mut s, 2_000, |h| h.layer == 1 && h.frame_id % 4 == 1);
    assert!(asked.is_empty());
    assert_eq!(s.handle().keyframes(), 1);
    assert_eq!(s.handle().ltr_recoveries(), 0);
    assert!(shown.contains(&3) && !shown.contains(&5));
}

#[test]
fn recovery_refers_only_to_ltr_frames_every_viewer_acked() {
    let mut s = ltr_share();
    let h = s.handle();
    h.add_viewer(viewer(1));
    h.add_viewer(viewer(2));
    for t in (0..400).step_by(5) {
        s.step(MS * t).unwrap();
    }
    // Only viewer 1 acked the IDR: no common LTR, so an IDR instead.
    h.ltr_ack(viewer(1), 0);
    h.ltr_recovery();
    for t in (400..1000).step_by(5) {
        s.step(MS * t).unwrap();
    }
    assert_eq!((h.ltr_recoveries(), h.keyframes()), (0, 2));
}

#[test]
fn a_paused_viewer_does_not_count_towards_the_common_ltr_frame() {
    let mut s = ltr_share();
    let h = s.handle();
    h.add_viewer(viewer(1));
    h.add_viewer(viewer(2));
    for t in (0..400).step_by(5) {
        s.step(MS * t).unwrap();
    }
    h.pause_viewer(viewer(2));
    h.ltr_ack(viewer(1), 0);
    h.ltr_recovery();
    for t in (400..1000).step_by(5) {
        s.step(MS * t).unwrap();
    }
    assert_eq!((h.ltr_recoveries(), h.keyframes()), (1, 1));
}

#[test]
fn a_viewer_leaving_paused_counts_again_from_its_fresh_idr() {
    let mut s = ltr_share();
    let h = s.handle();
    h.add_viewer(viewer(1));
    let slot = h.add_viewer(viewer(2));
    for t in (0..400).step_by(5) {
        s.step(MS * t).unwrap();
    }
    h.pause_viewer(viewer(2));
    let after = h.resume_viewer(viewer(2));
    assert_eq!(after, Some(0));
    let mut idr = None;
    for t in (400..1000).step_by(5) {
        s.step(MS * t).unwrap();
        if let Some(f) = slot.take(MS * t)
            && f.keyframe
        {
            idr = Some(f.frame_id);
        }
    }
    let idr = idr.expect("leaving Paused asks for an IDR");
    assert_eq!(h.keyframes(), 2);
    // Only viewer 1 acked the fresh IDR: viewer 2 counts again, so an IDR.
    h.ltr_ack(viewer(1), idr);
    h.ltr_recovery();
    for t in (1000..1600).step_by(5) {
        s.step(MS * t).unwrap();
    }
    assert_eq!((h.ltr_recoveries(), h.keyframes()), (0, 3));
}

#[test]
fn a_viewer_leaving_paused_starts_at_an_idr_newer_than_its_resume() {
    let mut s = ltr_share();
    let h = s.handle();
    let slot = h.add_viewer(viewer(1));
    let mut sender = ViewerSender::new(&h, slot);
    // The first IDR waits in the slot, unsent.
    s.step(Duration::ZERO).unwrap();
    sender.set_delivery(Delivery::Paused);
    h.pause_viewer(viewer(1));
    sender.set_delivery(Delivery::Full);
    sender.start_after(h.resume_viewer(viewer(1)));
    assert_eq!(sender.poll(MS), None, "the IDR before the resume");
    let mut first = None;
    for t in (5..1000).step_by(5) {
        s.step(MS * t).unwrap();
        if let Some(out) = sender.poll(MS * t) {
            first.get_or_insert(decode_video_frame(&out.bytes).unwrap().0);
        }
    }
    let first = first.expect("a fresh IDR");
    assert!(first.is_keyframe() && first.frame_id > 0);
}
