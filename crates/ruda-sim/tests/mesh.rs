//! Full-mesh scenarios, each run over many seeds.

use ruda_proto::CloseCode;
use ruda_room::{JoinState, MAX_MEMBERS};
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

fn full_mesh(sim: &Sim, peers: &[PeerIx]) -> bool {
    peers
        .iter()
        .all(|&a| peers.iter().all(|&b| a == b || sim.linked(a, b)))
}

#[test]
fn eight_member_room_is_a_full_mesh() {
    check("eight_member_room_is_a_full_mesh", |sim| {
        let (owner, members) = room(sim, MAX_MEMBERS - 1);
        let mut all = vec![owner];
        all.extend(&members);
        assert!(sim.run_until(SECOND, |s| full_mesh(s, &all)));
        for &m in &members {
            assert_eq!(sim.roster(m), sim.roster(owner));
        }
    });
}

#[test]
fn members_share_with_each_other_over_the_mesh() {
    check("members_share_with_each_other_over_the_mesh", |sim| {
        let (_, m) = room(sim, 2);
        let share = sim.start_share(m[0]).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(m[1]).len() == 1));
        sim.watch(m[1], share);
        assert!(sim.run_until(2 * SECOND, |s| s.shown(m[1], share).len() >= 10));
    });
}

#[test]
fn duplicate_connection_is_superseded() {
    check("duplicate_connection_is_superseded", |sim| {
        let (owner, m) = room(sim, 2);
        let mut all = vec![owner];
        all.extend(&m);
        assert!(sim.run_until(SECOND, |s| full_mesh(s, &all)));
        let (a, b) = if sim.id(m[0]) < sim.id(m[1]) {
            (m[0], m[1])
        } else {
            (m[1], m[0])
        };
        sim.dial_mesh(a, b);
        assert!(sim.run_until(SECOND, |s| {
            s.closes(b).contains(&(a, CloseCode::Superseded))
        }));
        sim.run_for(SECOND);
        assert!(full_mesh(sim, &all));
    });
}

#[test]
fn peer_outside_the_roster_is_refused() {
    check("peer_outside_the_roster_is_refused", |sim| {
        let (owner, m) = room(sim, 1);
        let eve = sim.add_joiner("Eve", sim.invite(owner));
        assert!(sim.run_until(SECOND, |s| s.requests(owner) == [eve]));
        sim.dial_mesh(eve, m[0]);
        assert!(sim.run_until(SECOND, |s| {
            s.closes(eve).contains(&(m[0], CloseCode::Refused))
        }));
        assert!(!sim.linked(m[0], eve));
    });
}
