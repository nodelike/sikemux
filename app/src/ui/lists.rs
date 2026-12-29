use crate::ui::Clicks;
use gpui_kit::ListState;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::{Button as BaseButton, Selectable};
use gpui_kit::component::button::{Button as KitButton, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, Anchor, AnyElement, App, ClickEvent, Context, ElementId, FontWeight,
    InteractiveElement, IntoElement, ParentElement, RenderOnce, Role, SharedString,
    StatefulInteractiveElement, Styled, Window,
};
use smallvec::SmallVec;

use super::controls::OnClick;
use super::{caps, icon, mark_box, meta, mono, text};
use crate::icons::Icon;
use crate::motion;
use crate::theme::{
    radius_2, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, SPACE_4, TEXT_2XS, TEXT_XS,
};

/// The hover group a row puts itself in, for a glyph in it that follows its text.
pub const ROW: &str = "row";

/// What sits at the end of a row or tab and makes way for the buttons that show there
/// while the pointer is over `group`.
pub fn gives_way(group: &'static str, element: impl IntoElement) -> gpui_kit::Div {
    div()
        .flex_none()
        .group_hover(group, |hidden| hidden.opacity(0.))
        .child(element)
}

/// The buttons at the trailing edge of a row or tab, shown while the pointer is over `group`
/// in place of what gives way to them.
pub fn hover_actions(group: &'static str) -> gpui_kit::Div {
    div()
        .absolute()
        .right(px(4.))
        .flex()
        .items_center()
        .opacity(0.)
        .group_hover(group, |actions| actions.opacity(1.))
}

/// The rails' row: a mark in its slot, a title, a line under it when it has one,
/// then whatever it adds as children, and a status mark pinned at the right.
#[derive(IntoElement)]
pub struct Row {
    id: ElementId,
    mark: Option<AnyElement>,
    slot: f32,
    title: SharedString,
    /// What shows in place of the title, such as a field while it is edited.
    title_view: Option<AnyElement>,
    quiet: bool,
    disabled: bool,
    bold: bool,
    chosen: bool,
    held: bool,
    /// The chosen surface is a copy gliding onto the row, which draws none of its own yet.
    glided: bool,
    compact: bool,
    centered: bool,
    /// Its height, for a row taller than the rail's.
    height: Option<f32>,
    subtitle: Option<AnyElement>,
    detail: Option<SharedString>,
    detail_tip: Option<SharedString>,
    tip: Option<SharedString>,
    status: Option<AnyElement>,
    right: f32,
    /// The trailing room the row keeps while the pointer is over the hover group named, for
    /// the buttons that show there then.
    hover_right: Option<(&'static str, f32)>,
    trailing: SmallVec<[AnyElement; 2]>,
    on_click: Option<OnClick>,
}

impl Row {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            mark: None,
            slot: 22.,
            title: title.into(),
            title_view: None,
            quiet: false,
            disabled: false,
            bold: false,
            chosen: false,
            held: false,
            glided: false,
            compact: false,
            centered: false,
            height: None,
            subtitle: None,
            detail: None,
            detail_tip: None,
            tip: None,
            status: None,
            right: 8.,
            hover_right: None,
            trailing: SmallVec::new(),
            on_click: None,
        }
    }

    /// The mark and the slot it sits in; rows line their marks up on a 20px
    /// column 4px in, whatever the slot.
    pub fn mark(mut self, slot: f32, mark: impl IntoElement) -> Self {
        self.slot = slot;
        self.mark = Some(mark.into_any_element());
        self
    }

    /// Dims the row and leaves it unlit under the pointer.
    pub fn disabled(mut self) -> Self {
        self.disabled = true;
        self
    }

    /// A note after the title that gives way first when the row is narrow.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// The whole of what the detail says in short, shown when the pointer rests on it.
    pub fn detail_tip(mut self, tip: impl Into<SharedString>) -> Self {
        self.detail_tip = Some(tip.into());
        self
    }

    /// What shows when the pointer rests on the row.
    pub fn tip(mut self, tip: Option<impl Into<SharedString>>) -> Self {
        self.tip = tip.map(Into::into);
        self
    }

    /// A title in the body ink rather than the full one, as the rail's actions.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    pub fn bold(mut self, bold: bool) -> Self {
        self.bold = bold;
        self
    }

    pub fn chosen(mut self, chosen: bool) -> Self {
        self.chosen = chosen;
        self
    }

    /// Lit as if the pointer were on it, while what it opened is showing.
    pub fn held(mut self, held: bool) -> Self {
        self.held = held;
        self
    }

    pub fn glided(mut self, glided: bool) -> Self {
        self.glided = glided;
        self
    }

    /// Centres a two-line row's mark on both lines rather than beside the title, for a
    /// picture as tall as the two.
    pub fn centered(mut self) -> Self {
        self.centered = true;
        self
    }

    pub fn subtitle(mut self, subtitle: impl IntoElement) -> Self {
        self.subtitle = Some(subtitle.into_any_element());
        self
    }

    pub fn title_view(mut self, view: Option<impl IntoElement>) -> Self {
        self.title_view = view.map(IntoElement::into_any_element);
        self
    }

    pub fn status(mut self, status: Option<impl IntoElement>) -> Self {
        self.status = status.map(IntoElement::into_any_element);
        self
    }

    /// A pixel shorter on one line, as the rail's Compact density draws it.
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    /// Keeps `right` free at the trailing edge while the pointer is over `group`, so what
    /// shows there on hover never covers the row's text, and hides the status under it.
    pub fn hover_padding(mut self, group: &'static str, right: f32) -> Self {
        self.hover_right = Some((group, right));
        self
    }

    pub fn padding_right(mut self, right: f32) -> Self {
        self.right = right;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl Selectable for Row {
    fn selected(self, selected: bool) -> Self {
        self.chosen(selected)
    }

    fn is_selected(&self) -> bool {
        self.chosen
    }
}

impl ParentElement for Row {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.trailing.extend(elements);
    }
}

impl RenderOnce for Row {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let (over, keep_over) = motion::hovered(&self.id, window, cx);
        let hovered = ElementId::NamedChild(Arc::new(self.id.clone()), "hover".into());
        let lit = motion::follow(
            hovered,
            if (over || self.held) && !self.chosen && !self.disabled {
                1.
            } else {
                0.
            },
            motion::ROW_TINT,
            window,
            cx,
        );
        let (rest, rest_ink) = match (self.chosen, self.glided) {
            (true, false) => (t.surface_chosen, t.text_primary),
            (true, true) => (t.surface_chosen.opacity(0.), t.text_primary),
            (false, _) => (t.surface_hover.opacity(0.), t.text_secondary),
        };
        let tint = motion::blend(rest, t.surface_hover, lit);
        let ink = motion::blend(rest_ink, t.text_primary, lit);
        let two_lines = self.subtitle.is_some();
        let top_aligned = two_lines && !self.centered;
        let right = if self.status.is_some() {
            28.
        } else {
            self.right
        };
        let on_click = self.on_click;
        let detail_id = ElementId::NamedChild(Arc::new(self.id.clone()), "detail".into());
        let detail_tip = self.detail_tip;
        BaseButton::new(self.id)
            .group(ROW)
            .selected(self.chosen)
            .accessibility_label(self.title.clone())
            .relative()
            .w_full()
            .h(px(crate::theme::dense(
                match (self.height, two_lines, self.compact) {
                    (Some(height), ..) => height,
                    (None, true, _) => 40.,
                    (None, false, true) => 27.,
                    (None, false, false) => 28.,
                },
            )))
            .pl(px(4. + (20. - self.slot) / 2.))
            .pr(px(right))
            .when_some(self.hover_right, |row, (group, room)| {
                row.group_hover(group, move |style| style.pr(px(room.max(right))))
            })
            .flex()
            .justify_start()
            .gap(SPACE_2)
            .map(|row| {
                if top_aligned {
                    row.items_start().pt(SPACE_1)
                } else {
                    row.items_center()
                }
            })
            .rounded(radius_2())
            .text_color(ink)
            .bg(tint)
            .when(self.disabled, |row| row.opacity(0.5))
            .on_hover(keep_over)
            .when_some(self.tip, |row, tip| row.tooltip(super::tooltip(tip)))
            .when_some(on_click, |row, handler| {
                row.on_click(move |event, window, cx| handler(event, window, cx))
            })
            .children(
                self.mark.map(|mark| {
                    mark_box(self.slot, mark).when(top_aligned, |slot| slot.mt(px(-2.)))
                }),
            )
            .child(
                div()
                    .flex_1()
                    .when(self.detail.is_some(), |title| title.flex_auto())
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div().flex().items_center().gap(SPACE_2).child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .line_height(crate::theme::ui_text(18.))
                                .font_weight(if self.bold {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .when(!self.quiet, |title| title.text_color(t.text_primary))
                                .map(|title| match self.title_view {
                                    Some(view) => title.flex_1().child(view),
                                    None => title.child(self.title),
                                }),
                        ),
                    )
                    .children(self.subtitle),
            )
            .children(self.detail.map(|detail| {
                let mut detail = meta(detail, cx)
                    .line_height(crate::theme::ui_text(18.))
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis();
                detail.style().flex_shrink = Some(100.);
                match detail_tip {
                    Some(tip) => detail
                        .id(detail_id)
                        .tooltip(super::tooltip(tip))
                        .into_any_element(),
                    None => detail.into_any_element(),
                }
            }))
            .children(self.trailing)
            .children(self.status.map(|status| {
                let status = match self.hover_right {
                    Some((group, _)) => gives_way(group, status).into_any_element(),
                    None => status,
                };
                div()
                    .absolute()
                    .right(px(4.))
                    .top_0()
                    .map(|slot| match top_aligned {
                        true => slot.h(px(28.)),
                        false => slot.bottom_0(),
                    })
                    .flex()
                    .items_center()
                    .child(mark_box(20., status))
            }))
    }
}

/// A rail's group: its spaced capitals, a rule and its actions, then its rows
/// or what it says when it has none.
#[derive(IntoElement)]
pub struct Group {
    label: SharedString,
    actions: Option<AnyElement>,
    toolbar: Option<AnyElement>,
    empty: SharedString,
    first: bool,
    fold: Option<(bool, OnClick)>,
    total: Option<usize>,
    counted: bool,
    heading_only: bool,
    turned: Option<f32>,
    rows: SmallVec<[AnyElement; 8]>,
}

impl Group {
    pub fn new(label: impl Into<SharedString>, empty: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            actions: None,
            toolbar: None,
            empty: empty.into(),
            first: false,
            fold: None,
            total: None,
            counted: false,
            heading_only: false,
            turned: None,
            rows: SmallVec::new(),
        }
    }

    pub fn actions(mut self, actions: impl IntoElement) -> Self {
        self.actions = Some(actions.into_any_element());
        self
    }

    /// What sits between the group's heading and its rows, such as a filter over them.
    pub fn toolbar(mut self, toolbar: Option<impl IntoElement>) -> Self {
        self.toolbar = toolbar.map(IntoElement::into_any_element);
        self
    }

    /// The first group in its rail, which sits on the rail's own padding.
    pub fn first(mut self) -> Self {
        self.first = true;
        self
    }

    /// Its heading folds the rows away, or brings them back, on a click; folded, it says how
    /// many rows it holds.
    pub fn folds(
        mut self,
        folded: bool,
        toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.fold = Some((folded, Rc::new(toggle)));
        self
    }

    /// How many rows it has in all, when it holds only some of them; folded, it says that.
    pub fn total(mut self, total: Option<usize>) -> Self {
        self.total = total;
        self
    }

    /// Only its heading, for a group whose rows are drawn, and folded, apart from it.
    pub fn heading_only(mut self) -> Self {
        self.heading_only = true;
        self
    }

    /// Its chevron turned to `angle`, for a heading whose turn is driven along with a move.
    pub fn turned(mut self, angle: f32) -> Self {
        self.turned = Some(angle);
        self
    }
}

impl ParentElement for Group {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.rows.extend(elements);
    }
}

impl RenderOnce for Group {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let empty = self.rows.is_empty();
        let folded = self.fold.as_ref().is_some_and(|(folded, _)| *folded);
        let count = self.rows.len().max(self.total.unwrap_or(0));
        let heading = div()
            .id(SharedString::from(format!("group-{}", self.label)))
            .flex()
            .items_center()
            .gap(SPACE_2)
            .pt(SPACE_1)
            .pr(SPACE_1H)
            .pb(SPACE_1H)
            .pl(SPACE_2)
            .rounded(radius_2())
            .child(caps(&self.label, cx).flex_none())
            .when((folded || self.counted) && count > 0, |heading| {
                heading.child(
                    mono(count.to_string(), TEXT_2XS, cx)
                        .flex_none()
                        .text_color(t.text_tertiary),
                )
            })
            .child(div().flex_1().h(px(1.)).bg(t.border))
            // Drawn over its line, so a heading with actions is as tall as one without.
            .children(
                self.actions
                    .map(|actions| div().flex_none().h_0().flex().items_center().child(actions)),
            )
            .when_some(self.fold, |heading, (folded, toggle)| {
                heading
                    .role(Role::Button)
                    .aria_label(self.label.clone())
                    .aria_expanded(!folded)
                    .hover(move |style| style.bg(t.surface_hover))
                    .clicks(move |event, window, cx| toggle(event, window, cx))
                    .child(match self.turned {
                        Some(angle) => icon(Icon::Chevron, 11.)
                            .text_color(t.text_tertiary)
                            .with_transformation(gpui_kit::Transformation::rotate(
                                gpui_kit::Radians(angle),
                            ))
                            .into_any_element(),
                        None => motion::turn(
                            format!("group-fold-{}", self.label),
                            motion::fold_angle(!folded),
                            motion::LANE_FOLD,
                            icon(Icon::Chevron, 11.).text_color(t.text_tertiary),
                        )
                        .into_any_element(),
                    })
            });
        div()
            .flex()
            .flex_col()
            .when(!self.first, |group| group.mt(SPACE_4))
            .child(heading.test_support())
            .when(!folded, |group| group.children(self.toolbar))
            .when(empty && !folded && !self.heading_only, |group| {
                group.child(
                    div().p(SPACE_3).child(
                        text(self.empty, TEXT_XS, FontWeight::NORMAL)
                            .text_color(Tokens::get(cx).text_tertiary),
                    ),
                )
            })
            .when(!folded, |group| group.children(self.rows))
    }
}

/// A tab in the strip over the stage.
#[derive(IntoElement)]
pub struct Tab {
    id: ElementId,
    mark: Option<AnyElement>,
    label: SharedString,
    note: Option<SharedString>,
    counts: Option<AnyElement>,
    tail: Option<AnyElement>,
    active: bool,
    /// The chosen surface is a copy gliding onto the tab, which draws none of its own yet.
    glided: bool,
    /// A preview tab, which the next file opened replaces, draws its label slanted.
    italic: bool,
    label_width: f32,
    width: Option<f32>,
    on_click: Option<OnClick>,
    on_close: Option<OnClick>,
}

impl Tab {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            mark: None,
            label: label.into(),
            note: None,
            counts: None,
            tail: None,
            active: false,
            glided: false,
            italic: false,
            label_width: 160.,
            width: None,
            on_click: None,
            on_close: None,
        }
    }

    /// The widest the label draws before it ends in an ellipsis.
    pub fn label_width(mut self, width: f32) -> Self {
        self.label_width = width;
        self
    }

    /// The widest the whole tab draws; its label goes when too little of it would show.
    pub fn width(mut self, width: Option<f32>) -> Self {
        self.width = width;
        self
    }

    pub fn mark(mut self, mark: impl IntoElement) -> Self {
        self.mark = Some(mark.into_any_element());
        self
    }

    pub fn italic(mut self, italic: bool) -> Self {
        self.italic = italic;
        self
    }

    /// What follows the label, such as an agent's @name.
    pub fn note(mut self, note: Option<SharedString>) -> Self {
        self.note = note;
        self
    }

    /// What an agent has going, as its rail row counts it: subagents, shells, a timer.
    pub fn counts(mut self, counts: Option<impl IntoElement>) -> Self {
        self.counts = counts.map(IntoElement::into_any_element);
        self
    }

    /// The 20px status slot at the end.
    pub fn tail(mut self, tail: Option<impl IntoElement>) -> Self {
        self.tail = tail.map(IntoElement::into_any_element);
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn glided(mut self, glided: bool) -> Self {
        self.glided = glided;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl Tab {
    /// Closes the tab from a button that shows while the pointer is over it, in place of its status.
    pub fn on_close(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Tab {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let (over, keep_over) = motion::hovered(&self.id, window, cx);
        let closing = self.on_close.clone().filter(|_| over);
        let chosen = crate::see_through::chosen_surface(&t);
        let (rest, rest_ink) = match (self.active, self.glided) {
            (true, false) => (chosen, t.text_primary),
            (true, true) => (chosen.opacity(0.), t.text_primary),
            (false, _) => (t.surface, t.text_tertiary),
        };
        let hovered = ElementId::NamedChild(Arc::new(self.id.clone()), "hover".into());
        let lit = motion::follow(
            hovered,
            if over { 1. } else { 0. },
            motion::PILL_TINT,
            window,
            cx,
        );
        let hover_target = match self.active {
            true => rest,
            false if t.surface.a >= 1. => t.surface_hover,
            false => crate::see_through::over_tier(t.surface_hover, t.surface),
        };
        let tint = motion::blend(rest, hover_target, lit);
        let ink = motion::blend(rest_ink, t.text_secondary, lit);
        let close_id = ElementId::NamedChild(Arc::new(self.id.clone()), "close".into());
        let label = self.label.clone();
        let edge = gpui_kit::Hsla {
            a: 0.06,
            ..t.text_primary
        };
        let on_click = self.on_click;
        let wrap_id = ElementId::NamedChild(Arc::new(self.id.clone()), "wrap".into());
        let hidden = closing.is_some();
        let makes_way = move |element: AnyElement| {
            div()
                .flex_none()
                .when(hidden, |way| way.opacity(0.))
                .child(element)
        };
        let closable = self.note.is_none()
            && self.counts.is_none()
            && self.tail.is_none()
            && self.on_close.is_some();
        let beside = |shown: bool, wide: f32| if shown { wide + 8. } else { 0. };
        let marks = beside(self.mark.is_some(), 22.)
            + beside(self.tail.is_some(), 20.)
            + beside(self.counts.is_some(), 22.);
        let label_drawn = match closable && self.width.is_some() {
            true => f32::from(super::text_width(
                &self.label,
                TEXT_XS,
                FontWeight::MEDIUM,
                window,
                cx,
            ))
            .min(self.label_width),
            false => self.label_width,
        };
        let tight = (self.width).is_some_and(|width| width - 8. - 26. - marks < label_drawn);
        let end_with = |room: bool| match (self.tail.is_some(), room) {
            (true, _) => 3.,
            (false, true) => 26.,
            (false, false) => 8.,
        };
        let resting = 8. + end_with(closable && !tight) + marks;
        let titled = self
            .width
            .is_none_or(|width| width - resting >= LEAST_LABEL);
        // A tab too narrow for its whole label keeps no room for the close button at rest; under
        // the pointer the button takes its room from the label, so the tab keeps its width.
        let trade = closing.is_some() && tight && titled;
        let end = end_with(closable && (!tight || trade));
        let label_most = match trade {
            true => (label_drawn - (end_with(true) - end_with(false))).max(0.),
            false => self.label_width,
        };
        div()
            .id(wrap_id)
            .relative()
            .flex_none()
            .h(px(tab_height()))
            .min_w(px(self.width.map_or(120., |width| width.min(120.))))
            .when_some(self.width.filter(|_| titled), |tab, width| {
                tab.max_w(px(width))
            })
            .flex()
            .items_center()
            .gap(SPACE_1)
            .rounded(radius_2())
            .bg(tint)
            .text_color(ink)
            .when(!self.active, |tab| {
                tab.border(crate::theme::border()).border_color(edge)
            })
            .on_hover(keep_over)
            .child(
                BaseButton::new(self.id)
                    .selected(self.active)
                    .accessibility_label(self.label.clone())
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .h_full()
                    .pl(SPACE_2)
                    .pr(px(end))
                    .flex()
                    .items_center()
                    .justify_start()
                    .gap(SPACE_2)
                    .when_some(on_click, |tab, handler| {
                        tab.on_click(move |event, window, cx| handler(event, window, cx))
                    })
                    .children(self.mark.map(|mark| mark_box(22., mark)))
                    .when(titled, |tab| {
                        tab.child(
                            text(self.label, TEXT_XS, FontWeight::MEDIUM)
                                .min_w_0()
                                .max_w(px(label_most))
                                .line_height(relative(super::LABEL_LINE))
                                .overflow_hidden()
                                .text_ellipsis()
                                .when(self.italic, |label| label.italic()),
                        )
                    })
                    .children(
                        self.note
                            .map(|note| makes_way(meta(note, cx).pr(SPACE_1).into_any_element())),
                    )
                    .children(self.counts.map(makes_way))
                    .children(
                        self.tail
                            .map(|tail| makes_way(mark_box(20., tail).into_any_element())),
                    ),
            )
            .children(closing.map(|close| {
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(3.))
                    .flex()
                    .items_center()
                    .child(close_button(
                        close_id,
                        t!("Close {label}", label = label),
                        move |event, window, cx| close(event, window, cx),
                        cx,
                    ))
            }))
    }
}

/// How tall a tab draws in the worn theme's density.
pub fn tab_height() -> f32 {
    crate::theme::dense(26.)
}

/// The least of a tab's label worth drawing; under it the tab shows only its marks.
const LEAST_LABEL: f32 = 36.;

/// The hover group a close button puts its glyph in, so the glyph reddens with it.
const CLOSE: &str = "tab-close";

/// The × that closes a tab or a rail row: no box until the pointer is on it, then red on a
/// red wash, as the Mac's tab and row closes are.
pub fn close_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    BaseButton::new(id)
        .group(CLOSE)
        .accessibility_label(label.into())
        .size(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius_2())
        .text_color(t.text_tertiary)
        .hover(move |style| {
            style.text_color(t.danger).bg(gpui_kit::Hsla {
                a: 0.18,
                ..t.danger
            })
        })
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx)
        })
        .child(
            icon(Icon::Close, 11.)
                .text_color(t.text_tertiary)
                .group_hover(CLOSE, move |style| style.text_color(t.danger)),
        )
}

/// Tells `list` only the run of `old` that `new` replaced, so what is in view stays put.
pub(crate) fn relist<T: PartialEq>(list: &ListState, old: &[T], new: &[T]) {
    if list.item_count() != old.len() {
        list.reset(new.len());
        return;
    }
    let start = old
        .iter()
        .zip(new)
        .take_while(|(old, new)| old == new)
        .count();
    let end = (old.iter().skip(start).rev())
        .zip(new.iter().skip(start).rev())
        .take_while(|(old, new)| old == new)
        .count();
    list.splice(start..old.len() - end, new.len() - start - end);
}

/// `row` with small `buttons` at its end while the pointer is over it.
pub fn with_buttons(row: Row, buttons: Vec<AnyElement>) -> AnyElement {
    let room = 10. + 20. * buttons.len() as f32;
    div()
        .relative()
        .group(MENU_ROW)
        .child(row.hover_padding(MENU_ROW, room))
        .child(
            hover_actions(MENU_ROW)
                .top_0()
                .bottom_0()
                .gap(px(2.))
                .children(buttons),
        )
        .into_any_element()
}

/// A row with its menu on a right-click and on a ⋯ that shows while the pointer is over the
/// row.
pub fn with_menu(
    id: SharedString,
    menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    row: Row,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let menu = Rc::new(menu);
    let more = menu.clone();
    div()
        .id(id.clone())
        .relative()
        .group(MENU_ROW)
        .context_menu(super::menu(move |popup, window, cx| {
            menu(popup, window, cx)
        }))
        .child(row.hover_padding(MENU_ROW, 32.))
        .child(
            hover_actions(MENU_ROW).top_0().bottom_0().child(
                KitButton::new(SharedString::from(format!("{id}-more")))
                    .ghost()
                    .compact()
                    .rounded(radius_2())
                    .bg(t.surface_hover)
                    .child(super::icon(Icon::More, 12.).text_color(t.text_secondary))
                    .dropdown_menu_with_anchor(
                        Anchor::TopRight,
                        super::menu(move |popup, window, cx| more(popup, window, cx)),
                    ),
            ),
        )
        .into_any_element()
}

/// The hover group of a row with buttons or a ⋯ that show on hover.
pub const MENU_ROW: &str = "menu-row";
