//! View-model tests of Sharing in the Room window: bottom bar, Watch
//! toggles, Sharer rings and stage tiles, over a fake Room-state entity.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use ruda::state::{Intent, Phase, RoomStore, RoomView, ShareProblem, ShareView, Snapshot};
use ruda::ui::{BottomBar, MemberRow, RudaApp, Tile, WatchToggle};
use ruda_media::{SharerHint, Tile as MediaTile};
use ruda_proto::{Delivery, EndpointId, ShareId};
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
            delivery: Delivery::Full,
            codec: ruda_proto::Codec::H264,
            unsupported: false,
            failed: false,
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
            viewers: None,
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
fn only_the_sharer_sees_how_many_viewers_are_watching(cx: &mut TestAppContext) {
    for (count, text) in [(0, "0 Viewers"), (1, "1 Viewer"), (2, "2 Viewers")] {
        let mut view = room(true, false, None);
        view.viewers = count;
        let mut h = open(cx, view);
        // Fluent wraps the argument in bidi isolation marks.
        let shown = h.bar().unwrap().viewers.unwrap();
        assert_eq!(shown.replace(['\u{2068}', '\u{2069}'], ""), text);
        h.cx.run_until_parked();
        assert!(h.cx.debug_bounds("viewer-count").is_some());
    }
    // Watching someone else's Share shows no count.
    let mut h = open(cx, room(false, true, None));
    assert_eq!(h.bar().unwrap().viewers, None);
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("viewer-count").is_none());
}

#[gpui::test]
fn sharers_get_a_ring_and_a_watch_toggle(cx: &mut TestAppContext) {
    let mut h = open(cx, room(true, false, None));
    let rows = h.rows();
    let toggle = |watching| {
        Some(WatchToggle {
            unsupported: false,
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
            delivery: Delivery::Full,
            status: ruda_proto::ShareStatus::Live,
            failed: false,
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

fn delivered(delivery: Delivery) -> RoomView {
    let mut view = room(false, true, None);
    view.shares[0].delivery = delivery;
    view
}

#[gpui::test]
fn a_weak_path_badges_the_tile(cx: &mut TestAppContext) {
    for (delivery, badge) in [
        (Delivery::Full, None),
        (Delivery::Weak, Some("weak connection")),
        (Delivery::VeryWeak, Some("very weak connection")),
    ] {
        let h = open(cx, delivered(delivery));
        let got = h.app.read_with(h.cx, |app, cx| app.tile_badge(0, cx));
        assert_eq!(got.as_deref(), badge, "{delivery:?}");
        assert_eq!(h.app.read_with(h.cx, |app, cx| app.tile_note(0, cx)), None);
        h.cx.run_until_parked();
        assert_eq!(h.cx.debug_bounds("tile-badge-0").is_some(), badge.is_some());
    }
}

#[gpui::test]
fn a_paused_tile_says_the_connection_is_too_slow(cx: &mut TestAppContext) {
    let h = open(cx, delivered(Delivery::Paused));
    assert_eq!(
        h.app.read_with(h.cx, |app, cx| app.tile_note(0, cx)),
        Some("Connection too slow for this Share".to_string())
    );
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("tile-too-slow-0").is_some());
}

#[gpui::test]
fn the_sharer_sees_hints_but_its_preset_is_left_alone(cx: &mut TestAppContext) {
    let mut view = room(true, false, None);
    let h = open(cx, view.clone());
    assert_eq!(h.app.read_with(h.cx, |app, cx| app.share_hint(cx)), None);

    view.hint = SharerHint {
        cant_keep_up: 1,
        switch_to_light: true,
        upload_limited: false,
    };
    let h = open(cx, view.clone());
    assert_eq!(
        h.app
            .read_with(h.cx, |app, cx| app.share_hint(cx))
            .as_deref(),
        Some("1 Viewer can’t keep up · Switch to Light")
    );
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("share-hint").is_some());

    view.hint = SharerHint {
        cant_keep_up: 2,
        switch_to_light: false,
        upload_limited: true,
    };
    let mut h = open(cx, view);
    assert_eq!(
        h.app
            .read_with(h.cx, |app, cx| app.share_hint(cx))
            .as_deref(),
        Some("2 Viewers can’t keep up · upload limited")
    );
    // Hints are advice only: nothing is sent.
    assert!(h.sent().is_empty());
}

#[gpui::test]
fn a_share_with_an_unknown_codec_says_it_cannot_be_played(cx: &mut TestAppContext) {
    let mut view = room(false, false, None);
    view.shares[0].codec = ruda_proto::Codec::Unknown;
    view.shares[0].unsupported = true;
    let mut h = open(cx, view);
    let rows = h.rows();
    assert!(rows[1].watch.is_some_and(|t| t.unsupported));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("cant-play-1").is_some());
    assert!(h.cx.debug_bounds("watch-1").is_none());
}

#[gpui::test]
fn a_failed_encoder_stops_the_share_with_copy_diagnostics(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        room(
            true,
            false,
            Some(ShareProblem::EncoderFailed("device removed".into())),
        ),
    );
    assert_eq!(
        h.bar().unwrap().error.as_deref(),
        Some("Video encoder failed")
    );
    h.click("copy-diagnostics");
    let copied = h.cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(
        copied.contains("Video encoder failed: device removed"),
        "{copied}"
    );
}

#[gpui::test]
fn a_tile_that_cant_play_offers_retry_and_only_that_tile(cx: &mut TestAppContext) {
    let mut view = room(false, true, None);
    view.shares[0].failed = true;
    let mut h = open(cx, view);
    assert_eq!(
        h.app.read_with(h.cx, |app, cx| app.tile_note(0, cx)),
        Some("Can’t play this Share".to_string())
    );
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("tile-cant-play-0").is_some());
    h.click("retry-tile-0");
    assert_eq!(h.sent(), [Intent::RetryWatch(SHARE)]);
}

#[gpui::test]
fn a_tile_with_audio_has_a_local_mute_button(cx: &mut TestAppContext) {
    let mut view = room(false, true, None);
    view.audio_shares = vec![SHARE];
    let mut h = open(cx, view);
    h.click("mute-0");
    assert_eq!(h.sent(), [Intent::MuteShare(SHARE, true)]);
}

#[gpui::test]
fn a_tile_without_audio_has_no_mute_button(cx: &mut TestAppContext) {
    let h = open(cx, room(false, true, None));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("mute-0").is_none());
}

#[gpui::test]
fn a_lost_loopback_toasts_audio_stopped_and_a_click_dismisses_it(cx: &mut TestAppContext) {
    let mut view = room(true, false, None);
    view.audio_stopped = true;
    let mut h = open(cx, view);
    let toast = h.app.read_with(h.cx, |app, cx| app.audio_toast(cx));
    assert_eq!(toast.as_deref(), Some("Audio stopped"));
    // Video is untouched: no error, still sharing.
    assert!(h.bar().unwrap().error.is_none());
    h.click("audio-stopped-toast");
    assert_eq!(h.sent(), [Intent::DismissAudioStopped]);

    let h = open(cx, room(true, false, None));
    assert_eq!(h.app.read_with(h.cx, |app, cx| app.audio_toast(cx)), None);
}

#[gpui::test]
fn a_closed_source_offers_change_source_and_stop_share_as_actions(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        RoomView {
            share_status: Some(ruda_proto::ShareStatus::Paused(
                ruda_proto::PauseReason::SourceClosed,
            )),
            share_source: Some(ruda::state::SourceView {
                kind: ruda_proto::SourceKind::Window,
                name: "Docs".into(),
            }),
            ..room(true, false, None)
        },
    );
    assert_eq!(
        h.app.read_with(h.cx, |app, cx| app.source_closed_note(cx)),
        Some("Your window closed".to_string())
    );
    h.click("source-closed-change");
    h.click("source-closed-stop");
    assert_eq!(h.sent(), [Intent::StopSharing]);
}
