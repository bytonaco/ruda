//! When to check for updates and when an update may be applied. Pure: the
//! clock and the Room state come in as arguments, so tests need neither.

use std::path::Path;
use std::time::Duration;

/// Gap between update checks (after the one at launch).
pub const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// How often the sleeping checker wakes to re-read the toggle and clock.
/// Not an extra check: it only lets "off" and the 6 h due time take effect
/// without waking a parked thread.
pub const RECHECK: Duration = Duration::from_secs(60);

/// What the background checker does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Check,
    Wait(Duration),
}

/// When the last check ran, as an offset from the app's start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Schedule {
    last: Option<Duration>,
}

impl Schedule {
    /// A check at launch, then one every [`CHECK_EVERY`]. Nothing while
    /// updates are off or one is already downloaded and waiting.
    pub fn next(&self, now: Duration, enabled: bool, ready: bool) -> Step {
        if !enabled || ready {
            return Step::Wait(RECHECK);
        }
        match self.last {
            None => Step::Check,
            Some(last) => {
                let due = last + CHECK_EVERY;
                if now >= due {
                    Step::Check
                } else {
                    Step::Wait((due - now).min(RECHECK))
                }
            }
        }
    }

    pub fn checked(&mut self, now: Duration) {
        self.last = Some(now);
    }
}

/// What asks for a downloaded update to be applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// The user clicked "Restart to update".
    Click,
    /// The app is quitting anyway.
    Quit,
    /// Nobody asked: a timer, a finished download.
    Background,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Apply {
    /// Exit, update, start again.
    RestartNow,
    /// Update once the app has exited; do not start it.
    OnExit,
}

/// Updates are never forced: only the user's click or their own quit
/// applies one, so a Room is never left by a background restart.
pub fn apply_for(trigger: Trigger) -> Option<Apply> {
    match trigger {
        Trigger::Click => Some(Apply::RestartNow),
        Trigger::Quit => Some(Apply::OnExit),
        Trigger::Background => None,
    }
}

/// Whether update checks are on: they are, unless the file says `off`.
pub fn load_enabled(path: &Path) -> bool {
    std::fs::read_to_string(path).map_or(true, |s| s.trim() != "off")
}

pub fn save_enabled(path: &Path, enabled: bool) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, if enabled { "on" } else { "off" })
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3600;
    fn at(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    #[test]
    fn checks_at_launch() {
        assert_eq!(Schedule::default().next(at(0), true, false), Step::Check);
    }

    #[test]
    fn checks_again_six_hours_after_the_last() {
        let mut s = Schedule::default();
        s.checked(at(10));
        assert!(matches!(s.next(at(10 + 5 * H), true, false), Step::Wait(_)));
        assert_eq!(s.next(at(10 + 6 * H), true, false), Step::Check);
        assert_eq!(s.next(at(10 + 9 * H), true, false), Step::Check);
    }

    #[test]
    fn waits_no_longer_than_the_remaining_time() {
        let mut s = Schedule::default();
        s.checked(at(0));
        assert_eq!(
            s.next(at(6 * H - 5), true, false),
            Step::Wait(Duration::from_secs(5))
        );
        assert_eq!(s.next(at(H), true, false), Step::Wait(RECHECK));
    }

    #[test]
    fn off_never_checks_and_turning_on_resumes() {
        let mut s = Schedule::default();
        assert_eq!(s.next(at(0), false, false), Step::Wait(RECHECK));
        s.checked(at(0));
        assert_eq!(s.next(at(7 * H), false, false), Step::Wait(RECHECK));
        assert_eq!(s.next(at(7 * H), true, false), Step::Check);
    }

    #[test]
    fn a_downloaded_update_stops_further_checks() {
        assert_eq!(
            Schedule::default().next(at(0), true, true),
            Step::Wait(RECHECK)
        );
    }

    #[test]
    fn only_the_user_applies_an_update_never_a_background_restart() {
        assert_eq!(apply_for(Trigger::Background), None);
        assert_eq!(apply_for(Trigger::Click), Some(Apply::RestartNow));
        assert_eq!(apply_for(Trigger::Quit), Some(Apply::OnExit));
    }

    #[test]
    fn the_toggle_is_remembered_and_defaults_on() {
        let dir = std::env::temp_dir().join(format!("ruda-upd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("auto-update");
        assert!(load_enabled(&path));
        save_enabled(&path, false).unwrap();
        assert!(!load_enabled(&path));
        save_enabled(&path, true).unwrap();
        assert!(load_enabled(&path));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
