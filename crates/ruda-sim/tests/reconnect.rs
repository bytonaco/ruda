//! Reconnect and grace scenarios, each run over many seeds.

use ruda_media::Tile;
use ruda_proto::CloseCode;
use ruda_room::{GRACE, JoinEnd, JoinState, MemberStatus, PeerLink};
use ruda_sim::{PeerIx, Sim, check};
use ruda_transport::IDLE_TIMEOUT;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

/// A Room Owner with `n` admitted Members, fully meshed.
fn room(sim: &mut Sim, n: usize) -> (PeerIx, Vec<PeerIx>) {
    let owner = sim.add_owner("Owner");
    let invite = sim.invite(owner);
    let members: Vec<_> = (0..n)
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
    let mut all = vec![owner];
    all.extend(&members);
    assert!(sim.run_until(5 * SECOND, |s| full_mesh(s, &all)));
    (owner, members)
}

fn full_mesh(sim: &Sim, peers: &[PeerIx]) -> bool {
    peers
        .iter()
        .all(|&a| peers.iter().all(|&b| a == b || sim.linked(a, b)))
}

#[test]
fn a_brief_drop_goes_unnoticed() {
    check("a_brief_drop_goes_unnoticed", |sim| {
        let (owner, m) = room(sim, 2);
        sim.set_offline(m[0], true);
        sim.run_for(IDLE_TIMEOUT / 2);
        sim.set_offline(m[0], false);
        sim.run_for(SECOND);
        let all = [owner, m[0], m[1]];
        assert!(full_mesh(sim, &all));
        assert!(sim.closes(m[0]).is_empty());
        assert_eq!(sim.member_status(m[0]), Some(MemberStatus::InRoom));
    });
}

#[test]
fn pair_drop_and_redial() {
    check("pair_drop_and_redial", |sim| {
        let (owner, m) = room(sim, 2);
        let epoch = sim.roster(owner).unwrap().epoch;
        sim.set_down(m[0], m[1], true);
        assert!(sim.run_until(IDLE_TIMEOUT + SECOND, |s| {
            s.peer_link(m[0], m[1]) == Some(PeerLink::Reconnecting)
                && s.peer_link(m[1], m[0]) == Some(PeerLink::Reconnecting)
        }));
        sim.run_for(5 * SECOND);
        sim.set_down(m[0], m[1], false);
        // The smaller EndpointId redials within one 5 s backoff step.
        assert!(sim.run_until(6 * SECOND, |s| s.linked(m[0], m[1])));
        // Silent: no new admission, the roster never changed.
        assert_eq!(sim.roster(owner).unwrap().epoch, epoch);
        assert!(sim.requests(owner).is_empty());
        assert!(full_mesh(sim, &[owner, m[0], m[1]]));
    });
}

#[test]
fn a_member_link_failing_past_grace_keeps_retrying_and_says_cant_reach() {
    check("a_member_link_failing_past_grace_keeps_retrying", |sim| {
        let (owner, m) = room(sim, 2);
        sim.set_down(m[0], m[1], true);
        sim.run_for(IDLE_TIMEOUT + GRACE + SECOND);
        for (a, b) in [(m[0], m[1]), (m[1], m[0])] {
            assert_eq!(sim.peer_link(a, b), Some(PeerLink::Unreachable));
            assert_eq!(sim.member_status(a), Some(MemberStatus::InRoom));
            assert!(sim.linked(a, owner));
        }
        assert_eq!(sim.members(owner), [owner, m[0], m[1]]);
        sim.run_for(30 * SECOND);
        sim.set_down(m[0], m[1], false);
        assert!(sim.run_until(6 * SECOND, |s| s.linked(m[0], m[1])));
    });
}

#[test]
fn owner_link_drop_resumes_silently_within_grace() {
    check("owner_link_drop_resumes_silently_within_grace", |sim| {
        let (owner, m) = room(sim, 2);
        let epoch = sim.roster(owner).unwrap().epoch;
        sim.set_down(owner, m[0], true);
        assert!(sim.run_until(IDLE_TIMEOUT + SECOND, |s| {
            s.reconnecting(owner) == [m[0]]
                && matches!(s.member_status(m[0]), Some(MemberStatus::OwnerAway { .. }))
        }));
        sim.run_for(5 * SECOND);
        sim.set_down(owner, m[0], false);
        assert!(sim.run_until(6 * SECOND, |s| s.linked(owner, m[0])));
        assert_eq!(sim.member_status(m[0]), Some(MemberStatus::InRoom));
        assert!(sim.reconnecting(owner).is_empty());
        assert_eq!(sim.roster(owner).unwrap().epoch, epoch);
        assert!(!sim.was_asked(owner, m[0]) || sim.requests(owner).is_empty());
        sim.run_for(GRACE);
        assert_eq!(sim.members(owner), [owner, m[0], m[1]]);
    });
}

#[test]
fn rejoin_after_grace() {
    check("rejoin_after_grace", |sim| {
        let (owner, m) = room(sim, 2);
        let epoch = sim.roster(owner).unwrap().epoch;
        sim.set_offline(m[0], true);
        assert!(sim.run_until(IDLE_TIMEOUT + GRACE + SECOND, |s| {
            s.members(owner) == [owner, m[1]]
                && s.member_status(m[0]) == Some(MemberStatus::Disconnected)
        }));
        // Every remaining Member got the new roster.
        assert!(sim.run_until(SECOND, |s| s.roster(m[1]).unwrap().epoch == epoch + 1));
        sim.set_offline(m[0], false);
        sim.rejoin(m[0]);
        assert!(sim.run_until(5 * SECOND, |s| s.requests(owner) == [m[0]]));
        sim.admit(owner, m[0]);
        let all = [owner, m[1], m[0]];
        assert!(sim.run_until(5 * SECOND, |s| {
            s.members(owner) == all && full_mesh(s, &all)
        }));
    });
}

#[test]
fn owner_drop_counts_down_and_ends_the_room() {
    check("owner_drop_counts_down_and_ends_the_room", |sim| {
        let (owner, m) = room(sim, 2);
        let share = sim.start_share(m[0]).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(m[1]).len() == 1));
        sim.watch(m[1], share);
        let knocker = sim.add_joiner("Late", sim.invite(owner));
        assert!(sim.run_until(SECOND, |s| s.requests(owner) == [knocker]));

        sim.set_offline(owner, true);
        assert!(sim.run_until(IDLE_TIMEOUT + SECOND, |s| {
            m.iter()
                .all(|&p| matches!(s.member_status(p), Some(MemberStatus::OwnerAway { .. })))
        }));
        let Some(MemberStatus::OwnerAway { room_ends_at }) = sim.member_status(m[1]) else {
            unreachable!()
        };
        assert!(room_ends_at > sim.now() + 25 * SECOND);
        // The pending knock is cancelled.
        assert!(matches!(
            sim.join_state(knocker),
            JoinState::Ended(JoinEnd::ConnectionLost)
        ));
        // Shares keep running over the mesh.
        let shown = sim.shown(m[1], share).len();
        sim.run_for(5 * SECOND);
        assert!(sim.shown(m[1], share).len() > shown + 100);

        assert!(sim.run_until(GRACE, |s| {
            m.iter()
                .all(|&p| s.member_status(p) == Some(MemberStatus::Ended(CloseCode::RoomEnded)))
        }));
        assert!(!sim.linked(m[0], m[1]));
    });
}

#[test]
fn viewer_tile_freezes_then_dims_and_resubscribe_brings_an_idr() {
    check("viewer_tile_freezes_then_dims", |sim| {
        let (_, m) = room(sim, 2);
        let share = sim.start_share(m[0]).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(m[1]).len() == 1));
        sim.watch(m[1], share);
        assert!(sim.run_until(2 * SECOND, |s| s.shown(m[1], share).len() >= 10));
        assert_eq!(sim.tile(m[1], share), Some(Tile::Live));
        sim.set_down(m[0], m[1], true);
        // No frame for a second: dimmed, "Reconnecting…", audio muted.
        assert!(sim.run_until(2 * SECOND, |s| s.tile(m[1], share)
            == Some(Tile::Reconnecting)));
        // The link drops: the tile stays, frozen on the last frame.
        assert!(sim.run_until(IDLE_TIMEOUT, |s| {
            s.peer_link(m[1], m[0]) == Some(PeerLink::Reconnecting)
        }));
        assert_eq!(sim.shares_seen(m[1]).len(), 1);
        assert_eq!(sim.tile(m[1], share), Some(Tile::Reconnecting));

        let idrs = sim.keyframe_times(m[0]).len();
        sim.set_down(m[0], m[1], false);
        assert!(sim.run_until(8 * SECOND, |s| s.tile(m[1], share) == Some(Tile::Live)));
        assert!(
            sim.keyframe_times(m[0]).len() > idrs,
            "resubscribe asks an IDR"
        );
        assert_eq!(sim.decode_errors(m[1]), 0);
    });
}

#[test]
fn duplicate_dial_after_a_half_open_link_is_superseded() {
    check(
        "duplicate_dial_after_a_half_open_link_is_superseded",
        |sim| {
            let (owner, m) = room(sim, 2);
            let (a, b) = if sim.id(m[0]) < sim.id(m[1]) {
                (m[0], m[1])
            } else {
                (m[1], m[0])
            };
            // `a` redials while `b` still holds the old connection.
            sim.dial_mesh(a, b);
            assert!(sim.run_until(SECOND, |s| {
                s.closes(b).contains(&(a, CloseCode::Superseded))
            }));
            sim.run_for(SECOND);
            assert!(full_mesh(sim, &[owner, a, b]));
            assert_eq!(sim.peer_link(b, a), Some(PeerLink::Connected));
        },
    );
}
