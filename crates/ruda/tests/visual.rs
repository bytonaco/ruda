//! Screenshots of the main screens, for looking at the UI. Renders off-screen
//! with the real macOS renderer, which needs the main thread, so this test
//! has its own `main` and does nothing unless `RUDA_SHOTS` names a folder:
//!
//! ```text
//! RUDA_SHOTS=/some/dir cargo test -p ruda --test visual
//! ```

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    shots::screens();
}

#[cfg(target_os = "macos")]
mod shots {

    use gpui::{AppContext, Entity, Render, VisualTestAppContext, px, size};
    use ruda::state::{Phase, RoomStore, RoomView, Snapshot};
    use ruda::ui::{Assets, RudaApp, SettingsView};
    use ruda_proto::EndpointId;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::mpsc::unbounded_channel;

    fn room(sharing: bool) -> RoomView {
        RoomView {
            owner: true,
            members: vec!["Ana Carolina Ribeiro de Albuquerque".into(), "Bia".into()],
            member_ids: vec![EndpointId([1; 32]), EndpointId([2; 32])],
            local: Some(EndpointId([1; 32])),
            invite: "ruda://join/abc".into(),
            sharing,
            share_settings: sharing.then(ruda_media::ShareSettings::default),
            share_started: sharing.then_some(Duration::ZERO),
            ..Default::default()
        }
    }

    /// Bia shares a window with a long title: the row must stay readable.
    fn room_with_remote_share() -> RoomView {
        RoomView {
            shares: vec![ruda::state::ShareView {
                share_id: ruda_proto::ShareId(1),
                sharer: EndpointId([2; 32]),
                name: "Bia".into(),
                watching: false,
                stall: ruda_media::Tile::Live,
                delivery: ruda_proto::Delivery::Full,
                codec: ruda_proto::Codec::H264,
                unsupported: false,
                failed: false,
            }],
            sources: vec![(
                EndpointId([2; 32]),
                ruda::state::SourceView {
                    kind: ruda_proto::SourceKind::Window,
                    name: "Release Rudá 1.0.0 · bytonaco/ruda - Personal - Microsoft Edge".into(),
                },
            )],
            ..room(false)
        }
    }

    fn shoot<V: Render + 'static>(
        cx: &mut VisualTestAppContext,
        dir: &std::path::Path,
        name: &str,
        width: f32,
        height: f32,
        build: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> Entity<V>,
    ) {
        let window = cx
            .open_offscreen_window(size(px(width), px(height)), build)
            .expect("window");
        cx.run_until_parked();
        cx.advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        let image = cx.capture_screenshot(window.into()).expect("screenshot");
        image.save(dir.join(format!("{name}.png"))).expect("save");
    }

    pub fn screens() {
        let Ok(dir) = std::env::var("RUDA_SHOTS") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let platform: std::rc::Rc<dyn gpui::Platform> = std::rc::Rc::new(
            gpui::VisualTestPlatform::new(gpui_platform::current_platform(false), 0),
        );
        let mut cx = VisualTestAppContext::with_asset_source(platform, Arc::new(Assets));
        cx.update(|cx| {
            ruda::ui::bind_keys(cx);
        });
        let store_for = |cx: &mut VisualTestAppContext, phase: Phase| {
            let (tx, _rx) = unbounded_channel();
            std::mem::forget(_rx);
            cx.new(|_| {
                let mut s = RoomStore::new(|| Duration::ZERO, tx);
                s.set_snapshot(Snapshot {
                    phase,
                    ..Snapshot::default()
                });
                s
            })
        };
        for (name, phase) in [
            ("home", Phase::Home),
            ("room", Phase::Room(room(false))),
            ("room-sharing", Phase::Room(room(true))),
            ("room-remote-share", Phase::Room(room_with_remote_share())),
        ] {
            let store = store_for(&mut cx, phase);
            shoot(&mut cx, &dir, name, 960., 640., |_, cx| {
                cx.new(|cx| RudaApp::new(store, Some("Ana".into()), None, cx))
            });
        }
        let store = store_for(&mut cx, Phase::Home);
        let app = cx.new(|cx| RudaApp::new(store, Some("Ana".into()), None, cx));
        shoot(&mut cx, &dir, "settings", 760., 560., |_, cx| {
            cx.new(|cx| SettingsView::new(app, "Ana".into(), None, cx))
        });
    }
}
