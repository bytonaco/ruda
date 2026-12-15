//! An IDR of a complex picture can be far larger than the 250 ms send
//! deadline carries on a slow link (316 KB takes about 0.5 s at 5 Mbps).
//! It must still arrive once, not be reset and asked for again in a loop.

use ruda_media::preset_bitrate;
use ruda_proto::Preset;
use ruda_room::JoinState;
use ruda_sim::{Lose, PeerIx, Sim, check};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

/// An IDR of a complex picture: 15 average frames' worth, 316 KB at the
/// Balanced bitrate.
const LARGE_IDR_FRAMES: u32 = 15;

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

/// The `q` quantile of `delays`.
fn quantile(delays: &[Duration], q: f64) -> Duration {
    let mut sorted = delays.to_vec();
    sorted.sort();
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

/// Sets the link from `owner` to `viewer` to carry `bps`.
fn limit(sim: &mut Sim, owner: PeerIx, viewer: PeerIx, bps: u32) {
    let mut link = sim.link(owner, viewer);
    link.delay = 20 * MS;
    link.bandwidth = Some(u64::from(bps) / 8);
    sim.set_link(owner, viewer, link);
}

#[test]
fn a_large_idr_on_a_slow_link_arrives_once() {
    check("a_large_idr_on_a_slow_link_arrives_once", |sim| {
        let (owner, m) = room(sim, 1);
        sim.set_keyframe_frames(owner, LARGE_IDR_FRAMES);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
        limit(sim, owner, m[0], preset_bitrate(Preset::Balanced));

        let before = sim.keyframe_times(owner).len();
        sim.watch(m[0], share);
        assert!(
            sim.run_until(3 * SECOND, |s| !s.shown(m[0], share).is_empty()),
            "the IDR never arrived"
        );
        sim.run_for(10 * SECOND);

        // A stall the IDR on its way answers may still be reported; it
        // must not cause another IDR.
        assert_eq!(sim.keyframe_times(owner).len(), before + 1, "IDR loop");
        assert_eq!(sim.decode_errors(m[0]), 0);
        let n = sim.shown(m[0], share).len();
        sim.run_for(5 * SECOND);
        assert!(sim.shown(m[0], share).len() - n >= 5 * 20, "fps fell");
    });
}

#[test]
fn a_slow_viewers_large_idr_does_not_delay_the_others() {
    check(
        "a_slow_viewers_large_idr_does_not_delay_the_others",
        |sim| {
            let (owner, m) = room(sim, 2);
            let (fast, slow) = (m[0], m[1]);
            sim.set_keyframe_frames(owner, LARGE_IDR_FRAMES);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| m.iter().all(|&p| s.shares_seen(p).len() == 1)));
            sim.watch(fast, share);
            sim.run_for(2 * SECOND);
            limit(sim, owner, slow, preset_bitrate(Preset::Balanced));

            let delays = sim.frame_delays(fast, share).len();
            sim.watch(slow, share);
            assert!(
                sim.run_until(3 * SECOND, |s| !s.shown(slow, share).is_empty()),
                "the slow Viewer's IDR never arrived"
            );
            sim.run_for(2 * SECOND);

            let delays = &sim.frame_delays(fast, share)[delays..];
            assert!(delays.len() >= 3 * 25, "{} frames shown", delays.len());
            let max = quantile(delays, 1.0);
            assert!(max < 100 * MS, "fast Viewer waited {max:?}");
            assert!(sim.recoveries_sent(fast).is_empty());
        },
    );
}

#[test]
fn a_loss_after_the_large_idr_arrived_is_still_recovered() {
    check(
        "a_loss_after_the_large_idr_arrived_is_still_recovered",
        |sim| {
            let (owner, m) = room(sim, 1);
            sim.set_keyframe_frames(owner, LARGE_IDR_FRAMES);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
            limit(sim, owner, m[0], preset_bitrate(Preset::Balanced));
            sim.watch(m[0], share);
            assert!(sim.run_until(3 * SECOND, |s| !s.shown(m[0], share).is_empty()));
            // Acked, though its deadline has not passed yet.
            sim.run_for(100 * MS);

            let asked = sim.recoveries_sent(m[0]).len();
            sim.lose_next(owner, m[0], Lose::Base);
            assert!(sim.run_until(SECOND, |s| s.recoveries_sent(m[0]).len() > asked));
            let shown = sim.shown(m[0], share).len();
            assert!(
                sim.run_until(SECOND, |s| s.shown(m[0], share).len() > shown + 10),
                "the loss was never recovered"
            );
            assert_eq!(sim.decode_errors(m[0]), 0);
        },
    );
}

#[test]
fn a_loss_behind_the_large_idr_on_its_way_is_still_recovered() {
    check(
        "a_loss_behind_the_large_idr_on_its_way_is_still_recovered",
        |sim| {
            let (owner, m) = room(sim, 1);
            sim.set_keyframe_frames(owner, LARGE_IDR_FRAMES);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
            limit(sim, owner, m[0], preset_bitrate(Preset::Balanced));
            let idrs = sim.keyframe_times(owner).len();
            sim.watch(m[0], share);
            assert!(sim.run_until(SECOND, |s| s.keyframe_times(owner).len() > idrs));
            // The base frame after the IDR is lost while the IDR is still
            // on its way: the IDR cannot repair it.
            sim.lose_next(owner, m[0], Lose::Base);
            assert!(sim.run_until(3 * SECOND, |s| !s.recoveries_sent(m[0]).is_empty()));
            let (asked, _) = sim.recoveries_sent(m[0])[0];
            assert!(
                sim.run_until(SECOND, |s| s.keyframe_times(owner).len() > idrs + 1),
                "the loss was never answered"
            );
            let answered = sim.keyframe_times(owner)[idrs + 1];
            assert!(
                answered < asked + 300 * MS,
                "answered {:?} after the request",
                answered - asked
            );
            let shown = sim.shown(m[0], share).len();
            assert!(
                sim.run_until(2 * SECOND, |s| s.shown(m[0], share).len() > shown + 10),
                "the loss was never recovered"
            );
            assert_eq!(sim.decode_errors(m[0]), 0);
        },
    );
}
