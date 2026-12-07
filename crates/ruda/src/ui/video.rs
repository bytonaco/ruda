//! The render seam for Shares: the newest decoded frame of each watched
//! Share, and how one frame is drawn.
//!
//! On macOS a frame is an NV12 full-range `CVPixelBuffer` drawn zero-copy
//! with GPUI's `surface()`. Other platforms draw nothing yet.

use gpui::{AnyElement, div, prelude::*};
use ruda_media::GpuFrame;
use ruda_proto::ShareId;
use std::collections::BTreeMap;

/// Frames to show, newest per Share. Each decode thread's wake lands here
/// on the main thread.
#[derive(Default)]
pub struct Video {
    frames: BTreeMap<ShareId, GpuFrame>,
}

impl Video {
    pub fn show(&mut self, share_id: ShareId, frame: GpuFrame) {
        self.frames.insert(share_id, frame);
    }

    pub fn frame(&self, share_id: ShareId) -> Option<&GpuFrame> {
        self.frames.get(&share_id)
    }

    /// Drops frames of Shares no longer watched.
    pub fn retain(&mut self, watched: impl Fn(ShareId) -> bool) {
        self.frames.retain(|id, _| watched(*id));
    }
}

/// One frame, filling its parent.
pub fn surface(frame: &GpuFrame) -> AnyElement {
    match frame {
        #[cfg(target_os = "macos")]
        GpuFrame::Native(frame) => gpui::surface(frame.buffer.retained())
            .size_full()
            .into_any_element(),
        #[allow(unreachable_patterns)]
        _ => div().size_full().into_any_element(),
    }
}
