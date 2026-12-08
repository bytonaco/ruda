//! Source picking: the dialog's Source tab, Change Source on the bottom bar
//! and each Sharer's Source in the Members sidebar.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use ruda::share_dialog::{ShareDialog, Tab};
use ruda::state::{Intent, Phase, RoomStore, RoomView, Snapshot, SourceView};
use ruda::ui::RudaApp;
use ruda_media::{ShareSettings, Source, SourceKind};
use ruda_proto::{EndpointId, ShareId, SourceKind as WireKind};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);

fn window() -> Source {
    Source {
        kind: SourceKind::Window,
        id: 9,
        name: "Docs".into(),
        app: Some("Editor".into()),
        size: (1280, 720),
    }
}

#[test]
fn a_picked_source_goes_first_and_the_share_goes_on() {
    let mut d = ShareDialog::new(ShareSettings::default(), false, 1);
    assert_eq!(d.intents(), [d.confirm()]);
    assert_eq!(d.source(), None, "the main display is the default");
    d.pick_source(window());
    assert_eq!(
        d.intents(),
        [
            Intent::PickSource(window()),
            Intent::StartShare(ShareSettings::default())
        ]
    );
    let view = d.source().unwrap();
    assert_eq!((view.kind, view.name.as_str()), (WireKind::Window, "Docs"));

    // While sharing, Apply carries the new Source, not a new Share.
    let live = ShareDialog::new(ShareSettings::default(), true, 1);
    let mut live = live;
    live.pick_source(window());
    assert_eq!(
        live.intents(),
        [
            Intent::PickSource(window()),
            Intent::ApplyShare(ShareSettings::default())
        ]
    );
}

#[test]
fn the_live_source_shows_until_another_is_picked() {
    let mut d = ShareDialog::new(ShareSettings::default(), true, 1);
    let live = SourceView {
        kind: WireKind::Display,
        name: "Display 1".into(),
    };
    d.set_current(Some(live.clone()));
    assert_eq!(d.source(), Some(live));
    assert_eq!(d.intents().len(), 1, "nothing picked, nothing to change");
    d.pick_source(window());
    assert_eq!(d.source().unwrap().name, "Docs");
}

struct Harness<'a> {
    app: Entity<RudaApp>,
    intents: UnboundedReceiver<Intent>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext, sharing: bool) -> Harness<'_> {
    let (tx, intents) = unbounded_channel();
    let store = cx.new(|_| {
        let mut store = RoomStore::new(Duration::default, tx);
        store.set_snapshot(Snapshot {
            phase: Phase::Room(RoomView {
                owner: true,
                members: vec!["Ana".into(), "Bia".into()],
                member_ids: vec![ANA, BIA],
                local: Some(ANA),
                invite: "ruda://join/abc".into(),
                sharing,
                share_settings: sharing.then(ShareSettings::default),
                share_started: sharing.then_some(Duration::ZERO),
                share_source: sharing.then(|| SourceView {
                    kind: WireKind::Window,
                    name: "Docs".into(),
                }),
                shares: vec![ruda::state::ShareView {
                    share_id: ShareId(7),
                    sharer: BIA,
                    name: "Bia".into(),
                    watching: false,
                    stall: ruda_media::Tile::Live,
                    delivery: ruda_proto::Delivery::Full,
                    codec: ruda_proto::Codec::H264,
                    unsupported: false,
                    failed: false,
                }],
                sources: vec![(
                    BIA,
                    SourceView {
                        kind: WireKind::Display,
                        name: "Display 2".into(),
                    },
                )],
                ..Default::default()
            }),
            ..Default::default()
        });
        store
    });
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), None, cx));
    Harness { app, intents, cx }
}

impl Harness<'_> {
    fn click(&mut self, selector: &'static str) {
        self.cx.run_until_parked();
        let bounds = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("no element {selector}"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).is_some()
    }

    fn sent(&mut self) -> Vec<Intent> {
        std::iter::from_fn(|| self.intents.try_recv().ok()).collect()
    }
}

#[gpui::test]
fn the_sidebar_shows_each_sharers_source(cx: &mut TestAppContext) {
    let mut h = open(cx, true);
    let chips = h.app.read_with(h.cx, |app, cx| app.member_sources(cx));
    assert_eq!(chips.len(), 2);
    assert!(chips[0].as_deref().unwrap().contains("Docs"), "{chips:?}");
    assert!(chips[1].as_deref().unwrap().contains("Display 2"));
    assert!(h.has("member-source-0") && h.has("member-source-1"));
}

#[gpui::test]
fn an_idle_member_has_no_source_chip(cx: &mut TestAppContext) {
    let mut h = open(cx, false);
    assert!(!h.has("member-source-0"));
    assert!(h.has("member-source-1"));
}

#[gpui::test]
fn the_source_tab_shows_the_current_source(cx: &mut TestAppContext) {
    let mut h = open(cx, false);
    h.click("share-screen");
    h.click("share-tab-source");
    assert!(h.has("source-current"));
    h.app.update(h.cx, |app, cx| app.pick_source(window(), cx));
    assert_eq!(
        h.app.read_with(h.cx, |app, _| app.picked_source().cloned()),
        Some(window())
    );
    h.click("share-confirm");
    assert_eq!(
        h.sent(),
        [
            Intent::PickSource(window()),
            Intent::StartShare(ShareSettings::default())
        ]
    );
}

#[gpui::test]
fn while_sharing_the_bar_offers_change_source(cx: &mut TestAppContext) {
    let mut h = open(cx, true);
    assert!(h.has("change-source"));
}

#[gpui::test]
fn without_a_share_the_bar_has_no_change_source(cx: &mut TestAppContext) {
    let mut h = open(cx, false);
    assert!(!h.has("change-source"));
}

#[test]
fn tab_order_is_unchanged() {
    assert_eq!(Tab::ALL[0], Tab::Source);
}
