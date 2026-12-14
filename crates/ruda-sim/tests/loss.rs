//! Loss and stall recovery: lost base frames recover with an LTR-P frame
//! where the encoder has LTR, else one `Loss` IDR; enhancement loss,
//! frame-id gaps and path changes need nothing; a frozen Share asks for
//! one `Stall` IDR. Each run over many seeds.

use ruda_proto::{ControlMessage, Delivery, KeyframeReason, ShareId};
use ruda_room::{JoinState, MemberStatus};
use ruda_sim::{Lose, PeerIx, Sim, check};
use ruda_transport::{IDLE_TIMEOUT, Path};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

/// A Room Owner sharing, `ltr` or not, watched by one Member for 2 s,
/// and the IDRs so far: the first frame and the subscribe.
fn watched_share(sim: &mut Sim, ltr: bool) -> (PeerIx, PeerIx, ShareId, usize) {
    let owner = sim.add_owner("Owner");
    sim.set_ltr(owner, ltr);
    let viewer = sim.add_joiner("Viewer", sim.invite(owner));
    assert!(sim.run_until(SECOND, |s| s.requests(owner) == [viewer]));
    sim.admit(owner, viewer);
    assert!(sim.run_until(SECOND, |s| matches!(
        s.join_state(viewer),
        JoinState::Admitted(_)
    )));
    let share = sim.start_share(owner).unwrap();
    assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
    sim.watch(viewer, share);
    sim.run_for(2 * SECOND);
    assert!(sim.recoveries_sent(viewer).is_empty());
    (owner, viewer, share, sim.keyframe_times(owner).len())
}

fn ltr_requests(sim: &Sim, viewer: PeerIx) -> usize {
    sim.recoveries_sent(viewer)
        .iter()
        .filter(|(_, m)| matches!(m, ControlMessage::LtrRecovery { .. }))
        .count()
}

fn keyframe_requests(sim: &Sim, viewer: PeerIx, reason: KeyframeReason) -> Vec<Duration> {
    sim.recoveries_sent(viewer)
        .iter()
        .filter(
            |(_, m)| matches!(m, ControlMessage::KeyframeRequest { reason: r, .. } if *r == reason),
        )
        .map(|(t, _)| *t)
        .collect()
}

/// The Viewer keeps showing new frames.
fn keeps_showing(sim: &mut Sim, viewer: PeerIx, share: ShareId) {
    let before = sim.shown(viewer, share).len();
    sim.run_for(SECOND);
    assert!(sim.shown(viewer, share).len() >= before + 20);
    assert_eq!(sim.decode_errors(viewer), 0);
}

#[test]
fn lost_base_frame_recovers_with_an_ltr_p_frame() {
    check("lost_base_frame_recovers_with_an_ltr_p_frame", |sim| {
        let (owner, viewer, share, idrs) = watched_share(sim, true);
        sim.lose_next(owner, viewer, Lose::Base);
        sim.run_for(SECOND);
        assert_eq!(ltr_requests(sim, viewer), 1);
        assert_eq!(sim.recoveries_sent(viewer).len(), 1, "no IDR request");
        assert_eq!(sim.ltr_recoveries(owner), 1);
        assert_eq!(sim.keyframe_times(owner).len(), idrs, "no IDR");
        keeps_showing(sim, viewer, share);
    });
}

/// A Room Owner sharing with LTR, watched by two Members for 2 s.
fn watched_by_two(sim: &mut Sim) -> (PeerIx, PeerIx, PeerIx, ShareId) {
    let owner = sim.add_owner("Owner");
    sim.set_ltr(owner, true);
    let invite = sim.invite(owner);
    let mut viewers = Vec::new();
    for name in ["Fast", "Slow"] {
        let viewer = sim.add_joiner(name, invite.clone());
        assert!(sim.run_until(SECOND, |s| s.requests(owner) == [viewer]));
        sim.admit(owner, viewer);
        assert!(sim.run_until(SECOND, |s| matches!(
            s.join_state(viewer),
            JoinState::Admitted(_)
        )));
        viewers.push(viewer);
    }
    let share = sim.start_share(owner).unwrap();
    assert!(sim.run_until(SECOND, |s| {
        viewers.iter().all(|&v| s.shares_seen(v).len() == 1)
    }));
    for &viewer in &viewers {
        sim.watch(viewer, share);
    }
    sim.run_for(2 * SECOND);
    (owner, viewers[0], viewers[1], share)
}

/// Caps the link to `viewer` at `bps`, or lifts the cap.
fn cap(sim: &mut Sim, owner: PeerIx, viewer: PeerIx, bps: Option<u64>) {
    let mut link = sim.link(owner, viewer);
    link.bandwidth = bps.map(|b| b / 8);
    sim.set_link(owner, viewer, link);
}

#[test]
fn a_paused_viewer_does_not_turn_another_viewers_ltr_recovery_into_an_idr() {
    check(
        "a_paused_viewer_does_not_turn_another_viewers_ltr_recovery_into_an_idr",
        |sim| {
            let (owner, fast, slow, share) = watched_by_two(sim);
            cap(sim, owner, slow, Some(150_000));
            assert!(sim.run_until(20 * SECOND, |s| s.delivery(slow, share) == Delivery::Paused));
            // The fast Viewer acks LTR frames the paused one never gets.
            sim.run_for(2 * SECOND);
            let idrs = sim.keyframe_times(owner).len();
            let recoveries = sim.ltr_recoveries(owner);

            sim.lose_next(owner, fast, Lose::Base);
            sim.run_for(SECOND);
            assert_eq!(ltr_requests(sim, fast), 1);
            assert_eq!(sim.ltr_recoveries(owner), recoveries + 1);
            assert_eq!(sim.keyframe_times(owner).len(), idrs, "no IDR");
            keeps_showing(sim, fast, share);

            // Leaving Paused starts from a fresh IDR, and the Viewer counts
            // again from there: both decode every frame after.
            cap(sim, owner, slow, None);
            assert!(sim.run_until(15 * SECOND, |s| s.delivery(slow, share) != Delivery::Paused));
            let resumed = sim.shown(slow, share).len();
            assert!(sim.run_until(3 * SECOND, |s| s.shown(slow, share).len() > resumed));
            assert!(sim.keyframe_times(owner).len() > idrs);
            assert!(sim.run_until(30 * SECOND, |s| s.delivery(slow, share) == Delivery::Full));
            sim.run_for(SECOND);
            let idrs = sim.keyframe_times(owner).len();
            let recoveries = sim.ltr_recoveries(owner);
            sim.lose_next(owner, slow, Lose::Base);
            sim.run_for(SECOND);
            assert_eq!(sim.ltr_recoveries(owner), recoveries + 1);
            assert_eq!(sim.keyframe_times(owner).len(), idrs, "no IDR");
            keeps_showing(sim, fast, share);
            keeps_showing(sim, slow, share);
        },
    );
}

#[test]
fn lost_base_frame_without_ltr_asks_for_one_loss_idr() {
    check("lost_base_frame_without_ltr_asks_for_one_loss_idr", |sim| {
        let (owner, viewer, share, idrs) = watched_share(sim, false);
        sim.lose_next(owner, viewer, Lose::Base);
        sim.run_for(SECOND);
        assert_eq!(
            keyframe_requests(sim, viewer, KeyframeReason::Loss).len(),
            1
        );
        assert_eq!(ltr_requests(sim, viewer), 0);
        assert_eq!(sim.keyframe_times(owner).len(), idrs + 1);
        keeps_showing(sim, viewer, share);
    });
}

#[test]
fn repeated_loss_requests_merge_to_one_per_500_ms() {
    check("repeated_loss_requests_merge_to_one_per_500_ms", |sim| {
        let (owner, viewer, _, _) = watched_share(sim, false);
        for _ in 0..20 {
            sim.lose_next(owner, viewer, Lose::Base);
            sim.run_for(100 * MS);
        }
        let asked = keyframe_requests(sim, viewer, KeyframeReason::Loss);
        assert!(!asked.is_empty());
        assert!(
            asked.windows(2).all(|w| w[1] - w[0] >= 500 * MS),
            "{asked:?}"
        );
        let idrs = sim.keyframe_times(owner);
        assert!(idrs.windows(2).all(|w| w[1] - w[0] >= 500 * MS), "{idrs:?}");
    });
}

#[test]
fn enhancement_loss_and_frame_id_gaps_need_no_recovery() {
    check(
        "enhancement_loss_and_frame_id_gaps_need_no_recovery",
        |sim| {
            let (owner, viewer, share, idrs) = watched_share(sim, true);
            // Every enhancement frame for 2 s: frame ids jump by two.
            for _ in 0..40 {
                sim.lose_next(owner, viewer, Lose::Enhancement);
            }
            let before = sim.shown(viewer, share).len();
            sim.run_for(2 * SECOND);
            assert!(sim.shown(viewer, share).len() >= before + 25);
            assert!(sim.recoveries_sent(viewer).is_empty());
            assert_eq!(sim.keyframe_times(owner).len(), idrs);
            assert_eq!(sim.ltr_recoveries(owner), 0);
        },
    );
}

#[test]
fn a_path_change_sends_no_idr() {
    check("a_path_change_sends_no_idr", |sim| {
        let ltr = sim.seed() % 2 == 0;
        let (owner, viewer, share, idrs) = watched_share(sim, ltr);
        for _ in 0..3 {
            let mut link = sim.link(owner, viewer);
            link.path = match link.path {
                Path::Direct => Path::Relayed,
                Path::Relayed => Path::Direct,
            };
            link.delay += 20 * MS;
            sim.set_link(owner, viewer, link);
            sim.run_for(SECOND);
        }
        assert!(sim.recoveries_sent(viewer).is_empty());
        assert_eq!(sim.keyframe_times(owner).len(), idrs);
        keeps_showing(sim, viewer, share);
    });
}

#[test]
fn a_frozen_live_share_asks_for_one_stall_idr() {
    check("a_frozen_live_share_asks_for_one_stall_idr", |sim| {
        let (owner, viewer, share, _) = watched_share(sim, true);
        sim.lose_next(owner, viewer, Lose::All);
        let start = sim.now();
        sim.run_for(3 * SECOND);
        let stalls = keyframe_requests(sim, viewer, KeyframeReason::Stall);
        assert_eq!(stalls.len(), 1, "{stalls:?}");
        let after = stalls[0] - start;
        // A second after the last frame decoded, sent just before the cut.
        assert!(after > 900 * MS && after < SECOND + 200 * MS, "{after:?}");
        assert!(sim.recoveries_sent(viewer).len() == 1, "only the stall");
        sim.restore_video(owner, viewer);
        keeps_showing(sim, viewer, share);
    });
}

#[test]
fn no_stall_idr_while_the_link_is_down() {
    check("no_stall_idr_while_the_link_is_down", |sim| {
        let (owner, viewer, _, _) = watched_share(sim, true);
        sim.set_down(owner, viewer, true);
        // Until the connection is known lost it is open: one stall IDR
        // request may go out. Once it is lost, no more.
        assert!(sim.run_until(IDLE_TIMEOUT + SECOND, |s| matches!(
            s.member_status(viewer),
            Some(MemberStatus::OwnerAway { .. })
        )));
        let asked = keyframe_requests(sim, viewer, KeyframeReason::Stall).len();
        assert!(asked <= 1);
        sim.run_for(10 * SECOND);
        assert_eq!(
            keyframe_requests(sim, viewer, KeyframeReason::Stall).len(),
            asked
        );
    });
}
