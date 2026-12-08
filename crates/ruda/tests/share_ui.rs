//! View-model tests of Sharing in the Room window: bottom bar, Watch
//! toggles, Sharer rings and stage tiles, over a fake Room-state entity.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use ruda::state::{Intent, Phase, RoomStore, RoomView, ShareProblem, ShareView, Snapshot};
use ruda::ui::{BottomBar, MemberRow, RudaApp, Tile, WatchToggle};
use ruda_media::Tile as MediaTile;
use ruda_proto::{EndpointId, ShareId};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);
const CAIO: EndpointId = EndpointId([3; 32]);
const SHARE: ShareId = ShareId(7);

struct Harness<'a> {
    app: Entity<RudaApp>,
    intents: UnboundedReceiver<Intent>,
    cx: &'a mut VisualTestContext,
}

/// Ana's view of a Room with Bia and Caio; Bia shares.
fn room(sharing: bool, watching: bool, error: Option<ShareProblem>) -> RoomView {
    RoomView {
        owner: true,
        members: vec!["Ana".into(), "Bia".into(), "Caio".into()],
        member_ids: vec![ANA, BIA, CAIO],
        local: Some(ANA),
        invite: "ruda://join/abc".into(),
        sharing,
        shares: vec![ShareView {
            share_id: SHARE,
            sharer: BIA,
            name: "Bia".into(),
            watching,
            stall: MediaTile::Live,
        }],
        share_error: error,
        share_settings: sharing.then(ruda_media::ShareSettings::default),
        share_started: sharing.then_some(Duration::ZERO),
        ..Default::default()
    }
}

fn open(cx: &mut TestAppContext, view: RoomView) -> Harness<'_> {
    let (tx, intents) = unbounded_channel();
    let store = cx.new(|_| {
        let mut store = RoomStore::new(|| Duration::ZERO, tx);
        store.set_snapshot(Snapshot {
            phase: Phase::Room(view),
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

    fn sent(&mut self) -> Vec<Intent> {
        std::iter::from_fn(|| self.intents.try_recv().ok()).collect()
    }

    fn rows(&mut self) -> Vec<MemberRow> {
        self.app.read_with(self.cx, |app, cx| app.member_rows(cx))
    }

    fn bar(&mut self) -> Option<BottomBar> {
        self.app.read_with(self.cx, |app, cx| app.bottom_bar(cx))
    }

    fn tiles(&mut self) -> Vec<Tile> {
        self.app.read_with(self.cx, |app, cx| app.tiles(cx))
    }
}

#[gpui::test]
fn share_screen_and_stop_sharing_from_the_bottom_bar(cx: &mut TestAppContext) {
    let mut h = open(cx, room(false, false, None));
    assert_eq!(
        h.bar(),
        Some(BottomBar {
            sharing: false,
            error: None,
            preset: None,
            timer: None,
        })
    );
    h.click("share-screen");
    h.click("share-confirm");
    assert_eq!(
        h.sent(),
        [Intent::StartShare(ruda_media::ShareSettings::default())]
    );

    let mut h = open(cx, room(true, false, None));
    assert!(h.bar().unwrap().sharing);
    h.click("stop-sharing");
    assert_eq!(h.sent(), [Intent::StopSharing]);
}

#[gpui::test]
fn sharers_get_a_ring_and_a_watch_toggle(cx: &mut TestAppContext) {
    let mut h = open(cx, room(true, false, None));
    let rows = h.rows();
    let toggle = |watching| {
        Some(WatchToggle {
            share_id: SHARE,
            watching,
        })
    };
    let row = |name: &str, sharing, watch| MemberRow {
        name: name.into(),
        sharing,
        watch,
    };
    assert_eq!(
        rows,
        [
            row("Ana", true, None),
            row("Bia", true, toggle(false)),
            row("Caio", false, None),
        ]
    );
    h.click("watch-1");
    assert_eq!(h.sent(), [Intent::Watch(SHARE)]);

    let mut h = open(cx, room(false, true, None));
    assert_eq!(h.rows()[1].watch, toggle(true));
    h.click("watch-1");
    assert_eq!(h.sent(), [Intent::Unwatch(SHARE)]);
}

#[gpui::test]
fn the_stage_shows_one_tile_per_watched_share(cx: &mut TestAppContext) {
    let mut h = open(cx, room(false, false, None));
    assert!(h.tiles().is_empty());
    let mut h = open(cx, room(false, true, None));
    assert_eq!(
        h.tiles(),
        [Tile {
            share_id: SHARE,
            name: "Bia".into(),
            has_frame: false,
            stall: MediaTile::Live,
        }]
    );
}

#[gpui::test]
fn no_hardware_video_says_so(cx: &mut TestAppContext) {
    let mut h = open(cx, room(false, false, Some(ShareProblem::NoHardware)));
    assert_eq!(
        h.bar().unwrap().error.as_deref(),
        Some("hardware video not available")
    );
}

#[gpui::test]
fn a_share_failure_links_to_copy_diagnostics(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        room(
            false,
            false,
            Some(ShareProblem::Failed("encoder died".into())),
        ),
    );
    h.click("copy-diagnostics");
    let copied = h.cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(copied.contains("Rud"), "{copied}");
    assert!(copied.contains("Share error: encoder died"), "{copied}");
    // Without a failure there is no link in the bar.
    let h = open(cx, room(false, false, None));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("copy-diagnostics").is_none());
}

#[gpui::test]
fn the_report_holds_peer_paths_and_glass_to_glass_and_nothing_secret(cx: &mut TestAppContext) {
    use ruda::state::PeerDiag;
    use ruda_transport::Path;
    let (tx, _intents) = unbounded_channel();
    let store = cx.new(|_| {
        // The local clock reads 50 ms.
        let mut store = RoomStore::new(|| Duration::from_millis(50), tx);
        store.set_snapshot(Snapshot {
            phase: Phase::Room(room(false, true, None)),
            diagnostics: vec![PeerDiag {
                peer: BIA,
                path: Path::Relayed,
                rtt: Some(Duration::from_millis(40)),
                // Bia's clock is 1 s ahead of ours.
                offset_us: Some(1_000_000),
            }],
            ..Default::default()
        });
        // Captured at 1.010 s on Bia's clock = 10 ms on ours; shown at 50 ms.
        store.frame_shown(SHARE, 1_010_000);
        store
    });
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), None, cx));
    let report = app.read_with(cx, |app, cx| app.diagnostics_report(cx));
    assert!(
        report.contains("02020202… relayed, rtt 40 ms, offset 1000000 us"),
        "{report}"
    );
    assert!(report.contains("Bia: 40 ms"), "{report}");
    // The invite grants entry to the Room: it never goes in a report.
    assert!(!report.contains("ruda://join"), "{report}");
}

fn stalled(stall: MediaTile) -> RoomView {
    let mut view = room(false, true, None);
    view.shares[0].stall = stall;
    view
}

#[gpui::test]
fn a_gap_freezes_the_tile_without_a_note(cx: &mut TestAppContext) {
    let mut h = open(cx, stalled(MediaTile::Frozen));
    let tile = &h.tiles()[0];
    assert_eq!(tile.stall, MediaTile::Frozen);
    assert!(tile.stall.audio_muted() && !tile.stall.dimmed());
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("tile-reconnecting-0").is_none());
}

#[gpui::test]
fn a_second_without_frames_dims_the_tile_and_says_reconnecting(cx: &mut TestAppContext) {
    let mut h = open(cx, stalled(MediaTile::Reconnecting));
    assert_eq!(h.tiles()[0].stall, MediaTile::Reconnecting);
    assert_eq!(
        h.app.read_with(h.cx, |app, cx| app.tile_note(0, cx)),
        Some("Reconnecting…".to_string())
    );
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("tile-reconnecting-0").is_some());
}
