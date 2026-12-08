//! System sleep: which sleep the app holds off, and what happens when the
//! system sleeps anyway.
//!
//! Sharing holds off idle system and display sleep; Viewing a live Share
//! holds off display sleep; a Room Owner idle in a Room holds off idle
//! system sleep. The policy is pure ([`keep_awake`], [`SleepClock`]); the
//! platform modules hold the OS assertions and turn the OS's sleep and
//! wake notices into [`Intent::SystemSleep`] and [`Intent::SystemWake`].

use crate::state::{Intent, Phase, Snapshot};
use ruda_proto::ShareStatus;
use std::time::{Duration, SystemTime};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

/// Which idle sleep to hold off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeepAwake {
    /// The system stays up while the user is idle.
    pub system: bool,
    /// The display stays on while the user is idle.
    pub display: bool,
}

/// What to hold off, from the driver's latest snapshot.
pub fn keep_awake(snapshot: &Snapshot) -> KeepAwake {
    let Phase::Room(room) = &snapshot.phase else {
        return KeepAwake::default();
    };
    let viewing = room.shares.iter().any(|s| {
        s.watching
            && room
                .statuses
                .iter()
                .find(|(sharer, _)| *sharer == s.sharer)
                .is_none_or(|(_, status)| *status == ShareStatus::Live)
    });
    KeepAwake {
        system: room.sharing || room.owner,
        display: room.sharing || viewing,
    }
}

/// Measures how long the system slept, on the wall clock: the driver's
/// monotonic clock may stand still while asleep.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SleepClock {
    slept_at: Option<SystemTime>,
}

impl SleepClock {
    /// The system goes to sleep at `now`.
    pub fn sleep(&mut self, now: SystemTime) -> Intent {
        self.slept_at = Some(now);
        Intent::SystemSleep
    }

    /// The system woke at `now`; `None` if it was never seen going to
    /// sleep. A clock set back counts as no time asleep.
    pub fn wake(&mut self, now: SystemTime) -> Option<Intent> {
        let at = self.slept_at.take()?;
        let asleep = now.duration_since(at).unwrap_or(Duration::ZERO);
        Some(Intent::SystemWake { asleep })
    }
}

/// The OS assertions that hold sleep off. Each change reaches the OS
/// once; dropping releases everything.
#[derive(Default)]
pub struct Assertions {
    held: KeepAwake,
    #[cfg(target_os = "macos")]
    os: macos::Assertions,
    #[cfg(target_os = "windows")]
    os: windows::Assertions,
}

impl Assertions {
    pub fn set(&mut self, want: KeepAwake) {
        if want == self.held {
            return;
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.os.set(want);
        self.held = want;
    }
}

/// Sends [`Intent::SystemSleep`] and [`Intent::SystemWake`] through
/// `send` for the rest of the process's life. Call once, on the main
/// thread.
pub fn watch_sleep(send: impl Fn(Intent) + Send + Sync + 'static) {
    #[cfg(target_os = "macos")]
    macos::watch_sleep(Box::new(send));
    #[cfg(target_os = "windows")]
    windows::watch_sleep(Box::new(send));
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = send;
}

/// How the platform modules hand on a sleep or wake.
#[cfg(any(target_os = "macos", target_os = "windows"))]
type Sink = Box<dyn Fn(Intent) + Send + Sync>;

/// A platform watcher's state: where intents go and when sleep began.
#[cfg(any(target_os = "macos", target_os = "windows"))]
struct Watcher {
    send: Sink,
    clock: std::sync::Mutex<SleepClock>,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Watcher {
    fn sleeping(&self) {
        let intent = self
            .clock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sleep(SystemTime::now());
        tracing::info!("system going to sleep");
        (self.send)(intent);
    }

    fn woke(&self) {
        let intent = self
            .clock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .wake(SystemTime::now());
        if let Some(intent) = intent {
            tracing::info!("system woke: {intent:?}");
            (self.send)(intent);
        }
    }
}
