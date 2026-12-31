//! DESIGN.md's tokens for the theme the core resolves, as GPUI colours.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use gpui_kit::base::ScrollbarMode;
use gpui_kit::component::theme::{Theme as KitTheme, ThemeTokens};
use gpui_kit::{
    px, rems, Anchor, App, BoxShadow, Font, FontFallbacks, FontFeatures, Global, Hsla, Pixels,
    Rems, Rgba, SharedString,
};
use sikemux_grid::TerminalColors;
use sikemux_view::prefs::Scrollbars;
use sikemux_view::theme::{Palette, ThemeEditor, ThemeHighlight, UiStyle};

/// The interface's own face, bundled, which a theme's font falls back to.
pub const BUNDLED_UI: &str = "Figtree";
static FONTS_PACK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fonts.bin.zst"));
static UNPACKED_FONTS: std::sync::OnceLock<Vec<Vec<u8>>> = std::sync::OnceLock::new();

fn bundled_fonts() -> &'static [Vec<u8>] {
    UNPACKED_FONTS.get_or_init(|| {
        let Ok(raw) = zstd::stream::decode_all(FONTS_PACK) else {
            return Vec::new();
        };
        let mut fonts = Vec::with_capacity(10);
        let mut rest = raw.as_slice();
        while let Some((head, tail)) = rest.split_at_checked(4) {
            let Ok(len_bytes) = <[u8; 4]>::try_from(head) else {
                break;
            };
            let len = u32::from_le_bytes(len_bytes) as usize;
            let Some((font, next)) = tail.split_at_checked(len) else {
                break;
            };
            fonts.push(font.to_vec());
            rest = next;
        }
        fonts
    })
}

pub fn ui_regular() -> &'static [u8] {
    bundled_fonts().first().map_or(&[], Vec::as_slice)
}

pub fn ui_semibold() -> &'static [u8] {
    bundled_fonts().get(2).map_or(&[], Vec::as_slice)
}

/// How much lighter-than-mid-grey text is thinned, as the power its glyphs' coverage is raised to
/// for white text: the person's pick, nearer WebKit's weight on a dark ground. Retina screens
/// only, as at 1x it strips the soft edges of glyphs.
const LIGHT_TEXT_CURVE: f32 = 1.5;

/// GPUI Kit's own text size at the default text size. The Kit sets each window's rem to its
/// text size, so the interface's text is measured in it.
pub const REM: f32 = 13.;

/// The person's text size, as a share of the default, which GPUI Kit's text size follows.
#[derive(Clone, Copy)]
struct TextScale(f32);

impl Global for TextScale {}

/// A size for the interface's text, `size` points at the default text size, which grows and
/// shrinks with the person's choice in Appearance.
pub fn ui_text(size: f32) -> Rems {
    rems(size / REM)
}

/// Shows scroll bars as the person chose, in every window and whatever the theme.
pub fn set_scrollbars(scrollbars: Scrollbars, cx: &mut App) {
    let mode = match scrollbars {
        Scrollbars::Scrolling => ScrollbarMode::Scrolling,
        Scrollbars::Hover => ScrollbarMode::Hover,
        Scrollbars::Always => ScrollbarMode::Always,
    };
    if KitTheme::global(cx).scrollbar_mode != mode {
        KitTheme::set_scrollbar_mode(mode, cx);
    }
}

pub fn scrollbars_always(cx: &App) -> bool {
    KitTheme::global(cx).scrollbar_mode == ScrollbarMode::Always
}

/// Sizes the interface's text by `scale` from the next frame, in every window.
pub fn set_text_scale(scale: f32, cx: &mut App) {
    if cx
        .try_global::<TextScale>()
        .is_some_and(|kept| kept.0 == scale)
    {
        return;
    }
    cx.set_global(TextScale(scale));
    KitTheme::global_mut(cx).font_size = px(REM * scale);
    cx.refresh_windows();
}

const BUNDLED_MONO: &str = "JetBrainsMono NFM";
/// The Nerd Font icon glyphs, which mono text falls back to.
const MONO_ICONS: &str = "JetBrainsMono NFM Icons";

thread_local! {
    /// The interface's and the mono face's families, which [`apply`] sets from the worn theme.
    static FONTS: RefCell<[SharedString; 2]> = const {
        RefCell::new([SharedString::new_static(BUNDLED_UI), SharedString::new_static(BUNDLED_MONO)])
    };
    /// The families the worn theme asked for, so the installed fonts are looked up again only
    /// when they change.
    static WANTED_FONTS: RefCell<[String; 2]> = const { RefCell::new([String::new(), String::new()]) };
}

/// The interface's font family.
pub fn ui_font() -> SharedString {
    FONTS.with_borrow(|fonts| fonts[0].clone())
}

/// The mono font family, which code, terminals and what the machine says are set in.
pub fn mono_font() -> SharedString {
    FONTS.with_borrow(|fonts| fonts[1].clone())
}

/// The mono face, falling back to the Nerd Font's icon glyphs.
pub fn mono() -> Font {
    Font {
        fallbacks: Some(FontFallbacks::from_fonts(vec![MONO_ICONS.into()])),
        ..gpui_kit::font(mono_font())
    }
}

/// Key caps in the Mac's own system font, which has the ⌘ ⌥ ⇧ ⌃ glyphs; elsewhere the UI's.
pub fn kbd_font() -> SharedString {
    if cfg!(target_os = "macos") {
        SharedString::new_static(".SystemUIFont")
    } else {
        ui_font()
    }
}

/// Sets the interface's and the mono face's families, each the bundled one when the theme names
/// none (empty) or one this computer does not have.
fn wear_fonts(ui: &str, mono: &str, cx: &App) {
    if WANTED_FONTS.with_borrow(|[asked_ui, asked_mono]| asked_ui == ui && asked_mono == mono) {
        return;
    }
    WANTED_FONTS.set([ui.to_owned(), mono.to_owned()]);
    let installed = (!ui.is_empty() || !mono.is_empty()).then(|| cx.text_system().all_font_names());
    let family = |wanted: &str, bundled: &'static str| match &installed {
        Some(names) if names.iter().any(|name| name == wanted) => {
            SharedString::from(wanted.to_owned())
        }
        _ => SharedString::new_static(bundled),
    };
    let worn = [family(ui, BUNDLED_UI), family(mono, BUNDLED_MONO)];
    FONTS.with_borrow_mut(|fonts| *fonts = worn);
}

/// The ground a near-white logo stands on while the theme is light.
pub fn pale_logo_tile() -> Hsla {
    hex(PALE_LOGO_TILE).into()
}

/// The spacing scale, as DESIGN.md names it; an `H` step is the half-way size between two.
pub const SPACE_0: Pixels = px(2.);
pub const SPACE_1: Pixels = px(4.);
pub const SPACE_1H: Pixels = px(6.);
pub const SPACE_2: Pixels = px(8.);
pub const SPACE_2H: Pixels = px(10.);
pub const SPACE_3: Pixels = px(12.);
pub const SPACE_3H: Pixels = px(14.);
pub const SPACE_4: Pixels = px(16.);
pub const SPACE_5: Pixels = px(20.);
pub const SPACE_6: Pixels = px(24.);

/// The type scale for `ui_text`, as DESIGN.md names it, with the half-way sizes the app uses.
/// The sizes under 11 are deliberate: dense, never rounded up.
pub const TEXT_3XS: f32 = 10.;
pub const TEXT_3XS_H: f32 = 10.5;
pub const TEXT_2XS: f32 = 11.;
pub const TEXT_2XS_H: f32 = 11.5;
pub const TEXT_XS: f32 = 12.;
pub const TEXT_XS_H: f32 = 12.5;
pub const TEXT_SM: f32 = 13.;
pub const TEXT_MD: f32 = 14.;
pub const TEXT_LG: f32 = 16.;
pub const TEXT_XL: f32 = 20.;

/// The glyph a rail row is marked with, such as a host's laptop, drawn in its 16px mark slot.
pub const ROW_GLYPH: f32 = 14.;

thread_local! {
    /// The worn theme's corner radii, which [`apply`] sets.
    static RADII: Cell<[f32; 4]> = const { Cell::new([4., 5., 10., 14.]) };
    /// The worn theme's corners, as a share of the default roundness.
    static CORNERS: Cell<f32> = const { Cell::new(1.) };
    /// How dark the worn theme's shadows are, as a share of the default.
    static SHADOWS: Cell<f32> = const { Cell::new(1.) };
    /// How wide the worn theme's borders are, in points.
    static BORDER: Cell<f32> = const { Cell::new(1.) };
    /// How tall the worn theme's rows are, as a share of the default.
    static DENSITY: Cell<f32> = const { Cell::new(1.) };
    /// The worn theme's room between panes, and inside the window's edge, in points.
    static SPACING: Cell<(f32, f32)> = const { Cell::new((10., 10.)) };
}

/// The room between panes and rails in the worn theme.
pub fn gap() -> f32 {
    SPACING.with(Cell::get).0
}

/// The room between the window's edge and what is inside it in the worn theme.
pub fn inset() -> f32 {
    SPACING.with(Cell::get).1
}

/// A row `points` tall at the default density, as tall as the worn theme's density makes it.
pub fn dense(points: f32) -> f32 {
    (points * DENSITY.with(Cell::get)).round()
}

/// What dims the window under a dialog, a picker or anything else that stands over it.
pub fn scrim() -> Hsla {
    gpui_kit::black().opacity(0.55)
}

/// How wide a border is in the worn theme.
pub fn border() -> Pixels {
    px(BORDER.with(Cell::get))
}

/// `layers` as dark as the worn theme's shadows are, and none when it has none.
pub fn shadow(mut layers: Vec<BoxShadow>) -> Vec<BoxShadow> {
    let strength = SHADOWS.with(Cell::get);
    if strength <= 0. {
        return Vec::new();
    }
    for layer in &mut layers {
        layer.color.a = (layer.color.a * strength).min(1.);
    }
    layers
}

fn layer(down: f32, blur: f32, spread: f32, alpha: f32) -> BoxShadow {
    BoxShadow {
        color: black(alpha),
        offset: gpui_kit::point(px(0.), px(down)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    }
}

/// A slight lift, for a strip resting on a pane.
pub fn shadow_small() -> Vec<BoxShadow> {
    shadow(vec![layer(1., 3., 0., 0.1), layer(1., 2., -1., 0.1)])
}

/// A small button floating over text.
pub fn shadow_medium() -> Vec<BoxShadow> {
    shadow(vec![layer(4., 6., -1., 0.1), layer(2., 4., -2., 0.1)])
}

/// A card standing over a chat.
pub fn shadow_large() -> Vec<BoxShadow> {
    shadow(vec![layer(10., 15., -3., 0.1), layer(4., 6., -4., 0.1)])
}

fn radius(step: usize) -> Pixels {
    px(RADII.with(|radii| radii.get().get(step).copied().unwrap_or_default()))
}

pub fn radius_1() -> Pixels {
    radius(0)
}

pub fn radius_2() -> Pixels {
    radius(1)
}

pub fn radius_3() -> Pixels {
    radius(2)
}

/// The corner of what sits inside a pane's one pixel border.
pub fn inside_pane_radius() -> Pixels {
    (radius_3() - px(1.)).max(px(0.))
}

pub fn radius_4() -> Pixels {
    radius(3)
}

fn wear_style(style: &UiStyle) {
    RADII.with(|radii| {
        radii.set([style.radius1, style.radius2, style.radius3, style.radius4].map(|r| r as f32))
    });
    CORNERS.with(|corners| corners.set(style.corners as f32));
    DENSITY.with(|density| density.set(style.density as f32));
    BORDER.with(|border| border.set(style.border as f32));
    SHADOWS.with(|shadows| shadows.set(style.shadows as f32));
    SPACING.with(|spacing| spacing.set((style.gap as f32, style.inset as f32)));
}

#[cfg(test)]
pub(crate) fn wear_spacing(density: f32, gap: f32) {
    DENSITY.with(|worn| worn.set(density));
    SPACING.with(|spacing| spacing.set((gap, inset())));
}

/// What a find in a terminal tints its matches with, the current one brighter, in every theme.
const FIND_MATCH: u32 = 0x433866;
const FIND_CURRENT: u32 = 0xa277ff;
const PALE_LOGO_TILE: u32 = 0x17171c;

#[derive(Clone)]
pub struct Tokens {
    pub surface_sunken: Hsla,
    pub surface: Hsla,
    pub surface_raised: Hsla,
    /// A card that lies on a page: raised in a dark theme, the theme's own white in a light one.
    pub surface_card: Hsla,
    /// What a chat's composer and its docked strips are filled with.
    pub surface_composer: Hsla,
    pub surface_overlay: Hsla,
    pub surface_hover: Hsla,
    pub surface_chosen: Hsla,
    pub surface_active: Hsla,
    pub surface_selected: Hsla,
    pub surface_tooltip: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub border_selected: Hsla,
    pub line: Hsla,
    pub line_soft: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_disabled: Hsla,
    /// Line numbers and other text that stays out of the way of what it numbers.
    pub ink_faint: Hsla,
    pub dark: bool,
    /// How solid the chat's boxes are over a backdrop, as the person set it.
    pub chat_boxes: f32,
    /// How git sees a file: changed, new to it, added, gone, or moved.
    pub git_modified: Hsla,
    pub git_untracked: Hsla,
    pub git_added: Hsla,
    pub git_deleted: Hsla,
    pub git_renamed: Hsla,
    /// Header actions and other glyphs that recede until hovered.
    pub icon_quiet: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub danger: Hsla,
    pub live: Hsla,
    pub warn: Hsla,
    pub cmd: Hsla,
    /// The mark of a host on the account.
    pub host: Hsla,
    /// An SSH host's mark.
    pub ssh: Hsla,
    pub tree_spine: Hsla,
    pub tree_tick: Hsla,
    /// The dots of the grain behind panes.
    pub shader_dot: Hsla,
    /// What named and indexed colours look like in a terminal; the core answers programs' colour queries with it.
    pub terminal: TerminalColors,
    pub terminal_cursor_text: Hsla,
    pub terminal_selection: Hsla,
    pub terminal_match: Hsla,
    pub terminal_match_current: Hsla,
    /// The code editor's colours and syntax highlighting, as CSS colours [`color`] reads.
    pub editor: ThemeEditor,
    pub highlight: ThemeHighlight,
}

impl Global for Tokens {}

impl Tokens {
    pub fn new(palette: &Palette) -> Self {
        let (k, t) = (&palette.tokens, &palette.theme.terminal);
        let (dark, line, lift) = (
            palette.theme.dark,
            color(&k.line),
            color(&palette.theme.chrome.bg_raised),
        );
        let ansi = [
            &t.black,
            &t.red,
            &t.green,
            &t.yellow,
            &t.blue,
            &t.magenta,
            &t.cyan,
            &t.white,
            &t.bright_black,
            &t.bright_red,
            &t.bright_green,
            &t.bright_yellow,
            &t.bright_blue,
            &t.bright_magenta,
            &t.bright_cyan,
            &t.bright_white,
        ];
        Self {
            surface_sunken: color(&k.sunken),
            surface: color(&k.ground),
            surface_raised: color(&k.raised),
            surface_card: match dark {
                true => color(&k.raised),
                false => lift,
            },
            surface_composer: color(&k.surface_composer),
            surface_overlay: color(&k.overlay),
            surface_hover: color(&k.hover),
            surface_chosen: color(&k.chosen),
            surface_active: color(&k.active),
            surface_selected: color(&k.selected),
            surface_tooltip: color(&k.tooltip),
            border: color(&k.border),
            border_strong: color(&k.border_strong),
            border_selected: color(&k.border_selected),
            line,
            // A light theme's soft line is its white, which no pale ground shows.
            line_soft: match dark {
                true => color(&k.line_soft),
                false => mix(line, color(&k.ground), 0.8),
            },
            text_primary: color(&k.ink),
            text_secondary: color(&k.secondary),
            text_tertiary: color(&k.tertiary),
            text_disabled: color(&k.disabled),
            ink_faint: color(&k.ink_faint),
            dark,
            chat_boxes: 1.,
            git_modified: color(&k.git_modified),
            git_untracked: color(&k.git_untracked),
            git_added: color(&k.git_added),
            git_deleted: color(&k.git_deleted),
            git_renamed: color(&k.git_renamed),
            icon_quiet: color(&k.icon_quiet),
            accent: color(&k.accent),
            on_accent: color(&k.on_accent),
            danger: color(&k.danger),
            live: color(&k.live),
            warn: color(&k.warn),
            cmd: color(&k.cmd),
            host: color(&k.host),
            ssh: color(&k.ssh),
            tree_spine: color(&k.tree_spine),
            tree_tick: color(&k.tree_tick),
            shader_dot: color(&k.shader_dot),
            terminal: TerminalColors {
                foreground: bytes(parse(&t.foreground)),
                background: bytes(parse(&t.background)),
                cursor: Some(bytes(parse(&t.cursor))),
                ansi: ansi.map(|color| bytes(parse(color))),
            },
            terminal_cursor_text: color(&t.cursor_accent),
            terminal_selection: color(&t.selection_background),
            terminal_match: hex(FIND_MATCH).into(),
            terminal_match_current: hex(FIND_CURRENT).into(),
            editor: palette.theme.editor.clone(),
            highlight: palette.theme.highlight.clone(),
        }
    }

    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// DESIGN.md's `--shadow-2`, for a tile raised off the surface it sits on.
    pub fn shadow_raised(&self) -> Vec<BoxShadow> {
        shadow(vec![layer(2., 4., -2., 0.32), layer(4., 10., -3., 0.34)])
    }

    /// DESIGN.md's `--shadow-4`, for anything that floats.
    pub fn shadow_float(&self) -> Vec<BoxShadow> {
        shadow(vec![layer(8., 16., -8., 0.44), layer(28., 64., -16., 0.62)])
    }
}

fn black(alpha: f32) -> Hsla {
    Hsla {
        h: 0.,
        s: 0.,
        l: 0.,
        a: alpha,
    }
}

/// Sikemux's own brand purple.
pub fn sikemux_brand() -> Hsla {
    hex(0xa277ff).into()
}

/// The agent's colour in the catalog, Sikemux's own, or a neutral one for a kind it does not list.
/// A white one turns to the ink on a light theme, where it would vanish.
pub fn brand(provider: &str, cx: &App) -> Hsla {
    match crate::reads::Catalog::global(cx).kind(provider) {
        Some(agent) => {
            let (brand, t) = (color(&agent.brand), Tokens::get(cx));
            if brand.l > 0.95 && t.surface_sunken.l > 0.5 {
                t.text_primary
            } else {
                brand
            }
        }
        None if provider == "sikemux" => sikemux_brand(),
        None => hex(0x8b8898).into(),
    }
}

pub fn tabular() -> FontFeatures {
    FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}

/// Loads the bundled fonts and draws with the default theme until the core says which is picked.
pub fn install(cx: &mut App) {
    #[expect(clippy::expect_used, reason = "the fonts are compiled into the app")]
    cx.text_system()
        .add_fonts(
            bundled_fonts()
                .iter()
                .map(|font| Cow::Borrowed(font.as_slice()))
                .collect(),
        )
        .expect("bundled fonts load");
    cx.text_system().set_antialiased_only(true);
    cx.text_system()
        .set_light_text_curve(Some(LIGHT_TEXT_CURVE));

    apply(&sikemux_corekit::themes::default_palette(), cx);
    let toasts = &mut KitTheme::global_mut(cx).notification;
    toasts.placement = Anchor::BottomCenter;
    toasts.width = px(540.);
    toasts.margins.bottom = px(16.);
}

/// The person's text size, as a share of the default.
pub fn text_scale(cx: &App) -> f32 {
    cx.try_global::<TextScale>().map_or(1., |scale| scale.0)
}

struct ActivePalette(Palette);

impl Global for ActivePalette {}

/// Draws with `palette` from the next frame, GPUI Kit's widgets too.
pub fn apply(palette: &Palette, cx: &mut App) {
    wear_style(&palette.style);
    wear_fonts(
        &palette.theme.style.ui_font,
        &palette.theme.style.mono_font,
        cx,
    );
    crate::ui::grain::wear(&palette.backdrop, cx);
    cx.set_global(ActivePalette(palette.clone()));
    install_tokens(palette, cx);
}

/// Re-derives surface tokens when window transparency changes without reloading fonts or backdrops.
pub fn refresh_see_through(cx: &mut App) {
    let Some(palette) = cx
        .try_global::<ActivePalette>()
        .map(|active| active.0.clone())
    else {
        return;
    };
    install_tokens(&palette, cx);
}

fn install_tokens(palette: &Palette, cx: &mut App) {
    let mut tokens = Tokens::new(palette);
    crate::see_through::apply(&mut tokens, cx);
    let scale = text_scale(cx);
    let kit = KitTheme::global_mut(cx);
    kit.font_family = ui_font();
    kit.mono_font_family = mono_font();
    kit.font_size = px(REM * scale);
    kit.mono_font_size = px(11.);
    kit.radius = radius_2();
    kit.radius_lg = radius_4();
    kit.background = tokens.surface;
    kit.foreground = tokens.text_primary;
    kit.muted_foreground = tokens.text_disabled;
    kit.popover = tokens.surface_overlay;
    kit.overlay = scrim();
    kit.popover_foreground = tokens.text_primary;
    kit.border = tokens.border;
    kit.input = tokens.border;
    kit.ring = tokens.border_selected;
    kit.caret = tokens.text_primary;
    kit.selection = Hsla {
        a: 0.30,
        ..tokens.accent
    };
    kit.accent = tokens.surface_hover;
    kit.accent_foreground = tokens.text_primary;
    kit.secondary_hover = tokens.surface_hover;
    kit.secondary_active = tokens.surface_chosen;
    kit.secondary_foreground = tokens.text_primary;
    kit.list_hover = tokens.surface_hover;
    kit.list_active = tokens.surface_chosen;
    kit.primary = tokens.accent;
    kit.primary_foreground = tokens.on_accent;
    kit.danger = tokens.danger;
    kit.info = tokens.accent;
    kit.success = tokens.live;
    kit.warning = tokens.warn;
    kit.scrollbar_thumb = Hsla {
        a: 0.42,
        ..tokens.text_tertiary
    };
    let mut highlight = (*kit.highlight_theme).clone();
    highlight.style.editor_active_line = Some(color(&tokens.editor.active_line));
    highlight.style.editor_line_number = Some(color(&tokens.editor.gutter));
    highlight.style.editor_active_line_number = Some(color(&tokens.editor.gutter_active));
    kit.highlight_theme = std::sync::Arc::new(highlight);
    kit.table = Hsla::transparent_black();
    kit.table_head = Hsla::transparent_black();
    kit.table_head_foreground = tokens.text_tertiary;
    kit.table_even = Hsla::transparent_black();
    kit.table_hover = tokens.surface_hover;
    kit.table_active = tokens.surface_chosen;
    kit.table_active_border = tokens.border_selected;
    kit.table_row_border = tokens.line_soft;
    kit.tokens = ThemeTokens::from(&kit.colors);
    cx.set_global(tokens);
    crate::ui::grain::welcome_theme_changed(cx);
}

fn bytes(color: Rgba) -> [u8; 3] {
    [color.r, color.g, color.b].map(|channel| (channel * 255.).round() as u8)
}

/// A CSS colour as themes write them: `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()` or `transparent`.
pub fn color(css: &str) -> Hsla {
    parse(css).into()
}

fn parse(css: &str) -> Rgba {
    let css = css.trim();
    if css == "transparent" {
        return Rgba {
            r: 0.,
            g: 0.,
            b: 0.,
            a: 0.,
        };
    }
    if let Some(digits) = css.strip_prefix('#') {
        let digits: String = if digits.len() == 3 {
            digits.chars().flat_map(|digit| [digit, digit]).collect()
        } else {
            digits.to_owned()
        };
        match (digits.len(), u32::from_str_radix(&digits, 16)) {
            (6, Ok(value)) => return gpui_kit::rgb(value),
            (8, Ok(value)) => return gpui_kit::rgba(value),
            _ => {}
        }
    }
    let channels = css
        .strip_prefix("rgba(")
        .or_else(|| css.strip_prefix("rgb("))
        .and_then(|rest| rest.strip_suffix(')'));
    let parts: Vec<f32> = channels
        .into_iter()
        .flat_map(|rest| rest.split(','))
        .filter_map(|part| part.trim().parse().ok())
        .collect();
    match parts.as_slice() {
        [r, g, b, rest @ ..] => Rgba {
            r: r / 255.,
            g: g / 255.,
            b: b / 255.,
            a: rest.first().copied().unwrap_or(1.),
        },
        _ => Rgba {
            r: 0.,
            g: 0.,
            b: 0.,
            a: 1.,
        },
    }
}

fn hex(value: u32) -> Rgba {
    gpui_kit::rgb(value)
}

/// `a` mixed into `b` by `amount`, as CSS's `color-mix(in oklab, a amount, b)` does, for two
/// opaque colours.
pub fn mix(a: Hsla, b: Hsla, amount: f32) -> Hsla {
    mix_oklab(a.into(), b.into(), amount).into()
}

/// The see-through `top` laid over the opaque `under`, as the one opaque colour they show.
pub fn over(top: Hsla, under: Hsla) -> Hsla {
    mix(Hsla { a: 1., ..top }, under, top.a)
}

fn mix_oklab(a: Rgba, b: Rgba, amount: f32) -> Rgba {
    let [l1, a1, b1] = oklab(a);
    let [l2, a2, b2] = oklab(b);
    let lerp = |x: f32, y: f32| x * amount + y * (1. - amount);
    from_oklab([lerp(l1, l2), lerp(a1, a2), lerp(b1, b2)])
}

fn oklab(color: Rgba) -> [f32; 3] {
    let linear = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = (linear(color.r), linear(color.g), linear(color.b));
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_99 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn from_oklab([l, a, b]: [f32; 3]) -> Rgba {
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let gamma = |c: f32| {
        let c = c.clamp(0., 1.);
        if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1. / 2.4) - 0.055
        }
    };
    Rgba {
        r: gamma(4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_),
        g: gamma(-1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_),
        b: gamma(-0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_),
        a: 1.,
    }
}

/// The window's ground where a page sits, which a page with nothing behind it draws itself.
pub fn page_ground(t: &Tokens) -> Hsla {
    Hsla { a: 1., ..t.surface }
}

/// The same, as the red, green and blue a native window is painted with.
pub fn page_ground_rgb(t: &Tokens) -> [u8; 3] {
    let rgba = page_ground(t).to_rgb();
    [rgba.r, rgba.g, rgba.b].map(|channel| (channel * 255.).round() as u8)
}

/// A colour as CSS writes it.
pub fn css(color: Hsla) -> String {
    let rgba = color.to_rgb();
    format!(
        "rgba({},{},{},{})",
        (rgba.r * 255.).round(),
        (rgba.g * 255.).round(),
        (rgba.b * 255.).round(),
        rgba.a
    )
}

/// The window's own popover colours and font, for the pill a page shows over picked words.
pub fn quote_look(t: &Tokens) -> sikemux_browser::QuoteLook {
    sikemux_browser::QuoteLook {
        ground: css(Hsla {
            a: 1.,
            ..t.surface_overlay
        }),
        hover: css(t.surface_hover),
        line: css(t.border_strong),
        ink: css(t.text_primary),
        accent: css(t.accent),
        font: format!("\"{}\", system-ui", ui_font()),
    }
}

/// The window's colours and fonts as the custom properties pages style against.
/// `ground` is what the page draws behind itself; with none it lets what is under it show.
pub fn page_rule(t: &Tokens, ground: Option<Hsla>) -> String {
    let ansi = |index: usize| {
        let [r, g, b] = t.terminal.ansi.get(index).copied().unwrap_or_default();
        format!("rgb({r},{g},{b})")
    };
    let variables = BTreeMap::from([
        (
            "--background".to_owned(),
            ground.map_or_else(|| "transparent".to_owned(), css),
        ),
        ("--foreground".to_owned(), css(t.text_primary)),
        ("--muted-foreground".to_owned(), css(t.text_secondary)),
        ("--faint-foreground".to_owned(), css(t.text_tertiary)),
        ("--card".to_owned(), css(t.surface_raised)),
        ("--border".to_owned(), css(t.border)),
        ("--accent".to_owned(), css(t.accent)),
        ("--accent-foreground".to_owned(), css(t.on_accent)),
        ("--accent-surface".to_owned(), css(t.surface_selected)),
        ("--destructive".to_owned(), css(t.danger)),
        ("--success".to_owned(), ansi(2)),
        ("--warning".to_owned(), ansi(3)),
        ("--info".to_owned(), ansi(4)),
        ("--code-background".to_owned(), css(color(&t.editor.bg))),
        ("--code-foreground".to_owned(), css(color(&t.editor.fg))),
        ("--chart-1".to_owned(), css(t.accent)),
        ("--chart-2".to_owned(), ansi(4)),
        ("--chart-3".to_owned(), ansi(2)),
        ("--chart-4".to_owned(), ansi(3)),
        ("--chart-5".to_owned(), ansi(5)),
        ("--chart-6".to_owned(), ansi(6)),
        (
            "--radius".to_owned(),
            format!("{}px", 8. * CORNERS.with(Cell::get)),
        ),
        (
            "--border-width".to_owned(),
            format!("{}px", BORDER.with(Cell::get)),
        ),
        (
            "--font-sans".to_owned(),
            format!("\"{}\", system-ui", ui_font()),
        ),
        (
            "--font-mono".to_owned(),
            format!("\"{}\", ui-monospace", mono_font()),
        ),
    ]);
    sikemux_pages::theme_rule(t.dark, &variables)
}
