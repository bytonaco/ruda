//! Profiles end to end over the in-memory transport: names and avatars
//! reach everyone, before admission for the Room Owner, and edits are live.

use ruda::avatar;
use ruda::session::RoomDriver;
use ruda::state::{Intent, Phase, Snapshot};
use ruda_proto::{EndpointId, Invite};
use ruda_transport::mem::{MemEndpoint, MemNetwork};
use std::time::Duration;

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);

struct World {
    net: MemNetwork,
    ana: RoomDriver<MemEndpoint>,
    bia: RoomDriver<MemEndpoint>,
}

impl World {
    fn new() -> Self {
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

    fn run(&mut self, ms: u64) {
        let end = self.net.now() + Duration::from_millis(ms);
        while self.net.now() < end {
            let t = self.net.now() + Duration::from_millis(5);
            self.net.advance_to(t);
            self.ana.poll(t);
            self.bia.poll(t);
        }
    }

    fn profile(
        who: &mut RoomDriver<MemEndpoint>,
        now: Duration,
        name: &str,
        colour: Option<[u8; 3]>,
    ) {
        who.handle(
            now,
            Intent::SetProfile {
                name: name.into(),
                avatar: colour.map(avatar::solid),
            },
        );
    }

    fn now(&self) -> Duration {
        self.net.now()
    }

    /// Ana (red avatar) opens a Room; Bia (blue avatar) knocks.
    fn knock(&mut self) {
        let now = self.now();
        World::profile(&mut self.ana, now, "Ana", Some([200, 30, 30]));
        World::profile(&mut self.bia, now, "  Bia\n", Some([30, 30, 200]));
        self.ana.handle(
            now,
            Intent::CreateRoom {
                name: "ignored".into(),
            },
        );
        let invite = Invite::parse(&self.ana.snapshot().invite().unwrap()).unwrap();
        self.bia.handle(
            now,
            Intent::Join {
                invite,
                name: "ignored".into(),
            },
        );
        self.run(200);
    }
}

fn members(s: &Snapshot) -> Vec<String> {
    let Phase::Room(room) = &s.phase else {
        panic!("not in a Room: {:?}", s.phase)
    };
    room.members.clone()
}

fn same_pixels(got: &[u8], want: &[u8]) -> bool {
    let load = |b: &[u8]| {
        image::load_from_memory_with_format(b, image::ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8()
    };
    let (a, b) = (load(got), load(want));
    a.get_pixel(100, 100) == b.get_pixel(100, 100)
}

#[test]
fn the_owner_sees_the_knockers_name_and_avatar_before_admitting() {
    let mut w = World::new();
    w.knock();
    let snap = w.ana.snapshot();
    let Phase::Room(room) = &snap.phase else {
        panic!("owner left the Room")
    };
    assert_eq!(room.requests[0].name, "Bia");
    let got = snap.avatars.get(&BIA).expect("the avatar arrived");
    assert!(same_pixels(got, &avatar::solid([30, 30, 200])));
}

#[test]
fn an_admitted_member_gets_the_owners_avatar() {
    let mut w = World::new();
    w.knock();
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(200);
    let snap = w.bia.snapshot();
    assert_eq!(members(&snap), ["Ana", "Bia"]);
    let got = snap.avatars.get(&ANA).expect("the avatar arrived");
    assert!(same_pixels(got, &avatar::solid([200, 30, 30])));
}

#[test]
fn edits_show_live_for_everyone() {
    let mut w = World::new();
    w.knock();
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(200);
    let now = w.now();
    World::profile(&mut w.bia, now, "Beatriz", Some([10, 200, 10]));
    w.run(200);
    assert_eq!(members(&w.ana.snapshot()), ["Ana", "Beatriz"]);
    assert_eq!(members(&w.bia.snapshot()), ["Ana", "Beatriz"]);
    let got = w.ana.snapshot().avatars.get(&BIA).cloned().unwrap();
    assert!(same_pixels(&got, &avatar::solid([10, 200, 10])));
    let now = w.now();
    World::profile(&mut w.ana, now, "Ana Maria", Some([200, 30, 30]));
    w.run(200);
    assert_eq!(members(&w.bia.snapshot()), ["Ana Maria", "Beatriz"]);
}

#[test]
fn a_name_over_the_limit_is_cut_not_refused() {
    let mut w = World::new();
    let now = w.now();
    World::profile(&mut w.ana, now, &"x".repeat(80), None);
    w.ana.handle(
        now,
        Intent::CreateRoom {
            name: "ignored".into(),
        },
    );
    assert_eq!(members(&w.ana.snapshot()), ["x".repeat(32)]);
}
