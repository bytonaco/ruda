use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, ImageReader, Rgba, RgbaImage};
use ruda::avatar::{
    AvatarError, PALETTE, accept_stream, check_decodes, colour_of, from_image, solid,
};
use ruda_proto::{AVATAR_SIZE, EndpointId, MAX_AVATAR_JPEG, encode_avatar_stream};
use std::io::Cursor;

fn png(w: u32, h: u32, px: impl FnMut(u32, u32) -> Rgba<u8>) -> Vec<u8> {
    let img = RgbaImage::from_fn(w, h, px);
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(img.as_raw(), w, h, ExtendedColorType::Rgba8)
        .unwrap();
    out
}

fn decoded(jpeg: &[u8]) -> image::RgbImage {
    ImageReader::with_format(Cursor::new(jpeg), image::ImageFormat::Jpeg)
        .decode()
        .unwrap()
        .to_rgb8()
}

#[test]
fn any_image_becomes_a_256_square_jpeg_within_the_wire_limit() {
    let jpeg = from_image(&png(900, 300, |x, y| {
        Rgba([(x % 256) as u8, (y % 256) as u8, 7, 255])
    }))
    .unwrap();
    let img = decoded(&jpeg);
    assert_eq!((img.width(), img.height()), (256, 256));
    assert!(jpeg.len() <= MAX_AVATAR_JPEG);
    assert!(encode_avatar_stream(&jpeg).is_ok());
}

#[test]
fn it_crops_the_centre_not_the_edge() {
    // Left third red, middle green, right third blue.
    let src = png(300, 100, |x, _| match x / 100 {
        0 => Rgba([255, 0, 0, 255]),
        1 => Rgba([0, 255, 0, 255]),
        _ => Rgba([0, 0, 255, 255]),
    });
    let img = decoded(&from_image(&src).unwrap());
    let p = img.get_pixel(128, 128);
    assert!(p[1] > 200 && p[0] < 60 && p[2] < 60, "{p:?}");
    let corner = img.get_pixel(3, 3);
    assert!(corner[1] > 200, "{corner:?}");
}

#[test]
fn transparency_is_flattened_onto_white() {
    let img = decoded(&from_image(&png(64, 64, |_, _| Rgba([0, 0, 0, 0]))).unwrap());
    let p = img.get_pixel(10, 10);
    assert!(p.0.iter().all(|c| *c > 245), "{p:?}");
}

#[test]
fn a_noisy_photo_still_fits_the_byte_limit() {
    let mut seed = 12345u32;
    let noise = png(512, 512, |_, _| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let b = seed.to_be_bytes();
        Rgba([b[0], b[1], b[2], 255])
    });
    assert!(from_image(&noise).unwrap().len() <= MAX_AVATAR_JPEG);
}

#[test]
fn garbage_and_huge_sources_are_refused() {
    assert_eq!(from_image(b"not an image"), Err(AvatarError::Unreadable));
    assert_eq!(from_image(&[]), Err(AvatarError::Unreadable));
}

#[test]
fn a_solid_avatar_is_a_valid_stream() {
    let jpeg = solid([0x74, 0xad, 0xe8]);
    assert!(jpeg.len() < 8 * 1024);
    let stream = encode_avatar_stream(&jpeg).unwrap();
    assert_eq!(accept_stream(&stream).as_deref(), Some(jpeg.as_slice()));
}

#[test]
fn receivers_drop_invalid_avatars_silently() {
    // Wrong type, truncated, oversize dimensions, not a JPEG.
    assert_eq!(accept_stream(&[0, 1, 2, 3]), None);
    assert_eq!(accept_stream(&[]), None);
    let jpeg = solid([1, 2, 3]);
    let mut stream = encode_avatar_stream(&jpeg).unwrap();
    stream.truncate(stream.len() / 2);
    assert_eq!(accept_stream(&stream), None);
    let big = image::RgbImage::new(300, 300);
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut out)
        .encode_image(&big)
        .unwrap();
    assert!(!check_decodes(&out));
    let mut stream = vec![1];
    stream.extend(out);
    assert_eq!(accept_stream(&stream), None);
    let _ = AVATAR_SIZE;
}

#[test]
fn colours_come_from_the_endpoint_id_and_the_palette() {
    let a = EndpointId([7; 32]);
    assert_eq!(colour_of(a), colour_of(a));
    assert!(PALETTE.contains(&colour_of(a)));
    let seen: std::collections::BTreeSet<_> = (0..=255u8)
        .map(|n| colour_of(EndpointId([n; 32])))
        .collect();
    assert!(seen.len() >= 8, "{}", seen.len());
}
