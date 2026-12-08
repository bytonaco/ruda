//! How a Viewer gets a decoded frame on screen (ADR 0002).
//!
//! A frame decoded on the device the UI renders with, into a texture the
//! renderer can sample, is drawn with no copy. Any other frame is read back
//! to memory and drawn with `img()`: the fallback behind the render seam.

/// How one decoded frame is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Present {
    /// The decoder's own texture is drawn by the renderer.
    ZeroCopy,
    /// The frame is read back to memory and drawn as an image.
    Readback,
}

/// How a frame is drawn, given whether it was decoded on the renderer's
/// device and whether its texture is NV12 the renderer can sample.
pub fn present(on_render_device: bool, sampleable_nv12: bool) -> Present {
    if on_render_device && sampleable_nv12 {
        Present::ZeroCopy
    } else {
        Present::Readback
    }
}

/// Whether a decoder must reopen on the renderer's device: the renderer
/// has a device and it is not the decoder's (first use, or a device loss
/// made the renderer replace it).
pub fn must_move<D: PartialEq>(decoder: &D, render: Option<&D>) -> bool {
    render.is_some_and(|render| render != decoder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sampleable_frame_on_the_render_device_is_drawn_with_no_copy() {
        assert_eq!(present(true, true), Present::ZeroCopy);
    }

    #[test]
    fn a_frame_on_another_device_is_read_back() {
        assert_eq!(present(false, true), Present::Readback);
    }

    #[test]
    fn a_texture_the_renderer_cannot_sample_is_read_back() {
        assert_eq!(present(true, false), Present::Readback);
    }

    #[test]
    fn a_decoder_on_the_render_device_stays() {
        assert!(!must_move(&1, Some(&1)));
    }

    #[test]
    fn a_decoder_moves_when_the_renderer_replaced_its_device() {
        assert!(must_move(&1, Some(&2)));
    }

    #[test]
    fn a_decoder_stays_when_the_renderer_has_no_device() {
        assert!(!must_move(&1, None));
    }
}
