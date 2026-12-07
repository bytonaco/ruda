//! The rolling file log. Its own test binary: tracing's global subscriber
//! can be set once per process.

use ruda::logging::{self, LogLevel};

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("ruda-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn events_go_to_a_file_at_the_chosen_level_and_the_level_changes_live() {
    let d = dir("log");
    let guard = logging::init(&d, LogLevel::Info).expect("log file opens");
    tracing::info!("first-visible");
    tracing::debug!("hidden-at-info");
    logging::set_level(LogLevel::Debug);
    tracing::debug!("visible-at-debug");
    drop(guard);
    let text = logging::latest_log(&d).expect("a log file exists");
    assert!(text.contains("first-visible"), "{text}");
    assert!(text.contains("visible-at-debug"), "{text}");
    assert!(!text.contains("hidden-at-info"), "{text}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn level_is_saved_beside_the_profile_and_defaults_to_info() {
    let d = dir("level");
    let profile = d.join("profile-name");
    assert_eq!(logging::load_level(&profile), LogLevel::Info);
    logging::save_level(&profile, LogLevel::Trace).unwrap();
    assert_eq!(logging::load_level(&profile), LogLevel::Trace);
    // An unreadable value falls back rather than failing.
    std::fs::write(d.join("log-level"), "loud").unwrap();
    assert_eq!(logging::load_level(&profile), LogLevel::Info);
    assert_eq!(logging::log_dir(&profile), d.join("logs"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn level_names_round_trip() {
    for level in LogLevel::ALL {
        assert_eq!(level.as_str().parse::<LogLevel>(), Ok(level));
    }
}
