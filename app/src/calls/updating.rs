use gpui_kit::{
    point, size, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Style,
};
use sikemux_view::calls::{CallUpdateState, CallUpdating};

use super::*;

const LINE: f32 = 22.;
const GAP: f32 = 6.;
/// The least an artifact's pill reads at; with less room it leaves the line.
const PILL_LEAST: f32 = 72.;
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
    let words = |words: &'static str| {
        div()
            .h(px(LINE))
            .flex()
            .flex_none()
            .items_center()
            .child(words)
    };
    let agent = div()
        .h(px(LINE))
        .flex()
        .flex_none()
        .items_center()
        .child(agent);
    match updating.state {
        CallUpdateState::Replied => Some(line.child(agent).child(words(t!("has your reply")))),
        CallUpdateState::Updating => {
            let dots =
                div()
                    .h(px(LINE))
                    .flex()
                    .flex_none()
                    .items_center()
                    .child(ui::state_mark::twinkle(
                        SharedString::from(format!("call-updating-{}", call.id)),
                        t.live,
                        1.,
                    ));
            let line = line.child(dots).child(agent);
            Some(match artifact(call, updating, dismiss, face, bench, cx) {
                Some(artifact) => line.child(Updates {
                    words: words(t!("is updating")).into_any_element(),
                    artifact: div()
                        .w_full()
                        .h(px(LINE))
                        .flex()
                        .items_center()
                        .child(artifact)
                        .into_any_element(),
                    alone: words(t!("is updating…")).into_any_element(),
                }),
                None => line.child(words(t!("is updating this ask"))),
            })
        }
        CallUpdateState::StoppedWithoutUpdate => Some(
            line.child(agent)
                .child(words(t!("stopped")))
                .child(words(t!(", no new version")).ml(px(-GAP))),
        ),
        CallUpdateState::Updated | CallUpdateState::Unknown => None,
    }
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
        let mut style = Style {
            flex_grow: 1.,
            flex_basis: px(0.).into(),
            ..Style::default()
        };
        style.size.height = px(LINE).into();
        (window.request_layout(style, [], cx), ())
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
