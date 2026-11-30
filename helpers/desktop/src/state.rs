use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgba, RgbaImage};
use sha2::{Digest, Sha256};

use crate::protocol::{AxNode, HelperError, HelperResult, Rect, SomMark};

#[derive(Clone, Copy, Debug)]
pub struct AbortToken {
    pub escape_gen: u64,
    pub agent_gen: u64,
}

/// Monotonic abort counters. Physical Escape bumps `escape_gen` globally; per-agent
/// `cancel` RPC bumps only that agent's counter so concurrent agents never cancel each other.
#[derive(Clone, Default)]
pub struct AbortSignal {
    escape_gen: Arc<AtomicU64>,
    by_agent: Arc<Mutex<HashMap<String, u64>>>,
}

impl AbortSignal {
    pub fn escape_gen(&self) -> u64 {
        self.escape_gen.load(Ordering::SeqCst)
    }

    pub fn snapshot(&self, agent_id: Option<&str>, lease_escape_gen: Option<u64>) -> AbortToken {
        let escape_gen = lease_escape_gen.unwrap_or_else(|| self.escape_gen());
        let agent_gen = agent_id
            .and_then(|id| self.by_agent.lock().ok().and_then(|m| m.get(id).copied()))
            .unwrap_or(0);
        AbortToken {
            escape_gen,
            agent_gen,
        }
    }

    pub fn trigger_escape(&self) {
        self.escape_gen.fetch_add(1, Ordering::SeqCst);
    }

    pub fn trigger_agent(&self, agent_id: &str) {
        if let Ok(mut map) = self.by_agent.lock() {
            let entry = map.entry(agent_id.to_owned()).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }

    pub fn check(&self, agent_id: Option<&str>, token: AbortToken) -> HelperResult<()> {
        if self.escape_gen.load(Ordering::SeqCst) != token.escape_gen {
            return Err(HelperError::human_takeover());
        }
        if let Some(id) = agent_id {
            let cur = self
                .by_agent
                .lock()
                .ok()
                .and_then(|m| m.get(id).copied())
                .unwrap_or(0);
            if cur != token.agent_gen {
                return Err(HelperError::human_takeover());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldInput {
    MouseButton {
        button: u8,
        #[cfg_attr(target_os = "linux", allow(dead_code))]
        x: i32,
        #[cfg_attr(target_os = "linux", allow(dead_code))]
        y: i32,
    },
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Key { code: u32 },
}

type ReleaseFn = Box<dyn Fn(HeldInput) + Send + Sync>;

/// RAII guard tracking currently held keys and mouse buttons so every abort,
/// error, or early return releases them in reverse order.
pub struct HeldInputs {
    held: Mutex<Vec<HeldInput>>,
    release: ReleaseFn,
}

impl HeldInputs {
    pub fn new(release: impl Fn(HeldInput) + Send + Sync + 'static) -> Self {
        Self {
            held: Mutex::new(Vec::new()),
            release: Box::new(release),
        }
    }

    pub fn push(&self, input: HeldInput) {
        if let Ok(mut list) = self.held.lock() {
            list.push(input);
        }
    }

    pub fn remove_last(&self, input: HeldInput) {
        if let Ok(mut list) = self.held.lock() {
            if let Some(pos) = list.iter().rposition(|item| *item == input) {
                list.remove(pos);
            }
        }
    }

    pub fn release_all(&self) {
        let items: Vec<HeldInput> = match self.held.lock() {
            Ok(mut list) => std::mem::take(&mut *list),
            Err(poison) => std::mem::take(&mut *poison.into_inner()),
        };
        for item in items.into_iter().rev() {
            (self.release)(item);
        }
    }
}

impl Drop for HeldInputs {
    fn drop(&mut self) {
        self.release_all();
    }
}

pub struct EncodedImage {
    pub width: u32,
    pub height: u32,
    pub effective_scale: f64,
    pub mime_type: String,
    pub sha256: String,
    pub data_b64: String,
    pub som_marks: Vec<SomMark>,
}

#[allow(clippy::too_many_arguments)]
pub fn process_screenshot(
    mut img: DynamicImage,
    window_bounds: Rect,
    scale: f64,
    crop: Option<Rect>,
    max_dimension: Option<u32>,
    format: Option<&str>,
    som: bool,
    som_nodes: &[AxNode],
) -> HelperResult<EncodedImage> {
    let (orig_w, orig_h) = img.dimensions();
    if orig_w == 0 || orig_h == 0 {
        return Err(HelperError::new(
            "capture_failed",
            "Captured image has zero dimensions.",
        ));
    }

    let safe_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };

    let (origin_x, origin_y) = if let Some(c) = crop {
        if !c.is_valid() {
            return Err(HelperError::invalid(
                "crop width and height must be positive",
            ));
        }
        let px = ((c.x * safe_scale).round().max(0.0) as u32).min(orig_w.saturating_sub(1));
        let py = ((c.y * safe_scale).round().max(0.0) as u32).min(orig_h.saturating_sub(1));
        let pw = ((c.w * safe_scale).round().max(1.0) as u32).min(orig_w.saturating_sub(px));
        let ph = ((c.h * safe_scale).round().max(1.0) as u32).min(orig_h.saturating_sub(py));
        if pw == 0 || ph == 0 {
            return Err(HelperError::invalid(
                "crop rectangle lies outside the captured window",
            ));
        }
        img = img.crop_imm(px, py, pw, ph);
        (window_bounds.x + c.x, window_bounds.y + c.y)
    } else {
        (window_bounds.x, window_bounds.y)
    };

    let mut effective_scale = safe_scale;
    let limit = max_dimension.unwrap_or(1600).clamp(256, 4096);
    let (cw, ch) = img.dimensions();
    let longest = cw.max(ch);
    if longest > limit {
        let ratio = f64::from(limit) / f64::from(longest);
        let nw = (f64::from(cw) * ratio).round().max(1.0) as u32;
        let nh = (f64::from(ch) * ratio).round().max(1.0) as u32;
        img = img.resize_exact(nw, nh, FilterType::Triangle);
        effective_scale *= ratio;
    }

    let mut som_marks = Vec::new();
    if som && !som_nodes.is_empty() {
        let mut rgba = img.to_rgba8();
        som_marks = draw_som(&mut rgba, som_nodes, origin_x, origin_y, effective_scale);
        img = DynamicImage::ImageRgba8(rgba);
    }

    let (final_w, final_h) = img.dimensions();
    let use_png = format.is_some_and(|f| f.eq_ignore_ascii_case("png"));
    let mut encoded = Vec::new();
    let mime_type = if use_png {
        img.write_to(&mut Cursor::new(&mut encoded), ImageFormat::Png)
            .map_err(|e| HelperError::new("encode_failed", format!("PNG encode failed: {e}")))?;
        "image/png".to_owned()
    } else {
        let rgb = DynamicImage::ImageRgb8(img.to_rgb8());
        rgb.write_to(&mut Cursor::new(&mut encoded), ImageFormat::Jpeg)
            .map_err(|e| HelperError::new("encode_failed", format!("JPEG encode failed: {e}")))?;
        "image/jpeg".to_owned()
    };

    let sha256 = hex::encode(Sha256::digest(&encoded));
    let data_b64 = base64::engine::general_purpose::STANDARD.encode(&encoded);

    Ok(EncodedImage {
        width: final_w,
        height: final_h,
        effective_scale,
        mime_type,
        sha256,
        data_b64,
        som_marks,
    })
}

fn draw_som(
    img: &mut RgbaImage,
    nodes: &[AxNode],
    origin_x: f64,
    origin_y: f64,
    scale: f64,
) -> Vec<SomMark> {
    let (img_w, img_h) = img.dimensions();
    let border = Rgba([162, 119, 255, 255]);
    let badge_bg = Rgba([15, 15, 19, 235]);
    let badge_fg = Rgba([255, 255, 255, 255]);

    let mut marks = Vec::new();
    let mut next_mark: u32 = 1;

    for node in nodes {
        if next_mark > 99 {
            break;
        }
        let is_interactive = !node.actions.is_empty()
            || matches!(
                node.role.as_str(),
                "button"
                    | "textfield"
                    | "textarea"
                    | "checkbox"
                    | "radio"
                    | "link"
                    | "menuitem"
                    | "tab"
                    | "combobox"
                    | "slider"
                    | "switch"
            );
        if !is_interactive {
            continue;
        }
        let Some(bounds) = node.bounds else {
            continue;
        };
        if !bounds.is_valid() {
            continue;
        }
        let x0 = ((bounds.x - origin_x) * scale).round() as i32;
        let y0 = ((bounds.y - origin_y) * scale).round() as i32;
        let x1 = ((bounds.x + bounds.w - origin_x) * scale).round() as i32;
        let y1 = ((bounds.y + bounds.h - origin_y) * scale).round() as i32;
        if x1 <= 0 || y1 <= 0 || x0 >= img_w as i32 || y0 >= img_h as i32 {
            continue;
        }
        let rx0 = x0.clamp(0, img_w.saturating_sub(1) as i32) as u32;
        let ry0 = y0.clamp(0, img_h.saturating_sub(1) as i32) as u32;
        let rx1 = x1.clamp(0, img_w.saturating_sub(1) as i32) as u32;
        let ry1 = y1.clamp(0, img_h.saturating_sub(1) as i32) as u32;
        if rx1 <= rx0 + 2 || ry1 <= ry0 + 2 {
            continue;
        }

        draw_rect_outline(img, rx0, ry0, rx1, ry1, border);
        draw_badge(img, rx0, ry0, next_mark, badge_bg, badge_fg);

        marks.push(SomMark {
            mark: next_mark,
            id: node.id,
            role: node.role.clone(),
            name: node.name.clone(),
            bounds,
        });
        next_mark += 1;
    }

    marks
}

fn draw_rect_outline(img: &mut RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32, color: Rgba<u8>) {
    let (w, h) = img.dimensions();
    for x in x0..=x1.min(w.saturating_sub(1)) {
        if y0 < h {
            img.put_pixel(x, y0, color);
        }
        if y1 < h {
            img.put_pixel(x, y1, color);
        }
    }
    for y in y0..=y1.min(h.saturating_sub(1)) {
        if x0 < w {
            img.put_pixel(x0, y, color);
        }
        if x1 < w {
            img.put_pixel(x1, y, color);
        }
    }
}

fn draw_badge(img: &mut RgbaImage, x: u32, y: u32, num: u32, bg: Rgba<u8>, fg: Rgba<u8>) {
    let label = num.to_string();
    let bw = (label.len() as u32) * 5 + 4;
    let bh = 9u32;
    let (w, h) = img.dimensions();
    for dy in 0..bh {
        for dx in 0..bw {
            let px = x + dx;
            let py = y + dy;
            if px < w && py < h {
                img.put_pixel(px, py, bg);
            }
        }
    }
    for (idx, ch) in label.chars().enumerate() {
        let digit = ch.to_digit(10).unwrap_or(0) as usize;
        let glyph = DIGITS.get(digit).copied().unwrap_or([0; 5]);
        let gx = x + 2 + (idx as u32) * 5;
        let gy = y + 2;
        for (row_idx, row) in glyph.iter().enumerate() {
            for col in 0..3u32 {
                if (row >> (2 - col)) & 1 == 1 {
                    let px = gx + col;
                    let py = gy + row_idx as u32;
                    if px < w && py < h {
                        img.put_pixel(px, py, fg);
                    }
                }
            }
        }
    }
}

const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];
