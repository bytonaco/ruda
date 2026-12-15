//! Refinement: once a watched screen settles, the Sharer encodes its kept
//! frame again at the frame rate so the picture sharpens, until frames
//! become tiny or about a second passes. Each run over many seeds.

use ruda_codec::fake::CONVERGE_AFTER;
use ruda_media::{REFINE_LIMIT, SETTLE_INTERVALS, TINY_RUN, Tile};
use ruda_proto::{Delivery, KeyframeReason, ShareId};
use ruda_room::JoinState;
use ruda_sim::{PeerIx, Sim, check};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

/// A Room Owner sharing a screen that one Member watches while it moves.
fn watched_share(sim: &mut Sim) -> (PeerIx, PeerIx, ShareId) {
    let owner = sim.add_owner("Owner");
    sim.set_ltr(owner, sim.seed().is_multiple_of(2));
    let invite = sim.invite(owner);
    let viewer = sim.add_joiner("Viewer", invite);
    assert!(sim.run_until(SECOND, |s| s.requests(owner) == [viewer]));
    sim.admit(owner, viewer);
    assert!(sim.run_until(SECOND, |s| matches!(
        s.join_state(viewer),
        JoinState::Admitted(_)
    )));
    let share = sim.start_share(owner).unwrap();
    assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
    sim.watch(viewer, share);
    assert!(sim.run_until(SECOND, |s| !s.shown(viewer, share).is_empty()));
    sim.run_for(SECOND);
    (owner, viewer, share)
}

fn fps(sim: &Sim, viewer: PeerIx) -> u64 {
    u64::from(sim.shares_seen(viewer)[0].1.fps)
}

/// When refinement stopped: the first time, in 10 ms steps over `within`,
/// after which the count no longer grows for 2 s.
fn refined_until(sim: &mut Sim, owner: PeerIx, within: Duration) -> Duration {
    let start = sim.now();
    let mut last = (sim.refines(owner), start);
    while sim.now() < start + within {
        sim.run_for(10 * MS);
        let n = sim.refines(owner);
        if n != last.0 {
            last = (n, sim.now());
        }
    }
    let n = sim.refines(owner);
    sim.run_for(2 * SECOND);
    assert_eq!(sim.refines(owner), n, "refinement went on");
    last.1 - start
}

#[test]
fn a_settled_screen_is_refined_at_the_frame_rate() {
    check("a_settled_screen_is_refined_at_the_frame_rate", |sim| {
        let (owner, viewer, share) = watched_share(sim);
        sim.set_source_dense(owner, true);
        let shown = sim.shown(viewer, share).len();
        sim.set_source_still(owner, true);
        sim.run_for(500 * MS);
        // Half a second at the frame rate, give or take a frame or two.
        let refines = sim.refines(owner);
        let half = fps(sim, viewer) / 2;
        assert!(refines + 3 >= half && refines <= half + 1, "{refines}");
        assert!(sim.shown(viewer, share).len() as u64 + 3 >= shown as u64 + half);
        assert_eq!(sim.repeats(owner), 0, "nobody asked for anything");
        assert_eq!(sim.decode_errors(viewer), 0);
    });
}

#[test]
fn refinement_ends_early_once_frames_become_tiny() {
    check("refinement_ends_early_once_frames_become_tiny", |sim| {
        let (owner, viewer, share) = watched_share(sim);
        let idle = sim.idle_repeats(owner);
        sim.set_source_still(owner, true);
        let took = refined_until(sim, owner, 2 * SECOND);
        let refines = sim.refines(owner);
        // CONVERGE_AFTER frames make the picture sharp, TINY_RUN tiny ones
        // end it: well before the limit.
        assert_eq!(refines, CONVERGE_AFTER - 1 + u64::from(TINY_RUN));
        let frame = SECOND / fps(sim, viewer) as u32;
        // Capture settles for SETTLE_INTERVALS frames first.
        assert!(
            took <= frame * (refines as u32 + SETTLE_INTERVALS + 1),
            "{took:?}"
        );
        assert!(took < REFINE_LIMIT / 2, "{took:?}");
        // Then only the idle repeat.
        assert!(sim.idle_repeats(owner) > idle);
        assert_eq!(sim.tile(viewer, share), Some(Tile::Live));
        assert_eq!(sim.decode_errors(viewer), 0);
    });
}

#[test]
fn refinement_always_ends_by_the_time_limit() {
    check("refinement_always_ends_by_the_time_limit", |sim| {
        let (owner, viewer, share) = watched_share(sim);
        sim.set_source_dense(owner, true);
        sim.set_source_still(owner, true);
        let took = refined_until(sim, owner, 3 * SECOND);
        assert!(took <= REFINE_LIMIT, "{took:?}");
        assert!(took >= REFINE_LIMIT - 100 * MS, "{took:?}");
        let refines = sim.refines(owner);
        let fps = fps(sim, viewer);
        assert!(refines + 4 >= fps && refines <= fps, "{refines}");
        // Then only the idle repeat: a base-layer frame every half second,
        // which can take two repeats.
        let idle = sim.idle_repeats(owner);
        sim.run_for(5 * SECOND);
        assert_eq!(sim.refines(owner), refines);
        let idle = sim.idle_repeats(owner) - idle;
        assert!((8..=21).contains(&idle), "{idle}");
        assert_eq!(sim.tile(viewer, share), Some(Tile::Live));
    });
}

#[test]
fn an_idr_during_stillness_starts_refinement_again() {
    check("an_idr_during_stillness_starts_refinement_again", |sim| {
        let (owner, viewer, share) = watched_share(sim);
        sim.set_source_still(owner, true);
        sim.run_for(3 * SECOND);
        let refines = sim.refines(owner);
        let idrs = sim.keyframe_times(owner).len();
        sim.request_keyframe(viewer, share, KeyframeReason::DecoderReset);
        refined_until(sim, owner, 2 * SECOND);
        assert_eq!(sim.keyframe_times(owner).len(), idrs + 1);
        assert_eq!(
            sim.refines(owner) - refines,
            CONVERGE_AFTER - 1 + u64::from(TINY_RUN)
        );
        assert_eq!(sim.decode_errors(viewer), 0);
    });
}

#[test]
fn a_new_frame_interrupts_refinement_at_once() {
    check("a_new_frame_interrupts_refinement_at_once", |sim| {
        let (owner, viewer, share) = watched_share(sim);
        sim.set_source_dense(owner, true);
        // How late frames of a moving screen are on this link.
        let before = sim.frame_delays(viewer, share).len();
        sim.run_for(SECOND);
        let moving = *sim.frame_delays(viewer, share)[before..]
            .iter()
            .max()
            .unwrap();
        sim.set_source_still(owner, true);
        sim.run_for(300 * MS);
        let refines = sim.refines(owner);
        assert!(refines > 0);
        let shown = sim.shown(viewer, share).len();
        sim.set_source_still(owner, false);
        sim.run_for(100 * MS);
        // The first captured frame's time is when it fell due, up to a
        // frame before the screen moved; a refined one may still be on
        // the way. Later frames show how late motion is.
        let settled = sim.frame_delays(viewer, share).len();
        sim.run_for(900 * MS);
        // A second of motion: captured frames only, none waiting on a
        // repeat.
        assert_eq!(sim.refines(owner), refines);
        let fps = fps(sim, viewer) as usize;
        assert!(sim.shown(viewer, share).len() + 2 >= shown + fps);
        let worst = *sim.frame_delays(viewer, share)[settled..]
            .iter()
            .max()
            .unwrap();
        // Within a simulation step or two of that.
        assert!(worst <= moving + 10 * MS, "{worst:?} > {moving:?}");
        assert_eq!(sim.decode_errors(viewer), 0);
    });
}

/// A watched Share on a link of `bps` that has moved long enough for the
/// estimate and the Delivery to settle, showing a picture that is never
/// sharp: the worst case, refined for the full second.
fn limited_share(sim: &mut Sim, bps: u64) -> (PeerIx, PeerIx, ShareId) {
    let (owner, viewer, share) = watched_share(sim);
    let mut link = sim.link(owner, viewer);
    link.bandwidth = Some(bps / 8);
    sim.set_link(owner, viewer, link);
    sim.set_source_dense(owner, true);
    sim.run_for(15 * SECOND);
    (owner, viewer, share)
}

#[test]
fn refinement_on_a_limited_link_drops_no_layer_and_pauses_nobody() {
    check(
        "refinement_on_a_limited_link_drops_no_layer_and_pauses_nobody",
        |sim| {
            // Above the floor the Viewer gets both layers; below it, the
            // base layer only.
            let bps = if sim.seed().is_multiple_of(2) {
                2_500_000
            } else {
                1_000_000
            };
            let (owner, viewer, share) = limited_share(sim, bps);
            // The same Share, on the same seed, that keeps moving: what
            // rate control does with frames at the current estimate.
            let mut moving = Sim::new(sim.seed());
            limited_share(&mut moving, bps);
            assert_eq!(moving.bitrate(owner), sim.bitrate(owner));
            let delivery = sim.delivery_sent(owner, viewer);
            assert!(
                delivery.is_some_and(|d| d != Delivery::Paused),
                "{delivery:?}"
            );
            let refines = sim.refines(owner);
            sim.set_source_still(owner, true);
            let still = sim.now();
            while sim.now() < still + REFINE_LIMIT + 500 * MS {
                sim.run_for(10 * MS);
                moving.run_for(10 * MS);
                // Refining weighs on the link no more than motion does.
                let (now, then) = (sim.bitrate(owner), moving.bitrate(owner));
                assert!(now >= then, "{now:?} < {then:?} at {:?}", sim.now());
                let sent = sim.delivery_sent(owner, viewer);
                assert!(
                    sent == delivery || sent == moving.delivery_sent(owner, viewer),
                    "{sent:?} at {:?}",
                    sim.now()
                );
                assert_eq!(sim.tile(viewer, share), Some(Tile::Live));
            }
            assert!(sim.refines(owner) - refines >= 25);
            assert_eq!(sim.decode_errors(viewer), 0);
        },
    );
}
