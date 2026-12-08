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
fn a_path_change_restarts_at_the_floor_ramps_up_and_sends_no_idr() {
    check(
        "a_path_change_restarts_at_the_floor_ramps_up_and_sends_no_idr",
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
            moved.path = match moved.path {
                Path::Direct => Path::Relayed,
                Path::Relayed => Path::Direct,
            };
            sim.set_link(owner, m[0], moved);
            sim.run_for(10 * MS);
            let floor = preset_floor(Preset::Balanced);
            let rate = sim.bitrate(owner).unwrap();
            assert!(rate < floor + floor / 20, "{rate}");
            assert!(sim.run_until(10 * SECOND, |s| s.bitrate(owner) == Some(target)));
            assert_eq!(sim.keyframe_times(owner).len(), idrs);
            assert_eq!(sim.decode_errors(m[0]), 0);
        },
    );
}
