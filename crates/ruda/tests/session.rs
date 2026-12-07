//! The Room driver end to end over the in-memory transport: intents in,
//! snapshots out.

use ruda::session::Session;
use ruda::state::{Intent, JoinOutcome, Phase};
use ruda_proto::{EndpointId, Invite};
use ruda_transport::mem::{MemEndpoint, MemNetwork};
use std::time::Duration;

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);
const CAIO: EndpointId = EndpointId([3; 32]);

struct World {
    net: MemNetwork,
    ana: Session<MemEndpoint>,
    bia: Session<MemEndpoint>,
}

fn world() -> World {
    let net = MemNetwork::new(1);
    let mut n = 0u8;
    let ana = Session::new(
        net.endpoint(ANA),
        Box::new(move || {
            n += 1;
            [n; 16]
        }),
    );
    let bia = Session::new(net.endpoint(BIA), Box::new(|| [0; 16]));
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
    let mut caio = Session::new(w.net.endpoint(CAIO), Box::new(|| [0; 16]));
    w.knock();
    let invite = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    caio.handle(
        w.now(),
        Intent::Join {
            invite,
            name: "Caio".into(),
        },
    );
    let run = |w: &mut World, caio: &mut Session<MemEndpoint>, ms: u64| {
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
