//! Velopack wiring: install/uninstall hooks and the GitHub update source.
//! The background checker and the apply step; when to do them is decided
//! in [`crate::update_policy`].

#[cfg(windows)]
use crate::link;
use crate::update_policy::{self, Apply, Schedule, Step, Trigger};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;
use velopack::{UpdateCheck, UpdateManager, VelopackApp, VelopackAsset, sources::GithubSource};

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

/// Where the on/off choice lives: beside the Profile.
pub fn settings_path() -> Option<PathBuf> {
    crate::profile::default_path().map(|p| p.with_file_name("auto-update"))
}

/// A downloaded update: its version, and the package to hand Velopack
/// (absent only in tests).
type Downloaded = (String, Option<VelopackAsset>);

/// Background update state shared by the checker thread and the UI.
#[derive(Clone)]
pub struct Updater {
    inner: Arc<Inner>,
}

struct Inner {
    enabled: AtomicBool,
    settings: Option<PathBuf>,
    ready: Mutex<Option<Downloaded>>,
    applied: AtomicBool,
}

impl gpui::Global for Updater {}

impl Updater {
    /// No checker running; `start` adds it.
    pub fn new(settings: Option<PathBuf>) -> Self {
        let enabled = settings.as_deref().is_none_or(update_policy::load_enabled);
        Updater {
            inner: Arc::new(Inner {
                enabled: AtomicBool::new(enabled),
                settings,
                ready: Mutex::new(None),
                applied: AtomicBool::new(false),
            }),
        }
    }

    /// Checks at launch and every 6 h on a background thread, downloading
    /// what it finds. Does nothing when not installed by Velopack.
    pub fn start(settings: Option<PathBuf>, origin: Instant) -> Self {
        let updater = Self::new(settings);
        let worker = updater.clone();
        if let Some(manager) = manager() {
            std::thread::Builder::new()
                .name("ruda-update".into())
                .spawn(move || worker.run(&manager, origin))
                .ok();
        }
        updater
    }

    fn run(&self, manager: &UpdateManager, origin: Instant) {
        let mut schedule = Schedule::default();
        loop {
            let step = schedule.next(
                origin.elapsed(),
                self.enabled(),
                self.ready_version().is_some(),
            );
            match step {
                Step::Wait(d) => std::thread::sleep(d),
                Step::Check => {
                    schedule.checked(origin.elapsed());
                    if let Some(found) = fetch(manager) {
                        *self.ready() = Some(found);
                    }
                }
            }
        }
    }

    /// The downloaded update. A panic while it was held leaves nothing
    /// half-written, so a poisoned lock is still read.
    fn ready(&self) -> MutexGuard<'_, Option<Downloaded>> {
        self.inner
            .ready
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn enabled(&self) -> bool {
        self.inner.enabled.load(Ordering::Relaxed)
    }

    /// Turns every update check on or off, and remembers it.
    pub fn set_enabled(&self, on: bool) {
        self.inner.enabled.store(on, Ordering::Relaxed);
        if let Some(path) = &self.inner.settings
            && let Err(e) = update_policy::save_enabled(path, on)
        {
            eprintln!("could not save the update setting: {e}");
        }
    }

    /// The version downloaded and waiting for a restart.
    pub fn ready_version(&self) -> Option<String> {
        let ready = self.ready();
        ready.as_ref().map(|r| r.0.clone())
    }

    /// Marks an update as downloaded.
    pub fn mark_ready(&self, version: &str) {
        *self.ready() = Some((version.to_string(), None));
    }

    /// Hands the downloaded update to Velopack's updater, which waits for
    /// this process to exit. Returns whether the app should exit now.
    pub fn apply(&self, trigger: Trigger) -> bool {
        let Some(how) = update_policy::apply_for(trigger) else {
            return false;
        };
        let Some((_, asset)) = self.ready().clone() else {
            return false;
        };
        if self.inner.applied.swap(true, Ordering::Relaxed) {
            return false;
        }
        let restart = how == Apply::RestartNow;
        if let (Some(asset), Some(manager)) = (asset, manager())
            && let Err(e) = manager.wait_exit_then_apply_updates(
                &asset,
                !restart,
                restart,
                Vec::<String>::new(),
            )
        {
            eprintln!("could not apply the update: {e}");
            self.inner.applied.store(false, Ordering::Relaxed);
            return false;
        }
        restart
    }
}

/// Looks for an update and downloads it.
fn fetch(manager: &UpdateManager) -> Option<Downloaded> {
    let UpdateCheck::UpdateAvailable(info) = manager.check_for_updates().ok()? else {
        return None;
    };
    manager.download_updates(&info, None).ok()?;
    let asset = info.TargetFullRelease.clone();
    Some((asset.Version.clone(), Some(asset)))
}
