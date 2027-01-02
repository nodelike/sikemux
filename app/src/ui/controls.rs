use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::{Button as BaseButton, Selectable};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, relative, AnyElement, App, Bounds, ClickEvent, ElementId, Entity, FocusHandle,
    FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, Radians, RenderOnce,
    SharedString, StatefulInteractiveElement, Styled, Transformation, Window,
};

use super::{icon, kbd, text};
use crate::icons::Icon;
use crate::motion;
use crate::theme::{
    radius_2, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, TEXT_2XS, TEXT_2XS_H, TEXT_3XS, TEXT_SM,
    TEXT_XS,
};

pub type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type OnSelect = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

/// The height of a header's controls: buttons, a small field and a row of choices.
pub const TOOLBAR_HEIGHT: f32 = 28.;

/// The line of a control's words that are cut with an ellipsis, tall enough to keep the tails
/// of letters such as g and y.
pub const LABEL_LINE: f32 = 1.4;

/// How much of its colour an icon button keeps while it can't be pressed, low enough to tell
/// at a glyph's size from one that can.
const DISABLED_STRENGTH: f32 = 0.4;

/// Where an icon button's tooltip opens: under the pointer, to its left, or above the button.
#[derive(Clone, Copy)]
enum TipSide {
    Under,
    Beside,
    Above,
}

/// A glyph you press: the rails' header actions at 26px, their add buttons at 18px.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    icon: Icon,
    size: f32,
    width: Option<f32>,
    height: Option<f32>,
    glyph: f32,
    quiet: bool,
    pressed: bool,
    disabled: bool,
    turned: f32,
    tint: Option<Hsla>,
    thumb: bool,
    bare: bool,
    radius: Option<Pixels>,
    label: SharedString,
    tip: Option<SharedString>,
    focus: Option<FocusHandle>,
    tip_side: TipSide,
    tipped: bool,
    focusable: bool,
    on_click: Option<OnClick>,
}

impl IconButton {
    /// `label` names it for the accessibility tree and its tooltip.
    pub fn new(id: impl Into<ElementId>, icon: Icon, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            icon,
            size: 26.,
            height: None,
            width: None,
            glyph: 15.,
            quiet: true,
            pressed: false,
            disabled: false,
            turned: 0.,
            tint: None,
            thumb: false,
            bare: false,
            radius: None,
            label: label.into(),
            tip: None,
            focus: None,
            tip_side: TipSide::Under,
            tipped: true,
            focusable: true,
            on_click: None,
        }
    }

    pub fn focusable(mut self, focusable: bool) -> Self {
        self.focusable = focusable;
        self
    }

    /// Takes the keyboard through `focus`, for what draws differently while it is there.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    /// What its tooltip says when its label says more, as which row it acts on.
    pub fn tip(mut self, tip: impl Into<SharedString>) -> Self {
        self.tip = Some(tip.into());
        self
    }

    /// Its tooltip opens to the pointer's left rather than under it, as for one of a column of
    /// buttons at a pane's right edge.
    pub fn tip_beside(mut self) -> Self {
        self.tip_side = TipSide::Beside;
        self
    }

    /// Its tooltip opens above it and stays clear of what is under it.
    pub fn tip_above(mut self) -> Self {
        self.tip_side = TipSide::Above;
        self
    }

    /// Whether it shows its tooltip, which it needs none of while the card it opens is up.
    pub fn tipped(mut self, tipped: bool) -> Self {
        self.tipped = tipped;
        self
    }

    /// Drawn in `tint` on a wash of it, as the mic while it listens.
    pub fn tint(mut self, tint: Hsla) -> Self {
        self.tint = Some(tint);
        self
    }

    /// One of a switch's choices: pressed, it is lifted on an agent pill's fill, and at rest its
    /// glyph takes the pill's quieter ink.
    pub fn thumb(mut self) -> Self {
        self.thumb = true;
        self
    }

    pub fn radius(mut self, radius: Pixels) -> Self {
        self.radius = Some(radius);
        self
    }

    /// Shown, but with nothing to do now, as Back on a page with no history.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Turns the glyph by `radians`, as a chevron pointing back.
    pub fn turned(mut self, radians: f32) -> Self {
        self.turned = radians;
        self
    }

    /// Drawn in the text's tertiary ink rather than the quieter icon ink, to match words beside it.
    pub fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }

    /// A glyph alone that brightens under the pointer, with no wash behind it.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    /// The 18px add and edit buttons beside a group's header.
    pub fn small(mut self) -> Self {
        self.size = 18.;
        self.glyph = 11.;
        self.quiet = false;
        self
    }

    /// The 24px buttons in a pane's header.
    pub fn compact(mut self) -> Self {
        self.size = 24.;
        self.glyph = 13.;
        self.quiet = false;
        self
    }

    /// Wider than tall, as the rail's page switches.
    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn glyph(mut self, size: f32) -> Self {
        self.glyph = size;
        self
    }

    pub fn pressed(mut self, pressed: bool) -> Self {
        self.pressed = pressed;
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

impl RenderOnce for IconButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx);
        let enabled = match (self.thumb, self.quiet) {
            (true, _) => t.text_secondary,
            (false, true) => t.icon_quiet,
            (false, false) => t.text_tertiary,
        };
        let rest = match self.disabled {
            true => Hsla {
                a: enabled.a * DISABLED_STRENGTH,
                ..enabled
            },
            false => enabled,
        };
        let chosen = if self.thumb {
            t.surface_raised
        } else {
            t.surface_chosen
        };
        let (hover, primary) = (t.surface_hover, t.text_primary);
        let (hover, primary) = if self.disabled {
            (Hsla::transparent_black(), rest)
        } else {
            (hover, primary)
        };
        let (rest, hover, primary, chosen) = match self.tint {
            Some(tint) => {
                let wash = Hsla { a: 0.14, ..tint };
                (tint, wash, tint, wash)
            }
            None => (rest, hover, primary, chosen),
        };
        let on_click = self.on_click.filter(|_| !self.disabled);
        let (over, keep_over) = motion::hovered(&self.id, window, cx);
        let wash = match (over, self.pressed) {
            _ if self.bare => hover.opacity(0.),
            (true, _) => hover,
            (false, true) => chosen,
            (false, false) => hover.opacity(0.),
        };
        let wash = motion::fade(&self.id, "wash", wash, motion::CONTROL_TINT, window, cx);
        let ink = if over || self.pressed { primary } else { rest };
        let ink = motion::fade(&self.id, "ink", ink, motion::CONTROL_TINT, window, cx);
        let glyph = icon(self.icon, self.glyph).text_color(ink);
        BaseButton::new(self.id.clone())
            .focusable(self.focusable)
            .when_some(self.focus, |button, focus| button.track_focus(&focus))
            .group(GROUP)
            .when(self.tipped, |button| {
                let tip = self.tip.unwrap_or_else(|| self.label.clone());
                match self.tip_side {
                    TipSide::Under => button.tooltip(super::tooltip(tip)),
                    TipSide::Beside => button.tooltip(super::tooltip_beside(tip)),
                    TipSide::Above => {
                        let area = Rc::new(Cell::new(Bounds::default()));
                        button
                            .relative()
                            .tooltip(super::tooltip_above(tip, area.clone()))
                            .child(
                                canvas(move |bounds, _, _| area.set(bounds), |_, _, _, _| {})
                                    .absolute()
                                    .inset_0(),
                            )
                    }
                }
            })
            .accessibility_label(self.label)
            .size(px(self.size))
            .when_some(self.width, |button, width| button.w(px(width)))
            .when_some(self.height, |button, height| button.h(px(height)))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(self.radius.unwrap_or_else(radius_2))
            .text_color(ink)
            .bg(wash)
            .on_hover(keep_over)
            .when_some(on_click, |button, handler| {
                button.on_click(move |event, window, cx| handler(event, window, cx))
            })
            .child(crate::motion::animated(
                ElementId::NamedChild(Arc::new(self.id), "turned".into()),
                self.turned,
                crate::motion::LANE_FOLD,
                move |turned| {
                    glyph
                        .with_transformation(Transformation::rotate(Radians(turned)))
                        .into_any_element()
                },
            ))
    }
}

impl Selectable for IconButton {
    fn selected(mut self, selected: bool) -> Self {
        self.pressed = selected;
        // The menu it opens would sit under its tooltip.
        self.tipped &= !selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.pressed
    }
}

/// The hover group every control here puts its glyph in, so the glyph follows the text.
const GROUP: &str = "control";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// A hairline box, as the empty stage's actions.
    Outline,
    /// Filled with the accent, for the one thing a place asks you to do.
    Primary,
    /// A dashed box for adding something that is not there yet.
    Dashed,
    /// Text alone until the pointer is over it, for an action a row keeps but rarely needs.
    Ghost,
}

/// A labelled button, optionally with a leading icon and a trailing shortcut.
const SIZED_ROUNDING: f32 = 0.2;

#[derive(IntoElement)]
pub struct Button {
    solid: Option<(Hsla, Hsla)>,
    ink: Option<Hsla>,
    sized: Option<(f32, f32, f32)>,
    id: ElementId,
    label: SharedString,
    icon: Option<Icon>,
    variant: Variant,
    keys: Option<SharedString>,
    on_click: Option<OnClick>,
    disabled: bool,
    pressed: bool,
    lead: Option<AnyElement>,
    trail: Option<AnyElement>,
    tooltip: Option<SharedString>,
    wide: bool,
    mouse_only: bool,
    icon_only: bool,
    over_art: bool,
}

/// A button can open a popover; it looks the same open or closed.
impl Selectable for Button {
    fn selected(self, _: bool) -> Self {
        self
    }

    fn is_selected(&self) -> bool {
        false
    }
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, variant: Variant) -> Self {
        Self {
            solid: None,
            ink: None,
            sized: None,
            id: id.into(),
            label: label.into(),
            icon: None,
            variant,
            keys: None,
            on_click: None,
            disabled: false,
            pressed: false,
            lead: None,
            trail: None,
            tooltip: None,
            wide: false,
            mouse_only: false,
            icon_only: false,
            over_art: false,
        }
    }

    /// Keeps its box on a card's own fill, so a picture behind the pane can't blur its edge.
    pub fn over_art(mut self) -> Self {
        self.over_art = true;
        self
    }

    /// Drawn as its icon alone, its label kept for VoiceOver and shown over it.
    pub fn icon_only(mut self, icon_only: bool) -> Self {
        self.icon_only = icon_only;
        self
    }

    /// Across the whole column and taller, its words centred, as a sign-in form's buttons.
    pub fn wide(mut self) -> Self {
        self.wide = true;
        self
    }

    /// Takes no keyboard focus, so neither Tab nor Enter or Space can reach it; a pointer and
    /// VoiceOver's press still click it.
    pub fn mouse_only(mut self, mouse_only: bool) -> Self {
        self.mouse_only = mouse_only;
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Drawn before the label in place of an icon, for one in a colour of its own.
    pub fn lead(mut self, lead: impl IntoElement) -> Self {
        self.lead = Some(lead.into_any_element());
        self
    }

    /// Drawn after the label.
    pub fn trail(mut self, trail: impl IntoElement) -> Self {
        self.trail = Some(trail.into_any_element());
        self
    }

    /// Dimmed, and does nothing when clicked.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// A borderless fill that hides what is behind it, for a button on a busy ground.
    pub fn solid(mut self, rest: Hsla, hovered: Hsla) -> Self {
        self.solid = Some((rest, hovered));
        self
    }

    /// The label's own colour, for a button in another company's dress.
    pub fn ink(mut self, ink: Hsla) -> Self {
        self.ink = Some(ink);
        self
    }

    /// Its height, side padding and text size, for a button set larger or smaller than the rest.
    pub fn sized(mut self, height: f32, padding: f32, text: f32) -> Self {
        self.sized = Some((height, padding, text));
        self
    }

    /// Lifted as a chosen item is, while what it opens is open.
    pub fn pressed(mut self, pressed: bool) -> Self {
        self.pressed = pressed;
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// The shortcut that does the same, shown after the label.
    pub fn keys(mut self, keys: Option<SharedString>) -> Self {
        self.keys = keys;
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

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let on_click = self.on_click.filter(|_| !self.disabled);
        let (over, keep_over) = motion::hovered(&self.id, window, cx);
        let lit = over && !self.disabled;
        let mut fade = |channel, target| {
            motion::fade(&self.id, channel, target, motion::CONTROL_TINT, window, cx)
        };
        let base = BaseButton::new(self.id.clone())
            .focusable(!self.mouse_only)
            .tab_stop(!self.mouse_only)
            .on_hover(keep_over)
            .when(
                self.disabled && !matches!(self.variant, Variant::Primary | Variant::Outline),
                |button| button.opacity(0.5),
            )
            .when(!self.disabled, |button| button.cursor_pointer())
            .group(GROUP)
            .accessibility_label(self.label.clone())
            .flex()
            .items_center()
            .justify_start()
            .gap(SPACE_2)
            .rounded(radius_2())
            .whitespace_nowrap();
        let base = match self.variant {
            Variant::Outline | Variant::Ghost => base
                .h(px(TOOLBAR_HEIGHT))
                .px(SPACE_3)
                .border(crate::theme::border())
                .border_color(fade(
                    "edge",
                    match (lit, self.variant) {
                        (true, _) => t.border_strong,
                        (false, _) if self.over_art => t.border_strong,
                        (false, Variant::Ghost) => t.border.opacity(0.),
                        (false, _) => t.border,
                    },
                ))
                .text_size(crate::theme::ui_text(TEXT_2XS_H))
                .text_color(fade(
                    "ink",
                    if self.disabled && self.variant == Variant::Outline {
                        t.text_disabled
                    } else if lit {
                        t.text_primary
                    } else {
                        t.text_secondary
                    },
                ))
                .bg(fade(
                    "tint",
                    match (lit, self.wide) {
                        (true, _) => t.surface_hover,
                        (false, _) if self.over_art => t.surface_card,
                        (false, true) => t.surface_hover.opacity(0.5),
                        (false, false) => t.surface_hover.opacity(0.),
                    },
                )),
            Variant::Primary => {
                let primary = base
                    .h(px(28.))
                    .px(SPACE_3)
                    .justify_center()
                    .gap(SPACE_1H)
                    .text_size(crate::theme::ui_text(TEXT_SM))
                    .font_weight(FontWeight::SEMIBOLD);
                if self.disabled {
                    primary
                        .border(crate::theme::border())
                        .border_color(t.border)
                        .bg(t.surface_hover)
                        .text_color(t.text_disabled)
                } else {
                    primary.bg(t.accent).text_color(t.on_accent)
                }
            }
            Variant::Dashed => base
                .h(px(22.))
                .px(SPACE_2)
                .gap(px(5.))
                .border(crate::theme::border())
                .border_dashed()
                .border_color(t.border)
                .text_size(crate::theme::ui_text(TEXT_2XS))
                .text_color(fade(
                    "ink",
                    if lit { t.text_primary } else { t.text_tertiary },
                )),
        };
        let base = base.when_some(self.solid, |button, (rest, hovered)| {
            button
                .h(px(26.))
                .border_0()
                .bg(rest)
                .font_weight(FontWeight::MEDIUM)
                .text_size(crate::theme::ui_text(TEXT_2XS))
                .text_color(t.text_primary)
                .hover(move |button| button.bg(hovered))
        });
        let base = base.when(self.wide, |button| {
            button
                .w_full()
                .h(px(34.))
                .justify_center()
                .text_size(crate::theme::ui_text(TEXT_SM))
        });
        let base = base.when_some(self.sized, |button, (height, padding, text)| {
            button
                .h(px(height))
                .px(px(padding))
                .rounded(px(height * SIZED_ROUNDING))
                .text_size(crate::theme::ui_text(text))
                .when(self.variant == Variant::Primary, |button| {
                    button.font_weight(FontWeight::SEMIBOLD).gap(SPACE_3)
                })
        });
        let base = base.when_some(self.ink, |button, ink| button.text_color(ink));
        let (glyph, rest) = match (self.variant, self.disabled) {
            (Variant::Primary, true) => (13., t.text_disabled),
            (Variant::Primary, false) => (13., t.on_accent),
            (Variant::Outline, true) => (11., t.text_disabled),
            (Variant::Outline | Variant::Ghost, _) => (11., t.text_secondary),
            (Variant::Dashed, _) => (11., t.text_tertiary),
        };
        let rest = self.ink.unwrap_or(rest);
        let hover = if self.variant == Variant::Primary && !self.disabled {
            t.on_accent
        } else if self.disabled {
            rest
        } else {
            t.text_primary
        };
        let base = base
            .when(self.pressed, |button| {
                button.bg(t.surface_chosen).text_color(t.text_primary)
            })
            .when_some(
                (self.tooltip).or(self.icon_only.then(|| self.label.clone())),
                |button, tip| button.tooltip(super::tooltip(tip)),
            );
        base.when_some(on_click, |button, handler| {
            button.on_click(move |event, window, cx| handler(event, window, cx))
        })
        .children(self.lead)
        .children(self.icon.map(|icon_name| {
            icon(icon_name, glyph).text_color(fade("glyph", if lit { hover } else { rest }))
        }))
        .when(!self.icon_only, |button| button.child(self.label))
        .children(self.trail)
        .children(self.keys.map(|keys| {
            kbd(keys, cx)
                .font_family(crate::theme::mono_font())
                .when(self.variant == Variant::Primary, |keys| {
                    keys.text_color(t.on_accent)
                })
                .when_some(self.sized, |keys, (_, _, text)| {
                    keys.text_size(crate::theme::ui_text(text))
                })
        }))
    }
}

/// A track of choices with the chosen one lifted, as the agent rail's scope.
#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    /// Each choice's icon, its label, and how many it holds when that is known.
    options: Vec<(Option<Icon>, SharedString, Option<u64>)>,
    selected: usize,
    slide: bool,
    on_select: Option<OnSelect>,
    /// Why it cannot be changed now, shown over it; none while it can.
    disabled: Option<SharedString>,
    /// A choice that holds things waiting on the person, and how many.
    waiting: Option<(usize, usize)>,
    /// A choice marked with a dot, and why.
    marked: Option<(usize, SharedString)>,
    /// How wide each choice of a sliding switch is.
    slot: f32,
    /// What each choice does, in a line, shown over it.
    tooltips: Vec<SharedString>,
    icons_only: bool,
    /// Drawn in place of the icon of the choice at an index.
    mark: Option<(usize, AnyElement)>,
}

impl Segmented {
    pub fn new(
        id: impl Into<ElementId>,
        options: Vec<(Icon, SharedString)>,
        selected: usize,
    ) -> Self {
        let options = options
            .into_iter()
            .map(|(glyph, label)| (Some(glyph), label, None))
            .collect();
        Self {
            id: id.into(),
            options,
            selected,
            slide: false,
            on_select: None,
            disabled: None,
            waiting: None,
            marked: None,
            slot: 50.,
            tooltips: Vec::new(),
            icons_only: false,
            mark: None,
        }
    }

    /// Choices in words alone, each with how many it holds when that is known.
    pub fn words(
        id: impl Into<ElementId>,
        words: Vec<(SharedString, Option<u64>)>,
        selected: usize,
    ) -> Self {
        let options = words
            .into_iter()
            .map(|(label, count)| (None, label, count))
            .collect();
        Self {
            id: id.into(),
            options,
            selected,
            slide: false,
            on_select: None,
            disabled: None,
            waiting: None,
            marked: None,
            slot: 50.,
            tooltips: Vec::new(),
            icons_only: false,
            mark: None,
        }
    }

    /// The switch in a pane's header, as GUI and TUI: a grey thumb slides to the chosen one.
    pub fn slide(mut self) -> Self {
        self.slide = true;
        self
    }

    /// How wide each choice of a sliding switch is, for labels longer than GUI and TUI.
    pub fn slot(mut self, width: f32) -> Self {
        self.slot = width;
        self
    }

    /// Marks the choice at `index` with a dot, saying `why` over it.
    pub fn marked(mut self, index: usize, why: Option<impl Into<SharedString>>) -> Self {
        self.marked = why.map(|why| (index, why.into()));
        self
    }

    /// Draws `mark` in place of the icon of the choice at `index`.
    pub fn mark(mut self, index: usize, mark: Option<AnyElement>) -> Self {
        self.mark = mark.map(|mark| (index, mark));
        self
    }

    /// Puts `glyph` before the label of the choice at `index`.
    pub fn glyph(mut self, index: usize, glyph: Icon) -> Self {
        if let Some(option) = self.options.get_mut(index) {
            option.0 = Some(glyph);
        }
        self
    }

    pub fn on_select(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    /// Counts what waits on the person under the choice at `index`, in the warning colour.
    pub fn waiting(mut self, index: usize, count: usize) -> Self {
        self.waiting = (count > 0).then_some((index, count));
        self
    }

    pub fn disabled_because(mut self, reason: Option<impl Into<SharedString>>) -> Self {
        self.disabled = reason.map(Into::into);
        self
    }

    /// What each choice does, in a line, shown over it.
    pub fn tips(mut self, tips: Vec<SharedString>) -> Self {
        self.tooltips = tips;
        self
    }
}

impl Segmented {
    fn sliding(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let slot = self.slot;
        let marked = self.marked;
        let t = Tokens::get(cx).clone();
        let locked = self.disabled.is_some();
        let on_select = self.on_select.filter(|_| !locked);
        let thumb_id = ElementId::NamedChild(Arc::new(self.id.clone()), "thumb".into());
        let at = motion::follow(
            thumb_id,
            self.selected as f32,
            motion::THUMB_SLIDE,
            window,
            cx,
        );
        div()
            .id(self.id)
            .relative()
            .flex()
            .h(px(24.))
            .p(px(1.))
            .rounded(px(7.))
            .bg(t.surface_sunken)
            .border(crate::theme::border())
            .border_color(t.border)
            .when_some(self.disabled, |track, reason| {
                track.tooltip(super::tooltip(reason))
            })
            .child(
                div()
                    .absolute()
                    .top(px(1.))
                    .left(px(1. + at * slot))
                    .w(px(slot))
                    .h(px(20.))
                    .rounded(px(5.))
                    .bg(t.surface_raised),
            )
            .children(
                self.options
                    .into_iter()
                    .enumerate()
                    .map(|(index, (glyph, label, _))| {
                        let chosen = index == self.selected;
                        let ink = match (chosen, locked) {
                            (true, _) => t.text_primary,
                            (false, true) => t.text_disabled,
                            (false, false) => t.text_tertiary,
                        };
                        let on_select = on_select.clone();
                        let why = (marked.as_ref())
                            .filter(|(at, _)| *at == index)
                            .map(|(_, why)| why.clone());
                        BaseButton::new(("segment", index))
                            .group(GROUP)
                            .selected(chosen)
                            .accessibility_label(label.clone())
                            .w(px(slot))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(5.))
                            .text_color(ink)
                            .when(!chosen && !locked, |segment| {
                                segment.hover(move |style| style.text_color(t.text_secondary))
                            })
                            .when_some(on_select, |segment, handler| {
                                segment.on_click(move |_, window, cx| handler(&index, window, cx))
                            })
                            .children(glyph.map(|glyph| {
                                if glyph.is_picture() {
                                    super::picture(glyph, 12., ink)
                                } else {
                                    icon(glyph, 12.)
                                        .text_color(ink)
                                        .when(!chosen && !locked, |glyph| {
                                            glyph.group_hover(GROUP, move |style| {
                                                style.text_color(t.text_secondary)
                                            })
                                        })
                                        .into_any_element()
                                }
                            }))
                            .child(text(label, TEXT_2XS, FontWeight::NORMAL))
                            .when_some(why, |segment, why| {
                                segment.tooltip(super::tooltip(why)).child(
                                    div().flex_none().size(px(5.)).rounded_full().bg(t.accent),
                                )
                            })
                    }),
            )
    }
}

impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.slide {
            return self.sliding(window, cx).into_any_element();
        }
        let t = Tokens::get(cx).clone();
        let locked = self.disabled.is_some();
        let on_select = self.on_select.filter(|_| !locked);
        let (primary, faded, quiet) = (t.text_primary, t.text_disabled, t.text_tertiary);
        let ink = move |chosen: bool| match (chosen, locked) {
            (true, _) => primary,
            (false, true) => faded,
            (false, false) => quiet,
        };
        let waiting = self.waiting;
        let (marked, tooltips) = (self.marked, self.tooltips);
        let icons_only = self.icons_only;
        let mut mark = self.mark;
        div()
            .id(self.id)
            .flex()
            .when_some(self.disabled, |track, reason| {
                track.tooltip(super::tooltip(reason))
            })
            .h(px(TOOLBAR_HEIGHT))
            .p(px(2.))
            .rounded(radius_2())
            .bg(t.surface_sunken)
            .border(crate::theme::border())
            .border_color(t.border)
            .children(
                self.options
                    .into_iter()
                    .enumerate()
                    .map(|(index, (glyph, label, count))| {
                        let chosen = index == self.selected;
                        let mark = mark.take_if(|(at, _)| *at == index).map(|(_, mark)| mark);
                        let glyph = glyph.filter(|_| mark.is_none());
                        let on_select = on_select.clone();
                        let why = (marked.as_ref())
                            .filter(|(at, _)| *at == index)
                            .map(|(_, why)| why.clone());
                        let tip = match (tooltips.get(index), &why) {
                            (Some(tip), Some(why)) => Some(format!("{tip}\n{why}").into()),
                            (tip, why) => tip.or(why.as_ref()).cloned(),
                        };
                        let tip = match tip {
                            Some(tip) if icons_only => Some(format!("{label}\n{tip}").into()),
                            None if icons_only => Some(label.clone()),
                            tip => tip,
                        };
                        BaseButton::new(("segment", index))
                            .group(GROUP)
                            .selected(chosen)
                            .accessibility_label(label.clone())
                            .when(glyph.is_some() || mark.is_some(), |segment| {
                                segment.flex_1()
                            })
                            .h_full()
                            .px(SPACE_2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(7.))
                            .rounded(px(3.))
                            .text_color(ink(chosen))
                            .when(chosen, |segment| segment.bg(t.surface_raised))
                            .when(!locked, |segment| {
                                segment.hover(move |style| style.text_color(t.text_primary))
                            })
                            .when_some(on_select, |segment, handler| {
                                segment.on_click(move |_, window, cx| handler(&index, window, cx))
                            })
                            .when_some(tip, |segment, tip: SharedString| {
                                segment.tooltip(super::tooltip(tip))
                            })
                            .children(mark)
                            .children(glyph.map(|glyph| {
                                if glyph.is_picture() {
                                    super::picture(glyph, 13., ink(chosen))
                                } else {
                                    icon(glyph, 13.)
                                        .text_color(ink(chosen))
                                        .when(!locked, |glyph| {
                                            glyph.group_hover(GROUP, move |style| {
                                                style.text_color(t.text_primary)
                                            })
                                        })
                                        .into_any_element()
                                }
                            }))
                            .when(!icons_only, |segment| {
                                segment.child(
                                    text(label, TEXT_2XS, FontWeight::NORMAL)
                                        .line_height(relative(LABEL_LINE))
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                )
                            })
                            .children(why.map(|_| {
                                div().flex_none().size(px(5.)).rounded_full().bg(t.accent)
                            }))
                            .children(count.map(|count| {
                                text(count.to_string(), TEXT_3XS, FontWeight::NORMAL)
                                    .font_features(crate::theme::tabular())
                                    .text_color(t.text_tertiary)
                            }))
                            .children(waiting.filter(|(at, _)| *at == index).map(|(_, count)| {
                                div()
                                    .flex_none()
                                    .min_w(px(15.))
                                    .h(px(15.))
                                    .px(SPACE_1)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(8.))
                                    .bg(t.warn.opacity(0.2))
                                    .child(
                                        text(count.to_string(), TEXT_3XS, FontWeight::MEDIUM)
                                            .font_features(crate::theme::tabular())
                                            .text_color(t.warn),
                                    )
                            }))
                    }),
            )
            .into_any_element()
    }
}

/// A one-line text field in the rails' box, on GPUI Kit's input.
#[derive(IntoElement)]
pub struct Field {
    state: Entity<InputState>,
    icon: Option<Icon>,
    flush: bool,
    small: bool,
    mono: bool,
    invalid: bool,
    aligned: bool,
    hint: Option<SharedString>,
}

impl Field {
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
            icon: None,
            flush: false,
            small: false,
            mono: false,
            invalid: false,
            aligned: false,
            hint: None,
        }
    }

    /// Starts its text where a select's starts, for a field in one column with them.
    pub fn aligned(mut self) -> Self {
        self.aligned = true;
        self
    }

    /// For what is typed as code: a path, a command, a colour.
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    pub fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    /// The keys that bring the field into focus, shown at its end.
    pub fn hint(mut self, keys: Option<SharedString>) -> Self {
        self.hint = keys;
        self
    }

    /// A row across the top of a dropdown, over a hairline, with no box or ring.
    pub fn flush(mut self) -> Self {
        self.flush = true;
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// A row's height, for a field at the head of a list of rows; flush, it sits on the
    /// rows' inset rather than a dropdown's.
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
}

impl RenderOnce for Field {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx);
        let field = div().flex().items_center().gap(px(7.));
        match self.flush {
            true => field
                .h(px(if self.small { 34. } else { 32. }))
                .px(px(if self.small { 18. } else { 12. }))
                .border_b(crate::theme::border())
                .border_color(t.border),
            false => field
                .h(px(if self.small { TOOLBAR_HEIGHT } else { 34. }))
                .px(px(if self.small && !self.aligned { 8. } else { 10. }))
                .border(crate::theme::border())
                .border_color(if self.invalid { t.danger } else { t.line })
                .rounded(radius_2())
                .bg(crate::see_through::field_fill(t)),
        }
        .text_color(t.text_tertiary)
        .children(
            self.icon
                .map(|glyph| icon(glyph, 12.).text_color(t.text_tertiary)),
        )
        .child(
            div()
                .flex_1()
                .map(|text| match self.mono {
                    true => text
                        .font_family(crate::theme::mono_font())
                        .text_size(crate::theme::ui_text(TEXT_XS)),
                    false => {
                        text.text_size(crate::theme::ui_text(if self.small { 12. } else { 13. }))
                    }
                })
                .text_color(t.text_primary)
                .child(
                    Input::new(&self.state)
                        .appearance(false)
                        .bordered(false)
                        .when(self.aligned, |input| input.px_0()),
                ),
        )
        .children(self.hint.map(|keys| kbd(keys, cx).flex_none()))
    }
}

/// A small text button that stays pressed while its choice holds, as the
/// calendar's metrics.
#[derive(IntoElement)]
pub struct Toggle {
    id: ElementId,
    label: SharedString,
    pressed: bool,
    on_click: Option<OnClick>,
    /// How many its choice holds, in its tint, after the label.
    count: Option<(usize, Hsla)>,
    small: bool,
    focusable: bool,
}

impl Toggle {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, pressed: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            pressed,
            on_click: None,
            count: None,
            small: false,
            focusable: true,
        }
    }

    pub fn focusable(mut self, focusable: bool) -> Self {
        self.focusable = focusable;
        self
    }

    /// The 18px chip beside a group's header, as the hosts' All, with no border.
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    pub fn count(mut self, count: usize, tint: Hsla) -> Self {
        self.count = Some((count, tint));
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

impl RenderOnce for Toggle {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let on_click = self.on_click;
        BaseButton::new(self.id)
            .focusable(self.focusable)
            .selected(self.pressed)
            .accessibility_label(self.label.clone())
            .h(px(if self.small { 18. } else { 22. }))
            .px(if self.small { SPACE_1H } else { SPACE_2 })
            .flex()
            .items_center()
            .when(!self.small, |toggle| toggle.border(crate::theme::border()))
            .border_color(if self.pressed {
                t.border
            } else {
                Hsla::transparent_black()
            })
            .when(self.pressed, |toggle| toggle.bg(t.surface_chosen))
            .text_size(crate::theme::ui_text(TEXT_2XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if self.pressed {
                t.text_primary
            } else {
                t.text_tertiary
            })
            .hover(move |style| style.bg(t.surface_hover).text_color(t.text_primary))
            .when_some(on_click, |toggle, handler| {
                toggle.on_click(move |event, window, cx| handler(event, window, cx))
            })
            .child(self.label)
            .children(self.count.map(|(count, tint)| {
                text(count.to_string(), TEXT_3XS, FontWeight::NORMAL)
                    .ml(SPACE_1H)
                    .font_family(crate::theme::mono_font())
                    .text_color(tint)
            }))
    }
}

/// The amber count on a bell's top-right corner while calls wait; its parent must be `relative`.
pub fn count_badge(count: usize, cx: &App) -> impl IntoElement {
    let t = Tokens::get(cx);
    corner_badge(t.warn, 14., cx)
        .min_w(px(14.))
        .px(px(3.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(crate::theme::ui_text(9.5))
        .font_weight(FontWeight::SEMIBOLD)
        .font_features(crate::theme::tabular())
        .child(count.to_string())
}

/// A plain `color` dot in the same corner as `count_badge`, for a state without a count.
pub fn corner_dot(color: Hsla, cx: &App) -> impl IntoElement {
    corner_badge(color, 10., cx).w(px(10.))
}

/// A `height` tall badge centred 4px in from its parent's top-right corner, whatever its size.
fn corner_badge(color: Hsla, height: f32, cx: &App) -> gpui_kit::Div {
    let surface = Tokens::get(cx).surface;
    let ground = crate::see_through::ground(surface, cx);
    let ink = Hsla { a: 1., ..surface };
    let out = px(4. - height / 2.);
    div()
        .absolute()
        .top(out)
        .right(out)
        .h(px(height))
        .rounded_full()
        .bg(color)
        .border_2()
        .border_color(ground)
        .text_color(ink)
}
