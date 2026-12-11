//! Per-app audio: which apps a Sharer can pick, and a capture of only the
//! picked apps' sound. Pure: the platform hands in its process table and
//! opens the taps, see [`AppAudio`].
//!
//! Helpers fold into their app. macOS groups processes by responsible PID
//! and bundle ID (Chrome Helper's responsible process is Chrome). Windows
//! groups by process-tree root and exe path, never exe name: a helper
//! folds into its parent while both run from the same folder, and a shared
//! runtime (WebView2) folds into the app that hosts it.

mod capture;
mod group;
mod picker;
#[cfg(test)]
mod tests;
mod types;

pub use capture::{AppAudio, PerAppCapture, RESCAN, mix};
pub use group::{group_all, group_apps};
pub use picker::{AppPicker, AppRow};
pub use types::{App, AppKey, Grouping, Process};
