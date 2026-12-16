//! Time series of rate control on shaped links, for graphs. Ignored by
//! default; prints `TRACE,<scenario>,<seed>,<ms>,<estimate>,<bitrate>,<shown>,<delivery>`
//! lines every 100 ms:
//!
//! ```text
//! RUDA_SIM_SEEDS=8 cargo test -p ruda-sim --test trace --release -- --ignored --nocapture
//! ```

use ruda_room::JoinState;
use ruda_sim::{PeerIx, Sim};
use ruda_transport::Path;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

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

fn shape(sim: &mut Sim, a: PeerIx, b: PeerIx, bps: u64, delay_ms: u64, path: Path) {
    let mut link = sim.link(a, b);
    link.bandwidth = Some(bps / 8);
    link.delay = Duration::from_millis(delay_ms);
    link.path = path;
    sim.set_link(a, b, link);
}

/// Runs `total`, printing a line every 100 ms.
fn trace(
    sim: &mut Sim,
    name: &str,
    owner: PeerIx,
    viewer: PeerIx,
    share: ruda_proto::ShareId,
    from: Duration,
    total: Duration,
) {
    let t0 = sim.now();
    let shown0 = sim.shown(viewer, share).len();
    let mut t = Duration::ZERO;
    while t < total {
        sim.run_for(100 * MS);
        t += 100 * MS;
        println!(
            "TRACE,{name},{},{},{},{},{},{:?}",
            sim.seed(),
            (from + t).as_millis(),
            sim.rate_estimate(owner, viewer).unwrap_or(0),
            sim.bitrate(owner).unwrap_or(0),
            sim.shown(viewer, share).len() - shown0,
            sim.delivery_sent(owner, viewer).unwrap()
        );
    }
    let _ = t0;
}

fn seeds() -> Vec<u64> {
    let n = std::env::var("RUDA_SIM_SEEDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(8);
    (0..n).collect()
}

/// A 6 Mbps link falls to 300 kbps for 2.5 s, then returns.
#[test]
#[ignore]
fn dip() {
    for seed in seeds() {
        let mut sim = Sim::new(seed);
        let (owner, viewer) = pair(&mut sim);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
        shape(&mut sim, owner, viewer, 6_000_000, 30, Path::Direct);
        sim.watch(viewer, share);
        sim.run_for(3 * SECOND);
        trace(
            &mut sim,
            "dip",
            owner,
            viewer,
            share,
            Duration::ZERO,
            3 * SECOND,
        );
        shape(&mut sim, owner, viewer, 300_000, 30, Path::Direct);
        trace(&mut sim, "dip", owner, viewer, share, 3 * SECOND, 2500 * MS);
        shape(&mut sim, owner, viewer, 6_000_000, 30, Path::Direct);
        trace(
            &mut sim,
            "dip",
            owner,
            viewer,
            share,
            5500 * MS,
            12 * SECOND,
        );
    }
}

/// The path goes Relayed -> Direct at the same capacity.
#[test]
#[ignore]
fn flip() {
    for seed in seeds() {
        let mut sim = Sim::new(seed);
        let (owner, viewer) = pair(&mut sim);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
        shape(&mut sim, owner, viewer, 8_000_000, 30, Path::Relayed);
        sim.watch(viewer, share);
        trace(
            &mut sim,
            "flip",
            owner,
            viewer,
            share,
            Duration::ZERO,
            8 * SECOND,
        );
        shape(&mut sim, owner, viewer, 8_000_000, 30, Path::Direct);
        trace(
            &mut sim,
            "flip",
            owner,
            viewer,
            share,
            8 * SECOND,
            4 * SECOND,
        );
    }
}
