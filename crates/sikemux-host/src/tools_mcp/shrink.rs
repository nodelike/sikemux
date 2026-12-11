//! Pictures a tool hands the model, made small enough that a few of them do
//! not fill the agent's media allowance. Files a tool saves stay full size.

use std::io::Cursor;

use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat};

/// UI text still reads crisply at this size; the model is charged about one token per 750 pixels.
pub const LONGEST_SIDE: u32 = 900;
const JPEG_QUALITY: u8 = 72;
const RECOMPRESS_MIN_BYTES: usize = 24 * 1024;

pub struct Picture {
    pub data: String,
    pub mime_type: String,
    /// The shrunk picture's size over the original's, when it was shrunk.
    pub scale: Option<f64>,
}

/// `data`, base64 of a `mime_type` picture, fitted inside [`LONGEST_SIDE`] and
/// sent as JPEG. A picture already small enough, one with see-through parts
/// JPEG cannot keep, or one that cannot be decoded as an image is passed on as
/// it came if its base64 is valid; malformed base64 returns `None`.
pub fn for_model(data: &str, mime_type: &str) -> Option<Picture> {
    if let Some(picture) = shrunk(data, mime_type) {
        return Some(picture);
    }
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()
        .map(|_| Picture {
            data: data.to_owned(),
            mime_type: mime_type.to_owned(),
            scale: None,
        })
}

const MAX_INLINE_FILE_BYTES: usize = 256 * 1024;

/// Compact inline preview of a full-resolution screenshot saved on disk.
pub fn for_model_file(bytes: &[u8], mime_type: &str) -> Option<Picture> {
    let format = match mime_type {
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/png" => ImageFormat::Png,
        _ => return None,
    };
    let picture = image::load_from_memory_with_format(bytes, format).ok()?;
    let (width, height) = picture.dimensions();
    let engine = base64::engine::general_purpose::STANDARD;
    if width.max(height) <= LONGEST_SIDE && bytes.len() <= MAX_INLINE_FILE_BYTES {
        return Some(Picture {
            data: engine.encode(bytes),
            mime_type: mime_type.to_owned(),
            scale: None,
        });
    }
    let resized = if width.max(height) > LONGEST_SIDE {
        picture.resize(LONGEST_SIDE, LONGEST_SIDE, FilterType::CatmullRom)
    } else {
        picture
    };
    let small = resized.into_rgb8();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(Cursor::new(&mut jpeg), JPEG_QUALITY)
        .encode_image(&small)
        .ok()?;
    Some(Picture {
        data: engine.encode(jpeg),
        mime_type: "image/jpeg".to_owned(),
        scale: (small.width() != width).then(|| f64::from(small.width()) / f64::from(width)),
    })
}

fn shrunk(data: &str, mime_type: &str) -> Option<Picture> {
    let format = match mime_type {
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/png" => ImageFormat::Png,
        _ => return None,
    };
    let engine = base64::engine::general_purpose::STANDARD;
    let bytes = engine.decode(data).ok()?;
    let picture = image::load_from_memory_with_format(&bytes, format).ok()?;
    let (width, height) = picture.dimensions();
    if has_transparency(&picture) {
        return None;
    }
    let needs_resize = width.max(height) > LONGEST_SIDE;
    if !needs_resize && bytes.len() <= RECOMPRESS_MIN_BYTES {
        return None;
    }
    let small = if needs_resize {
        picture
            .resize(LONGEST_SIDE, LONGEST_SIDE, FilterType::CatmullRom)
            .into_rgb8()
    } else {
        picture.into_rgb8()
    };
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(Cursor::new(&mut jpeg), JPEG_QUALITY)
        .encode_image(&small)
        .ok()?;
    if !needs_resize && jpeg.len() >= bytes.len() {
        return None;
    }
    Some(Picture {
        data: engine.encode(jpeg),
        mime_type: "image/jpeg".to_owned(),
        scale: needs_resize.then(|| f64::from(small.width()) / f64::from(width)),
    })
}

fn has_transparency(picture: &DynamicImage) -> bool {
    match picture {
        DynamicImage::ImageLumaA8(image) => image
            .as_raw()
            .as_chunks::<2>()
            .0
            .iter()
            .any(|&[_, a]| a < 255),
        DynamicImage::ImageRgba8(image) => image
            .as_raw()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|&[_, _, _, a]| a < 255),
        DynamicImage::ImageLumaA16(image) => image
            .as_raw()
            .as_chunks::<2>()
            .0
            .iter()
            .any(|&[_, a]| a < u16::MAX),
        DynamicImage::ImageRgba16(image) => image
            .as_raw()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|&[_, _, _, a]| a < u16::MAX),
        DynamicImage::ImageRgba32F(image) => image
            .as_raw()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|&[_, _, _, a]| a < 1.0),
        _ => false,
    }
}
