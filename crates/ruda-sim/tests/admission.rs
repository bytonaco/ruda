//! Admission scenarios, each run over many seeds.

use ruda_proto::{CloseCode, InviteToken, RoomId};
use ruda_room::{JoinEnd, JoinState, MAX_MEMBERS};
use ruda_sim::{Sim, check};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

fn ended(code: CloseCode) -> JoinState {
    JoinState::Ended(JoinEnd::Closed(code))
}

/// Owner and one knocking joiner whose request has reached the Room Owner.
fn knocked(sim: &mut Sim) -> (usize, usize) {
    let owner = sim.add_owner("Owner");
    let joiner = sim.add_joiner("Ana", sim.invite(owner));
    assert!(sim.run_until(SECOND, |s| {
        s.requests(owner) == [joiner] && s.join_state(joiner) == &JoinState::Waiting
    }));
    (owner, joiner)
}

#[test]
fn admit() {
    check("admit", |sim| {
        let (owner, joiner) = knocked(sim);
        sim.admit(owner, joiner);
        assert!(sim.run_until(SECOND, |s| matches!(
            s.join_state(joiner),
            JoinState::Admitted(_)
        )));
        let JoinState::Admitted(roster) = sim.join_state(joiner) else {
            unreachable!()
        };
        let names: Vec<_> = roster.members.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Owner", "Ana"]);
        assert_eq!(sim.members(owner), [owner, joiner]);
        assert!(sim.requests(owner).is_empty());
    });
}

#[test]
fn decline() {
    check("decline", |sim| {
        let (owner, joiner) = knocked(sim);
        sim.decline(owner, joiner);
        assert!(sim.run_until(SECOND, |s| s.join_state(joiner)
            == &ended(CloseCode::Declined)));
        assert_eq!(sim.members(owner), [owner]);
        assert!(sim.requests(owner).is_empty());
    });
}

#[test]
fn timeout() {
    check("timeout", |sim| {
        let (owner, joiner) = knocked(sim);
        sim.run_for(Duration::from_secs(118));
        assert_eq!(sim.join_state(joiner), &JoinState::Waiting);
        assert!(sim.run_until(3 * SECOND, |s| s.join_state(joiner)
            == &ended(CloseCode::AdmissionTimeout)));
        assert!(sim.requests(owner).is_empty());
        assert_eq!(sim.members(owner), [owner]);
    });
}

#[test]
fn ninth_refused() {
    check("ninth_refused", |sim| {
        let owner = sim.add_owner("Owner");
        let invite = sim.invite(owner);
        for n in 1..MAX_MEMBERS {
            let joiner = sim.add_joiner(&format!("Peer {n}"), invite.clone());
            assert!(sim.run_until(SECOND, |s| s.requests(owner) == [joiner]));
            sim.admit(owner, joiner);
            assert!(sim.run_until(SECOND, |s| matches!(
                s.join_state(joiner),
                JoinState::Admitted(_)
            )));
        }
        assert_eq!(sim.members(owner).len(), MAX_MEMBERS);
        let ninth = sim.add_joiner("Ninth", invite);
        assert!(sim.run_until(SECOND, |s| s.join_state(ninth)
            == &ended(CloseCode::RoomFull)));
        assert!(!sim.was_asked(owner, ninth));
    });
}

#[test]
fn repeat_knock_supersedes_the_old_connection() {
    check("repeat_knock_supersedes_the_old_connection", |sim| {
        let (owner, joiner) = knocked(sim);
        sim.reknock(joiner);
        assert_eq!(sim.join_state(joiner), &JoinState::Knocking);
        assert!(sim.run_until(SECOND, |s| s.join_state(joiner) == &JoinState::Waiting));
        // The old connection closing must not withdraw the request.
        sim.run_for(SECOND);
        assert_eq!(sim.requests(owner), [joiner]);
        sim.admit(owner, joiner);
        assert!(sim.run_until(SECOND, |s| matches!(
            s.join_state(joiner),
            JoinState::Admitted(_)
        )));
    });
}

#[test]
fn bad_token_refused() {
    check("bad_token_refused", |sim| {
        let owner = sim.add_owner("Owner");
        let mut bad_token = sim.invite(owner);
        bad_token.token = InviteToken([0xee; 16]);
        let mut bad_room = sim.invite(owner);
        bad_room.room_id = RoomId([0xee; 16]);
        let a = sim.add_joiner("Mallory", bad_token);
        let b = sim.add_joiner("Trudy", bad_room);
        assert!(sim.run_until(SECOND, |s| {
            s.join_state(a) == &ended(CloseCode::Refused)
                && s.join_state(b) == &ended(CloseCode::Refused)
        }));
        assert!(!sim.was_asked(owner, a));
        assert!(!sim.was_asked(owner, b));
    });
}

#[test]
fn same_seed_replays_the_same_run() {
    let run = |seed| {
        let mut sim = Sim::new(seed);
        let (owner, joiner) = knocked(&mut sim);
        sim.admit(owner, joiner);
        sim.run_for(SECOND);
        sim.trace().to_vec()
    };
    assert_eq!(run(3), run(3));
    assert_ne!(run(3), run(4));
}
