//! Reconnect and grace: dropped links, silent redials and what ends them.

use ruda_proto::{
    Caps, CloseCode, ControlMessage, EndpointId, Hello, HelloKind, InviteToken, PROTO, Profile,
    RoomId, Roster, RosterEntry, Welcome,
};
use ruda_room::{
    Command, GRACE, Member, MemberConfig, MemberEvent, MemberStatus, OwnerConfig, OwnerEvent,
    OwnerRoom, PeerLink, Remote, redial_delay,
};
use std::time::Duration;

const OWNER: EndpointId = EndpointId([0; 32]);
const ROOM: RoomId = RoomId([1; 16]);
const TOKEN: InviteToken = InviteToken([2; 16]);
const NOW: Duration = Duration::ZERO;
const MS: Duration = Duration::from_millis(1);
const SECOND: Duration = Duration::from_secs(1);

fn peer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn hello(kind: HelloKind) -> Hello {
    Hello {
        proto: PROTO,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
        room_id: ROOM,
        kind,
    }
}

fn from(n: u8) -> Remote {
    Remote {
        id: peer(n),
        relay_url: format!("mem://relay-{n}"),
    }
}

fn knock(n: u8) -> OwnerEvent {
    OwnerEvent::Hello {
        from: from(n),
        hello: hello(HelloKind::Knock {
            invite_token: TOKEN,
            profile: Profile {
                name: format!("Peer {n}"),
            },
        }),
    }
}

fn resume(n: u8, roster_epoch: u64) -> OwnerEvent {
    OwnerEvent::Hello {
        from: from(n),
        hello: hello(HelloKind::Resume { roster_epoch }),
    }
}

fn drain_owner(room: &mut OwnerRoom) -> Vec<Command> {
    std::iter::from_fn(|| room.poll_command()).collect()
}

fn drain(m: &mut Member) -> Vec<Command> {
    std::iter::from_fn(|| m.poll_command()).collect()
}

/// A Room with Members 1 and 2.
fn owner_room() -> OwnerRoom {
    let mut room = OwnerRoom::new(OwnerConfig {
        id: OWNER,
        relay_url: "mem://relay-0".into(),
        profile: Profile {
            name: "Owner".into(),
        },
        room_id: ROOM,
        token: TOKEN,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
    });
    for n in 1..=2 {
        room.handle(NOW, knock(n));
        room.handle(NOW, OwnerEvent::Admit(peer(n)));
    }
    drain_owner(&mut room);
    room
}

fn ids(room: &OwnerRoom) -> Vec<EndpointId> {
    room.members().iter().map(|m| m.endpoint_id).collect()
}

#[test]
fn backoff_is_half_one_two_four_then_five_seconds() {
    let delays: Vec<_> = (0..7).map(redial_delay).collect();
    assert_eq!(
        delays,
        [
            500 * MS,
            SECOND,
            2 * SECOND,
            4 * SECOND,
            5 * SECOND,
            5 * SECOND,
            5 * SECOND
        ]
    );
    assert_eq!(GRACE, 30 * SECOND);
}

#[test]
fn owner_keeps_a_dropped_member_through_the_grace() {
    let mut room = owner_room();
    room.handle(NOW, OwnerEvent::Disconnected(peer(1)));
    assert_eq!(room.reconnecting(), [peer(1)]);
    assert_eq!(room.next_timeout(), Some(GRACE));
    room.tick(GRACE - MS);
    assert_eq!(ids(&room), [OWNER, peer(1), peer(2)]);
    assert!(drain_owner(&mut room).is_empty());
}

#[test]
fn resume_within_grace_is_silent() {
    let mut room = owner_room();
    let epoch = room.roster().epoch;
    room.handle(NOW, OwnerEvent::Disconnected(peer(1)));
    room.handle(10 * SECOND, resume(1, epoch));
    let cmds = drain_owner(&mut room);
    assert!(
        matches!(&cmds[..], [
            Command::Send { to: t1, msg: ControlMessage::Welcome(_) },
            Command::Send { to: t2, msg: ControlMessage::Roster(r) },
        ] if *t1 == peer(1) && *t2 == peer(1) && r.epoch == epoch),
        "{cmds:?}"
    );
    assert!(room.reconnecting().is_empty());
    room.tick(GRACE * 2);
    assert_eq!(ids(&room), [OWNER, peer(1), peer(2)]);
}

#[test]
fn after_grace_the_owner_drops_the_member_and_sends_a_new_roster() {
    let mut room = owner_room();
    let epoch = room.roster().epoch;
    room.handle(NOW, OwnerEvent::Disconnected(peer(1)));
    room.tick(GRACE);
    assert_eq!(ids(&room), [OWNER, peer(2)]);
    let cmds = drain_owner(&mut room);
    assert!(cmds.contains(&Command::Close {
        to: peer(1),
        code: CloseCode::DroppedAfterGrace
    }));
    assert!(cmds.iter().any(|c| matches!(c,
        Command::Send { to, msg: ControlMessage::Roster(r) }
            if *to == peer(2) && r.epoch == epoch + 1)));
    // A late Resume learns it was dropped, and must knock again.
    room.handle(GRACE + SECOND, resume(1, epoch));
    assert_eq!(
        drain_owner(&mut room),
        [Command::Close {
            to: peer(1),
            code: CloseCode::DroppedAfterGrace
        }]
    );
    room.handle(GRACE + SECOND, knock(1));
    assert!(
        drain_owner(&mut room)
            .iter()
            .any(|c| matches!(c, Command::AskOwner { peer: p, .. } if *p == peer(1)))
    );
}

#[test]
fn resume_from_a_stranger_is_refused() {
    let mut room = owner_room();
    room.handle(NOW, resume(9, 1));
    assert_eq!(
        drain_owner(&mut room),
        [Command::Close {
            to: peer(9),
            code: CloseCode::Refused
        }]
    );
}

fn roster(members: &[u8], epoch: u64) -> Roster {
    Roster {
        epoch,
        members: std::iter::once(OWNER)
            .chain(members.iter().map(|n| peer(*n)))
            .map(|id| RosterEntry {
                endpoint_id: id,
                relay_url: format!("mem://relay-{}", id.0[0]),
                name: format!("Peer {}", id.0[0]),
            })
            .collect(),
    }
}

fn welcome() -> ControlMessage {
    ControlMessage::Welcome(Welcome {
        proto: PROTO,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
    })
}

/// Member `me` of a Room with Members 1, 2 and 3, every link up.
fn member(me: u8) -> Member {
    let mut m = Member::new(
        MemberConfig {
            id: peer(me),
            owner: OWNER,
            room_id: ROOM,
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
        },
        roster(&[1, 2, 3], 4),
    );
    m.tick(NOW);
    for n in [1u8, 2, 3].into_iter().filter(|n| *n != me) {
        if n > me {
            m.handle(MemberEvent::Received {
                from: peer(n),
                msg: welcome(),
            });
        } else {
            m.handle(MemberEvent::Received {
                from: peer(n),
                msg: ControlMessage::Hello(hello(HelloKind::Mesh { roster_epoch: 4 })),
            });
        }
    }
    drain(&mut m);
    m
}

fn connects(cmds: &[Command]) -> Vec<EndpointId> {
    cmds.iter()
        .filter_map(|c| match c {
            Command::Connect { to, .. } => Some(*to),
            _ => None,
        })
        .collect()
}

#[test]
fn smaller_endpoint_redials_a_lost_mesh_link_with_backoff() {
    let mut m = member(1);
    m.handle(MemberEvent::Closed { from: peer(2) });
    assert_eq!(m.peer_link(peer(2)), Some(PeerLink::Reconnecting));
    let mut at = NOW;
    for attempt in 0..6 {
        at += redial_delay(attempt);
        m.tick(at - MS);
        assert!(connects(&drain(&mut m)).is_empty(), "attempt {attempt}");
        m.tick(at);
        let cmds = drain(&mut m);
        assert_eq!(connects(&cmds), [peer(2)], "attempt {attempt}");
        assert!(cmds.iter().any(|c| matches!(c,
            Command::Send { msg: ControlMessage::Hello(h), .. }
                if h.kind == HelloKind::Mesh { roster_epoch: 4 })));
        m.handle(MemberEvent::Closed { from: peer(2) });
    }
    m.tick(at + redial_delay(6));
    drain(&mut m);
    m.handle(MemberEvent::Received {
        from: peer(2),
        msg: welcome(),
    });
    assert_eq!(m.peer_link(peer(2)), Some(PeerLink::Connected));
    assert!(m.connected().contains(&peer(2)));
}

#[test]
fn larger_endpoint_waits_for_the_redial() {
    let mut m = member(2);
    m.handle(MemberEvent::Closed { from: peer(1) });
    m.tick(10 * SECOND);
    assert!(connects(&drain(&mut m)).is_empty());
    m.handle(MemberEvent::Received {
        from: peer(1),
        msg: ControlMessage::Hello(hello(HelloKind::Mesh { roster_epoch: 4 })),
    });
    assert!(drain(&mut m).iter().any(|c| matches!(c,
        Command::Send { to, msg: ControlMessage::Welcome(_) } if *to == peer(1))));
    assert_eq!(m.peer_link(peer(1)), Some(PeerLink::Connected));
}

#[test]
fn a_mesh_link_down_past_grace_is_unreachable_but_still_retried() {
    let mut m = member(1);
    m.handle(MemberEvent::Closed { from: peer(2) });
    let mut now = NOW;
    while now < 120 * SECOND {
        now += 100 * MS;
        m.tick(now);
        if !connects(&drain(&mut m)).is_empty() {
            m.handle(MemberEvent::Closed { from: peer(2) });
        }
        let expected = if now < GRACE {
            PeerLink::Reconnecting
        } else {
            PeerLink::Unreachable
        };
        assert_eq!(m.peer_link(peer(2)), Some(expected), "{now:?}");
    }
    assert_eq!(m.status(), MemberStatus::InRoom);
}

#[test]
fn member_resumes_the_owner_link_without_a_token() {
    let mut m = member(2);
    m.handle(MemberEvent::Closed { from: OWNER });
    assert_eq!(
        m.status(),
        MemberStatus::OwnerAway {
            room_ends_at: GRACE
        }
    );
    m.tick(redial_delay(0));
    let cmds = drain(&mut m);
    assert_eq!(connects(&cmds), [OWNER]);
    assert!(cmds.iter().any(|c| matches!(c,
        Command::Send { to, msg: ControlMessage::Hello(h) }
            if *to == OWNER && h.kind == HelloKind::Resume { roster_epoch: 4 })));
    m.handle(MemberEvent::Received {
        from: OWNER,
        msg: welcome(),
    });
    assert_eq!(m.status(), MemberStatus::InRoom);
    assert_eq!(m.peer_link(OWNER), Some(PeerLink::Connected));
}

#[test]
fn owner_gone_past_grace_ends_the_room_while_the_mesh_holds() {
    let mut m = member(2);
    m.handle(MemberEvent::Closed { from: OWNER });
    m.tick(GRACE - MS);
    assert!(matches!(m.status(), MemberStatus::OwnerAway { .. }));
    assert_eq!(m.connected().len(), 2, "Shares keep running over the mesh");
    drain(&mut m);
    m.tick(GRACE);
    assert_eq!(m.status(), MemberStatus::Ended(CloseCode::RoomEnded));
    let mut closed: Vec<_> = drain(&mut m)
        .into_iter()
        .filter_map(|c| match c {
            Command::Close { to, .. } => Some(to),
            _ => None,
        })
        .collect();
    closed.sort();
    assert_eq!(closed, [peer(1), peer(3)]);
}

#[test]
fn losing_every_link_past_grace_is_disconnected_from_the_room() {
    let mut m = member(2);
    for n in [0u8, 1, 3] {
        m.handle(MemberEvent::Closed { from: peer(n) });
    }
    assert_eq!(m.status(), MemberStatus::Reconnecting { until: GRACE });
    m.tick(GRACE);
    assert_eq!(m.status(), MemberStatus::Disconnected);
    m.tick(GRACE + 10 * SECOND);
    assert!(connects(&drain(&mut m)).is_empty(), "no redial once out");
}

#[test]
fn owner_saying_dropped_after_grace_disconnects_the_member() {
    let mut m = member(2);
    m.handle(MemberEvent::Closed { from: OWNER });
    m.tick(SECOND);
    drain(&mut m);
    m.handle(MemberEvent::ClosedWith {
        from: OWNER,
        code: CloseCode::DroppedAfterGrace,
    });
    assert_eq!(m.status(), MemberStatus::Disconnected);
}

#[test]
fn a_mesh_peer_that_left_is_not_redialed() {
    let mut m = member(1);
    m.handle(MemberEvent::ClosedWith {
        from: peer(2),
        code: CloseCode::Leave,
    });
    m.tick(10 * SECOND);
    assert!(connects(&drain(&mut m)).is_empty());
}
