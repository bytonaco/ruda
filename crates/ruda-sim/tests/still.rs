//! A still Share: capture stops delivering frames, and the Sharer answers
//! joins and recovery from the frame it kept. Each run over many seeds.

use ruda_media::{SourceStatus, Tile};
use ruda_proto::{Delivery, KeyframeReason, ShareId, ShareStatus};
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
    sim.set_share_audio(owner, true);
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
            let recoveries = sim.recoveries_sent(viewer).len();
            // The next idle repeat shows the loss at once: the Viewer asks
            // for a recovery, not a stall IDR, and gets the final picture
            // from the kept frame.
            time_to_picture(sim, viewer, share, SECOND);
            assert!(sim.recoveries_sent(viewer).len() > recoveries);
            assert_eq!(stall_requests(sim, viewer), 0);
            assert!(sim.repeats(owner) > repeats);
            assert!(*sim.shown(viewer, share).last().unwrap() > last);
            assert_eq!(sim.decode_errors(viewer), 0);
        },
    );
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

/// Runs `d` in 50 ms steps, checking `ok` after each.
fn hold(sim: &mut Sim, d: Duration, ok: impl Fn(&Sim) -> bool, what: &str) {
    let end = sim.now() + d;
    while sim.now() < end {
        sim.run_for(50 * MS);
        assert!(ok(sim), "{what} at {:?}", sim.now());
    }
}

#[test]
fn a_still_share_stays_live_for_a_minute_then_moves() {
    check("a_still_share_stays_live_for_a_minute_then_moves", |sim| {
        let (owner, m, share) = still_share(sim, 1);
        let viewer = m[0];
        sim.watch(viewer, share);
        time_to_picture(sim, viewer, share, 300 * MS);
        sim.run_for(2 * SECOND);
        let bitrate = sim.bitrate(owner);
        let stalls = stall_requests(sim, viewer);
        let audio = sim.audio_steps(viewer, share);
        hold(
            sim,
            60 * SECOND,
            |s| {
                s.tile(viewer, share) == Some(Tile::Live)
                    && s.delivery_sent(owner, viewer) == Some(Delivery::Full)
                    && s.delivery(viewer, share) == Delivery::Full
                    && s.bitrate(owner) >= bitrate
            },
            "live, full and at the same bitrate",
        );
        assert!(sim.audio_steps(viewer, share) > audio, "sound plays");
        assert_eq!(stall_requests(sim, viewer), stalls, "no stall IDR");
        let idle = sim.idle_repeats(owner);
        assert!((100..=250).contains(&idle), "{idle}");
        // Motion: every frame is a captured one again, at once.
        let shown = sim.shown(viewer, share).len();
        sim.set_source_still(owner, false);
        sim.run_for(SECOND);
        assert!(sim.shown(viewer, share).len() >= shown + 25);
        assert_eq!(sim.idle_repeats(owner), idle);
        assert_eq!(sim.tile(viewer, share), Some(Tile::Live));
        assert_eq!(sim.decode_errors(viewer), 0);
    });
}

#[test]
fn a_link_drop_during_stillness_freezes_then_reconnects() {
    check(
        "a_link_drop_during_stillness_freezes_then_reconnects",
        |sim| {
            let (owner, m, share) = still_share(sim, 1);
            let viewer = m[0];
            sim.watch(viewer, share);
            time_to_picture(sim, viewer, share, 300 * MS);
            sim.run_for(3 * SECOND);
            assert_eq!(sim.tile(viewer, share), Some(Tile::Live));
            let last = sim.now();
            sim.set_down(owner, viewer, true);
            assert!(sim.run_until(SECOND, |s| s.tile(viewer, share) != Some(Tile::Live)));
            assert!(sim.run_until(2 * SECOND, |s| s.tile(viewer, share)
                == Some(Tile::Reconnecting)));
            let took = sim.now() - last;
            assert!(took <= SECOND + 600 * MS, "{took:?}");
            sim.set_down(owner, viewer, false);
            assert!(sim.run_until(8 * SECOND, |s| s.tile(viewer, share) == Some(Tile::Live)));
            assert_eq!(sim.decode_errors(viewer), 0);
        },
    );
}

#[test]
fn a_minimised_or_closed_still_source_sends_no_repeats_and_keeps_its_label() {
    check(
        "a_minimised_or_closed_still_source_sends_no_repeats",
        |sim| {
            let (owner, m, share) = still_share(sim, 1);
            let viewer = m[0];
            sim.watch(viewer, share);
            time_to_picture(sim, viewer, share, 300 * MS);
            let status = if sim.seed().is_multiple_of(2) {
                SourceStatus::Minimised
            } else {
                SourceStatus::Closed
            };
            sim.set_source_status(owner, status);
            sim.run_for(SECOND);
            let idle = sim.idle_repeats(owner);
            let state = sim.shares_seen(viewer)[0].1.state;
            assert_ne!(state, ShareStatus::Live);
            sim.run_for(5 * SECOND);
            assert_eq!(sim.idle_repeats(owner), idle);
            assert_eq!(sim.shares_seen(viewer)[0].1.state, state);
            assert_eq!(stall_requests(sim, viewer), 0);
        },
    );
}

#[test]
fn repeats_on_a_limited_link_cut_no_bitrate_and_change_no_delivery() {
    check(
        "repeats_on_a_limited_link_cut_no_bitrate_and_change_no_delivery",
        |sim| {
            let (owner, m, share) = still_share(sim, 1);
            let viewer = m[0];
            sim.watch(viewer, share);
            time_to_picture(sim, viewer, share, 300 * MS);
            let mut link = sim.link(owner, viewer);
            link.bandwidth = Some(350_000);
            sim.set_link(owner, viewer, link);
            sim.set_source_still(owner, false);
            sim.run_for(15 * SECOND);
            sim.set_source_still(owner, true);
            // What motion left queued drains first.
            sim.run_for(2 * SECOND);
            let bitrate = sim.bitrate(owner);
            let delivery = sim.delivery_sent(owner, viewer);
            let idle = sim.idle_repeats(owner);
            hold(
                sim,
                20 * SECOND,
                |s| {
                    s.bitrate(owner) >= bitrate
                        && s.delivery_sent(owner, viewer) == delivery
                        && s.tile(viewer, share) == Some(Tile::Live)
                },
                "no cut, same Delivery, live",
            );
            assert!(sim.idle_repeats(owner) > idle + 30);
            assert_eq!(stall_requests(sim, viewer), 0);
        },
    );
}
