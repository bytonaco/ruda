//! Share audio over the simulated network, each scenario over many seeds.

use ruda_room::JoinState;
use ruda_sim::{PeerIx, Sim, check};
use ruda_transport::mem::LinkConfig;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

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

#[test]
fn a_viewer_hears_a_share_with_audio_and_has_audio_says_so() {
    check("a_viewer_hears_a_share_with_audio", |sim| {
        let (owner, m) = room(sim, 2);
        sim.set_share_audio(owner, true);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| m.iter().all(|&p| s.shares_seen(p).len() == 1)));
        assert!(sim.shares_seen(m[1])[0].1.has_audio);
        sim.watch(m[0], share);
        sim.run_for(3 * SECOND);
        // 3 s at 5 ms a step, minus the buffer filling.
        assert!(
            sim.audio_steps(m[0], share) > 450,
            "{}",
            sim.audio_steps(m[0], share)
        );
        // A Member that did not subscribe hears nothing.
        assert_eq!(sim.audio_steps(m[1], share), 0);
    });
}

#[test]
fn without_the_toggle_a_share_is_silent() {
    check("without_the_toggle_a_share_is_silent", |sim| {
        let (owner, m) = room(sim, 1);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
        assert!(!sim.shares_seen(m[0])[0].1.has_audio);
        sim.watch(m[0], share);
        sim.run_for(SECOND);
        assert_eq!(sim.audio_steps(m[0], share), 0);
    });
}

#[test]
fn audio_survives_a_lossy_link_with_fec_and_concealment() {
    check("audio_survives_a_lossy_link", |sim| {
        let (owner, m) = room(sim, 1);
        sim.set_link(
            owner,
            m[0],
            LinkConfig {
                loss: 0.05,
                ..LinkConfig::default()
            },
        );
        sim.set_share_audio(owner, true);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
        sim.watch(m[0], share);
        sim.run_for(3 * SECOND);
        let stats = sim.audio_stats(m[0], share).unwrap();
        assert!(stats.played + stats.recovered > 200, "{stats:?}");
        assert!(stats.recovered > 0, "{stats:?}");
        assert!(sim.audio_steps(m[0], share) > 400);
    });
}

#[test]
fn a_lost_loopback_drops_audio_for_everyone_and_video_goes_on() {
    check("a_lost_loopback_drops_audio_for_everyone", |sim| {
        let (owner, m) = room(sim, 2);
        sim.set_share_audio(owner, true);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| m.iter().all(|&p| s.shares_seen(p).len() == 1)));
        sim.watch(m[0], share);
        sim.run_for(2 * SECOND);
        let (audio, video) = (sim.audio_steps(m[0], share), sim.frames_received(m[0]));
        assert!(audio > 0 && video > 0);

        sim.fail_audio(owner);
        assert!(sim.run_until(2 * SECOND, |s| !s.shares_seen(m[1])[0].1.has_audio));
        // The Share lives, frames still arrive.
        assert!(sim.sharing(owner));
        let video_then = sim.frames_received(m[0]);
        sim.run_for(2 * SECOND);
        assert!(sim.frames_received(m[0]) > video_then + 30);
    });
}
