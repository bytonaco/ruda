//! A congested link: frames go oldest first within a priority, and
//! enhancement frames a newer frame replaced are reset rather than left
//! to their deadline. Each run over many seeds.

use ruda_room::JoinState;
use ruda_sim::{PeerIx, Sim, check};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

/// A Room Owner with one admitted Member.
fn pair(sim: &mut Sim) -> (PeerIx, PeerIx) {
    let owner = sim.add_owner("Owner");
    let joiner = sim.add_joiner("Peer", sim.invite(owner));
    assert!(sim.run_until(SECOND, |s| s.requests(owner) == [joiner]));
    sim.admit(owner, joiner);
    assert!(sim.run_until(SECOND, |s| matches!(
        s.join_state(joiner),
        JoinState::Admitted(_)
    )));
    (owner, joiner)
}

/// The `q` quantile of `delays`.
fn quantile(delays: &[Duration], q: f64) -> Duration {
    let mut sorted = delays.to_vec();
    sorted.sort();
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

#[test]
fn a_congested_link_shows_frames_sooner_with_no_decode_errors() {
    check(
        "a_congested_link_shows_frames_sooner_with_no_decode_errors",
        |sim| {
            let (owner, viewer) = pair(sim);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
            sim.watch(viewer, share);
            sim.run_for(2 * SECOND);

            // A Balanced Share (5 Mbps) meets a 3 Mbps link with 20 ms of
            // delay; rate control backs off while frames queue.
            let mut link = sim.link(owner, viewer);
            link.delay = 20 * MS;
            link.bandwidth = Some(3_000_000 / 8);
            sim.set_link(owner, viewer, link);
            let (shown, delays) = (
                sim.shown(viewer, share).len(),
                sim.frame_delays(viewer, share).len(),
            );
            sim.run_for(10 * SECOND);

            let ids = &sim.shown(viewer, share)[shown..];
            let delays = &sim.frame_delays(viewer, share)[delays..];
            eprintln!(
                "seed {}: {} frames shown, delay p50 {:?} p95 {:?} max {:?}",
                sim.seed(),
                delays.len(),
                quantile(delays, 0.5),
                quantile(delays, 0.95),
                quantile(delays, 1.0),
            );
            // Before: about 25 fps shown and a p95 of 68 to 72 ms, see
            // docs/testing.md.
            assert!(ids.len() >= 270, "{} frames shown", ids.len());
            let p95 = quantile(delays, 0.95);
            assert!(p95 < 66 * MS, "p95 {p95:?}");
            // Rate control backs off on shed frames, not deadline misses.
            let (deadline_misses, superseded) = sim.resets(owner, viewer);
            assert_eq!(deadline_misses, 0);
            assert!(superseded > 0);
            assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
            assert_eq!(sim.decode_errors(viewer), 0);
            assert!(sim.recoveries_sent(viewer).is_empty());
        },
    );
}
