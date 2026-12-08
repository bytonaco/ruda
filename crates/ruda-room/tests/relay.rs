//! A Member whose home Relay changes tells the Room Owner, which updates
//! the roster and resends it.

use ruda_proto::{
    Caps, ControlMessage, EndpointId, Hello, HelloKind, InviteToken, PROTO, Profile, RoomId,
    Roster, RosterEntry,
};
use ruda_room::{
    Command, Member, MemberConfig, MemberEvent, OwnerConfig, OwnerEvent, OwnerRoom, Remote,
};
use std::time::Duration;

const OWNER: EndpointId = EndpointId([0xf0; 32]);
const ME: EndpointId = EndpointId([5; 32]);

fn peer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn owner_with_member() -> OwnerRoom {
    let mut o = OwnerRoom::new(OwnerConfig {
        id: OWNER,
        relay_url: "mem://relay-f0".into(),
        profile: Profile { name: "O".into() },
        room_id: RoomId([1; 16]),
        token: InviteToken([2; 16]),
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
    });
    o.handle(
        Duration::ZERO,
        OwnerEvent::Hello {
            from: Remote {
                id: peer(1),
                relay_url: "mem://relay-1".into(),
            },
            hello: Hello {
                proto: PROTO,
                app_version: "0.1.0".into(),
                caps: Caps::empty(),
                room_id: RoomId([1; 16]),
                kind: HelloKind::Knock {
                    invite_token: InviteToken([2; 16]),
                    profile: Profile { name: "Bia".into() },
                },
            },
        },
    );
    o.handle(Duration::ZERO, OwnerEvent::Admit(peer(1)));
    while o.poll_command().is_some() {}
    o
}

fn rosters(cmds: Vec<Command>) -> Vec<(EndpointId, Roster)> {
    cmds.into_iter()
        .filter_map(|c| match c {
            Command::Send {
                to,
                msg: ControlMessage::Roster(r),
            } => Some((to, r)),
            _ => None,
        })
        .collect()
}

#[test]
fn owner_updates_the_roster_and_resends_it_when_a_member_rehomes() {
    let mut o = owner_with_member();
    let epoch = o.roster().epoch;
    o.handle(
        Duration::ZERO,
        OwnerEvent::Received {
            from: peer(1),
            msg: ControlMessage::RelayChanged {
                url: "https://new.example".into(),
            },
        },
    );
    assert_eq!(o.members()[1].relay_url, "https://new.example");
    let sent = rosters(std::iter::from_fn(|| o.poll_command()).collect());
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, peer(1));
    assert_eq!(sent[0].1.epoch, epoch + 1);
    assert_eq!(sent[0].1.members[1].relay_url, "https://new.example");
}

#[test]
fn owner_ignores_a_repeat_or_a_stranger() {
    let mut o = owner_with_member();
    o.handle(
        Duration::ZERO,
        OwnerEvent::Received {
            from: peer(1),
            msg: ControlMessage::RelayChanged {
                url: "mem://relay-1".into(),
            },
        },
    );
    o.handle(
        Duration::ZERO,
        OwnerEvent::Received {
            from: peer(9),
            msg: ControlMessage::RelayChanged { url: "x".into() },
        },
    );
    assert!(o.poll_command().is_none());
}

#[test]
fn the_room_owners_own_rehome_reaches_every_member() {
    let mut o = owner_with_member();
    o.handle(
        Duration::ZERO,
        OwnerEvent::RelayChanged("https://o.example".into()),
    );
    assert_eq!(o.members()[0].relay_url, "https://o.example");
    assert_eq!(o.invite().relay_url, "https://o.example");
    let sent = rosters(std::iter::from_fn(|| o.poll_command()).collect());
    assert_eq!(sent.len(), 1);
}

#[test]
fn a_member_that_rehomes_tells_the_room_owner() {
    let roster = Roster {
        epoch: 2,
        members: vec![
            RosterEntry {
                endpoint_id: OWNER,
                relay_url: "mem://relay-f0".into(),
                name: "O".into(),
            },
            RosterEntry {
                endpoint_id: ME,
                relay_url: "mem://relay-5".into(),
                name: "Me".into(),
            },
        ],
    };
    let mut m = Member::new(
        MemberConfig {
            id: ME,
            owner: OWNER,
            room_id: RoomId([1; 16]),
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
        },
        roster,
    );
    while m.poll_command().is_some() {}
    m.handle(MemberEvent::RelayChanged("https://new.example".into()));
    assert_eq!(
        std::iter::from_fn(|| m.poll_command()).collect::<Vec<_>>(),
        [Command::Send {
            to: OWNER,
            msg: ControlMessage::RelayChanged {
                url: "https://new.example".into()
            },
        }]
    );
}
