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

/// The screen changes once more and then goes still, with `script` making
/// that last change fail to reach the encoder as a new frame. Returns the
/// Viewer, watching, and what it had shown before.
fn last_change_is_lost(
    sim: &mut Sim,
    script: impl Fn(&mut Sim, PeerIx),
    lost: impl Fn(&Sim, PeerIx) -> u32,
) -> (PeerIx, PeerIx, ShareId, u64) {
    let (owner, m, share) = still_share(sim, 1);
    let viewer = m[0];
    sim.watch(viewer, share);
    time_to_picture(sim, viewer, share, 300 * MS);
    sim.run_for(100 * MS);
    let last = *sim.shown(viewer, share).last().unwrap();
    script(sim, owner);
    sim.set_source_still(owner, false);
    assert!(sim.run_until(SECOND, |s| lost(s, owner) >= 1));
    // That was the last change: nothing newer comes.
    sim.set_source_still(owner, true);
    (owner, viewer, share, last)
}

fn stall_requests(sim: &Sim, viewer: PeerIx) -> usize {
    sim.recoveries_sent(viewer)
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
        .count()
}

#[test]
fn a_last_frame_rejected_by_pacing_is_shown_within_a_frame_interval() {
    check(
        "a_last_frame_rejected_by_pacing_is_shown_within_a_frame_interval",
        |sim| {
            let (_, viewer, share, last) = last_change_is_lost(
                sim,
                |s, owner| s.reject_captures(owner, 1),
                |s, owner| s.captures_rejected(owner),
            );
            let took = time_to_picture(sim, viewer, share, 300 * MS);
            assert!(took < 300 * MS, "{took:?}");
            assert!(*sim.shown(viewer, share).last().unwrap() > last);
            assert_eq!(stall_requests(sim, viewer), 0, "no stall IDR needed");
            assert_eq!(sim.decode_errors(viewer), 0);
        },
    );
}

#[test]
fn a_last_frame_with_no_free_texture_is_shown_within_a_frame_interval() {
    check(
        "a_last_frame_with_no_free_texture_is_shown_within_a_frame_interval",
        |sim| {
            let (_, viewer, share, last) = last_change_is_lost(
                sim,
                |s, owner| s.lose_captures(owner, 1),
                |s, owner| s.captures_lost(owner),
            );
            let took = time_to_picture(sim, viewer, share, 300 * MS);
            assert!(took < 300 * MS, "{took:?}");
            assert!(*sim.shown(viewer, share).last().unwrap() > last);
            assert_eq!(stall_requests(sim, viewer), 0, "no stall IDR needed");
            assert_eq!(sim.decode_errors(viewer), 0);
        },
    );
}

#[test]
fn a_last_frame_the_encoder_drops_is_encoded_again() {
    check("a_last_frame_the_encoder_drops_is_encoded_again", |sim| {
        let (owner, viewer, share, last) = last_change_is_lost(
            sim,
            |s, owner| s.drop_encodes(owner, 1),
            |s, owner| s.encodes_dropped(owner),
        );
        let repeats = sim.repeats(owner);
        let took = time_to_picture(sim, viewer, share, 300 * MS);
        assert!(took < 300 * MS, "{took:?}");
        assert_eq!(sim.repeats(owner), repeats + 1);
        assert!(*sim.shown(viewer, share).last().unwrap() > last);
        assert_eq!(stall_requests(sim, viewer), 0, "no stall IDR needed");
        assert_eq!(sim.decode_errors(viewer), 0);
    });
}

#[test]
fn an_encoder_that_drops_everything_is_not_asked_without_end() {
    check(
        "an_encoder_that_drops_everything_is_not_asked_without_end",
        |sim| {
            let (owner, _, _, _) = last_change_is_lost(
                sim,
                |s, owner| s.drop_encodes(owner, u32::MAX),
                |s, owner| s.encodes_dropped(owner),
            );
            // Before the Viewer's stall IDR, which is owed and asked again
            // on its own: the first drop and a bounded number of repeats.
            sim.run_for(700 * MS);
            let dropped = sim.encodes_dropped(owner);
            assert!((2..=4).contains(&dropped), "{dropped}");
        },
    );
}
