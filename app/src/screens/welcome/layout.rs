use std::time::{Duration, Instant};

use gpui_kit::{div, px, App, Div, Hsla, ParentElement, Rgba, Styled, Window};

use crate::{theme, ui};

pub(super) const COMPACT_HEIGHT: f32 = 700.;
pub(super) const COMPACT_WIDTH: f32 = 1100.;
pub(super) const ROW_HEIGHT: f32 = 46.;
pub(super) const ROW_HEIGHT_COMPACT: f32 = 32.;
pub(super) const TILES_ACROSS: usize = 2;
pub(super) const STEPS: usize = 2;
pub(super) const HEAD_LINE: f32 = 1.25;
pub(super) const LABEL_LINE: f32 = 1.4;
pub(super) const LEAST_DENSITY_FIT: f32 = 0.85;
pub(super) const STEP_MILLIS: u64 = 200;
pub(super) const RESOLVE_MILLIS: u64 = 700;
pub(super) const APPEAR_MILLIS: u64 = 260;
pub(super) const SMALLEST_WINDOW: (f32, f32) = (860., 540.);
pub(super) const ROOMIEST_WINDOW: (f32, f32) = (1768., 1099.);
pub(super) const EXTRAS_INLINE_WIDTH: f32 = 440.;
pub(super) const DOTS_WIDTH: f32 = 60.;
pub(super) const SAID_CHAR: f32 = 0.5;
pub(super) const MONO_CHAR: f32 = 0.6;
pub(super) const PRIVACY_LINE: f32 = 1.4;
pub(super) const BACK_LINE: f32 = 1.2;
pub(super) const NAME_SHARE: f32 = 0.62;
pub(super) const MARK_BOX: f32 = 1.36;
pub(super) const MARK_TO_NAME: f32 = 16.;

fn top_inset() -> f32 {
    if cfg!(target_os = "windows") {
        crate::tabs::bar_height() + f32::from(theme::border())
    } else {
        0.
    }
}

#[derive(Clone, Copy)]
pub(super) struct Room {
    pub(super) compact: bool,
    pub(super) width: f32,
    pub(super) height: f32,
}

impl Room {
    pub(super) fn of(window: &Window) -> Self {
        let size = window.viewport_size();
        let width = f32::from(size.width);
        let height = (f32::from(size.height) - top_inset()).max(0.);
        Self {
            compact: height < COMPACT_HEIGHT || width < COMPACT_WIDTH,
            width,
            height,
        }
    }

    pub(super) fn pick(self, roomy: f32, compact: f32) -> f32 {
        if self.compact {
            compact
        } else {
            roomy
        }
    }

    fn ease(self) -> f32 {
        let wide = (self.width - SMALLEST_WINDOW.0) / (ROOMIEST_WINDOW.0 - SMALLEST_WINDOW.0);
        let tall = (self.height - SMALLEST_WINDOW.1) / (ROOMIEST_WINDOW.1 - SMALLEST_WINDOW.1);
        wide.min(tall).clamp(0., 1.)
    }

    pub(super) fn fit(self, roomy: f32, compact: f32) -> f32 {
        compact + (roomy - compact) * self.ease()
    }

    pub(super) fn poster_width(self) -> f32 {
        (self.width * self.fit(0.5, 0.4)).round()
    }

    pub(super) fn pane_width(self) -> f32 {
        self.width - self.poster_width() - 1.
    }

    pub(super) fn pad(self) -> f32 {
        self.fit(64., 22.)
    }

    pub(super) fn text_width(self) -> f32 {
        self.poster_width() - self.pad() * 2.
    }

    pub(super) fn mark_top(self) -> f32 {
        self.fit(70., 30.)
    }

    pub(super) fn title_size(self) -> f32 {
        self.fit(88., 40.)
    }

    pub(super) fn primary_height(self) -> f32 {
        self.fit(50., 32.)
    }

    pub(super) fn poster_bottom(self) -> f32 {
        self.fit(56., 14.)
    }

    pub(super) fn copy_top(self) -> f32 {
        self.fit(16., 4.)
    }

    pub(super) fn foot_top(self) -> f32 {
        self.fit(30., 8.)
    }

    pub(super) fn copy_height(self, git_missing: bool) -> f32 {
        let warning = if git_missing {
            self.said_size() * self.said_line() + self.line_gap()
        } else {
            0.
        };
        self.fit(96., 66.) + warning
    }

    pub(super) fn privacy_top(self) -> f32 {
        self.fit(12., 4.)
    }

    pub(super) fn privacy_size(self) -> f32 {
        self.fit(14., 11.5)
    }

    pub(super) fn privacy_height(self) -> f32 {
        (self.privacy_size() * PRIVACY_LINE * self.fit(2., 4.)).ceil()
    }

    pub(super) fn words_height(self, git_missing: bool) -> f32 {
        self.title_size() * 2.
            + self.copy_top()
            + self.copy_height(git_missing)
            + self.privacy_top()
            + self.privacy_height()
            + self.foot_top()
            + self.primary_height()
    }

    pub(super) fn back_gap(self) -> f32 {
        self.fit(22., 6.)
    }

    pub(super) fn back_size(self) -> f32 {
        self.fit(17., 13.)
    }

    pub(super) fn mark_size(self, git_missing: bool) -> f32 {
        let words = self.poster_bottom()
            + self.words_height(git_missing)
            + self.back_gap()
            + self.back_size() * BACK_LINE;
        self.fit(580., 230.)
            .min(self.text_width())
            .min(self.height - self.mark_top() - words)
            .floor()
    }

    pub(super) fn said_line(self) -> f32 {
        self.fit(1.4, 1.25)
    }

    pub(super) fn said_size(self) -> f32 {
        self.fit(21., 13.)
    }

    pub(super) fn mono_size(self) -> f32 {
        self.fit(13., 11.)
    }

    pub(super) fn line_gap(self) -> f32 {
        self.fit(6., 2.)
    }

    pub(super) fn row_height(self) -> f32 {
        self.pick(ROW_HEIGHT, ROW_HEIGHT_COMPACT)
    }

    pub(super) fn list_edge(self) -> f32 {
        self.fit(44., 14.)
    }

    pub(super) fn list_inset(self) -> f32 {
        self.fit(8., 4.)
    }

    pub(super) fn list_top(self) -> f32 {
        self.head_top()
            + self.head_size() * HEAD_LINE
            + self.head_gap()
            + self.sub_size() * LABEL_LINE
            + self.fit(18., 8.)
            + self.fit(48., 32.)
            + self.head_bottom()
    }

    pub(super) fn head_top(self) -> f32 {
        self.fit(40., 12.)
    }

    pub(super) fn head_bottom(self) -> f32 {
        self.fit(16., 6.)
    }

    pub(super) fn head_size(self) -> f32 {
        self.fit(26., 16.)
    }

    pub(super) fn head_gap(self) -> f32 {
        self.fit(6., 2.)
    }

    pub(super) fn sub_size(self) -> f32 {
        self.fit(16., 12.5)
    }

    /// The row pinned under the last page.
    pub(super) fn pinned_height(self) -> f32 {
        self.fit(84., 50.)
    }
}

/// Ink bounding box and fill ratio per harness mark for optical size normalization.
fn mark_ink(kind: &str) -> [f32; 5] {
    match kind {
        "claude" => [0.063, 0.063, 0.934, 0.938, 0.324],
        "codex" => [0.125, 0.125, 0.875, 0.875, 0.42],
        "opencode" => [0.199, 0.125, 0.801, 0.875, 0.407],
        "hermes" => [0.156, 0.125, 0.875, 0.875, 0.33],
        "omp" => [0.156, 0.219, 0.844, 0.875, 0.218],
        "grok" => [0.004, 0.004, 0.996, 0.961, 0.232],
        "muse" => [0.125, 0.25, 0.875, 0.75, 0.173],
        "antigravity" => [0.122, 0.156, 0.878, 0.85, 0.305],
        "empryo" => [0.118, 0.129, 0.845, 0.835, 0.152],
        "pi" => [0.207, 0.207, 0.793, 0.793, 0.217],
        _ => [0.125, 0.125, 0.875, 0.875, 0.3],
    }
}

pub(super) fn dots_anchor(kind: &str) -> [f32; 4] {
    match kind {
        "claude" => [0.56, 0.47, 0.5, 0.45],
        "hermes" => [0.6, 0.34, 0.46, 0.5],
        "grok" => [0.82, 0.62, 0.38, 0.56],
        "pi" => [0.64, 0.56, 0.5, 0.34],
        "codex" => [0.74, 0.42, 0.42, 0.56],
        "muse" => [0.56, 0.5, 0.56, 0.32],
        "antigravity" => [0.6, 0.52, 0.5, 0.48],
        "empryo" => [0.62, 0.43, 0.48, 0.48],
        "omp" => [0.76, 0.72, 0.42, 0.46],
        "opencode" => [0.68, 0.36, 0.5, 0.58],
        _ => [0.66, 0.5, 0.5, 0.5],
    }
}

pub(super) fn dots_seed(kind: &str) -> f32 {
    kind.bytes()
        .fold(7_u32, |seed, byte| (seed * 31 + u32::from(byte)) % 997) as f32
}

pub(super) fn luminance_fit(colour: Hsla) -> f32 {
    let lum = |colour: Rgba| {
        let linear = |channel: f32| {
            if channel <= 0.03928 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(colour.r) + 0.7152 * linear(colour.g) + 0.0722 * linear(colour.b)
    };
    let reference = Rgba {
        r: 217. / 255.,
        g: 119. / 255.,
        b: 87. / 255.,
        a: 1.,
    };
    (lum(reference) / lum(colour.to_rgb()).max(0.001)).sqrt()
}

/// An agent's brand colour, or the ink where a white one would vanish on a light theme.
pub(super) fn tile_brand(kind: &str, cx: &App) -> Hsla {
    let t = theme::Tokens::get(cx);
    let brand = theme::brand(kind, cx);
    if brand.l > 0.95 && t.surface_sunken.l > 0.5 {
        t.text_primary
    } else {
        brand
    }
}

pub(super) fn sized_mark(kind: &str, target: f32, cx: &App) -> (Div, f32, f32) {
    let [left, top, right, bottom, area] = mark_ink(kind);
    let (ink_width, ink_height) = (right - left, bottom - top);
    let optical = (area * ink_width * ink_height).powf(0.25);
    let tweak = if kind == "opencode" { 0.94 } else { 1. };
    let size = (target / optical * tweak).round();
    let box_height = (target * 1.36).round();
    let box_width = (ink_width * size).ceil();
    let slot = div()
        .relative()
        .flex_none()
        .w(px(box_width))
        .h(px(box_height))
        .child(
            div()
                .absolute()
                .left(px(-left * size))
                .top(px(box_height / 2. - (top + bottom) / 2. * size))
                .child(ui::mark_tinted(kind, size, tile_brand(kind, cx))),
        );
    (slot, box_width, box_height)
}

pub(super) fn progress(since: Instant, millis: u64, window: &mut Window, cx: &App) -> f32 {
    if cx.reduce_motion() {
        return 1.;
    }
    let share = since.elapsed().as_secs_f32() / Duration::from_millis(millis).as_secs_f32();
    if share < 1. {
        window.request_animation_frame();
    }
    share.min(1.)
}

pub(super) fn ease_out(share: f32) -> f32 {
    1. - (1. - share) * (1. - share)
}
