//! The list ⌃Tab and ⌃` step through while ⌃ is held: one panel, its columns in line on every row.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, linear_color_stop, linear_gradient, point, px, AnyElement, ClickEvent, Context, Div,
    ElementId, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window,
};

use super::switcher::Held;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_2, SPACE_3, TEXT_LG, TEXT_MD, TEXT_SM, TEXT_XS, TEXT_XS_H};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

const WIDTH: f32 = 520.;
/// The head's height and the foot's.
const EDGE: f32 = 42.;
const ROW: f32 = 36.;
const CAP: f32 = 19.;
const SHOWN: f32 = 10.;
const NAME_MOST: f32 = 260.;
/// A long name narrows to this to leave room for where it lives.
const NAME_LEAST: f32 = 200.;
/// What a row's name, where it lives and state share, with the panel's side borders.
const WORDS: f32 = 440.;
const MARK: f32 = 20.;
const STATE_GAP: f32 = 8.;
const STATE_MARK: f32 = 16.;
const FADE: f32 = 22.;

pub(crate) enum SwitchMark {
    /// A line icon on a tile, in its own colour when that says something.
    Glyph(Icon, Option<Hsla>),
    /// A face or a logo, drawn to fill the mark's box.
    Drawn(AnyElement),
}

impl SwitchMark {
    /// How wide a face or a logo is drawn.
    pub(crate) const SIZE: f32 = MARK;
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum StateWords {
    NeedsYou,
    New,
}

impl StateWords {
    fn said(self) -> SharedString {
        match self {
            Self::NeedsYou => t!("Needs you").into(),
            Self::New => t!("New").into(),
        }
    }
}

pub(crate) struct SwitchState {
    pub words: Option<StateWords>,
    pub mark: AnyElement,
}

pub(crate) struct SwitchRow {
    /// Where it stands among what is stepped through.
    pub place: usize,
    pub mark: SwitchMark,
    pub name: SharedString,
    pub detail: Option<SharedString>,
    pub state: Option<SwitchState>,
}

/// Keeps the row stepped to in view, and leaves the list where the person scrolls it until the
/// next step.
#[derive(Default)]
pub(crate) struct Following {
    scroll: ScrollHandle,
    shown: Cell<Option<usize>>,
}

impl Following {
    /// How far down a list of `count` rows in `room` is scrolled, with `at` in view.
    fn offset(&self, at: usize, count: usize, room: f32) -> f32 {
        let down = -f32::from(self.scroll.offset().y);
        if self.shown.replace(Some(at)) == Some(at) {
            return down;
        }
        // The rows either side show too, so a step always shows what the next one reaches.
        let (above, below) = ((at as f32 - 1.) * ROW, (at as f32 + 2.) * ROW);
        let furthest = (list_height(count) - room).max(0.);
        let down = down.max(below - room).min(above).clamp(0., furthest);
        self.scroll.set_offset(point(px(0.), px(-down)));
        down
    }
}

fn list_height(count: usize) -> f32 {
    count as f32 * ROW + f32::from(SPACE_2)
}

pub(crate) struct SwitchList<'a> {
    pub id: &'static str,
    pub title: SharedString,
    /// The key that steps through it.
    pub key: SharedString,
    pub held: Held,
    pub at: usize,
    pub following: &'a Following,
    pub rows: Vec<SwitchRow>,
}

/// How wide the name column is on every row.
fn name_width(rows: &[SwitchRow], window: &mut Window, cx: &mut Context<Workbench>) -> f32 {
    let (mut name, mut rest): (f32, f32) = (0., 0.);
    for row in rows {
        let mut wide = |said: &SharedString, size, weight| {
            f32::from(ui::text_width(said, size, weight, window, cx)).ceil()
        };
        name = name.max(wide(&row.name, TEXT_MD, FontWeight::MEDIUM));
        let detail = row.detail.as_ref().map_or(0., |said| {
            wide(said, TEXT_XS_H, FontWeight::NORMAL) + f32::from(SPACE_2)
        });
        let state = row.state.as_ref().map_or(0., |state| {
            let words = state.words.map_or(0., |words| {
                wide(&words.said(), TEXT_XS, FontWeight::MEDIUM) + STATE_GAP
            });
            f32::from(SPACE_3) + words + STATE_MARK
        });
        rest = rest.max(detail + state);
    }
    name.min((WORDS - 2. * f32::from(theme::border()) - rest).clamp(NAME_LEAST, NAME_MOST))
}

/// The panel over the dimmed window. `pick` opens the row clicked.
pub(crate) fn overlay(
    list: SwitchList,
    pick: impl Fn(&mut Workbench, usize, &mut Context<Workbench>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let view = window.viewport_size();
    let (wide, tall) = (f32::from(view.width), f32::from(view.height));
    let top = (tall * 0.13).round();
    let count = list.rows.len();
    let most = tall - top - 2. * EDGE - 24.;
    let room = (SHOWN * ROW + f32::from(SPACE_2))
        .min(most.max(3. * ROW))
        .min(list_height(count));
    let at = (list.rows.iter())
        .position(|row| row.place == list.at)
        .unwrap_or(0);
    let down = list.following.offset(at, count, room);
    let over = list_height(count) - room;

    let name = name_width(&list.rows, window, cx);
    let rows: Vec<AnyElement> = (list.rows.into_iter())
        .map(|row| {
            let (place, pick) = (row.place, pick.clone());
            let pick = cx.listener(move |bench, _: &ClickEvent, _, cx| pick(bench, place, cx));
            let pick = Rc::new(pick);
            let held_pick = pick.clone();
            self::row((list.id, place), row, place == list.at, name, &t)
                .debug_selector(|| format!("switch-row-{place}"))
                .clicks(move |event, window, cx| pick(event, window, cx))
                // macOS makes a click with ⌃ held a right click.
                .on_aux_click(move |event, window, cx| {
                    if event.is_secondary() {
                        held_pick(event, window, cx);
                    }
                })
                .into_any_element()
        })
        .collect();

    let fade = |angle: f32| {
        let ground = t.surface_overlay;
        div()
            .absolute()
            .left_0()
            .right_0()
            .h(px(FADE))
            .bg(linear_gradient(
                angle,
                linear_color_stop(ground.opacity(0.6), 0.),
                linear_color_stop(ground.opacity(0.), 1.),
            ))
    };
    let thumb = room * room / list_height(count);
    div()
        .absolute()
        .inset_0()
        .flex()
        .justify_center()
        .items_start()
        .pt(px(top))
        .bg(theme::scrim())
        .child(
            ui::float(cx)
                .occlude()
                .w(px(WIDTH.min(wide - 24.)))
                .bg(t.surface_overlay)
                .when(t.dark, |panel| panel.border_color(t.border_strong))
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(EDGE))
                        .px(px(18.))
                        .child(
                            ui::text(list.title, TEXT_SM, FontWeight::MEDIUM)
                                .text_color(t.text_secondary),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .h(px(room))
                        .child(
                            div()
                                .id(list.id)
                                .size_full()
                                .flex()
                                .flex_col()
                                .px(SPACE_2)
                                .pb(SPACE_2)
                                .overflow_y_scroll()
                                .track_scroll(&list.following.scroll)
                                .children(rows),
                        )
                        .when(down > 2., |list| list.child(fade(180.).top_0()))
                        .when(over - down > 2., |list| list.child(fade(0.).bottom_0()))
                        .when(over > 2., |list| {
                            list.child(
                                div()
                                    .absolute()
                                    .right(px(3.))
                                    .top(px(down / over * (room - thumb)))
                                    .w(px(3.))
                                    .h(px(thumb))
                                    .rounded(px(2.))
                                    .bg(t.border_strong),
                            )
                        }),
                )
                .child(foot(list.key, list.held, &t, cx)),
        )
        .into_any_element()
}

fn row(
    id: impl Into<ElementId>,
    row: SwitchRow,
    chosen: bool,
    name: f32,
    t: &Tokens,
) -> gpui_kit::Stateful<Div> {
    let (hover, quiet) = match chosen {
        true => (t.surface_chosen, t.text_secondary),
        false => (t.surface_hover, t.text_tertiary),
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_3)
        .h(px(ROW))
        .px(px(10.))
        .rounded(px(8.))
        .cursor_pointer()
        .when(chosen, |row| row.bg(t.surface_chosen))
        .hover(move |style| style.bg(hover))
        .child(mark(row.mark, chosen, t))
        .child(
            ui::text(row.name, TEXT_MD, FontWeight::MEDIUM)
                .flex_none()
                .w(px(name))
                .truncate()
                .text_color(t.text_primary),
        )
        .child(
            ui::text(
                row.detail.unwrap_or_default(),
                TEXT_XS_H,
                FontWeight::NORMAL,
            )
            .flex_1()
            .min_w_0()
            .pl(SPACE_2)
            .truncate()
            .text_color(quiet),
        )
        .children(row.state.map(|state| {
            let words = state.words.map(|words| {
                let tint = match words {
                    // On a light theme's chosen row amber alone is hard to read.
                    StateWords::NeedsYou if chosen && !t.dark => {
                        t.warn.blend(t.text_primary.opacity(0.1))
                    }
                    StateWords::NeedsYou => t.warn,
                    StateWords::New => quiet,
                };
                ui::text(words.said(), TEXT_XS, FontWeight::MEDIUM).text_color(tint)
            });
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(STATE_GAP))
                .children(words)
                .child(state.mark)
        }))
}

fn mark(mark: SwitchMark, chosen: bool, t: &Tokens) -> Div {
    let (glyph, tint) = match mark {
        SwitchMark::Drawn(drawn) => return ui::mark_box(MARK, drawn),
        SwitchMark::Glyph(glyph, tint) => (glyph, tint),
    };
    let (ground, edge, ink) = match (chosen, t.dark) {
        (false, _) => (t.surface_chosen, t.border.opacity(0.), t.text_secondary),
        (true, true) => (
            t.surface_active,
            t.text_primary.opacity(0.16),
            t.text_primary,
        ),
        (true, false) => (t.surface, t.text_primary.opacity(0.18), t.text_primary),
    };
    ui::mark_box(MARK, ui::icon(glyph, 12.5).text_color(tint.unwrap_or(ink)))
        .rounded(theme::radius_2())
        .border_1()
        .border_color(edge)
        .bg(ground)
}

fn foot(key: SharedString, held: Held, t: &Tokens, cx: &Context<Workbench>) -> Div {
    let cap = |keys: SharedString| {
        // The system font's ` is a speck at the size of the other keys.
        let tick = keys == "`";
        ui::keycap(keys, cx)
            .min_w(px(21.))
            .h(px(CAP))
            .items_center()
            .border_color(t.border_strong)
            .text_color(t.text_secondary)
            .when(tick, |cap| {
                cap.text_size(theme::ui_text(TEXT_LG)).pt(px(5.)).pb_0()
            })
    };
    let words = |words: SharedString| ui::text(words, TEXT_XS, FontWeight::NORMAL);
    let hint = |caps: Vec<SharedString>, said: SharedString| {
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(CAP))
            .gap(px(6.))
            .child(div().flex().gap(px(3.)).children(caps.into_iter().map(cap)))
            .child(words(said))
    };
    let shift = match cfg!(target_os = "macos") {
        true => "⇧",
        false => "Shift",
    };
    // Each language puts the key where its own sentence has it.
    let release = t!("Release {held} to open", held = HELD_KEY);
    let (before, after) = release.split_once(HELD_KEY).unwrap_or((&release, ""));
    // A comma or a particle that touches the key in the sentence touches it here too.
    let (lead, trail) = (before.trim_end(), after.trim_start());
    let gap = |said: &str, trimmed: &str| px(if said.len() > trimmed.len() { 6. } else { 0. });
    let (lead_gap, trail_gap) = (gap(before, lead), gap(after, trail));
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_3)
        .h(px(EDGE))
        .px(px(18.))
        .border_t(theme::border())
        .border_color(t.border)
        .text_color(t.text_tertiary)
        .child(
            // A hint with no room wraps out of sight whole, so none is cut short.
            div()
                .flex()
                .flex_1()
                .flex_wrap()
                .min_w_0()
                .h(px(CAP))
                .overflow_hidden()
                .gap_x(SPACE_3)
                .child(hint(vec![key.clone()], t!("Next").into()))
                .child(hint(vec![shift.into(), key], t!("Back").into()))
                .child(hint(vec!["Esc".into()], t!("Cancel").into())),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .child(words(lead.to_owned().into()).mr(lead_gap))
                .child(cap(held.glyph().into()))
                .child(words(trail.to_owned().into()).ml(trail_gap)),
        )
}

/// Stands for the held key while its sentence is put together.
const HELD_KEY: &str = "\u{fffc}";
