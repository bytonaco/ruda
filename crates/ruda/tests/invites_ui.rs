//! In-app Invites in the window: the sidebar's "Invite Known Peer" list and
//! the card that offers the recipient a Join.

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use ruda::state::{
    Intent, InviteOfferView, InviteState, KnownPeerView, Phase, RoomStore, RoomView, Snapshot,
};
use ruda::ui::{InviteRow, OfferCard, RudaApp};
use ruda_proto::{EndpointId, Invite, InviteToken, RoomId};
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

fn known(id: EndpointId, name: &str, nickname: Option<&str>) -> KnownPeerView {
    KnownPeerView {
        id,
        name: name.into(),
        nickname: nickname.map(Into::into),
        last_seen: 20_000,
    }
}

fn invite() -> Invite {
    Invite {
        owner: BIA,
        relay_url: "https://r.example".into(),
        room_id: RoomId([5; 16]),
        token: InviteToken([6; 16]),
    }
}

fn offer() -> InviteOfferView {
    InviteOfferView {
        from: BIA,
        name: "Bibi (Bia)".into(),
        invite: invite(),
    }
}

fn owner_room(invites: Vec<(EndpointId, InviteState)>) -> Snapshot {
    Snapshot {
        phase: Phase::Room(RoomView {
            owner: true,
            members: vec!["Ana".into(), "Caio".into()],
            member_ids: vec![ANA, CAIO],
            invite: "ruda://join/abc".into(),
            invites,
            ..Default::default()
        }),
        known: vec![known(BIA, "Bia", Some("Bibi")), known(CAIO, "Caio", None)],
        local: Some(ANA),
        ..Default::default()
    }
}

fn sent(h: &mut Harness<'_>) -> Vec<Intent> {
    let mut out = Vec::new();
    while let Ok(i) = h.intents.try_recv() {
        out.push(i);
    }
    out
}

#[gpui::test]
fn the_sidebar_lists_known_peers_not_already_in_the_room(cx: &mut TestAppContext) {
    let h = open(cx, owner_room(vec![]));
    let rows = h.app.read_with(h.cx, |app, cx| app.invitable_peers(cx));
    assert_eq!(
        rows,
        [InviteRow {
            peer: BIA,
            name: "Bibi (Bia)".into(),
            status: None,
        }]
    );
}

#[gpui::test]
fn a_member_cannot_invite(cx: &mut TestAppContext) {
    let mut snap = owner_room(vec![]);
    if let Phase::Room(room) = &mut snap.phase {
        room.owner = false;
    }
    let h = open(cx, snap);
    let rows = h.app.read_with(h.cx, |app, cx| app.invitable_peers(cx));
    assert!(rows.is_empty());
}

#[gpui::test]
fn invite_rows_show_how_each_offer_went(cx: &mut TestAppContext) {
    for (state, text) in [
        (InviteState::Sending, "Inviting…"),
        (InviteState::Sent, "Invited"),
        (
            InviteState::Failed,
            "Couldn't reach them. They may be offline.",
        ),
    ] {
        let h = open(cx, owner_room(vec![(BIA, state)]));
        let rows = h.app.read_with(h.cx, |app, cx| app.invitable_peers(cx));
        assert_eq!(rows[0].status.as_deref(), Some(text));
    }
}

#[gpui::test]
fn inviting_sends_the_intent(cx: &mut TestAppContext) {
    let mut h = open(cx, owner_room(vec![]));
    h.app.update(h.cx, |app, cx| app.invite_known_peer(BIA, cx));
    assert_eq!(sent(&mut h), [Intent::InviteKnownPeer(BIA)]);
}

#[gpui::test]
fn an_offer_names_who_invited_and_joins_from_home(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        Snapshot {
            offers: vec![offer()],
            ..Default::default()
        },
    );
    let cards = h.app.read_with(h.cx, |app, cx| app.invite_offers(cx));
    assert_eq!(
        cards,
        [OfferCard {
            from: BIA,
            title: "Bibi (Bia) invited you to a Room".into(),
            confirm_leave: false,
        }]
    );
    h.app.update(h.cx, |app, cx| app.join_offer(BIA, cx));
    assert_eq!(
        sent(&mut h),
        [Intent::Join {
            invite: invite(),
            name: "Ana".into()
        }]
    );
}

#[gpui::test]
fn joining_from_inside_a_room_asks_to_leave_first(cx: &mut TestAppContext) {
    let mut snap = owner_room(vec![]);
    snap.offers = vec![offer()];
    let mut h = open(cx, snap);
    h.app.update(h.cx, |app, cx| app.join_offer(BIA, cx));
    assert_eq!(sent(&mut h), [], "nothing happens on the first click");
    let cards = h.app.read_with(h.cx, |app, cx| app.invite_offers(cx));
    assert!(cards[0].confirm_leave);
    h.app.update(h.cx, |app, cx| app.join_offer(BIA, cx));
    assert_eq!(
        sent(&mut h),
        [Intent::Join {
            invite: invite(),
            name: "Ana".into()
        }]
    );
}

#[gpui::test]
fn dismissing_sends_the_intent(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        Snapshot {
            offers: vec![offer()],
            ..Default::default()
        },
    );
    h.app.update(h.cx, |app, cx| app.dismiss_offer(BIA, cx));
    assert_eq!(sent(&mut h), [Intent::DismissInvite(BIA)]);
}
