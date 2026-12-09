//! Capture permission taken away and system sleep, through the Room driver
//! over the in-memory transport with scripted fake media.

use ruda::session::RoomDriver;
use ruda::state::{Intent, Phase, RoomView, ShareProblem};
use ruda_media::{FakeFaults, MediaEngine, ScriptedBackend};
use ruda_proto::{EndpointId, Invite};
use ruda_transport::mem::{MemEndpoint, MemNetwork};
use std::time::Duration;

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);
const SECOND: Duration = Duration::from_secs(1);

struct World {
    net: MemNetwork,
    ana: RoomDriver<MemEndpoint, ScriptedBackend>,
    bia: RoomDriver<MemEndpoint, ScriptedBackend>,
    /// Ana's fake capture and codecs.
    faults: FakeFaults,
}

fn entropy(seed: u8) -> Box<dyn FnMut() -> [u8; 16] + Send> {
    let mut n = seed;
    Box::new(move || {
        n = n.wrapping_add(1);
        [n; 16]
    })
}

/// Ana's Room with Bia admitted.
fn room() -> World {
    let net = MemNetwork::new(1);
    let faults = FakeFaults::new();
    let ana = RoomDriver::with_media(
        net.endpoint(ANA),
        entropy(0),
        MediaEngine::new(ScriptedBackend::new(faults.clone())),
    );
    let bia = RoomDriver::with_media(
        net.endpoint(BIA),
        entropy(100),
        MediaEngine::new(ScriptedBackend::new(FakeFaults::new())),
    );
    let mut w = World {
        net,
        ana,
        bia,
        faults,
    };
    w.ana
        .handle(w.now(), Intent::CreateRoom { name: "Ana".into() });
    let invite = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    let name = "Bia".into();
    w.bia.handle(w.now(), Intent::Join { invite, name });
    w.run(100);
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(100);
    w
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

    /// Ana shares and Bia watches.
    fn watching(&mut self) {
        self.ana.handle(self.now(), Intent::ShareScreen);
        self.run(100);
        let share_id = view(&self.bia).shares[0].share_id;
        self.bia.handle(self.now(), Intent::Watch(share_id));
        self.run(800);
        assert!(view(&self.bia).shares[0].watching);
    }
}

fn view<T: ruda_transport::Transport>(s: &RoomDriver<T, ScriptedBackend>) -> RoomView {
    match s.snapshot().phase {
        Phase::Room(room) => room,
        other => panic!("not in a Room: {other:?}"),
    }
}

fn in_room<T: ruda_transport::Transport>(s: &RoomDriver<T, ScriptedBackend>) -> bool {
    matches!(s.snapshot().phase, Phase::Room(_))
}

#[test]
fn revoked_capture_stops_the_share_says_why_and_viewers_see_share_ended() {
    let mut w = room();
    w.watching();
    assert!(!view(&w.bia).share_ended);

    w.faults.revoke_capture();
    w.run(200);
    let ana = view(&w.ana);
    assert!(!ana.sharing);
    assert_eq!(ana.share_error, Some(ShareProblem::CaptureRevoked));
    let bia = view(&w.bia);
    assert!(bia.shares.is_empty());
    assert!(bia.share_ended, "Viewers see Share ended");
    assert_eq!(bia.share_error, None, "only the Sharer hears why");

    w.bia.handle(w.now(), Intent::DismissShareEnded);
    assert!(!view(&w.bia).share_ended);
}

#[test]
fn a_member_not_watching_sees_no_share_ended() {
    let mut w = room();
    w.ana.handle(w.now(), Intent::ShareScreen);
    w.run(100);
    w.ana.handle(w.now(), Intent::StopSharing);
    w.run(100);
    assert!(!view(&w.bia).share_ended);
}

#[test]
fn sleep_stops_the_share_for_viewers_and_it_stays_stopped_after_wake() {
    let mut w = room();
    w.watching();

    w.bia.handle(w.now(), Intent::SystemSleep);
    w.ana.handle(w.now(), Intent::SystemSleep);
    assert!(!view(&w.ana).sharing);
    w.run(100);
    w.ana
        .handle(w.now(), Intent::SystemWake { asleep: 5 * SECOND });
    w.bia
        .handle(w.now(), Intent::SystemWake { asleep: 5 * SECOND });
    w.run(3000);
    assert!(!view(&w.ana).sharing, "no restart on wake");
    assert!(view(&w.bia).shares.is_empty());
    assert!(view(&w.bia).share_ended);
}

#[test]
fn sleep_drops_links_into_grace_and_they_come_back_after_wake() {
    let mut w = room();
    w.bia.handle(w.now(), Intent::SystemSleep);
    assert!(w.bia.linked().is_empty(), "links dropped on sleep");
    w.run(100);
    assert!(in_room(&w.bia) && in_room(&w.ana), "within grace");
    // The Room Owner reads the `InternalError` close as a lost link, not a
    // leave: the Member stays on the roster through grace.
    assert_eq!(view(&w.ana).member_ids, [ANA, BIA]);
    w.bia.handle(
        w.now(),
        Intent::SystemWake {
            asleep: 10 * SECOND,
        },
    );
    w.run(5000);
    assert_eq!(w.bia.linked(), [ANA]);
    assert_eq!(w.ana.linked(), [BIA]);
    assert_eq!(view(&w.ana).member_ids, [ANA, BIA]);
}

#[test]
fn an_owner_asleep_past_grace_ends_the_room_on_wake() {
    let mut w = room();
    w.ana.handle(w.now(), Intent::SystemSleep);
    w.run(100);
    w.ana.handle(
        w.now(),
        Intent::SystemWake {
            asleep: 31 * SECOND,
        },
    );
    assert!(!in_room(&w.ana), "the Room ended");
}

#[test]
fn an_owner_asleep_within_grace_keeps_the_room() {
    let mut w = room();
    w.ana.handle(w.now(), Intent::SystemSleep);
    w.run(100);
    w.ana.handle(
        w.now(),
        Intent::SystemWake {
            asleep: 20 * SECOND,
        },
    );
    w.run(5000);
    assert!(in_room(&w.ana));
    assert_eq!(w.ana.linked(), [BIA]);
}
