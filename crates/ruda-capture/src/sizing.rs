//! Sizes of a capture frame pool and of the textures read from it.
//!
//! Windows.Graphics.Capture clips content larger than the pool's frame
//! size, and `Recreate` is the documented way to change it. Until frames
//! of the new size arrive, a frame may be smaller than the content size
//! it reports.

/// The size to `Recreate` a frame pool at, if `content` no longer matches
/// `pool`. Never zero: a minimised window may report an empty size.
pub fn pool_size_for(pool: (u32, u32), content: (u32, u32)) -> Option<(u32, u32)> {
    let want = (content.0.max(1), content.1.max(1));
    (want != pool).then_some(want)
}

/// The part of a `texture`-sized frame that holds picture: `content`
/// cut to the texture, so a conversion never reads outside it.
pub fn readable_input(content: (u32, u32), texture: (u32, u32)) -> (u32, u32) {
    (
        content.0.min(texture.0).max(1),
        content.1.min(texture.1).max(1),
    )
}
