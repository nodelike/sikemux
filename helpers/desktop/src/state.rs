use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default)]
pub struct HumanActivitySnapshot {
    pub keys: u64,
    pub clicks: u64,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Default)]
struct HumanActivity {
    keys: AtomicU64,
    clicks: AtomicU64,
    mouse_moved: AtomicBool,
    has_anchor: AtomicBool,
    /// Rounded `(x as i32, y as i32)` packed into one AtomicU64 to prevent torn reads.
    mouse_anchor_packed: AtomicU64,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn pack_anchor_point(x: f64, y: f64) -> u64 {
    let xi = x.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32 as u32;
    let yi = y.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32 as u32;
    (u64::from(xi) << 32) | u64::from(yi)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn unpack_anchor_point(packed: u64) -> (f64, f64) {
    let xi = (packed >> 32) as u32 as i32;
    let yi = packed as u32 as i32;
    (f64::from(xi), f64::from(yi))
}

type EscapeHook = Arc<dyn Fn() + Send + Sync>;

/// Monotonic abort counters. Physical Escape bumps `escape_gen` globally; per-agent
/// `cancel` RPC bumps only that agent's counter so concurrent agents never cancel each other.
/// Also tracks physical human keyboard/mouse input for focus-restore yield detection.
#[derive(Clone, Default)]
pub struct AbortSignal {
    escape_gen: Arc<AtomicU64>,
    by_agent: Arc<Mutex<HashMap<String, u64>>>,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    human: Arc<HumanActivity>,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    on_escape: Arc<Mutex<Option<EscapeHook>>>,
}

impl AbortSignal {
    pub fn escape_gen(&self) -> u64 {
        self.escape_gen.load(Ordering::SeqCst)
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn begin_human_watch(&self, anchor: Option<(f64, f64)>) -> HumanActivitySnapshot {
        self.human.mouse_moved.store(false, Ordering::SeqCst);
        if let Some((ax, ay)) = anchor {
            self.human
                .mouse_anchor_packed
                .store(pack_anchor_point(ax, ay), Ordering::Release);
            self.human.has_anchor.store(true, Ordering::Release);
        } else {
            self.human.has_anchor.store(false, Ordering::Release);
        }
        HumanActivitySnapshot {
            keys: self.human.keys.load(Ordering::SeqCst),
            clicks: self.human.clicks.load(Ordering::SeqCst),
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn set_human_mouse_anchor(&self, anchor: (f64, f64)) {
        self.human
            .mouse_anchor_packed
            .store(pack_anchor_point(anchor.0, anchor.1), Ordering::Release);
        self.human.has_anchor.store(true, Ordering::Release);
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn note_human_key(&self) {
        self.human.keys.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn note_human_click(&self) {
        self.human.clicks.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn note_human_mouse_move(&self, x: f64, y: f64) {
        if self.human.has_anchor.load(Ordering::Acquire) {
            let (ax, ay) =
                unpack_anchor_point(self.human.mouse_anchor_packed.load(Ordering::Acquire));
            let dx = x - ax;
            let dy = y - ay;
            if dx * dx + dy * dy > 40.0 * 40.0 {
                self.human.mouse_moved.store(true, Ordering::SeqCst);
            }
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn human_activity_snapshot(&self) -> HumanActivitySnapshot {
        HumanActivitySnapshot {
            keys: self.human.keys.load(Ordering::SeqCst),
            clicks: self.human.clicks.load(Ordering::SeqCst),
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn human_key_or_click_since(&self, since: HumanActivitySnapshot) -> bool {
        self.human.keys.load(Ordering::SeqCst) != since.keys
            || self.human.clicks.load(Ordering::SeqCst) != since.clicks
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn human_intervened(&self, since: HumanActivitySnapshot) -> bool {
        self.human.mouse_moved.load(Ordering::SeqCst) || self.human_key_or_click_since(since)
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

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn set_on_escape(&self, hook: EscapeHook) {
        if let Ok(mut slot) = self.on_escape.lock() {
            *slot = Some(hook);
        }
    }

    pub fn trigger_escape(&self) {
        self.escape_gen.fetch_add(1, Ordering::SeqCst);
        let hook = self
            .on_escape
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().cloned());
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn bump_escape_gen_quiet(&self) {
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
    let limit = max_dimension.unwrap_or(1536).clamp(256, 4096);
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
    let mut placed_badges: Vec<(u32, u32, u32, u32)> = Vec::new();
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
        let label = format!("e{next_mark}");
        let (bx, by, bw, bh) =
            find_non_overlapping_badge(rx0, ry0, rx1, ry1, &label, img_w, img_h, &placed_badges);
        placed_badges.push((bx, by, bw, bh));
        draw_badge(img, bx, by, &label, badge_bg, badge_fg, border);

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

fn rects_overlap(a: (u32, u32, u32, u32), b: (u32, u32, u32, u32)) -> bool {
    a.0 < b.0.saturating_add(b.2)
        && b.0 < a.0.saturating_add(a.2)
        && a.1 < b.1.saturating_add(b.3)
        && b.1 < a.1.saturating_add(a.3)
}

#[allow(clippy::too_many_arguments)]
fn find_non_overlapping_badge(
    rx0: u32,
    ry0: u32,
    rx1: u32,
    ry1: u32,
    label: &str,
    img_w: u32,
    img_h: u32,
    placed: &[(u32, u32, u32, u32)],
) -> (u32, u32, u32, u32) {
    // 2x-scaled 3x5 glyphs (6x10 px per char, 2 px gap, 4 px padding -> 18 px crisp badge).
    let bw = (label.len() as u32) * 8 + 8;
    let bh = 18u32;
    let max_x = img_w.saturating_sub(bw);
    let max_y = img_h.saturating_sub(bh);
    let candidates = [
        (rx0.min(max_x), ry0.min(max_y)),
        (rx0.min(max_x), ry0.saturating_sub(bh).min(max_y)),
        (rx1.saturating_sub(bw).min(max_x), ry0.min(max_y)),
        (rx0.min(max_x), ry1.saturating_sub(bh).min(max_y)),
        (
            rx1.saturating_sub(bw).min(max_x),
            ry1.saturating_sub(bh).min(max_y),
        ),
    ];
    for (cx, cy) in candidates {
        let rect = (cx, cy, bw, bh);
        if !placed.iter().any(|&p| rects_overlap(rect, p)) {
            return rect;
        }
    }
    (rx0.min(max_x), ry0.min(max_y), bw, bh)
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

fn draw_badge(
    img: &mut RgbaImage,
    x: u32,
    y: u32,
    label: &str,
    bg: Rgba<u8>,
    fg: Rgba<u8>,
    border: Rgba<u8>,
) {
    let bw = (label.len() as u32) * 8 + 8;
    let bh = 18u32;
    let (w, h) = img.dimensions();
    for dy in 0..bh {
        for dx in 0..bw {
            let px = x + dx;
            let py = y + dy;
            if px < w && py < h {
                let is_edge = dx == 0 || dy == 0 || dx + 1 == bw || dy + 1 == bh;
                img.put_pixel(px, py, if is_edge { border } else { bg });
            }
        }
    }
    for (idx, ch) in label.chars().enumerate() {
        let glyph = match ch {
            '0'..='9' => DIGITS
                .get((ch as u8 - b'0') as usize)
                .copied()
                .unwrap_or([0; 5]),
            'e' | 'E' => [0b111, 0b100, 0b110, 0b100, 0b111],
            'v' | 'V' => [0b101, 0b101, 0b101, 0b101, 0b010],
            _ => [0; 5],
        };
        let gx = x + 4 + (idx as u32) * 8;
        let gy = y + 4;
        for (row_idx, row) in glyph.iter().enumerate() {
            for col in 0..3u32 {
                if (row >> (2 - col)) & 1 == 1 {
                    for sy in 0..2u32 {
                        for sx in 0..2u32 {
                            let px = gx + col * 2 + sx;
                            let py = gy + (row_idx as u32) * 2 + sy;
                            if px < w && py < h {
                                img.put_pixel(px, py, fg);
                            }
                        }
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
