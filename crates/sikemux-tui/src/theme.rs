//! Aura Noir and live core `Palette` mapping for Ratatui.
//! Primary surfaces default to `Color::Reset` so terminal backgrounds shine through cleanly,
//! while lifted pieces (bubbles, code, chips, chosen rows, overlays) use subtle theme surfaces.

use ratatui::style::{Color, Modifier, Style};
use sikemux_view::theme::{Palette, ThemeHighlight};

#[derive(Clone, Debug)]
pub struct TuiTheme {
    pub no_color: bool,
    pub dark: bool,
    pub theme_name: String,

    // Surfaces (primary surface is always Reset for transparent terminal backgrounds)
    pub surface: Color,
    pub surface_sunken: Color,
    pub surface_composer: Color,
    pub surface_raised: Color,
    pub surface_overlay: Color,
    pub surface_chosen: Color,
    pub bubble_line: Color,
    pub surface_code: Color,
    pub surface_chip: Color,

    // Text hierarchy
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_tertiary: Color,
    pub text_disabled: Color,

    // Borders and accent
    pub border: Color,
    pub border_strong: Color,
    pub border_selected: Color,
    pub accent: Color,
    pub accent_dim: Color,
    pub accent_line: Color,
    pub rule: Color,
    pub outline: Color,
    pub tint_add: Color,
    pub tint_del: Color,
    pub guide: Color,
    pub code_ink: Color,
    pub code_tint: Color,
    pub link: Color,

    // Semantic colors
    pub live: Color,
    pub warn: Color,
    pub danger: Color,
    pub cmd: Color,
    pub git_add: Color,
    pub git_del: Color,
    pub git_mod: Color,

    // Syntax highlighting palette
    pub highlight: ThemeHighlight,
}

impl TuiTheme {
    pub fn default_aura_noir(no_color: bool, dark_background: bool) -> Self {
        let palette = sikemux_corekit::themes::default_palette();
        Self::from_palette(&palette, no_color, dark_background)
    }

    pub fn from_palette(palette: &Palette, no_color: bool, _dark_background: bool) -> Self {
        if no_color {
            return Self::plain(palette.theme.name.clone(), palette.theme.highlight.clone());
        }
        let tokens = &palette.tokens;
        let chrome = &palette.theme.chrome;
        let term = &palette.theme.terminal;

        let bg_base = parse_rgb(&tokens.ground).unwrap_or((11, 11, 13));
        let dark = palette.theme.dark;
        let rgb = |raw: &str, fallback: (u8, u8, u8)| match parse_color(raw, bg_base) {
            Some(Color::Rgb(r, g, b)) => (r, g, b),
            _ => fallback,
        };
        let ink = rgb(&tokens.ink, (236, 236, 240));
        let accent = match parse_color(&tokens.accent, bg_base)
            .or_else(|| parse_color(&chrome.acc, bg_base))
        {
            Some(Color::Rgb(r, g, b)) => (r, g, b),
            _ => (124, 158, 255),
        };
        // A see-through terminal puts a wallpaper behind every cell that has no fill, often far
        // lighter than the palette's ground. The quiet inks and the lines sit nearer the ink than
        // the Mac app's so they hold over it, and stop short of glaring on a solid dark terminal.
        let secondary = mix(rgb(&tokens.secondary, (176, 176, 186)), ink, SECONDARY_LIFT);
        let tertiary = mix(rgb(&tokens.tertiary, (116, 116, 128)), ink, TERTIARY_LIFT);
        let disabled = mix(rgb(&tokens.disabled, (82, 82, 92)), ink, DISABLED_LIFT);
        let line = mix(ink, accent, 0.2);

        Self {
            no_color: false,
            dark,
            theme_name: palette.theme.name.clone(),
            // The terminal's own background is unknown and often lighter than the palette's
            // ground, so these sit a step higher than the Mac app's surfaces to still read as lifted.
            bubble_line: over(bg_base, mix(accent, ink, 0.4), 0.78),
            surface_code: over(bg_base, ink, 0.085),
            surface_chip: over(bg_base, ink, 0.15),
            accent_line: over(bg_base, mix(accent, ink, 0.15), 0.85),
            rule: over(bg_base, line, RULE_ALPHA),
            outline: over(bg_base, line, OUTLINE_ALPHA),
            tint_add: over(bg_base, rgb(&tokens.git_added, (74, 222, 128)), 0.14),
            tint_del: over(bg_base, rgb(&tokens.git_deleted, (248, 113, 113)), 0.14),
            guide: over(bg_base, tertiary, 0.92),
            code_ink: tint(mix(accent, ink, 0.2)),
            code_tint: over(bg_base, accent, 0.16),
            link: tint(mix(accent, ink, 0.5)),
            surface: Color::Reset,
            surface_sunken: parse_color(&tokens.sunken, bg_base).unwrap_or(Color::Rgb(6, 6, 7)),
            surface_composer: parse_color(&tokens.surface_composer, bg_base)
                .unwrap_or(Color::Rgb(19, 19, 22)),
            surface_raised: parse_color(&tokens.raised, bg_base).unwrap_or(Color::Rgb(23, 23, 25)),
            surface_overlay: over(bg_base, ink, 0.07),
            surface_chosen: over(bg_base, ink, 0.13),
            text_primary: parse_color(&tokens.ink, bg_base).unwrap_or(Color::Rgb(236, 236, 240)),
            text_secondary: tint(secondary),
            text_tertiary: tint(tertiary),
            text_disabled: tint(disabled),
            border: parse_color(&tokens.border, bg_base).unwrap_or(Color::Rgb(34, 34, 40)),
            border_strong: parse_color(&tokens.border_strong, bg_base)
                .unwrap_or(Color::Rgb(58, 58, 68)),
            border_selected: parse_color(&tokens.border_selected, bg_base)
                .or_else(|| parse_color(&chrome.acc_line, bg_base))
                .unwrap_or(Color::Rgb(110, 146, 248)),
            accent: parse_color(&tokens.accent, bg_base)
                .or_else(|| parse_color(&chrome.acc, bg_base))
                .unwrap_or(Color::Rgb(124, 158, 255)),
            accent_dim: parse_color(&chrome.acc_dim, bg_base).unwrap_or(Color::Rgb(76, 98, 168)),
            live: parse_color(&tokens.live, bg_base)
                .or_else(|| parse_color(&term.green, bg_base))
                .unwrap_or(Color::Rgb(74, 222, 128)),
            warn: parse_color(&tokens.warn, bg_base)
                .or_else(|| parse_color(&term.yellow, bg_base))
                .unwrap_or(Color::Rgb(251, 191, 36)),
            danger: parse_color(&tokens.danger, bg_base)
                .or_else(|| parse_color(&chrome.danger, bg_base))
                .unwrap_or(Color::Rgb(248, 113, 113)),
            cmd: parse_color(&tokens.cmd, bg_base)
                .or_else(|| parse_color(&term.cyan, bg_base))
                .unwrap_or(Color::Rgb(103, 232, 249)),
            git_add: parse_color(&tokens.git_added, bg_base)
                .or_else(|| parse_color(&term.green, bg_base))
                .unwrap_or(Color::Rgb(74, 222, 128)),
            git_del: parse_color(&tokens.git_deleted, bg_base)
                .or_else(|| parse_color(&term.red, bg_base))
                .unwrap_or(Color::Rgb(248, 113, 113)),
            git_mod: parse_color(&tokens.git_modified, bg_base)
                .or_else(|| parse_color(&term.yellow, bg_base))
                .unwrap_or(Color::Rgb(251, 191, 36)),
            highlight: palette.theme.highlight.clone(),
        }
    }

    fn plain(theme_name: String, highlight: ThemeHighlight) -> Self {
        Self {
            no_color: true,
            dark: true,
            theme_name,
            surface: Color::Reset,
            surface_sunken: Color::Reset,
            surface_composer: Color::Reset,
            surface_raised: Color::Reset,
            surface_overlay: Color::Reset,
            surface_chosen: Color::Reset,
            bubble_line: Color::Reset,
            surface_code: Color::Reset,
            surface_chip: Color::Reset,
            text_primary: Color::Reset,
            text_secondary: Color::Reset,
            text_tertiary: Color::Reset,
            text_disabled: Color::Reset,
            border: Color::Reset,
            border_strong: Color::Reset,
            border_selected: Color::Reset,
            accent: Color::Reset,
            accent_dim: Color::Reset,
            accent_line: Color::Reset,
            rule: Color::Reset,
            outline: Color::Reset,
            tint_add: Color::Reset,
            tint_del: Color::Reset,
            guide: Color::Reset,
            code_ink: Color::Reset,
            code_tint: Color::Reset,
            link: Color::Reset,
            live: Color::Reset,
            warn: Color::Reset,
            danger: Color::Reset,
            cmd: Color::Reset,
            git_add: Color::Reset,
            git_del: Color::Reset,
            git_mod: Color::Reset,
            highlight,
        }
    }

    /// Agent and provider brand color, preserved regardless of agent state per `DESIGN.md`.
    pub fn brand_color(&self, provider: &str) -> Color {
        if self.no_color {
            return Color::Reset;
        }
        let lower = provider.to_ascii_lowercase();
        if lower.contains("claude") {
            Color::Rgb(217, 119, 87)
        } else if lower.contains("codex") || lower.contains("openai") {
            Color::Rgb(16, 185, 129)
        } else if lower.contains("gemini") || lower.contains("antigravity") {
            Color::Rgb(96, 165, 250)
        } else if lower.contains("opencode") {
            Color::Rgb(168, 85, 247)
        } else if lower.contains("hermes") {
            Color::Rgb(245, 158, 11)
        } else if lower.contains("pi") {
            Color::Rgb(236, 72, 153)
        } else {
            self.accent
        }
    }

    pub fn text(&self) -> Style {
        Style::default().fg(self.text_primary)
    }

    pub fn secondary(&self) -> Style {
        Style::default().fg(self.text_secondary)
    }

    pub fn muted(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.text_tertiary)
        }
    }

    pub fn section_label(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD | Modifier::DIM)
        } else {
            Style::default()
                .fg(self.text_tertiary)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub fn hairline(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.rule)
        }
    }

    /// The edge of a card that does not have focus.
    pub fn outline(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.outline)
        }
    }

    /// The edge of what the person sent.
    pub fn bubble_edge(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.bubble_line)
        }
    }

    pub fn guide(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.guide)
        }
    }

    pub fn faint(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.text_disabled)
        }
    }

    /// A chip's fill when it sits on `ground` rather than on the terminal's own background.
    pub fn chip_on(&self, ground: Color) -> Color {
        match (ground, self.text_primary) {
            (Color::Rgb(r, g, b), Color::Rgb(ir, ig, ib)) => over((r, g, b), (ir, ig, ib), 0.14),
            _ => self.surface_chip,
        }
    }

    pub fn chosen_row(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default()
                .bg(self.surface_chosen)
                .fg(self.text_primary)
        }
    }

    pub fn highlight_color(&self, role: &str) -> Color {
        if self.no_color {
            return Color::Reset;
        }
        let hex = match role {
            "keyword" => &self.highlight.keyword,
            "string" => &self.highlight.string,
            "comment" => &self.highlight.comment,
            "number" => &self.highlight.number,
            "function" => &self.highlight.function,
            "type" => &self.highlight.kind,
            "variable" => &self.highlight.variable,
            "property" => &self.highlight.property,
            "tag" => &self.highlight.tag,
            "operator" => &self.highlight.operator,
            "link" => &self.highlight.link,
            "invalid" => &self.highlight.invalid,
            "meta" => &self.highlight.meta,
            "heading" => &self.highlight.heading,
            _ => return self.text_primary,
        };
        parse_color(hex, (11, 11, 13)).unwrap_or(self.text_primary)
    }
}

const SECONDARY_LIFT: f64 = 0.32;
const TERTIARY_LIFT: f64 = 0.4;
const DISABLED_LIFT: f64 = 0.55;
const RULE_ALPHA: f64 = 0.5;
const OUTLINE_ALPHA: f64 = 0.66;

fn mix(a: (u8, u8, u8), b: (u8, u8, u8), toward_b: f64) -> (u8, u8, u8) {
    let channel = |a: u8, b: u8| -> u8 {
        (f64::from(a) * (1.0 - toward_b) + f64::from(b) * toward_b)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (channel(a.0, b.0), channel(a.1, b.1), channel(a.2, b.2))
}

fn tint(rgb: (u8, u8, u8)) -> Color {
    Color::Rgb(rgb.0, rgb.1, rgb.2)
}

fn over(ground: (u8, u8, u8), ink: (u8, u8, u8), alpha: f64) -> Color {
    tint(mix(ground, ink, alpha))
}

/// Parses `#rrggbb`, `#rgb`, or `rgba(r, g, b, a)` CSS colors, compositing alpha over `base`.
pub fn parse_color(raw: &str, base: (u8, u8, u8)) -> Option<Color> {
    let trimmed = raw.trim();
    if let Some((r, g, b)) = parse_rgb(trimmed) {
        return Some(Color::Rgb(r, g, b));
    }
    let inner = trimmed
        .strip_prefix("rgba(")
        .or_else(|| trimmed.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let mut parts = inner.split(',').map(str::trim);
    let r: f64 = parts.next()?.parse().ok()?;
    let g: f64 = parts.next()?.parse().ok()?;
    let b: f64 = parts.next()?.parse().ok()?;
    let a: f64 = parts
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(1.0_f64)
        .clamp(0.0_f64, 1.0_f64);
    let blend = |fg: f64, bg: u8| -> u8 {
        (fg * a + f64::from(bg) * (1.0 - a))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Some(Color::Rgb(
        blend(r, base.0),
        blend(g, base.1),
        blend(b, base.2),
    ))
}

fn parse_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    let hex = raw.trim().strip_prefix('#')?;
    if hex.len() == 6 {
        let r = u8::from_str_radix(hex.get(0..2)?, 16).ok()?;
        let g = u8::from_str_radix(hex.get(2..4)?, 16).ok()?;
        let b = u8::from_str_radix(hex.get(4..6)?, 16).ok()?;
        Some((r, g, b))
    } else if hex.len() == 3 {
        let r = u8::from_str_radix(hex.get(0..1)?, 16).ok()?;
        let g = u8::from_str_radix(hex.get(1..2)?, 16).ok()?;
        let b = u8::from_str_radix(hex.get(2..3)?, 16).ok()?;
        Some((r * 17, g * 17, b * 17))
    } else {
        None
    }
}
