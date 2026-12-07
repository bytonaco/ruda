//! Room invariants under random event sequences.

use proptest::prelude::*;
use ruda_proto::{
    Admitted, Caps, ControlMessage, EndpointId, Hello, HelloKind, InviteToken, PROTO, Profile,
    RoomId, Roster, RosterEntry, Welcome,
};
use ruda_room::{
    Command, JoinEvent, JoinState, Joiner, MAX_MEMBERS, Member, MemberConfig, MemberEvent,
    OwnerConfig, OwnerEvent, OwnerRoom, Remote,
};
use std::collections::BTreeSet;
use std::time::Duration;

const OWNER: EndpointId = EndpointId([0; 32]);
const ROOM: RoomId = RoomId([1; 16]);
const TOKEN: InviteToken = InviteToken([2; 16]);

#[derive(Clone, Debug)]
enum Op {
    Knock { peer: u8, valid: bool },
    Admit(u8),
    Decline(u8),
    Hangup(u8),
    Wait(u64),
}

fn op() -> impl Strategy<Value = Op> {
    // Weighted so Rooms often fill up: the cap is the interesting edge.
    let peer = 1u8..12;
    prop_oneof![
        4 => (peer.clone(), prop::bool::weighted(0.8))
            .prop_map(|(peer, valid)| Op::Knock { peer, valid }),
        4 => peer.clone().prop_map(Op::Admit),
        1 => peer.clone().prop_map(Op::Decline),
        1 => peer.prop_map(Op::Hangup),
        1 => (0u64..60).prop_map(Op::Wait),
    ]
}

fn id(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn hello(token: InviteToken) -> Hello {
    Hello {
        proto: PROTO,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
        room_id: ROOM,
        kind: HelloKind::Knock {
            invite_token: token,
            profile: Profile { name: "x".into() },
        },
    }
}

proptest! {
    #[test]
    fn owner_room_invariants(ops in prop::collection::vec(op(), 0..200)) {
        let mut room = OwnerRoom::new(OwnerConfig {
            id: OWNER,
            relay_url: "mem://relay".into(),
            profile: Profile { name: "Owner".into() },
            room_id: ROOM,
            token: TOKEN,
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
        });
        let mut now = Duration::ZERO;
        // Peers the Room Owner was asked about and has not seen resolved.
        let mut asked = BTreeSet::new();
        let mut admitted_by_owner = BTreeSet::new();
        let mut epoch = room.roster().epoch;

        for op in ops {
            let event = match op {
                Op::Knock { peer, valid } => OwnerEvent::Hello {
                    from: Remote { id: id(peer), relay_url: "mem://r".into() },
                    hello: hello(if valid { TOKEN } else { InviteToken([9; 16]) }),
                },
                Op::Admit(p) => {
                    if asked.contains(&id(p)) {
                        admitted_by_owner.insert(id(p));
                    }
                    OwnerEvent::Admit(id(p))
                }
                Op::Decline(p) => OwnerEvent::Decline(id(p)),
                Op::Hangup(p) => OwnerEvent::Disconnected(id(p)),
                Op::Wait(secs) => {
                    now += Duration::from_secs(secs);
                    room.tick(now);
                    continue;
                }
            };
            let invalid_knock = matches!(op, Op::Knock { valid: false, .. });
            room.handle(now, event);

            while let Some(cmd) = room.poll_command() {
                match cmd {
                    Command::AskOwner { peer, .. } => {
                        prop_assert!(!invalid_knock, "bad token reached the Room Owner");
                        asked.insert(peer);
                    }
                    Command::DropRequest { peer } => {
                        asked.remove(&peer);
                    }
                    Command::Send { to, msg: ControlMessage::Admitted(_) } => {
                        prop_assert!(admitted_by_owner.contains(&to));
                    }
                    _ => {}
                }
            }

            let members = room.members();
            prop_assert!(members.len() <= MAX_MEMBERS);
            prop_assert_eq!(members[0].endpoint_id, OWNER);
            for m in &members[1..] {
                prop_assert!(admitted_by_owner.contains(&m.endpoint_id),
                    "member joined without the Room Owner admitting it");
            }
            let unique: BTreeSet<_> = members.iter().map(|m| m.endpoint_id).collect();
            prop_assert_eq!(unique.len(), members.len());
            prop_assert!(room.roster().epoch >= epoch);
            epoch = room.roster().epoch;
        }
    }

    #[test]
    fn joiner_accepts_admission_only_from_the_owner(
        senders in prop::collection::vec(0u8..4, 1..20),
    ) {
        let mut joiner = Joiner::new(
            ruda_proto::Invite {
                owner: OWNER,
                relay_url: "mem://relay".into(),
                room_id: ROOM,
                token: TOKEN,
            },
            Profile { name: "Ana".into() },
            "0.1.0".into(),
            Caps::empty(),
        );
        for (i, s) in senders.iter().enumerate() {
            let roster = Roster { epoch: i as u64, members: vec![] };
            joiner.handle(JoinEvent::Received {
                from: id(*s),
                msg: ControlMessage::Admitted(Admitted { roster: roster.clone() }),
            });
            let first_owner = senders.iter().position(|&s| s == 0);
            match first_owner {
                Some(p) if p <= i => prop_assert_eq!(
                    joiner.state(),
                    &JoinState::Admitted(Roster { epoch: p as u64, members: vec![] })
                ),
                _ => prop_assert_eq!(joiner.state(), &JoinState::Knocking),
            }
        }
    }
}

#[derive(Clone, Debug)]
enum MeshOp {
    /// A roster snapshot: sender, epoch, Member ids.
    Roster(u8, u64, Vec<u8>),
    Hello(u8, u64),
    Welcome(u8),
    Close(u8),
}

fn mesh_op() -> impl Strategy<Value = MeshOp> {
    let peer = 0u8..14;
    prop_oneof![
        3 => (prop::bool::weighted(0.8), 0u64..30, prop::collection::vec(1u8..14, 0..11))
            .prop_map(|(owner, epoch, ids)| MeshOp::Roster(if owner { 0 } else { 3 }, epoch, ids)),
        3 => (peer.clone(), 0u64..30).prop_map(|(p, e)| MeshOp::Hello(p, e)),
        1 => peer.clone().prop_map(MeshOp::Welcome),
        1 => peer.prop_map(MeshOp::Close),
    ]
}

fn roster_of(epoch: u64, ids: &[u8]) -> Roster {
    let mut seen = BTreeSet::new();
    Roster {
        epoch,
        members: std::iter::once(0)
            .chain(ids.iter().copied())
            .filter(|n| seen.insert(*n))
            .map(|n| RosterEntry {
                endpoint_id: id(n),
                relay_url: "mem://r".into(),
                name: "x".into(),
            })
            .collect(),
    }
}

proptest! {
    #[test]
    fn member_trusts_only_the_owners_latest_roster(
        ops in prop::collection::vec(mesh_op(), 0..120),
    ) {
        const ME: u8 = 7;
        let mut member = Member::new(
            MemberConfig {
                id: id(ME),
                owner: OWNER,
                room_id: ROOM,
                app_version: "0.1.0".into(),
                caps: Caps::empty(),
            },
            roster_of(1, &[ME]),
        );
        let mut accepted = member.roster().clone();
        for op in ops {
            let event = match op.clone() {
                MeshOp::Roster(from, epoch, ids) => MemberEvent::Received {
                    from: id(from),
                    msg: ControlMessage::Roster(roster_of(epoch, &ids)),
                },
                MeshOp::Hello(from, epoch) => MemberEvent::Received {
                    from: id(from),
                    msg: ControlMessage::Hello(Hello {
                        kind: HelloKind::Mesh { roster_epoch: epoch },
                        ..hello(TOKEN)
                    }),
                },
                MeshOp::Welcome(from) => MemberEvent::Received {
                    from: id(from),
                    msg: ControlMessage::Welcome(Welcome {
                        proto: PROTO,
                        app_version: "0.1.0".into(),
                        caps: Caps::empty(),
                    }),
                },
                MeshOp::Close(from) => MemberEvent::Closed { from: id(from) },
            };
            member.handle(event);

            if let MeshOp::Roster(0, epoch, ids) = &op {
                let roster = roster_of(*epoch, ids);
                if *epoch > accepted.epoch && roster.members.len() <= MAX_MEMBERS {
                    accepted = roster;
                }
            }
            prop_assert_eq!(member.roster(), &accepted, "only the Owner's newer, capped roster counts");

            let listed = |p: EndpointId| {
                p != OWNER && p != id(ME) && accepted.members.iter().any(|m| m.endpoint_id == p)
            };
            while let Some(cmd) = member.poll_command() {
                match cmd {
                    Command::Connect { to, .. } => {
                        prop_assert!(listed(to));
                        prop_assert!(to > id(ME), "the smaller EndpointId dials");
                    }
                    Command::Send { to, msg: ControlMessage::Welcome(_) } => {
                        prop_assert!(listed(to));
                    }
                    _ => {}
                }
            }
            for p in member.connected() {
                prop_assert!(listed(p), "linked to a Peer outside the roster");
            }
        }
    }
}
