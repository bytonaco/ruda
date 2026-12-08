//! Real per-app list and per-app tap. Run with `cargo test -p ruda-capture
//! --features hw -- --ignored`.
#![cfg(all(feature = "hw", any(target_os = "macos", target_os = "windows")))]

use ruda_capture::audio::AudioCapture;
use ruda_capture::audio_apps::PerAppCapture;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
fn apps() -> Vec<ruda_capture::audio_apps::App> {
    ruda_capture::macos::audio_apps::list_apps()
}

#[cfg(target_os = "windows")]
fn apps() -> Vec<ruda_capture::audio_apps::App> {
    ruda_capture::windows::audio_apps::list_apps().expect("listing apps")
}

#[test]
#[ignore = "hw: reads the real process table"]
fn lists_apps_with_windows_and_never_this_process() {
    let apps = apps();
    for app in &apps {
        eprintln!(
            "{} [{}] pids {:?} window {} playing {}",
            app.name, app.key.0, app.pids, app.has_window, app.playing
        );
        assert!(!app.pids.contains(&std::process::id()));
    }
}

#[test]
#[ignore = "hw: needs audio capture permission; plays nothing itself"]
fn taps_every_listed_app_without_failing() {
    let keys = apps().into_iter().map(|a| a.key).collect();
    #[cfg(target_os = "macos")]
    let platform = ruda_capture::macos::audio_apps::MacApps;
    #[cfg(target_os = "windows")]
    let platform = ruda_capture::windows::audio_apps::WindowsApps;
    let mut capture = PerAppCapture::new(platform, keys, std::process::id());
    let start = Instant::now();
    let mut samples = 0;
    while start.elapsed() < Duration::from_secs(2) {
        for chunk in capture.poll(start.elapsed()).expect("per-app poll") {
            samples += chunk.samples.len();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    eprintln!("{samples} samples in 2 s");
}
