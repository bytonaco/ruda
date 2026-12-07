//! Zed One Dark, as prototype variant A uses it (#14).

use gpui::{Hsla, Pixels, Rgba, px, rgb};

/// Window background.
pub fn surface() -> Rgba {
    rgb(0x282c33)
}

/// Sidebars and cards.
pub fn elevated() -> Rgba {
    rgb(0x2f343e)
}

/// Fields and hovered controls.
pub fn raised() -> Rgba {
    rgb(0x3b414d)
}

pub fn border() -> Rgba {
    rgb(0x464b57)
}

/// The primary action.
pub fn accent() -> Rgba {
    rgb(0x74ade8)
}

/// Live sharing and leaving.
pub fn danger() -> Rgba {
    rgb(0xd07277)
}

pub fn text() -> Rgba {
    rgb(0xdce0e5)
}

pub fn muted() -> Rgba {
    rgb(0xa9afbc)
}

pub fn placeholder() -> Hsla {
    rgb(0x878a98).into()
}

/// Text on the accent fill.
pub fn on_accent() -> Rgba {
    rgb(0x1f2329)
}

/// The dense base size.
pub fn text_size() -> Pixels {
    px(13.)
}

pub fn small_size() -> Pixels {
    px(12.)
}

pub fn title_size() -> Pixels {
    px(15.)
}
