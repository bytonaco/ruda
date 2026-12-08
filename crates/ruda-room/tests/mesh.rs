//! A Member joining the full mesh from the Room Owner's roster.

use ruda_proto::{
    Admitted, Caps, CloseCode, ControlMessage, EndpointId, Hello, HelloKind, Invite, InviteToken,
    PROTO, Profile, ProtoVersion, RoomId, Roster, RosterEntry, Welcome,
};
use ruda_room::{Command, JoinEvent, Joiner, Member, MemberConfig, MemberEvent};

const OWNER: EndpointId = EndpointId([0xf0; 32]);
const ME: EndpointId = EndpointId([5; 32]);
const ROOM: RoomId = RoomId([1; 16]);

fn peer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn entry(id: EndpointId) -> RosterEntry {
    RosterEntry {
        endpoint_id: id,
        relay_url: format!("mem://relay-{}", id.0[0]),
        name: format!("Peer {}", id.0[0]),
    }
}

fn roster(epoch: u64, ids: &[EndpointId]) -> Roster {
    Roster {
        epoch,
        members: ids.iter().copied().map(entry).collect(),
    }
}

fn member(roster: Roster) -> Member {
    Member::new(
        MemberConfig {
            id: ME,
            owner: OWNER,
            room_id: ROOM,
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
        },
        roster,
    )
}

fn drain(m: &mut Member) -> Vec<Command> {
    std::iter::from_fn(|| m.poll_command()).collect()
}

fn mesh_hello(epoch: u64) -> Hello {
    Hello {
        proto: PROTO,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
        room_id: ROOM,
        kind: HelloKind::Mesh {
            roster_epoch: epoch,
        },
    }
}

fn from(from: EndpointId, msg: ControlMessage) -> MemberEvent {
    MemberEvent::Received { from, msg }
}

fn welcome() -> ControlMessage {
    ControlMessage::Welcome(Welcome {
        proto: PROTO,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
    })
}

fn dials(cmds: &[Command]) -> Vec<EndpointId> {
    cmds.iter()
        .filter_map(|c| match c {
            Command::Connect { to, .. } => Some(*to),
            _ => None,
        })
        .collect()
}

#[test]
fn dials_only_members_with_a_larger_endpoint_id() {
    let mut m = member(roster(2, &[OWNER, peer(1), ME, peer(9)]));
    let cmds = drain(&mut m);
    assert_eq!(
        cmds,
        [
            Command::Connect {
                to: peer(9),
                relay_url: "mem://relay-9".into()
            },
            Command::Send {
                to: peer(9),
                msg: ControlMessage::Hello(mesh_hello(2)),
            },
        ]
    );
}

#[test]
fn welcome_connects_a_dialed_member() {
    let mut m = member(roster(2, &[OWNER, ME, peer(9)]));
    drain(&mut m);
    assert!(m.connected().is_empty());
    m.handle(from(peer(9), welcome()));
    assert_eq!(m.connected(), [peer(9)]);
}

#[test]
fn hello_from_a_roster_member_is_welcomed() {
    let mut m = member(roster(2, &[OWNER, peer(1), ME]));
    assert!(drain(&mut m).is_empty());
    m.handle(from(peer(1), ControlMessage::Hello(mesh_hello(2))));
    assert_eq!(
        drain(&mut m),
        [Command::Send {
            to: peer(1),
            msg: welcome()
        }]
    );
    assert_eq!(m.connected(), [peer(1)]);
}

fn closed(to: EndpointId, code: CloseCode) -> Vec<Command> {
    vec![Command::Close { to, code }]
}

#[test]
fn hello_from_a_peer_not_in_the_roster_is_refused() {
    let mut m = member(roster(2, &[OWNER, peer(1), ME]));
    m.handle(from(peer(3), ControlMessage::Hello(mesh_hello(2))));
    assert_eq!(drain(&mut m), closed(peer(3), CloseCode::Refused));
    assert!(m.connected().is_empty());
}

#[test]
fn knock_or_wrong_room_is_refused() {
    let mut m = member(roster(2, &[OWNER, peer(1), ME]));
    let wrong_room = Hello {
        room_id: RoomId([9; 16]),
        ..mesh_hello(2)
    };
    m.handle(from(peer(1), ControlMessage::Hello(wrong_room)));
    assert_eq!(drain(&mut m), closed(peer(1), CloseCode::Refused));
    let knock = Hello {
        kind: HelloKind::Knock {
            invite_token: InviteToken([2; 16]),
            profile: Profile { name: "x".into() },
        },
        ..mesh_hello(2)
    };
    m.handle(from(peer(1), ControlMessage::Hello(knock)));
    assert_eq!(drain(&mut m), closed(peer(1), CloseCode::Refused));
    assert!(m.connected().is_empty());
}

#[test]
fn other_major_version_is_incompatible() {
    let mut m = member(roster(2, &[OWNER, peer(1), ME]));
    let hello = Hello {
        proto: ProtoVersion {
            major: PROTO.major + 1,
            minor: 0,
        },
        ..mesh_hello(2)
    };
    m.handle(from(peer(1), ControlMessage::Hello(hello)));
    assert_eq!(
        drain(&mut m),
        closed(peer(1), CloseCode::ProtocolIncompatible)
    );
}

#[test]
fn newer_roster_from_the_owner_dials_new_members() {
    let mut m = member(roster(2, &[OWNER, ME]));
    m.handle(from(
        OWNER,
        ControlMessage::Roster(roster(3, &[OWNER, ME, peer(9)])),
    ));
    assert_eq!(m.roster().epoch, 3);
    assert_eq!(dials(&drain(&mut m)), [peer(9)]);
}

#[test]
fn roster_not_from_the_owner_is_ignored() {
    let mut m = member(roster(2, &[OWNER, peer(1), ME]));
    m.handle(from(
        peer(1),
        ControlMessage::Roster(roster(3, &[OWNER, peer(1), ME, peer(9)])),
    ));
    assert_eq!(m.roster(), &roster(2, &[OWNER, peer(1), ME]));
    assert!(drain(&mut m).is_empty());
}

#[test]
fn roster_with_more_than_eight_entries_is_ignored() {
    let mut m = member(roster(2, &[OWNER, ME]));
    let mut ids = vec![OWNER, ME];
    ids.extend((10..17).map(peer));
    m.handle(from(OWNER, ControlMessage::Roster(roster(3, &ids))));
    assert_eq!(m.roster().epoch, 2);
    assert!(drain(&mut m).is_empty());
}

#[test]
fn older_or_same_epoch_roster_is_ignored() {
    let mut m = member(roster(5, &[OWNER, ME]));
    for epoch in [4, 5] {
        m.handle(from(
            OWNER,
            ControlMessage::Roster(roster(epoch, &[OWNER, ME, peer(9)])),
        ));
    }
    assert_eq!(m.roster().epoch, 5);
    assert!(drain(&mut m).is_empty());
}

#[test]
fn member_dropped_from_the_roster_is_closed_as_removed() {
    let mut m = member(roster(2, &[OWNER, peer(1), ME, peer(9)]));
    m.handle(from(peer(9), welcome()));
    m.handle(from(peer(1), ControlMessage::Hello(mesh_hello(2))));
    drain(&mut m);
    m.handle(from(OWNER, ControlMessage::Roster(roster(3, &[OWNER, ME]))));
    let cmds = drain(&mut m);
    assert!(cmds.contains(&Command::Close {
        to: peer(1),
        code: CloseCode::Removed
    }));
    assert!(cmds.contains(&Command::Close {
        to: peer(9),
        code: CloseCode::Removed
    }));
    assert!(m.connected().is_empty());
}

#[test]
fn hello_ahead_of_our_roster_waits_for_it() {
    let mut m = member(roster(2, &[OWNER, ME]));
    m.handle(from(peer(1), ControlMessage::Hello(mesh_hello(3))));
    assert!(drain(&mut m).is_empty(), "held until roster 3 arrives");
    m.handle(from(
        OWNER,
        ControlMessage::Roster(roster(3, &[OWNER, peer(1), ME])),
    ));
    assert_eq!(
        drain(&mut m),
        [Command::Send {
            to: peer(1),
            msg: welcome()
        }]
    );
    assert_eq!(m.connected(), [peer(1)]);
}

#[test]
fn held_hello_is_refused_if_the_roster_does_not_list_it() {
    let mut m = member(roster(2, &[OWNER, ME]));
    m.handle(from(peer(1), ControlMessage::Hello(mesh_hello(3))));
    m.handle(from(
        OWNER,
        ControlMessage::Roster(roster(3, &[OWNER, ME, peer(9)])),
    ));
    let cmds = drain(&mut m);
    assert!(cmds.contains(&Command::Close {
        to: peer(1),
        code: CloseCode::Refused
    }));
    assert_eq!(dials(&cmds), [peer(9)]);
}

#[test]
fn a_stale_removed_close_does_not_drop_a_redial_after_re_admission() {
    // Removed, then admitted again: the old mesh link's `Removed` close
    // lands after the new dial went out.
    let mut m = member(roster(6, &[OWNER, ME, peer(9)]));
    drain(&mut m);
    m.handle(MemberEvent::ClosedWith {
        from: peer(9),
        code: CloseCode::Removed,
    });
    m.handle(from(peer(9), welcome()));
    assert_eq!(m.connected(), [peer(9)]);
}

#[test]
fn closed_link_is_no_longer_connected() {
    let mut m = member(roster(2, &[OWNER, ME, peer(9)]));
    m.handle(from(peer(9), welcome()));
    m.handle(MemberEvent::Closed { from: peer(9) });
    assert!(m.connected().is_empty());
}

fn joiner() -> Joiner {
    let mut j = Joiner::new(
        Invite {
            owner: OWNER,
            relay_url: "mem://relay".into(),
            room_id: ROOM,
            token: InviteToken([2; 16]),
        },
        Profile { name: "Me".into() },
        "0.1.0".into(),
        Caps::empty(),
    );
    while j.poll_command().is_some() {}
    j
}

#[test]
fn joiner_becomes_a_member_once_admitted() {
    let mut j = joiner();
    assert!(j.take_member(ME).is_none(), "not admitted yet");
    let admitted = roster(2, &[OWNER, ME, peer(9)]);
    j.handle(JoinEvent::Received {
        from: OWNER,
        msg: ControlMessage::Admitted(Admitted {
            roster: admitted.clone(),
        }),
    });
    let mut m = j.take_member(ME).expect("admitted");
    assert_eq!(m.roster(), &admitted);
    assert_eq!(dials(&drain(&mut m)), [peer(9)]);
    assert!(j.take_member(ME).is_none(), "only once");
}

#[test]
fn mesh_hello_before_admission_is_answered_once_admitted() {
    // A Member may get the new roster and dial before `Admitted` lands.
    let mut j = joiner();
    j.handle(JoinEvent::Received {
        from: peer(1),
        msg: ControlMessage::Hello(mesh_hello(2)),
    });
    j.handle(JoinEvent::Received {
        from: OWNER,
        msg: ControlMessage::Admitted(Admitted {
            roster: roster(2, &[OWNER, peer(1), ME]),
        }),
    });
    let mut m = j.take_member(ME).expect("admitted");
    assert_eq!(
        drain(&mut m),
        [
            Command::Send {
                to: peer(1),
                msg: welcome()
            },
            Command::Send {
                to: peer(1),
                msg: ControlMessage::Profile(Profile { name: "Me".into() }),
            },
            Command::SendAvatar { to: peer(1) },
        ]
    );
    assert_eq!(m.connected(), [peer(1)]);
}

#[test]
fn repeat_hello_from_a_connected_member_is_welcomed_again() {
    // The driver closes the older connection as Superseded.
    let mut m = member(roster(2, &[OWNER, peer(1), ME]));
    m.handle(from(peer(1), ControlMessage::Hello(mesh_hello(2))));
    drain(&mut m);
    m.handle(from(peer(1), ControlMessage::Hello(mesh_hello(2))));
    assert_eq!(
        drain(&mut m),
        [Command::Send {
            to: peer(1),
            msg: welcome()
        }]
    );
    assert_eq!(m.connected(), [peer(1)]);
}
