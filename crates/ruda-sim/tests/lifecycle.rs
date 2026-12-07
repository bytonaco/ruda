//! Room lifecycle scenarios, each run over many seeds.

use ruda_proto::CloseCode;
use ruda_room::{JoinEnd, JoinState};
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
fn owner_leaving_ends_the_room_for_every_member() {
    check("owner_leaving_ends_the_room_for_every_member", |sim| {
        let (owner, members) = room(sim, 3);
        let waiting = sim.add_joiner("Waiting", sim.invite(owner));
        assert!(sim.run_until(SECOND, |s| s.requests(owner) == [waiting]));
        sim.end_room(owner);
        assert!(sim.run_until(SECOND, |s| {
            members
                .iter()
                .chain([&waiting])
                .all(|&m| s.closes(m).contains(&(owner, CloseCode::RoomEnded)))
        }));
        assert_eq!(sim.members(owner), [owner]);
        assert!(sim.requests(owner).is_empty());
    });
}

#[test]
fn a_member_leaving_closes_every_link_and_leaves_the_roster() {
    check("a_member_leaving_closes_every_link", |sim| {
        let (owner, members) = room(sim, 3);
        let mut all = vec![owner];
        all.extend(&members);
        assert!(sim.run_until(5 * SECOND, |s| full_mesh(s, &all)));
        let leaver = members[1];
        sim.leave(leaver);
        let rest = [owner, members[0], members[2]];
        // Every link the leaver had closes with `Leave`. A mesh peer may
        // close its side first, with `Removed`, once the new roster arrives.
        for p in rest {
            assert!(sim.closes(leaver).contains(&(p, CloseCode::Leave)));
        }
        assert!(sim.run_until(5 * SECOND, |s| {
            s.closes(owner).contains(&(leaver, CloseCode::Leave))
                && rest.iter().all(|&p| !s.linked(p, leaver))
                && s.members(owner) == rest
        }));
        assert!(sim.run_until(5 * SECOND, |s| full_mesh(s, &rest)));
    });
}

#[test]
fn removal_and_re_knock() {
    check("removal_and_re_knock", |sim| {
        let (owner, members) = room(sim, 3);
        let mut all = vec![owner];
        all.extend(&members);
        assert!(sim.run_until(5 * SECOND, |s| full_mesh(s, &all)));
        let removed = members[1];
        sim.remove(owner, removed);
        let rest = [owner, members[0], members[2]];
        assert!(sim.run_until(5 * SECOND, |s| {
            s.closes(removed).contains(&(owner, CloseCode::Removed))
                && [members[0], members[2]]
                    .iter()
                    .all(|&m| s.closes(m).contains(&(removed, CloseCode::Removed)))
                && s.members(owner) == rest
                && full_mesh(s, &rest)
        }));
        // The same Invite brings a new prompt.
        sim.reknock(removed);
        assert!(sim.run_until(5 * SECOND, |s| s.requests(owner) == [removed]));
        sim.admit(owner, removed);
        let again = [owner, members[0], members[2], removed];
        assert!(sim.run_until(5 * SECOND, |s| {
            s.members(owner) == again && full_mesh(s, &again)
        }));
    });
}

#[test]
fn reset_invite_refuses_the_old_one() {
    check("reset_invite_refuses_the_old_one", |sim| {
        let (owner, _) = room(sim, 1);
        let old = sim.invite(owner);
        sim.reset_invite(owner);
        assert_ne!(sim.invite(owner), old);
        let late = sim.add_joiner("Late", old);
        assert!(sim.run_until(SECOND, |s| s.join_state(late)
            == &JoinState::Ended(JoinEnd::Closed(CloseCode::Refused))));
        assert!(!sim.was_asked(owner, late));
        let fresh = sim.add_joiner("Fresh", sim.invite(owner));
        assert!(sim.run_until(SECOND, |s| s.requests(owner) == [fresh]));
    });
}
