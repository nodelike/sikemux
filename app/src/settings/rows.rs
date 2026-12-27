//! What every settings page is made of: sections under a heading, and rows
//! with a name, a line about them, and the control that changes them.

use sikemux_view::prefs::PreferenceChange;
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::IndexPath;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, AnyElement, App, AppContext, Bounds, Context, Div, Entity, Global, Hsla,
    IntoElement, ParentElement, Pixels, SharedString, Styled, Subscription, Window,
};

use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_2, SPACE_3, SPACE_4, TEXT_2XS_H, TEXT_LG, TEXT_SM,
    TEXT_XS,
};
use crate::ui;
use crate::workbench::Workbench;

/// The name of the page being drawn. A section named as its page leaves its name to the page's
/// header and shows only what it says beside and under it.
pub struct Shown(pub &'static str);

impl Global for Shown {}

/// The section a search led to, and where it was last drawn, so settings can scroll it to the top.
#[derive(Default)]
pub struct Reveal(pub Option<(&'static str, DrawnAt)>);

/// Where a section was last drawn, once it has been.
pub type DrawnAt = Rc<Cell<Option<Bounds<Pixels>>>>;

impl Global for Reveal {}

/// The fill under the settings sheet: softens a backdrop picture behind text when solid,
/// and clears when the window is see-through so Settings and Playbook match every other pane.
pub fn card_fill(cx: &App) -> Hsla {
    if crate::see_through::clear(cx) {
        return Hsla::transparent_black();
    }
    let t = Tokens::get(cx);
    t.surface.opacity(if t.dark { 0.84 } else { 0.9 })
}

/// A section of a page: its name in spaced capitals over a hairline, a count or state beside
/// it, a line under it, and its rows. One a search led to is lit for a moment.
pub fn section(
    title: impl Into<SharedString>,
    meta: Option<SharedString>,
    sub: Option<SharedString>,
    flash: bool,
    body: impl IntoElement,
    cx: &App,
) -> AnyElement {
    section_with(title, meta, None, sub, flash, body, cx)
}

/// A section as [`section`] draws it, with `action` at the far end of its heading.
pub fn section_with(
    title: impl Into<SharedString>,
    meta: Option<SharedString>,
    action: Option<AnyElement>,
    sub: Option<SharedString>,
    flash: bool,
    body: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let title: SharedString = title.into();
    let named = !title.is_empty()
        && cx
            .try_global::<Shown>()
            .is_none_or(|shown| shown.0 != title.as_ref());
    let headed = named || meta.is_some() || action.is_some() || sub.is_some();
    let heading = div()
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .px(SPACE_4)
        .pb(SPACE_2)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .when(named || meta.is_some() || action.is_some(), |heading| {
            heading.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(SPACE_3)
                    .gap_y(SPACE_2)
                    .min_h(px(22.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(if named { 120. } else { 0. }))
                            .flex()
                            .flex_wrap()
                            .items_baseline()
                            .gap_x(SPACE_2)
                            .when(named, |line| {
                                line.child(
                                    ui::caps(crate::i18n::tr(&title), cx).whitespace_nowrap(),
                                )
                            })
                            .children(meta.map(|meta| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(crate::theme::ui_text(TEXT_2XS_H))
                                    .text_color(t.text_tertiary)
                                    .child(meta)
                            })),
                    )
                    .children(action.map(|action| div().flex_none().max_w_full().child(action))),
            )
        })
        .children(sub.map(|sub| {
            div()
                .max_w(px(560.))
                .text_size(crate::theme::ui_text(TEXT_XS))
                .line_height(crate::theme::ui_text(17.))
                .text_color(t.text_secondary)
                .child(sub)
        }));
    div()
        .relative()
        .mx(-SPACE_4)
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(theme::radius_3())
        .when(flash, |sheet| sheet.bg(t.surface_chosen))
        .when(headed, |sheet| sheet.child(heading))
        .child(div().mb(px(-1.)).flex().flex_col().child(body))
        .children(reveal_mark(&title, cx))
        .into_any_element()
}

/// Marks where `section` is drawn when a search wants it scrolled to, for a
/// part of a page that has no heading of its own.
pub fn reveal_mark(section: &str, cx: &App) -> Option<AnyElement> {
    if section.is_empty() {
        return None;
    }
    let (_, at) =
        (cx.try_global::<Reveal>()?.0.clone()).filter(|(wanted, _)| *wanted == section)?;
    let mark = canvas(
        move |bounds, window, _| {
            at.set(Some(bounds));
            window.refresh();
        },
        |_, _, _, _| {},
    );
    Some(mark.absolute().size_full().into_any_element())
}

/// A section with no heading, for one that is one picture of itself.
pub fn card(flash: bool, body: impl IntoElement, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .mx(-SPACE_4)
        .overflow_hidden()
        .rounded(theme::radius_3())
        .when(flash, |sheet| sheet.bg(t.surface_chosen))
        .child(body)
        .into_any_element()
}

/// A row in a section: what it is, a line about it, and its control.
pub fn row(
    label: impl Into<SharedString>,
    about: Option<&'static str>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    row_with(None, label, about.map(SharedString::from), control, cx)
}

/// A row with a mark before its name, and a line about it made as it is drawn.
pub fn row_with(
    mark: Option<AnyElement>,
    label: impl Into<SharedString>,
    about: Option<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    let about = about.map(|about| about_line(about, Tokens::get(cx).text_tertiary));
    row_parts(mark, label.into(), about, control, cx)
}

/// The line under a row's name, in `color`.
pub fn about_line(about: SharedString, color: Hsla) -> AnyElement {
    div()
        .text_size(crate::theme::ui_text(TEXT_2XS_H))
        .line_height(crate::theme::ui_text(TEXT_LG))
        .text_color(color)
        .child(about)
        .into_any_element()
}

/// How narrow a row's name and its line may get before the control moves under them, so a line such
/// as an agent's release never breaks inside a number.
const NAME_ROOM: Pixels = px(210.);

/// A row whose name and line under it are drawn by the page. The name keeps its width;
/// where the row is too narrow, the control moves under it.
pub fn row_parts(
    mark: Option<AnyElement>,
    label: impl IntoElement,
    about: Option<AnyElement>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    laid_out(mark, label, about, control, false, cx)
}

/// A row whose name and line under it end in an ellipsis where the row is too narrow, so its
/// control always keeps its place.
pub fn row_keeping_control(
    mark: Option<AnyElement>,
    label: impl Into<SharedString>,
    about: Option<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx);
    let about = about.map(|about| {
        div()
            .truncate()
            .text_size(crate::theme::ui_text(TEXT_2XS_H))
            .line_height(crate::theme::ui_text(TEXT_LG))
            .text_color(t.text_tertiary)
            .child(about)
            .into_any_element()
    });
    let label = div().truncate().child(label.into());
    laid_out(mark, label, about, control, true, cx)
}

fn laid_out(
    mark: Option<AnyElement>,
    label: impl IntoElement,
    about: Option<AnyElement>,
    control: impl IntoElement,
    name_gives_way: bool,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx);
    let named = div()
        .flex()
        .items_center()
        .gap(SPACE_4)
        .flex_grow(1.)
        .map(|named| match name_gives_way {
            true => named.min_w_0(),
            false => named.flex_basis(NAME_ROOM).min_w(NAME_ROOM),
        })
        .children(mark)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(SPACE_0)
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_size(crate::theme::ui_text(TEXT_SM))
                        .text_color(t.text_primary)
                        .child(label),
                )
                .children(about),
        );
    div()
        .flex()
        .when(!name_gives_way, |row| row.flex_wrap())
        .items_center()
        .gap(SPACE_4)
        .px(SPACE_4)
        .py(px(10.))
        .border_b(crate::theme::border())
        .border_color(t.line_soft)
        .child(named)
        .child(div().flex_none().ml_auto().child(control))
}

/// The chevron before a row that opens in place, turned down while it is open.
pub fn chevron(key: impl Into<SharedString>, open: bool, cx: &App) -> impl IntoElement {
    crate::motion::turn(
        key,
        crate::motion::fold_angle(open),
        crate::motion::DETAIL_FOLD,
        ui::icon(crate::icons::Icon::Chevron, 12.).text_color(Tokens::get(cx).text_tertiary),
    )
}

/// A row that opens `sub` in its page's place: its name, what it is set to, and a chevron.
pub fn nav(
    label: impl Into<SharedString>,
    about: Option<SharedString>,
    value: Option<SharedString>,
    sub: crate::settings::Sub,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    use crate::ui::Clicks;
    use gpui_kit::InteractiveElement;
    let t = Tokens::get(cx);
    let this = this.clone();
    let control = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .children(value.map(|value| {
            div()
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(value)
        }))
        .child(ui::icon(crate::icons::Icon::Chevron, 13.).text_color(t.text_tertiary));
    row_with(None, label, about, control, cx)
        .id(SharedString::from(format!("settings-sub-{sub:?}")))
        .cursor_pointer()
        .hover(|style| style.bg(t.surface_hover))
        .clicks(move |_, _, cx| {
            this.update(cx, |bench, cx| {
                crate::settings::open_sub(bench, Some(sub), cx)
            })
        })
        .into_any_element()
}

/// A switch that sets a boolean preference, as `change` says.
pub fn switch(
    id: &'static str,
    change: fn(bool) -> PreferenceChange,
    on: bool,
    this: &Entity<Workbench>,
) -> Switch {
    let this = this.clone();
    Switch::new(id)
        .checked(on)
        .on_change(move |on: &bool, _: &mut Window, cx: &mut App| {
            let on = *on;
            this.update(cx, |bench, _| super::set(bench, change(on)))
        })
}

/// A line of quiet text in place of a section's rows.
pub fn note(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .px(SPACE_4)
        .py(SPACE_3)
        .text_size(crate::theme::ui_text(TEXT_XS))
        .text_color(t.text_tertiary)
        .child(text.into())
        .into_any_element()
}

/// A dropdown of fixed choices, which a page keeps between frames.
pub struct Choice {
    state: Entity<SelectState<Vec<SharedString>>>,
    _picked: Subscription,
}

impl Choice {
    /// Offers `labels` with the one at `chosen` showing; `pick` hears the place of the one chosen.
    pub fn new(
        labels: Vec<impl Into<SharedString>>,
        chosen: usize,
        pick: impl Fn(&mut Workbench, usize, &mut Context<Workbench>) + 'static,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let labels: Vec<SharedString> = labels.into_iter().map(Into::into).collect();
        let offered = labels.clone();
        let state = cx.new(|cx| SelectState::new(labels, Some(IndexPath::new(chosen)), window, cx));
        let picked = cx.subscribe(
            &state,
            move |bench, _, event: &SelectEvent<Vec<SharedString>>, cx| {
                let SelectEvent::Confirm(Some(label)) = event else {
                    return;
                };
                if let Some(at) = offered.iter().position(|offered| offered == label) {
                    pick(bench, at, cx);
                }
            },
        );
        Self {
            state,
            _picked: picked,
        }
    }

    pub fn view(&self) -> Select<Vec<SharedString>> {
        Select::new(&self.state).w(px(220.))
    }
}
