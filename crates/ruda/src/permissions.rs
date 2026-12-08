//! Capture permissions: the primer before the first Share, and where the
//! OS settings for screen and audio capture live.
//!
//! macOS asks for Screen & System Audio Recording permission (TCC) and
//! denies the audio part silently, so a primer explains both up front and
//! a "No audio? Check permissions" hint stays beside the audio switch.
//! Windows asks nothing up front.

use std::path::{Path, PathBuf};

/// macOS System Settings, Privacy & Security, Screen & System Audio
/// Recording.
pub const PRIMER_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// Windows Settings, Privacy & security, Screenshots and apps.
pub const WINDOWS_CAPTURE_SETTINGS_URL: &str = "ms-settings:privacy-graphicscaptureprogrammatic";

/// Where "Open Settings" goes after capture was taken away.
pub fn capture_settings_url() -> &'static str {
    if cfg!(target_os = "windows") {
        WINDOWS_CAPTURE_SETTINGS_URL
    } else {
        PRIMER_SETTINGS_URL
    }
}

/// Whether this OS asks for capture permission, so the primer and the
/// audio permission hint apply.
pub const fn os_asks() -> bool {
    cfg!(target_os = "macos")
}

/// Whether the primer comes before this Share: the OS asks for permission
/// and the primer was never seen.
pub fn primer_due(os_asks: bool, seen: bool) -> bool {
    os_asks && !seen
}

fn primer_path(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("capture-primer-seen")
}

/// Whether the primer was seen on this device.
pub fn primer_seen(profile_path: &Path) -> bool {
    primer_path(profile_path).exists()
}

/// Remembers that the primer was seen, beside the Profile.
pub fn save_primer_seen(profile_path: &Path) -> std::io::Result<()> {
    if let Some(dir) = profile_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(primer_path(profile_path), b"1")
}
