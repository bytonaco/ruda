//! Feedback through the media engine: Viewers report arrivals, the Sharer
//! turns them into its encoder bitrate.

use ruda_media::{FEEDBACK_INTERVAL, FakeBackend, MediaEngine, preset_bitrate, preset_floor};
use ruda_proto::{
    EndpointId, Feedback, FrameFlags, FrameReport, Preset, ShareId, VideoFrameHeader,
    decode_feedback, decode_video_frame, encode_feedback, encode_video_frame,
};
use ruda_transport::{Path, ReceivedFrame, Stats};
use std::time::Duration;

const SHARE: ShareId = ShareId(9);
const VIEWER: EndpointId = EndpointId([2; 32]);
const MS: Duration = Duration::from_millis(1);

fn frame(frame_id: u64, keyframe: bool) -> Vec<u8> {
    let header = VideoFrameHeader {
        share_id: SHARE,
        generation: 0,
        frame_id,
        layer: 0,
        flags: if keyframe {
            FrameFlags::KEYFRAME
        } else {
            FrameFlags::default()
        },
        capture_ts_us: 0,
        send_ts_us: 0,
    };
    encode_video_frame(&header, &[0; 100])
}

#[test]
fn a_viewer_reports_arrivals_every_50_ms_while_watching() {
    assert_eq!(FEEDBACK_INTERVAL, 50 * MS);
    let mut viewer = MediaEngine::new(FakeBackend);
    viewer.watch(SHARE).unwrap();
    // Nothing arrived yet: an empty report still says "still watching".
    let first = viewer.poll_feedback(Duration::ZERO);
    assert_eq!(first.len(), 1);
    let fb = decode_feedback(&first[0].1).unwrap();
    assert_eq!((first[0].0, fb.frames.len()), (SHARE, 0));

    viewer.receive(10 * MS, &frame(0, true));
    viewer.receive(40 * MS, &frame(1, false));
    assert!(viewer.poll_feedback(40 * MS).is_empty());
    let out = viewer.poll_feedback(50 * MS);
    let fb = decode_feedback(&out[0].1).unwrap();
    assert_eq!(fb.share_id, SHARE);
    assert_eq!(fb.seq, 2);
    assert_eq!(
        fb.frames,
        [
            FrameReport {
                frame_id: 0,
                bytes: frame(0, true).len() as u32,
                first_recv_us: 10_000,
                last_recv_us: 10_000,
            },
            FrameReport {
                frame_id: 1,
                bytes: frame(1, false).len() as u32,
                first_recv_us: 40_000,
                last_recv_us: 40_000,
            },
        ]
    );
    viewer.unwatch(SHARE);
    assert!(viewer.poll_feedback(SECOND).is_empty());
}

#[test]
fn a_viewer_reports_when_a_frames_first_and_last_bytes_arrived() {
    let mut viewer = MediaEngine::new(FakeBackend);
    viewer.watch(SHARE).unwrap();
    let bytes = frame(0, true);
    // Handed over at 45 ms: the first byte came at 10 ms, the last at 40.
    viewer.receive_frame(
        45 * MS,
        &ReceivedFrame {
            bytes: bytes.clone(),
            first_byte_ago: 35 * MS,
            last_byte_ago: 5 * MS,
        },
    );
    let out = viewer.poll_feedback(50 * MS);
    let fb = decode_feedback(&out.last().unwrap().1).unwrap();
    assert_eq!(
        fb.frames,
        [FrameReport {
            frame_id: 0,
            bytes: bytes.len() as u32,
            first_recv_us: 10_000,
            last_recv_us: 40_000,
        }]
    );
}

const SECOND: Duration = Duration::from_secs(1);

#[test]
fn a_long_gap_between_frames_is_reported_as_a_stall() {
    let mut viewer = MediaEngine::new(FakeBackend);
    viewer.watch(SHARE).unwrap();
    viewer.receive(Duration::ZERO, &frame(0, true));
    viewer.receive(33 * MS, &frame(1, false));
    viewer.receive(600 * MS, &frame(2, false));
    let out = viewer.poll_feedback(600 * MS);
    assert_eq!(decode_feedback(&out[0].1).unwrap().stalls, 1);
}

/// Runs a Sharer for `d` from `start`, its single Viewer's frames
/// arriving `queue(i)` after they were sent; Feedback every 50 ms.
fn run_sharer(
    sharer: &mut MediaEngine<FakeBackend>,
    start: Duration,
    d: Duration,
    queue: impl Fn(u64) -> Duration,
) {
    let mut pending: Vec<FrameReport> = Vec::new();
    let mut now = start;
    while now < start + d {
        sharer.step(now).unwrap();
        for (_, out) in sharer.outgoing(now) {
            let (h, _) = decode_video_frame(&out.bytes).unwrap();
            let at = (now + 20 * MS + queue(h.frame_id)).as_micros() as u64;
            pending.push(FrameReport {
                frame_id: h.frame_id,
                bytes: out.bytes.len() as u32,
                first_recv_us: at,
                last_recv_us: at,
            });
        }
        if (now - start).as_millis().is_multiple_of(50) {
            let now_us = now.as_micros() as u64;
            let (arrived, later) = pending.drain(..).partition(|f| f.last_recv_us <= now_us);
            pending = later;
            let seq = (now.as_millis() / 50) as u32 + 1;
            let fb = Feedback {
                share_id: SHARE,
                generation: 0,
                seq,
                stalls: 0,
                frames: arrived,
            };
            sharer.receive_datagram(now, VIEWER, &encode_feedback(&fb));
        }
        now += 5 * MS;
    }
}

#[test]
fn a_growing_queue_lowers_the_encoder_bitrate_without_an_idr() {
    let mut sharer = MediaEngine::new(FakeBackend);
    sharer.start_share(SHARE, Preset::Balanced).unwrap();
    sharer.add_viewer(SHARE, VIEWER);
    let handle = sharer.share().unwrap();
    run_sharer(&mut sharer, Duration::ZERO, 2 * SECOND, |_| Duration::ZERO);
    assert_eq!(handle.bitrate(), preset_bitrate(Preset::Balanced));
    let keyframes = handle.keyframes();
    // Each frame waits 15 ms longer than the one before.
    run_sharer(&mut sharer, 2 * SECOND, SECOND, |i| {
        15 * MS * (i.saturating_sub(60) as u32)
    });
    let rate = handle.bitrate();
    assert!(rate < preset_bitrate(Preset::Balanced), "{rate}");
    assert!(rate >= preset_floor(Preset::Balanced), "{rate}");
    assert_eq!(handle.keyframes(), keyframes);
    assert_eq!(handle.state().fps, 30);
}

#[test]
fn a_path_change_drops_the_share_to_the_floor_without_an_idr() {
    let mut sharer = MediaEngine::new(FakeBackend);
    sharer.start_share(SHARE, Preset::Balanced).unwrap();
    sharer.add_viewer(SHARE, VIEWER);
    let handle = sharer.share().unwrap();
    run_sharer(&mut sharer, Duration::ZERO, SECOND, |_| Duration::ZERO);
    let keyframes = handle.keyframes();
    let stats = |path| Stats {
        rtt: 40 * MS,
        delivered_bytes: 0,
        resets: 0,
        superseded: 0,
        path,
    };
    sharer.link_stats(SECOND, VIEWER, stats(Path::Direct));
    sharer.link_stats(SECOND, VIEWER, stats(Path::Relayed));
    assert_eq!(handle.bitrate(), preset_floor(Preset::Balanced));
    run_sharer(&mut sharer, SECOND, SECOND, |_| Duration::ZERO);
    assert!(handle.bitrate() > preset_floor(Preset::Balanced));
    assert_eq!(handle.keyframes(), keyframes);
}
