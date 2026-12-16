//! Rate control scenarios: Viewers' Feedback steering the Sharer's encoder
//! bitrate over `MemTransport` links, each run over many seeds.

use ruda_media::{preset_bitrate, preset_floor};
use ruda_proto::Preset;
use ruda_room::JoinState;
use ruda_sim::{PeerIx, Sim, check};
use ruda_transport::Path;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

/// A Room Owner with `n` admitted Members.
fn room(sim: &mut Sim, n: usize) -> (PeerIx, Vec<PeerIx>) {
    let owner = sim.add_owner("Owner");
    let invite = sim.invite(owner);
    let members = (0..n)
        .map(|i| {
            let joiner = sim.add_joiner(&format!("Peer {i}"), invite.clone());
            assert!(sim.run_until(SECOND, |s| s.requests(owner) == [joiner]));
            sim.admit(owner, joiner);
            assert!(sim.run_until(SECOND, |s| matches!(
                s.join_state(joiner),
                JoinState::Admitted(_)
            )));
            joiner
        })
        .collect();
    (owner, members)
}

#[test]
fn a_bandwidth_capped_viewer_sets_the_share_bitrate_and_keeps_its_fps() {
    check(
        "a_bandwidth_capped_viewer_sets_the_share_bitrate_and_keeps_its_fps",
        |sim| {
            let (owner, m) = room(sim, 2);
            let (fast, slow) = (m[0], m[1]);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| m.iter().all(|&p| s.shares_seen(p).len() == 1)));
            sim.watch(fast, share);
            sim.watch(slow, share);
            sim.run_for(2 * SECOND);
            assert_eq!(sim.bitrate(owner), Some(preset_bitrate(Preset::Balanced)));

            // 3 Mbps to the slow Viewer, against a 5 Mbps preset.
            let mut capped = sim.link(owner, slow);
            capped.bandwidth = Some(3_000_000 / 8);
            sim.set_link(owner, slow, capped);
            sim.run_for(10 * SECOND);

            let estimate = sim.rate_estimate(owner, slow).unwrap();
            assert!(estimate < 3_000_000, "slow estimate {estimate}");
            assert_eq!(
                sim.rate_estimate(owner, fast),
                Some(preset_bitrate(Preset::Balanced))
            );
            let rate = sim.bitrate(owner).unwrap();
            assert!(
                (preset_floor(Preset::Balanced)..3_000_000).contains(&rate),
                "{rate}"
            );

            // Only quality dropped: both Viewers still show about 30 fps.
            // On the capped link an enhancement frame often lands after the
            // next base frame; it is dropped rather than shown back in time.
            let before = [fast, slow].map(|v| sim.shown(v, share).len());
            sim.run_for(5 * SECOND);
            for (v, n) in [fast, slow].into_iter().zip(before) {
                let shown = &sim.shown(v, share)[n..];
                let fps = shown.len() / 5;
                assert!(fps >= 25, "Viewer {v} shows {fps} fps");
                assert!(shown.windows(2).all(|w| w[0] < w[1]), "{shown:?}");
            }
            assert!(sim.recoveries_sent(slow).is_empty());
            let (_, state) = sim.shares_seen(slow)[0];
            assert_eq!(state.fps, 30);
            assert_eq!(sim.decode_errors(slow), 0);
        },
    );
}

#[test]
fn a_worse_path_restarts_at_the_floor_ramps_up_and_sends_no_idr() {
    check(
        "a_worse_path_restarts_at_the_floor_ramps_up_and_sends_no_idr",
        |sim| {
            let (owner, m) = room(sim, 1);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
            sim.watch(m[0], share);
            sim.run_for(3 * SECOND);
            let target = preset_bitrate(Preset::Balanced);
            assert_eq!(sim.bitrate(owner), Some(target));
            let idrs = sim.keyframe_times(owner).len();

            let mut moved = sim.link(owner, m[0]);
            // A path that got better (relayed to direct) keeps the
            // estimate; any other change starts at the floor.
            let better = moved.path == Path::Relayed;
            moved.path = match moved.path {
                Path::Direct => Path::Relayed,
                Path::Relayed => Path::Direct,
            };
            sim.set_link(owner, m[0], moved);
            sim.run_for(10 * MS);
            let floor = preset_floor(Preset::Balanced);
            let rate = sim.bitrate(owner).unwrap();
            if better {
                assert!(rate >= target * 8 / 10, "{rate}");
            } else {
                assert!(rate < floor + floor / 20, "{rate}");
            }
            assert!(sim.run_until(10 * SECOND, |s| s.bitrate(owner) == Some(target)));
            assert_eq!(sim.keyframe_times(owner).len(), idrs);
            assert_eq!(sim.decode_errors(m[0]), 0);
        },
    );
}

/// A Room Owner sharing to one watching Member, settled at the target.
fn watched(sim: &mut Sim) -> (PeerIx, PeerIx) {
    let (owner, m) = room(sim, 1);
    let share = sim.start_share(owner).unwrap();
    assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
    sim.watch(m[0], share);
    sim.run_for(2 * SECOND);
    assert_eq!(sim.bitrate(owner), Some(preset_bitrate(Preset::Balanced)));
    (owner, m[0])
}

#[test]
fn big_complex_frames_on_a_link_with_headroom_cause_no_cut() {
    check(
        "big_complex_frames_on_a_link_with_headroom_cause_no_cut",
        |sim| {
            let (owner, viewer) = watched(sim);
            // Twice the Balanced bitrate. One frame in 8 carries 4.5 times
            // the bytes of an ordinary one, about 75 ms on this link.
            let mut link = sim.link(owner, viewer);
            link.delay = 20 * MS;
            link.bandwidth = Some(2 * u64::from(preset_bitrate(Preset::Balanced)) / 8);
            sim.set_link(owner, viewer, link);
            let target = preset_bitrate(Preset::Balanced);
            // Settled on the new link first: its change is not the point.
            sim.run_for(2 * SECOND);
            assert!(sim.run_until(20 * SECOND, |s| s.bitrate(owner) == Some(target)));
            sim.run_for(SECOND);
            sim.complex_every(owner, 8);
            let mut lowest = target;
            let end = sim.now() + 10 * SECOND;
            while sim.now() < end {
                sim.run_for(5 * MS);
                lowest = lowest.min(sim.bitrate(owner).unwrap());
            }
            assert_eq!(lowest, target, "seed {}: cut to {lowest}", sim.seed());
            assert_eq!(sim.resets(owner, viewer).0, 0);
        },
    );
}

/// Time from a link falling to 3 Mbps under a 5 Mbps Share until the
/// Sharer cuts its bitrate.
fn time_to_cut(sim: &mut Sim, complex: bool) -> Duration {
    let (owner, viewer) = watched(sim);
    if complex {
        sim.complex_every(owner, 8);
        sim.run_for(SECOND);
    }
    let target = preset_bitrate(Preset::Balanced);
    let mut link = sim.link(owner, viewer);
    link.delay = 20 * MS;
    link.bandwidth = Some(3_000_000 / 8);
    sim.set_link(owner, viewer, link);
    let start = sim.now();
    assert!(sim.run_until(5 * SECOND, |s| s.bitrate(owner).unwrap() < target));
    sim.now() - start
}

#[test]
fn real_congestion_is_cut_as_fast_as_before() {
    check("real_congestion_is_cut_as_fast_as_before", |sim| {
        let took = time_to_cut(sim, false);
        eprintln!("seed {}: cut after {took:?}", sim.seed());
        assert!(took <= BASELINE_CUT + FEEDBACK_INTERVAL, "{took:?}");
    });
}

#[test]
fn real_congestion_under_complex_frames_is_cut_as_fast_as_before() {
    check(
        "real_congestion_under_complex_frames_is_cut_as_fast_as_before",
        |sim| {
            let took = time_to_cut(sim, true);
            eprintln!("seed {}: cut after {took:?}", sim.seed());
            assert!(took <= BASELINE_CUT_COMPLEX + FEEDBACK_INTERVAL, "{took:?}");
        },
    );
}

/// The slowest cut over 64 seeds before first and last byte times were
/// reported: 225 ms with uniform frames, 415 ms with complex ones.
const BASELINE_CUT: Duration = Duration::from_millis(225);
const BASELINE_CUT_COMPLEX: Duration = Duration::from_millis(415);
const FEEDBACK_INTERVAL: Duration = ruda_media::FEEDBACK_INTERVAL;
