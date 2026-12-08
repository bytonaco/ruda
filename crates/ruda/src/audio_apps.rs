//! The apps a Sharer can pick for per-app audio, from the platform's
//! process table. Slow-ish (it walks every process): call it off the main
//! thread.

use ruda_capture::audio_apps::App;

/// Apps with a window or playing sound, helpers folded in, Rudá left out.
pub fn running_apps() -> Vec<App> {
    #[cfg(target_os = "macos")]
    {
        ruda_capture::macos::audio_apps::list_apps()
    }
    #[cfg(target_os = "windows")]
    {
        ruda_capture::windows::audio_apps::list_apps().unwrap_or_default()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Vec::new()
    }
}
