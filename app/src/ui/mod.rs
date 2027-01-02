//! The shared component set. Screens are built from these; one a screen needs
//! that is missing belongs here, once.

/// A program the build made of `assets/shaders/<name>.wgsl`, for `Window::paint_raw_shader`.
macro_rules! shader_program {
    ($name:literal) => {
        gpui::RawShaderProgram {
            name: $name,
            #[cfg(target_os = "macos")]
            wgsl: "",
            #[cfg(not(target_os = "macos"))]
            wgsl: include_str!(concat!(env!("OUT_DIR"), "/shaders/", $name, ".wgsl")),
            #[cfg(target_os = "macos")]
            msl: include_str!(concat!(env!("OUT_DIR"), "/shaders/", $name, ".metal")),
            #[cfg(not(target_os = "macos"))]
            msl: "",
        }
    };
}
pub(crate) use shader_program;

pub mod clock;
mod controls;
pub(crate) mod dialog;
mod dock;
mod empty_state;
mod file_card;
pub mod find_bar;
mod find_field;
mod floats;
pub mod grain;
pub mod keyed;
pub mod list_picker;
mod lists;
mod model_name;
pub mod moving_face;
pub mod numbers;
mod pane;
pub mod path;
mod pinned_foot;
mod qr;
mod select;
pub mod selectable;
pub mod shimmer;
pub mod sign_in;
pub(crate) mod slice_state;
pub(crate) mod state_mark;
mod stepper;
mod tag;
pub mod time;
pub mod welcome_dots;
pub mod yolo;

pub use controls::{
    corner_dot, count_badge, Button, Field, IconButton, OnClick, Segmented, Toggle, Variant,
    LABEL_LINE,
};
pub use dialog::{Cheatsheet, Choice, Choices, Confirm, Prompt, Section};
pub use dock::{shell as dock_shell, DockMenu, DockRow, DockScope};
pub use empty_state::EmptyState;
pub use file_card::{file_head, Opens};
pub use find_bar::FindBar;
pub use find_field::FindField;
pub use floats::{
    card_tooltip, float, icon_gutter, marked_item, menu, menu_button, menu_label, tooltip,
    tooltip_above, tooltip_beside, MenuRow, FLOAT_INSET, PANEL_INSET,
};
pub use gpui_clicks::Clicks;
pub(crate) use lists::relist;
pub use lists::{
    close_button, gives_way, hover_actions, tab_height, with_buttons, with_menu, Group, Row, Tab,
    MENU_ROW, ROW,
};
pub use model_name::model_name;
pub use pane::{floating_panel, notice_bar, pane, pane_frame, pane_title, PaneHeader, AGENT_INSET};
pub(crate) use pinned_foot::pinned_foot;
pub use qr::qr_picture;
pub use select::{select, select_across, Pick};
pub use state_mark::{speaker_mark, status_mark, turn_mark, twinkle};
pub use stepper::stepper;
pub use tag::Tag;

use std::f32::consts::TAU;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, img, point, px, size, svg, AnyElement, App, Bounds, Context, Div, ElementId,
    FontWeight, HighlightStyle, Hsla, ImageSource, Img, InteractiveElement, IntoElement, ObjectFit,
    ParentElement, PathBuilder, Render, SharedString, Stateful, Styled, StyledImage, StyledText,
    Svg, Window,
};

use sikemux_view::workspace::AgentFace;
use sikemux_wire::protocol::AgentGroup;

use crate::icons::{self, Icon};
use crate::theme::{self, Tokens, TEXT_2XS, TEXT_LG};

/// Draws the window again once this frame is done. A layout that learns its size while painting
/// needs this: GPUI ignores a refresh asked for mid-frame, which left such layouts stale.
pub fn redraw_after_paint(window: &Window, cx: &mut App) {
    window.defer(cx, |window, _| window.refresh());
}

/// What a menu calls showing a file in the system's file manager.
pub const REVEAL: &str = if cfg!(target_os = "macos") {
    n!("Reveal in Finder")
} else {
    n!("Show in Files")
};
pub const SHOW_IN_FILES: &str = if cfg!(target_os = "macos") {
    n!("Show in Finder")
} else {
    n!("Show in Files")
};

pub const DISCORD: &str = "https://discord.gg/UKfmHpF9kX";

/// One quiet line that opens Sikemux's Discord, where people ask for help.
pub fn discord_link(id: impl Into<ElementId>, size: f32, cx: &App) -> Stateful<Div> {
    let t = Tokens::get(cx).clone();
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .gap(px((size * 0.45).round()))
        .whitespace_nowrap()
        .cursor_pointer()
        .text_size(theme::ui_text(size))
        .text_color(t.text_tertiary)
        .group("discord-link")
        .hover(move |link| link.text_color(t.text_primary))
        .clicks(|_, _, cx| cx.open_url(DISCORD))
        .child(
            icon(Icon::Discord, size)
                .text_color(t.text_tertiary)
                .group_hover("discord-link", move |icon| icon.text_color(t.text_primary)),
        )
        .child(t!("Questions? Ask on Discord"))
}

pub fn icon(icon: Icon, size: f32) -> Svg {
    svg().path(icon.path()).size(px(size)).flex_none()
}

/// A mark at `size`: a picture as it is drawn, or a glyph in `tint`.
pub fn picture(glyph: Icon, size: f32, tint: Hsla) -> AnyElement {
    if glyph.is_picture() {
        img(icons::sharp_picture(glyph, size))
            .size(px(size))
            .flex_none()
            .into_any_element()
    } else {
        icon(glyph, size).text_color(tint).into_any_element()
    }
}

/// A project's chief's mark in place of a face: Sikemux's purple S, filling three quarters of a
/// `size` box as the notch island draws it. The S fills only 265 of its glyph's 420-wide box.
pub fn chief_mark(size: f32) -> AnyElement {
    mark_box(
        size,
        mark_tinted("sikemux", size * 0.75 * 420. / 265., theme::sikemux_brand()),
    )
    .into_any_element()
}

/// An agent's mark at `size`, in its brand colour.
pub fn mark(provider: &str, size: f32, cx: &App) -> AnyElement {
    mark_tinted(provider, size, theme::brand(provider, cx))
}

/// An agent's mark at `size`, in an already-resolved `tint`.
pub fn mark_tinted(provider: &str, size: f32, tint: Hsla) -> AnyElement {
    picture(icons::agent(provider), size, tint)
}

/// How a CI run, job or check went, as GitHub draws it: a filled circle with its
/// tick, cross or slash once it ends, an amber dot while queued, an amber ring
/// while it runs, and an empty ring when nobody knows.
pub fn status_of_run(outcome: &str, size: f32, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let ended = |color: Hsla, inner: Icon| {
        div()
            .size(px(size * 0.9))
            .rounded_full()
            .bg(color)
            .flex()
            .items_center()
            .justify_center()
            .child(icon(inner, size).text_color(t.on_accent))
    };
    let mark = match outcome {
        "success" => ended(t.live, Icon::MarkSuccess),
        "failure" => ended(t.danger, Icon::MarkFailure),
        "cancelled" => ended(t.text_tertiary, Icon::MarkCancelled),
        "skipped" => ended(t.text_tertiary, Icon::MarkSkipped),
        "queued" => div().size(px(size * 0.55)).rounded_full().bg(t.warn),
        "running" | "blocked" => div()
            .size(px(size * 0.82))
            .rounded_full()
            .border(px(1.5))
            .border_color(t.warn),
        _ => div()
            .size(px(size * 0.8))
            .rounded_full()
            .border(px(size * 1.3 / 16.))
            .border_color(t.text_tertiary),
    };
    mark_box(size, mark).into_any_element()
}

/// A run's mark as `status_of_run` draws it, except that a running one turns a quarter of its
/// ring round on the shared clock; `key` keeps each turning mark apart.
pub fn run_mark(key: impl Into<SharedString>, outcome: &str, size: f32, cx: &App) -> AnyElement {
    if outcome != "running" {
        return status_of_run(outcome, size, cx);
    }
    let t = Tokens::get(cx);
    let spin = Spin {
        size: size * 0.82,
        head: t.warn,
        track: t.warn.opacity(0.3),
    };
    mark_box(size, clock::Slot::new(ElementId::Name(key.into()), spin)).into_any_element()
}

struct Spin {
    size: f32,
    head: Hsla,
    track: Hsla,
}

impl Render for Spin {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let turn = match !cx.reduce_motion() && clock::tick(window, cx) {
            true => (clock::seconds() / 0.9).fract(),
            false => 0.,
        };
        arcs(
            Some((turn, turn + 0.25, self.head)),
            self.size,
            1.5,
            self.track,
        )
    }
}

/// The face agent `id` wears, or the mark of its kind `provider` while it wears none.
pub fn agent_mark(
    id: &str,
    provider: &str,
    face: Option<&AgentFace>,
    group: AgentGroup,
    size: f32,
    cx: &App,
) -> AnyElement {
    let Some((face, image)) =
        face.and_then(|face| crate::faces::image(face, group, cx).map(|image| (face, image)))
    else {
        return mark(provider, size, cx);
    };
    match moving_face::moves(group, cx) {
        true => moving_face::face(id, face, group, image, size),
        false => gpui_kit::img(image)
            .size(px(size))
            .flex_none()
            .into_any_element(),
    }
}

/// An agent's mark held still whatever it is doing, for a list long enough that its faces moving
/// would cost more than they say.
pub fn still_mark(
    provider: &str,
    face: Option<&AgentFace>,
    group: AgentGroup,
    size: f32,
    cx: &App,
) -> AnyElement {
    match face.and_then(|face| crate::faces::image(face, group, cx)) {
        Some(image) => gpui_kit::img(image)
            .size(px(size))
            .flex_none()
            .into_any_element(),
        None => mark(provider, size, cx),
    }
}

/// A person's picture, cropped to a circle. GPUI clips a parent to its rectangle only, so
/// the picture has to round itself.
pub fn photo(source: impl Into<ImageSource>, size: f32) -> Img {
    gpui_kit::img(source)
        .size(px(size))
        .flex_none()
        .rounded_full()
        .object_fit(ObjectFit::Cover)
}

/// Someone's initials on a colour of their own, picked by `key` when there is one, else
/// their name, as today's history and code host draw people without a picture.
pub fn initials(name: &str, key: &str, size: f32, cx: &App) -> Div {
    let hue = hue_of(if key.is_empty() { name } else { key });
    initials_disc(name, size)
        .rounded_full()
        .bg(gpui_kit::hsla(hue, 0.62, 0.64, 1.))
        .text_color(Tokens::get(cx).on_accent)
}

/// A person's initials on a quiet tint of their own hue, as [`org_mark`] draws an org's letter.
pub fn quiet_initials(name: &str, key: &str, size: f32, cx: &App) -> Div {
    let hue = hue_of(if key.is_empty() { name } else { key });
    let lightness = if Tokens::get(cx).dark { 0.68 } else { 0.34 };
    initials_disc(name, size)
        .rounded_full()
        .bg(gpui_kit::hsla(hue, 0.5, 0.5, 0.2))
        .text_color(gpui_kit::hsla(hue, 0.6, lightness, 1.))
}

/// The first letters of the first and last words of a name, or the first two of its only one.
pub(crate) fn letters_of(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().collect();
    match parts.as_slice() {
        [] => "?".into(),
        [only] => only.chars().take(2).collect::<String>().to_uppercase(),
        [first, .., last] => first
            .chars()
            .take(1)
            .chain(last.chars().take(1))
            .collect::<String>()
            .to_uppercase(),
    }
}

fn initials_disc(name: &str, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size * 0.47))
        .font_weight(FontWeight::SEMIBOLD)
        .child(letters_of(name))
}

/// A hue of its own for `key`, as a fraction of the colour wheel.
pub(crate) fn hue_of(key: &str) -> f32 {
    let hash = key.chars().fold(0u32, |hash, character| {
        hash.wrapping_mul(31).wrapping_add(character as u32)
    });
    (hash % 360) as f32 / 360.
}

/// An org's logo in a rounded square, or its first letter tinted by its id when it has none.
/// A pale logo stands on a dark tile while the theme is light, where it would not show.
pub fn org_mark(name: &str, id: &str, size: f32, cx: &App) -> Div {
    if let Some(logo) = cx
        .try_global::<crate::picture::OrgLogos>()
        .and_then(|logos| logos.logo(id))
    {
        let swallowed = logo.pale && !Tokens::get(cx).dark;
        return div()
            .size(px(size))
            .flex_none()
            .rounded(theme::radius_2())
            .overflow_hidden()
            .when(swallowed, |tile| tile.bg(theme::pale_logo_tile()))
            .child(
                img(crate::picture::sharp_cover(logo.image, size))
                    .size_full()
                    .rounded(theme::radius_2())
                    .object_fit(ObjectFit::Cover),
            );
    }
    let hue = hue_of(id);
    let lightness = if Tokens::get(cx).dark { 0.68 } else { 0.34 };
    let letter: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_2())
        .bg(gpui_kit::hsla(hue, 0.5, 0.5, 0.2))
        .text_color(gpui_kit::hsla(hue, 0.6, lightness, 1.))
        .text_size(px(size * 0.5))
        .font_weight(FontWeight::SEMIBOLD)
        .child(letter)
}

pub fn org_role_name(role: sikemux_view::device::OrgRole) -> &'static str {
    match role {
        sikemux_view::device::OrgRole::Owner => t!("Owner"),
        sikemux_view::device::OrgRole::Admin => t!("Admin"),
        sikemux_view::device::OrgRole::ProjectManager => t!("Project manager"),
        sikemux_view::device::OrgRole::Member => t!("Member"),
        sikemux_view::device::OrgRole::Guest => t!("Guest"),
    }
}

/// The mark of an org whose Team plan has lapsed.
pub fn plan_lapsed_mark(size: f32, cx: &App) -> Svg {
    icon(Icon::Pause, size).text_color(Tokens::get(cx).warn)
}

/// A page's site icon, or a globe while the page has none.
pub fn favicon(site: Option<std::sync::Arc<gpui_kit::Image>>, size: f32, cx: &App) -> AnyElement {
    match site {
        Some(site) => img(crate::picture::sharp_contain(site, size))
            .size(px(size))
            .flex_none()
            .into_any_element(),
        None => icon(Icon::Globe, size)
            .text_color(Tokens::get(cx).text_tertiary)
            .flex_none()
            .into_any_element(),
    }
}

/// A square that centres what it holds, so marks of any drawing line up.
pub fn mark_box(size: f32, child: impl IntoElement) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(child)
}

/// One line of UI text that never wraps.
pub fn text(value: impl Into<SharedString>, size: f32, weight: FontWeight) -> Div {
    div()
        .text_size(crate::theme::ui_text(size))
        .font_weight(weight)
        .whitespace_nowrap()
        .child(value.into())
}

/// How wide `value` draws as `text` sets it at `size` and `weight`.
pub fn text_width(
    value: &SharedString,
    size: f32,
    weight: FontWeight,
    window: &mut Window,
    cx: &App,
) -> gpui_kit::Pixels {
    let run = gpui_kit::TextRun {
        len: value.len(),
        font: gpui_kit::Font {
            weight,
            ..gpui_kit::font(crate::theme::ui_font())
        },
        color: Tokens::get(cx).text_primary,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let size = crate::theme::ui_text(size).to_pixels(window.rem_size());
    window
        .text_system()
        .shape_line(value.clone(), size, &[run], None)
        .width
}

/// What a row says about itself after its title: 11px in the tertiary ink.
pub fn meta(value: impl Into<SharedString>, cx: &App) -> Div {
    text(value, TEXT_2XS, FontWeight::NORMAL).text_color(Tokens::get(cx).text_tertiary)
}

/// What the machine says: the mono face, with tabular figures and its icon glyphs.
pub fn mono(value: impl Into<SharedString>, size: f32, cx: &App) -> Div {
    let mut mono = text(value, size, FontWeight::NORMAL)
        .font_family(theme::mono_font())
        .font_features(theme::tabular())
        .text_color(Tokens::get(cx).text_tertiary);
    mono.text_style().font_fallbacks = theme::mono().fallbacks;
    mono
}

/// YOLO's letters, each in the next colour of the rainbow the app paints it with.
pub fn rainbow(word: &str, size: f32, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let colors = [t.accent, t.cmd, t.danger, t.warn, t.live];
    div().flex().children(
        word.chars()
            .zip(colors.iter().cycle())
            .map(|(letter, color)| {
                text(letter.to_string(), size, FontWeight::SEMIBOLD)
                    .letter_spacing(0.08)
                    .text_color(*color)
            }),
    )
}

/// A group's spaced capitals.
pub fn caps(value: &str, cx: &App) -> Div {
    text(value.to_uppercase(), TEXT_2XS, FontWeight::MEDIUM)
        .letter_spacing(0.2)
        .line_height(crate::theme::ui_text(TEXT_LG))
        .text_color(Tokens::get(cx).text_tertiary)
}

/// `words` starting with a capital, for words from elsewhere shown as a line of their own.
pub fn sentence_case(words: &str) -> String {
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// `value` with the letters a search for `query` found in it in the primary ink at semibold,
/// as every list that narrows to what is typed shows why a row is there.
pub fn found(value: impl Into<SharedString>, query: &str, cx: &App) -> StyledText {
    found_with(value, query, found_mark(cx))
}

/// How [`found`] marks the letters a search found.
pub fn found_mark(cx: &App) -> HighlightStyle {
    HighlightStyle {
        color: Some(Tokens::get(cx).text_primary),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..HighlightStyle::default()
    }
}

/// As [`found`], with the mark already looked up.
pub fn found_with(value: impl Into<SharedString>, query: &str, mark: HighlightStyle) -> StyledText {
    let value = value.into();
    let marks: Vec<_> = crate::fuzzy::matched(query, &value)
        .into_iter()
        .map(|range| (range, mark))
        .collect();
    StyledText::new(value).with_highlights(marks)
}

/// A shortcut as the system draws key names.
pub fn kbd(keys: impl Into<SharedString>, cx: &App) -> Div {
    text(keys, TEXT_2XS, FontWeight::MEDIUM)
        .font_family(theme::kbd_font())
        .line_height(crate::theme::ui_text(TEXT_2XS))
        .text_color(Tokens::get(cx).text_tertiary)
}

/// A shortcut in a key's box, sunken under the text around it.
pub fn keycap(keys: impl Into<SharedString>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    kbd(keys, cx)
        .flex_none()
        .px(theme::SPACE_1H)
        .py(px(1.))
        .line_height(theme::ui_text(theme::TEXT_SM))
        .flex()
        .justify_center()
        .border(crate::theme::border())
        .border_color(t.border)
        .bg(t.surface_sunken)
        .rounded(theme::radius_1())
}

/// A rounded frame over the shell, as the rails and panes are.
pub fn panel(cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(t.surface)
        .border(crate::theme::border())
        .border_color(t.border)
        .rounded(theme::radius_3())
}

/// How something reachable stands, as its 7px dot says.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Pending,
    /// A hollow ring: there, but not connected or not signed in.
    Idle,
    Failed,
}

pub fn dot(tone: Tone, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let dot = div().size(px(7.)).rounded_full();
    match tone {
        Tone::Ok => dot.bg(t.live),
        Tone::Pending => dot.bg(t.warn),
        Tone::Idle => {
            let mut ring = dot.border_color(t.text_tertiary);
            let width = Some(px(1.5).into());
            ring.style().border_widths = gpui_kit::EdgesRefinement {
                top: width,
                right: width,
                bottom: width,
                left: width,
            };
            ring
        }
        Tone::Failed => dot.bg(t.danger),
    }
}

/// The spinner a row of running work ends on.
pub fn working(size: f32, tint: Hsla) -> AnyElement {
    use gpui_kit::component::Sizable;
    gpui_kit::component::spinner::Spinner::new()
        .with_size(px(size))
        .color(tint)
        .into_any_element()
}

/// Ticks `tick` wide across, lit in `ink` as far as `share` of the way; the last one lights only
/// when it is full.
pub fn ruler(share: f32, tick: f32, ink: Hsla, faint: Hsla) -> gpui_kit::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let ticks = (f32::from(bounds.size.width) / 4.).floor() as usize;
            let lit = match share < 1. {
                true => ((ticks as f32 * share).ceil() as usize).min(ticks.saturating_sub(1)),
                false => ticks,
            };
            for at in 0..ticks {
                let left = bounds.origin.x + px(at as f32 * 4.);
                let mark = Bounds::new(
                    point(left, bounds.origin.y),
                    size(px(tick), bounds.size.height),
                );
                window.paint_quad(gpui_kit::fill(mark, if at < lit { ink } else { faint }));
            }
        },
    )
}

/// A ring `size` across, filled clockwise from the top in its tint as far as the percent,
/// over a full track; only the track without a fill.
pub fn ring(filled: Option<(f64, Hsla)>, size: f32, stroke: f32, track: Hsla) -> impl IntoElement {
    let filled = filled.and_then(|(percent, tint)| {
        let turn = (percent / 100.).clamp(0., 0.999) as f32;
        (turn > 0.005).then_some((0., turn, tint))
    });
    arcs(filled, size, stroke, track)
}

/// A ring `size` across: a full track, with an arc over it in its tint from one turn to the
/// other, measured clockwise from the top.
fn arcs(over: Option<(f32, f32, Hsla)>, size: f32, stroke: f32, track: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let radius = (size - stroke) / 2.;
            let centre = bounds.center();
            let at = |turn: f32| {
                centre
                    + point(
                        px(radius * (turn * TAU).sin()),
                        px(-radius * (turn * TAU).cos()),
                    )
            };
            let arc = |from: f32, to: f32| {
                let mut path = PathBuilder::stroke(px(stroke));
                path.move_to(at(from));
                path.arc_to(
                    point(px(radius), px(radius)),
                    px(0.),
                    to - from > 0.5,
                    true,
                    at(to),
                );
                path.build().ok()
            };
            for (from, to) in [(0., 0.5), (0.5, 1.)] {
                if let Some(path) = arc(from, to) {
                    window.paint_path(path, track);
                }
            }
            if let Some((from, to, tint)) = over {
                if let Some(path) = arc(from, to) {
                    window.paint_path(path, tint);
                }
            }
        },
    )
    .size(px(size))
    .flex_none()
}

/// Forgets the driver's spots named from `prefix`, before a view draws them again; nothing in
/// other builds.
pub fn forget_spots(_prefix: impl FnOnce() -> String) {
    #[cfg(feature = "drive")]
    crate::drive::forget_spots(&_prefix());
}

/// Where the test bundle's driver can find this element to click it; nothing in other builds.
pub fn spot(_name: impl FnOnce() -> String) -> Option<AnyElement> {
    #[cfg(feature = "drive")]
    return Some(crate::drive::spot(_name()));
    #[cfg(not(feature = "drive"))]
    None
}
