use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::panic::Location;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    canvas, div, point, px, relative, size, svg, AnyElement, App, AvailableSpace, Bounds,
    ClipboardItem, DispatchPhase, Div, Element, ElementId, FontWeight, GlobalElementId,
    HitboxBehavior, InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton,
    MouseDownEvent, MouseUpEvent, ParentElement, Pixels, Point, ScrollEvent, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, StyledText, Window,
};
use gpui_clicks::Clicks;

use crate::markdown::{CodeMetrics, Node, Piece, Rich};
use crate::select::{edge_step, Key, Shown};

use super::{CodeRuns, Draw, Fence, LayoutBudget};

#[derive(Default)]
struct CodeScroll {
    handle: ScrollHandle,
    latch: crate::scroll_latch::ScrollLatch,
    /// A selection is being dragged from inside the block.
    selecting: Rc<Cell<bool>>,
}

/// How many lines of a code block are laid out together.
const CODE_CHUNK: usize = 8;
/// How long a frame may spend laying out parts of code blocks just past the view, ahead of their
/// scrolling in; parts in view are always laid out.
pub(super) const CODE_LAYOUT_BUDGET: Duration = Duration::from_millis(4);

/// A code block's text, which does not wrap, so each line's place is known before it is laid
/// out: only the lines in view are, a few at a time, as a long block shows only some in its box.
pub(super) struct Code {
    pub(super) id: ElementId,
    pub(super) text: SharedString,
    pub(super) metrics: Rc<CodeMetrics>,
    pub(super) looks: CodeRuns,
    pub(super) shown: Option<(Key, Rc<RefCell<Vec<Shown>>>)>,
    /// A transcript's frame budget for new parts; without one every part is laid out at once.
    pub(super) budget: Option<Rc<LayoutBudget>>,
}

impl Code {
    /// Part `chunk` as text to lay out, with the lines it holds and where it starts in the block.
    fn part(&self, chunk: usize) -> Option<(StyledText, std::ops::Range<usize>, usize, usize)> {
        let starts = &self.metrics.starts;
        let lines = chunk * CODE_CHUNK..((chunk + 1) * CODE_CHUNK).min(starts.len());
        let start = *starts.get(lines.start)?;
        let end = starts
            .get(lines.end)
            .map_or(self.text.len(), |next| next - 1);
        let first = self.looks.partition_point(|(range, _)| range.end <= start);
        let looks = self
            .looks
            .get(first..)
            .unwrap_or_default()
            .iter()
            .take_while(|(range, _)| range.start < end)
            .filter_map(|(range, look)| {
                let (from, to) = (range.start.max(start), range.end.min(end));
                (from < to).then(|| (from - start..to - start, *look))
            });
        let text = StyledText::new(SharedString::from(self.text.get(start..end)?.to_owned()))
            .with_highlights(looks);
        Some((text, lines, start, end))
    }

    /// Lays out and places the parts in view, then, while the frame's budget allows, lays out
    /// those just past the view in either direction, nearest first, so they are ready when they
    /// scroll in.
    fn lay_out(
        &self,
        visible: std::ops::RangeInclusive<usize>,
        bounds: Bounds<Pixels>,
        line_height: Pixels,
        laid: &mut HashSet<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let space = size(AvailableSpace::MaxContent, AvailableSpace::MinContent);
        let mut drawn = Vec::new();
        for chunk in visible.clone() {
            let began = Instant::now();
            let Some((text, lines, start, end)) = self.part(chunk) else {
                break;
            };
            let layout = text.layout().clone();
            let mut element = text.into_any_element();
            element.layout_as_root(space, window, cx);
            let top = bounds.top() + line_height * lines.start as f32;
            element.prepaint_at(point(bounds.left(), top), window, cx);
            drawn.push(element);
            if laid.insert(chunk) {
                if let Some(budget) = &self.budget {
                    budget.spend(began.elapsed());
                }
                #[cfg(feature = "counts")]
                {
                    crate::counts::add(&crate::counts::NEW_CODE_LINES, lines.len() as u64);
                    let micros = began.elapsed().as_micros() as u64;
                    crate::counts::add(&crate::counts::NEW_CODE_US, micros);
                }
            }
            #[cfg(feature = "counts")]
            {
                crate::counts::add(&crate::counts::CODE_CHUNKS, 1);
                crate::counts::add(&crate::counts::CODE_LINES, lines.len() as u64);
                crate::counts::add(&crate::counts::CODE_US, began.elapsed().as_micros() as u64);
            }
            if let Some((key, shown)) = &self.shown {
                shown.borrow_mut().push(Shown {
                    key: key.clone(),
                    layout,
                    len: end - start,
                    offset: start,
                });
            }
        }
        let Some(budget) = &self.budget else {
            return drawn;
        };
        let (first, last) = (*visible.start(), *visible.end());
        let reach = last - first + 1;
        let parts = self.metrics.starts.len().div_ceil(CODE_CHUNK);
        laid.retain(|chunk| *chunk + reach >= first && *chunk <= last + reach);
        let near = (1..=reach).flat_map(|away| [last.checked_add(away), first.checked_sub(away)]);
        for chunk in near.flatten().filter(|chunk| *chunk < parts) {
            if !budget.has_room() {
                laid.remove(&chunk);
                continue;
            }
            let warm = laid.contains(&chunk);
            let began = Instant::now();
            let Some((text, _lines, ..)) = self.part(chunk) else {
                continue;
            };
            text.into_any_element().layout_as_root(space, window, cx);
            budget.spend(began.elapsed());
            if !warm {
                laid.insert(chunk);
                #[cfg(feature = "counts")]
                {
                    crate::counts::add(&crate::counts::NEW_CODE_LINES, _lines.len() as u64);
                    let micros = began.elapsed().as_micros() as u64;
                    crate::counts::add(&crate::counts::NEW_CODE_US, micros);
                }
            }
            #[cfg(feature = "counts")]
            crate::counts::add(&crate::counts::CODE_US, began.elapsed().as_micros() as u64);
        }
        drawn
    }
}

impl IntoElement for Code {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Code {
    type RequestLayoutState = Pixels;
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Pixels) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.pixel_snap(
            style
                .line_height
                .to_pixels(font_size.into(), window.rem_size()),
        );
        let font = window.text_system().resolve_font(&style.font());
        let advance = (window.text_system().advance(font, font_size, 'm'))
            .map_or(font_size * 0.6, |advance| advance.width);
        let width = advance * self.metrics.widest as f32;
        let height = line_height * self.metrics.starts.len() as f32;
        let layout =
            window.request_measured_layout(gpui::Style::default(), move |known, _, _, _| {
                size(known.width.unwrap_or(width), known.height.unwrap_or(height))
            });
        (layout, line_height)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        line_height: &mut Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let line_height = *line_height;
        let starts = &self.metrics.starts;
        let view = window.content_mask().bounds;
        let line_at = |y: Pixels| {
            let line = ((y - bounds.top()) / line_height).max(0.) as usize;
            line.min(starts.len().saturating_sub(1))
        };
        let first = line_at(view.top()) / CODE_CHUNK;
        let last = line_at(view.bottom()) / CODE_CHUNK;
        if view.bottom() < bounds.top() || view.top() > bounds.bottom() {
            return Vec::new();
        }
        match id {
            Some(id) => window.with_element_state::<HashSet<usize>, _>(id, |laid, window| {
                let mut laid = laid.unwrap_or_default();
                let drawn = self.lay_out(first..=last, bounds, line_height, &mut laid, window, cx);
                (drawn, laid)
            }),
            None => self.lay_out(
                first..=last,
                bounds,
                line_height,
                &mut HashSet::new(),
                window,
                cx,
            ),
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Pixels,
        drawn: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for element in drawn {
            element.paint(window, cx);
        }
    }
}

impl Draw<'_> {
    pub(super) fn fence(
        &mut self,
        node: &Node,
        lang: Option<SharedString>,
        name: Option<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let style = self.on.style.clone();
        let [Piece::Text(code)] = node.flow() else {
            return div().into_any_element();
        };
        let metrics = node.code_metrics();
        let id = self.id("code");
        let colours = style
            .code
            .clone()
            .and_then(|colour| colour(lang.as_ref(), &code.text, cx));
        let icon = (style.card.icon.as_ref())
            .and_then(|icon| icon(lang.as_deref(), &code.text, px(14.), cx));
        let fences = (style.fences.clone())
            .zip(lang.clone())
            .filter(|(fences, lang)| {
                fences
                    .langs
                    .iter()
                    .any(|known| lang.eq_ignore_ascii_case(known))
            });
        if let Some((fences, lang)) = fences {
            let wraps = fences
                .wraps
                .is_some_and(|wraps| lang.eq_ignore_ascii_case(wraps));
            let lines = self.lines(
                id.clone(),
                code,
                metrics,
                colours,
                (wraps, false),
                window,
                cx,
            );
            let copy = self.copy_button(code.text.clone(), window, cx);
            let place = format!("b{}.{}", self.block, self.fences);
            self.fences += 1;
            let (reply, reply_chosen) = match &style.fence_reply {
                Some(fence_reply) => {
                    let (button, chosen) = fence_reply(&place, &lang, &code.text, window, cx);
                    (Some(button), chosen)
                }
                None => (None, false),
            };
            return (fences.draw)(
                Fence {
                    id,
                    lang,
                    name,
                    icon,
                    code: code.text.clone(),
                    lines,
                    copy,
                    reply,
                    reply_chosen,
                },
                window,
                cx,
            );
        }
        let key = ElementId::NamedChild(Arc::new(id.clone()), "wrap".into());
        let wrap = window.use_keyed_state(key, cx, |_, _| false);
        let wrapped = *wrap.read(cx);
        let block = self.on.blocks.get(self.block).cloned();
        let wrap_id = self.id("wrap");
        let toggle = self
            .button(wrap_id, style.card.wrap.clone(), wrapped)
            .clicks(move |_, window, cx| {
                wrap.update(cx, |wrapped, cx| {
                    *wrapped = !*wrapped;
                    cx.notify();
                });
                if let Some(block) = &block {
                    block.size.set(None);
                }
                window.refresh();
            });
        let (title, numbered) = match &name {
            Some(name) => (name.clone(), true),
            None => match &style.card.title {
                Some(title) => title(lang.as_deref(), &code.text),
                None => (lang.unwrap_or_default(), true),
            },
        };
        let (folder, file) = match title.rsplit_once('/') {
            Some((folder, file)) if name.is_some() => (Some(folder.to_owned()), file.to_owned()),
            _ => (None, title.to_string()),
        };
        let numbered = numbered && !wrapped && metrics.starts.len() > 1;
        let card = &style.card;
        let head = div()
            .h(px(38.))
            .pl(px(14.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(style.code_size)
            .children(icon)
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style.ink)
                    .child(file),
            )
            .children(folder.map(|folder| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(style.code_size * 0.96)
                    .text_color(style.ink_faint)
                    .child(folder)
            }))
            .child(div().flex_1())
            .child(toggle)
            .child(self.copy_pill(code.text.clone(), window, cx));
        div()
            .rounded(card.radius)
            .bg(card.ground)
            .border_1()
            .border_color(card.edge)
            .overflow_hidden()
            .child(head)
            .child(self.lines(id, code, metrics, colours, (wrapped, numbered), window, cx))
            .into_any_element()
    }

    /// A code block's text in its colours, scrolling once it is long. It scrolls only by a
    /// gesture that starts over it, so a chat scrolled past it keeps moving.
    #[allow(clippy::too_many_arguments)]
    fn lines(
        &mut self,
        id: ElementId,
        code: &Rich,
        metrics: Rc<CodeMetrics>,
        colours: Option<CodeRuns>,
        (wrapped, numbered): (bool, bool),
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let style = self.on.style.clone();
        let gutter = numbered.then(|| {
            let count = if code.text.is_empty() {
                0
            } else {
                metrics.starts.len()
            };
            let key = ElementId::NamedChild(Arc::new(id.clone()), "gutter".into());
            let numbers = window.use_keyed_state(key, cx, |_, _| (0, SharedString::default()));
            if numbers.read(cx).0 != count {
                let written = (1..=count)
                    .map(|n| n.to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                numbers.update(cx, |numbers, _| *numbers = (count, written.into()));
            }
            div()
                .flex_none()
                .w(px(24.))
                .mr(px(16.))
                .text_right()
                .text_color(style.card.gutter)
                .child(numbers.read(cx).1.clone())
        });
        let key = ElementId::NamedChild(Arc::new(id.clone()), "scroll".into());
        let scroll = window.use_keyed_state(key, cx, |_, _| CodeScroll::default());
        let handle = scroll.read(cx).handle.clone();
        if wrapped && handle.offset().x != px(0.) {
            handle.set_offset(point(px(0.), handle.offset().y));
        }
        let text = match wrapped {
            true => self.wrapped(code, colours),
            false => self.code(code, metrics, colours),
        };
        let lines = div()
            .id(id)
            .max_h(px(420.))
            .overflow_hidden()
            .track_scroll(&handle)
            .pr(px(16.))
            .pb(px(14.))
            .pl(px(if gutter.is_some() { 0. } else { 16. }))
            .font(style.mono.clone())
            .text_size(style.code_size)
            .line_height(relative(1.7))
            .when(!wrapped, |lines| lines.whitespace_nowrap())
            .text_color(style.ink)
            .flex()
            .items_start()
            .children(gutter)
            .child(
                div()
                    .flex_1()
                    .when(wrapped, |text| text.min_w_0())
                    .debug_selector(|| "code text".into())
                    .child(text),
            );
        div()
            .relative()
            .child(lines)
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |_, hitbox, window, cx| {
                        let view = window.current_view();
                        let selecting = scroll.read(cx).selecting.clone();
                        let room = handle.max_offset().x;
                        if selecting.get() && room > px(0.) {
                            let bounds = hitbox.bounds;
                            let step =
                                edge_step(window.mouse_position().x, bounds.left(), bounds.right());
                            let was = handle.offset();
                            let x = (was.x - step).clamp(-room, px(0.));
                            if x != was.x {
                                handle.set_offset(point(x, was.y));
                                window.request_animation_frame();
                            }
                        }
                        let pressed = hitbox.clone();
                        window.on_mouse_event({
                            let selecting = selecting.clone();
                            move |event: &MouseDownEvent, phase, window, _| {
                                if phase == DispatchPhase::Capture
                                    && event.button == MouseButton::Left
                                {
                                    selecting.set(pressed.is_hovered(window));
                                }
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, _| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left
                            {
                                selecting.set(false);
                            }
                        });
                        let handle = handle.clone();
                        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                            if phase != DispatchPhase::Bubble {
                                return;
                            }
                            let room = handle.max_offset();
                            let over = hitbox.should_handle_scroll(window)
                                && (room.x > px(0.) || room.y > px(0.));
                            let moves = |delta: Point<Pixels>| match delta.y.abs() >= delta.x.abs()
                            {
                                true => room.y > px(0.),
                                false => room.x > px(0.),
                            };
                            let took = scroll
                                .update(cx, |scroll, _| scroll.latch.takes(event, over, moves));
                            if !took {
                                return;
                            }
                            cx.stop_propagation();
                            let delta = event.delta.pixel_delta(px(20.));
                            let was = handle.offset();
                            let to = point(
                                (was.x + delta.x).clamp(-room.x, px(0.)),
                                (was.y + delta.y).clamp(-room.y, px(0.)),
                            );
                            if to != was {
                                handle.set_offset(to);
                                cx.notify(view);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    /// A button drawn by `button` with whether it has just copied, that copies `text`.
    pub(super) fn copy(
        &mut self,
        text: SharedString,
        window: &mut Window,
        cx: &mut App,
        button: impl FnOnce(&Self, ElementId, bool, &mut Window, &mut App) -> Stateful<Div>,
    ) -> Stateful<Div> {
        let id = self.id("copy");
        self.copy_as(id, text, window, cx, button)
    }

    /// The same under an id taken beforehand, for a button that is not drawn every time.
    pub(super) fn copy_as(
        &self,
        id: ElementId,
        text: SharedString,
        window: &mut Window,
        cx: &mut App,
        button: impl FnOnce(&Self, ElementId, bool, &mut Window, &mut App) -> Stateful<Div>,
    ) -> Stateful<Div> {
        let copied = window.use_keyed_state(id.clone(), cx, |_, _| false);
        let shown = *copied.read(cx);
        button(self, id, shown, window, cx).clicks(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            copied.update(cx, |shown, cx| {
                *shown = true;
                cx.notify();
            });
            let copied = copied.downgrade();
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(1500))
                    .await;
                copied
                    .update(cx, |shown, cx| {
                        *shown = false;
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        })
    }

    pub(super) fn copy_button(
        &mut self,
        text: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.copy(text, window, cx, |draw, id, copied, _, _| {
            let card = &draw.on.style.card;
            let icon = if copied { &card.copied } else { &card.copy };
            draw.button(id, icon.clone(), copied)
        })
        .into_any_element()
    }

    /// The Copy pill in a code block's head, its icon and word, ticking once it has copied.
    pub(super) fn copy_pill(
        &mut self,
        text: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.copy(text, window, cx, |draw, id, copied, _, _| {
            let style = &draw.on.style;
            let card = &style.card;
            let icon = if copied { &card.copied } else { &card.copy };
            let ink = style.ink;
            div()
                .id(id)
                .group("code-copy")
                .h(px(26.))
                .px(px(9.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .rounded(px(7.))
                .bg(card.pill)
                .border_1()
                .border_color(card.pill_edge)
                .cursor_pointer()
                .text_size(style.code_size * 0.92)
                .font_weight(FontWeight::MEDIUM)
                .text_color(if copied { ink } else { card.button })
                .hover(move |pill| pill.text_color(ink))
                .child(
                    svg()
                        .path(icon.clone())
                        .size(px(13.))
                        .flex_none()
                        .text_color(if copied { ink } else { card.button })
                        .group_hover("code-copy", move |icon| icon.text_color(ink)),
                )
                .child(if copied { "Copied" } else { "Copy" })
        })
        .into_any_element()
    }

    /// One of a code block's small square buttons, showing `icon`, on a ground while `held`.
    pub(super) fn button(&self, id: ElementId, icon: SharedString, held: bool) -> Stateful<Div> {
        let style = &self.on.style;
        let card = &style.card;
        let (hover, ink) = (card.hover, style.ink);
        div()
            .id(id)
            .group("code-button")
            .size(px(22.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(style.radius)
            .cursor_pointer()
            .hover(move |button| button.bg(hover))
            .when(held, |button| button.bg(card.held))
            .child(
                svg()
                    .path(icon)
                    .size(px(15.))
                    .flex_none()
                    .text_color(if held { ink } else { card.button })
                    .group_hover("code-button", move |icon| icon.text_color(ink)),
            )
    }
}
