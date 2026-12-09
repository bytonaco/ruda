//! Relays in the Room driver (#61): the relayed flag per Member, re-homing,
//! an unreachable own Relay and the 15 s dial limit, over the in-memory
//! transport.

use ruda::session::RoomDriver;
use ruda::state::{Intent, JoinOutcome, Phase};
use ruda_proto::{EndpointId, Invite};
use ruda_transport::Path;
use ruda_transport::mem::{LinkConfig, MemEndpoint, MemNetwork};
use std::time::Duration;

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);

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

    /// Bia is in Ana's Room.
    fn admitted() -> World {
        let mut w = world();
        w.knock();
        w.ana.handle(w.now(), Intent::Admit(BIA));
        w.run(200);
        w
    }

    fn set_path(&self, path: Path) {
        self.net.set_link(
            ANA,
            BIA,
            LinkConfig {
                path,
                ..LinkConfig::default()
            },
        );
    }
}

fn relayed(s: &RoomDriver<MemEndpoint>) -> Vec<bool> {
    match s.snapshot().phase {
        Phase::Room(room) => room.relayed,
        other => panic!("not in a Room: {other:?}"),
    }
}

#[test]
fn a_relayed_connection_shows_its_icon_and_upgrading_to_direct_clears_it() {
    let mut w = World::admitted();
    assert_eq!(relayed(&w.ana), [false, false]);
    w.set_path(Path::Relayed);
    w.run(50);
    // Rows are Ana, Bia: each side sees the other's connection relayed,
    // and never its own.
    assert_eq!(relayed(&w.ana), [false, true]);
    assert_eq!(relayed(&w.bia), [true, false]);
    w.set_path(Path::Direct);
    w.run(50);
    assert_eq!(relayed(&w.ana), [false, false]);
    assert_eq!(relayed(&w.bia), [false, false]);
}

#[test]
fn a_member_that_rehomes_tells_the_owner_who_resends_the_roster() {
    let mut w = World::admitted();
    assert_eq!(
        w.ana.home_relay_of(BIA),
        Some(MemNetwork::relay_url_of(BIA))
    );
    w.net.set_home_relay(BIA, "mem://relay/elsewhere");
    w.run(200);
    assert_eq!(
        w.ana.home_relay_of(BIA).as_deref(),
        Some("mem://relay/elsewhere")
    );
    // The resent roster reached the Member too.
    assert_eq!(
        w.bia.home_relay_of(BIA).as_deref(),
        Some("mem://relay/elsewhere")
    );
}

#[test]
fn the_room_owner_rehoming_updates_its_roster_entry() {
    let mut w = World::admitted();
    w.net.set_home_relay(ANA, "mem://relay/elsewhere");
    w.run(200);
    assert_eq!(
        w.bia.home_relay_of(ANA).as_deref(),
        Some("mem://relay/elsewhere")
    );
}

#[test]
fn an_unreachable_own_relay_is_in_the_snapshot_until_it_comes_back() {
    let mut w = world();
    assert!(!w.ana.snapshot().relay_unreachable);
    w.net.set_relay_unreachable(ANA, true);
    w.run(10);
    assert!(w.ana.snapshot().relay_unreachable);
    w.net.set_relay_unreachable(ANA, false);
    assert!(!w.ana.snapshot().relay_unreachable);
}

#[test]
fn a_join_that_cannot_dial_fails_after_15_seconds_as_cant_reach_this_room() {
    let mut w = world();
    let now = w.now();
    w.ana.handle(now, Intent::CreateRoom { name: "Ana".into() });
    let invite = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    // The dial takes a minute to land: as with a dead Invite Relay and no
    // address lookup answer.
    w.net.set_link(
        ANA,
        BIA,
        LinkConfig {
            delay: Duration::from_secs(60),
            ..LinkConfig::default()
        },
    );
    w.bia.handle(
        now,
        Intent::Join {
            invite,
            name: "Bia".into(),
        },
    );
    w.run(14_000);
    assert!(matches!(w.bia.snapshot().phase, Phase::Joining(_)));
    w.run(1_100);
    assert_eq!(
        w.bia.snapshot().phase,
        Phase::JoinEnded(JoinOutcome::Unreachable)
    );
}
