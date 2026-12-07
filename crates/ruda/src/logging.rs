//! `tracing` to a rolling file on this device. Nothing is sent anywhere:
//! the log is for the user to read or attach to a bug report themselves.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{Builder, Rotation};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Registry, fmt, reload};

/// Daily files kept before the oldest goes.
const KEEP_FILES: usize = 7;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    pub const ALL: [LogLevel; 5] = [
        LogLevel::Error,
        LogLevel::Warn,
        LogLevel::Info,
        LogLevel::Debug,
        LogLevel::Trace,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
            LogLevel::Trace => "trace",
        }
    }

    fn filter(self) -> LevelFilter {
        match self {
            LogLevel::Error => LevelFilter::ERROR,
            LogLevel::Warn => LevelFilter::WARN,
            LogLevel::Info => LevelFilter::INFO,
            LogLevel::Debug => LevelFilter::DEBUG,
            LogLevel::Trace => LevelFilter::TRACE,
        }
    }
}

impl FromStr for LogLevel {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        LogLevel::ALL
            .into_iter()
            .find(|l| l.as_str() == s.trim())
            .ok_or(())
    }
}

/// The log folder: beside the Profile.
pub fn log_dir(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("logs")
}

fn level_path(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("log-level")
}

/// The saved level; `Info` when none or unreadable.
pub fn load_level(profile_path: &Path) -> LogLevel {
    std::fs::read_to_string(level_path(profile_path))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_default()
}

pub fn save_level(profile_path: &Path, level: LogLevel) -> std::io::Result<()> {
    if let Some(dir) = profile_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(level_path(profile_path), level.as_str())
}

type Handle = reload::Handle<LevelFilter, Registry>;

static LEVEL: OnceLock<Handle> = OnceLock::new();

/// Starts logging to a daily rolling file in `dir`. Keep the guard for the
/// life of the app: dropping it flushes and stops the writer. `None` if the
/// folder or the global subscriber is not available.
pub fn init(dir: &Path, level: LogLevel) -> Option<WorkerGuard> {
    std::fs::create_dir_all(dir).ok()?;
    let file = Builder::new()
        .rotation(Rotation::DAILY)
        .filename_prefix("ruda")
        .filename_suffix("log")
        .max_log_files(KEEP_FILES)
        .build(dir)
        .ok()?;
    let (writer, guard) = tracing_appender::non_blocking(file);
    let (filter, handle) = reload::Layer::new(level.filter());
    Registry::default()
        .with(filter)
        .with(fmt::layer().with_writer(writer).with_ansi(false))
        .try_init()
        .ok()?;
    let _ = LEVEL.set(handle);
    Some(guard)
}

/// Changes the level of the running log.
pub fn set_level(level: LogLevel) {
    if let Some(handle) = LEVEL.get() {
        let _ = handle.reload(level.filter());
    }
}

/// The end of the newest log file, for the diagnostics report.
pub fn latest_log(dir: &Path) -> Option<String> {
    let newest = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
        .max_by_key(|e| e.file_name())?;
    let text = String::from_utf8_lossy(&std::fs::read(newest.path()).ok()?).into_owned();
    Some(crate::diagnostics::tail(&text, TAIL_BYTES).to_string())
}

/// How much of the log the report carries.
pub const TAIL_BYTES: usize = 8 * 1024;
