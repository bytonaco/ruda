//! Relays in the UI (#61): the relayed icon, the unreachable-Relay banner,
//! the own-Relay link on weak tiles, the join warning and the Advanced
//! settings, over a fake Room-state entity.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use ruda::network::{Connection, parse_relays};
use ruda::state::{Phase, RoomStore, RoomView, ShareView, Snapshot};
use ruda::ui::{RudaApp, SettingsView};
use ruda_media::Tile as MediaTile;
use ruda_proto::{Delivery, EndpointId, ShareId};
use std::time::Duration;
use tokio::sync::mpsc::unbounded_channel;

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);

fn room(delivery: Delivery, relayed: Vec<bool>) -> RoomView {
    RoomView {
        owner: false,
        members: vec!["Ana".into(), "Bia".into()],
        member_ids: vec![ANA, BIA],
        local: Some(BIA),
        invite: "ruda://join/abc".into(),
        relayed,
        shares: vec![ShareView {
            share_id: ShareId(7),
            sharer: ANA,
            name: "Ana".into(),
            watching: true,
            stall: MediaTile::Live,
            delivery,
            failed: false,
            codec: ruda_proto::Codec::H264,
            unsupported: false,
        }],
        ..Default::default()
    }
}

fn open(
    cx: &mut TestAppContext,
    snapshot: Snapshot,
    profile_path: Option<std::path::PathBuf>,
) -> (Entity<RudaApp>, &mut VisualTestContext) {
    let (tx, _rx) = unbounded_channel();
    let store = cx.new(|_| {
        let mut store = RoomStore::new(|| Duration::ZERO, tx);
        store.set_snapshot(snapshot);
        store
    });
    cx.add_window_view(|_, cx| RudaApp::new(store, Some("Bia".into()), profile_path, cx))
}

fn in_room(view: RoomView) -> Snapshot {
    Snapshot {
        phase: Phase::Room(view),
        ..Default::default()
    }
}

#[gpui::test]
fn a_relayed_member_has_a_tooltip_saying_slower_and_ip_hidden(cx: &mut TestAppContext) {
    let (app, cx) = open(cx, in_room(room(Delivery::Full, vec![true, false])), None);
    let tips = app.read_with(cx, |app, cx| app.member_relay_tips(cx));
    assert_eq!(tips.len(), 2);
    let tip = tips[0].clone().expect("Ana is relayed");
    assert!(tip.contains("slower"), "{tip}");
    assert!(tip.contains("IP address"), "{tip}");
    assert_eq!(tips[1], None);
}

#[gpui::test]
fn no_member_is_marked_while_every_connection_is_direct(cx: &mut TestAppContext) {
    let (app, cx) = open(cx, in_room(room(Delivery::Full, vec![false, false])), None);
    let tips = app.read_with(cx, |app, cx| app.member_relay_tips(cx));
    assert_eq!(tips, [None, None]);
    // A snapshot without the flags, e.g. before the first poll, marks nobody.
    let (app, cx) = open(cx, in_room(room(Delivery::Full, vec![])), None);
    let tips = app.read_with(cx, |app, cx| app.member_relay_tips(cx));
    assert_eq!(tips, [None, None]);
}

#[gpui::test]
fn the_relayed_icon_is_drawn_on_the_members_row(cx: &mut TestAppContext) {
    let (_app, cx) = open(cx, in_room(room(Delivery::Full, vec![true, false])), None);
    cx.run_until_parked();
    assert!(cx.debug_bounds("relayed-0").is_some());
    assert!(cx.debug_bounds("relayed-1").is_none());
}

#[gpui::test]
fn an_unreachable_own_relay_shows_the_banner_with_settings(cx: &mut TestAppContext) {
    let snapshot = Snapshot {
        relay_unreachable: true,
        ..Default::default()
    };
    let (app, cx) = open(cx, snapshot, None);
    assert_eq!(
        app.read_with(cx, |app, cx| app.relay_banner(cx)).as_deref(),
        Some("Your relay is unreachable · Settings")
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("relay-banner").is_some());
    // The same banner shows in a Room.
    let snapshot = Snapshot {
        relay_unreachable: true,
        ..in_room(room(Delivery::Full, vec![false, false]))
    };
    let (app, cx) = open(cx, snapshot, None);
    assert!(app.read_with(cx, |app, cx| app.relay_banner(cx)).is_some());
    let (app, _) = open(cx, Snapshot::default(), None);
    assert_eq!(app.read_with(cx, |app, cx| app.relay_banner(cx)), None);
}

#[gpui::test]
fn weak_and_paused_tiles_link_to_the_own_relay_setting_only_when_relayed(cx: &mut TestAppContext) {
    for delivery in [Delivery::Weak, Delivery::VeryWeak, Delivery::Paused] {
        let (app, cx) = open(cx, in_room(room(delivery, vec![true, false])), None);
        let hint = app.read_with(cx, |app, cx| app.tile_relay_hint(0, cx));
        let hint = hint.unwrap_or_else(|| panic!("{delivery:?} has no hint"));
        assert!(hint.contains("Settings"), "{hint}");
        // Direct path: no hint, whatever the delivery.
        let (app, cx) = open(cx, in_room(room(delivery, vec![false, false])), None);
        assert_eq!(
            app.read_with(cx, |app, cx| app.tile_relay_hint(0, cx)),
            None
        );
    }
    // A healthy relayed tile needs no nudge.
    let (app, cx) = open(cx, in_room(room(Delivery::Full, vec![true, false])), None);
    assert_eq!(
        app.read_with(cx, |app, cx| app.tile_relay_hint(0, cx)),
        None
    );
}

#[gpui::test]
fn the_join_screen_warns_that_members_see_each_others_ip_addresses(cx: &mut TestAppContext) {
    let (_app, cx) = open(cx, Snapshot::default(), None);
    cx.run_until_parked();
    assert!(cx.debug_bounds("join-ip-warning").is_some());
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("ruda-relays-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[gpui::test]
fn own_relays_are_saved_from_advanced_settings_and_replace_the_defaults(cx: &mut TestAppContext) {
    let path = dir("save").join("profile-name");
    let (app, cx) = open(cx, Snapshot::default(), Some(path.clone()));
    assert_eq!(
        app.read_with(cx, |a, _| a.connection().clone()),
        Connection::default()
    );
    let saved = app.update(cx, |a, cx| {
        a.set_connection("https://r1.example https://r2.example", true, cx)
    });
    assert_eq!(saved, Ok(()));
    let want = Connection {
        relays: parse_relays("https://r1.example https://r2.example").unwrap(),
        portmapper: true,
    };
    assert_eq!(Connection::load(&path), want);
    // A bad URL is refused and nothing changes.
    let bad = app.update(cx, |a, cx| {
        a.set_connection("https://ok.example nope", false, cx)
    });
    assert!(bad.is_err());
    assert_eq!(Connection::load(&path), want);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[gpui::test]
fn the_portmapper_toggle_is_in_advanced_settings(cx: &mut TestAppContext) {
    let path = dir("pm").join("profile-name");
    let (app, cx) = open(cx, Snapshot::default(), Some(path.clone()));
    let a = app.clone();
    let (_settings, cx) = cx.add_window_view(|_, cx| SettingsView::new(a, "Bia".into(), None, cx));
    cx.run_until_parked();
    let bounds = cx.debug_bounds("toggle-portmapper").expect("toggle");
    cx.simulate_click(bounds.center(), Modifiers::none());
    assert!(!app.read_with(cx, |a, _| a.connection().portmapper));
    assert!(!Connection::load(&path).portmapper);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
