//! Thin platform wrapper for capture. Platform modules are cfg-gated.

#[cfg(feature = "fake")]
pub mod fake;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

/// Failures reported by the platform backend.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("backend failure: {0}")]
    Backend(String),
}
