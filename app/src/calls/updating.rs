use gpui_kit::{
    point, size, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Style,
};
use sikemux_view::calls::{CallAsker, CallUpdateState, CallUpdating};

use super::*;

const LINE: f32 = 22.;
const GAP: f32 = 6.;
/// The least an artifact's pill reads at; with less room it leaves the line.
const PILL_LEAST: f32 = 72.;
/// What a list row's words keep, when they are that long, before a [`Notice`] piece gives way.
const WORDS_LEAST: f32 = 80.;
const JUST_NOW_MS: u64 = 60_000;
/// How far a preview or an option dims while a new version of it is on its way.
pub(super) const STALE: f32 = 0.45;

/// Where the asker of `call` stands with the person's reply, on one line that only its artifact's
/// name shortens. None while nothing was written, and once a new version is here.
pub(super) fn status(
    call: &PersonCall,
    agent: AnyElement,
    dismiss: Option<&ui::list_picker::Dismiss>,
    face: PillFace,
    bench: &WeakEntity<Workbench>,
    cx: &App,
) -> Option<gpui_kit::Div> {
    let t = Tokens::get(cx);
    let updating = call.updating.as_ref()?;
    let line = div()
        .flex_1()
        .min_w_0()
        .h(px(LINE))
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(GAP))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_size(theme::ui_text(12.5))
        .text_color(t.text_secondary);
    let agent = part(agent);
    match updating.state {
        CallUpdateState::Replied => Some(line.child(agent).child(part(t!("has your reply")))),
        CallUpdateState::Updating => {
            let line = line.child(part(dots(&call.id, t))).child(agent);
            Some(match artifact(call, updating, dismiss, face, bench, cx) {
                Some(artifact) => line.child(Updates {
                    words: part(t!("is updating")).into_any_element(),
                    artifact: div()
                        .w_full()
                        .h(px(LINE))
                        .flex()
                        .items_center()
                        .child(artifact)
                        .into_any_element(),
                    alone: part(t!("is updating…")).into_any_element(),
                }),
                None => line.child(part(t!("is updating this ask"))),
            })
        }
        CallUpdateState::StoppedWithoutUpdate => Some(
            line.child(agent)
                .child(part(t!("stopped")))
                .child(part(t!(", no new version")).ml(px(-GAP))),
        ),
        CallUpdateState::Updated | CallUpdateState::Unknown => None,
    }
}

/// A list row's `words` and what follows `between` them and its time, `gap` apart. While `call` is
/// being updated that ends in `updating`, after the dots where the row has no bell for them to
/// replace, and in the agent at it when that is not the asker.
pub(super) fn row_words(
    call: &PersonCall,
    words: gpui_kit::Div,
    between: Vec<AnyElement>,
    gap: f32,
    dotted: bool,
    pill: impl FnOnce(&CallAsker) -> Option<AnyElement>,
    t: &Tokens,
) -> Vec<AnyElement> {
    let words = words.truncate();
    let Some(updating) = call.updating.as_ref().filter(|_| call.is_updating()) else {
        let words = words.flex_1().min_w_0().into_any_element();
        return std::iter::once(words).chain(between).collect();
    };
    let agent = &updating.agent;
    let other = agent.agent_id != call.asker.agent_id;
    let said = part(t!("updating"))
        .whitespace_nowrap()
        .text_size(theme::ui_text(12.))
        .text_color(t.text_secondary);
    let notice = (dotted.then(|| part(dots(&call.id, t))).into_iter())
        .chain([said])
        .chain(other.then(|| pill(agent)).flatten().map(part))
        .map(IntoElement::into_any_element)
        .collect();
    vec![Notice {
        words: words.into_any_element(),
        between,
        gap: px(gap),
        notice,
        dotted,
    }
    .into_any_element()]
}

/// The dots in the room a row's bell takes, so nothing beside them moves.
pub(super) fn bell_dots(key: &str, t: &Tokens) -> gpui_kit::Div {
    div()
        .w(px(12.))
        .flex_none()
        .flex()
        .justify_center()
        .child(div().flex_none().child(dots(key, t)))
}

fn dots(key: &str, t: &Tokens) -> AnyElement {
    ui::state_mark::twinkle(
        SharedString::from(format!("call-updating-{key}")),
        t.live,
        1.,
    )
}

/// One piece of an updating line, as tall as the line so that a wrapped one is out of sight.
fn part(piece: impl IntoElement) -> gpui_kit::Div {
    div()
        .h(px(LINE))
        .flex()
        .flex_none()
        .items_center()
        .child(piece)
}

/// A row's `words`, what is `between` them and the row's end, and the pieces of its `notice`, of
/// which the last leave first once the words would have less than [`WORDS_LEAST`]. The dots a
/// `dotted` one starts with always stay.
struct Notice {
    words: AnyElement,
    between: Vec<AnyElement>,
    gap: Pixels,
    notice: Vec<AnyElement>,
    dotted: bool,
}

impl IntoElement for Notice {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Notice {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (window.request_layout(rest_of_line(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let whole = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
        let mut room = bounds.size.width;
        let mut after = Vec::new();
        for piece in &mut self.between {
            let piece = piece.layout_as_root(whole, window, cx);
            room -= self.gap + piece.width;
            after.push((self.gap, piece));
        }
        let least = (self.words.layout_as_root(whole, window, cx).width).min(px(WORDS_LEAST));
        let mut shown = 0;
        for piece in &mut self.notice {
            let gap = if shown == 0 { self.gap } else { px(GAP) };
            let piece = piece.layout_as_root(whole, window, cx);
            let stays = self.dotted && shown == 0;
            if !stays && room - gap - piece.width < least {
                break;
            }
            room -= gap + piece.width;
            after.push((gap, piece));
            shown += 1;
        }
        self.notice.truncate(shown);

        let room = room.max(px(0.));
        let middle = |height: Pixels| (bounds.size.height - height) / 2.;
        let words = size(room.into(), AvailableSpace::MaxContent);
        let words = self.words.layout_as_root(words, window, cx);
        let at = bounds.origin + point(px(0.), middle(words.height));
        self.words.prepaint_at(at, window, cx);
        let mut x = room;
        let pieces = self.between.iter_mut().chain(&mut self.notice);
        for (piece, (gap, taken)) in pieces.zip(after) {
            x += gap;
            let at = bounds.origin + point(x, middle(taken.height));
            piece.prepaint_at(at, window, cx);
            x += taken.width;
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.words.paint(window, cx);
        for piece in self.between.iter_mut().chain(&mut self.notice) {
            piece.paint(window, cx);
        }
    }
}

/// The style of an element that takes what its line has left and lays its own pieces out in it.
fn rest_of_line() -> Style {
    let mut style = Style {
        flex_grow: 1.,
        flex_basis: px(0.).into(),
        ..Style::default()
    };
    style.size.height = px(LINE).into();
    style
}

/// The end of an updating line: `words` and the `artifact` they name in the room left, or
/// `alone` once the artifact's pill has less than [`PILL_LEAST`].
struct Updates {
    words: AnyElement,
    artifact: AnyElement,
    alone: AnyElement,
}

impl IntoElement for Updates {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Updates {
    type RequestLayoutState = ();
    /// Whether the artifact fits.
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (window.request_layout(rest_of_line(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let whole = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
        let before = self.words.layout_as_root(whole, window, cx).width + px(GAP);
        let room = bounds.size.width - before;
        let fits = room >= px(PILL_LEAST);
        if fits {
            self.words.prepaint_at(bounds.origin, window, cx);
            let space = size(room.into(), px(LINE).into());
            self.artifact.layout_as_root(space, window, cx);
            let at = bounds.origin + point(before, px(0.));
            self.artifact.prepaint_at(at, window, cx);
        } else {
            self.alone.layout_as_root(whole, window, cx);
            self.alone.prepaint_at(bounds.origin, window, cx);
        }
        fits
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        fits: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *fits {
            self.words.paint(window, cx);
            self.artifact.paint(window, cx);
        } else {
            self.alone.paint(window, cx);
        }
    }
}

fn artifact(
    call: &PersonCall,
    updating: &CallUpdating,
    dismiss: Option<&ui::list_picker::Dismiss>,
    face: PillFace,
    bench: &WeakEntity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let page = updating.page_id.clone()?;
    let title = updating.page_title.clone()?;
    let (bench, call, dismiss) = (bench.clone(), call.id.clone(), dismiss.cloned());
    let open = {
        let page = page.clone();
        move |window: &mut Window, cx: &mut App| {
            if let Some(dismiss) = &dismiss {
                dismiss(window, cx);
            }
            let _ = bench.update(cx, |bench, cx| {
                bench.open_call_page_with_window(&call, &page, window, cx)
            });
        }
    };
    Some(crate::chat::artifact_pill(&page, title.into(), face, open, cx).into_any_element())
}

/// The pill of the agent at the update of `call`.
pub(super) fn pill(
    call: &PersonCall,
    target: &Target,
    face: PillFace,
    bench: &WeakEntity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let agent = &call.updating.as_ref()?.agent;
    let strong = bench.upgrade()?;
    Some(list::agent_pill_in(
        agent,
        target,
        bench,
        strong.read(cx),
        face,
        cx,
    ))
}

/// How long the agent has been at the update of `call`, while it is at it.
pub(super) fn elapsed(call: &PersonCall) -> Option<String> {
    (call.updating.as_ref())
        .filter(|_| call.is_updating())
        .map(|updating| ui::time::age(updating.at))
}

/// The tag that stands for `call`'s age once its agent brought a new version.
pub(super) fn updated_tag(call: &PersonCall, t: &Tokens) -> Option<ui::Tag> {
    let updating =
        (call.updating.as_ref()).filter(|updating| updating.state == CallUpdateState::Updated)?;
    let words = match ui::time::now_ms().saturating_sub(updating.at) < JUST_NOW_MS {
        true => t!("Updated just now").to_owned(),
        false => t!("Updated {ago}", ago = ui::time::ago(updating.at)),
    };
    Some(ui::Tag::new(words).ink(t.live))
}

/// The tag a list row wears in place of `call`'s age once its agent is done with the update.
pub(super) fn row_tag(call: &PersonCall, t: &Tokens) -> Option<ui::Tag> {
    let stopped = (call.updating.as_ref())
        .is_some_and(|updating| updating.state == CallUpdateState::StoppedWithoutUpdate);
    updated_tag(call, t).or_else(|| stopped.then(|| ui::Tag::new(t!("No new version"))))
}

/// `call`'s age, or its [`updated_tag`].
pub(super) fn age(call: &PersonCall, t: &Tokens) -> AnyElement {
    match updated_tag(call, t) {
        Some(tag) => tag.into_any_element(),
        None => prose::age(call).into_any_element(),
    }
}

/// Marks each artifact that changed, where `call` links several.
pub(super) fn page_mark(call: &PersonCall, page: &CallPage, t: &Tokens) -> Option<AnyElement> {
    let updated = (call.updating.as_ref())
        .is_some_and(|updating| updating.state == CallUpdateState::Updated)
        && page.updated_at.is_some_and(|at| at > call.raised_at);
    (updated && !call.more_pages.is_empty())
        .then(|| ui::Tag::new(t!("Updated")).ink(t.live).into_any_element())
}
