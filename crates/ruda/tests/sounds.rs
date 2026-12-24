//! Sounds for Room and Share events: which snapshot changes make one, in
//! the pure rules, through the Room driver and from the app window. No test
//! opens an output device.

use gpui::{AppContext, Modifiers, TestAppContext};
use ruda::session::RoomDriver;
use ruda::sounds::{self, RoomSounds, Sound};
use ruda::state::{
    Intent, JoinOutcome, MemberLink, PeerDiag, Phase, RoomStore, RoomView, ShareView, Snapshot,
};
use ruda::ui::{RudaApp, SettingsView};
use ruda_media::{FakeBackend, MediaEngine, Tile};
use ruda_proto::{Codec, Delivery, EndpointId, Invite, PauseReason, ShareId, ShareStatus};
use ruda_transport::Path;
use ruda_transport::mem::{MemEndpoint, MemNetwork};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::mpsc::unbounded_channel;

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);
const CAIO: EndpointId = EndpointId([3; 32]);

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

fn snapshot(phase: Phase) -> Snapshot {
    Snapshot {
        phase,
        ..Default::default()
    }
}

/// Ana's view of a Room with `others`, all of them linked.
fn room(others: &[EndpointId]) -> Snapshot {
    let member_ids: Vec<_> = std::iter::once(ANA).chain(others.iter().copied()).collect();
    Snapshot {
        phase: Phase::Room(RoomView {
            local: Some(ANA),
            links: vec![MemberLink::Ok; member_ids.len()],
            member_ids,
            ..Default::default()
        }),
        diagnostics: others.iter().map(|id| linked(*id)).collect(),
        ..Default::default()
    }
}

fn linked(peer: EndpointId) -> PeerDiag {
    PeerDiag {
        peer,
        path: Path::Direct,
        rtt: None,
        offset_us: None,
    }
}

/// `snapshot` with its Room changed by `change`.
fn with(mut snapshot: Snapshot, change: impl FnOnce(&mut RoomView)) -> Snapshot {
    match &mut snapshot.phase {
        Phase::Room(room) => change(room),
        other => panic!("not in a Room: {other:?}"),
    }
    snapshot
}

/// A live Share, watched and playing.
fn share(sharer: EndpointId, id: u64) -> ShareView {
    ShareView {
        share_id: ShareId(id),
        sharer,
        name: String::new(),
        watching: true,
        stall: Tile::Live,
        delivery: Delivery::Full,
        codec: Codec::H264,
        unsupported: false,
        failed: false,
    }
}

/// Bia, watched, with her tile and Share as given.
fn tile(stall: Tile, status: ShareStatus) -> Snapshot {
    with(room(&[BIA]), |r| {
        r.shares = vec![ShareView {
            stall,
            ..share(BIA, 7)
        }];
        r.statuses = vec![(BIA, status)];
    })
}

/// The link to the only other Member is down.
fn lost(others: &[EndpointId]) -> Snapshot {
    let mut s = with(room(others), |r| {
        for link in r.links.iter_mut().skip(1) {
            *link = MemberLink::Reconnecting;
        }
    });
    s.diagnostics.clear();
    s
}

/// Feeds snapshots ten seconds apart; what each one plays.
fn play(snapshots: &[Snapshot]) -> Vec<Option<Sound>> {
    let mut sounds = RoomSounds::default();
    snapshots
        .iter()
        .enumerate()
        .map(|(i, s)| sounds.next(secs(10 * i as u64), s))
        .collect()
}

#[test]
fn another_member_joining_and_leaving_each_make_a_sound() {
    assert_eq!(
        play(&[room(&[BIA]), room(&[BIA, CAIO]), room(&[BIA])]),
        [None, Some(Sound::MemberJoined), Some(Sound::MemberLeft)]
    );
}

#[test]
fn entering_and_leaving_a_room_oneself_is_silent() {
    let full = with(room(&[BIA, CAIO]), |r| r.shares = vec![share(BIA, 7)]);
    assert_eq!(play(&[snapshot(Phase::Home), full.clone()]), [None, None]);
    assert_eq!(play(&[full, snapshot(Phase::Home)]), [None, None]);
}

#[test]
fn any_share_starting_and_stopping_makes_a_sound() {
    let quiet = room(&[BIA]);
    let bias = with(quiet.clone(), |r| r.shares = vec![share(BIA, 7)]);
    let own = with(quiet.clone(), |r| r.sharing = true);
    assert_eq!(
        play(&[quiet.clone(), bias, quiet.clone(), own, quiet]),
        [
            None,
            Some(Sound::ShareStarted),
            Some(Sound::ShareStopped),
            Some(Sound::ShareStarted),
            Some(Sound::ShareStopped),
        ]
    );
}

#[test]
fn changing_a_live_share_is_silent() {
    let before = with(room(&[BIA]), |r| {
        r.sharing = true;
        r.shares = vec![share(BIA, 7)];
    });
    let after = with(before.clone(), |r| {
        r.share_settings = Some(Default::default());
        r.shares[0].codec = Codec::Hevc;
        r.shares[0].watching = false;
    });
    assert_eq!(play(&[before, after]), [None, None]);
}

#[test]
fn a_share_already_live_on_entry_is_silent_once_its_sharer_is_reached() {
    // Shares are announced over each Member's own link, after the entry.
    let mut entered = room(&[BIA]);
    entered.diagnostics.clear();
    let bias = with(room(&[BIA]), |r| r.shares = vec![share(BIA, 7)]);
    let mut sounds = RoomSounds::default();
    assert_eq!(sounds.next(secs(0), &entered), None);
    // A slow link does not turn it into news.
    assert_eq!(sounds.next(secs(20), &room(&[BIA])), None);
    assert_eq!(sounds.next(secs(21), &bias), None);
    // Her next one is.
    assert_eq!(
        sounds.next(secs(22), &room(&[BIA])),
        Some(Sound::ShareStopped)
    );
    let next = with(room(&[BIA]), |r| r.shares = vec![share(BIA, 8)]);
    assert_eq!(sounds.next(secs(23), &next), Some(Sound::ShareStarted));
}

#[test]
fn a_link_that_drops_and_returns_makes_two_sounds() {
    assert_eq!(
        play(&[room(&[BIA]), lost(&[BIA]), lost(&[BIA]), room(&[BIA])]),
        [
            None,
            Some(Sound::ConnectionLost),
            None,
            Some(Sound::ConnectionBack)
        ]
    );
}

#[test]
fn a_link_that_never_worked_does_not_drop() {
    let mut entered = room(&[BIA]);
    entered.diagnostics.clear();
    assert_eq!(play(&[entered, lost(&[BIA])]), [None, None]);
}

#[test]
fn a_watched_tile_reconnecting_sounds_like_a_dropped_connection() {
    let live = tile(Tile::Live, ShareStatus::Live);
    let dim = tile(Tile::Reconnecting, ShareStatus::Live);
    assert_eq!(
        play(&[live.clone(), dim.clone(), live.clone()]),
        [
            None,
            Some(Sound::ConnectionLost),
            Some(Sound::ConnectionBack)
        ]
    );
    // Its link going down after it is the same drop.
    let both = {
        let mut s = with(dim.clone(), |r| r.links[1] = MemberLink::Reconnecting);
        s.diagnostics.clear();
        s
    };
    assert_eq!(
        play(&[live.clone(), dim.clone(), both]),
        [None, Some(Sound::ConnectionLost), None]
    );
    // Giving up on the tile is not a connection coming back.
    let unwatched = with(dim.clone(), |r| {
        r.shares[0].watching = false;
        r.shares[0].stall = Tile::Live;
    });
    assert_eq!(
        play(&[live, dim, unwatched]),
        [None, Some(Sound::ConnectionLost), None]
    );
}

#[test]
fn a_paused_share_is_not_a_dropped_connection() {
    let paused = ShareStatus::Paused(PauseReason::SourceClosed);
    assert_eq!(
        play(&[
            tile(Tile::Live, ShareStatus::Live),
            tile(Tile::Reconnecting, paused),
            // Resumed, its first frame still on the way.
            tile(Tile::Reconnecting, ShareStatus::Live),
            tile(Tile::Live, ShareStatus::Live),
        ]),
        [None; 4]
    );
}

#[test]
fn a_room_that_ends_makes_one_sound_and_a_refused_knock_none() {
    let full = with(room(&[BIA, CAIO]), |r| {
        r.sharing = true;
        r.shares = vec![share(BIA, 7)];
    });
    for outcome in [
        JoinOutcome::Disconnected,
        JoinOutcome::RoomEnded,
        JoinOutcome::Removed,
    ] {
        let ended = snapshot(Phase::JoinEnded(outcome));
        assert_eq!(
            play(&[full.clone(), ended.clone(), ended]),
            [None, Some(Sound::Disconnected), None]
        );
    }
    let declined = snapshot(Phase::JoinEnded(JoinOutcome::Declined));
    assert_eq!(play(&[snapshot(Phase::Home), declined]), [None, None]);
}

#[test]
fn the_room_being_over_is_heard_right_after_another_sound() {
    let ms = Duration::from_millis;
    let mut sounds = RoomSounds::default();
    assert_eq!(sounds.next(ms(0), &room(&[BIA])), None);
    assert_eq!(
        sounds.next(ms(5000), &room(&[BIA, CAIO])),
        Some(Sound::MemberJoined)
    );
    let ended = snapshot(Phase::JoinEnded(JoinOutcome::Disconnected));
    assert_eq!(sounds.next(ms(5100), &ended), Some(Sound::Disconnected));
}

#[test]
fn changes_that_come_together_make_one_sound() {
    // A Sharer leaving takes its Share along.
    let sharing = with(room(&[BIA, CAIO]), |r| r.shares = vec![share(BIA, 7)]);
    assert_eq!(
        play(&[sharing, room(&[CAIO])]),
        [None, Some(Sound::MemberLeft)]
    );
    // Links that drop one after the other are one event to the listener.
    let ms = Duration::from_millis;
    let mut sounds = RoomSounds::default();
    let one = {
        let mut s = with(room(&[BIA, CAIO]), |r| {
            r.links[1] = MemberLink::Reconnecting
        });
        s.diagnostics.remove(0);
        s
    };
    assert_eq!(sounds.next(ms(0), &room(&[BIA, CAIO])), None);
    assert_eq!(sounds.next(ms(5000), &one), Some(Sound::ConnectionLost));
    assert_eq!(sounds.next(ms(6000), &lost(&[BIA, CAIO])), None);
}

#[test]
fn every_sound_is_short_quiet_and_its_own() {
    let clips = Sound::ALL.map(Sound::clip);
    for (i, clip) in clips.iter().enumerate() {
        // Interleaved stereo at 48 kHz: under half a second.
        assert!(!clip.is_empty() && clip.len() % 2 == 0 && clip.len() < 48_000);
        let peak = clip.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((0.02..=0.2).contains(&peak), "{peak}");
        // No click at either end.
        assert!(clip[0].abs() < 0.001 && clip[clip.len() - 1].abs() < 0.001);
        assert!(clips[..i].iter().all(|other| other != clip));
    }
}

#[test]
fn the_choice_is_on_by_default_and_kept() {
    let dir = std::env::temp_dir().join(format!("ruda-sounds-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let profile = dir.join("profile-name");
    assert!(sounds::load(&profile));
    sounds::save(&profile, false).unwrap();
    assert!(!sounds::load(&profile));
    sounds::save(&profile, true).unwrap();
    assert!(sounds::load(&profile));
    let _ = std::fs::remove_dir_all(&dir);
}

// Through the Room driver, so the rules hold for the snapshots it really
// sends.

type Driver = RoomDriver<MemEndpoint, FakeBackend>;

/// One Peer and the sounds it heard.
struct Peer {
    driver: Driver,
    sounds: RoomSounds,
    heard: Vec<Sound>,
}

struct World {
    net: MemNetwork,
    peers: Vec<Peer>,
}

impl World {
    fn new(ids: &[EndpointId]) -> Self {
        let net = MemNetwork::new(1);
        let peers = ids
            .iter()
            .map(|id| {
                let mut n = id.0[0].wrapping_mul(50);
                let entropy = Box::new(move || {
                    n = n.wrapping_add(1);
                    [n; 16]
                });
                let media = MediaEngine::new(FakeBackend);
                Peer {
                    driver: RoomDriver::with_media(net.endpoint(*id), entropy, media),
                    sounds: RoomSounds::default(),
                    heard: Vec::new(),
                }
            })
            .collect();
        World { net, peers }
    }

    fn run(&mut self, ms: u64) {
        let end = self.net.now() + Duration::from_millis(ms);
        while self.net.now() < end {
            let t = self.net.now() + Duration::from_millis(5);
            self.net.advance_to(t);
            for p in &mut self.peers {
                p.driver.poll(t);
                p.heard.extend(p.sounds.next(t, &p.driver.snapshot()));
            }
        }
    }

    fn tell(&mut self, peer: usize, intent: Intent) {
        let now = self.net.now();
        self.peers[peer].driver.handle(now, intent);
    }

    /// Peer 0 owns the Room; `peer` knocks and is admitted.
    fn join(&mut self, peer: usize, id: EndpointId) {
        let invite = self.peers[0].driver.snapshot().invite().unwrap();
        let invite = Invite::parse(&invite).unwrap();
        let name = "Someone".into();
        self.tell(peer, Intent::Join { invite, name });
        self.run(100);
        self.tell(0, Intent::Admit(id));
        self.run(3000);
    }

    fn heard(&mut self, peer: usize) -> Vec<Sound> {
        std::mem::take(&mut self.peers[peer].heard)
    }
}

#[test]
fn a_room_s_life_as_each_member_hears_it() {
    let mut w = World::new(&[ANA, BIA, CAIO]);
    w.tell(0, Intent::CreateRoom { name: "Ana".into() });
    w.join(1, BIA);
    assert_eq!(w.heard(0), [Sound::MemberJoined]);
    assert_eq!(w.heard(1), []);

    w.tell(1, Intent::ShareScreen);
    w.run(3000);
    assert_eq!(w.heard(0), [Sound::ShareStarted]);
    assert_eq!(w.heard(1), [Sound::ShareStarted]);

    // Caio finds Bia and her Share there already.
    w.join(2, CAIO);
    assert_eq!(w.heard(0), [Sound::MemberJoined]);
    assert_eq!(w.heard(1), [Sound::MemberJoined]);
    assert_eq!(w.heard(2), []);

    w.tell(1, Intent::StopSharing);
    w.run(3000);
    for peer in 0..3 {
        assert_eq!(w.heard(peer), [Sound::ShareStopped]);
    }

    w.net.set_down(ANA, CAIO, true);
    w.run(20_000);
    assert_eq!(w.heard(0), [Sound::ConnectionLost]);
    assert_eq!(w.heard(2), [Sound::ConnectionLost]);
    w.net.set_down(ANA, CAIO, false);
    w.run(10_000);
    assert_eq!(w.heard(0), [Sound::ConnectionBack]);
    assert_eq!(w.heard(2), [Sound::ConnectionBack]);
    assert_eq!(w.heard(1), []);

    w.tell(1, Intent::Leave);
    w.run(3000);
    assert_eq!(w.heard(0), [Sound::MemberLeft]);
    assert_eq!(w.heard(1), []);
    assert_eq!(w.heard(2), [Sound::MemberLeft]);

    w.tell(0, Intent::Leave);
    w.run(3000);
    assert_eq!(w.heard(0), []);
    assert_eq!(w.heard(2), [Sound::Disconnected]);
}

// From the app window.

#[gpui::test]
fn the_window_plays_sounds_until_they_are_turned_off_in_settings(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ruda-sounds-ui-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let profile = dir.join("profile-name");
    let clock = Rc::new(Cell::new(Duration::ZERO));
    let played = Rc::new(RefCell::new(Vec::new()));
    let (tx, _rx) = unbounded_channel();
    let time = clock.clone();
    let store = cx.new(|_| RoomStore::new(move || time.get(), tx));
    let (s, p) = (store.clone(), profile.clone());
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(s, Some("Ana".into()), Some(p), cx));
    let sink = played.clone();
    app.update(cx, |a, _| {
        a.play_sounds_with(move |s| sink.borrow_mut().push(s))
    });
    let show = |cx: &mut gpui::VisualTestContext, snapshot: Snapshot| {
        clock.set(clock.get() + secs(10));
        store.update(cx, |s, cx| {
            s.set_snapshot(snapshot);
            cx.notify();
        });
        cx.run_until_parked();
    };
    show(cx, room(&[BIA]));
    show(cx, room(&[BIA, CAIO]));
    assert_eq!(played.take(), [Sound::MemberJoined]);

    let a = app.clone();
    let (_settings, cx) = cx.add_window_view(|_, cx| SettingsView::new(a, "Ana".into(), None, cx));
    cx.run_until_parked();
    let button = cx.debug_bounds("toggle-sounds").expect("the sounds switch");
    cx.simulate_click(button.center(), Modifiers::none());
    assert!(!app.read_with(cx, |a, _| a.sounds_on()));
    assert!(!sounds::load(&profile));
    show(cx, room(&[BIA]));
    assert_eq!(played.take(), []);

    // Turned back on, only what happens from then on is heard.
    cx.simulate_click(button.center(), Modifiers::none());
    assert!(sounds::load(&profile));
    show(cx, room(&[BIA]));
    assert_eq!(played.take(), []);
    show(cx, room(&[BIA, CAIO]));
    assert_eq!(played.take(), [Sound::MemberJoined]);
    let _ = std::fs::remove_dir_all(&dir);
}
