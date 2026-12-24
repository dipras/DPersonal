//! In-memory image decoding (EXIF-rotated) and JPEG thumbnails.

use std::io::Cursor;

use anyhow::Result;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader};

pub const THUMB_SIDE: u32 = 320;

pub fn decode_image(bytes: &[u8]) -> Result<DynamicImage> {
    let mut dec = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?.into_decoder()?;
    let orientation = dec.orientation()?;
    let mut img = DynamicImage::from_decoder(dec)?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// JPEG with the shorter side scaled to THUMB_SIDE.
pub fn jpeg_thumb(img: &DynamicImage) -> Option<Vec<u8>> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let scale = THUMB_SIDE as f32 / w.min(h) as f32;
    let small = if scale < 1.0 {
        img.thumbnail(((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1))
    } else {
        img.clone()
    };
    let rgb = small.to_rgb8();
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 82).encode_image(&rgb).ok()?;
    Some(out)
}

/// Frames in a video's filmstrip, and the side of each (square, centre crop like the grid tile).
pub const STRIP_FRAMES: usize = 6;
const STRIP_SIDE: u32 = 200;

/// The frames side by side in one JPEG (STRIP_FRAMES * STRIP_SIDE wide).
pub fn strip_jpeg(frames: &[DynamicImage]) -> Option<Vec<u8>> {
    use image::imageops::{self, FilterType};
    if frames.len() != STRIP_FRAMES {
        return None;
    }
    let mut out = image::RgbImage::new(STRIP_SIDE * STRIP_FRAMES as u32, STRIP_SIDE);
    for (i, f) in frames.iter().enumerate() {
        let (w, h) = f.dimensions();
        let side = w.min(h);
        if side == 0 {
            return None;
        }
        let square = f.crop_imm((w - side) / 2, (h - side) / 2, side, side);
        let small = imageops::resize(&square.to_rgb8(), STRIP_SIDE, STRIP_SIDE, FilterType::Triangle);
        imageops::replace(&mut out, &small, i as i64 * STRIP_SIDE as i64, 0);
    }
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 72).encode_image(&out).ok()?;
    Some(jpeg)
}

/// Game cover: fit within 600x800, JPEG.
#[cfg_attr(not(windows), allow(dead_code))] // games
pub fn cover_jpeg(bytes: &[u8]) -> Result<Vec<u8>> {
    let img = decode_image(bytes)?;
    let img = if img.width() > 600 || img.height() > 800 { img.thumbnail(600, 800) } else { img };
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 85).encode_image(&img.to_rgb8())?;
    Ok(out)
}

pub fn jpeg_thumb_from_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    decode_image(bytes).ok().and_then(|img| jpeg_thumb(&img))
}

/// Width and height as shown (EXIF rotation applied), without decoding the picture.
pub fn image_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    use image::metadata::Orientation::*;
    let mut dec = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_decoder().ok()?;
    let (w, h) = dec.dimensions();
    let turned = matches!(dec.orientation().ok()?, Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH);
    let (w, h) = if turned { (h, w) } else { (w, h) };
    (w > 0 && h > 0).then_some((w, h))
}
