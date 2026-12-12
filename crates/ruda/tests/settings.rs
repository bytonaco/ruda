//! The Profile form: first-run card and settings window.

use gpui::{AppContext, Modifiers, TestAppContext};
use ruda::avatar;
use ruda::state::{Intent, Phase, RoomStore, Snapshot};
use ruda::ui::{RudaApp, SettingsView};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn store(cx: &mut TestAppContext) -> (gpui::Entity<RoomStore>, UnboundedReceiver<Intent>) {
    let (tx, rx) = unbounded_channel();
    let store = cx.new(|_| {
        let mut s = RoomStore::new(|| Duration::ZERO, tx);
        s.set_snapshot(Snapshot {
            phase: Phase::Home,
            ..Snapshot::default()
        });
        s
    });
    (store, rx)
}

fn sent(rx: &mut UnboundedReceiver<Intent>) -> Vec<Intent> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("ruda-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[gpui::test]
fn first_run_saves_name_and_avatar_to_files_and_tells_the_driver(cx: &mut TestAppContext) {
    let (store, mut rx) = store(cx);
    let path = dir("first-run").join("profile-name");
    let p = path.clone();
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, None, Some(p), cx));
    assert_eq!(
        app.read_with(cx, |a, _| a.profile_name().map(String::from)),
        None
    );
    let jpeg = avatar::solid([10, 20, 30]);
    app.update(cx, |a, cx| {
        a.save_profile(" Ana\u{202E}\n".into(), Some(jpeg.clone()), cx)
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "Ana");
    assert_eq!(ruda::profile::load_avatar(&path), Some(jpeg.clone()));
    assert_eq!(
        sent(&mut rx),
        [Intent::SetProfile {
            name: "Ana".into(),
            avatar: Some(jpeg)
        }]
    );
    // A blank name is never saved.
    app.update(cx, |a, cx| a.save_profile(" \n".into(), None, cx));
    assert!(sent(&mut rx).is_empty());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[gpui::test]
fn the_saved_avatar_is_loaded_back(cx: &mut TestAppContext) {
    let d = dir("reload");
    let path = d.join("profile-name");
    let jpeg = avatar::solid([1, 2, 3]);
    ruda::profile::save(&path, "Ana").unwrap();
    ruda::profile::save_avatar(&path, Some(&jpeg)).unwrap();
    assert_eq!(ruda::profile::load_avatar(&path), Some(jpeg));
    // A damaged file is ignored, not trusted.
    std::fs::write(d.join("avatar.jpg"), b"junk").unwrap();
    assert_eq!(ruda::profile::load_avatar(&path), None);
    ruda::profile::save_avatar(&path, None).unwrap();
    ruda::profile::save_avatar(&path, None).unwrap();
    let _ = std::fs::remove_dir_all(&d);
    let _ = cx;
}

#[gpui::test]
fn settings_save_sends_the_edited_profile(cx: &mut TestAppContext) {
    let (store, mut rx) = store(cx);
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), None, cx));
    let a = app.clone();
    let (settings, cx) = cx.add_window_view(|_, cx| SettingsView::new(a, "Ana".into(), None, cx));
    let form = settings.read_with(cx, |s, _| s.form().clone());
    form.update(cx, |f, cx| f.set_colour(3, cx));
    cx.run_until_parked();
    let bounds = cx.debug_bounds("save-profile").expect("save button");
    cx.simulate_click(bounds.center(), Modifiers::none());
    let intents = sent(&mut rx);
    assert_eq!(
        intents,
        [Intent::SetProfile {
            name: "Ana".into(),
            avatar: Some(avatar::solid(avatar::PALETTE[3])),
        }]
    );
    assert_eq!(
        app.read_with(cx, |a, _| a.profile_name().map(String::from)),
        Some("Ana".into())
    );
}

#[gpui::test]
fn a_picked_file_that_is_not_an_image_leaves_the_avatar_alone(cx: &mut TestAppContext) {
    let (store, _rx) = store(cx);
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), None, cx));
    let (settings, cx) = cx.add_window_view(|_, cx| SettingsView::new(app, "Ana".into(), None, cx));
    let form = settings.read_with(cx, |s, _| s.form().clone());
    assert!(!form.update(cx, |f, cx| f.set_image(b"not an image", cx)));
    assert!(form.read_with(cx, |f, _| f.avatar().is_none() && f.image_error()));
}

#[gpui::test]
fn the_log_level_is_chosen_in_advanced_settings_and_kept(cx: &mut TestAppContext) {
    use ruda::logging::LogLevel;
    let (store, _rx) = store(cx);
    let path = dir("log-level").join("profile-name");
    let p = path.clone();
    let (app, cx) =
        cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), Some(p), cx));
    assert_eq!(app.read_with(cx, |a, _| a.log_level()), LogLevel::Info);
    let a = app.clone();
    let (_settings, cx) = cx.add_window_view(|_, cx| SettingsView::new(a, "Ana".into(), None, cx));
    cx.run_until_parked();
    let bounds = cx.debug_bounds("log-level-debug").expect("level button");
    cx.simulate_click(bounds.center(), Modifiers::none());
    assert_eq!(app.read_with(cx, |a, _| a.log_level()), LogLevel::Debug);
    assert_eq!(ruda::logging::load_level(&path), LogLevel::Debug);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[gpui::test]
fn settings_copy_diagnostics_puts_the_report_on_the_clipboard(cx: &mut TestAppContext) {
    let (store, _rx) = store(cx);
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), None, cx));
    let (_settings, cx) =
        cx.add_window_view(|_, cx| SettingsView::new(app, "Ana".into(), None, cx));
    cx.run_until_parked();
    let bounds = cx.debug_bounds("copy-diagnostics").expect("copy button");
    cx.simulate_click(bounds.center(), Modifiers::none());
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(copied.contains("Log level: info"), "{copied}");
}

#[gpui::test]
fn settings_scrolls_with_a_scrollbar_at_its_default_size(cx: &mut TestAppContext) {
    let (store, _rx) = store(cx);
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), None, cx));
    let a = app.clone();
    let (settings, cx) = cx.add_window_view(|_, cx| SettingsView::new(a, "Ana".into(), None, cx));
    cx.simulate_resize(gpui::size(gpui::px(760.), gpui::px(560.)));
    cx.run_until_parked();
    cx.update(|w, _| w.refresh());
    cx.run_until_parked();
    // The content is taller than the window, so a thumb shows.
    assert!(settings.read_with(cx, |s, _| s.content_height()) > 560.);
    let thumb = cx
        .debug_bounds("settings-scrollbar-thumb")
        .expect("a scrollbar thumb");
    assert!(thumb.size.height < gpui::px(560.));
    // Clicking low on the bar scrolls the content down.
    let bar_x = thumb.center().x;
    cx.simulate_click(gpui::point(bar_x, gpui::px(550.)), Modifiers::none());
    cx.run_until_parked();
    let after = cx
        .debug_bounds("settings-scrollbar-thumb")
        .expect("thumb after scroll");
    assert!(after.origin.y > thumb.origin.y);
}
