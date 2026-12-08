//! Temporal layers and pause: a slow Viewer degrades step by step while a
//! fast one keeps every frame, each run over many seeds.

use ruda_media::{SharerHint, preset_bitrate};
use ruda_proto::{Delivery, Preset};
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

/// Caps the link to `viewer` at `bps`, or lifts the cap.
fn cap(sim: &mut Sim, owner: PeerIx, viewer: PeerIx, bps: Option<u64>) {
    let mut link = sim.link(owner, viewer);
    link.bandwidth = bps.map(|b| b / 8);
    sim.set_link(owner, viewer, link);
}

#[test]
fn a_slow_viewer_goes_to_base_layer_then_pauses_and_resubscribes_while_a_fast_one_keeps_full_rate()
{
    check(
        "a_slow_viewer_goes_to_base_layer_then_pauses_and_resubscribes_while_a_fast_one_keeps_full_rate",
        |sim| {
            let (owner, m) = room(sim, 2);
            let (fast, slow) = (m[0], m[1]);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| m.iter().all(|&p| s.shares_seen(p).len() == 1)));
            sim.watch(fast, share);
            sim.watch(slow, share);
            sim.run_for(2 * SECOND);
            assert_eq!(sim.delivery_sent(owner, slow), Some(Delivery::Full));
            assert_eq!(sim.sharer_hint(owner), SharerHint::default());
            let start = sim.now();
            let fast_before = sim.shown(fast, share).len();

            // Under the floor: base layer only, and the Viewer is told.
            cap(sim, owner, slow, Some(1_000_000));
            let base_only =
                |s: &Sim| matches!(s.delivery(slow, share), Delivery::Weak | Delivery::VeryWeak);
            assert!(sim.run_until(10 * SECOND, base_only));
            let hint = sim.sharer_hint(owner);
            assert_eq!(hint.cant_keep_up, 1);
            assert!(hint.switch_to_light && !hint.upload_limited);
            let weak_from = sim.shown(slow, share).len();
            sim.run_for(3 * SECOND);
            let weak_fps = (sim.shown(slow, share).len() - weak_from) / 3;
            assert!(
                (10..=16).contains(&weak_fps),
                "base layer at {weak_fps} fps"
            );

            // Even the base layer can't get through: paused, metadata only.
            cap(sim, owner, slow, Some(150_000));
            assert!(sim.run_until(10 * SECOND, |s| s.delivery(slow, share) == Delivery::Paused));
            sim.run_for(SECOND);
            let paused_at = sim.shown(slow, share).len();
            // The paused Viewer no longer holds the encoder down.
            let target = preset_bitrate(Preset::Balanced);
            assert!(sim.run_until(10 * SECOND, |s| s.bitrate(owner) == Some(target)));
            assert_eq!(sim.shown(slow, share).len(), paused_at);
            assert_eq!(sim.shares_seen(slow).len(), 1, "metadata still arrives");

            // The path recovers: probes get through and it resubscribes.
            cap(sim, owner, slow, None);
            assert!(sim.run_until(15 * SECOND, |s| s.delivery(slow, share) != Delivery::Paused));
            assert!(sim.run_until(3 * SECOND, |s| s.shown(slow, share).len() > paused_at));
            assert!(sim.run_until(30 * SECOND, |s| s.delivery(slow, share) == Delivery::Full));
            assert_eq!(sim.sharer_hint(owner), SharerHint::default());

            // The fast Viewer kept every frame all along.
            let secs = (sim.now() - start).as_secs_f64();
            let fast_fps = (sim.shown(fast, share).len() - fast_before) as f64 / secs;
            assert!(fast_fps >= 29.0, "fast Viewer at {fast_fps:.1} fps");
            assert_eq!(sim.delivery_sent(owner, fast), Some(Delivery::Full));
            assert_eq!(sim.decode_errors(fast), 0);
            assert_eq!(sim.decode_errors(slow), 0);
        },
    );
}

#[test]
fn a_relayed_path_with_room_to_spare_keeps_both_layers() {
    check(
        "a_relayed_path_with_room_to_spare_keeps_both_layers",
        |sim| {
            let (owner, m) = room(sim, 1);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
            let mut relayed = sim.link(owner, m[0]);
            relayed.path = ruda_transport::Path::Relayed;
            relayed.delay = Duration::from_millis(80);
            sim.set_link(owner, m[0], relayed);
            sim.watch(m[0], share);
            sim.run_for(10 * SECOND);
            assert_eq!(sim.delivery_sent(owner, m[0]), Some(Delivery::Full));
            assert_eq!(sim.delivery(m[0], share), Delivery::Full);
        },
    );
}
