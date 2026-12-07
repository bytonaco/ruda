//! Avatar images: what this Peer sends and what it accepts.
//!
//! Sending: any image the `image` crate can decode is centre-cropped to a
//! square, resized to 256x256, flattened onto white (no transparency, no
//! animation: only the first frame) and encoded as JPEG q80. Receiving:
//! the wire limits first, then a decode capped to 256x256.

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageReader, Limits, Rgb, RgbImage};
use ruda_proto::{AVATAR_SIZE, EndpointId, MAX_AVATAR_JPEG, decode_avatar_stream};
use std::io::Cursor;

const QUALITY: u8 = 80;
/// Largest source image decoded when the user picks a file.
const MAX_SOURCE_PIXELS: u32 = 8192;

/// The colours fallback avatars take, picked by EndpointId.
pub const PALETTE: [[u8; 3]; 12] = [
    [0xd0, 0x72, 0x77],
    [0xe0, 0x8a, 0x4f],
    [0xc2, 0x9a, 0x3a],
    [0x8f, 0xa8, 0x3e],
    [0x5f, 0xae, 0x6b],
    [0x3f, 0xa8, 0x9a],
    [0x4a, 0xa3, 0xc9],
    [0x74, 0xad, 0xe8],
    [0x7c, 0x8c, 0xe0],
    [0xa0, 0x7c, 0xd6],
    [0xc2, 0x72, 0xc0],
    [0xd9, 0x6f, 0x9f],
];

/// A Peer keeps its colour for as long as its Device Identity.
pub fn colour_of(id: EndpointId) -> [u8; 3] {
    // FNV-1a over the id.
    let hash = id.0.iter().fold(0x811c_9dc5u32, |acc, b| {
        (acc ^ u32::from(*b)).wrapping_mul(0x0100_0193)
    });
    PALETTE[(hash >> 8) as usize % PALETTE.len()]
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AvatarError {
    #[error("that is not an image Ruda can read")]
    Unreadable,
    #[error("the image is too large")]
    TooLarge,
}

fn encode(img: &RgbImage) -> Vec<u8> {
    let mut quality = QUALITY;
    loop {
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, quality)
            .encode_image(img)
            .expect("an RGB image encodes");
        if out.len() <= MAX_AVATAR_JPEG || quality <= 20 {
            return out;
        }
        quality -= 10;
    }
}

/// The 256x256 JPEG to send for a picked image file's bytes.
pub fn from_image(bytes: &[u8]) -> Result<Vec<u8>, AvatarError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| AvatarError::Unreadable)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_PIXELS);
    limits.max_image_height = Some(MAX_SOURCE_PIXELS);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().map_err(|e| match e {
        image::ImageError::Limits(_) => AvatarError::TooLarge,
        _ => AvatarError::Unreadable,
    })?;
    let (w, h) = (img.width(), img.height());
    let side = w.min(h);
    let square = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let small = square.resize_exact(
        u32::from(AVATAR_SIZE),
        u32::from(AVATAR_SIZE),
        FilterType::Lanczos3,
    );
    Ok(encode(&flatten(&small)))
}

/// Drops transparency by compositing over white.
fn flatten(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    let mut out = RgbImage::new(rgba.width(), rgba.height());
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = u32::from(p[3]);
        let mix = |c: u8| ((u32::from(c) * a + 255 * (255 - a)) / 255) as u8;
        out.put_pixel(x, y, Rgb([mix(p[0]), mix(p[1]), mix(p[2])]));
    }
    out
}

/// A plain-colour avatar, for someone who would rather not use a photo.
pub fn solid(colour: [u8; 3]) -> Vec<u8> {
    encode(&RgbImage::from_pixel(
        u32::from(AVATAR_SIZE),
        u32::from(AVATAR_SIZE),
        Rgb(colour),
    ))
}

/// The JPEG inside an avatar stream, if it passes the wire limits and
/// decodes within 256x256. Anything else is dropped without a word.
pub fn accept_stream(bytes: &[u8]) -> Option<Vec<u8>> {
    let jpeg = decode_avatar_stream(bytes).ok()?;
    check_decodes(jpeg).then(|| jpeg.to_vec())
}

/// Whether a stored or received JPEG decodes within the avatar limits.
pub fn check_decodes(jpeg: &[u8]) -> bool {
    // A cut-off JPEG would still decode partway: insist on its end marker.
    if !jpeg.ends_with(&[0xFF, 0xD9]) {
        return false;
    }
    let side = u32::from(AVATAR_SIZE);
    let mut reader = ImageReader::with_format(Cursor::new(jpeg), image::ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(8 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().is_ok()
}
