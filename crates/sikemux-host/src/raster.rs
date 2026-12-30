//! Lightweight PNG and JPEG decoding, resizing, and encoding for the host binary
//! without pulling in `image`'s ICC color-management stack (`moxcms`/`pxfm`).

use std::io::Cursor;

use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
}

#[derive(Clone, Debug)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Raster {
    pub fn has_transparency(&self) -> bool {
        self.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|&[_, _, _, a]| a < 255)
    }

    pub fn to_rgb(&self) -> Vec<u8> {
        let mut rgb = Vec::with_capacity((self.rgba.len() / 4) * 3);
        for &[r, g, b, _] in self.rgba.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[r, g, b]);
        }
        rgb
    }
}

pub fn decode(bytes: &[u8]) -> Option<Raster> {
    if bytes.starts_with(&PNG_SIGNATURE) {
        decode_png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        decode_jpeg(bytes)
    } else {
        None
    }
}

pub fn decode_with_format(bytes: &[u8], format: Format) -> Option<Raster> {
    match format {
        Format::Png => decode_png(bytes),
        Format::Jpeg => decode_jpeg(bytes),
    }
}

pub fn decode_png(bytes: &[u8]) -> Option<Raster> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    if buf_size == 0 || buf_size > MAX_DECODED_BYTES {
        return None;
    }
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let width = info.width;
    let height = info.height;
    let pixel_count = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    let expected_rgba = pixel_count.checked_mul(4)?;
    if pixel_count == 0 || expected_rgba > MAX_DECODED_BYTES {
        return None;
    }
    let raw = buf.get(..info.buffer_size())?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => {
            if raw.len() != expected_rgba {
                return None;
            }
            raw.to_vec()
        }
        png::ColorType::Rgb => {
            if raw.len() != pixel_count.checked_mul(3)? {
                return None;
            }
            let mut out = Vec::with_capacity(expected_rgba);
            for &[r, g, b] in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[r, g, b, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            if raw.len() != pixel_count.checked_mul(2)? {
                return None;
            }
            let mut out = Vec::with_capacity(expected_rgba);
            for &[l, a] in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[l, l, l, a]);
            }
            out
        }
        png::ColorType::Grayscale => {
            if raw.len() != pixel_count {
                return None;
            }
            let mut out = Vec::with_capacity(expected_rgba);
            for &l in raw {
                out.extend_from_slice(&[l, l, l, 255]);
            }
            out
        }
        png::ColorType::Indexed => return None,
    };
    Some(Raster {
        width,
        height,
        rgba,
    })
}

pub fn decode_jpeg(bytes: &[u8]) -> Option<Raster> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(Cursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    let width = u32::from(info.width);
    let height = u32::from(info.height);
    let pixel_count = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    let expected_rgba = pixel_count.checked_mul(4)?;
    if pixel_count == 0 || expected_rgba > MAX_DECODED_BYTES {
        return None;
    }
    let decoded = decoder.decode().ok()?;
    let colorspace = decoder.output_colorspace()?;
    let rgba = match colorspace {
        ColorSpace::RGBA => {
            if decoded.len() != expected_rgba {
                return None;
            }
            decoded
        }
        ColorSpace::RGB => {
            if decoded.len() != pixel_count.checked_mul(3)? {
                return None;
            }
            let mut out = Vec::with_capacity(expected_rgba);
            for &[r, g, b] in decoded.as_chunks::<3>().0 {
                out.extend_from_slice(&[r, g, b, 255]);
            }
            out
        }
        ColorSpace::Luma => {
            if decoded.len() != pixel_count {
                return None;
            }
            let mut out = Vec::with_capacity(expected_rgba);
            for &l in &decoded {
                out.extend_from_slice(&[l, l, l, 255]);
            }
            out
        }
        ColorSpace::LumaA => {
            if decoded.len() != pixel_count.checked_mul(2)? {
                return None;
            }
            let mut out = Vec::with_capacity(expected_rgba);
            for &[l, a] in decoded.as_chunks::<2>().0 {
                out.extend_from_slice(&[l, l, l, a]);
            }
            out
        }
        ColorSpace::CMYK => {
            if decoded.len() != expected_rgba {
                return None;
            }
            let mut out = Vec::with_capacity(expected_rgba);
            for &[c, m, y, k] in decoded.as_chunks::<4>().0 {
                let c = f32::from(c) / 255.0;
                let m = f32::from(m) / 255.0;
                let y = f32::from(y) / 255.0;
                let k = f32::from(k) / 255.0;
                let r = (255.0 * c * k).round().clamp(0.0, 255.0) as u8;
                let g = (255.0 * m * k).round().clamp(0.0, 255.0) as u8;
                let b = (255.0 * y * k).round().clamp(0.0, 255.0) as u8;
                out.extend_from_slice(&[r, g, b, 255]);
            }
            out
        }
        _ => return None,
    };
    Some(Raster {
        width,
        height,
        rgba,
    })
}

pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(Cursor::new(&mut out), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
    }
    Some(out)
}

pub fn encode_png_rgb(width: u32, height: u32, rgb: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(Cursor::new(&mut out), width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(rgb).ok()?;
    }
    Some(out)
}

pub fn encode_jpeg_rgb(width: u32, height: u32, rgb: &[u8], quality: u8) -> Option<Vec<u8>> {
    let w = u16::try_from(width).ok()?;
    let h = u16::try_from(height).ok()?;
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, quality)
        .encode(rgb, w, h, jpeg_encoder::ColorType::Rgb)
        .ok()?;
    Some(out)
}

/// Resizes `src` to fit inside `max_side x max_side` while preserving aspect ratio,
/// using a 2-pass separable Catmull-Rom filter, and returns `(width, height, rgb8)`.
pub fn resize_fit_rgb(src: &Raster, max_side: u32) -> Option<(u32, u32, Vec<u8>)> {
    if src.width == 0 || src.height == 0 || max_side == 0 {
        return None;
    }
    let ratio = (f64::from(max_side) / f64::from(src.width))
        .min(f64::from(max_side) / f64::from(src.height));
    let dst_w = (f64::from(src.width) * ratio).round().max(1.0) as u32;
    let dst_h = (f64::from(src.height) * ratio).round().max(1.0) as u32;

    let src_w = usize::try_from(src.width).ok()?;
    let src_h = usize::try_from(src.height).ok()?;
    let dw = usize::try_from(dst_w).ok()?;
    let dh = usize::try_from(dst_h).ok()?;

    // Horizontal pass: (src_w, src_h) RGBA8 -> (dw, src_h) linear RGB f32.
    let horiz_weights = axis_weights(src_w, dw);
    let mut tmp = vec![[0.0f32; 3]; dw.checked_mul(src_h)?];
    for y in 0..src_h {
        let src_row_off = y.checked_mul(src_w)?.checked_mul(4)?;
        let dst_row_off = y.checked_mul(dw)?;
        for (x, tap) in horiz_weights.iter().enumerate() {
            let mut acc = [0.0f32; 3];
            for &(sx, w) in &tap.weights {
                let px_off = src_row_off + sx * 4;
                if let Some(px) = src.rgba.get(px_off..px_off + 3) {
                    acc[0] += f32::from(*px.first()?) * w;
                    acc[1] += f32::from(*px.get(1)?) * w;
                    acc[2] += f32::from(*px.get(2)?) * w;
                }
            }
            if let Some(slot) = tmp.get_mut(dst_row_off + x) {
                *slot = acc;
            }
        }
    }

    // Vertical pass: (dw, src_h) RGB f32 -> (dw, dh) RGB8.
    let vert_weights = axis_weights(src_h, dh);
    let mut rgb = Vec::with_capacity(dw.checked_mul(dh)?.checked_mul(3)?);
    for tap in &vert_weights {
        for x in 0..dw {
            let mut acc = [0.0f32; 3];
            for &(sy, w) in &tap.weights {
                if let Some(px) = tmp.get(sy * dw + x) {
                    acc[0] += px[0] * w;
                    acc[1] += px[1] * w;
                    acc[2] += px[2] * w;
                }
            }
            rgb.push(acc[0].round().clamp(0.0, 255.0) as u8);
            rgb.push(acc[1].round().clamp(0.0, 255.0) as u8);
            rgb.push(acc[2].round().clamp(0.0, 255.0) as u8);
        }
    }

    Some((dst_w, dst_h, rgb))
}

struct AxisTap {
    weights: Vec<(usize, f32)>,
}

fn catmull_rom(x: f32) -> f32 {
    let x = x.abs();
    if x < 1.0 {
        1.5 * x * x * x - 2.5 * x * x + 1.0
    } else if x < 2.0 {
        -0.5 * x * x * x + 2.5 * x * x - 4.0 * x + 2.0
    } else {
        0.0
    }
}

fn axis_weights(src_len: usize, dst_len: usize) -> Vec<AxisTap> {
    let ratio = src_len as f32 / dst_len as f32;
    let scale = ratio.max(1.0);
    let support = 2.0 * scale;
    let max_idx = src_len.saturating_sub(1);

    (0..dst_len)
        .map(|dst_i| {
            let center = (dst_i as f32 + 0.5) * ratio - 0.5;
            let left = (center - support).floor().max(0.0) as usize;
            let right = ((center + support).ceil() as usize).min(max_idx);
            let mut weights = Vec::with_capacity(right.saturating_sub(left) + 1);
            let mut sum = 0.0f32;
            for src_i in left..=right {
                let w = catmull_rom((src_i as f32 - center) / scale);
                if w != 0.0 {
                    weights.push((src_i, w));
                    sum += w;
                }
            }
            if sum != 0.0 {
                for (_, w) in &mut weights {
                    *w /= sum;
                }
            } else {
                let nearest = (center.round().clamp(0.0, max_idx as f32)) as usize;
                weights.push((nearest, 1.0));
            }
            AxisTap { weights }
        })
        .collect()
}
