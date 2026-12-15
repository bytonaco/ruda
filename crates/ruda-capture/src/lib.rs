//! Thin platform wrapper for capture. Platform modules are cfg-gated.

pub mod audio;
pub mod audio_apps;
#[cfg(feature = "fake")]
pub mod fake;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod pace;
pub mod sizing;
#[cfg(target_os = "windows")]
pub mod windows;

use std::time::Duration;

/// Failures reported by the platform backend.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("backend failure: {0}")]
    Backend(String),
    /// The graphics device under the capture was lost (a GPU reset or
    /// removal): capture must be recreated on a new device.
    #[error("graphics device lost: {0}")]
    DeviceLost(String),
    /// The user took away this app's right to capture the screen (macOS
    /// Screen Recording access), or a Windows capture stream failed. Final:
    /// the Share stops, with no retry.
    #[error("screen capture permission removed: {0}")]
    Revoked(String),
}

impl Error {
    pub fn is_device_lost(&self) -> bool {
        matches!(self, Error::DeviceLost(_))
    }

    /// Capture may not go on: the Share stops and the Sharer is told why.
    pub fn is_revoked(&self) -> bool {
        matches!(self, Error::Revoked(_))
    }
}

/// One captured frame as a native GPU handle. There is no cross-platform
/// pixel type; platform handles join as cfg-gated variants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuFrame {
    /// No pixels: just enough to trace a frame end to end. `picture`
    /// names what the frame shows: frames of one picture, such as a kept
    /// frame encoded again, share it.
    #[cfg(feature = "fake")]
    Fake {
        frame_id: u64,
        capture_ts_us: u64,
        picture: u64,
    },
    /// An NV12 full-range `CVPixelBuffer` (macOS) or D3D11 texture
    /// (Windows).
    #[cfg(target_os = "macos")]
    Native(macos::Frame),
    #[cfg(target_os = "windows")]
    Native(windows::Frame),
}

/// This platform's native frame.
#[cfg(target_os = "macos")]
pub type NativeFrame = macos::Frame;
#[cfg(target_os = "windows")]
pub type NativeFrame = windows::Frame;

// Which variants exist depends on the OS and the `fake` feature, so a
// match on one variant can be irrefutable or leave the rest unreachable.
// These accessors keep that one `allow` here instead of at every caller.
#[allow(unreachable_patterns, irrefutable_let_patterns)]
impl GpuFrame {
    /// The native handle; `None` for a fake frame.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn into_native(self) -> Option<NativeFrame> {
        match self {
            GpuFrame::Native(frame) => Some(frame),
            _ => None,
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn as_native(&self) -> Option<&NativeFrame> {
        match self {
            GpuFrame::Native(frame) => Some(frame),
            _ => None,
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn as_native_mut(&mut self) -> Option<&mut NativeFrame> {
        match self {
            GpuFrame::Native(frame) => Some(frame),
            _ => None,
        }
    }

    /// A fake frame's `(frame_id, capture_ts_us)`; `None` for a native one.
    #[cfg(feature = "fake")]
    pub fn as_fake(&self) -> Option<(u64, u64)> {
        match self {
            GpuFrame::Fake {
                frame_id,
                capture_ts_us,
                ..
            } => Some((*frame_id, *capture_ts_us)),
            _ => None,
        }
    }

    /// The picture a fake frame shows; `None` for a native one.
    #[cfg(feature = "fake")]
    pub fn fake_picture(&self) -> Option<u64> {
        match self {
            GpuFrame::Fake { picture, .. } => Some(*picture),
            _ => None,
        }
    }
}

impl GpuFrame {
    /// When the frame was captured, on the Sharer's pipeline clock. Decoded
    /// frames carry the stamp of the video frame header they came from.
    pub fn capture_ts_us(&self) -> u64 {
        match self {
            #[cfg(feature = "fake")]
            GpuFrame::Fake { capture_ts_us, .. } => *capture_ts_us,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            GpuFrame::Native(frame) => frame.capture_ts_us,
        }
    }

    /// The capture's count of this frame; the encoder passes it on.
    pub fn frame_id(&self) -> u64 {
        match self {
            #[cfg(feature = "fake")]
            GpuFrame::Fake { frame_id, .. } => *frame_id,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            GpuFrame::Native(frame) => frame.frame_id,
        }
    }

    /// Renumbers the frame, e.g. a kept frame encoded again.
    pub fn set_frame_id(&mut self, id: u64) {
        match self {
            #[cfg(feature = "fake")]
            GpuFrame::Fake { frame_id, .. } => *frame_id = id,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            GpuFrame::Native(frame) => frame.frame_id = id,
        }
    }

    /// Stamps a decoded frame with its capture time.
    pub fn set_capture_ts_us(&mut self, ts: u64) {
        match self {
            #[cfg(feature = "fake")]
            GpuFrame::Fake { capture_ts_us, .. } => *capture_ts_us = ts,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            GpuFrame::Native(frame) => frame.capture_ts_us = ts,
        }
    }
}

/// What a Source is: a whole Display or one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceKind {
    Display,
    Window,
}

/// What a Sharer captures: one Display or one window (never an app or a
/// region). Plain data: the picker and the grid hand it around, and the
/// platform capture turns it back into a handle.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Source {
    pub kind: SourceKind,
    /// The platform handle: `CGDirectDisplayID` or `CGWindowID` on macOS,
    /// `HMONITOR` or `HWND` on Windows.
    pub id: u64,
    /// The window title, or the Display's name.
    pub name: String,
    /// The app that owns a window.
    pub app: Option<String>,
    /// Native size in pixels.
    pub size: (u32, u32),
}

/// Whether a Source can be captured right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SourceStatus {
    #[default]
    Live,
    /// The window is minimised: no new frames until it is restored.
    Minimised,
    /// The window closed or the Display went away. Final for this capture.
    Closed,
}

/// A running capture of one Source.
pub trait Capture: Send {
    /// The size the capture delivers frames at, in pixels.
    fn size(&self) -> (u32, u32);

    /// Whether the Source can be captured now. Closed Sources stay closed.
    fn status(&mut self) -> SourceStatus {
        SourceStatus::Live
    }

    /// The Source's own size now, which differs from [`size`](Self::size)
    /// after the Source was resized or moved to a Display of another scale.
    /// Frames are scaled into `size` meanwhile.
    fn native_size(&mut self) -> (u32, u32) {
        self.size()
    }

    /// Delivers frames at `size` from now on.
    fn resize(&mut self, size: (u32, u32)) -> Result<(), Error> {
        let _ = size;
        Ok(())
    }
    /// The newest frame captured since the last poll, if any. Older ones
    /// are dropped: latency beats completeness. `now` is the pipeline clock.
    fn poll(&mut self, now: Duration) -> Result<Option<GpuFrame>, Error>;
}
