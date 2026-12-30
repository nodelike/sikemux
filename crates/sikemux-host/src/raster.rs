//! Lightweight PNG and JPEG decoding, resizing, and encoding for the host binary
//! without pulling in `image`'s ICC color-management stack (`moxcms`/`pxfm`).

use std::io::Cursor;

use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;
const MAX_DIMENSION: u32 = 16_384;
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn checked_rgba_len(width: u32, height: u32) -> Option<(usize, usize)> {
    if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
        return None;
    }
    let pixel_count = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    let expected_rgba = pixel_count.checked_mul(4)?;
    if expected_rgba > MAX_DECODED_BYTES {
        return None;
    }
    Some((pixel_count, expected_rgba))
}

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
    let (header_w, header_h) = reader.info().size();
    checked_rgba_len(header_w, header_h)?;
    let buf_size = reader.output_buffer_size()?;
    if buf_size == 0 || buf_size > MAX_DECODED_BYTES {
        return None;
    }
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let width = info.width;
    let height = info.height;
    let (pixel_count, expected_rgba) = checked_rgba_len(width, height)?;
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
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(Cursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    let width = u32::from(info.width);
    let height = u32::from(info.height);
    let (pixel_count, expected_rgba) = checked_rgba_len(width, height)?;
    let decoded = decoder.decode().ok()?;
    if decoded.len() != pixel_count.checked_mul(3)? {
        return None;
    }
    let mut rgba = Vec::with_capacity(expected_rgba);
    for &[r, g, b] in decoded.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[r, g, b, 255]);
    }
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
    if src.width == 0
        || src.height == 0
        || max_side == 0
        || src.width > MAX_DIMENSION
        || src.height > MAX_DIMENSION
        || max_side > MAX_DIMENSION
    {
        return None;
    }
    let src_w = usize::try_from(src.width).ok()?;
    let src_h = usize::try_from(src.height).ok()?;
    let required_src_bytes = src_w.checked_mul(src_h)?.checked_mul(4)?;
    if src.rgba.len() < required_src_bytes {
        return None;
    }

    let ratio = (f64::from(max_side) / f64::from(src.width))
        .min(f64::from(max_side) / f64::from(src.height));
    let dst_w = (f64::from(src.width) * ratio).round().max(1.0) as u32;
    let dst_h = (f64::from(src.height) * ratio).round().max(1.0) as u32;
    if dst_w > MAX_DIMENSION || dst_h > MAX_DIMENSION {
        return None;
    }

    let dw = usize::try_from(dst_w).ok()?;
    let dh = usize::try_from(dst_h).ok()?;
    let tmp_pixels = dw.checked_mul(src_h)?;
    if tmp_pixels.checked_mul(std::mem::size_of::<[f32; 3]>())? > MAX_DECODED_BYTES * 3 {
        return None;
    }
    let out_bytes = dw.checked_mul(dh)?.checked_mul(3)?;
    if out_bytes > MAX_DECODED_BYTES {
        return None;
    }

    // Horizontal pass: (src_w, src_h) RGBA8 -> (dw, src_h) linear RGB f32.
    let horiz_weights = axis_weights(src_w, dw);
    let mut tmp = vec![[0.0f32; 3]; tmp_pixels];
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
    let mut rgb = Vec::with_capacity(out_bytes);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_grayscale_png(width: u32, height: u32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(Cursor::new(&mut out), width, height);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("png header");
            writer.write_image_data(data).expect("png data");
        }
        out
    }

    #[test]
    fn decode_png_rejects_oversized_single_axis_dimensions() {
        let wide = encode_grayscale_png(
            MAX_DIMENSION + 1,
            1,
            &vec![0u8; (MAX_DIMENSION + 1) as usize],
        );
        assert!(decode_png(&wide).is_none());

        let tall = encode_grayscale_png(
            1,
            MAX_DIMENSION + 1,
            &vec![0u8; (MAX_DIMENSION + 1) as usize],
        );
        assert!(decode_png(&tall).is_none());
    }

    #[test]
    fn decode_png_rejects_oversized_header_before_frame_decode() {
        // Minimal PNG with valid 8192x8192 grayscale IHDR (64 MiB raw grayscale, 256 MiB RGBA)
        // and an empty IDAT chunk so `read_info()` succeeds and `decode_png` must reject on the
        // header check before allocating the 64 MiB frame buffer.
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(Cursor::new(&mut out), 8192, 8192);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("png header");
            writer
                .write_chunk(png::chunk::IDAT, &[])
                .expect("idat chunk");
        }
        assert!(
            png::Decoder::new(Cursor::new(&out)).read_info().is_ok(),
            "test fixture must parse past IHDR"
        );
        assert!(decode_png(&out).is_none());
    }

    #[test]
    fn resize_fit_rgb_rejects_oversized_and_truncated_inputs() {
        let oversized = Raster {
            width: MAX_DIMENSION + 1,
            height: 1,
            rgba: vec![0u8; ((MAX_DIMENSION + 1) as usize) * 4],
        };
        assert!(resize_fit_rgb(&oversized, 128).is_none());

        let valid = Raster {
            width: 4,
            height: 4,
            rgba: vec![128u8; 4 * 4 * 4],
        };
        assert!(resize_fit_rgb(&valid, MAX_DIMENSION + 1).is_none());

        let truncated = Raster {
            width: 4,
            height: 4,
            rgba: vec![128u8; 8],
        };
        assert!(resize_fit_rgb(&truncated, 2).is_none());
    }

    #[test]
    fn decode_jpeg_roundtrips_rgb_and_grayscale() {
        let width = 8u32;
        let height = 6u32;
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..(width * height) {
            rgb.extend_from_slice(&[200, 40, 20]);
        }
        let jpeg = encode_jpeg_rgb(width, height, &rgb, 95).expect("encode rgb jpeg");
        let decoded = decode(&jpeg).expect("decode rgb jpeg");
        assert_eq!(decoded.width, width);
        assert_eq!(decoded.height, height);
        assert_eq!(decoded.rgba.len(), (width * height * 4) as usize);
        assert!(!decoded.has_transparency());
        for &[r, g, b, a] in decoded.rgba.as_chunks::<4>().0 {
            assert!(
                r > 180 && g < 60 && b < 40,
                "unexpected pixel ({r},{g},{b})"
            );
            assert_eq!(a, 255);
        }

        let mut gray_jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut gray_jpeg, 95)
            .encode(
                &vec![120u8; (width * height) as usize],
                width as u16,
                height as u16,
                jpeg_encoder::ColorType::Luma,
            )
            .expect("encode luma jpeg");
        let decoded_gray = decode_jpeg(&gray_jpeg).expect("decode luma jpeg");
        assert_eq!(decoded_gray.width, width);
        assert_eq!(decoded_gray.height, height);
        for &[r, g, b, a] in decoded_gray.rgba.as_chunks::<4>().0 {
            assert!(
                (110..=130).contains(&r) && r == g && g == b,
                "unexpected gray ({r},{g},{b})"
            );
            assert_eq!(a, 255);
        }
    }
}
