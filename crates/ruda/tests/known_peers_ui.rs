//! Known Peers in the window: the Home list, the admission card's badge
//! and Fingerprint, and the joiner's own Fingerprint.

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use ruda::fingerprint;
use ruda::state::{
    Intent, JoinRequest, Joining, KnownPeerView, Phase, RoomStore, RoomView, Snapshot,
};
use ruda::ui::{KnownPeerRow, RudaApp};
use ruda_proto::EndpointId;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);
const CAIO: EndpointId = EndpointId([3; 32]);

struct Harness<'a> {
    app: Entity<RudaApp>,
    intents: UnboundedReceiver<Intent>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext, snapshot: Snapshot) -> Harness<'_> {
    let (tx, intents) = unbounded_channel();
    let store = cx.new(|_| {
        let mut store = RoomStore::new(|| Duration::from_secs(10), tx);
        store.set_snapshot(snapshot);
        store
    });
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), None, cx));
    Harness { app, intents, cx }
}

fn view(id: EndpointId, name: &str, nickname: Option<&str>, last_seen: u64) -> KnownPeerView {
    KnownPeerView {
        id,
        name: name.into(),
        nickname: nickname.map(Into::into),
        last_seen,
    }
}

fn knocking(name: &str, known: Vec<KnownPeerView>) -> Snapshot {
    Snapshot {
        phase: Phase::Room(RoomView {
            owner: true,
            members: vec!["Ana".into()],
            member_ids: vec![ANA],
            invite: "ruda://join/abc".into(),
            requests: vec![JoinRequest {
                peer: BIA,
                name: name.into(),
                deadline: Duration::from_secs(100),
            }],
            ..Default::default()
        }),
        known,
        local: Some(ANA),
        ..Default::default()
    }
}

#[gpui::test]
fn a_stranger_is_first_time_with_a_fingerprint(cx: &mut TestAppContext) {
    let h = open(cx, knocking("Bia", vec![]));
    let cards = h.app.read_with(h.cx, |app, cx| app.admission_cards(cx));
    let card = &cards[0];
    assert!(!card.known);
    assert_eq!(card.was, None);
    assert_eq!(card.nickname, None);
    assert_eq!(card.name, "Bia");
    assert_eq!(card.fingerprint.glyphs, fingerprint::glyphs(&BIA));
    assert_eq!(card.fingerprint.names, fingerprint::names("en", &BIA));
    assert_eq!(card.badge, "First-time");
}

#[gpui::test]
fn a_known_peer_shows_the_badge_and_its_nickname(cx: &mut TestAppContext) {
    let h = open(
        cx,
        knocking("Bia", vec![view(BIA, "Bia", Some("Bibi"), 20_000)]),
    );
    let cards = h.app.read_with(h.cx, |app, cx| app.admission_cards(cx));
    let card = &cards[0];
    assert!(card.known);
    assert_eq!(card.was, None);
    assert_eq!(card.name, "Bibi (Bia)");
    assert_eq!(card.badge, "Known Peer: Bibi");
}

#[gpui::test]
fn a_known_peer_without_a_nickname_is_just_known(cx: &mut TestAppContext) {
    let h = open(cx, knocking("Bia", vec![view(BIA, "Bia", None, 20_000)]));
    let cards = h.app.read_with(h.cx, |app, cx| app.admission_cards(cx));
    assert_eq!(cards[0].badge, "Known Peer");
    assert_eq!(cards[0].name, "Bia");
}

#[gpui::test]
fn a_changed_name_shows_what_it_was(cx: &mut TestAppContext) {
    let h = open(
        cx,
        knocking("Beatriz", vec![view(BIA, "Bia", None, 20_000)]),
    );
    let cards = h.app.read_with(h.cx, |app, cx| app.admission_cards(cx));
    assert_eq!(cards[0].name, "Beatriz");
    assert_eq!(cards[0].was.as_deref(), Some("was: Bia"));
}

#[gpui::test]
fn the_joiner_sees_its_own_fingerprint_while_waiting(cx: &mut TestAppContext) {
    let h = open(
        cx,
        Snapshot {
            phase: Phase::Joining(Joining { deadline: None }),
            local: Some(CAIO),
            ..Default::default()
        },
    );
    let own = h
        .app
        .read_with(h.cx, |app, cx| app.own_fingerprint(cx))
        .unwrap();
    assert_eq!(own.glyphs, fingerprint::glyphs(&CAIO));
    assert_eq!(own.names, fingerprint::names("en", &CAIO));
}

#[gpui::test]
fn home_lists_known_peers_newest_first_with_their_nicknames(cx: &mut TestAppContext) {
    let h = open(
        cx,
        Snapshot {
            known: vec![
                view(BIA, "Bia", Some("Bibi"), 19_723),
                view(CAIO, "Caio", None, 20_508),
            ],
            ..Default::default()
        },
    );
    let rows = h.app.read_with(h.cx, |app, cx| app.known_peers(cx));
    assert_eq!(
        rows,
        [
            KnownPeerRow {
                peer: CAIO,
                name: "Caio".into(),
                last_seen: "2026-02-24".into(),
            },
            KnownPeerRow {
                peer: BIA,
                name: "Bibi (Bia)".into(),
                last_seen: "2024-01-01".into(),
            },
        ]
    );
}

#[gpui::test]
fn rename_and_forget_send_intents(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        Snapshot {
            known: vec![view(BIA, "Bia", None, 20_000)],
            ..Default::default()
        },
    );
    h.app
        .update(h.cx, |app, cx| app.set_nickname(BIA, "Bibi".into(), cx));
    h.app.update(h.cx, |app, cx| app.forget(BIA, cx));
    let mut sent = Vec::new();
    while let Ok(i) = h.intents.try_recv() {
        sent.push(i);
    }
    assert_eq!(
        sent,
        [
            Intent::SetNickname {
                peer: BIA,
                nickname: "Bibi".into()
            },
            Intent::Forget(BIA)
        ]
    );
}
