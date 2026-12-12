//! Capture permissions and Share endings in the Room window: the primer,
//! "Screen recording permission removed · Open Settings", the audio
//! permission hint and the Viewers' "Share ended" toast.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use ruda::permissions;
use ruda::state::{Intent, Phase, RoomStore, RoomView, ShareProblem, Snapshot};
use ruda::ui::RudaApp;
use ruda_proto::EndpointId;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);

struct Harness<'a> {
    app: Entity<RudaApp>,
    intents: UnboundedReceiver<Intent>,
    cx: &'a mut VisualTestContext,
}

fn room(sharing: bool, error: Option<ShareProblem>) -> RoomView {
    RoomView {
        owner: true,
        members: vec!["Ana".into(), "Bia".into()],
        member_ids: vec![ANA, BIA],
        local: Some(ANA),
        invite: "ruda://join/abc".into(),
        sharing,
        share_error: error,
        share_settings: sharing.then(ruda_media::ShareSettings::default),
        share_started: sharing.then_some(Duration::ZERO),
        ..Default::default()
    }
}

fn open(cx: &mut TestAppContext, view: RoomView, profile: Option<PathBuf>) -> Harness<'_> {
    let (tx, intents) = unbounded_channel();
    let store = cx.new(|_| {
        let mut store = RoomStore::new(|| Duration::ZERO, tx);
        store.set_snapshot(Snapshot {
            phase: Phase::Room(view),
            ..Default::default()
        });
        store
    });
    let (app, cx) =
        cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), profile, cx));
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

    fn shows(&mut self, selector: &'static str) -> bool {
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).is_some()
    }

    fn sent(&mut self) -> Vec<Intent> {
        std::iter::from_fn(|| self.intents.try_recv().ok()).collect()
    }

    #[cfg(target_os = "macos")]
    fn dialog_open(&mut self) -> bool {
        self.app
            .read_with(self.cx, |app, _| app.share_dialog().is_some())
    }
}

#[cfg(target_os = "macos")]
fn temp_profile(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ruda-permui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("profile")
}

#[gpui::test]
fn revoked_capture_says_why_and_opens_settings(cx: &mut TestAppContext) {
    let mut h = open(cx, room(false, Some(ShareProblem::CaptureRevoked)), None);
    let bar = h.app.read_with(h.cx, |app, cx| app.bottom_bar(cx)).unwrap();
    assert_eq!(
        bar.error.as_deref(),
        Some("Screen recording permission removed")
    );
    assert!(!h.shows("copy-diagnostics"));
    h.click("open-capture-settings");
    assert_eq!(
        h.cx.opened_url().as_deref(),
        Some(permissions::capture_settings_url())
    );
}

#[gpui::test]
fn viewers_see_share_ended_and_a_click_dismisses_it(cx: &mut TestAppContext) {
    let mut view = room(false, None);
    view.share_ended = true;
    let mut h = open(cx, view, None);
    let toast = h.app.read_with(h.cx, |app, cx| app.share_ended_toast(cx));
    assert_eq!(toast.as_deref(), Some("Share ended"));
    h.click("share-ended-toast");
    assert_eq!(h.sent(), [Intent::DismissShareEnded]);

    let h = open(cx, room(false, None), None);
    let toast = h.app.read_with(h.cx, |app, cx| app.share_ended_toast(cx));
    assert_eq!(toast, None);
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn the_first_share_shows_the_primer_once_and_it_deep_links_to_settings(cx: &mut TestAppContext) {
    let profile = temp_profile("primer");
    let mut h = open(cx, room(false, None), Some(profile.clone()));
    h.click("share-screen");
    assert!(h.shows("capture-primer"));
    assert!(!h.dialog_open(), "the primer comes first");
    h.click("primer-open-settings");
    assert_eq!(
        h.cx.opened_url().as_deref(),
        Some(permissions::PRIMER_SETTINGS_URL)
    );
    h.click("primer-continue");
    assert!(!h.shows("capture-primer"));
    assert!(h.dialog_open());
    assert!(permissions::primer_seen(&profile));

    // Seen once: the next Share goes straight to the dialog.
    let mut h = open(cx, room(false, None), Some(profile));
    h.click("share-screen");
    assert!(!h.shows("capture-primer"));
    assert!(h.dialog_open());
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn shared_audio_offers_a_permission_hint(cx: &mut TestAppContext) {
    let mut h = open(cx, room(false, None), None);
    h.click("share-screen");
    h.click("share-tab-audio");
    assert!(!h.shows("share-audio-permissions"), "audio is off");
    h.click("share-audio-0");
    assert!(h.shows("share-audio-permissions"));
    h.click("share-audio-permissions");
    assert_eq!(
        h.cx.opened_url().as_deref(),
        Some(permissions::PRIMER_SETTINGS_URL)
    );
}

#[gpui::test]
fn the_sidebar_and_bottom_bar_buttons_share_a_row(cx: &mut TestAppContext) {
    let h = open(cx, room(false, None), None);
    h.cx.run_until_parked();
    let leave = h.cx.debug_bounds("end-room").expect("end room button");
    let share = h.cx.debug_bounds("share-screen").expect("share button");
    assert_eq!(leave.center().y, share.center().y);
    assert_eq!(leave.size.height, share.size.height);
}
