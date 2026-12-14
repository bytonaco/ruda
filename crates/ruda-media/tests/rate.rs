//! `RateController`: delay-based estimates per Viewer from Feedback and
//! transport stats, driven over a modelled bottleneck link.

use proptest::prelude::*;
use ruda_media::{RateController, preset_floor};
use ruda_proto::{EndpointId, Feedback, FrameReport, Preset, ShareId};
use ruda_transport::{Path, Stats};
use std::time::Duration;

const MS: Duration = Duration::from_millis(1);
const SECOND: Duration = Duration::from_secs(1);
const TARGET: u32 = 5_000_000;
const FLOOR: u32 = 1_500_000;
const FPS: u64 = 30;

fn viewer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

/// One Viewer behind a FIFO bottleneck of `capacity` bits per second.
struct Link {
    id: EndpointId,
    capacity: Option<u64>,
    delay: Duration,
    path: Path,
    resets: u64,
    /// Every odd frame is reset before it arrives, as an enhancement frame
    /// a newer one replaced. Not counted in `resets`.
    shed_odd: bool,
    /// When the bottleneck is next free.
    busy_until: Duration,
    /// Arrivals not yet reported.
    pending: Vec<FrameReport>,
    seq: u32,
    last_feedback: Duration,
    /// Longest time any frame spent queued at the bottleneck.
    max_queue: Duration,
}

impl Link {
    fn new(n: u8, capacity: Option<u64>) -> Self {
        Link {
            id: viewer(n),
            capacity,
            delay: 20 * MS,
            path: Path::Direct,
            resets: 0,
            shed_odd: false,
            busy_until: Duration::ZERO,
            pending: Vec::new(),
            seq: 0,
            last_feedback: Duration::ZERO,
            max_queue: Duration::ZERO,
        }
    }

    fn stats(&self) -> Stats {
        Stats {
            rtt: self.delay * 2,
            delivered_bytes: 0,
            resets: self.resets,
            superseded: 0,
            path: self.path,
        }
    }
}

/// Sends a frame sized for the controller's bitrate every frame interval
/// over each link, with Feedback every 50 ms, for `d` from `start`.
fn run(rc: &mut RateController, links: &mut [Link], start: Duration, d: Duration) -> Duration {
    let interval = SECOND / FPS as u32;
    let mut now = start;
    let mut frame_id = start.as_micros() as u64 / interval.as_micros() as u64;
    while now < start + d {
        let bytes = (u64::from(rc.bitrate()) / 8 / FPS) as u32;
        for link in links.iter_mut() {
            rc.on_sent(link.id, frame_id, bytes as usize, now);
            if link.shed_odd && frame_id % 2 == 1 {
                continue;
            }
            let wire = link.capacity.map_or(Duration::ZERO, |c| {
                Duration::from_secs_f64(f64::from(bytes) * 8.0 / c as f64)
            });
            let begin = now.max(link.busy_until);
            link.max_queue = link.max_queue.max(begin - now);
            link.busy_until = begin + wire;
            let arrival = (link.busy_until + link.delay).as_micros() as u64;
            link.pending.push(FrameReport {
                frame_id,
                bytes,
                first_recv_us: arrival,
                last_recv_us: arrival,
            });
        }
        frame_id += 1;
        let next = now + interval;
        // Feedback goes out every 50 ms with what has arrived by then.
        while let Some(link) = links.iter_mut().find(|l| l.last_feedback + 50 * MS <= next) {
            let at = link.last_feedback + 50 * MS;
            link.last_feedback = at;
            let at_us = at.as_micros() as u64;
            let (arrived, later) = link
                .pending
                .drain(..)
                .partition(|f| f.last_recv_us <= at_us);
            link.pending = later;
            link.seq += 1;
            let fb = Feedback {
                share_id: ShareId(1),
                generation: 0,
                seq: link.seq,
                stalls: 0,
                frames: arrived,
            };
            let stats = link.stats();
            rc.on_stats(link.id, at + link.delay, &stats);
            rc.on_feedback(link.id, at + link.delay, &fb);
        }
        now = next;
    }
    now
}

fn controller(links: &[Link]) -> RateController {
    let mut rc = RateController::new(TARGET, FLOOR);
    for l in links {
        rc.add_viewer(l.id);
    }
    rc
}

#[test]
fn floors_follow_the_preset_table() {
    assert_eq!(preset_floor(Preset::Smooth), 3_000_000);
    assert_eq!(preset_floor(Preset::Balanced), 1_500_000);
    assert_eq!(preset_floor(Preset::Light), 500_000);
    // Custom: about 35% of its target.
    assert_eq!(preset_floor(Preset::Custom), 1_750_000);
}

#[test]
fn without_viewers_the_preset_target_applies() {
    let rc = RateController::new(TARGET, FLOOR);
    assert_eq!(rc.bitrate(), TARGET);
}

#[test]
fn a_clear_path_keeps_the_preset_target() {
    let mut links = [Link::new(1, None)];
    let mut rc = controller(&links);
    run(&mut rc, &mut links, Duration::ZERO, 10 * SECOND);
    assert_eq!(rc.bitrate(), TARGET);
    assert_eq!(rc.estimate(links[0].id), Some(TARGET));
}

#[test]
fn a_capped_path_settles_below_its_capacity_without_a_standing_queue() {
    let mut links = [Link::new(1, Some(3_000_000))];
    let mut rc = controller(&links);
    let now = run(&mut rc, &mut links, Duration::ZERO, 10 * SECOND);
    links[0].max_queue = Duration::ZERO;
    run(&mut rc, &mut links, now, 10 * SECOND);
    let rate = rc.bitrate();
    assert!((1_800_000..=3_000_000).contains(&rate), "{rate}");
    assert!(links[0].max_queue < 150 * MS, "{:?}", links[0].max_queue);
}

#[test]
fn the_slowest_viewer_sets_the_encoder_bitrate() {
    let mut links = [Link::new(1, None), Link::new(2, Some(2_500_000))];
    let mut rc = controller(&links);
    run(&mut rc, &mut links, Duration::ZERO, 10 * SECOND);
    let slow = rc.estimate(links[1].id).unwrap();
    assert!(slow < 2_500_000, "{slow}");
    assert_eq!(rc.estimate(links[0].id), Some(TARGET));
    assert_eq!(rc.bitrate(), slow);
}

#[test]
fn a_viewer_below_the_floor_holds_the_encoder_at_the_floor() {
    let mut links = [Link::new(1, Some(800_000))];
    let mut rc = controller(&links);
    run(&mut rc, &mut links, Duration::ZERO, 10 * SECOND);
    assert!(rc.estimate(links[0].id).unwrap() < FLOOR);
    assert_eq!(rc.bitrate(), FLOOR);
}

#[test]
fn removing_the_slow_viewer_restores_the_others_rate() {
    let mut links = [Link::new(1, None), Link::new(2, Some(2_500_000))];
    let mut rc = controller(&links);
    run(&mut rc, &mut links, Duration::ZERO, 10 * SECOND);
    rc.remove_viewer(links[1].id);
    assert_eq!(rc.bitrate(), TARGET);
}

#[test]
fn a_path_change_restarts_at_the_floor_and_ramps_up() {
    let mut links = [Link::new(1, None)];
    let mut rc = controller(&links);
    let now = run(&mut rc, &mut links, Duration::ZERO, 5 * SECOND);
    assert_eq!(rc.bitrate(), TARGET);
    links[0].path = Path::Relayed;
    rc.on_stats(links[0].id, now, &links[0].stats());
    assert_eq!(rc.estimate(links[0].id), Some(FLOOR));
    let now = run(&mut rc, &mut links, now, SECOND);
    let ramping = rc.bitrate();
    assert!(ramping > FLOOR && ramping < TARGET, "{ramping}");
    run(&mut rc, &mut links, now, 5 * SECOND);
    assert_eq!(rc.bitrate(), TARGET);
}

#[test]
fn frames_reset_on_deadline_cut_the_estimate() {
    let mut links = [Link::new(1, None)];
    let mut rc = controller(&links);
    let now = run(&mut rc, &mut links, Duration::ZERO, 2 * SECOND);
    links[0].resets += 3;
    rc.on_stats(links[0].id, now, &links[0].stats());
    assert!(rc.estimate(links[0].id).unwrap() < TARGET);
}

#[test]
fn frames_that_never_arrive_while_newer_ones_do_cut_the_estimate() {
    // No queue builds, so the delay trend sees nothing; half the frames
    // are shed, so the Viewer receives about 2.5 of 5 Mbps.
    let mut links = [Link::new(1, None)];
    let mut rc = controller(&links);
    let now = run(&mut rc, &mut links, Duration::ZERO, 2 * SECOND);
    assert_eq!(rc.estimate(links[0].id), Some(TARGET));
    links[0].shed_odd = true;
    run(&mut rc, &mut links, now, SECOND);
    let estimate = rc.estimate(links[0].id).unwrap();
    assert!(estimate < 3_000_000, "{estimate}");
}

#[test]
fn feedback_for_unknown_viewers_or_frames_is_ignored() {
    let mut rc = RateController::new(TARGET, FLOOR);
    let fb = Feedback {
        share_id: ShareId(1),
        generation: 0,
        seq: 1,
        stalls: 3,
        frames: vec![FrameReport {
            frame_id: 9,
            bytes: 100,
            first_recv_us: 1,
            last_recv_us: 2,
        }],
    };
    rc.on_feedback(viewer(9), SECOND, &fb);
    rc.add_viewer(viewer(1));
    rc.on_feedback(viewer(1), SECOND, &fb);
    assert_eq!(rc.bitrate(), TARGET);
}

fn ack(rc: &mut RateController, v: EndpointId, seq: u32, frame_id: u64, now: Duration) {
    let at = now.as_micros() as u64;
    let fb = Feedback {
        share_id: ShareId(1),
        generation: 0,
        seq,
        stalls: 0,
        frames: vec![FrameReport {
            frame_id,
            bytes: 1_000,
            first_recv_us: at,
            last_recv_us: at,
        }],
    };
    rc.on_feedback(v, now, &fb);
}

#[test]
fn queueing_delay_is_how_long_the_oldest_unacknowledged_frame_waited() {
    let mut rc = RateController::new(TARGET, FLOOR);
    let v = viewer(1);
    rc.add_viewer(v);
    rc.on_stats(v, Duration::ZERO, &Link::new(1, None).stats());
    // Each frame acknowledged 40 ms (the round trip) later: no queue.
    for i in 0..30u64 {
        let t = MS * (i as u32 * 33);
        rc.on_sent(v, i, 1_000, t);
        ack(&mut rc, v, i as u32 + 1, i, t + 40 * MS);
        assert_eq!(rc.queue_delay(v, t + 40 * MS), Some(Duration::ZERO));
    }
    // Frames from 1 s on are never acknowledged: they wait ever longer.
    for i in 30..60u64 {
        rc.on_sent(v, i, 1_000, MS * (i as u32 * 33));
    }
    // 1 s after frame 30 left, less the round trip and a Feedback interval.
    let sent = MS * 990;
    assert_eq!(
        rc.queue_delay(v, sent + SECOND),
        Some(SECOND - 40 * MS - 50 * MS)
    );
    // One arrives late: the wait restarts from the frame after it.
    ack(&mut rc, v, 99, 45, sent + SECOND);
    // Frame 46 left at 1518 ms: 1990 - 1518 - 90.
    assert_eq!(rc.queue_delay(v, sent + SECOND), Some(382 * MS));
    assert_eq!(rc.queue_delay(viewer(2), SECOND), None);
}

#[test]
fn a_path_gone_dark_halves_on_each_reset_instead_of_trusting_old_arrivals() {
    let mut rc = RateController::new(TARGET, FLOOR);
    let v = viewer(1);
    rc.add_viewer(v);
    let mut stats = Link::new(1, None).stats();
    rc.on_stats(v, Duration::ZERO, &stats);
    for i in 0..30u64 {
        let t = MS * (i as u32 * 33);
        rc.on_sent(v, i, 20_000, t);
        let at = (t + 40 * MS).as_micros() as u64;
        let fb = Feedback {
            share_id: ShareId(1),
            generation: 0,
            seq: i as u32 + 1,
            stalls: 0,
            frames: vec![FrameReport {
                frame_id: i,
                bytes: 20_000,
                first_recv_us: at,
                last_recv_us: at,
            }],
        };
        rc.on_feedback(v, t + 40 * MS, &fb);
    }
    let before = rc.estimate(v).unwrap();
    // From 1 s on nothing arrives; the transport resets frame after frame.
    for i in 30..90u64 {
        let t = MS * (i as u32 * 33);
        rc.on_sent(v, i, 20_000, t);
        stats.resets += 1;
        rc.on_stats(v, t, &stats);
    }
    let after = rc.estimate(v).unwrap();
    assert!(after < before / 8, "{before} -> {after}");
}

#[test]
fn a_paused_viewer_does_not_hold_the_encoder_down() {
    let mut rc = RateController::new(TARGET, FLOOR);
    let (fast, slow) = (viewer(1), viewer(2));
    let mut links = [Link::new(1, None), Link::new(2, Some(400_000))];
    for link in &links {
        rc.add_viewer(link.id);
    }
    run(&mut rc, &mut links, Duration::ZERO, 10 * SECOND);
    assert_eq!(rc.bitrate(), FLOOR);
    rc.set_paused(slow, true);
    assert_eq!(rc.bitrate(), rc.estimate(fast).unwrap());
    assert!(rc.estimate(slow).unwrap() < FLOOR);
    rc.set_paused(slow, false);
    assert_eq!(rc.bitrate(), FLOOR);
}

#[derive(Debug, Clone)]
enum Op {
    Sent {
        v: u8,
        frame: u64,
        bytes: u32,
    },
    Feedback {
        v: u8,
        seq: u32,
        frames: Vec<(u64, u32, u64)>,
    },
    Stats {
        v: u8,
        rtt_ms: u64,
        resets: u64,
        relayed: bool,
    },
    Add(u8),
    Remove(u8),
    Tick(u64),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0..3u8, 0..64u64, 0..200_000u32).prop_map(|(v, frame, bytes)| Op::Sent {
            v,
            frame,
            bytes
        }),
        (
            0..3u8,
            any::<u32>(),
            proptest::collection::vec((0..64u64, any::<u32>(), any::<u64>()), 0..8)
        )
            .prop_map(|(v, seq, frames)| Op::Feedback { v, seq, frames }),
        (0..3u8, 0..2000u64, 0..20u64, any::<bool>()).prop_map(|(v, rtt_ms, resets, relayed)| {
            Op::Stats {
                v,
                rtt_ms,
                resets,
                relayed,
            }
        }),
        (0..3u8).prop_map(Op::Add),
        (0..3u8).prop_map(Op::Remove),
        (0..500u64).prop_map(Op::Tick),
    ]
}

proptest! {
    #[test]
    fn the_encoder_bitrate_stays_between_floor_and_target(
        ops in proptest::collection::vec(op(), 0..200),
        target in 1_000_000..20_000_000u32,
    ) {
        let floor = target / 100 * 35;
        let mut rc = RateController::new(target, floor);
        let mut now = Duration::ZERO;
        for op in ops {
            match op {
                Op::Sent { v, frame, bytes } => rc.on_sent(viewer(v), frame, bytes as usize, now),
                Op::Feedback { v, seq, frames } => rc.on_feedback(viewer(v), now, &Feedback {
                    share_id: ShareId(1),
                    generation: 0,
                    seq,
                    stalls: 0,
                    frames: frames
                        .into_iter()
                        .map(|(frame_id, bytes, at)| FrameReport {
                            frame_id, bytes, first_recv_us: at, last_recv_us: at,
                        })
                        .collect(),
                }),
                Op::Stats { v, rtt_ms, resets, relayed } => rc.on_stats(viewer(v), now, &Stats {
                    rtt: Duration::from_millis(rtt_ms),
                    delivered_bytes: 0,
                    resets,
                    superseded: 0,
                    path: if relayed { Path::Relayed } else { Path::Direct },
                }),
                Op::Add(v) => rc.add_viewer(viewer(v)),
                Op::Remove(v) => rc.remove_viewer(viewer(v)),
                Op::Tick(ms) => now += Duration::from_millis(ms),
            }
            let rate = rc.bitrate();
            prop_assert!(rate >= floor && rate <= target, "{rate}");
        }
    }
}
