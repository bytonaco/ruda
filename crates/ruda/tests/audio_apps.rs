//! Per-app audio in the Share dialog: the advanced list of apps, which
//! ones are checked, and what Start sharing or Apply sends.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use ruda::share_dialog::ShareDialog;
use ruda::state::{Intent, Phase, RoomStore, RoomView, Snapshot};
use ruda::ui::RudaApp;
use ruda_capture::audio_apps::{App, AppKey};
use ruda_media::ShareSettings;
use ruda_proto::EndpointId;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn app(name: &str, playing: bool) -> App {
    App {
        key: AppKey(name.to_lowercase()),
        name: name.into(),
        pids: vec![10],
        roots: vec![10],
        has_window: true,
        playing,
    }
}

fn keys(names: &[&str]) -> BTreeSet<AppKey> {
    names.iter().map(|n| AppKey((*n).into())).collect()
}

fn with_audio() -> ShareSettings {
    let mut s = ShareSettings::default();
    s.audio = true;
    s
}

#[test]
fn per_app_mode_is_off_until_turned_on_then_sends_the_checked_apps_first() {
    let mut d = ShareDialog::new(with_audio(), false, 1);
    assert!(!d.per_app());
    d.refresh_apps(vec![app("Discord", true), app("Spotify", false)]);
    d.toggle_app(&AppKey("discord".into()));
    // Off: all audio is shared, the checks wait.
    assert_eq!(d.intents(), [d.confirm()]);
    d.set_per_app(true);
    assert_eq!(
        d.intents(),
        [
            Intent::SetAudioApps(Some(keys(&["discord"]))),
            Intent::StartShare(with_audio())
        ]
    );
    let rows = d.app_rows();
    assert_eq!(
        rows.iter()
            .map(|r| (r.name.as_str(), r.playing, r.checked))
            .collect::<Vec<_>>(),
        [("Discord", true, true), ("Spotify", false, false)]
    );
    // Back to all audio.
    d.set_per_app(false);
    assert_eq!(d.intents(), [d.confirm()]);
}

#[test]
fn a_live_per_app_share_reopens_with_its_apps_checked() {
    let mut d = ShareDialog::new(with_audio(), true, 1).with_audio_apps(Some(keys(&["discord"])));
    assert!(d.per_app());
    // Discord is not running: still listed, still checked.
    assert_eq!(d.app_rows().len(), 1);
    assert!(d.app_rows()[0].checked);
    assert_eq!(d.intents(), [d.confirm()], "nothing changed");
    d.refresh_apps(vec![app("Spotify", true)]);
    d.toggle_app(&AppKey("spotify".into()));
    assert_eq!(
        d.intents(),
        [
            Intent::SetAudioApps(Some(keys(&["discord", "spotify"]))),
            Intent::ApplyShare(with_audio())
        ]
    );
}

/// The pretend process table the dialog's list reads.
static RUNNING: std::sync::Mutex<Vec<App>> = std::sync::Mutex::new(Vec::new());

fn running() -> Vec<App> {
    RUNNING.lock().unwrap().clone()
}

struct Harness<'a> {
    app: Entity<RudaApp>,
    intents: UnboundedReceiver<Intent>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext) -> Harness<'_> {
    let (tx, intents) = unbounded_channel();
    let store = cx.new(|_| {
        let mut store = RoomStore::new(|| Duration::ZERO, tx);
        store.set_snapshot(Snapshot {
            phase: Phase::Room(RoomView {
                owner: true,
                members: vec!["Ana".into(), "Bia".into()],
                member_ids: vec![EndpointId([1; 32]), EndpointId([2; 32])],
                local: Some(EndpointId([1; 32])),
                invite: "ruda://join/abc".into(),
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

    fn shows(&mut self, selector: &'static str) -> bool {
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).is_some()
    }
}

#[gpui::test]
fn the_advanced_tab_lists_apps_live_with_a_playing_label(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.click("share-screen");
    h.click("share-tab-audio");
    h.click("share-audio-0");
    h.click("share-tab-advanced");
    assert!(!h.shows("audio-app-0"), "the list waits for per-app mode");
    *RUNNING.lock().unwrap() = vec![app("Discord", true), app("Spotify", false)];
    h.app
        .update(h.cx, |ruda, _| ruda.set_audio_app_lister(running));
    h.click("adv-per-app-0");
    assert!(h.shows("audio-app-playing-0"));
    assert!(h.shows("audio-app-1"));
    assert!(!h.shows("audio-app-playing-1"));
    h.click("audio-app-1");
    // About a second later the list shows Spotify playing and Discord gone.
    *RUNNING.lock().unwrap() = vec![app("Spotify", true)];
    h.cx.executor().advance_clock(Duration::from_millis(1100));
    assert!(h.shows("audio-app-playing-0"));
    assert!(!h.shows("audio-app-1"));
    h.click("share-confirm");
    let sent: Vec<Intent> = std::iter::from_fn(|| h.intents.try_recv().ok()).collect();
    assert_eq!(
        sent,
        [
            Intent::SetAudioApps(Some(keys(&["spotify"]))),
            Intent::StartShare(with_audio())
        ]
    );
}

#[test]
fn a_per_app_share_carries_audio_and_remembers_its_apps() {
    use ruda::session::RoomDriver;
    use ruda_media::{FakeBackend, MediaEngine};
    use ruda_proto::Invite;
    use ruda_transport::mem::MemNetwork;
    const ANA: EndpointId = EndpointId([1; 32]);
    const BIA: EndpointId = EndpointId([2; 32]);
    let entropy = |seed: u8| -> Box<dyn FnMut() -> [u8; 16] + Send> {
        let mut n = seed;
        Box::new(move || {
            n = n.wrapping_add(1);
            [n; 16]
        })
    };
    let net = MemNetwork::new(1);
    let mut ana =
        RoomDriver::with_media(net.endpoint(ANA), entropy(0), MediaEngine::new(FakeBackend));
    let mut bia = RoomDriver::with_media(
        net.endpoint(BIA),
        entropy(100),
        MediaEngine::new(FakeBackend),
    );
    let run = |ana: &mut RoomDriver<_, _>, bia: &mut RoomDriver<_, _>, ms: u64| {
        let end = net.now() + Duration::from_millis(ms);
        while net.now() < end {
            let t = net.now() + Duration::from_millis(5);
            net.advance_to(t);
            ana.poll(t);
            bia.poll(t);
        }
    };
    ana.handle(net.now(), Intent::CreateRoom { name: "Ana".into() });
    let invite = Invite::parse(&ana.snapshot().invite().unwrap()).unwrap();
    let name = "Bia".into();
    bia.handle(net.now(), Intent::Join { invite, name });
    run(&mut ana, &mut bia, 100);
    ana.handle(net.now(), Intent::Admit(BIA));
    run(&mut ana, &mut bia, 100);

    ana.handle(net.now(), Intent::SetAudioApps(Some(keys(&["discord"]))));
    ana.handle(net.now(), Intent::StartShare(with_audio()));
    run(&mut ana, &mut bia, 200);
    let view = |s: &RoomDriver<_, _>| match s.snapshot().phase {
        Phase::Room(room) => room,
        other => panic!("not in a Room: {other:?}"),
    };
    let ana_view = view(&ana);
    assert!(ana_view.sharing && !ana_view.audio_stopped);
    assert_eq!(ana_view.share_audio_apps, Some(keys(&["discord"])));
    let bia_view = view(&bia);
    assert_eq!(bia_view.audio_shares.len(), 1, "Bia hears the Share");
}
