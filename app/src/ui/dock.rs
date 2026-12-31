//! A list docked over the top edge of what it serves, such as the composer's menu of
//! agents, files and commands: rows with a mark, a name, what it is and the project it lives
//! in, one of them picked, chosen by click or by the keys its owner binds.

use std::rc::Rc;

use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, AnyElement, App, Div, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, RenderOnce, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Window,
};

use super::icon as ui_icon;
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_2XS_H, TEXT_3XS_H,
};

type Choose = Rc<dyn Fn(&mut Window, &mut App)>;

/// One row: a mark, a name, what it is, and what goes at its far end.
pub struct DockRow {
    name: SharedString,
    mark: Option<AnyElement>,
    detail: Option<SharedString>,
    /// The project it lives in.
    place: Option<SharedString>,
    /// How the thing stands, such as an agent at work, drawn at the row's far end.
    state: Option<AnyElement>,
    aside: Option<SharedString>,
    /// A hairline above it, where a different kind of row starts.
    divided: bool,
    /// The name is what the machine says, such as a path or a command.
    code: bool,
    choose: Choose,
}

impl DockRow {
    pub fn new(name: impl Into<SharedString>, choose: Choose) -> Self {
        Self {
            name: name.into(),
            mark: None,
            detail: None,
            place: None,
            state: None,
            aside: None,
            divided: false,
            code: false,
            choose,
        }
    }

    pub fn mark(mut self, mark: impl IntoElement) -> Self {
        self.mark = Some(mark.into_any_element());
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn state(mut self, state: Option<AnyElement>) -> Self {
        self.state = state;
        self
    }

    pub fn aside(mut self, aside: Option<SharedString>) -> Self {
        self.aside = aside;
        self
    }

    pub fn place(mut self, project: impl Into<SharedString>) -> Self {
        self.place = Some(project.into());
        self
    }

    pub fn divided(mut self, divided: bool) -> Self {
        self.divided = divided;
        self
    }

    pub fn code(mut self) -> Self {
        self.code = true;
        self
    }
}

/// One of the kinds of thing a menu can list, in its heading: the key that asks for it and its
/// name. A click switches the menu to it.
pub struct DockScope {
    pub icon: Icon,
    pub label: SharedString,
    pub on: bool,
    pub choose: Choose,
}

#[derive(IntoElement)]
pub struct DockMenu {
    rows: Vec<DockRow>,
    selected: usize,
    /// What the menu says while it has no rows.
    empty: Option<SharedString>,
    /// What it lists is on its way, so rows the size of real ones hold its height.
    loading: bool,
    /// What it lists, as the kinds it can switch between or a title, and what taking a row
    /// does, over its rows.
    heading: Option<(Lead, SharedString)>,
    /// What was typed to narrow it, whose letters its rows mark.
    query: SharedString,
    /// Where the menu's rows are scrolled, so arrow keys keep the picked row in sight.
    scroll: Option<ScrollHandle>,
}

enum Lead {
    Scopes(Vec<DockScope>),
    Title(SharedString),
}

/// How wide each loading row's last bar is, as the Mac draws them.
const LOADING_ROWS: [f32; 3] = [0.72, 0.54, 0.63];
/// How tall the menu's row list grows before it scrolls vertically.
const ROWS_MAX_HEIGHT: f32 = 300.;

impl DockMenu {
    pub fn new(rows: Vec<DockRow>, selected: usize) -> Self {
        Self {
            rows,
            selected,
            empty: None,
            loading: false,
            heading: None,
            query: SharedString::default(),
            scroll: None,
        }
    }

    /// Marks in each row the letters `query` found there.
    pub fn found(mut self, query: impl Into<SharedString>) -> Self {
        self.query = query.into();
        self
    }

    /// Tracks scroll on the menu's row list so keyboard stepping keeps the picked row visible.
    pub fn scroll(mut self, scroll: ScrollHandle) -> Self {
        self.scroll = Some(scroll);
        self
    }

    /// A menu whose rows are on their way.
    pub fn loading() -> Self {
        Self {
            loading: true,
            ..Self::new(Vec::new(), 0)
        }
    }

    /// A menu with nothing to offer, saying why.
    pub fn empty(text: impl Into<SharedString>) -> Self {
        Self {
            empty: Some(text.into()),
            ..Self::new(Vec::new(), 0)
        }
    }

    pub fn heading(mut self, scopes: Vec<DockScope>, aside: impl Into<SharedString>) -> Self {
        self.heading = Some((Lead::Scopes(scopes), aside.into()));
        self
    }

    /// A heading that names what the menu lists, for one that switches to nothing else.
    pub fn titled(
        mut self,
        title: impl Into<SharedString>,
        aside: impl Into<SharedString>,
    ) -> Self {
        self.heading = Some((Lead::Title(title.into()), aside.into()));
        self
    }
}

impl RenderOnce for DockMenu {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let (query, mark) = (self.query.clone(), super::found_mark(cx));
        let rows: Vec<AnyElement> = self
            .rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                let hairline = (row.divided && index > 0).then(|| {
                    div()
                        .mx(SPACE_2H)
                        .my(SPACE_1)
                        .h(crate::theme::border())
                        .bg(t.line_soft)
                });
                let (name_query, place_query) = match row.place.is_some() {
                    true => query
                        .split_once([':', '/'])
                        .unwrap_or((query.as_str(), query.as_str())),
                    false => (query.as_str(), query.as_str()),
                };
                let choose = row.choose;
                let aligned = row.place.is_some() || row.state.is_some();
                let line = div()
                    .id(("dock-row", index))
                    .flex_none()
                    .min_h(px(30.))
                    .px(SPACE_2H)
                    .py(px(3.))
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .cursor_pointer()
                    .text_size(crate::theme::ui_text(TEXT_2XS_H))
                    .when(index == self.selected, |line| line.bg(t.surface_chosen))
                    .hover(move |line| line.bg(t.surface_hover))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        choose(window, cx);
                    })
                    .child(
                        div()
                            .w(px(18.))
                            .flex_none()
                            .flex()
                            .justify_center()
                            .children(row.mark),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .when(row.code, |name| name.font_family(theme::mono_font()))
                            .text_color(t.text_primary)
                            .child(super::found_with(row.name, name_query, mark)),
                    )
                    .children(row.detail.map(|detail| {
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(t.text_tertiary)
                            .child(super::found_with(detail, name_query, mark))
                    }))
                    .children(row.place.map(|project| {
                        div()
                            .flex_none()
                            .max_w(px(140.))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(crate::theme::ui_text(TEXT_2XS))
                            .text_color(t.text_tertiary)
                            .child(crate::rail::project_glyph(11., cx))
                            .child(div().min_w_0().truncate().child(super::found_with(
                                project,
                                place_query,
                                mark,
                            )))
                    }))
                    .child(div().flex_1())
                    .children(row.aside.map(|aside| {
                        div()
                            .flex_shrink(1.)
                            .min_w_0()
                            .max_w(relative(0.4))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(crate::theme::ui_text(TEXT_2XS))
                            .text_color(t.text_tertiary)
                            .child(aside)
                    }))
                    .when(aligned, |line| {
                        line.child(
                            div()
                                .w(px(14.))
                                .flex_none()
                                .flex()
                                .justify_center()
                                .children(row.state),
                        )
                    });
                match hairline {
                    Some(hairline) => div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .child(hairline)
                        .child(line)
                        .into_any_element(),
                    None => line.into_any_element(),
                }
            })
            .collect();
        let list = (!rows.is_empty()).then(|| {
            div()
                .id("dock-menu-rows")
                .max_h(px(ROWS_MAX_HEIGHT))
                .overflow_y_scroll()
                .when_some(self.scroll, |list, scroll| list.track_scroll(&scroll))
                .flex()
                .flex_col()
                .children(rows)
        });
        let loading = self.loading;
        let heading = self.heading.map(|(lead, aside)| {
            let (scopes, title) = match lead {
                Lead::Scopes(scopes) => (scopes, None),
                Lead::Title(title) => (Vec::new(), Some(title)),
            };
            div()
                .min_h(px(30.))
                .px(SPACE_1H)
                .pb(px(5.))
                .mb(SPACE_1)
                .border_b(crate::theme::border())
                .border_color(t.line_soft)
                .flex()
                .items_center()
                .gap(SPACE_0)
                .children(scopes.into_iter().enumerate().map(|(index, scope)| {
                    let choose = scope.choose;
                    div()
                        .id(("dock-scope", index))
                        .h(px(24.))
                        .px(px(9.))
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .rounded(theme::radius_2())
                        .cursor_pointer()
                        .text_size(crate::theme::ui_text(TEXT_2XS_H))
                        .text_color(if scope.on {
                            t.text_primary
                        } else {
                            t.text_tertiary
                        })
                        .when(scope.on, |chip| chip.bg(t.surface_chosen))
                        .hover(move |chip| chip.text_color(t.text_primary))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            choose(window, cx);
                        })
                        .map(|chip| match loading && scope.on {
                            true => {
                                chip.child(Spinner::new().with_size(px(12.)).color(t.text_tertiary))
                            }
                            false => chip.child(ui_icon(scope.icon, 12.).text_color(if scope.on {
                                t.text_primary
                            } else {
                                t.text_tertiary
                            })),
                        })
                        .child(scope.label)
                }))
                .children(title.map(|title| {
                    div()
                        .px(SPACE_1)
                        .text_size(crate::theme::ui_text(TEXT_3XS_H))
                        .text_color(t.text_tertiary)
                        .child(title)
                }))
                .child(div().flex_1())
                .when(!aside.is_empty(), |heading| {
                    heading.child(
                        div()
                            .pr(SPACE_1)
                            .font_family(theme::mono_font())
                            .text_size(crate::theme::ui_text(TEXT_2XS))
                            .text_color(t.text_tertiary)
                            .child(aside),
                    )
                })
        });
        let bar = t.text_primary.opacity(0.08);
        let placeholders = LOADING_ROWS.iter().filter(|_| loading).map(|&width| {
            div()
                .min_h(px(30.))
                .px(SPACE_2H)
                .py(px(3.))
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    div()
                        .w(px(16.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .child(Skeleton::new().size(px(12.)).rounded_full().bg(bar)),
                )
                .child(
                    Skeleton::new()
                        .w(px(34.))
                        .h(px(6.))
                        .rounded(theme::radius_1())
                        .bg(bar),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Skeleton::new()
                            .w(relative(width))
                            .h(px(6.))
                            .rounded(theme::radius_1())
                            .bg(bar),
                    ),
                )
        });
        let empty = self.empty.map(|text| {
            div()
                .min_h(px(30.))
                .px(SPACE_2H)
                .flex()
                .items_center()
                .text_size(crate::theme::ui_text(TEXT_3XS_H))
                .text_color(t.text_tertiary)
                .child(text)
        });
        shell(cx)
            .pt(SPACE_1)
            .pb(theme::radius_3() + SPACE_1)
            .children(heading)
            .children(placeholders)
            .children(list)
            .children(empty)
    }
}

/// The sheet that opens over the composer, as wide as it, so nothing of the chat shows at its
/// sides. Its foot runs under the composer's round corners.
pub fn shell(cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(relative(1.))
        .mb(-theme::radius_3())
        .pb(theme::radius_3())
        .flex()
        .flex_col()
        .border_t(crate::theme::border())
        .border_l(crate::theme::border())
        .border_r(crate::theme::border())
        .border_color(t.border)
        .rounded_t(theme::radius_3())
        .bg(t.surface_composer)
        .occlude()
}
