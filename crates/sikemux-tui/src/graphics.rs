//! Static Kitty Graphics Protocol (`U+10EEEE` Unicode placeholder) engine for
//! official Sikemux agent brand marks and static buddy sprites.
//!
//! Each distinct PNG is rasterized once from official repo SVGs or `faces.bin.zst`,
//! transmitted once via `a=t,f=100` + virtual placement `a=p,U=1,c=<cols>,r=1`,
//! and drawn as ordinary Ratatui cells (`U+10EEEE` + diacritics + 24-bit RGB fg ID)
//! for 0 B/frame steady-state traffic and native scroll/overlay clipping.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::{Arc, Mutex};

use base64::Engine;
use ratatui::style::{Color, Style};
use ratatui::text::Span;
use sikemux_view::inbox::AgentShown;
use sikemux_view::workspace::AgentFace;
use sikemux_wire::protocol::AgentGroup;

pub const PLACEHOLDER: char = '\u{10EEEE}';

const ROW_COL_DIACRITICS: [char; 4] = ['\u{0305}', '\u{030D}', '\u{030E}', '\u{0310}'];
const MAX_CHUNK_BYTES: usize = 4096;
const MAX_IMAGE_ID: u32 = 0x00FF_FFFF;

const FACES_PACK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/faces.bin.zst"));

const SVG_CLAUDE: &str = include_str!("../../../app/assets/icons/claude.svg");
const SVG_ANTIGRAVITY: &str = include_str!("../../../app/assets/icons/antigravity.svg");
const SVG_CODEX: &str = include_str!("../../../app/assets/icons/codex.svg");
const SVG_OPENCODE: &str = include_str!("../../../app/assets/icons/opencode.svg");
const SVG_GROK: &str = include_str!("../../../app/assets/icons/grok.svg");
const SVG_HERMES: &str = include_str!("../../../app/assets/icons/hermes.svg");
const SVG_EMPRYO: &str = include_str!("../../../app/assets/icons/empryo.svg");
const SVG_MUSE: &str = include_str!("../../../app/assets/icons/muse.svg");
const SVG_OMP: &str = include_str!("../../../app/assets/icons/omp.svg");
const SVG_PI: &str = include_str!("../../../app/assets/icons/pi.svg");
const SVG_LOGO: &str = include_str!("../../../app/assets/icons/logo.svg");
const SVG_AGENT: &str = include_str!("../../../app/assets/icons/agent.svg");

type Drawings = Vec<HashMap<String, String>>;

/// User-selected graphics mode (`--graphics=auto|kitty|off`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphicsMode {
    #[default]
    Auto,
    Kitty,
    Off,
}

impl GraphicsMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "kitty" => Some(Self::Kitty),
            "off" | "none" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Kitty => "kitty",
            Self::Off => "off",
        }
    }
}

/// Where a picture sits among the cells around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    /// In a row of a list: centred on one cell, with the cell either side for room, so a tree
    /// guide's stem in that column runs into the picture's middle. Three cells.
    Row,
    /// Opening a line of text: flush with where the line starts, and the space after it.
    Line,
}

/// Terminal cell pixel geometry measured via `TIOCGWINSZ`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellMetrics {
    pub cell_px: Option<(u16, u16)>,
    pub icon_cols: u8,
}

/// The cell assumed while the terminal has not said how big its own is.
const USUAL_CELL_PX: (u16, u16) = (16, 32);

impl Default for CellMetrics {
    fn default() -> Self {
        Self {
            cell_px: None,
            icon_cols: 2,
        }
    }
}

impl CellMetrics {
    pub fn from_cell_px(cell_px: Option<(u16, u16)>) -> Self {
        let icon_cols = match cell_px {
            Some((cw, ch)) if cw > 0 && ch > 0 => {
                if u32::from(ch) * 2 >= u32::from(cw) * 3 {
                    2
                } else {
                    1
                }
            }
            _ => 2,
        };
        Self { cell_px, icon_cols }
    }

    /// How many cells across a picture's placement is in `slot`.
    fn placed_cols(self, slot: Slot) -> u8 {
        match slot {
            Slot::Row if self.icon_cols == 2 => 3,
            Slot::Row | Slot::Line => self.icon_cols,
        }
    }

    /// The pixels of a placement in `slot`. A picture drawn at exactly this size reaches the
    /// screen pixel for pixel, with nothing for the terminal to scale.
    pub fn canvas_px(self, slot: Slot) -> (u32, u32) {
        let (cell_w, cell_h) = self.cell_px.unwrap_or(USUAL_CELL_PX);
        (
            u32::from(self.placed_cols(slot)) * u32::from(cell_w),
            u32::from(cell_h),
        )
    }

    /// The side of the square a picture is drawn in, in the middle of its placement.
    fn art_px(self) -> u32 {
        let (cell_w, cell_h) = self.cell_px.unwrap_or(USUAL_CELL_PX);
        (u32::from(self.icon_cols) * u32::from(cell_w)).min(u32::from(cell_h))
    }
}

/// The 12 official Sikemux agent and harness brand marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BrandMark {
    Sikemux,
    Claude,
    Antigravity,
    Codex,
    OpenCode,
    Grok,
    Hermes,
    Empryo,
    Muse,
    Omp,
    Pi,
    Agent,
}

impl BrandMark {
    pub const ALL: [Self; 12] = [
        Self::Sikemux,
        Self::Claude,
        Self::Antigravity,
        Self::Codex,
        Self::OpenCode,
        Self::Grok,
        Self::Hermes,
        Self::Empryo,
        Self::Muse,
        Self::Omp,
        Self::Pi,
        Self::Agent,
    ];

    pub fn from_provider(provider: &str) -> Self {
        let lower = provider.to_ascii_lowercase();
        if lower.contains("sikemux") {
            Self::Sikemux
        } else if lower.contains("claude") {
            Self::Claude
        } else if lower.contains("antigravity") || lower.contains("gemini") {
            Self::Antigravity
        } else if lower.contains("codex") || lower.contains("openai") {
            Self::Codex
        } else if lower.contains("opencode") {
            Self::OpenCode
        } else if lower.contains("grok") {
            Self::Grok
        } else if lower.contains("hermes") {
            Self::Hermes
        } else if lower.contains("empryo") {
            Self::Empryo
        } else if lower.contains("muse") {
            Self::Muse
        } else if lower.contains("oh-my-pi") || lower == "omp" || lower.contains("omp-") {
            Self::Omp
        } else if lower == "pi" || lower.starts_with("pi-") || lower.contains(" pi") {
            Self::Pi
        } else {
            Self::Agent
        }
    }

    pub fn svg_source(self) -> &'static str {
        match self {
            Self::Sikemux => SVG_LOGO,
            Self::Claude => SVG_CLAUDE,
            Self::Antigravity => SVG_ANTIGRAVITY,
            Self::Codex => SVG_CODEX,
            Self::OpenCode => SVG_OPENCODE,
            Self::Grok => SVG_GROK,
            Self::Hermes => SVG_HERMES,
            Self::Empryo => SVG_EMPRYO,
            Self::Muse => SVG_MUSE,
            Self::Omp => SVG_OMP,
            Self::Pi => SVG_PI,
            Self::Agent => SVG_AGENT,
        }
    }

    /// The glyph that stands for the mark where the terminal draws no pictures.
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Claude => "✦",
            Self::Codex => "◈",
            Self::Sikemux | Self::Antigravity => "◆",
            Self::OpenCode => "◇",
            Self::Hermes => "▲",
            Self::Grok | Self::Empryo | Self::Muse | Self::Omp | Self::Pi | Self::Agent => "●",
        }
    }

    /// Its colour as the agent catalog gives it (`shared/agents/catalog.generated.json`), which
    /// the Mac app tints the same mark with. Grok's white turns to ink on a light theme.
    pub fn colour(self, dark: bool) -> (u8, u8, u8) {
        match self {
            Self::Sikemux => (0xa2, 0x77, 0xff),
            Self::Claude => (0xd9, 0x77, 0x57),
            Self::Antigravity => (0x42, 0x85, 0xf4),
            Self::Codex => (0x7a, 0x9d, 0xff),
            Self::OpenCode => (0xa7, 0x8b, 0xfa),
            Self::Grok if dark => (0xfc, 0xfc, 0xfc),
            Self::Grok => (0x1c, 0x1c, 0x22),
            Self::Hermes => (0xe0, 0xa0, 0x50),
            Self::Empryo => (0xa6, 0xdc, 0xf0),
            Self::Muse => (0x00, 0x81, 0xfb),
            Self::Omp => (0xf9, 0x73, 0x16),
            Self::Pi => (0x7d, 0xd3, 0xfc),
            Self::Agent if dark => (0x8b, 0x88, 0x98),
            Self::Agent => (0x64, 0x64, 0x72),
        }
    }

    /// How much larger than its square the mark is drawn. Every mark's art fills three quarters
    /// of its viewBox but Sikemux's own, which the Mac app enlarges by this much to match.
    fn zoom(self) -> f32 {
        match self {
            Self::Sikemux => 0.75 * 420.0 / 265.0,
            _ => 1.0,
        }
    }
}

/// A buddy's drawing reaches the edges of its square; this keeps one row's buddy off the next's.
const BUDDY_ZOOM: f32 = 0.88;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum IconKey {
    Brand {
        mark: BrandMark,
        dark: bool,
    },
    Buddy {
        pack: String,
        shape: String,
        color: u32,
        view_box: String,
        state: &'static str,
    },
}

type Placed = (IconKey, Slot);

struct GraphicsInner {
    enabled: bool,
    metrics: CellMetrics,
    next_id: u32,
    uploaded: HashMap<Placed, u32>,
    png_cache: HashMap<Placed, Option<Vec<u8>>>,
    shapes: HashMap<String, Option<Drawings>>,
    sink: Option<Arc<Mutex<Vec<u8>>>>,
    pending: Vec<u8>,
}

/// Manages lazy SVG/buddy rasterization and one-time Kitty Graphics uploads.
pub struct GraphicsEngine {
    inner: RefCell<GraphicsInner>,
}

impl GraphicsEngine {
    pub fn new(enabled: bool, metrics: CellMetrics) -> Self {
        Self {
            inner: RefCell::new(GraphicsInner {
                enabled,
                metrics,
                next_id: 1,
                uploaded: HashMap::new(),
                png_cache: HashMap::new(),
                shapes: HashMap::new(),
                sink: None,
                pending: Vec::new(),
            }),
        }
    }

    pub fn disabled() -> Self {
        Self::new(false, CellMetrics::default())
    }

    pub fn enabled(&self) -> bool {
        self.inner.borrow().enabled
    }

    /// Connects the engine to `WidthSafeBackend`'s pre-draw byte queue so uploads always
    /// precede placeholder cells inside the same `DEC 2026` synchronized frame.
    pub fn attach_sink(&self, sink: Arc<Mutex<Vec<u8>>>) {
        let mut inner = self.inner.borrow_mut();
        if !inner.pending.is_empty() {
            if let Ok(mut guard) = sink.lock() {
                guard.extend_from_slice(&inner.pending);
            }
            inner.pending.clear();
        }
        inner.sink = Some(sink);
    }

    /// Clears the terminal upload table (e.g. after `SIGTSTP`/`SIGCONT`) so visible icons
    /// re-transmit cleanly on the next frame while reusing already-rasterized PNG bytes.
    pub fn invalidate_uploads(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.uploaded.clear();
        inner.next_id = 1;
        inner.pending.clear();
    }

    /// Drains any pending APC bytes when no shared sink is attached (used by tests).
    pub fn take_pending(&self) -> Vec<u8> {
        let mut inner = self.inner.borrow_mut();
        std::mem::take(&mut inner.pending)
    }

    /// A brand mark's picture for `slot` over `bg`, or `None` where the terminal draws no
    /// pictures and the caller shows the mark's glyph.
    pub fn brand_span(
        &self,
        mark: BrandMark,
        dark: bool,
        slot: Slot,
        bg: Color,
    ) -> Option<Span<'static>> {
        self.span(IconKey::Brand { mark, dark }, slot, bg)
    }

    /// A buddy's picture as its agent's `group` shows it, or `None` where the terminal draws no
    /// pictures or the face is one this build does not carry.
    pub fn buddy_span(
        &self,
        face: &AgentFace,
        group: AgentGroup,
        slot: Slot,
        bg: Color,
    ) -> Option<Span<'static>> {
        let key = IconKey::Buddy {
            pack: face.pack.clone(),
            shape: face.shape.clone(),
            color: face.color,
            view_box: face.view_box.clone(),
            state: group_face_state(group),
        };
        self.span(key, slot, bg)
    }

    /// An agent's picture as the Mac app picks it (`app/src/agents/rows.rs`): the chief wears
    /// Sikemux's mark, another agent the face the core gave it, else its harness's mark.
    pub fn agent_span(
        &self,
        agent: &AgentShown,
        face: Option<&AgentFace>,
        dark: bool,
        slot: Slot,
        bg: Color,
    ) -> Option<Span<'static>> {
        if agent.chief {
            return self.brand_span(BrandMark::Sikemux, dark, slot, bg);
        }
        face.and_then(|face| self.buddy_span(face, agent.group, slot, bg))
            .or_else(|| self.brand_span(BrandMark::from_provider(&agent.cli), dark, slot, bg))
    }

    fn span(&self, icon: IconKey, slot: Slot, bg: Color) -> Option<Span<'static>> {
        let mut inner = self.inner.borrow_mut();
        if !inner.enabled {
            return None;
        }
        let id = ensure_uploaded(&mut inner, (icon, slot))?;
        Some(slot_span(id, inner.metrics, slot, bg))
    }
}

fn group_face_state(group: AgentGroup) -> &'static str {
    match group {
        AgentGroup::Blocked => "waiting",
        AgentGroup::Working => "working",
        AgentGroup::Done => "done",
        AgentGroup::Idle => "idle",
    }
}

fn ensure_uploaded(inner: &mut GraphicsInner, key: Placed) -> Option<u32> {
    if let Some(&id) = inner.uploaded.get(&key) {
        return Some(id);
    }
    if inner.next_id > MAX_IMAGE_ID {
        return None;
    }
    let png = if let Some(cached) = inner.png_cache.get(&key) {
        cached.clone()?
    } else {
        let rendered = rasterize_key(inner, &key);
        inner.png_cache.insert(key.clone(), rendered.clone());
        rendered?
    };

    let id = inner.next_id;
    inner.next_id = inner.next_id.saturating_add(1);
    let seq = encode_transmit_virtual(id, &png, inner.metrics.placed_cols(key.1), 1);
    if let Some(sink) = &inner.sink {
        if let Ok(mut guard) = sink.lock() {
            guard.extend_from_slice(&seq);
        }
    } else {
        inner.pending.extend_from_slice(&seq);
    }
    inner.uploaded.insert(key, id);
    Some(id)
}

fn rasterize_key(inner: &mut GraphicsInner, (icon, slot): &Placed) -> Option<Vec<u8>> {
    let canvas = inner.metrics.canvas_px(*slot);
    let art = inner.metrics.art_px();
    match icon {
        IconKey::Brand { mark, dark } => {
            let (r, g, b) = mark.colour(*dark);
            let tinted = mark
                .svg_source()
                .replace("currentColor", &format!("#{r:02x}{g:02x}{b:02x}"));
            rasterize_svg_to_png(&tinted, canvas, art as f32 * mark.zoom())
        }
        IconKey::Buddy {
            pack,
            shape,
            color,
            view_box,
            state,
        } => {
            let shape_name = format!("{pack}.{shape}");
            let drawings = inner
                .shapes
                .entry(shape_name.clone())
                .or_insert_with(|| unpack_face_shape(&shape_name))
                .as_ref()?;
            let palette_entry = drawings.get(*color as usize).or_else(|| drawings.first())?;
            let drawing = palette_entry
                .get(*state)
                .or_else(|| palette_entry.get("idle"))?;
            let cropped = drawing.replacen(
                r#"viewBox="0 0 24 24""#,
                &format!(r#"viewBox="{view_box}""#),
                1,
            );
            rasterize_svg_to_png(&cropped, canvas, art as f32 * BUDDY_ZOOM)
        }
    }
}

/// Draws an SVG `side` pixels across its longer edge in the middle of a clear `canvas`, as a PNG.
/// The drawing starts on a whole pixel, so edges that were sharp stay sharp.
pub fn rasterize_svg_to_png(svg: &str, canvas: (u32, u32), side: f32) -> Option<Vec<u8>> {
    let (width, height) = canvas;
    let options = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(svg, &options).ok()?;
    let size = tree.size();
    let longest = size.width().max(size.height());
    if longest <= 0.0 || side <= 0.0 {
        return None;
    }

    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)?;
    let scale = side / longest;
    let tx = ((width as f32 - size.width() * scale) * 0.5).round();
    let ty = ((height as f32 - size.height() * scale) * 0.5).round();
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(tx, ty);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap.encode_png().ok()
}

fn unpack_face_shape(shape: &str) -> Option<Drawings> {
    let mut reader = zstd::stream::read::Decoder::new(FACES_PACK).ok()?;
    let mut len_buf = [0u8; 4];
    loop {
        match reader.read_exact(&mut len_buf) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return None,
            Err(_) => return None,
        }
        let name_len = u32::from_le_bytes(len_buf) as usize;
        let mut name_buf = vec![0u8; name_len];
        reader.read_exact(&mut name_buf).ok()?;
        reader.read_exact(&mut len_buf).ok()?;
        let json_len = u32::from_le_bytes(len_buf) as u64;
        if name_buf.as_slice() == shape.as_bytes() {
            let cap = usize::try_from(json_len).ok()?;
            let mut json = Vec::with_capacity(cap);
            reader.take(json_len).read_to_end(&mut json).ok()?;
            return serde_json::from_slice(&json).ok();
        }
        io::copy(&mut reader.by_ref().take(json_len), &mut io::sink()).ok()?;
    }
}

/// Encodes Kitty Graphics transmit (`a=t,f=100,i=<id>,q=2`) followed by a virtual
/// placement (`a=p,U=1,i=<id>,c=<cols>,r=<rows>,q=2`) for `U+10EEEE` Unicode placeholders.
pub fn encode_transmit_virtual(id: u32, png: &[u8], cols: u8, rows: u8) -> Vec<u8> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(png);
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + 128);

    if bytes.len() <= MAX_CHUNK_BYTES {
        out.extend_from_slice(format!("\x1b_Ga=t,f=100,i={id},q=2;").as_bytes());
        out.extend_from_slice(bytes);
        out.extend_from_slice(b"\x1b\\");
    } else {
        let mut offset = 0usize;
        while offset < bytes.len() {
            let end = offset.saturating_add(MAX_CHUNK_BYTES).min(bytes.len());
            let more = u8::from(end < bytes.len());
            if offset == 0 {
                out.extend_from_slice(format!("\x1b_Ga=t,f=100,i={id},q=2,m={more};").as_bytes());
            } else {
                out.extend_from_slice(format!("\x1b_Gm={more};").as_bytes());
            }
            if let Some(chunk) = bytes.get(offset..end) {
                out.extend_from_slice(chunk);
            }
            out.extend_from_slice(b"\x1b\\");
            offset = end;
        }
    }

    out.extend_from_slice(format!("\x1b_Ga=p,U=1,i={id},c={cols},r={rows},q=2;\x1b\\").as_bytes());
    out
}

/// Frees all uploaded Kitty Graphics images on exit or suspend.
pub fn encode_delete_all() -> &'static [u8] {
    b"\x1b_Ga=d,d=A,q=2\x1b\\"
}

/// Encodes a 24-bit image ID into the SGR true-color foreground expected by `U+10EEEE`.
pub fn id_color(id: u32) -> Color {
    Color::Rgb(
        ((id >> 16) & 0xFF) as u8,
        ((id >> 8) & 0xFF) as u8,
        (id & 0xFF) as u8,
    )
}

/// Builds a 1-row `cols`-wide Kitty Unicode placeholder span (`U+10EEEE` + row/col diacritics)
/// preserving `bg` for transparent terminals and selected row highlights.
pub fn placeholder_span(id: u32, cols: u8, bg: Color) -> Span<'static> {
    Span::styled(
        placeholder_cells(cols),
        Style::default().fg(id_color(id)).bg(bg),
    )
}

fn placeholder_cells(cols: u8) -> String {
    let count = usize::from(cols).clamp(1, ROW_COL_DIACRITICS.len());
    let row_d = '\u{0305}';
    let mut text = String::with_capacity(count * 8);
    for col in 0..count {
        text.push(PLACEHOLDER);
        text.push(row_d);
        if let Some(&col_d) = ROW_COL_DIACRITICS.get(col) {
            text.push(col_d);
        }
    }
    text
}

/// The cells `slot` takes, with image `id`'s placeholders where its placement lies. A picture
/// one cell across keeps a row's three cells by standing between two spaces.
fn slot_span(id: u32, metrics: CellMetrics, slot: Slot, bg: Color) -> Span<'static> {
    let cells = placeholder_cells(metrics.placed_cols(slot));
    let text = match slot {
        Slot::Row if metrics.icon_cols == 1 => format!(" {cells} "),
        Slot::Row => cells,
        Slot::Line => format!("{cells} "),
    };
    Span::styled(text, Style::default().fg(id_color(id)).bg(bg))
}

/// Total embedded static asset weight in bytes (11 brand SVGs + packed `faces.bin.zst`).
pub fn embedded_asset_bytes() -> (usize, usize) {
    let svgs: usize = BrandMark::ALL
        .iter()
        .map(|mark| mark.svg_source().len())
        .sum();
    (svgs, FACES_PACK.len())
}

#[cfg(test)]
#[path = "graphics_tests.rs"]
mod tests;
