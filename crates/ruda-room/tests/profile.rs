//! Profiles over the Room: sent on every link, edited live, names cleaned.

use ruda_proto::{
    Admitted, Caps, ControlMessage, EndpointId, Hello, HelloKind, Invite, InviteToken, PROTO,
    Profile, RoomId, Roster, RosterEntry, Welcome,
};
use ruda_room::{
    Command, JoinEvent, Joiner, Member, MemberConfig, MemberEvent, OwnerConfig, OwnerEvent,
    OwnerRoom, Remote,
};
use std::time::Duration;

const OWNER: EndpointId = EndpointId([0xf0; 32]);
const ME: EndpointId = EndpointId([5; 32]);
const ROOM: RoomId = RoomId([1; 16]);
const TOKEN: InviteToken = InviteToken([2; 16]);

fn peer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn named(name: &str) -> Profile {
    Profile { name: name.into() }
}

fn welcome() -> ControlMessage {
    ControlMessage::Welcome(Welcome {
        proto: PROTO,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
    })
}

fn owner(name: &str) -> OwnerRoom {
    OwnerRoom::new(OwnerConfig {
        id: OWNER,
        relay_url: "mem://relay-f0".into(),
        profile: named(name),
        room_id: ROOM,
        token: TOKEN,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
    })
}

fn knock(n: u8, name: &str) -> OwnerEvent {
    OwnerEvent::Hello {
        from: Remote {
            id: peer(n),
            relay_url: format!("mem://relay-{n}"),
        },
        hello: Hello {
            proto: PROTO,
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
            room_id: ROOM,
            kind: HelloKind::Knock {
                invite_token: TOKEN,
                profile: named(name),
            },
        },
    }
}

fn drain_owner(o: &mut OwnerRoom) -> Vec<Command> {
    std::iter::from_fn(|| o.poll_command()).collect()
}

fn drain_member(m: &mut Member) -> Vec<Command> {
    std::iter::from_fn(|| m.poll_command()).collect()
}

fn roster(epoch: u64, ids: &[(EndpointId, &str)]) -> Roster {
    Roster {
        epoch,
        members: ids
            .iter()
            .map(|(id, name)| RosterEntry {
                endpoint_id: *id,
                relay_url: format!("mem://relay-{}", id.0[0]),
                name: (*name).into(),
            })
            .collect(),
    }
}

fn member(roster: Roster, profile: Option<&str>) -> Member {
    let mut m = Member::new(
        MemberConfig {
            id: ME,
            owner: OWNER,
            room_id: ROOM,
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
        },
        roster,
    );
    if let Some(p) = profile {
        m.set_profile(named(p));
    }
    m
}

fn intro(to: EndpointId, name: &str) -> [Command; 2] {
    [
        Command::Send {
            to,
            msg: ControlMessage::Profile(named(name)),
        },
        Command::SendAvatar { to },
    ]
}

fn received(from: EndpointId, msg: ControlMessage) -> MemberEvent {
    MemberEvent::Received { from, msg }
}

fn mesh_hello() -> ControlMessage {
    ControlMessage::Hello(Hello {
        proto: PROTO,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
        room_id: ROOM,
        kind: HelloKind::Mesh { roster_epoch: 2 },
    })
}

#[test]
fn owner_cleans_the_knocking_name_and_roster_carries_it() {
    let mut o = owner("Owner");
    o.handle(Duration::ZERO, knock(1, "  Bia\u{202E}\n "));
    let cmds = drain_owner(&mut o);
    assert!(matches!(&cmds[1], Command::AskOwner { profile, .. } if profile.name == "Bia"));
    o.handle(Duration::ZERO, OwnerEvent::Admit(peer(1)));
    assert_eq!(o.members()[1].name, "Bia");
}

#[test]
fn owner_introduces_itself_right_after_admitting() {
    let mut o = owner("Owner");
    o.handle(Duration::ZERO, knock(1, "Bia"));
    drain_owner(&mut o);
    o.handle(Duration::ZERO, OwnerEvent::Admit(peer(1)));
    let cmds = drain_owner(&mut o);
    let at = cmds
        .iter()
        .position(|c| {
            matches!(
                c,
                Command::Send {
                    msg: ControlMessage::Admitted(_),
                    ..
                }
            )
        })
        .unwrap();
    assert_eq!(cmds[at + 1..], intro(peer(1), "Owner"));
}

#[test]
fn a_member_rename_bumps_and_resends_the_roster() {
    let mut o = owner("Owner");
    for n in [1, 2] {
        o.handle(Duration::ZERO, knock(n, "x"));
        o.handle(Duration::ZERO, OwnerEvent::Admit(peer(n)));
    }
    drain_owner(&mut o);
    let before = o.roster().epoch;
    let rename = || OwnerEvent::Received {
        from: peer(1),
        msg: ControlMessage::Profile(named("Bia")),
    };
    o.handle(Duration::ZERO, rename());
    assert_eq!(o.roster().epoch, before + 1);
    assert_eq!(o.members()[1].name, "Bia");
    let sent: Vec<_> = drain_owner(&mut o)
        .into_iter()
        .filter_map(|c| match c {
            Command::Send {
                to,
                msg: ControlMessage::Roster(r),
            } => Some((to, r.members[1].name.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [(peer(1), "Bia".into()), (peer(2), "Bia".into())]);
    // An unchanged name is no news.
    o.handle(Duration::ZERO, rename());
    assert!(drain_owner(&mut o).is_empty());
}

#[test]
fn the_owner_editing_its_profile_tells_every_member() {
    let mut o = owner("Owner");
    o.handle(Duration::ZERO, knock(1, "Bia"));
    o.handle(Duration::ZERO, OwnerEvent::Admit(peer(1)));
    drain_owner(&mut o);
    o.handle(Duration::ZERO, OwnerEvent::SetProfile(named("Ana")));
    assert_eq!(o.members()[0].name, "Ana");
    let cmds = drain_owner(&mut o);
    assert!(cmds.iter().any(|c| matches!(
        c,
        Command::Send { msg: ControlMessage::Roster(r), .. } if r.members[0].name == "Ana"
    )));
    assert!(cmds.ends_with(&intro(peer(1), "Ana")));
}

#[test]
fn an_unchanged_name_still_resends_the_profile_and_avatar() {
    // An avatar-only edit keeps the name.
    let mut o = owner("Owner");
    o.handle(Duration::ZERO, knock(1, "Bia"));
    o.handle(Duration::ZERO, OwnerEvent::Admit(peer(1)));
    drain_owner(&mut o);
    o.handle(Duration::ZERO, OwnerEvent::SetProfile(named("Owner")));
    assert_eq!(drain_owner(&mut o), intro(peer(1), "Owner"));
}

#[test]
fn members_introduce_themselves_first_after_the_handshake() {
    // We dialed peer 9: its Welcome starts the introduction.
    let mut m = member(
        roster(2, &[(OWNER, "O"), (ME, "Me"), (peer(9), "Cy")]),
        Some("Me"),
    );
    drain_member(&mut m);
    m.handle(received(peer(9), welcome()));
    assert_eq!(drain_member(&mut m), intro(peer(9), "Me"));
    // Peer 1 dials us: Welcome, then the introduction.
    let mut m = member(
        roster(2, &[(OWNER, "O"), (peer(1), "Bia"), (ME, "Me")]),
        Some("Me"),
    );
    m.handle(received(peer(1), mesh_hello()));
    let cmds = drain_member(&mut m);
    assert_eq!(
        cmds[0],
        Command::Send {
            to: peer(1),
            msg: welcome()
        }
    );
    assert_eq!(cmds[1..], intro(peer(1), "Me"));
}

#[test]
fn a_direct_profile_overrides_the_roster_name_and_is_cleaned() {
    let mut m = member(
        roster(2, &[(OWNER, "O"), (ME, "Me"), (peer(9), "Cy")]),
        None,
    );
    assert_eq!(m.name_of(peer(9)).as_deref(), Some("Cy"));
    m.handle(received(peer(9), welcome()));
    m.handle(received(
        peer(9),
        ControlMessage::Profile(named(" Cyrus\u{202E} ")),
    ));
    assert_eq!(m.name_of(peer(9)).as_deref(), Some("Cyrus"));
    // Strangers' Profiles are ignored.
    m.handle(received(peer(77), ControlMessage::Profile(named("Eve"))));
    assert_eq!(m.name_of(peer(77)), None);
}

#[test]
fn receivers_truncate_long_roster_names() {
    let long = "x".repeat(100);
    let m = member(roster(2, &[(OWNER, &long), (ME, "Me")]), None);
    assert_eq!(m.name_of(OWNER).unwrap().chars().count(), 32);
}

#[test]
fn editing_the_profile_resends_to_the_owner_and_connected_peers() {
    let mut m = member(
        roster(2, &[(OWNER, "O"), (ME, "Me"), (peer(9), "Cy")]),
        Some("Me"),
    );
    drain_member(&mut m);
    m.handle(received(peer(9), welcome()));
    drain_member(&mut m);
    m.handle(MemberEvent::SetProfile(named("Mia")));
    let mut expect: Vec<Command> = intro(peer(9), "Mia").into();
    expect.extend(intro(OWNER, "Mia"));
    assert_eq!(drain_member(&mut m), expect);
}

#[test]
fn the_joiner_sends_its_avatar_after_welcome_and_hands_its_profile_to_the_member() {
    let invite = Invite {
        owner: OWNER,
        relay_url: "mem://relay-f0".into(),
        room_id: ROOM,
        token: TOKEN,
    };
    let mut j = Joiner::new(invite, named(" Bia "), "0.1.0".into(), Caps::empty());
    let cmds: Vec<_> = std::iter::from_fn(|| j.poll_command()).collect();
    assert!(matches!(
        &cmds[1],
        Command::Send { msg: ControlMessage::Hello(Hello { kind: HelloKind::Knock { profile, .. }, .. }), .. }
            if profile.name == "Bia"
    ));
    j.handle(JoinEvent::Received {
        from: OWNER,
        msg: welcome(),
    });
    assert_eq!(
        std::iter::from_fn(|| j.poll_command()).collect::<Vec<_>>(),
        [Command::SendAvatar { to: OWNER }]
    );
    j.handle(JoinEvent::Received {
        from: OWNER,
        msg: ControlMessage::Admitted(Admitted {
            roster: roster(2, &[(OWNER, "O"), (ME, "Bia"), (peer(9), "Cy")]),
        }),
    });
    let mut m = j.take_member(ME).unwrap();
    drain_member(&mut m);
    m.handle(received(peer(9), welcome()));
    assert_eq!(drain_member(&mut m), intro(peer(9), "Bia"));
}
