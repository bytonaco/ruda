//! Known Peers through the Room driver: every Peer shared a Room with is
//! remembered, can be renamed locally and forgotten.

use ruda::avatar;
use ruda::peers::KnownPeers;
use ruda::session::RoomDriver;
use ruda::state::{Intent, KnownPeerView, Phase, Snapshot};
use ruda_proto::{EndpointId, Invite};
use ruda_transport::mem::{MemEndpoint, MemNetwork};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);

struct World {
    net: MemNetwork,
    today: Arc<AtomicU64>,
    ana: RoomDriver<MemEndpoint>,
    bia: RoomDriver<MemEndpoint>,
}

impl World {
    fn new() -> Self {
        let net = MemNetwork::new(1);
        let today = Arc::new(AtomicU64::new(20_000));
        let peers = || {
            let t = today.clone();
            KnownPeers::new(move || t.load(Ordering::Relaxed))
        };
        let mut n = 0u8;
        let ana = RoomDriver::new(
            net.endpoint(ANA),
            Box::new(move || {
                n += 1;
                [n; 16]
            }),
        )
        .with_known_peers(peers());
        let bia =
            RoomDriver::new(net.endpoint(BIA), Box::new(|| [0; 16])).with_known_peers(peers());
        World {
            net,
            today: today.clone(),
            ana,
            bia,
        }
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

    fn profile(&mut self, ana: &str, bia: &str) {
        let now = self.now();
        self.ana.handle(
            now,
            Intent::SetProfile {
                name: ana.into(),
                avatar: Some(avatar::solid([200, 30, 30])),
            },
        );
        self.bia.handle(
            now,
            Intent::SetProfile {
                name: bia.into(),
                avatar: Some(avatar::solid([30, 30, 200])),
            },
        );
    }

    /// Bia knocks on Ana's open Room.
    fn knock(&mut self) {
        let now = self.now();
        let invite = Invite::parse(&self.ana.snapshot().invite().unwrap()).unwrap();
        self.bia.handle(
            now,
            Intent::Join {
                invite,
                name: "x".into(),
            },
        );
        self.run(200);
    }

    /// Ana opens a Room, Bia knocks and is admitted.
    fn meet(&mut self) {
        self.ana
            .handle(self.now(), Intent::CreateRoom { name: "x".into() });
        self.knock();
        self.ana.handle(self.now(), Intent::Admit(BIA));
        self.run(200);
    }
}

fn known(s: &Snapshot) -> Vec<KnownPeerView> {
    s.known.clone()
}

fn members(s: &Snapshot) -> Vec<String> {
    let Phase::Room(room) = &s.phase else {
        panic!("not in a Room: {:?}", s.phase)
    };
    room.members.clone()
}

#[test]
fn nobody_is_known_before_sharing_a_room() {
    let mut w = World::new();
    w.profile("Ana", "Bia");
    w.ana
        .handle(w.now(), Intent::CreateRoom { name: "x".into() });
    w.knock();
    // Bia is only knocking.
    assert_eq!(known(&w.ana.snapshot()), []);
    assert_eq!(known(&w.bia.snapshot()), []);
}

#[test]
fn everyone_in_the_room_becomes_a_known_peer_with_profile_and_day() {
    let mut w = World::new();
    w.profile("Ana", "Bia");
    w.meet();
    let snap = w.ana.snapshot();
    assert_eq!(
        known(&snap),
        [KnownPeerView {
            id: BIA,
            name: "Bia".into(),
            nickname: None,
            last_seen: 20_000,
        }]
    );
    assert!(snap.avatars.contains_key(&BIA));
    // And the other way round.
    assert_eq!(known(&w.bia.snapshot())[0].id, ANA);
    assert_eq!(known(&w.bia.snapshot())[0].name, "Ana");
}

#[test]
fn a_known_peer_stays_after_the_room_ends_with_its_avatar() {
    let mut w = World::new();
    w.profile("Ana", "Bia");
    w.meet();
    w.bia.handle(w.now(), Intent::Leave);
    w.ana.handle(w.now(), Intent::Leave);
    w.run(100);
    let snap = w.ana.snapshot();
    assert_eq!(snap.phase, Phase::Home);
    assert_eq!(known(&snap)[0].name, "Bia");
    assert!(snap.avatars.contains_key(&BIA));
}

#[test]
fn a_newer_profile_overwrites_the_record() {
    let mut w = World::new();
    w.profile("Ana", "Bia");
    w.meet();
    w.today.store(20_003, Ordering::Relaxed);
    let now = w.now();
    w.bia.handle(
        now,
        Intent::SetProfile {
            name: "Beatriz".into(),
            avatar: None,
        },
    );
    w.run(200);
    let known = known(&w.ana.snapshot());
    assert_eq!(known.len(), 1);
    assert_eq!(known[0].name, "Beatriz");
    assert_eq!(known[0].last_seen, 20_003);
}

#[test]
fn the_cached_name_survives_until_the_peer_is_in_a_room_again() {
    let mut w = World::new();
    w.profile("Ana", "Bia");
    w.meet();
    w.bia.handle(w.now(), Intent::Leave);
    w.run(100);
    w.bia.handle(
        w.now(),
        Intent::SetProfile {
            name: "Beatriz".into(),
            avatar: None,
        },
    );
    w.knock();
    let snap = w.ana.snapshot();
    let Phase::Room(room) = &snap.phase else {
        panic!("owner left the Room")
    };
    // The knock shows the new name; the record still has the old one.
    assert_eq!(room.requests[0].name, "Beatriz");
    assert_eq!(known(&snap)[0].name, "Bia");
}

#[test]
fn a_nickname_shows_in_the_room_and_never_leaves_the_device() {
    let mut w = World::new();
    w.profile("Ana", "Bia");
    w.meet();
    w.ana.handle(
        w.now(),
        Intent::SetNickname {
            peer: BIA,
            nickname: "Bibi".into(),
        },
    );
    w.run(100);
    assert_eq!(members(&w.ana.snapshot()), ["Ana", "Bibi (Bia)"]);
    assert_eq!(
        known(&w.ana.snapshot())[0].nickname.as_deref(),
        Some("Bibi")
    );
    // Bia sees nothing of it.
    assert_eq!(members(&w.bia.snapshot()), ["Ana", "Bia"]);
    // A nickname equal to the Profile name adds nothing.
    w.ana.handle(
        w.now(),
        Intent::SetNickname {
            peer: BIA,
            nickname: "Bia".into(),
        },
    );
    assert_eq!(members(&w.ana.snapshot()), ["Ana", "Bia"]);
    // Blank clears it.
    w.ana.handle(
        w.now(),
        Intent::SetNickname {
            peer: BIA,
            nickname: "".into(),
        },
    );
    assert_eq!(known(&w.ana.snapshot())[0].nickname, None);
}

#[test]
fn forget_deletes_the_record_and_it_stays_gone_while_in_the_room() {
    let mut w = World::new();
    w.profile("Ana", "Bia");
    w.meet();
    w.ana.handle(w.now(), Intent::Forget(BIA));
    w.run(100);
    let snap = w.ana.snapshot();
    assert_eq!(known(&snap), []);
    // Meeting again later makes them known again.
    w.ana.handle(w.now(), Intent::Leave);
    w.bia.handle(w.now(), Intent::Leave);
    w.run(100);
    w.ana
        .handle(w.now(), Intent::CreateRoom { name: "x".into() });
    w.knock();
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(200);
    assert_eq!(known(&w.ana.snapshot()).len(), 1);
}

#[test]
fn the_snapshot_knows_the_local_peer() {
    let mut w = World::new();
    assert_eq!(w.bia.snapshot().local, Some(BIA));
    w.profile("Ana", "Bia");
    w.meet();
    assert_eq!(w.ana.snapshot().local, Some(ANA));
}

#[test]
fn a_peer_forgotten_at_home_is_known_again_after_the_next_room() {
    let mut w = World::new();
    w.profile("Ana", "Bia");
    w.meet();
    w.bia.handle(w.now(), Intent::Leave);
    w.ana.handle(w.now(), Intent::Leave);
    w.run(100);
    w.ana.handle(w.now(), Intent::Forget(BIA));
    assert_eq!(known(&w.ana.snapshot()), []);
    w.meet();
    assert_eq!(known(&w.ana.snapshot()).len(), 1);
}

#[test]
fn a_member_never_reached_is_not_a_known_peer() {
    const CID: EndpointId = EndpointId([3; 32]);
    let mut w = World::new();
    w.profile("Ana", "Bia");
    let mut cid = RoomDriver::new(w.net.endpoint(CID), Box::new(|| [9; 16]))
        .with_known_peers(KnownPeers::new(|| 20_000));
    cid.handle(
        w.now(),
        Intent::SetProfile {
            name: "Cid".into(),
            avatar: None,
        },
    );
    w.net.set_down(BIA, CID, true);
    w.meet();
    let invite = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    cid.handle(
        w.now(),
        Intent::Join {
            invite,
            name: "Cid".into(),
        },
    );
    let step = |w: &mut World, cid: &mut RoomDriver<MemEndpoint>, ms: u64| {
        let end = w.net.now() + Duration::from_millis(ms);
        while w.net.now() < end {
            let t = w.net.now() + Duration::from_millis(5);
            w.net.advance_to(t);
            w.ana.poll(t);
            w.bia.poll(t);
            cid.poll(t);
        }
    };
    step(&mut w, &mut cid, 200);
    w.ana.handle(w.now(), Intent::Admit(CID));
    step(&mut w, &mut cid, 1_000);
    // Bia sees Cid in the roster but never reached them.
    assert_eq!(members(&w.bia.snapshot()).len(), 3);
    let names: Vec<_> = known(&w.bia.snapshot())
        .into_iter()
        .map(|k| k.name)
        .collect();
    assert_eq!(names, ["Ana"]);
    assert_eq!(known(&w.ana.snapshot()).len(), 2);
}

#[test]
fn a_cleared_avatar_is_gone_for_the_room_and_the_record() {
    let mut w = World::new();
    w.profile("Ana", "Bia");
    w.meet();
    assert!(w.ana.snapshot().avatars.contains_key(&BIA));
    w.bia.handle(
        w.now(),
        Intent::SetProfile {
            name: "Bia".into(),
            avatar: None,
        },
    );
    w.run(200);
    assert!(!w.ana.snapshot().avatars.contains_key(&BIA));
    // Still gone once the Room is over.
    w.bia.handle(w.now(), Intent::Leave);
    w.ana.handle(w.now(), Intent::Leave);
    w.run(100);
    assert!(!w.ana.snapshot().avatars.contains_key(&BIA));
}
