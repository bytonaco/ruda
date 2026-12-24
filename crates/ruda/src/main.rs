//! Threads per ADR 0003: the GPUI main thread runs the UI only; a 2-worker
//! tokio runtime runs iroh and the Room driver. Snapshots flow to the UI on
//! one channel and intents flow back on another. Each watched Share's
//! decode thread wakes the window directly through a third.

use anyhow::Result;
use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use ruda::fl;
use ruda::instance::{self, Claim};
use ruda::link;
use ruda::peers;
use ruda::profile;
use ruda::session::RoomDriver;
use ruda::state::{Intent, RoomStore, Snapshot};
use ruda::ui::RudaApp;
use ruda::ui::video::Video;
use ruda::update::{self, Updater};
use ruda::update_policy::Trigger;
use ruda_capture as _;
use ruda_codec as _;
use ruda_media::{GpuFrame, MediaEngine, PlatformBackend, Slot};
use ruda_proto::ShareId;
use ruda_transport::identity::{DeviceIdentity, KeyringStore};
use ruda_transport::iroh::{IrohTransport, Settings};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// How often the driver polls the transport when nothing else wakes it.
const POLL: Duration = Duration::from_millis(10);
/// How often it polls while a Share is live or watched, for frames.
const MEDIA_POLL: Duration = Duration::from_millis(2);
/// How long the endpoint may take to reach its home Relay at startup.
const ONLINE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long quitting waits for the Room's connections to close.
const QUIT_GRACE: Duration = Duration::from_millis(700);
/// After the Room's `Leave`, how long the driver lets its control bytes
/// reach the Peers before the endpoint closes under them.
const LEAVE_FLUSH: Duration = Duration::from_millis(250);
/// How long closing the endpoint may take.
const ENDPOINT_CLOSE: Duration = Duration::from_millis(300);

fn banner() -> String {
    format!(
        "ruda {} (protocol v{}.{})",
        env!("CARGO_PKG_VERSION"),
        ruda_proto::PROTO.major,
        ruda_proto::PROTO.minor
    )
}

fn main() -> Result<()> {
    // Velopack install/update/uninstall hooks run here and exit.
    ruda::update::run_hooks();
    // Lets CI smoke-test the binary without opening a window.
    if std::env::args().any(|a| a == "--version") {
        println!("{}", banner());
        return Ok(());
    }
    let profile_path = profile::default_path();
    let launch_link = link::invite_from_args(std::env::args().skip(1));
    // One Rudá per device: a later launch hands its link over and exits.
    let first = match profile_path.as_deref().and_then(std::path::Path::parent) {
        Some(dir) => match instance::claim(dir) {
            Ok(Claim::First(first)) => Some(first),
            Ok(Claim::Running(running)) => {
                running.hand_over(launch_link.as_deref())?;
                return Ok(());
            }
            Err(e) => {
                eprintln!("could not check for a running Rudá: {e}");
                None
            }
        },
        None => None,
    };
    // The rolling file log; the guard flushes it when `main` returns.
    let _log = profile_path.as_deref().and_then(|p| {
        ruda::logging::init(&ruda::logging::log_dir(p), ruda::logging::load_level(p))
    });
    tracing::info!("{}", banner());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("ruda-net")
        .enable_all()
        .build()?;
    let origin = Instant::now();
    let (intent_tx, intent_rx) = unbounded_channel();
    let sleep_tx = intent_tx.clone();
    let (snapshot_tx, snapshot_rx) = unbounded_channel();
    let (frame_tx, frame_rx) = unbounded_channel::<Decoded>();
    let quit = Arc::new(tokio::sync::Notify::new());
    rt.spawn(drive(
        origin,
        intent_rx,
        snapshot_tx,
        frame_tx,
        quit.clone(),
    ));

    let name = profile_path.as_deref().and_then(profile::load);
    // `ruda://` links: launch args now, open-URL events (macOS) and later
    // launches while running. `None` only brings the window forward.
    let (link_tx, link_rx) = unbounded_channel::<Option<String>>();
    if launch_link.is_some() {
        let _ = link_tx.send(launch_link);
    }
    if let Some(first) = first {
        let tx = link_tx.clone();
        first.listen(move |link| {
            let _ = tx.send(link);
        });
    }
    let app = gpui_platform::application().with_assets(ruda::ui::Assets);
    app.on_open_urls(move |urls| {
        if let Some(link) = link::invite_from_args(urls) {
            let _ = link_tx.send(Some(link));
        }
    });
    app.run(move |cx: &mut App| {
        ruda::ui::init(cx);
        ruda::ui::bind_keys(cx);
        // Sleep and wake reach the driver directly, like any intent.
        ruda::power::watch_sleep(move |intent| {
            let _ = sleep_tx.send(intent);
        });
        let store = cx.new(|_| RoomStore::new(move || origin.elapsed(), intent_tx));
        feed(&store, snapshot_rx, cx);
        // The saved Profile goes to the driver before any Room exists.
        if let Some(name) = name.clone() {
            let avatar = profile_path.as_deref().and_then(profile::load_avatar);
            store.read(cx).send(Intent::SetProfile { name, avatar });
        }
        let updater = Updater::start(update::settings_path(), origin);
        cx.set_global(updater.clone());
        let quit_store = store.clone();
        let quit_signal = quit.clone();
        cx.on_app_quit(move |cx| {
            // A downloaded update applies once the app has exited.
            updater.apply(Trigger::Quit);
            quit_store.read(cx).send(Intent::Leave);
            // The driver closes the endpoint, so Peers see the close at
            // once and not after the idle timeout.
            quit_signal.notify_one();
            cx.background_executor().timer(QUIT_GRACE)
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(960.), px(640.)), cx);
        let app_handle = std::rc::Rc::new(std::cell::Cell::new(None::<gpui::Entity<RudaApp>>));
        let handle = app_handle.clone();
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // The Room window is a Viewer window: frames are drawn the
                // moment they decode, focused or not.
                inactive_frame_interval: None,
                window_min_size: Some(size(px(720.), px(480.))),
                titlebar: Some(ruda::ui::titlebar_options(fl!("app-title"))),
                ..Default::default()
            },
            move |window, cx| {
                let app = cx.new(|cx| RudaApp::new(store.clone(), name, profile_path, cx));
                app.update(cx, |app, _| app.play_sounds_with(ruda::sounds::play));
                show_frames(app.read(cx).video(), store.clone(), frame_rx, origin, cx);
                handle.set(Some(app.clone()));
                // gpui-component's overlays, focus and tooltips live in the Root.
                cx.new(|cx| gpui_component::Root::new(app, window, cx))
            },
        );
        route_links(window, app_handle, link_rx, cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
    Ok(())
}

/// Puts each opened `ruda://` link in the window's join field, and brings
/// the window forward for it or for a later launch without one.
fn route_links(
    window: gpui::Task<Result<gpui::WindowHandle<gpui_component::Root>>>,
    app: std::rc::Rc<std::cell::Cell<Option<gpui::Entity<RudaApp>>>>,
    mut rx: UnboundedReceiver<Option<String>>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        let window = match window.await {
            Ok(window) => window,
            Err(e) => {
                eprintln!("could not open the window: {e}");
                return;
            }
        };
        while let Some(link) = rx.recv().await {
            let entity = app.take();
            if let (Some(link), Some(entity)) = (&link, &entity) {
                entity.update(cx, |app, cx| app.open_link(link, cx));
            }
            app.set(entity);
            let _ = window.update(cx, |_, window, _| window.activate_window());
            cx.update(|cx| cx.activate(true));
        }
    })
    .detach();
}

/// A decode thread's wake: the Share and where its newest frame waits.
type Decoded = (ShareId, Arc<Slot<GpuFrame>>);

/// Shows each decoded frame as soon as its decode thread wakes us.
fn show_frames(
    video: gpui::Entity<Video>,
    store: gpui::Entity<RoomStore>,
    mut rx: UnboundedReceiver<Decoded>,
    origin: Instant,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        while let Some((share_id, slot)) = rx.recv().await {
            let Some(frame) = slot.take(origin.elapsed()) else {
                continue;
            };
            // Diagnostics only: how long this frame took, glass to glass.
            let captured = frame.capture_ts_us();
            store.update(cx, |s, _| s.frame_shown(share_id, captured));
            video.update(cx, |v, cx| {
                v.show(share_id, frame, cx);
                cx.notify();
            });
        }
    })
    .detach();
}

/// Moves each driver snapshot into the store, on the main thread.
fn feed(store: &gpui::Entity<RoomStore>, mut rx: UnboundedReceiver<Snapshot>, cx: &mut App) {
    let store = store.clone();
    cx.spawn(async move |cx| {
        while let Some(snapshot) = rx.recv().await {
            store.update(cx, |s, cx| {
                s.set_snapshot(snapshot);
                cx.notify();
            });
        }
    })
    .detach();
}

/// The Room driver task: binds iroh, then serves intents and polls.
async fn drive(
    origin: Instant,
    mut intents: UnboundedReceiver<Intent>,
    snapshots: UnboundedSender<Snapshot>,
    frames: UnboundedSender<Decoded>,
    quit: Arc<tokio::sync::Notify>,
) {
    let settings = profile::default_path()
        .as_deref()
        .map(ruda::network::Connection::load)
        .unwrap_or_default()
        .to_settings();
    let transport = match bind(&settings).await {
        Ok(t) => t,
        Err(e) => {
            let _ = snapshots.send(Snapshot {
                offline: Some(e),
                ..Snapshot::default()
            });
            return;
        }
    };
    let endpoint = transport.endpoint().clone();
    let clock = Arc::new(move || origin.elapsed());
    let wake = Arc::new(move |share_id, slot: &Arc<Slot<GpuFrame>>| {
        let _ = frames.send((share_id, slot.clone()));
    });
    let mut media = MediaEngine::threaded(PlatformBackend::default(), clock, wake);
    // Each encoded frame wakes the driver to send it at once.
    let encoded = Arc::new(tokio::sync::Notify::new());
    let notify = encoded.clone();
    media.on_encoded(Arc::new(move || notify.notify_one()));
    // Invite tokens and ids need the OS random source: check it once here.
    if random().is_none() {
        let _ = snapshots.send(Snapshot {
            offline: Some("the OS random source is not available".into()),
            ..Snapshot::default()
        });
        return;
    }
    let entropy = Box::new(|| random().expect("the OS random source worked at startup"));
    let mut session = RoomDriver::with_media(transport, entropy, media);
    if let Some(dir) = profile::default_path().as_deref().map(peers::default_dir) {
        session = session.with_known_peers(peers::KnownPeers::persistent(dir));
    }
    let mut last = Snapshot::default();
    // Holds idle sleep off while sharing, watching or owning a Room.
    let mut awake = ruda::power::Assertions::default();
    loop {
        let poll = if session.media_active() {
            MEDIA_POLL
        } else {
            POLL
        };
        tokio::select! {
            intent = intents.recv() => match intent {
                Some(intent) => session.handle(origin.elapsed(), intent),
                None => break,
            },
            () = quit.notified() => {
                session.handle(origin.elapsed(), Intent::Leave);
                session.poll(origin.elapsed());
                // Let the Leave reach the Peers, then close the endpoint:
                // dropped open, it aborts and they wait out the idle timeout.
                tokio::time::sleep(LEAVE_FLUSH).await;
                let _ = tokio::time::timeout(ENDPOINT_CLOSE, endpoint.close()).await;
                return;
            }
            _ = encoded.notified() => {}
            _ = tokio::time::sleep(poll) => {}
        }
        session.poll(origin.elapsed());
        let snapshot = session.snapshot();
        if snapshot != last {
            awake.set(ruda::power::keep_awake(&snapshot));
            if snapshots.send(snapshot.clone()).is_err() {
                break;
            }
            last = snapshot;
        }
    }
    session.handle(origin.elapsed(), Intent::Leave);
}

async fn bind(settings: &Settings) -> Result<IrohTransport, String> {
    let store = KeyringStore::new().map_err(|e| e.to_string())?;
    let identity = DeviceIdentity::load_or_create(&store).map_err(|e| e.to_string())?;
    let transport = IrohTransport::bind(&identity, settings)
        .await
        .map_err(|e| e.to_string())?;
    // The Invite carries the home Relay, so wait for it before going on.
    let _ = tokio::time::timeout(ONLINE_TIMEOUT, transport.endpoint().online()).await;
    Ok(transport)
}

/// 16 random bytes, or `None` if the OS has no random source.
fn random() -> Option<[u8; 16]> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn banner_names_app_and_protocol_version() {
        assert_eq!(
            super::banner(),
            format!(
                "ruda {} (protocol v{}.{})",
                env!("CARGO_PKG_VERSION"),
                ruda_proto::PROTO.major,
                ruda_proto::PROTO.minor
            )
        );
    }
}
