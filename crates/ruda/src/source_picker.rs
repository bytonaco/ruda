//! Picking a Source: the system picker on macOS, Rudá's own grid of
//! Displays and windows with live thumbnails on Windows.

use ruda_media::Source;
use std::sync::Arc;

/// The OS has a picker of its own that returns one Display or window
/// (`SCContentSharingPicker`), so Rudá draws no grid.
pub const SYSTEM_PICKER: bool = cfg!(target_os = "macos");

/// Thumbnails are this wide at most, in pixels.
pub const THUMB_WIDTH: u32 = 240;

/// A Source for the grid, with its latest picture.
#[derive(Clone)]
pub struct GridItem {
    pub source: Source,
    pub thumb: Option<Arc<gpui::RenderImage>>,
}

/// Opens the system picker. `done` gets the pick, `None` if cancelled; it
/// runs on the main thread. Returns `false` when this OS has no system
/// picker or it could not open (then `done` never runs).
pub fn open_system(done: impl FnOnce(Option<Source>) + Send + 'static) -> bool {
    #[cfg(target_os = "macos")]
    {
        ruda_capture::macos::picker::pick(move |result| done(result.ok().flatten())).is_ok()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = done;
        false
    }
}

/// Every Display and window to show in the grid, with a picture of each.
/// Slow (it draws each window): call it off the main thread.
pub fn grid_items() -> Vec<GridItem> {
    #[cfg(target_os = "windows")]
    {
        use ruda_capture::windows::{list_sources, thumbnail};
        let Ok(sources) = list_sources() else {
            return Vec::new();
        };
        sources
            .into_iter()
            .map(|source| {
                let thumb = thumbnail(&source, THUMB_WIDTH).and_then(|t| {
                    // GPUI's `RenderImage` holds BGRA bytes in an `RgbaImage`.
                    let buffer = image::RgbaImage::from_raw(t.width, t.height, t.bgra)?;
                    Some(Arc::new(gpui::RenderImage::new(vec![image::Frame::new(
                        buffer,
                    )])))
                });
                GridItem { source, thumb }
            })
            .collect()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}
