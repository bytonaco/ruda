//! Capture permission taken away mid-Share, with a scripted fake: the Share
//! stops for everyone and only the Sharer hears why.

use ruda_room::JoinState;
use ruda_sim::{PeerIx, Sim, check};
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
fn revoked_capture_stops_the_share_for_every_viewer_and_tells_the_sharer() {
    check("capture_revoked", |sim| {
        let (_, m) = room(sim, 2);
        let (sharer, viewer) = (m[0], m[1]);
        let share = sim.start_share(sharer).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
        sim.watch(viewer, share);
        assert!(sim.run_until(2 * SECOND, |s| s.shown(viewer, share).len() >= 10));

        sim.revoke_capture(sharer);
        assert!(sim.run_until(SECOND, |s| !s.sharing(sharer)));
        assert!(sim.capture_revoked(sharer));
        assert_eq!(sim.share_failure(sharer), None, "not an encoder failure");
        assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).is_empty()));

        // Nothing restarts it: the permission is still gone.
        sim.run_for(10 * SECOND);
        assert!(!sim.sharing(sharer));
        assert!(sim.shares_seen(viewer).is_empty());
        assert!(!sim.capture_revoked(viewer));
    });
}
