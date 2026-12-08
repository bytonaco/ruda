//! Codec and GPU failures in a Room, with scripted fakes, over many seeds.

use ruda_proto::ShareId;
use ruda_room::JoinState;
use ruda_sim::{PeerIx, Sim, check};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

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

/// The Owner shares and both Members watch.
fn sharing(sim: &mut Sim) -> (PeerIx, [PeerIx; 2], ShareId) {
    let (owner, m) = room(sim, 2);
    let share = sim.start_share(owner).unwrap();
    assert!(sim.run_until(SECOND, |s| m.iter().all(|&p| s.shares_seen(p).len() == 1)));
    for &p in &m {
        sim.watch(p, share);
    }
    sim.run_for(SECOND);
    (owner, [m[0], m[1]], share)
}

#[test]
fn three_codec_errors_recover_and_the_viewers_keep_getting_frames() {
    check(
        "three_codec_errors_recover_and_the_viewers_keep_getting_frames",
        |sim| {
            let (owner, [a, b], share) = sharing(sim);
            for _ in 0..3 {
                sim.fail_encodes(owner, 1);
                sim.run_for(SECOND);
            }
            sim.fail_decodes(a, 1);
            sim.run_for(SECOND);
            assert!(sim.sharing(owner));
            assert_eq!(sim.share_failure(owner), None);
            assert!(!sim.decode_failed(a, share));
            for p in [a, b] {
                let before = sim.shown(p, share).len();
                sim.run_for(SECOND);
                assert!(sim.shown(p, share).len() > before + 10);
            }
        },
    );
}

#[test]
fn a_fourth_encoder_error_in_ten_seconds_stops_the_share_for_everyone() {
    check(
        "a_fourth_encoder_error_in_ten_seconds_stops_the_share_for_everyone",
        |sim| {
            let (owner, [a, b], _) = sharing(sim);
            for _ in 0..4 {
                sim.fail_encodes(owner, 1);
                sim.run_for(SECOND / 2);
            }
            assert!(!sim.sharing(owner));
            assert!(sim.share_failure(owner).is_some());
            assert!(sim.run_until(SECOND, |s| {
                [a, b].iter().all(|&p| s.shares_seen(p).is_empty())
            }));
        },
    );
}

#[test]
fn a_viewer_whose_decoder_keeps_failing_loses_only_its_tile_until_retry() {
    check(
        "a_viewer_whose_decoder_keeps_failing_loses_only_its_tile_until_retry",
        |sim| {
            let (owner, [a, b], share) = sharing(sim);
            for _ in 0..4 {
                sim.fail_decodes(a, 1);
                sim.run_for(SECOND / 2);
            }
            assert!(sim.decode_failed(a, share));
            assert!(!sim.decode_failed(b, share));
            assert!(sim.sharing(owner));
            let before = sim.shown(b, share).len();
            sim.run_for(SECOND);
            assert!(sim.shown(b, share).len() > before + 10);

            sim.retry_watch(a, share);
            sim.run_for(SECOND);
            assert!(!sim.decode_failed(a, share));
            let before = sim.shown(a, share).len();
            sim.run_for(SECOND);
            assert!(sim.shown(a, share).len() > before + 10);
        },
    );
}

#[test]
fn a_lost_device_on_the_sharer_and_a_viewer_is_recreated_and_the_share_resumes() {
    check(
        "a_lost_device_on_the_sharer_and_a_viewer_is_recreated_and_the_share_resumes",
        |sim| {
            let (owner, [a, b], share) = sharing(sim);
            sim.lose_device(owner);
            sim.lose_device(a);
            sim.run_for(2 * SECOND);
            assert!(sim.sharing(owner));
            assert!(!sim.decode_failed(a, share));
            for p in [a, b] {
                let before = sim.shown(p, share).len();
                sim.run_for(SECOND);
                assert!(sim.shown(p, share).len() > before + 10);
            }
        },
    );
}
