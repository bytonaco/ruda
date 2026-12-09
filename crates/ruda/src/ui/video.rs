//! The render seam for Shares: the newest decoded frame of each watched
//! Share, and how one frame is drawn.
//!
//! On macOS a frame is an NV12 full-range `CVPixelBuffer` drawn zero-copy
//! with GPUI's `surface()`. On Windows a frame is an NV12 `ID3D11Texture2D`
//! decoded on GPUI's own device and drawn zero-copy with the patched
//! `surface()` (ADR 0002); a frame that can't be drawn that way comes with
//! a BGRA readback, drawn with `img()`: the CPU fallback. Until the patched
//! GPUI is pinned, the Windows zero-copy path is built only with
//! `--cfg ruda_zero_copy`. Other platforms draw nothing.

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

/// Lends decode the device GPUI renders with, so decoded textures are
/// drawn with no copy. Call before any Share is watched.
#[cfg(all(target_os = "windows", ruda_zero_copy))]
pub fn lend_render_device() {
    ruda_capture::windows::set_render_device(|| gpui_windows::d3d11_device().map(|(d, _)| d));
}

/// Without the patched GPUI, decode keeps its own device and every frame
/// is read back for `img()`.
#[cfg(not(all(target_os = "windows", ruda_zero_copy)))]
pub fn lend_render_device() {}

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
    #[cfg(any(target_os = "macos", all(target_os = "windows", ruda_zero_copy)))]
    let native = frame.as_native();
    #[cfg(not(any(target_os = "macos", all(target_os = "windows", ruda_zero_copy))))]
    let native: Option<&()> = {
        let _ = frame;
        None
    };
    match native {
        #[cfg(target_os = "macos")]
        Some(frame) => gpui::surface(frame.buffer.retained())
            .size_full()
            .into_any_element(),
        #[cfg(all(target_os = "windows", ruda_zero_copy))]
        Some(frame) => {
            let (w, h) = frame.texture.size;
            gpui::surface(gpui::D3D11Surface {
                texture: frame.texture.texture.clone(),
                // One mip level, so the subresource is the array slice.
                array_slice: frame.texture.subresource,
                size: gpui::size(gpui::DevicePixels(w as i32), gpui::DevicePixels(h as i32)),
            })
            .size_full()
            .into_any_element()
        }
        _ => div().size_full().into_any_element(),
    }
}
