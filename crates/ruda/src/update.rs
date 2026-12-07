//! Velopack wiring: install/uninstall hooks and the GitHub update source.
//! The update flow itself is not built here.

#[cfg(windows)]
use crate::link;
use velopack::{UpdateManager, VelopackApp, sources::GithubSource};

pub const REPO_URL: &str = "https://github.com/joaotonaco/ruda";

/// Must run first in `main`: Velopack hook invocations exit from here.
/// The fast callbacks exist on Windows only, where they (un)register the
/// per-user `ruda://` scheme; macOS declares it in Info.plist.
pub fn run_hooks() {
    let app = VelopackApp::build();
    #[cfg(windows)]
    let app = app
        .on_after_install_fast_callback(|_| register_scheme())
        .on_after_update_fast_callback(|_| register_scheme())
        .on_before_uninstall_fast_callback(|_| link::run_registry(&link::registry_uninstall()));
    let mut app = app;
    app.run();
}

#[cfg(windows)]
fn register_scheme() {
    if let Ok(exe) = std::env::current_exe() {
        link::run_registry(&link::registry_install(&exe.to_string_lossy()));
    }
}

/// An update manager reading GitHub Releases; `None` when not installed by
/// Velopack (dev builds, portable runs).
pub fn manager() -> Option<UpdateManager> {
    UpdateManager::new(GithubSource::new(REPO_URL, None, false), None, None).ok()
}
