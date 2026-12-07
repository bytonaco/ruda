//! Auto-update in the UI: the quiet restart indicator and the settings
//! toggle.

use gpui::{AppContext, Modifiers, TestAppContext};
use ruda::state::{Intent, Phase, RoomStore, Snapshot};
use ruda::ui::{RudaApp, SettingsView};
use ruda::update::Updater;
use ruda::update_policy::{self, Trigger};
use std::time::Duration;
use tokio::sync::mpsc::unbounded_channel;

fn app(cx: &mut TestAppContext) -> gpui::Entity<RoomStore> {
    let (tx, rx) = unbounded_channel::<Intent>();
    std::mem::forget(rx);
    cx.new(|_| {
        let mut s = RoomStore::new(|| Duration::ZERO, tx);
        s.set_snapshot(Snapshot {
            phase: Phase::Home,
            ..Snapshot::default()
        });
        s
    })
}

fn path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("ruda-{name}-{}", std::process::id()))
}

#[gpui::test]
fn the_indicator_shows_only_once_an_update_is_downloaded(cx: &mut TestAppContext) {
    let updater = Updater::new(None);
    cx.update(|cx| cx.set_global(updater.clone()));
    let store = app(cx);
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), None, cx));
    assert_eq!(app.read_with(cx, |a, cx| a.update_indicator(cx)), None);
    assert!(cx.debug_bounds("restart-to-update").is_none());
    updater.mark_ready("0.2.0");
    app.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(
        app.read_with(cx, |a, cx| a.update_indicator(cx)).as_deref(),
        Some("Restart to update")
    );
    assert!(cx.debug_bounds("restart-to-update").is_some());
}

#[gpui::test]
fn a_background_trigger_never_applies_the_update(cx: &mut TestAppContext) {
    let updater = Updater::new(None);
    updater.mark_ready("0.2.0");
    assert!(!updater.apply(Trigger::Background));
    assert_eq!(updater.ready_version().as_deref(), Some("0.2.0"));
    // The user's own click restarts; quitting only schedules the update.
    assert!(updater.apply(Trigger::Click));
    let _ = cx;
}

#[gpui::test]
fn the_settings_toggle_turns_checks_off_and_remembers_it(cx: &mut TestAppContext) {
    let file = path("update-toggle");
    let _ = std::fs::remove_file(&file);
    let updater = Updater::new(Some(file.clone()));
    cx.update(|cx| cx.set_global(updater.clone()));
    let store = app(cx);
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), None, cx));
    let (settings, cx) = cx.add_window_view(|_, cx| SettingsView::new(app, "Ana".into(), None, cx));
    assert!(settings.read_with(cx, |s, cx| s.auto_update(cx)));
    let bounds = cx
        .debug_bounds("toggle-auto-update")
        .expect("toggle button");
    cx.simulate_click(bounds.center(), Modifiers::none());
    assert!(!settings.read_with(cx, |s, cx| s.auto_update(cx)));
    assert!(!updater.enabled());
    assert!(!update_policy::load_enabled(&file));
    let _ = std::fs::remove_file(&file);
}
