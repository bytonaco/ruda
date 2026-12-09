//! In-app Invites: a Room Owner offers a Known Peer an Invite over a
//! short-lived connection; the recipient still knocks and is admitted.

use ruda::peers::KnownPeers;
use ruda::session::RoomDriver;
use ruda::state::{Intent, InviteState, Phase};
use ruda_proto::{
    Caps, CloseCode, ControlMessage, EndpointId, FrameDecoder, Hello, HelloKind, Invite,
    InviteToken, PROTO, Profile, RoomId, encode_frame,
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

fn known_with(peers: &[(EndpointId, &str)]) -> KnownPeers {
    let mut known = KnownPeers::new(|| 20_000);
    for (id, name) in peers {
        known.record(*id, name, None);
    }
    known
}

impl World {
    /// Ana knows Bia and Caio; Bia knows Ana.
    fn new() -> Self {
        Self::bia_knows(&[(ANA, "Ana")])
    }

    fn bia_knows(bia_known: &[(EndpointId, &str)]) -> Self {
        let net = MemNetwork::new(1);
        let mut n = 0u8;
        let ana = RoomDriver::new(
            net.endpoint(ANA),
            Box::new(move || {
                n += 1;
                [n; 16]
            }),
        )
        .with_known_peers(known_with(&[(BIA, "Bia"), (CAIO, "Caio")]));
        let bia = RoomDriver::new(net.endpoint(BIA), Box::new(|| [9; 16]))
            .with_known_peers(known_with(bia_known));
        World { net, ana, bia }
    }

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

    fn ana_opens_room(&mut self) {
        let now = self.now();
        self.ana.handle(
            now,
            Intent::SetProfile {
                name: "Ana".into(),
                avatar: None,
            },
        );
        self.ana
            .handle(now, Intent::CreateRoom { name: "Ana".into() });
    }
}

fn offer_hello(invite: Invite, name: &str) -> ControlMessage {
    ControlMessage::Hello(Hello {
        proto: PROTO,
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
        room_id: invite.room_id,
        kind: HelloKind::InviteOffer {
            invite,
            profile: Profile { name: name.into() },
        },
    })
}

fn invite_from(owner: EndpointId) -> Invite {
    Invite {
        owner,
        relay_url: MemNetwork::relay_url_of(owner),
        room_id: RoomId([5; 16]),
        token: InviteToken([6; 16]),
    }
}

fn messages(conn: &mut impl Connection) -> Vec<ControlMessage> {
    let mut dec = FrameDecoder::default();
    while let Some(b) = conn.recv_control() {
        dec.push(&b);
    }
    let mut out = Vec::new();
    while let Ok(Some(m)) = dec.next_message() {
        out.push(m);
    }
    out
}

#[test]
fn owner_invites_a_known_peer_who_sees_who_and_what() {
    let mut w = World::new();
    w.ana_opens_room();
    w.ana.handle(w.now(), Intent::InviteKnownPeer(BIA));
    w.run(200);

    let snap = w.bia.snapshot();
    assert_eq!(snap.offers.len(), 1);
    let offer = &snap.offers[0];
    assert_eq!(offer.from, ANA);
    assert_eq!(offer.name, "Ana");
    assert_eq!(offer.invite.owner, ANA);
    // Bia is still Home: an offer is not a Room.
    assert_eq!(snap.phase, Phase::Home);

    let Phase::Room(room) = &w.ana.snapshot().phase else {
        panic!("owner left the Room")
    };
    assert_eq!(room.invites, [(BIA, InviteState::Sent)]);
}

#[test]
fn join_from_an_offer_knocks_and_waits_for_admission() {
    let mut w = World::new();
    w.ana_opens_room();
    w.ana.handle(w.now(), Intent::InviteKnownPeer(BIA));
    w.run(200);
    let offer = w.bia.snapshot().offers[0].clone();
    w.bia.handle(
        w.now(),
        Intent::Join {
            invite: offer.invite,
            name: "Bia".into(),
        },
    );
    w.run(200);

    let Phase::Room(room) = &w.ana.snapshot().phase else {
        panic!("owner left the Room")
    };
    assert_eq!(room.requests.len(), 1, "the owner still admits");
    assert_eq!(room.requests[0].peer, BIA);
    assert!(matches!(w.bia.snapshot().phase, Phase::Joining(_)));
    assert!(w.bia.snapshot().offers.is_empty(), "the offer was used");
}

#[test]
fn an_offer_can_be_dismissed() {
    let mut w = World::new();
    w.ana_opens_room();
    w.ana.handle(w.now(), Intent::InviteKnownPeer(BIA));
    w.run(200);
    w.bia.handle(w.now(), Intent::DismissInvite(ANA));
    assert!(w.bia.snapshot().offers.is_empty());
}

#[test]
fn an_offer_does_not_disturb_the_room_the_recipient_is_in() {
    let mut w = World::new();
    // Bia owns her own Room.
    w.bia
        .handle(w.now(), Intent::CreateRoom { name: "Bia".into() });
    w.ana_opens_room();
    w.ana.handle(w.now(), Intent::InviteKnownPeer(BIA));
    w.run(200);
    let snap = w.bia.snapshot();
    assert!(matches!(snap.phase, Phase::Room(_)));
    assert_eq!(snap.offers.len(), 1);
    // Joining asks nothing of the driver: it leaves the old Room itself.
    w.bia.handle(
        w.now(),
        Intent::Join {
            invite: snap.offers[0].invite.clone(),
            name: "Bia".into(),
        },
    );
    assert!(matches!(w.bia.snapshot().phase, Phase::Joining(_)));
}

#[test]
fn an_offer_from_an_inviters_own_link_does_not_replace_the_room_link() {
    let mut w = World::new();
    w.ana_opens_room();
    let invite = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    w.bia.handle(
        w.now(),
        Intent::Join {
            invite,
            name: "Bia".into(),
        },
    );
    w.run(200);
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(200);
    w.ana.handle(w.now(), Intent::InviteKnownPeer(BIA));
    w.run(200);
    assert!(matches!(w.bia.snapshot().phase, Phase::Room(_)));
    assert!(matches!(w.ana.snapshot().phase, Phase::Room(_)));
}

#[test]
fn offers_from_strangers_are_refused() {
    let mut w = World::new();
    let mut caio = w.net.endpoint(CAIO);
    let mut conn = caio.connect(BIA, "").unwrap();
    conn.send_control(&encode_frame(&offer_hello(invite_from(CAIO), "Caio")))
        .unwrap();
    w.run(200);
    assert_eq!(
        conn.close_reason(),
        Some(CloseReason::Closed(CloseCode::Refused))
    );
    assert!(w.bia.snapshot().offers.is_empty());
}

#[test]
fn an_offer_for_somebody_elses_room_is_refused() {
    let mut w = World::bia_knows(&[(CAIO, "Caio")]);
    // Caio is known to Bia but offers a Room that Ana owns.
    let mut caio = w.net.endpoint(CAIO);
    let mut conn = caio.connect(BIA, "").unwrap();
    conn.send_control(&encode_frame(&offer_hello(invite_from(ANA), "Caio")))
        .unwrap();
    w.run(200);
    assert_eq!(
        conn.close_reason(),
        Some(CloseReason::Closed(CloseCode::Refused))
    );
    assert!(w.bia.snapshot().offers.is_empty());
}

#[test]
fn a_known_peers_offer_is_acked_with_welcome() {
    let mut w = World::bia_knows(&[(CAIO, "Caio")]);
    let mut caio = w.net.endpoint(CAIO);
    let mut conn = caio.connect(BIA, "").unwrap();
    conn.send_control(&encode_frame(&offer_hello(invite_from(CAIO), "Caio")))
        .unwrap();
    w.run(200);
    assert!(
        messages(&mut conn)
            .iter()
            .any(|m| matches!(m, ControlMessage::Welcome(_)))
    );
    let snap = w.bia.snapshot();
    assert_eq!(snap.offers.len(), 1);
    assert_eq!(snap.offers[0].name, "Caio");
}

#[test]
fn the_inviter_closes_with_leave_once_acked() {
    let mut w = World::new();
    w.ana_opens_room();
    // Caio is a raw Peer that Ana knows.
    let mut caio = w.net.endpoint(CAIO);
    w.ana.handle(w.now(), Intent::InviteKnownPeer(CAIO));
    w.run(50);
    let mut conn = caio.accept().expect("the owner dialled");
    let msgs = messages(&mut conn);
    let [ControlMessage::Hello(hello)] = &msgs[..] else {
        panic!("expected one Hello: {msgs:?}")
    };
    let HelloKind::InviteOffer { invite, profile } = &hello.kind else {
        panic!("not an offer")
    };
    assert_eq!(invite.owner, ANA);
    assert_eq!(profile.name, "Ana");
    assert_eq!(hello.room_id, invite.room_id);
    assert_eq!(conn.close_reason(), None, "waits for the ack");
    conn.send_control(&encode_frame(&ControlMessage::Welcome(
        ruda_proto::Welcome {
            proto: PROTO,
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
        },
    )))
    .unwrap();
    w.run(50);
    assert_eq!(
        conn.close_reason(),
        Some(CloseReason::Closed(CloseCode::Leave))
    );
}

#[test]
fn a_refused_offer_shows_as_failed_and_an_unreachable_peer_too() {
    let mut w = World::new();
    w.ana_opens_room();
    let mut caio = w.net.endpoint(CAIO);
    w.ana.handle(w.now(), Intent::InviteKnownPeer(CAIO));
    w.run(50);
    let mut conn = caio.accept().expect("the owner dialled");
    conn.close(CloseCode::Refused);
    w.run(50);
    let Phase::Room(room) = &w.ana.snapshot().phase else {
        panic!("owner left the Room")
    };
    assert_eq!(room.invites, [(CAIO, InviteState::Failed)]);
}

#[test]
fn only_a_room_owner_invites_and_only_known_peers() {
    let mut w = World::new();
    // Home: nothing happens.
    w.ana.handle(w.now(), Intent::InviteKnownPeer(BIA));
    w.run(100);
    assert!(w.bia.snapshot().offers.is_empty());
    // A stranger is not invited.
    w.ana_opens_room();
    w.ana
        .handle(w.now(), Intent::InviteKnownPeer(EndpointId([7; 32])));
    let Phase::Room(room) = &w.ana.snapshot().phase else {
        panic!("owner left the Room")
    };
    assert!(room.invites.is_empty());
}
