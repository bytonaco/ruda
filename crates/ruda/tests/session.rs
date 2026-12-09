//! The Room driver end to end over the in-memory transport: intents in,
//! snapshots out.

use ruda::session::RoomDriver;
use ruda::state::{Intent, JoinOutcome, MemberLink, Phase};
use ruda_proto::{
    Caps, CloseCode, ControlMessage, EndpointId, FrameDecoder, Hello, HelloKind, Incompatible,
    Invite, InviteToken, Profile, ProtoVersion, RoomId, encode_frame,
};
use ruda_transport::mem::{MemEndpoint, MemNetwork};
use ruda_transport::{CloseReason, Connection, Transport};
use std::time::Duration;

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);
const CAIO: EndpointId = EndpointId([3; 32]);

struct World {
    net: MemNetwork,
    ana: RoomDriver<MemEndpoint>,
    bia: RoomDriver<MemEndpoint>,
}

fn world() -> World {
    let net = MemNetwork::new(1);
    let mut n = 0u8;
    let ana = RoomDriver::new(
        net.endpoint(ANA),
        Box::new(move || {
            n += 1;
            [n; 16]
        }),
    );
    let bia = RoomDriver::new(net.endpoint(BIA), Box::new(|| [0; 16]));
    World { net, ana, bia }
}

impl World {
    /// Advances virtual time by `ms`, polling both sessions every 5 ms.
    fn run(&mut self, ms: u64) {
        let end = self.net.now() + Duration::from_millis(ms);
        while self.net.now() < end {
            let t = self.net.now() + Duration::from_millis(5);
            self.net.advance_to(t);
            self.ana.poll(t);
            self.bia.poll(t);
        }
    }

    fn now(&self) -> Duration {
        self.net.now()
    }

    /// Ana creates a Room and Bia knocks with its Invite.
    fn knock(&mut self) {
        let now = self.now();
        self.ana
            .handle(now, Intent::CreateRoom { name: "Ana".into() });
        let invite = Invite::parse(&self.ana.snapshot().invite().unwrap()).unwrap();
        self.bia.handle(
            now,
            Intent::Join {
                invite,
                name: "Bia".into(),
            },
        );
        self.run(100);
    }
}

#[test]
fn created_room_shows_owner_and_invite() {
    let mut w = world();
    w.ana
        .handle(w.now(), Intent::CreateRoom { name: "Ana".into() });
    let Phase::Room(room) = &w.ana.snapshot().phase else {
        panic!("not in a Room")
    };
    assert!(room.owner);
    assert_eq!(room.members, ["Ana"]);
    let invite = Invite::parse(&room.invite).unwrap();
    assert_eq!(invite.owner, ANA);
}

#[test]
fn knock_reaches_owner_as_request_with_deadline() {
    let mut w = world();
    let start = w.now();
    w.knock();
    let Phase::Room(room) = &w.ana.snapshot().phase else {
        panic!("owner left the Room")
    };
    assert_eq!(room.requests.len(), 1);
    assert_eq!(room.requests[0].peer, BIA);
    assert_eq!(room.requests[0].name, "Bia");
    let deadline = room.requests[0].deadline - start;
    assert!(deadline >= Duration::from_secs(120) && deadline < Duration::from_millis(120_100));

    let Phase::Joining(join) = &w.bia.snapshot().phase else {
        panic!("joiner is not waiting")
    };
    assert!(join.deadline.is_some(), "joiner shows a countdown");
}

#[test]
fn admitted_joiner_enters_room_with_roster() {
    let mut w = world();
    w.knock();
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(100);
    let Phase::Room(room) = &w.bia.snapshot().phase else {
        panic!("joiner not admitted: {:?}", w.bia.snapshot().phase)
    };
    assert!(!room.owner);
    assert_eq!(room.members, ["Ana", "Bia"]);
    let Phase::Room(room) = &w.ana.snapshot().phase else {
        panic!("owner left the Room")
    };
    assert!(room.requests.is_empty());
    assert_eq!(room.members, ["Ana", "Bia"]);
}

#[test]
fn denied_joiner_sees_declined() {
    let mut w = world();
    w.knock();
    w.ana.handle(w.now(), Intent::Deny(BIA));
    w.run(100);
    assert_eq!(
        w.bia.snapshot().phase,
        Phase::JoinEnded(JoinOutcome::Declined)
    );
}

#[test]
fn unanswered_knock_times_out() {
    let mut w = world();
    w.knock();
    w.run(120_100);
    assert_eq!(
        w.bia.snapshot().phase,
        Phase::JoinEnded(JoinOutcome::TimedOut)
    );
}

#[test]
fn cancelled_knock_returns_home_and_drops_request() {
    let mut w = world();
    w.knock();
    w.bia.handle(w.now(), Intent::Leave);
    w.run(100);
    assert_eq!(w.bia.snapshot().phase, Phase::Home);
    let Phase::Room(room) = &w.ana.snapshot().phase else {
        panic!("owner left the Room")
    };
    assert!(room.requests.is_empty());
}

#[test]
fn owner_is_told_which_newer_version_knocked() {
    let mut w = world();
    w.ana
        .handle(w.now(), Intent::CreateRoom { name: "Ana".into() });
    let invite = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    // A Peer from the future knocks with protocol major 2.
    let mut future = w.net.endpoint(CAIO);
    let mut conn = future
        .connect(ANA, &invite.relay_url)
        .expect("owner is on the network");
    let hello = ControlMessage::Hello(Hello {
        proto: ProtoVersion { major: 2, minor: 0 },
        app_version: "2.0.1".into(),
        caps: Caps::empty(),
        room_id: invite.room_id,
        kind: HelloKind::Knock {
            invite_token: invite.token,
            profile: Profile {
                name: "Caio".into(),
            },
        },
    });
    conn.send_control(&encode_frame(&hello)).unwrap();
    w.run(200);

    assert_eq!(
        w.ana.snapshot().notice.map(|n| n.text()).as_deref(),
        Some("Caio uses Rudá 2.0 · update")
    );
    let mut dec = FrameDecoder::default();
    while let Some(b) = conn.recv_control() {
        dec.push(&b);
    }
    assert!(matches!(
        dec.next_message(),
        Ok(Some(ControlMessage::Incompatible(_)))
    ));
    assert_eq!(
        conn.close_reason(),
        Some(CloseReason::Closed(CloseCode::ProtocolIncompatible))
    );
}

#[test]
fn joiner_is_told_which_newer_version_refused_it() {
    let mut w = world();
    let mut future = w.net.endpoint(CAIO);
    let invite = Invite {
        owner: CAIO,
        relay_url: MemNetwork::relay_url_of(CAIO),
        room_id: RoomId([5; 16]),
        token: InviteToken([6; 16]),
    };
    w.bia.handle(
        w.now(),
        Intent::Join {
            invite,
            name: "Bia".into(),
        },
    );
    w.run(100);
    let mut conn = future.accept().expect("the joiner dialled");
    conn.send_control(&encode_frame(&ControlMessage::Incompatible(Incompatible {
        proto: ProtoVersion { major: 2, minor: 0 },
        app_version: "2.0.1".into(),
    })))
    .unwrap();
    conn.close(CloseCode::ProtocolIncompatible);
    w.run(100);

    let snap = w.bia.snapshot();
    assert_eq!(snap.phase, Phase::JoinEnded(JoinOutcome::Incompatible));
    assert_eq!(
        snap.notice.map(|n| n.text()).as_deref(),
        Some("The Room Owner uses Rudá 2.0 · update")
    );
}

#[test]
fn owner_leaving_ends_room_for_members() {
    let mut w = world();
    w.knock();
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(100);
    w.ana.handle(w.now(), Intent::Leave);
    w.run(100);
    assert_eq!(w.ana.snapshot().phase, Phase::Home);
    assert_eq!(
        w.bia.snapshot().phase,
        Phase::JoinEnded(JoinOutcome::RoomEnded)
    );
}

#[test]
fn admitted_members_link_directly_and_see_everyone() {
    let mut w = world();
    let mut caio = RoomDriver::new(w.net.endpoint(CAIO), Box::new(|| [0; 16]));
    w.knock();
    let invite = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    caio.handle(
        w.now(),
        Intent::Join {
            invite,
            name: "Caio".into(),
        },
    );
    let run = |w: &mut World, caio: &mut RoomDriver<MemEndpoint>, ms: u64| {
        let end = w.net.now() + Duration::from_millis(ms);
        while w.net.now() < end {
            let t = w.net.now() + Duration::from_millis(5);
            w.net.advance_to(t);
            w.ana.poll(t);
            w.bia.poll(t);
            caio.poll(t);
        }
    };
    run(&mut w, &mut caio, 100);
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.ana.handle(w.now(), Intent::Admit(CAIO));
    run(&mut w, &mut caio, 200);
    for s in [&w.ana, &w.bia, &caio] {
        let Phase::Room(room) = &s.snapshot().phase else {
            panic!("not in the Room: {:?}", s.snapshot().phase)
        };
        assert_eq!(room.members, ["Ana", "Bia", "Caio"]);
    }
    assert_eq!(w.bia.linked(), [ANA, CAIO]);
    assert_eq!(caio.linked(), [ANA, BIA]);
}

fn room_of(s: &RoomDriver<MemEndpoint>) -> ruda::state::RoomView {
    let Phase::Room(room) = s.snapshot().phase else {
        panic!("not in a Room: {:?}", s.snapshot().phase)
    };
    room
}

/// Ana's Room with Bia admitted.
fn admitted() -> World {
    let mut w = world();
    w.knock();
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(100);
    w
}

#[test]
fn a_member_leaving_goes_home_and_leaves_the_roster() {
    let mut w = admitted();
    w.bia.handle(w.now(), Intent::Leave);
    w.run(100);
    assert_eq!(w.bia.snapshot().phase, Phase::Home);
    assert_eq!(room_of(&w.ana).members, ["Ana"]);
    assert!(w.ana.linked().is_empty());
}

#[test]
fn a_removed_member_sees_removed_and_can_knock_again() {
    let mut w = admitted();
    let invite = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    w.ana.handle(w.now(), Intent::Remove(BIA));
    w.run(100);
    assert_eq!(room_of(&w.ana).members, ["Ana"]);
    assert_eq!(
        w.bia.snapshot().phase,
        Phase::JoinEnded(JoinOutcome::Removed)
    );
    w.bia.handle(w.now(), Intent::Leave);
    w.bia.handle(
        w.now(),
        Intent::Join {
            invite,
            name: "Bia".into(),
        },
    );
    w.run(100);
    let room = room_of(&w.ana);
    assert_eq!(room.requests.len(), 1);
    assert_eq!(room.requests[0].peer, BIA);
}

#[test]
fn reset_invite_refuses_knocks_with_the_old_one() {
    let mut w = world();
    w.ana
        .handle(w.now(), Intent::CreateRoom { name: "Ana".into() });
    let old = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    w.ana.handle(w.now(), Intent::ResetInvite);
    let new = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    assert_ne!(old.token, new.token);
    w.bia.handle(
        w.now(),
        Intent::Join {
            invite: old,
            name: "Bia".into(),
        },
    );
    w.run(100);
    assert_eq!(
        w.bia.snapshot().phase,
        Phase::JoinEnded(JoinOutcome::Refused)
    );
    assert!(room_of(&w.ana).requests.is_empty());
}

#[test]
fn close_codes_pick_the_end_message() {
    for (code, outcome) in [
        (CloseCode::RoomEnded, JoinOutcome::RoomEnded),
        (CloseCode::Removed, JoinOutcome::Removed),
        (CloseCode::Refused, JoinOutcome::Refused),
        (CloseCode::Declined, JoinOutcome::Declined),
        (CloseCode::RoomFull, JoinOutcome::RoomFull),
        (CloseCode::AdmissionTimeout, JoinOutcome::TimedOut),
        (CloseCode::ProtocolIncompatible, JoinOutcome::Incompatible),
    ] {
        assert_eq!(JoinOutcome::from_close(code), outcome);
    }
}

#[test]
fn linked_peers_measure_each_others_clock_every_two_seconds() {
    let mut w = world();
    w.knock();
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(100);
    // Bia's clock runs one second ahead of Ana's.
    let skew = Duration::from_secs(1);
    let end = w.now() + Duration::from_millis(2500);
    while w.net.now() < end {
        let t = w.net.now() + Duration::from_millis(5);
        w.net.advance_to(t);
        w.ana.poll(t);
        w.bia.poll(t + skew);
    }
    let diag = w.ana.snapshot().diagnostics;
    assert_eq!(diag.len(), 1);
    assert_eq!(diag[0].peer, BIA);
    // 10 ms each way, polled every 5 ms.
    let rtt = diag[0].rtt.expect("a Pong came back");
    assert!(rtt >= Duration::from_millis(20) && rtt <= Duration::from_millis(35));
    let offset = diag[0].offset_us.unwrap();
    assert!((offset - 1_000_000).abs() <= 10_000, "offset {offset}");
    // Bia measures Ana the other way round.
    let back = w.bia.snapshot().diagnostics[0].offset_us.unwrap();
    assert!((back + 1_000_000).abs() <= 10_000, "offset {back}");
}

#[test]
fn nothing_is_measured_outside_a_room() {
    let mut w = world();
    w.run(3000);
    assert!(w.ana.snapshot().diagnostics.is_empty());
}

#[test]
fn a_member_drop_within_grace_is_silent_on_both_sides() {
    let mut w = admitted();
    w.net.set_down(ANA, BIA, true);
    w.run(11_000);
    let room = room_of(&w.ana);
    assert_eq!(room.members, ["Ana", "Bia"]);
    assert_eq!(room.links, [MemberLink::Ok, MemberLink::Reconnecting]);
    assert!(room_of(&w.bia).owner_away.is_some());
    w.net.set_down(ANA, BIA, false);
    w.run(6_000);
    assert_eq!(room_of(&w.ana).links, [MemberLink::Ok, MemberLink::Ok]);
    assert_eq!(room_of(&w.bia).owner_away, None);
    assert_eq!(w.bia.linked(), [ANA]);
}

#[test]
fn after_grace_the_member_is_disconnected_and_rejoin_knocks_again() {
    let mut w = admitted();
    w.net.set_down(ANA, BIA, true);
    w.run(41_000);
    assert_eq!(room_of(&w.ana).members, ["Ana"]);
    assert_eq!(
        w.bia.snapshot().phase,
        Phase::JoinEnded(JoinOutcome::Disconnected)
    );
    w.net.set_down(ANA, BIA, false);
    w.bia.handle(w.now(), Intent::Rejoin);
    w.run(100);
    let room = room_of(&w.ana);
    assert_eq!(room.requests.len(), 1);
    assert_eq!(room.requests[0].peer, BIA);
}
