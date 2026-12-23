//! Screen share over shaped links: delay, datagram loss, a frame bandwidth
//! cap and a Direct/Relayed tag. The sim loses no packets inside a frame
//! stream, so there is no QUIC retransmit or head-of-line cost.
//!
//! A delta gets a flat 250 ms to arrive, whatever its size (only an IDR or
//! LTR-P frame gets longer), so a path that cannot carry the base layer
//! fails visibly. A delta too big for the link is therefore reset and
//! recovered from. The bounds below allow that and hold what must stay
//! true around it.

use ruda_media::{preset_bitrate, preset_floor};
use ruda_proto::{Delivery, Preset};
use ruda_room::JoinState;
use ruda_sim::{Lose, PeerIx, Sim, check};
use ruda_transport::Path;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

// ---------------------------------------------------------------- helpers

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

/// Sets bandwidth in bits per second, one-way delay and path.
fn shape(sim: &mut Sim, a: PeerIx, b: PeerIx, bps: u64, delay_ms: u64, path: Path) {
    let mut link = sim.link(a, b);
    link.bandwidth = Some(bps / 8);
    link.delay = Duration::from_millis(delay_ms);
    link.path = path;
    sim.set_link(a, b, link);
}

/// What a run looked like to the Viewer.
#[derive(Debug, Default)]
struct Run {
    /// Longest stretch with no new frame shown.
    longest_freeze: Duration,
    /// Stretches with no new frame for at least 500 ms.
    freezes: u32,
    shown: usize,
    min_estimate: u32,
    min_bitrate: u32,
    paused_for: Duration,
}

/// Runs `total` in 50 ms steps and records freezes and rate control.
fn watch_run(
    sim: &mut Sim,
    owner: PeerIx,
    viewer: PeerIx,
    share: ruda_proto::ShareId,
    total: Duration,
) -> Run {
    const STEP: Duration = Duration::from_millis(50);
    let mut run = Run {
        min_estimate: u32::MAX,
        min_bitrate: u32::MAX,
        ..Run::default()
    };
    let start = sim.shown(viewer, share).len();
    let (mut last_count, mut still_for) = (start, Duration::ZERO);
    let mut t = Duration::ZERO;
    while t < total {
        sim.run_for(STEP);
        t += STEP;
        let n = sim.shown(viewer, share).len();
        if n > last_count {
            if still_for >= 500 * MS {
                run.freezes += 1;
            }
            still_for = Duration::ZERO;
        } else {
            still_for += STEP;
            run.longest_freeze = run.longest_freeze.max(still_for);
        }
        last_count = n;
        if let Some(e) = sim.rate_estimate(owner, viewer) {
            run.min_estimate = run.min_estimate.min(e);
        }
        if let Some(b) = sim.bitrate(owner) {
            run.min_bitrate = run.min_bitrate.min(b);
        }
        if sim.delivery_sent(owner, viewer) == Some(Delivery::Paused) {
            run.paused_for += STEP;
        }
    }
    run.shown = last_count - start;
    eprintln!("seed {}: {run:?}", sim.seed());
    run
}

// ---------------------------------------------- Phase A: late frames, resets

/// One frame in 30 is big (a scene change). The link carries the average
/// rate with room to spare, but at the preset's 5 Mbps the big delta is
/// 320 KB, 430 ms on this link: past its deadline. Two resets teach the
/// estimate a size that fits, and then there are no more.
#[test]
fn a_big_delta_on_a_link_with_room_is_not_a_fault() {
    check("a_big_delta_on_a_link_with_room_is_not_a_fault", |sim| {
        let (owner, viewer) = pair(sim);
        sim.complex_every(owner, 30);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
        shape(sim, owner, viewer, 6_000_000, 40, Path::Direct);
        sim.watch(viewer, share);
        sim.run_for(3 * SECOND);

        let keyframes = sim.keyframe_times(owner).len();
        let (learning, _) = sim.resets(owner, viewer);
        assert!(learning <= 2, "{learning} deadline resets to settle");
        let run = watch_run(sim, owner, viewer, share, 20 * SECOND);

        let (deadline_misses, _) = sim.resets(owner, viewer);
        assert_eq!(
            deadline_misses, learning,
            "big frames were still reset once the estimate settled"
        );
        assert_eq!(sim.keyframe_times(owner).len(), keyframes, "recovery IDRs");
        assert_eq!(run.freezes, 0);
        assert!(
            run.min_bitrate >= preset_floor(Preset::Balanced),
            "bitrate fell to {} on a link with room",
            run.min_bitrate
        );
        assert_eq!(sim.decode_errors(viewer), 0);
    });
}

/// Item 4. No LTR (as on Intel and AMD): a lost base delta needs an IDR.
/// Recovery must come once, and not be followed by a second.
#[test]
fn losing_a_base_delta_without_ltr_recovers_with_one_idr() {
    check(
        "losing_a_base_delta_without_ltr_recovers_with_one_idr",
        |sim| {
            let (owner, viewer) = pair(sim);
            sim.set_ltr(owner, false);
            sim.set_keyframe_frames(owner, 15);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
            shape(sim, owner, viewer, 5_000_000, 40, Path::Direct);
            sim.watch(viewer, share);
            sim.run_for(3 * SECOND);

            let before = sim.keyframe_times(owner).len();
            sim.lose_next(owner, viewer, Lose::Base);
            let run = watch_run(sim, owner, viewer, share, 8 * SECOND);

            assert_eq!(sim.keyframe_times(owner).len(), before + 1, "IDR loop");
            assert!(run.longest_freeze < 1500 * MS, "{:?}", run.longest_freeze);
            assert_eq!(sim.decode_errors(viewer), 0);
        },
    );
}

// ----------------------------------------------- Phase B: bitrate control

/// A new Viewer starts at the preset's target, so a slow link sheds the
/// frames sent before the first Feedback cuts it: at 2 Mbps about three fit
/// in one deadline. The estimate ramping back past the link's rate costs
/// one more such burst. Neither may become an IDR loop or a long freeze.
#[test]
fn a_viewer_on_a_slow_link_gets_a_picture_without_a_burst_of_resets() {
    check(
        "a_viewer_on_a_slow_link_gets_a_picture_without_a_burst_of_resets",
        |sim| {
            let (owner, viewer) = pair(sim);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
            shape(sim, owner, viewer, 2_000_000, 60, Path::Direct);

            sim.watch(viewer, share);
            assert!(
                sim.run_until(3 * SECOND, |s| !s.shown(viewer, share).is_empty()),
                "no first picture within 3 s"
            );
            let run = watch_run(sim, owner, viewer, share, 10 * SECOND);

            let (deadline_misses, _) = sim.resets(owner, viewer);
            assert!(deadline_misses <= 6, "{deadline_misses} deadline resets");
            assert!(run.freezes <= 1, "{run:?}");
            // The first picture, then at most one recovery per burst.
            assert!(sim.keyframe_times(owner).len() <= 4, "IDR loop");
        },
    );
}

/// Item 6. A still screen sends tiny frames. The first motion after it must
/// not read as congestion and crash the estimate.
#[test]
fn motion_after_a_still_screen_does_not_crash_the_estimate() {
    check(
        "motion_after_a_still_screen_does_not_crash_the_estimate",
        |sim| {
            let (owner, viewer) = pair(sim);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
            shape(sim, owner, viewer, 8_000_000, 30, Path::Direct);
            sim.watch(viewer, share);
            sim.run_for(3 * SECOND);

            sim.set_source_still(owner, true);
            sim.run_for(6 * SECOND);
            sim.set_source_still(owner, false);
            let run = watch_run(sim, owner, viewer, share, 6 * SECOND);

            assert!(
                run.min_estimate >= preset_floor(Preset::Balanced),
                "estimate fell to {}",
                run.min_estimate
            );
            assert_eq!(sim.delivery_sent(owner, viewer), Some(Delivery::Full));
        },
    );
}

/// Item 7. After a real dip the bitrate must come back in seconds, not
/// tens of seconds.
#[test]
fn bitrate_recovers_within_ten_seconds_of_a_dip() {
    check("bitrate_recovers_within_ten_seconds_of_a_dip", |sim| {
        let (owner, viewer) = pair(sim);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
        sim.watch(viewer, share);
        shape(sim, owner, viewer, 2_000_000, 30, Path::Direct);
        sim.run_for(8 * SECOND);

        shape(sim, owner, viewer, 10_000_000, 30, Path::Direct);
        sim.run_for(10 * SECOND);

        let target = preset_bitrate(Preset::Balanced);
        let now = sim.bitrate(owner).unwrap();
        assert!(now >= target * 8 / 10, "bitrate {now} of target {target}");
    });
}

/// Item 8. A 2.5 s dip to a very slow link must not pause the Viewer for
/// longer than the dip plus a short resume.
#[test]
fn a_short_dip_does_not_freeze_the_picture_for_long() {
    check("a_short_dip_does_not_freeze_the_picture_for_long", |sim| {
        let (owner, viewer) = pair(sim);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
        shape(sim, owner, viewer, 6_000_000, 30, Path::Direct);
        sim.watch(viewer, share);
        sim.run_for(3 * SECOND);

        shape(sim, owner, viewer, 300_000, 30, Path::Direct);
        sim.run_for(2500 * MS);
        shape(sim, owner, viewer, 6_000_000, 30, Path::Direct);
        let run = watch_run(sim, owner, viewer, share, 12 * SECOND);

        assert!(run.longest_freeze < 4 * SECOND, "{:?}", run.longest_freeze);
        assert!(run.paused_for < 3 * SECOND, "{:?}", run.paused_for);
        assert_eq!(sim.delivery_sent(owner, viewer), Some(Delivery::Full));
    });
}

/// Datagram loss hits Feedback and nothing else in the sim's frame model.
/// Lost Feedback must not read as a dead path (`DARK_CUT` halving).
#[test]
fn lost_feedback_on_a_good_link_does_not_halve_the_bitrate() {
    check(
        "lost_feedback_on_a_good_link_does_not_halve_the_bitrate",
        |sim| {
            let (owner, viewer) = pair(sim);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
            let mut link = sim.link(owner, viewer);
            link.loss = 0.10;
            link.delay = 30 * MS;
            link.bandwidth = Some(10_000_000 / 8);
            sim.set_link(owner, viewer, link);
            sim.watch(viewer, share);
            sim.run_for(3 * SECOND);

            let run = watch_run(sim, owner, viewer, share, 15 * SECOND);
            assert!(
                run.min_bitrate >= preset_bitrate(Preset::Balanced) / 2,
                "bitrate fell to {}",
                run.min_bitrate
            );
            assert_eq!(run.freezes, 0);
        },
    );
}

// ----------------------------------------------- Phase C: path handling

/// Item 9. Hole-punching succeeds: the path goes Relayed -> Direct at the
/// same capacity. The estimate must survive; it used to restart at the
/// floor. (The other way, Direct -> Relayed, still drops to the floor: the
/// documented policy, checked in `ruda-media/tests/feedback.rs`.)
#[test]
fn a_path_that_gets_better_keeps_the_estimate() {
    check("a_path_that_gets_better_keeps_the_estimate", |sim| {
        let (owner, viewer) = pair(sim);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
        shape(sim, owner, viewer, 8_000_000, 30, Path::Relayed);
        sim.watch(viewer, share);
        sim.run_for(8 * SECOND);
        let before = sim.rate_estimate(owner, viewer).unwrap();

        shape(sim, owner, viewer, 8_000_000, 30, Path::Direct);
        sim.run_for(SECOND);
        let after = sim.rate_estimate(owner, viewer).unwrap();
        assert!(
            after >= before * 8 / 10,
            "estimate {after} after the flip, was {before}"
        );
        assert!(sim.bitrate(owner).unwrap() >= preset_floor(Preset::Balanced) * 2);
    });
}

/// A relayed 4 Mbps link with a 120 ms round trip and a big frame every 45.
/// That frame is 144 KB even at the preset's floor, 290 ms on this link, so
/// no bitrate gets it in on time: it is reset whenever it is in a layer the
/// Viewer gets, at most once every 3 s on the base layer alone. The picture
/// must go on at the base layer's rate, recovering without IDRs.
#[test]
fn a_relayed_link_streams_without_deadline_resets() {
    check("a_relayed_link_streams_without_deadline_resets", |sim| {
        let (owner, viewer) = pair(sim);
        sim.complex_every(owner, 45);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
        shape(sim, owner, viewer, 4_000_000, 60, Path::Relayed);
        sim.watch(viewer, share);
        sim.run_for(5 * SECOND);

        let keyframes = sim.keyframe_times(owner).len();
        let (before, _) = sim.resets(owner, viewer);
        let run = watch_run(sim, owner, viewer, share, 20 * SECOND);
        let (deadline_misses, _) = sim.resets(owner, viewer);
        let misses = deadline_misses - before;
        assert!(misses <= 7, "{misses} deadline resets in 20 s");
        // Without LTR each reset is answered by one IDR.
        let idrs = sim.keyframe_times(owner).len() - keyframes;
        assert!(idrs as u64 <= misses, "{idrs} IDRs for {misses} resets");
        assert_eq!(run.freezes, 0, "{run:?}");
        assert!(run.shown >= 20 * 12, "{} frames in 20 s", run.shown);
        assert_eq!(sim.decode_errors(viewer), 0);
    });
}

// ------------------------------------------------ Phase D: connection

/// Item 15. The link is down while the first dial runs, then comes back
/// within the dial timeout. The Member must end up linked, with no Room
/// teardown.
#[test]
fn a_link_that_comes_back_within_the_dial_window_connects() {
    check(
        "a_link_that_comes_back_within_the_dial_window_connects",
        |sim| {
            let owner = sim.add_owner("Owner");
            let joiner = sim.add_joiner("Peer", sim.invite(owner));
            sim.set_down(owner, joiner, true);
            sim.run_for(4 * SECOND);
            sim.set_down(owner, joiner, false);

            assert!(
                sim.run_until(10 * SECOND, |s| s.requests(owner) == [joiner]),
                "the Member never reached the Owner after the link returned"
            );
        },
    );
}

// ----------------------------------------------------------------------
// Not representable here, so not drafted:
// - Item 13 (breach decay): a unit test in `ruda-proto/src/limits.rs`
//   (feed 8 spread-out breaches; the connection must stay open).
// - Item 14 (send off the poll loop): the sim steps one thread, so a slow
//   poll cannot happen. Needs a test around `ruda/src/main.rs` or a latency
//   assertion on `Sim::max_slot_wait` under an injected slow Room tick.
// - Item 11 (direct addresses over the Room channel): needs real iroh;
//   test with `ruda-transport/patchbay`.
// - QUIC retransmit and packet loss inside a frame: patchbay only.
