use ruda_proto::{
    Caps, CloseCode, ControlMessage, EndpointId, Hello, HelloKind, Incompatible, InviteToken,
    PROTO, Profile, ProtoVersion, RoomId,
};
use ruda_room::{
    ADMISSION_TIMEOUT, Command, JoinEnd, JoinEvent, JoinState, Joiner, MAX_MEMBERS, OwnerConfig,
    OwnerEvent, OwnerRoom, Remote,
};
use std::time::Duration;

const OWNER: EndpointId = EndpointId([0; 32]);
const ROOM: RoomId = RoomId([1; 16]);
const TOKEN: InviteToken = InviteToken([2; 16]);

fn peer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn owner() -> OwnerRoom {
    OwnerRoom::new(OwnerConfig {
        id: OWNER,
        relay_url: "mem://relay-0".into(),
        profile: Profile {
            name: "Owner".into(),
        },
        room_id: ROOM,
        token: TOKEN,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
    })
}

fn knock_from(n: u8, room_id: RoomId, token: InviteToken) -> OwnerEvent {
    OwnerEvent::Hello {
        from: Remote {
            id: peer(n),
            relay_url: format!("mem://relay-{n}"),
        },
        hello: Hello {
            proto: PROTO,
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
            room_id,
            kind: HelloKind::Knock {
                invite_token: token,
                profile: Profile {
                    name: format!("Peer {n}"),
                },
            },
        },
    }
}

fn knock(n: u8) -> OwnerEvent {
    knock_from(n, ROOM, TOKEN)
}

fn drain(room: &mut OwnerRoom) -> Vec<Command> {
    std::iter::from_fn(|| room.poll_command()).collect()
}

fn at(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

#[test]
fn valid_knock_is_welcomed_and_asks_the_owner() {
    let mut room = owner();
    room.handle(at(0), knock(1));
    let cmds = drain(&mut room);
    assert!(matches!(
        &cmds[0],
        Command::Send { to, msg: ControlMessage::Welcome(_) } if *to == peer(1)
    ));
    assert!(matches!(
        &cmds[1],
        Command::AskOwner { peer: p, profile, deadline }
            if *p == peer(1) && profile.name == "Peer 1" && *deadline == ADMISSION_TIMEOUT
    ));
}

#[test]
fn admit_sends_roster_with_owner_and_newcomer() {
    let mut room = owner();
    room.handle(at(0), knock(1));
    drain(&mut room);
    room.handle(at(5), OwnerEvent::Admit(peer(1)));
    let cmds = drain(&mut room);
    let roster = cmds
        .iter()
        .find_map(|c| match c {
            Command::Send {
                to,
                msg: ControlMessage::Admitted(a),
            } if *to == peer(1) => Some(a.roster.clone()),
            _ => None,
        })
        .expect("Admitted sent");
    let ids: Vec<_> = roster.members.iter().map(|m| m.endpoint_id).collect();
    assert_eq!(ids, [OWNER, peer(1)]);
    assert_eq!(roster.members[1].relay_url, "mem://relay-1");
    assert_eq!(room.members().len(), 2);
}

#[test]
fn admit_sends_new_roster_to_existing_members() {
    let mut room = owner();
    for n in [1, 2] {
        room.handle(at(0), knock(n));
    }
    room.handle(at(1), OwnerEvent::Admit(peer(1)));
    drain(&mut room);
    room.handle(at(2), OwnerEvent::Admit(peer(2)));
    let cmds = drain(&mut room);
    assert!(cmds.iter().any(|c| matches!(
        c,
        Command::Send { to, msg: ControlMessage::Roster(r) } if *to == peer(1) && r.members.len() == 3
    )));
}

#[test]
fn decline_closes_with_declined() {
    let mut room = owner();
    room.handle(at(0), knock(1));
    drain(&mut room);
    room.handle(at(1), OwnerEvent::Decline(peer(1)));
    let cmds = drain(&mut room);
    assert!(cmds.contains(&Command::Close {
        to: peer(1),
        code: CloseCode::Declined
    }));
    assert_eq!(room.members().len(), 1);
}

#[test]
fn unanswered_knock_times_out_after_two_minutes() {
    let mut room = owner();
    room.handle(at(0), knock(1));
    drain(&mut room);
    assert_eq!(room.next_timeout(), Some(at(120)));
    room.tick(at(119));
    assert!(drain(&mut room).is_empty());
    room.tick(at(120));
    let cmds = drain(&mut room);
    assert!(cmds.contains(&Command::Close {
        to: peer(1),
        code: CloseCode::AdmissionTimeout
    }));
    assert!(cmds.contains(&Command::DropRequest { peer: peer(1) }));
    room.handle(at(121), OwnerEvent::Admit(peer(1)));
    assert!(drain(&mut room).is_empty());
    assert_eq!(room.members().len(), 1);
}

#[test]
fn bad_token_or_room_is_refused_before_the_owner_sees_it() {
    for event in [
        knock_from(1, ROOM, InviteToken([9; 16])),
        knock_from(1, RoomId([9; 16]), TOKEN),
    ] {
        let mut room = owner();
        room.handle(at(0), event);
        assert_eq!(
            drain(&mut room),
            [Command::Close {
                to: peer(1),
                code: CloseCode::Refused
            }]
        );
    }
}

#[test]
fn major_version_mismatch_is_incompatible() {
    let mut room = owner();
    let OwnerEvent::Hello { from, mut hello } = knock(1) else {
        unreachable!()
    };
    hello.proto = ProtoVersion { major: 2, minor: 0 };
    room.handle(at(0), OwnerEvent::Hello { from, hello });
    assert_eq!(
        drain(&mut room),
        [
            Command::Send {
                to: peer(1),
                msg: ControlMessage::Incompatible(Incompatible {
                    proto: PROTO,
                    app_version: "0.1.0".into(),
                }),
            },
            Command::NotifyIncompatible {
                peer: peer(1),
                name: "Peer 1".into(),
                proto: ProtoVersion { major: 2, minor: 0 },
                app_version: "0.1.0".into(),
            },
            Command::Close {
                to: peer(1),
                code: CloseCode::ProtocolIncompatible
            }
        ]
    );
    assert!(room.members().len() == 1);
}

#[test]
fn newer_minor_from_the_same_major_is_welcomed() {
    let mut room = owner();
    let OwnerEvent::Hello { from, mut hello } = knock(1) else {
        unreachable!()
    };
    hello.proto = ProtoVersion {
        major: PROTO.major,
        minor: PROTO.minor + 5,
    };
    room.handle(at(0), OwnerEvent::Hello { from, hello });
    assert!(matches!(
        &drain(&mut room)[0],
        Command::Send {
            msg: ControlMessage::Welcome(_),
            ..
        }
    ));
}

#[test]
fn joiner_keeps_the_owners_version_after_an_incompatible_refusal() {
    let mut j = joiner();
    drain_joiner(&mut j);
    let theirs = Incompatible {
        proto: ProtoVersion { major: 2, minor: 0 },
        app_version: "2.0.3".into(),
    };
    j.handle(JoinEvent::Received {
        from: OWNER,
        msg: ControlMessage::Incompatible(theirs.clone()),
    });
    j.handle(JoinEvent::Closed {
        from: OWNER,
        code: Some(CloseCode::ProtocolIncompatible),
    });
    assert_eq!(j.incompatible(), Some(&theirs));
    assert_eq!(
        *j.state(),
        JoinState::Ended(JoinEnd::Closed(CloseCode::ProtocolIncompatible))
    );
}

#[test]
fn ninth_peer_is_refused_as_room_full() {
    let mut room = owner();
    for n in 1..MAX_MEMBERS as u8 {
        room.handle(at(0), knock(n));
        room.handle(at(0), OwnerEvent::Admit(peer(n)));
    }
    assert_eq!(room.members().len(), MAX_MEMBERS);
    drain(&mut room);
    room.handle(at(1), knock(9));
    assert_eq!(
        drain(&mut room),
        [Command::Close {
            to: peer(9),
            code: CloseCode::RoomFull
        }]
    );
}

#[test]
fn filling_the_room_rejects_pending_knocks() {
    let mut room = owner();
    for n in 1..=MAX_MEMBERS as u8 {
        room.handle(at(0), knock(n));
    }
    for n in 1..MAX_MEMBERS as u8 {
        room.handle(at(0), OwnerEvent::Admit(peer(n)));
    }
    let cmds = drain(&mut room);
    assert!(cmds.contains(&Command::Close {
        to: peer(8),
        code: CloseCode::RoomFull
    }));
    assert!(cmds.contains(&Command::DropRequest { peer: peer(8) }));
}

#[test]
fn knocker_hanging_up_withdraws_the_request() {
    let mut room = owner();
    room.handle(at(0), knock(1));
    drain(&mut room);
    room.handle(at(1), OwnerEvent::Disconnected(peer(1)));
    assert_eq!(drain(&mut room), [Command::DropRequest { peer: peer(1) }]);
    room.handle(at(2), OwnerEvent::Admit(peer(1)));
    assert!(drain(&mut room).is_empty());
}

#[test]
fn repeat_knock_while_waiting_is_welcomed_on_the_new_connection() {
    let mut room = owner();
    room.handle(at(0), knock(1));
    drain(&mut room);
    room.handle(at(30), knock(1));
    let cmds = drain(&mut room);
    assert!(matches!(
        &cmds[..],
        [Command::Send { to, msg: ControlMessage::Welcome(_) }] if *to == peer(1)
    ));
    // Same request, same deadline: re-knocking does not buy more time.
    assert_eq!(room.next_timeout(), Some(ADMISSION_TIMEOUT));
}

#[test]
fn repeat_knock_from_a_member_is_admitted_again() {
    let mut room = owner();
    room.handle(at(0), knock(1));
    room.handle(at(1), OwnerEvent::Admit(peer(1)));
    drain(&mut room);
    room.handle(at(2), knock(1));
    let cmds = drain(&mut room);
    assert!(matches!(
        &cmds[..],
        [
            Command::Send { to: a, msg: ControlMessage::Welcome(_) },
            Command::Send { to: b, msg: ControlMessage::Admitted(admitted) },
            Command::Send { to: c, msg: ControlMessage::Profile(_) },
            Command::SendAvatar { to: d },
        ] if *a == peer(1) && *b == peer(1) && *c == peer(1) && *d == peer(1)
            && admitted.roster.members.len() == 2
    ));
    assert_eq!(room.members().len(), 2);
}

#[test]
fn invite_matches_the_room() {
    let invite = owner().invite();
    assert_eq!(invite.owner, OWNER);
    assert_eq!(invite.room_id, ROOM);
    assert_eq!(invite.token, TOKEN);
    assert_eq!(invite.relay_url, "mem://relay-0");
}

// Joiner side.

fn joiner() -> Joiner {
    Joiner::new(
        owner().invite(),
        Profile { name: "Ana".into() },
        "0.1.0".into(),
        Caps::empty(),
    )
}

fn drain_joiner(j: &mut Joiner) -> Vec<Command> {
    std::iter::from_fn(|| j.poll_command()).collect()
}

#[test]
fn joiner_dials_owner_and_knocks() {
    let mut j = joiner();
    let cmds = drain_joiner(&mut j);
    assert_eq!(
        cmds[0],
        Command::Connect {
            to: OWNER,
            relay_url: "mem://relay-0".into()
        }
    );
    let Command::Send {
        to,
        msg: ControlMessage::Hello(hello),
    } = &cmds[1]
    else {
        panic!("expected Hello, got {:?}", cmds[1]);
    };
    assert_eq!(*to, OWNER);
    assert_eq!(hello.room_id, ROOM);
    assert!(matches!(&hello.kind, HelloKind::Knock { invite_token, .. } if *invite_token == TOKEN));
    assert_eq!(j.state(), &JoinState::Knocking);
}

#[test]
fn joiner_follows_owner_replies() {
    let mut room = owner();
    room.handle(at(0), knock(1));
    room.handle(at(1), OwnerEvent::Admit(peer(1)));
    let replies: Vec<_> = drain(&mut room)
        .into_iter()
        .filter_map(|c| match c {
            Command::Send { msg, .. } => Some(msg),
            _ => None,
        })
        .collect();

    let mut j = joiner();
    j.handle(JoinEvent::Received {
        from: OWNER,
        msg: replies[0].clone(),
    });
    assert_eq!(j.state(), &JoinState::Waiting);
    j.handle(JoinEvent::Received {
        from: OWNER,
        msg: replies[1].clone(),
    });
    let JoinState::Admitted(roster) = j.state() else {
        panic!("not admitted: {:?}", j.state());
    };
    assert_eq!(roster.members.len(), 2);
}

#[test]
fn joiner_ignores_admission_from_anyone_but_the_owner() {
    let mut j = joiner();
    let fake = ruda_proto::Admitted {
        roster: ruda_proto::Roster {
            epoch: 1,
            members: vec![],
        },
    };
    j.handle(JoinEvent::Received {
        from: peer(5),
        msg: ControlMessage::Admitted(fake),
    });
    assert_eq!(j.state(), &JoinState::Knocking);
}

#[test]
fn joiner_ends_on_close() {
    let mut j = joiner();
    j.handle(JoinEvent::Closed {
        from: OWNER,
        code: Some(CloseCode::Declined),
    });
    assert_eq!(
        j.state(),
        &JoinState::Ended(JoinEnd::Closed(CloseCode::Declined))
    );
}

#[test]
fn joiner_cancel_hangs_up() {
    let mut j = joiner();
    drain_joiner(&mut j);
    j.handle(JoinEvent::Cancel);
    assert_eq!(
        drain_joiner(&mut j),
        [Command::Close {
            to: OWNER,
            code: CloseCode::Leave
        }]
    );
    assert_eq!(j.state(), &JoinState::Ended(JoinEnd::Cancelled));
}

#[test]
fn owner_refuses_mesh_hello() {
    let mut room = owner();
    let OwnerEvent::Hello { from, mut hello } = knock(1) else {
        unreachable!()
    };
    hello.kind = HelloKind::Mesh { roster_epoch: 1 };
    room.handle(at(0), OwnerEvent::Hello { from, hello });
    assert_eq!(
        drain(&mut room),
        [Command::Close {
            to: peer(1),
            code: CloseCode::Refused
        }]
    );
}
