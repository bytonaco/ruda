//! The render seam for Shares: the newest decoded frame of each watched
//! Share, and how one frame is drawn.
//!
//! On macOS a frame is an NV12 full-range `CVPixelBuffer` drawn zero-copy
//! with GPUI's `surface()`. On Windows, GPUI has no `surface()` path, so each
//! frame comes with a BGRA readback drawn with `img()` (ADR 0002). Other
//! platforms draw nothing.

use gpui::{AnyElement, App, RenderImage, div, prelude::*};
use ruda_media::GpuFrame;
use ruda_proto::ShareId;
use std::collections::BTreeMap;
use std::sync::Arc;

/// One Share's newest frame, and its `img()` image where it has one.
struct Shown {
    frame: GpuFrame,
    image: Option<Arc<RenderImage>>,
}

/// Frames to show, newest per Share. Each decode thread's wake lands here
/// on the main thread.
#[derive(Default)]
pub struct Video {
    frames: BTreeMap<ShareId, Shown>,
}

impl Video {
    pub fn show(&mut self, share_id: ShareId, mut frame: GpuFrame, cx: &mut App) {
        let image = cpu_image(&mut frame);
        let old = self.frames.insert(share_id, Shown { frame, image });
        free(old, cx);
    }

    pub fn frame(&self, share_id: ShareId) -> Option<&GpuFrame> {
        self.frames.get(&share_id).map(|s| &s.frame)
    }

    /// One Share's newest frame, filling its parent.
    pub fn picture(&self, share_id: ShareId) -> Option<AnyElement> {
        let shown = self.frames.get(&share_id)?;
        Some(match &shown.image {
            Some(image) => gpui::img(image.clone())
                .size_full()
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element(),
            None => surface(&shown.frame),
        })
    }

    /// Drops frames of Shares no longer watched.
    pub fn retain(&mut self, watched: impl Fn(ShareId) -> bool, cx: &mut App) {
        let gone: Vec<ShareId> = self
            .frames
            .keys()
            .copied()
            .filter(|id| !watched(*id))
            .collect();
        for id in gone {
            free(self.frames.remove(&id), cx);
        }
    }
}

/// Keeps a Rudá window out of every screen capture, Shares included
/// (macOS leaves Rudá out through its capture filter instead).
#[cfg(target_os = "windows")]
pub fn exclude_from_capture(window: &gpui::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // The trait's handle, not GPUI's own `Window::window_handle`.
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(win32) = handle.as_raw()
        && let Err(e) = ruda_capture::windows::exclude_window(win32.hwnd.get())
    {
        eprintln!("could not exclude the window from capture: {e}");
    }
}

#[cfg(not(target_os = "windows"))]
pub fn exclude_from_capture(_: &gpui::Window) {}

/// Frees a replaced frame's image from GPUI's sprite atlas.
fn free(shown: Option<Shown>, cx: &mut App) {
    if let Some(image) = shown.and_then(|s| s.image) {
        cx.drop_image(image, None);
    }
}

/// Moves a frame's BGRA readback into an image `img()` can draw.
#[cfg(target_os = "windows")]
fn cpu_image(frame: &mut GpuFrame) -> Option<Arc<RenderImage>> {
    let cpu = frame.as_native_mut()?.image.take()?;
    let cpu = Arc::try_unwrap(cpu).unwrap_or_else(|shared| (*shared).clone());
    // GPUI's `RenderImage` holds BGRA bytes in an `RgbaImage`.
    let buffer = image::RgbaImage::from_raw(cpu.width, cpu.height, cpu.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

#[cfg(not(target_os = "windows"))]
fn cpu_image(_: &mut GpuFrame) -> Option<Arc<RenderImage>> {
    None
}

/// One frame, filling its parent.
pub fn surface(frame: &GpuFrame) -> AnyElement {
    #[cfg(target_os = "macos")]
    let native = frame.as_native();
    #[cfg(not(target_os = "macos"))]
    let native: Option<&()> = {
        let _ = frame;
        None
    };
    match native {
        #[cfg(target_os = "macos")]
        Some(frame) => gpui::surface(frame.buffer.retained())
            .size_full()
            .into_any_element(),
        _ => div().size_full().into_any_element(),
    }
}
