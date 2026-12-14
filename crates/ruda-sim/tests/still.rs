//! A still Share: capture stops delivering frames, and the Sharer answers
//! joins and recovery from the frame it kept. Each run over many seeds.

use ruda_proto::{KeyframeReason, ShareId};
use ruda_room::JoinState;
use ruda_sim::{Lose, PeerIx, Sim, check};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

/// A Room Owner with `n` admitted Members, sharing a screen that moved for
/// a second and then went still for two.
fn still_share(sim: &mut Sim, n: usize) -> (PeerIx, Vec<PeerIx>, ShareId) {
    let owner = sim.add_owner("Owner");
    sim.set_ltr(owner, sim.seed().is_multiple_of(2));
    let invite = sim.invite(owner);
    let members: Vec<PeerIx> = (0..n)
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
    let share = sim.start_share(owner).unwrap();
    assert!(sim.run_until(SECOND, |s| {
        members.iter().all(|&m| s.shares_seen(m).len() == 1)
    }));
    sim.run_for(SECOND);
    sim.set_source_still(owner, true);
    sim.run_for(2 * SECOND);
    assert_eq!(sim.repeats(owner), 0, "nobody asked for anything");
    (owner, members, share)
}

/// How long until the Viewer shows a frame of `share`, if it does within
/// `limit`.
fn time_to_picture(sim: &mut Sim, viewer: PeerIx, share: ShareId, limit: Duration) -> Duration {
    let start = sim.now();
    let shown = sim.shown(viewer, share).len();
    assert!(
        sim.run_until(limit, |s| s.shown(viewer, share).len() > shown),
        "no picture within {limit:?}"
    );
    sim.now() - start
}

#[test]
fn a_viewer_who_joins_a_still_share_sees_it_at_once() {
    check("a_viewer_who_joins_a_still_share_sees_it_at_once", |sim| {
        let (owner, m, share) = still_share(sim, 1);
        sim.watch(m[0], share);
        let took = time_to_picture(sim, m[0], share, 300 * MS);
        assert!(took < 300 * MS, "{took:?}");
        assert_eq!(sim.repeats(owner), 1);
        assert_eq!(sim.decode_errors(m[0]), 0);
    });
}

#[test]
fn a_second_viewer_of_a_still_share_sees_it_too() {
    check("a_second_viewer_of_a_still_share_sees_it_too", |sim| {
        let (owner, m, share) = still_share(sim, 2);
        sim.watch(m[0], share);
        time_to_picture(sim, m[0], share, 300 * MS);
        sim.run_for(100 * MS);
        let idrs = sim.keyframe_times(owner).len();
        sim.watch(m[1], share);
        // The second IDR waits out the 500 ms merge window.
        let took = time_to_picture(sim, m[1], share, 800 * MS);
        assert!(took < 800 * MS, "{took:?}");
        assert_eq!(sim.keyframe_times(owner).len(), idrs + 1);
        let idrs = sim.keyframe_times(owner);
        assert!(idrs.windows(2).all(|w| w[1] - w[0] >= 500 * MS), "{idrs:?}");
        for &v in &m {
            assert_eq!(sim.decode_errors(v), 0);
        }
    });
}

#[test]
fn frames_lost_just_before_the_screen_went_still_recover() {
    check(
        "frames_lost_just_before_the_screen_went_still_recover",
        |sim| {
            let (owner, m, share) = still_share(sim, 1);
            let viewer = m[0];
            sim.watch(viewer, share);
            time_to_picture(sim, viewer, share, 300 * MS);
            // The screen changes once more, but that picture never arrives.
            sim.lose_next(owner, viewer, Lose::All);
            sim.set_source_still(owner, false);
            sim.run_for(100 * MS);
            sim.set_source_still(owner, true);
            sim.restore_video(owner, viewer);
            let last = *sim.shown(viewer, share).last().unwrap();
            let repeats = sim.repeats(owner);
            // The Viewer asks for a stall IDR a second on, and gets the
            // final picture from the kept frame.
            time_to_picture(sim, viewer, share, 2 * SECOND);
            let stalls = sim
                .recoveries_sent(viewer)
                .iter()
                .filter(|(_, m)| {
                    matches!(
                        m,
                        ruda_proto::ControlMessage::KeyframeRequest {
                            reason: KeyframeReason::Stall,
                            ..
                        }
                    )
                })
                .count();
            assert_eq!(stalls, 1);
            assert_eq!(sim.repeats(owner), repeats + 1);
            assert!(*sim.shown(viewer, share).last().unwrap() > last);
            assert_eq!(sim.decode_errors(viewer), 0);
        },
    );
}
