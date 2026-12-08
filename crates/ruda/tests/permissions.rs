//! The capture permission primer: shown once, before the first Share, on
//! platforms that ask for permission; remembered beside the Profile.

use ruda::permissions::{self, PRIMER_SETTINGS_URL};

fn temp_profile(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ruda-perm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("profile")
}

#[test]
fn the_primer_shows_until_it_was_seen_once() {
    let path = temp_profile("seen");
    assert!(!permissions::primer_seen(&path));
    permissions::save_primer_seen(&path).unwrap();
    assert!(permissions::primer_seen(&path));
}

#[test]
fn the_primer_is_due_only_where_the_os_asks_and_only_once() {
    assert!(permissions::primer_due(true, false));
    assert!(!permissions::primer_due(true, true));
    assert!(!permissions::primer_due(false, false));
}

#[test]
fn the_primer_links_to_screen_and_system_audio_recording_settings() {
    assert!(PRIMER_SETTINGS_URL.starts_with("x-apple.systempreferences:"));
    assert!(PRIMER_SETTINGS_URL.ends_with("Privacy_ScreenCapture"));
}
