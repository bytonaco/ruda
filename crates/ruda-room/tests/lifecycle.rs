//! Leaving, ending the Room, removing a Member and resetting the Invite.

use ruda_proto::{
    Caps, CloseCode, ControlMessage, EndpointId, Hello, HelloKind, InviteToken, PROTO, Profile,
    RoomId, Roster, RosterEntry, Welcome,
};
use ruda_room::{
    Command, Member, MemberConfig, MemberEvent, OwnerConfig, OwnerEvent, OwnerRoom, Remote,
};
use std::time::Duration;

const OWNER: EndpointId = EndpointId([0; 32]);
const ROOM: RoomId = RoomId([1; 16]);
const TOKEN: InviteToken = InviteToken([2; 16]);
const NEW_TOKEN: InviteToken = InviteToken([3; 16]);
const NOW: Duration = Duration::ZERO;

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

fn knock(n: u8, token: InviteToken) -> OwnerEvent {
    OwnerEvent::Hello {
        from: Remote {
            id: peer(n),
            relay_url: format!("mem://relay-{n}"),
        },
        hello: hello(HelloKind::Knock {
            invite_token: token,
            profile: Profile {
                name: format!("Peer {n}"),
            },
        }),
    }
}

fn drain(room: &mut OwnerRoom) -> Vec<Command> {
    std::iter::from_fn(|| room.poll_command()).collect()
}

/// A Room with Members 1, 2 and 3, and one more joiner (4) waiting.
fn room() -> OwnerRoom {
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
    for n in 1..=3 {
        room.handle(NOW, knock(n, TOKEN));
        room.handle(NOW, OwnerEvent::Admit(peer(n)));
    }
    room.handle(NOW, knock(4, TOKEN));
    drain(&mut room);
    room
}

fn closes(cmds: &[Command]) -> Vec<(EndpointId, CloseCode)> {
    let mut closed: Vec<_> = cmds
        .iter()
        .filter_map(|c| match c {
            Command::Close { to, code } => Some((*to, *code)),
            _ => None,
        })
        .collect();
    closed.sort_by_key(|(id, _)| *id);
    closed
}

fn rosters(cmds: &[Command]) -> Vec<(EndpointId, Roster)> {
    cmds.iter()
        .filter_map(|c| match c {
            Command::Send {
                to,
                msg: ControlMessage::Roster(r),
            } => Some((*to, r.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn ending_the_room_closes_every_connection_with_room_ended() {
    let mut room = room();
    room.handle(NOW, OwnerEvent::EndRoom);
    assert_eq!(
        closes(&drain(&mut room)),
        [1, 2, 3, 4].map(|n| (peer(n), CloseCode::RoomEnded))
    );
    assert!(room.is_ended());
}

#[test]
fn an_ended_room_refuses_every_knock() {
    let mut room = room();
    room.handle(NOW, OwnerEvent::EndRoom);
    drain(&mut room);
    room.handle(NOW, knock(5, TOKEN));
    assert_eq!(closes(&drain(&mut room)), [(peer(5), CloseCode::Refused)]);
}

#[test]
fn remove_closes_the_link_and_sends_a_new_roster() {
    let mut room = room();
    let epoch = room.roster().epoch;
    room.handle(NOW, OwnerEvent::Remove(peer(2)));
    let cmds = drain(&mut room);
    assert_eq!(closes(&cmds), [(peer(2), CloseCode::Removed)]);
    let sent = rosters(&cmds);
    let to: Vec<_> = sent.iter().map(|(to, _)| *to).collect();
    assert_eq!(to, [peer(1), peer(3)]);
    for (_, r) in &sent {
        assert_eq!(r.epoch, epoch + 1);
        let ids: Vec<_> = r.members.iter().map(|m| m.endpoint_id).collect();
        assert_eq!(ids, [OWNER, peer(1), peer(3)]);
    }
    assert_eq!(room.members().len(), 3);
}

#[test]
fn the_room_owner_cannot_be_removed() {
    let mut room = room();
    room.handle(NOW, OwnerEvent::Remove(OWNER));
    assert!(drain(&mut room).is_empty());
    assert_eq!(room.members().len(), 4);
}

#[test]
fn a_removed_member_can_knock_again_and_gets_a_new_prompt() {
    let mut room = room();
    room.handle(NOW, OwnerEvent::Remove(peer(2)));
    drain(&mut room);
    room.handle(NOW, knock(2, TOKEN));
    assert!(
        drain(&mut room)
            .iter()
            .any(|c| matches!(c, Command::AskOwner { peer: p, .. } if *p == peer(2)))
    );
}

#[test]
fn a_member_that_left_is_dropped_from_the_roster() {
    let mut room = room();
    room.handle(NOW, OwnerEvent::Left(peer(1)));
    let cmds = drain(&mut room);
    assert!(closes(&cmds).is_empty(), "the link is already closed");
    let to: Vec<_> = rosters(&cmds).iter().map(|(to, _)| *to).collect();
    assert_eq!(to, [peer(2), peer(3)]);
    assert_eq!(room.members().len(), 3);
}

#[test]
fn reset_invite_issues_a_new_token_and_refuses_the_old_one() {
    let mut room = room();
    let old = room.invite();
    room.handle(NOW, OwnerEvent::ResetInvite(NEW_TOKEN));
    assert_eq!(room.invite().token, NEW_TOKEN);
    assert_ne!(room.invite(), old);
    drain(&mut room);
    room.handle(NOW, knock(5, TOKEN));
    assert_eq!(closes(&drain(&mut room)), [(peer(5), CloseCode::Refused)]);
    room.handle(NOW, knock(5, NEW_TOKEN));
    assert!(
        drain(&mut room)
            .iter()
            .any(|c| matches!(c, Command::AskOwner { .. }))
    );
}

fn member() -> Member {
    let entry = |id: EndpointId| RosterEntry {
        endpoint_id: id,
        relay_url: format!("mem://relay-{}", id.0[0]),
        name: String::new(),
    };
    let mut m = Member::new(
        MemberConfig {
            id: peer(5),
            owner: OWNER,
            room_id: ROOM,
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
        },
        Roster {
            epoch: 2,
            members: [OWNER, peer(1), peer(5), peer(9)].map(entry).to_vec(),
        },
    );
    // Peer 9 answers our dial; peer 1 dials us.
    m.handle(MemberEvent::Received {
        from: peer(9),
        msg: ControlMessage::Welcome(Welcome {
            proto: PROTO,
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
        }),
    });
    m.handle(MemberEvent::Received {
        from: peer(1),
        msg: ControlMessage::Hello(hello(HelloKind::Mesh { roster_epoch: 2 })),
    });
    while m.poll_command().is_some() {}
    m
}

#[test]
fn leaving_closes_the_link_to_the_owner_and_every_mesh_peer_with_leave() {
    let mut m = member();
    m.handle(MemberEvent::Leave);
    let mut closed: Vec<_> = std::iter::from_fn(|| m.poll_command())
        .filter_map(|c| match c {
            Command::Close { to, code } => Some((to, code)),
            _ => None,
        })
        .collect();
    closed.sort_by_key(|(id, _)| *id);
    assert_eq!(
        closed,
        [
            (OWNER, CloseCode::Leave),
            (peer(1), CloseCode::Leave),
            (peer(9), CloseCode::Leave)
        ]
    );
    assert!(m.connected().is_empty());
}
