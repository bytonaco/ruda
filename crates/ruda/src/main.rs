//! Threads per ADR 0003: the GPUI main thread runs the UI only; a 2-worker
//! tokio runtime runs iroh and the Room driver. Snapshots flow to the UI on
//! one channel and intents flow back on another.

use anyhow::Result;
use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};
use ruda::fl;
use ruda::link;
// Wired in by later tickets (Shares).
use ruda::profile;
use ruda::session::Session;
use ruda::state::{Intent, RoomStore, Snapshot};
use ruda::ui::RudaApp;
use ruda_capture as _;
use ruda_codec as _;
use ruda_media as _;
use ruda_transport::identity::{DeviceIdentity, KeyringStore};
use ruda_transport::iroh::{IrohTransport, Settings};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// How often the driver polls the transport when nothing else wakes it.
const POLL: Duration = Duration::from_millis(10);
/// How long the endpoint may take to reach its home Relay at startup.
const ONLINE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long quitting waits for the Room's connections to close.
const QUIT_GRACE: Duration = Duration::from_millis(300);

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
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("ruda-net")
        .enable_all()
        .build()?;
    let origin = Instant::now();
    let (intent_tx, intent_rx) = unbounded_channel();
    let (snapshot_tx, snapshot_rx) = unbounded_channel();
    rt.spawn(drive(origin, intent_rx, snapshot_tx));

    let profile_path = profile::default_path();
    let name = profile_path.as_deref().and_then(profile::load);
    // `ruda://` links: launch args now, open-URL events (macOS) while running.
    let (link_tx, link_rx) = unbounded_channel::<String>();
    if let Some(link) = link::invite_from_args(std::env::args().skip(1)) {
        let _ = link_tx.send(link);
    }
    let app = gpui_platform::application();
    app.on_open_urls(move |urls| {
        if let Some(link) = link::invite_from_args(urls) {
            let _ = link_tx.send(link);
        }
    });
    app.run(move |cx: &mut App| {
        let store = cx.new(|_| RoomStore::new(move || origin.elapsed(), intent_tx));
        feed(&store, snapshot_rx, cx);
        // The saved Profile goes to the driver before any Room exists.
        if let Some(name) = name.clone() {
            let avatar = profile_path.as_deref().and_then(profile::load_avatar);
            store.read(cx).send(Intent::SetProfile { name, avatar });
        }
        let quit_store = store.clone();
        cx.on_app_quit(move |cx| {
            quit_store.read(cx).send(Intent::Leave);
            cx.background_executor().timer(QUIT_GRACE)
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(960.), px(640.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(fl!("app-title").into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |_, cx| cx.new(|cx| RudaApp::new(store, name, profile_path, cx)),
        );
        route_links(window, link_rx, cx);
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

/// Puts each opened `ruda://` link in the window's join field.
fn route_links(
    window: gpui::Task<Result<gpui::WindowHandle<RudaApp>>>,
    mut rx: UnboundedReceiver<String>,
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
            let _ = window.update(cx, |app, window, cx| {
                app.open_link(&link, cx);
                window.activate_window();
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
) {
    let transport = match bind().await {
        Ok(t) => t,
        Err(e) => {
            let _ = snapshots.send(Snapshot {
                offline: Some(e),
                ..Snapshot::default()
            });
            return;
        }
    };
    let mut session = Session::new(transport, Box::new(random));
    let mut last = Snapshot::default();
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            intent = intents.recv() => match intent {
                Some(intent) => session.handle(origin.elapsed(), intent),
                None => break,
            },
            _ = tick.tick() => {}
        }
        session.poll(origin.elapsed());
        let snapshot = session.snapshot();
        if snapshot != last {
            if snapshots.send(snapshot.clone()).is_err() {
                break;
            }
            last = snapshot;
        }
    }
    session.handle(origin.elapsed(), Intent::Leave);
}

async fn bind() -> Result<IrohTransport, String> {
    let store = KeyringStore::new().map_err(|e| e.to_string())?;
    let identity = DeviceIdentity::load_or_create(&store).map_err(|e| e.to_string())?;
    let transport = IrohTransport::bind(&identity, &Settings::default())
        .await
        .map_err(|e| e.to_string())?;
    // The Invite carries the home Relay, so wait for it before going on.
    let _ = tokio::time::timeout(ONLINE_TIMEOUT, transport.endpoint().online()).await;
    Ok(transport)
}

fn random() -> [u8; 16] {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("the OS has a random source");
    bytes
}

#[cfg(test)]
mod tests {
    #[test]
    fn banner_names_app_and_protocol_version() {
        assert_eq!(super::banner(), "ruda 0.1.0 (protocol v1.0)");
    }
}
