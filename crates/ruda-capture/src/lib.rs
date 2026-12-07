//! Thin platform wrapper for capture. Platform modules are cfg-gated.

#[cfg(feature = "fake")]
pub mod fake;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod pace;
#[cfg(target_os = "windows")]
pub mod windows;

use std::time::Duration;

/// Failures reported by the platform backend.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("backend failure: {0}")]
    Backend(String),
}

/// One captured frame as a native GPU handle. There is no cross-platform
/// pixel type; platform handles join as cfg-gated variants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuFrame {
    /// No pixels: just enough to trace a frame end to end.
    #[cfg(feature = "fake")]
    Fake { frame_id: u64, capture_ts_us: u64 },
    /// An NV12 full-range `CVPixelBuffer` (macOS) or D3D11 texture
    /// (Windows).
    #[cfg(target_os = "macos")]
    Native(macos::Frame),
    #[cfg(target_os = "windows")]
    Native(windows::Frame),
}

/// A running capture of one Source.
pub trait Capture: Send {
    /// Source size in pixels.
    fn size(&self) -> (u32, u32);
    /// The newest frame captured since the last poll, if any. Older ones
    /// are dropped: latency beats completeness. `now` is the pipeline clock.
    fn poll(&mut self, now: Duration) -> Result<Option<GpuFrame>, Error>;
}
