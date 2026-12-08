//! View-model tests of Viewer layouts: grid, fullscreen and pop-out.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use ruda::state::{Intent, Phase, RoomStore, RoomView, ShareView, Snapshot};
use ruda::ui::{RudaApp, grid_rows};
use ruda_proto::{EndpointId, ShareId};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const ANA: EndpointId = EndpointId([1; 32]);

fn sharer(n: u8) -> EndpointId {
    EndpointId([10 + n; 32])
}

fn share(n: u8, watching: bool) -> ShareView {
    ShareView {
        share_id: ShareId(n as u64),
        sharer: sharer(n),
        name: format!("S{n}"),
        watching,
        stall: ruda_media::Tile::Live,
        delivery: ruda_proto::Delivery::Full,
        codec: ruda_proto::Codec::H264,
        unsupported: false,
        failed: false,
    }
}

fn view(shares: Vec<ShareView>) -> RoomView {
    RoomView {
        owner: true,
        members: vec!["Ana".into()],
        member_ids: vec![ANA],
        local: Some(ANA),
        invite: "ruda://join/abc".into(),
        shares,
        ..Default::default()
    }
}

struct Harness<'a> {
    app: Entity<RudaApp>,
    store: Entity<RoomStore>,
    intents: UnboundedReceiver<Intent>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext, room: RoomView) -> Harness<'_> {
    let (tx, intents) = unbounded_channel();
    let store = cx.new(|_| {
        let mut store = RoomStore::new(|| Duration::ZERO, tx);
        store.set_snapshot(Snapshot {
            phase: Phase::Room(room),
            ..Default::default()
        });
        store
    });
    let s = store.clone();
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(s, Some("Ana".into()), None, cx));
    Harness {
        app,
        store,
        intents,
        cx,
    }
}

impl Harness<'_> {
    fn sent(&mut self) -> Vec<Intent> {
        std::iter::from_fn(|| self.intents.try_recv().ok()).collect()
    }
    fn grid(&mut self) -> Vec<u64> {
        self.app.read_with(self.cx, |a, cx| {
            a.tiles(cx).iter().map(|t| t.share_id.0).collect()
        })
    }
    fn fullscreen(&mut self) -> Option<u64> {
        self.app
            .read_with(self.cx, |a, _| a.fullscreen().map(|s| s.0))
    }
    fn popped(&mut self) -> Vec<u64> {
        self.app
            .read_with(self.cx, |a, _| a.popped_out().iter().map(|s| s.0).collect())
    }
    fn set_room(&mut self, room: RoomView) {
        self.store.update(self.cx, |s, cx| {
            s.set_snapshot(Snapshot {
                phase: Phase::Room(room),
                ..Default::default()
            });
            cx.notify();
        });
        self.cx.run_until_parked();
    }
    fn click(&mut self, selector: &'static str) {
        self.cx.run_until_parked();
        let bounds = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("no element {selector}"));
        self.cx
            .simulate_mouse_move(bounds.center(), None, Modifiers::none());
        self.cx.simulate_click(bounds.center(), Modifiers::none());
    }
}

#[test]
fn grid_rows_fill_a_near_square() {
    assert_eq!(grid_rows(0), Vec::<usize>::new());
    assert_eq!(grid_rows(1), [1]);
    assert_eq!(grid_rows(2), [2]);
    assert_eq!(grid_rows(3), [2, 1]);
    assert_eq!(grid_rows(4), [2, 2]);
    assert_eq!(grid_rows(5), [3, 2]);
    assert_eq!(grid_rows(7), [3, 3, 1]);
}

#[gpui::test]
fn seven_watched_shares_are_seven_tiles(cx: &mut TestAppContext) {
    let mut h = open(cx, view((1..=7).map(|n| share(n, true)).collect()));
    assert_eq!(h.grid(), [1, 2, 3, 4, 5, 6, 7]);
}

#[gpui::test]
fn fullscreen_focuses_one_share_and_exit_returns(cx: &mut TestAppContext) {
    let mut h = open(cx, view(vec![share(1, true), share(2, true)]));
    h.click("fullscreen-1");
    assert_eq!(h.fullscreen(), Some(2));
    // Fullscreen is not a subscription change.
    assert!(h.sent().is_empty());
    h.click("exit-fullscreen");
    assert_eq!(h.fullscreen(), None);
    assert_eq!(h.grid(), [1, 2]);
    assert!(h.sent().is_empty());
}

#[gpui::test]
fn stop_watching_from_a_tile_unsubscribes(cx: &mut TestAppContext) {
    let mut h = open(cx, view(vec![share(1, true)]));
    h.click("stop-watching-0");
    assert_eq!(h.sent(), [Intent::Unwatch(ShareId(1))]);
}

#[gpui::test]
fn stop_watching_in_fullscreen_unsubscribes_and_leaves_fullscreen(cx: &mut TestAppContext) {
    let mut h = open(cx, view(vec![share(1, true), share(2, true)]));
    h.app
        .update(h.cx, |a, cx| a.enter_fullscreen(ShareId(1), cx));
    h.click("stop-watching-fullscreen");
    assert_eq!(h.sent(), [Intent::Unwatch(ShareId(1))]);
    h.set_room(view(vec![share(1, false), share(2, true)]));
    assert_eq!(h.fullscreen(), None);
    assert_eq!(h.grid(), [2]);
}

#[gpui::test]
fn pop_out_leaves_the_grid_and_back_to_room_returns_it(cx: &mut TestAppContext) {
    let mut h = open(cx, view(vec![share(1, true), share(2, true)]));
    h.click("pop-out-0");
    assert_eq!(h.popped(), [1]);
    assert_eq!(h.grid(), [2]);
    assert!(h.sent().is_empty());
    h.app.update(h.cx, |a, cx| a.back_to_room(ShareId(1), cx));
    assert!(h.popped().is_empty());
    assert_eq!(h.grid(), [1, 2]);
    assert!(h.sent().is_empty());
}

#[gpui::test]
fn keep_on_top_is_per_pop_out(cx: &mut TestAppContext) {
    let mut h = open(cx, view(vec![share(1, true)]));
    h.app.update(h.cx, |a, cx| a.pop_out(ShareId(1), cx));
    assert!(!h.app.read_with(h.cx, |a, _| a.keep_on_top(ShareId(1))));
    h.app
        .update(h.cx, |a, cx| a.set_keep_on_top(ShareId(1), true, cx));
    assert!(h.app.read_with(h.cx, |a, _| a.keep_on_top(ShareId(1))));
    assert_eq!(h.popped(), [1]);
}

#[gpui::test]
fn a_share_shown_nowhere_has_its_layout_dropped(cx: &mut TestAppContext) {
    let mut h = open(cx, view(vec![share(1, true), share(2, true)]));
    h.app.update(h.cx, |a, cx| a.pop_out(ShareId(1), cx));
    h.app
        .update(h.cx, |a, cx| a.enter_fullscreen(ShareId(2), cx));
    h.set_room(view(vec![]));
    assert!(h.popped().is_empty());
    assert_eq!(h.fullscreen(), None);
    assert!(h.grid().is_empty());
}

fn reconnecting(n: u8) -> ShareView {
    ShareView {
        stall: ruda_media::Tile::Reconnecting,
        ..share(n, true)
    }
}

#[gpui::test]
fn a_stalled_share_dims_and_says_reconnecting_in_fullscreen(cx: &mut TestAppContext) {
    let h = open(cx, view(vec![reconnecting(1)]));
    h.app
        .update(h.cx, |a, cx| a.enter_fullscreen(ShareId(1), cx));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("fullscreen-note").is_some());
}

#[gpui::test]
fn a_stalled_share_says_reconnecting_in_its_pop_out(cx: &mut TestAppContext) {
    let h = open(cx, view(vec![reconnecting(1)]));
    h.app.update(h.cx, |a, cx| a.pop_out(ShareId(1), cx));
    assert_eq!(
        h.app.read_with(h.cx, |a, cx| a.share_note(ShareId(1), cx)),
        Some("Reconnecting…".to_string())
    );
}

#[gpui::test]
fn stop_watching_from_a_pop_out_unsubscribes(cx: &mut TestAppContext) {
    let mut h = open(cx, view(vec![share(1, true)]));
    h.app.update(h.cx, |a, cx| a.pop_out(ShareId(1), cx));
    h.app.update(h.cx, |a, cx| a.stop_watching(ShareId(1), cx));
    assert_eq!(h.sent(), [Intent::Unwatch(ShareId(1))]);
}
