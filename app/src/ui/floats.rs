use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::Selectable;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::Side;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, point, px, Anchor, AnimationExt, AnyElement, AnyView, App, AppContext, Bounds, Context,
    Div, ElementId, FontWeight, Hsla, InteractiveElement, Interactivity, IntoElement,
    ParentElement, Pixels, Point, Render, RenderOnce, SharedString, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Window,
};

use super::text;
use crate::icons::Icon;
use crate::motion;
use crate::theme::{
    radius_2, radius_3, radius_4, Tokens, SPACE_2, SPACE_2H, SPACE_3, TEXT_2XS_H, TEXT_3XS_H,
    TEXT_LG,
};

/// How far rows sit inside a float, so a chosen row's corners run parallel to the float's:
/// the float's corner less its border and a row's corner.
pub const FLOAT_INSET: f32 = 14. - 1. - 5.;
/// The same inside a panel with the smaller [`radius_3()`] corners.
pub const PANEL_INSET: f32 = 10. - 1. - 5.;

/// What floats over everything else: menus, pickers, palettes.
pub fn float(cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .bg(Hsla {
            a: 0.94 * t.surface_overlay.a,
            ..t.surface_overlay
        })
        .border(crate::theme::border())
        .border_color(t.border)
        .rounded(radius_4())
        .shadow(t.shadow_float())
        .backdrop_blur(px(20.))
}

/// Kit's menu with the Mac's measure: at least 196 wide, a choice's tick at the end of its row.
pub fn menu(
    items: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |popup, window, cx| items(popup.min_w(px(196.)).check_side(Side::Right), window, cx)
}

/// Opens Kit's menu of `items` from one of our own buttons, as Kit's `dropdown_menu` does
/// from its own, below the button and lined up on `anchor`'s side.
pub fn menu_button<T: Selectable + IntoElement + 'static>(
    id: impl Into<ElementId>,
    anchor: Anchor,
    trigger: T,
    items: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> impl IntoElement {
    MenuTrigger {
        frame: div().id(id).cursor_pointer(),
        trigger,
    }
    .dropdown_menu_with_anchor(anchor, menu(items))
}

#[derive(IntoElement)]
struct MenuTrigger<T: Selectable + IntoElement + 'static> {
    frame: Stateful<Div>,
    trigger: T,
}

impl<T: Selectable + IntoElement + 'static> Styled for MenuTrigger<T> {
    fn style(&mut self) -> &mut StyleRefinement {
        self.frame.style()
    }
}

impl<T: Selectable + IntoElement + 'static> InteractiveElement for MenuTrigger<T> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.frame.interactivity()
    }
}

impl<T: Selectable + IntoElement + 'static> Selectable for MenuTrigger<T> {
    fn selected(mut self, selected: bool) -> Self {
        self.trigger = self.trigger.selected(selected);
        self
    }

    fn is_selected(&self) -> bool {
        self.trigger.is_selected()
    }
}

impl<T: Selectable + IntoElement + 'static> RenderOnce for MenuTrigger<T> {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.frame.child(self.trigger)
    }
}

impl<T: Selectable + IntoElement + 'static> DropdownMenu for MenuTrigger<T> {}

/// The side padding and height Kit gives a menu row.
const ROW_PADDING: gpui_kit::Pixels = px(8.);
const ROW_HEIGHT: f32 = 26.;
/// Kit's icon column, in rems: a small icon and the gap after it. A mark sits in that slot.
const ICON_SLOT: f32 = 0.875;
const ICON_GAP: f32 = 0.5;
const QUIET_DANGER: &str = "menu-quiet-danger";

type Mark = Rc<dyn Fn(&App) -> AnyElement>;

/// How far Kit's icon column, and the gap after it, push a row's content in from its padding.
pub fn icon_gutter(window: &Window) -> gpui_kit::Pixels {
    window.rem_size() * (ICON_SLOT + ICON_GAP)
}

/// The room Kit's end-of-row tick and its margin take on a ticked row.
fn tick_room(window: &Window) -> gpui_kit::Pixels {
    window.rem_size() * 1.5
}

/// A heading over the menu's rows after it, its words flush with their icons.
pub fn menu_label(label: impl Into<SharedString>) -> PopupMenuItem {
    let label = label.into();
    PopupMenuItem::element(move |window, _| {
        div()
            .flex_1()
            .min_w_0()
            .ml(-icon_gutter(window))
            .child(label.clone())
    })
    .icon(gpui_kit::component::Icon::empty())
    .disabled(true)
}

/// A row of our own drawn with `mark` in Kit's icon column, so it lines up with every other
/// row's icon in the menu. A chosen row gets the chosen surface across it instead of a tick.
pub fn marked_item(
    mark: impl Fn(&App) -> AnyElement + 'static,
    chosen: bool,
    row: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
) -> PopupMenuItem {
    PopupMenuItem::element(move |window, cx| {
        let gutter = icon_gutter(window);
        let ground = Tokens::get(cx).surface_chosen;
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .when(chosen, |row| {
                row.h(px(crate::theme::dense(ROW_HEIGHT))).child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(-(ROW_PADDING + gutter))
                        .right(-ROW_PADDING)
                        .rounded(radius_2())
                        .bg(ground),
                )
            })
            .child(mark_slot(mark(cx), window).left(-gutter))
            .child(row(window, cx))
    })
    .icon(gpui_kit::component::Icon::empty())
}

fn mark_slot(mark: AnyElement, window: &Window) -> Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .w(window.rem_size() * ICON_SLOT)
        .flex()
        .items_center()
        .justify_center()
        .child(mark)
}

/// A menu row with what Kit's own rows lack: a mark in its own colours where the icon goes,
/// words at its end, and the danger colour for a choice that deletes or discards. A row can
/// also say what its choice means on a quieter line under its name, with its icon in a tile.
pub struct MenuRow {
    label: SharedString,
    icon: Option<Icon>,
    mark: Option<Mark>,
    title: Option<Rc<dyn Fn() -> AnyElement>>,
    about: Option<SharedString>,
    tiled: bool,
    hint: Option<SharedString>,
    tail: Option<Mark>,
    danger: bool,
    quiet_danger: bool,
    chosen: bool,
}

/// How tall a row with a line under its name is, and the tile its icon sits in.
const ABOUT_ROW_HEIGHT: f32 = 40.;
const TILE: f32 = 26.;

impl FluentBuilder for MenuRow {}

impl MenuRow {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            mark: None,
            title: None,
            about: None,
            tiled: false,
            hint: None,
            tail: None,
            danger: false,
            quiet_danger: false,
            chosen: false,
        }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn mark<E: IntoElement>(mut self, mark: impl Fn() -> E + 'static) -> Self {
        self.mark = Some(Rc::new(move |_| mark().into_any_element()));
        self
    }

    /// An org's logo where the icon goes.
    pub fn org_mark(mut self, name: impl Into<SharedString>, id: impl Into<SharedString>) -> Self {
        let (name, id) = (name.into(), id.into());
        self.mark = Some(Rc::new(move |cx| {
            super::org_mark(&name, &id, 14., cx).into_any_element()
        }));
        self
    }

    /// Draws the name as this element, such as a wordmark, rather than as plain words.
    pub fn title<E: IntoElement>(mut self, title: impl Fn() -> E + 'static) -> Self {
        self.title = Some(Rc::new(move || title().into_any_element()));
        self
    }

    /// What the choice means, on a quieter line under its name.
    pub fn about(mut self, about: impl Into<SharedString>) -> Self {
        self.about = Some(about.into());
        self
    }

    /// Draws the icon in a tile, tinted in the accent while the row is chosen, in place of a tick.
    pub fn tiled(mut self) -> Self {
        self.tiled = true;
        self
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// What sits at the row's very end, such as a dot for how a host stands. The chosen surface
    /// alone then marks the choice in force, with no tick after it.
    pub fn tail<E: IntoElement>(mut self, tail: impl Fn(&App) -> E + 'static) -> Self {
        self.tail = Some(Rc::new(move |cx| tail(cx).into_any_element()));
        self
    }

    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// Plain ink at rest and the danger colour under the pointer, for a choice that asks
    /// before it removes anything.
    pub fn quiet_danger(mut self) -> Self {
        self.quiet_danger = true;
        self
    }

    /// Ticked, with the chosen surface across the whole row, for the choice in force.
    pub fn chosen(mut self, chosen: bool) -> Self {
        self.chosen = chosen;
        self
    }

    pub fn item(self, cx: &App) -> PopupMenuItem {
        let t = Tokens::get(cx);
        let ink = self
            .danger
            .then(|| crate::theme::mix(t.danger, t.text_secondary, 0.85));
        if self.tiled || self.about.is_some() || self.title.is_some() {
            return self.described();
        }
        let Self {
            label,
            mut icon,
            mut mark,
            hint,
            tail,
            chosen,
            quiet_danger,
            ..
        } = self;
        let danger = t.danger;
        if quiet_danger {
            if let Some(glyph) = icon.take() {
                mark = Some(Rc::new(move |_| {
                    super::icon(glyph, 14.)
                        .group_hover(QUIET_DANGER, move |icon| icon.text_color(danger))
                        .into_any_element()
                }));
            }
        }
        let has_icon = icon.is_some() || mark.is_some();
        let ticked = chosen && tail.is_none();
        let item = if mark.is_none() && hint.is_none() && tail.is_none() && ink.is_none() && !chosen
        {
            PopupMenuItem::new(label)
        } else {
            PopupMenuItem::element(move |window, cx| {
                let t = Tokens::get(cx);
                let hint_ink = t.text_tertiary;
                // Kit lays a row out as its padding, the icon and a gap, this element, then the
                // tick and its margin; the chosen ground reaches across all of them.
                let gutter = icon_gutter(window);
                let before = ROW_PADDING + if has_icon { gutter } else { px(0.) };
                let after = ROW_PADDING + if ticked { tick_room(window) } else { px(0.) };
                let ground = t.surface_chosen;
                div()
                    .id(ElementId::Name(label.clone()))
                    .aria_label(label.clone())
                    .test_support()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .when(chosen, |row| {
                        row.h(px(crate::theme::dense(ROW_HEIGHT))).child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(-before)
                                .right(-after)
                                .rounded(radius_2())
                                .bg(ground),
                        )
                    })
                    .when(quiet_danger, |row| {
                        row.group(QUIET_DANGER)
                            .h(px(crate::theme::dense(ROW_HEIGHT)))
                            .ml(-before)
                            .pl(before)
                            .mr(-ROW_PADDING)
                            .pr(ROW_PADDING)
                    })
                    .children(mark.as_ref().map(|mark| {
                        let slot = mark_slot(mark(cx), window);
                        match quiet_danger {
                            true => slot.left(ROW_PADDING),
                            false => slot.left(-gutter),
                        }
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when_some(ink, |label, ink| label.text_color(ink))
                            .when(quiet_danger, |label| {
                                label.group_hover(QUIET_DANGER, move |label| {
                                    label.text_color(danger)
                                })
                            })
                            .child(label.clone()),
                    )
                    .children(hint.clone().map(|hint| {
                        text(hint, TEXT_3XS_H, FontWeight::NORMAL)
                            .flex_none()
                            .whitespace_nowrap()
                            .text_color(hint_ink)
                    }))
                    .children(tail.as_ref().map(|tail| tail(cx)))
            })
        };
        let item = match (icon, has_icon) {
            (Some(glyph), _) => {
                let glyph = gpui_kit::component::Icon::from(glyph);
                item.icon(match ink {
                    Some(ink) => glyph.text_color(ink),
                    None => glyph,
                })
            }
            (None, true) => item.icon(gpui_kit::component::Icon::empty()),
            (None, false) => item,
        };
        if ticked {
            item.checked(true)
        } else {
            item
        }
    }
}

impl MenuRow {
    /// A row with its icon in a tile, its name, and what it means under it.
    fn described(self) -> PopupMenuItem {
        let Self {
            label,
            icon,
            mark,
            title,
            about,
            tiled,
            hint,
            chosen,
            ..
        } = self;
        PopupMenuItem::element(move |window, cx| {
            let t = Tokens::get(cx);
            let line = window.line_height();
            let lead = icon.map(|glyph| {
                let tint = if chosen { t.accent } else { t.text_secondary };
                let glyph = super::icon(glyph, 14.).text_color(tint);
                match tiled {
                    true => div()
                        .flex_none()
                        .size(px(TILE))
                        .rounded(radius_2())
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(match chosen {
                            true => Hsla {
                                a: 0.16,
                                ..t.accent
                            },
                            false => t.surface_hover,
                        })
                        .child(glyph)
                        .into_any_element(),
                    false => glyph.into_any_element(),
                }
            });
            let ground = t.surface_chosen;
            let side = ROW_PADDING;
            div()
                .id(ElementId::Name(label.clone()))
                .aria_label(label.clone())
                .test_support()
                .relative()
                .flex_1()
                .min_w_0()
                .h(match about {
                    Some(_) => px(crate::theme::dense(ABOUT_ROW_HEIGHT)),
                    None => px(crate::theme::dense(ROW_HEIGHT)),
                })
                .flex()
                .items_center()
                .gap(SPACE_2H)
                .when(chosen, |row| {
                    row.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(-side)
                            .right(-side)
                            .rounded(radius_2())
                            .bg(ground),
                    )
                })
                .children(lead)
                .children(mark.as_ref().map(|mark| mark(cx)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(match &title {
                            Some(title) => div()
                                .h(line)
                                .flex()
                                .items_center()
                                .child(title())
                                .into_any_element(),
                            None => div()
                                .truncate()
                                .text_color(t.text_primary)
                                .child(label.clone())
                                .into_any_element(),
                        })
                        .children(about.clone().map(|about| {
                            text(about, TEXT_3XS_H, FontWeight::NORMAL)
                                .truncate()
                                .text_color(t.text_tertiary)
                        })),
                )
                .children(hint.clone().map(|hint| {
                    text(hint, TEXT_3XS_H, FontWeight::NORMAL)
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(t.text_tertiary)
                }))
        })
    }
}

/// A short label that appears after a pointer rests on its anchor.
pub struct TooltipView {
    text: SharedString,
    place: TipPlace,
}

#[derive(Clone, Copy)]
enum TipPlace {
    UnderPointer,
    BesidePointer,
    /// Its bottom right corner this far from the pointer.
    Corner(Point<Pixels>),
}

/// The gap between a control and the tooltip above it.
const ABOVE: f32 = 3.;

/// How far left of the pointer a tooltip beside it ends: clear of a 24px button's glyph,
/// wherever on the button the pointer is.
const BESIDE: f32 = 20.;

impl Render for TooltipView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx);
        let tip = div()
            .max_w(px(360.))
            .px(px(9.))
            .py(px(5.))
            .rounded(radius_2())
            .bg(t.surface_tooltip)
            .border(crate::theme::border())
            .border_color(Hsla {
                a: 0.72,
                ..t.border_strong
            })
            .text_size(crate::theme::ui_text(TEXT_2XS_H))
            .line_height(crate::theme::ui_text(TEXT_LG))
            .text_color(t.text_primary)
            .child(self.text.clone())
            .map(|tip| match self.place {
                TipPlace::UnderPointer => tip,
                TipPlace::BesidePointer => tip.flex_none().mr(px(BESIDE)).whitespace_nowrap(),
                TipPlace::Corner(from) => {
                    tip.flex_none().mr(-from.x).mb(-from.y).whitespace_nowrap()
                }
            })
            .with_animation(
                "tooltip-in",
                motion::entrance(motion::TOOLTIP_IN),
                |tip, shown| tip.opacity(shown),
            );
        // A box of no size sits at the pointer, and a placed tip overflows it leftwards.
        let at_pointer = div().size_0().flex().justify_end();
        match self.place {
            TipPlace::UnderPointer => tip.into_any_element(),
            TipPlace::BesidePointer => at_pointer.items_center().child(tip).into_any_element(),
            TipPlace::Corner(_) => at_pointer.items_end().child(tip).into_any_element(),
        }
    }
}

/// What `.tooltip()` takes, for a tooltip that says `text`.
pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    tooltip_placed(text, |_| TipPlace::UnderPointer)
}

/// The same, `beside` the pointer rather than under it: level with it and to its left. For a
/// column of controls at a pane's right edge, where a tooltip under the pointer covers the
/// control below and runs past the pane.
pub fn tooltip_beside(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    tooltip_placed(text, |_| TipPlace::BesidePointer)
}

/// The same, above the control wherever on it the pointer is, their right edges in line. For a
/// control with something to read close below it.
pub fn tooltip_above(
    text: impl Into<SharedString>,
    control: Rc<Cell<Bounds<Pixels>>>,
) -> impl Fn(&mut Window, &mut App) -> AnyView {
    tooltip_placed(text, move |window| {
        let corner = control.get().top_right() - point(px(0.), px(ABOVE));
        TipPlace::Corner(corner - window.mouse_position())
    })
}

fn tooltip_placed(
    text: impl Into<SharedString>,
    place: impl Fn(&Window) -> TipPlace,
) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |window, cx| {
        let (text, place) = (text.clone(), place(window));
        cx.new(|_| TooltipView { text, place }).into()
    }
}

/// A tooltip laid out as a small card rather than a line of text.
pub struct CardTooltipView {
    width: f32,
    body: Rc<dyn Fn(&App) -> AnyElement>,
}

impl Render for CardTooltipView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx);
        div()
            .w(px(self.width))
            .px(SPACE_3)
            .pt(SPACE_2H)
            .pb(px(11.))
            .rounded(radius_3())
            .bg(t.surface_overlay)
            .backdrop_blur(px(20.))
            .border(crate::theme::border())
            .border_color(t.border)
            .shadow(t.shadow_float())
            .text_color(t.text_primary)
            .child((self.body)(cx))
            .with_animation(
                "tooltip-in",
                motion::entrance(motion::TOOLTIP_IN),
                |tip, shown| tip.opacity(shown),
            )
    }
}

/// What `.tooltip()` takes, for a card `width` wide that `body` fills.
pub fn card_tooltip(
    width: f32,
    body: impl Fn(&App) -> AnyElement + 'static,
) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let body: Rc<dyn Fn(&App) -> AnyElement> = Rc::new(body);
    move |_, cx| {
        let body = body.clone();
        cx.new(|_| CardTooltipView { width, body }).into()
    }
}
