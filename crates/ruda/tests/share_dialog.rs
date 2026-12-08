//! The Share dialog: view-model rules, then the dialog and the bottom bar
//! over a fake Room-state entity.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use ruda::share_dialog::{ShareDialog, Tab, mbps, share_timer};
use ruda::state::{Intent, Phase, RoomStore, RoomView, Snapshot};
use ruda::ui::RudaApp;
use ruda_media::{ResolutionCap, ShareSettings};
use ruda_proto::{EndpointId, Preset};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn dialog(viewers: usize) -> ShareDialog {
    ShareDialog::new(ShareSettings::default(), false, viewers)
}

#[test]
fn balanced_is_the_default_and_the_quality_tab_opens_first() {
    let d = dialog(1);
    assert_eq!(d.preset(), Preset::Balanced);
    assert_eq!(d.tab(), Tab::Quality);
    assert_eq!(d.back_to(), None);
}

#[test]
fn picking_a_preset_sets_its_numbers() {
    let mut d = dialog(1);
    d.pick_preset(Preset::Smooth);
    let s = d.settings();
    assert_eq!(
        (s.cap, s.fps, s.target_bitrate()),
        (ResolutionCap::P1080, 60, 8_000_000)
    );
    d.pick_preset(Preset::Light);
    let s = d.settings();
    assert_eq!(
        (s.cap, s.fps, s.target_bitrate()),
        (ResolutionCap::P720, 30, 1_500_000)
    );
}

#[test]
fn any_advanced_change_shows_custom_with_a_way_back() {
    let edits: [fn(&mut ShareDialog); 4] = [
        |d| d.set_cap(ResolutionCap::P1080),
        |d| d.set_fps(60),
        |d| d.set_bitrate(Some(7_000_000)),
        |d| d.set_cursor(false),
    ];
    for edit in edits {
        let mut d = dialog(1);
        d.pick_preset(Preset::Light);
        edit(&mut d);
        assert_eq!(d.preset(), Preset::Custom);
        assert_eq!(d.back_to(), Some(Preset::Light));
        d.back_to_preset();
        assert_eq!(d.preset(), Preset::Light);
        assert_eq!(d.back_to(), None);
    }
}

#[test]
fn bitrate_steps_stay_in_range() {
    let mut d = dialog(1);
    d.step_bitrate(1);
    assert_eq!(d.settings().bitrate, Some(5_500_000));
    for _ in 0..100 {
        d.step_bitrate(1);
    }
    assert_eq!(d.settings().bitrate, Some(20_000_000));
    for _ in 0..100 {
        d.step_bitrate(-1);
    }
    assert_eq!(d.settings().bitrate, Some(500_000));
    d.set_bitrate(None);
    assert_eq!(d.settings().bitrate, None);
}

#[test]
fn the_upload_estimate_is_bitrate_times_viewers_plus_audio() {
    let mut d = dialog(3);
    assert_eq!(d.upload_bps(), 15_000_000);
    assert_eq!(d.upload_label(), "15 Mbps");
    d.set_audio(true);
    assert_eq!(d.upload_bps(), 3 * (5_000_000 + 128_000));
    d.pick_preset(Preset::Light);
    assert_eq!(d.upload_bps(), 3 * (1_500_000 + 64_000));
    // Nobody else yet: the estimate is for one Viewer.
    assert_eq!(dialog(0).upload_bps(), 5_000_000);
    // A new bitrate moves it at once.
    let mut d = dialog(2);
    d.set_bitrate(Some(2_000_000));
    assert_eq!(d.upload_label(), "4 Mbps");
}

#[test]
fn labels_and_timer() {
    assert_eq!(mbps(1_500_000), "1.5 Mbps");
    assert_eq!(mbps(20_000_000), "20 Mbps");
    assert_eq!(share_timer(Duration::from_secs(5)), "0:00:05");
    assert_eq!(share_timer(Duration::from_secs(3725)), "1:02:05");
}

#[test]
fn confirming_starts_or_applies() {
    let mut d = dialog(1);
    d.pick_preset(Preset::Smooth);
    assert_eq!(
        d.confirm(),
        Intent::StartShare(ShareSettings::from_preset(Preset::Smooth))
    );
    let live = ShareDialog::new(ShareSettings::default(), true, 1);
    assert_eq!(live.confirm(), Intent::ApplyShare(ShareSettings::default()));
}

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);

struct Harness<'a> {
    app: Entity<RudaApp>,
    intents: UnboundedReceiver<Intent>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext, sharing: Option<ShareSettings>, now: Duration) -> Harness<'_> {
    let (tx, intents) = unbounded_channel();
    let store = cx.new(|_| {
        let mut store = RoomStore::new(move || now, tx);
        store.set_snapshot(Snapshot {
            phase: Phase::Room(RoomView {
                owner: true,
                members: vec!["Ana".into(), "Bia".into(), "Caio".into()],
                member_ids: vec![ANA, BIA, EndpointId([3; 32])],
                local: Some(ANA),
                invite: "ruda://join/abc".into(),
                sharing: sharing.is_some(),
                share_settings: sharing,
                share_started: sharing.map(|_| Duration::from_secs(10)),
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

    fn sent(&mut self) -> Vec<Intent> {
        std::iter::from_fn(|| self.intents.try_recv().ok()).collect()
    }

    fn dialog(&mut self) -> Option<ShareDialog> {
        self.app
            .read_with(self.cx, |app, _| app.share_dialog().cloned())
    }
}

#[gpui::test]
fn the_dialog_has_four_tabs_and_cancel_closes_it(cx: &mut TestAppContext) {
    let mut h = open(cx, None, Duration::ZERO);
    assert!(h.dialog().is_none());
    h.click("share-screen");
    assert_eq!(h.dialog().unwrap().tab(), Tab::Quality);
    for (selector, tab) in [
        ("share-tab-source", Tab::Source),
        ("share-tab-audio", Tab::Audio),
        ("share-tab-advanced", Tab::Advanced),
        ("share-tab-quality", Tab::Quality),
    ] {
        h.click(selector);
        assert_eq!(h.dialog().unwrap().tab(), tab);
    }
    h.click("share-cancel");
    assert!(h.dialog().is_none());
    assert!(h.sent().is_empty());
}

#[gpui::test]
fn a_preset_card_then_start_sharing(cx: &mut TestAppContext) {
    let mut h = open(cx, None, Duration::ZERO);
    h.click("share-screen");
    h.click("preset-card-0");
    h.click("share-confirm");
    assert_eq!(
        h.sent(),
        [Intent::StartShare(ShareSettings::from_preset(
            Preset::Smooth
        ))]
    );
    assert!(h.dialog().is_none());
}

#[gpui::test]
fn advanced_changes_show_custom_and_back_to_the_preset(cx: &mut TestAppContext) {
    let mut h = open(cx, None, Duration::ZERO);
    h.click("share-screen");
    h.click("share-tab-advanced");
    h.click("adv-fps-2");
    assert_eq!(h.dialog().unwrap().preset(), Preset::Custom);
    h.click("adv-cap-3");
    h.click("adv-cursor-0");
    assert!(!h.dialog().unwrap().settings().cursor);
    h.click("share-tab-quality");
    h.click("back-to-preset");
    assert_eq!(h.dialog().unwrap().preset(), Preset::Balanced);
}

#[gpui::test]
fn the_footer_estimate_follows_the_bitrate(cx: &mut TestAppContext) {
    let mut h = open(cx, None, Duration::ZERO);
    h.click("share-screen");
    // Ana, Bia and Caio: two Viewers at 5 Mbps.
    assert_eq!(h.dialog().unwrap().upload_label(), "10 Mbps");
    h.click("share-tab-advanced");
    h.click("adv-bitrate-up-0");
    assert_eq!(h.dialog().unwrap().upload_label(), "11 Mbps");
    h.click("adv-bitrate-auto-0");
    assert_eq!(h.dialog().unwrap().upload_label(), "10 Mbps");
}

#[gpui::test]
fn while_sharing_the_bar_has_a_preset_menu_and_a_timer(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        Some(ShareSettings::default()),
        Duration::from_secs(10 + 3725),
    );
    h.cx.run_until_parked();
    let bar = h.app.read_with(h.cx, |app, cx| app.bottom_bar(cx)).unwrap();
    assert_eq!(bar.timer.as_deref(), Some("1:02:05"));
    assert_eq!(bar.preset, Some(Preset::Balanced));
    h.click("preset-menu");
    h.click("preset-pick-2");
    assert_eq!(
        h.sent(),
        [Intent::ApplyShare(ShareSettings::from_preset(
            Preset::Light
        ))]
    );
}

#[gpui::test]
fn a_custom_share_shows_custom_and_the_menu_returns_to_a_preset(cx: &mut TestAppContext) {
    let mut custom = ShareSettings::default();
    custom.fps = 60;
    let mut h = open(cx, Some(custom), Duration::from_secs(10));
    let bar = h.app.read_with(h.cx, |app, cx| app.bottom_bar(cx)).unwrap();
    assert_eq!(bar.preset, Some(Preset::Custom));
    h.click("preset-menu");
    h.click("preset-pick-1");
    assert_eq!(
        h.sent(),
        [Intent::ApplyShare(ShareSettings::from_preset(
            Preset::Balanced
        ))]
    );
}

#[test]
fn audio_is_off_by_default_and_a_preset_keeps_the_choice() {
    let mut d = dialog(1);
    assert!(!d.audio());
    d.set_audio(true);
    assert_eq!(d.preset(), Preset::Balanced);
    d.pick_preset(Preset::Light);
    assert!(d.audio());
    assert_eq!(d.preset(), Preset::Light);
    assert_eq!(d.back_to(), None);
    match d.confirm() {
        Intent::StartShare(s) => assert!(s.audio),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn the_audio_tab_has_a_share_audio_switch_that_starts_off(cx: &mut TestAppContext) {
    let mut h = open(cx, None, Duration::ZERO);
    h.click("share-screen");
    h.click("share-tab-audio");
    assert!(!h.dialog().unwrap().audio());
    h.click("share-audio-0");
    assert!(h.dialog().unwrap().audio());
    h.click("share-confirm");
    match h.sent().as_slice() {
        [Intent::StartShare(s)] => assert!(s.audio),
        other => panic!("{other:?}"),
    }
}

fn hevc_view(available: bool) -> ruda::state::HevcView {
    ruda::state::HevcView {
        available,
        blockers: if available {
            vec![]
        } else {
            vec!["Bia".into()]
        },
        ..Default::default()
    }
}

#[test]
fn codec_is_auto_and_hevc_is_picked_only_while_available() {
    use ruda_media::CodecChoice;
    let mut d = dialog(1).with_hevc(hevc_view(false));
    assert_eq!(d.settings().codec, CodecChoice::Auto);
    assert!(!d.hevc_enabled());
    d.set_codec(CodecChoice::Hevc);
    assert_eq!(d.settings().codec, CodecChoice::Auto, "refused");
    d.set_codec(CodecChoice::H264);
    assert_eq!(d.settings().codec, CodecChoice::H264);

    let mut d = dialog(1).with_hevc(hevc_view(true));
    d.set_codec(CodecChoice::Hevc);
    assert_eq!(d.settings().codec, CodecChoice::Hevc);
    // An advanced change: Custom, with a way back to the preset's Auto.
    assert_eq!(d.preset(), Preset::Custom);
    d.back_to_preset();
    assert_eq!(d.settings().codec, CodecChoice::Auto);
}

#[gpui::test]
fn hevc_is_disabled_with_a_reason_when_a_member_cannot_decode_it(cx: &mut TestAppContext) {
    let room = RoomView {
        owner: true,
        members: vec!["Ana".into(), "Bia".into()],
        hevc: hevc_view(false),
        ..Default::default()
    };
    let (tx, mut intents) = unbounded_channel();
    let store = cx.new(|_| {
        let mut store = RoomStore::new(|| Duration::ZERO, tx);
        store.set_snapshot(Snapshot {
            phase: Phase::Room(room),
            ..Default::default()
        });
        store
    });
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), None, cx));
    app.update(cx, |app, cx| app.open_share_dialog(cx));
    cx.run_until_parked();
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        cx.run_until_parked();
        let bounds = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(bounds.center(), Modifiers::none());
    };
    click(cx, "share-tab-advanced");
    assert!(cx.debug_bounds("adv-codec-hevc-disabled").is_some());
    click(cx, "adv-codec-hevc-disabled");
    click(cx, "share-confirm");
    let sent: Vec<_> = std::iter::from_fn(|| intents.try_recv().ok()).collect();
    assert_eq!(sent, [Intent::StartShare(ShareSettings::default())]);
}
