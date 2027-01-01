use std::rc::Rc;

use gpui_kit::{
    canvas, div, px, relative, AnyElement, App, ClickEvent, ClipboardItem, FocusHandle, FontWeight,
    HighlightStyle, InteractiveElement, KeyBinding, MouseButton, ParentElement, Pixels,
    ScrollHandle, SharedString, Styled, Window,
};
use gpui_transcript::{Copy, DocSelect, Kind, LinkIcon, Markdown, OnLink, Pen, Style, Tints};
use sikemux_view::calls::{CallOption, PersonCall};

use super::{context_words, Through};
use crate::desk::open_from;
use crate::theme::{self, Tokens, SPACE_1};
use crate::ui;

pub(super) const CONTEXT: &str = "CallsProse";
pub(super) const POPOVER_CONTEXT: &str = "QuestionDock CallsProse";

pub(crate) fn install(cx: &mut App) {
    let copy = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    cx.bind_keys([KeyBinding::new(copy, Copy, Some(CONTEXT))]);
}

pub(super) struct RenderedCall {
    id: String,
    headline_src: String,
    body_src: Option<String>,
    context_src: Option<String>,
    evidence_src: Vec<String>,
    against_src: Option<String>,
    pub(super) headline: Rc<Markdown>,
    pub(super) body: Option<Rc<Markdown>>,
    pub(super) context: Option<Rc<Markdown>>,
    pub(super) evidence: Vec<Rc<Markdown>>,
    pub(super) against: Option<Rc<Markdown>>,
    /// Whether the point against is drawn inside the option it argues with.
    against_in_pick: bool,
}

impl RenderedCall {
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    /// The words of `call`, kept in `slot` while they stay the same, for a place that draws the
    /// options `drawn`.
    pub(super) fn sync(
        slot: &mut Option<Rc<Self>>,
        call: &PersonCall,
        drawn: &[CallOption],
    ) -> (Rc<Self>, bool) {
        let (headline_src, body_src) = question_parts(call);
        let context_src = context_words(call);
        let evidence_src: Vec<String> = (call.evidence.iter())
            .filter(|evidence| evidence.picture.is_none())
            .map(|evidence| evidence.what.clone())
            .collect();
        let against_src = call.against.clone();
        let against_in_pick = drawn
            .iter()
            .any(|option| call.pick.as_ref() == Some(&option.id));
        let unchanged = slot.as_ref().is_some_and(|kept| {
            kept.id == call.id
                && kept.headline_src == headline_src
                && kept.body_src == body_src
                && kept.context_src == context_src
                && kept.evidence_src == evidence_src
                && kept.against_src == against_src
                && kept.against_in_pick == against_in_pick
        });
        if !unchanged {
            *slot = None;
        }
        let rendered = slot.get_or_insert_with(|| {
            let render = |text: &str| Rc::new(crate::reading::render(text));
            Rc::new(Self {
                id: call.id.clone(),
                headline: render(&headline_src),
                body: body_src.as_deref().map(render),
                context: context_src.as_deref().map(render),
                evidence: evidence_src.iter().map(|what| render(what)).collect(),
                against: against_src.as_deref().map(|text| match against_in_pick {
                    true => labelled_against(text),
                    false => render(text),
                }),
                against_in_pick,
                headline_src,
                body_src,
                context_src,
                evidence_src,
                against_src,
            })
        });
        (Rc::clone(rendered), !unchanged)
    }

    pub(super) fn docs(&self) -> Rc<[Rc<Markdown>]> {
        let mut docs = Vec::with_capacity(3 + self.evidence.len());
        docs.push(self.headline.clone());
        docs.extend(self.body.clone());
        docs.extend(self.context.clone());
        docs.extend(self.evidence.iter().cloned());
        docs.extend(self.against.clone());
        docs.into()
    }
}

pub(super) struct ProseStyles {
    pub(super) headline: Rc<Style>,
    pub(super) body: Rc<Style>,
    pub(super) evidence: Rc<Style>,
    pub(super) against: Rc<Style>,
}

impl ProseStyles {
    pub(super) fn page(
        call: &PersonCall,
        rendered: &RenderedCall,
        through: Through,
        window: &mut Window,
        cx: &App,
    ) -> Self {
        Self::build(
            call,
            rendered,
            through,
            None,
            (19., 1.3, 8.),
            (13.5, 1.6, 10.),
            match rendered.against_in_pick {
                true => (theme::TEXT_XS, 17. / theme::TEXT_XS, 6.),
                false => (12.5, 1.5, 8.),
            },
            window,
            cx,
        )
    }

    pub(super) fn popover(
        call: &PersonCall,
        rendered: &RenderedCall,
        through: Through,
        dismiss: crate::ui::list_picker::Dismiss,
        window: &mut Window,
        cx: &App,
    ) -> Self {
        Self::build(
            call,
            rendered,
            through,
            Some(dismiss),
            (15., 1.35, 6.),
            (12.5, 1.5, 8.),
            match rendered.against_in_pick {
                true => (11.5, 1.4, 6.),
                false => (12.5, 1.5, 8.),
            },
            window,
            cx,
        )
    }

    fn work(
        call: &PersonCall,
        rendered: &RenderedCall,
        through: Through,
        window: &mut Window,
        cx: &App,
    ) -> Self {
        Self::build(
            call,
            rendered,
            through,
            None,
            (theme::TEXT_LG, 1.4, 6.),
            (theme::TEXT_SM, 1.5, 8.),
            (theme::TEXT_SM, 1.5, 8.),
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        call: &PersonCall,
        rendered: &RenderedCall,
        through: Through,
        dismiss: Option<crate::ui::list_picker::Dismiss>,
        (headline_size, headline_lh, headline_gap): (f32, f32, f32),
        (body_size, body_lh, body_gap): (f32, f32, f32),
        (against_size, against_lh, against_gap): (f32, f32, f32),
        window: &mut Window,
        cx: &App,
    ) -> Self {
        let t = Tokens::get(cx);
        let bench = through.bench.clone();
        let (place, on_work) = (through.target.place().clone(), through.on_work);
        let held = call.clone();
        let on_link: OnLink = Rc::new(move |href: &str, window: &mut Window, cx: &mut App| {
            // A link inside an option opens without also choosing it.
            cx.stop_propagation();
            if let Some(dismiss) = &dismiss {
                dismiss(window, cx);
            }
            open_from(on_work, &bench, cx, |cx| {
                let desk = (bench.read_with(cx, |bench, _| bench.desk_showing(&place, &held)))
                    .unwrap_or_else(|_| held.desk().to_owned());
                crate::chat::link::open(href, &desk, &bench, window, cx);
            });
        });
        let link_icon: LinkIcon = Rc::new(|href: &str, size, cx: &mut App| {
            let mark = crate::chat::link::service_mark(href)?;
            Some(ui::picture(
                mark,
                f32::from(size),
                Tokens::get(cx).text_primary,
            ))
        });
        let body = Style {
            line_height: body_lh,
            gap: px(body_gap),
            ink: t.text_secondary,
            strong_ink: Some(t.text_primary),
            on_link: Some(on_link.clone()),
            link_icon: Some(link_icon.clone()),
            ..crate::reading::reading_style(body_size, cx)
        };
        let headline = Style {
            line_height: headline_lh,
            gap: px(headline_gap),
            ink: t.text_primary,
            strong_ink: None,
            on_link: Some(on_link.clone()),
            link_icon: Some(link_icon.clone()),
            ..crate::reading::reading_style(headline_size, cx)
        };
        let evidence = Style {
            ink: t.text_tertiary,
            strong_ink: Some(t.text_secondary),
            ..body.clone()
        };
        let in_pick = rendered.against_in_pick;
        let (against_ink, against_strong) = match in_pick {
            true => (t.text_tertiary, t.text_secondary),
            false => (t.text_secondary, t.text_primary),
        };
        let label = HighlightStyle {
            color: Some(t.text_secondary),
            font_weight: Some(FontWeight::MEDIUM),
            ..HighlightStyle::default()
        };
        let against = Style {
            line_height: against_lh,
            gap: px(against_gap),
            ink: against_ink,
            strong_ink: Some(against_strong),
            tints: in_pick.then(|| -> Tints {
                Rc::new(move |text: &str| {
                    let words = t!("Against it:");
                    match text.starts_with(words) {
                        true => vec![(0..words.len(), label)],
                        false => Vec::new(),
                    }
                })
            }),
            on_link: Some(on_link),
            link_icon: Some(link_icon),
            ..crate::reading::reading_style(against_size, cx)
        };
        let context = context_words(call);
        let mut texts: Vec<&str> = vec![call.question.as_str()];
        if let Some(title) = call.title.as_deref() {
            texts.push(title);
        }
        if let Some(context) = context.as_deref() {
            texts.push(context);
        }
        if let Some(against) = call.against.as_deref() {
            texts.push(against);
        }
        for item in &call.evidence {
            if item.picture.is_none() {
                texts.push(item.what.as_str());
            }
        }
        let writer = call.desk();
        let with_chips = |style: Style, window: &mut Window| {
            crate::chat::with_agent_chips(
                Rc::new(style),
                &texts,
                &[],
                writer,
                through.bench,
                window,
                cx,
            )
        };
        Self {
            headline: with_chips(headline, window),
            body: with_chips(body, window),
            evidence: with_chips(evidence, window),
            against: with_chips(against, window),
        }
    }
}

pub(super) struct Prose<'a> {
    pub(super) pen: Pen,
    pub(super) rendered: &'a RenderedCall,
    pub(super) styles: ProseStyles,
    pub(super) select: DocSelect,
    pub(super) focus: FocusHandle,
    pub(super) docs: Rc<[Rc<Markdown>]>,
    /// False where the headline would only repeat a title already drawn above.
    headed: bool,
}

impl<'a> Prose<'a> {
    pub(super) fn new(
        rendered: &'a RenderedCall,
        styles: ProseStyles,
        select: DocSelect,
        focus: FocusHandle,
    ) -> Self {
        let docs = rendered.docs();
        let doc_refs: Vec<&Markdown> = docs.iter().map(Rc::as_ref).collect();
        let pen = select.pen_many(styles.body.clone(), &doc_refs, None);
        Self {
            pen,
            rendered,
            styles,
            select,
            focus,
            docs,
            headed: true,
        }
    }

    pub(super) fn selectable(&self, area: gpui_kit::Div) -> gpui_kit::Div {
        let (focus, pressed, docs) = (self.focus.clone(), self.select.clone(), self.docs.clone());
        area.on_mouse_down(MouseButton::Left, move |event, window, cx| {
            focus.focus(window, cx);
            let refs: Vec<&Markdown> = docs.iter().map(Rc::as_ref).collect();
            pressed.press_many(event, &refs);
            window.refresh();
        })
    }

    pub(super) fn question(
        &self,
        prefix: &str,
        call_id: &str,
        body_gap: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui_kit::Div {
        let headline = (self.headed).then(|| self.headline_only(prefix, call_id, window, cx));
        let body = (self.body(prefix, call_id, window, cx))
            .map(|body| body.mt(body_gap * f32::from(u8::from(self.headed))));
        self.selectable(div().flex().flex_col().children(headline).children(body))
    }

    pub(super) fn headline_only(
        &self,
        prefix: &str,
        call_id: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui_kit::Div {
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .child(self.pen.markdown_with(
                &self.styles.headline,
                SharedString::from(format!("{prefix}-question-{call_id}")),
                &self.rendered.headline,
                window,
                cx,
            ))
    }

    pub(super) fn body(
        &self,
        prefix: &str,
        call_id: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<gpui_kit::Div> {
        let body = self.rendered.body.as_ref()?;
        let drawn = self.pen.markdown(
            SharedString::from(format!("{prefix}-body-{call_id}")),
            body,
            window,
            cx,
        );
        Some(block(drawn))
    }

    /// The point against as a row of its own, unless the pick holds it.
    pub(super) fn against_row(
        &self,
        id: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<gpui_kit::Div> {
        let t = Tokens::get(cx);
        let against =
            (self.rendered.against.as_ref()).filter(|_| !self.rendered.against_in_pick)?;
        Some(
            self.selectable(
                div()
                    .flex()
                    .items_start()
                    .gap(SPACE_1)
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme::ui_text(12.5))
                            .line_height(relative(1.5))
                            .text_color(t.text_tertiary)
                            .child(t!("Against it:")),
                    )
                    .child(div().flex_1().min_w_0().child(self.pen.markdown_with(
                        &self.styles.against,
                        id,
                        against,
                        window,
                        cx,
                    ))),
            ),
        )
    }

    /// The point against for the option that is the pick, when that option is drawn.
    pub(super) fn against_in_pick(
        &self,
        id: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InPick> {
        let against = (self.rendered.against.as_ref()).filter(|_| self.rendered.against_in_pick)?;
        let style = &self.styles.against;
        let drawn = self.pen.markdown_with(style, id, against, window, cx);
        Some(InPick {
            line: self.selectable(block(drawn)),
            select: self.select.clone(),
        })
    }

    pub(super) fn copy_action(&self) -> impl Fn(&Copy, &mut Window, &mut App) + 'static {
        let (copied, copying) = (self.select.clone(), self.docs.clone());
        move |_: &Copy, window, cx| {
            if !gpui_kit::base::TextSelection::selected_text(window, cx).is_empty() {
                cx.propagate();
                return;
            }
            let refs: Vec<&Markdown> = copying.iter().map(Rc::as_ref).collect();
            if let Some(text) = copied.selected_text_many(&refs) {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            } else {
                cx.propagate();
            }
        }
    }

    pub(super) fn drag_overlay(&self, scroll: ScrollHandle) -> gpui_kit::Canvas<()> {
        let followed = self.select.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| followed.follow(bounds, &scroll, window),
        )
        .absolute()
        .inset_0()
    }
}

/// The point against as an option holds it.
pub(super) struct InPick {
    pub(super) line: gpui_kit::Div,
    pub(super) select: DocSelect,
}

/// Whether `click` ended a press that selected words of the point against in `select`.
pub(super) fn dragged_over(select: Option<&DocSelect>, click: &ClickEvent) -> bool {
    match (select, click) {
        (Some(select), ClickEvent::Mouse(mouse)) => select.selected_from(mouse.down.position),
        _ => false,
    }
}

/// `text` led by its label, on the same line unless it opens with a list or another block.
fn labelled_against(text: &str) -> Rc<Markdown> {
    let read = crate::reading::render(text);
    let runs_on =
        (read.blocks().first()).is_some_and(|block| matches!(block.kind, Kind::Paragraph));
    let label = t!("Against it:");
    let labelled = match runs_on {
        true => format!("{label} {}", text.trim_start()),
        false => format!("{label}\n\n{text}"),
    };
    Rc::new(crate::reading::render(&labelled))
}

/// An ask's own words as a Work shows them, kept between frames so they stay selected.
pub(crate) struct AskProse {
    rendered: Option<Rc<RenderedCall>>,
    select: DocSelect,
    focus: FocusHandle,
}

impl AskProse {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            rendered: None,
            select: DocSelect::default(),
            focus: cx.focus_handle(),
        }
    }

    /// Gives the ask the keys, so its choices answer to them.
    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    /// Whether the ask has the keys, or a row or button pressed in it does. A menu open over it
    /// keeps its own.
    pub(crate) fn has_keys(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
            && (window.context_stack().last()).is_some_and(|own| own.contains("CallsProse"))
    }

    /// Call `id` down the page that holds it, with what follows a drag across its words.
    pub(crate) fn draw(
        &mut self,
        id: &str,
        put: Put,
        bench: &gpui_kit::WeakEntity<crate::workbench::Workbench>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<(gpui_kit::Div, gpui_kit::Canvas<()>)> {
        let (call, target, cards) = {
            let bench = bench.upgrade()?;
            let bench = bench.read(cx);
            let (_, call) = bench.call_at(id)?;
            (call.clone(), bench.target(), bench.calls.clone())
        };
        let through = Through {
            target: &target,
            cards: &cards,
            bench,
            on_work: true,
        };
        let options = super::card::drawn_options(&call);
        let (rendered, changed) = RenderedCall::sync(&mut self.rendered, &call, options);
        if changed {
            self.select.clear();
        }
        let headed =
            rendered.body.is_none() || plain_line(&rendered.headline_src) != put.title.trim();
        let mut styles = ProseStyles::work(&call, &rendered, through, window, cx);
        if !headed {
            Rc::make_mut(&mut styles.body).ink = Tokens::get(cx).text_primary;
        }
        let prose = Prose {
            headed,
            ..Prose::new(&rendered, styles, self.select.clone(), self.focus.clone())
        };
        let ask = super::in_work::ask(&call, through, &prose, put.room, window, cx);
        let keyed = div()
            .key_context(POPOVER_CONTEXT)
            .track_focus(&self.focus)
            .on_action(prose.copy_action());
        Some((keyed.child(ask), prose.drag_overlay(put.scroll)))
    }
}

/// Where a page puts an ask: under `title`, `room` wide, inside `scroll`.
pub(crate) struct Put<'a> {
    pub title: &'a str,
    pub room: f32,
    pub scroll: ScrollHandle,
}

pub(super) fn block(drawn: AnyElement) -> gpui_kit::Div {
    div().min_w_0().child(drawn)
}

fn trim_blank_lines(text: &str) -> &str {
    let mut start = 0;
    let mut rest = text;
    while let Some(newline) = rest.find('\n') {
        let line = rest.get(..newline).unwrap_or_default();
        if !line.trim().is_empty() {
            break;
        }
        start += newline + 1;
        rest = rest.get(newline + 1..).unwrap_or_default();
    }
    text.get(start..).unwrap_or_default().trim_end()
}

fn strip_heading_prefix(line: &str) -> &str {
    let hashes = line.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&hashes) {
        return line;
    }
    match line.get(hashes..) {
        Some("") => "",
        Some(rest) if rest.starts_with([' ', '\t']) => rest.trim_start(),
        _ => line,
    }
}

/// The headline that says what `call` asks, and the markdown body under it.
pub(super) fn question_parts(call: &PersonCall) -> (String, Option<String>) {
    // A work request is headed by what is asked for; who asks is drawn beside it.
    let title = (call.title.as_deref().map(str::trim)).filter(|title| !title.is_empty());
    if let (Some(_), Some(title)) = (&call.work, title) {
        return (title.to_owned(), None);
    }
    let mut offset = 0;
    while let Some(rest) = call.question.get(offset..) {
        let (line, next) = match rest.find('\n') {
            Some(end) => (rest.get(..end).unwrap_or_default(), offset + end + 1),
            None => (rest, call.question.len()),
        };
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            let headline = strip_heading_prefix(trimmed);
            let rest = trim_blank_lines(call.question.get(next..).unwrap_or_default());
            return split_long_headline(call, headline, rest);
        }
        if next == offset {
            break;
        }
        offset = next;
    }
    (String::new(), None)
}

const HEADLINE_MAX_CHARS: usize = 120;

/// Keeps the headline to one short sentence: a long or many-sentence first line gives way to the
/// call's title, else to its first sentence, and the rest moves into the body.
fn split_long_headline(call: &PersonCall, headline: &str, rest: &str) -> (String, Option<String>) {
    let join = |first: &str, rest: &str| {
        let body = match (first.is_empty(), rest.is_empty()) {
            (true, _) => rest.to_owned(),
            (false, true) => first.to_owned(),
            (false, false) => format!("{first}\n\n{rest}"),
        };
        (!body.is_empty()).then_some(body)
    };
    let sentence_end = sikemux_markdown::first_sentence_end(headline);
    let long = headline.chars().count() > HEADLINE_MAX_CHARS || sentence_end.is_some();
    if !long {
        return (headline.to_owned(), join("", rest));
    }
    let title = (call.title.as_deref().map(str::trim)).filter(|title| !title.is_empty());
    if let Some(title) = title {
        return (title.to_owned(), join(headline, rest));
    }
    match sentence_end {
        Some(end) => {
            let (first, more) = headline.split_at(end);
            (first.trim_end().to_owned(), join(more.trim(), rest))
        }
        None => (headline.to_owned(), join("", rest)),
    }
}

/// The first line of `text` with markdown syntax stripped, for single-line ask previews.
pub(crate) fn plain_line(text: &str) -> String {
    let words = sikemux_markdown::words(text);
    (words.lines().map(str::trim))
        .chain(text.lines().map(str::trim))
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .unwrap_or_default()
        .to_owned()
}

/// One-line plain preview of `call`'s question, stripping markdown when the core's headline is
/// absent. A request about an org's projects goes by its title, as its sender stands beside it.
pub(crate) fn plain_headline(call: &PersonCall) -> String {
    let titled = call.org_project_request.as_ref().and(call.title.as_ref());
    if let Some(title) = titled {
        return title.clone();
    }
    if !call.headline.trim().is_empty() {
        return call.headline.clone();
    }
    plain_line(&call.question)
}

/// When `call` was asked: for a request from the org's server, when its sender sent it.
pub(crate) fn asked_at(call: &PersonCall) -> u64 {
    let sent = (call.org_project_request.as_ref())
        .and_then(|request| ui::time::written_ms(request.created_at.as_deref()?));
    sent.unwrap_or(call.raised_at)
}

/// How long ago `call` was asked, for a tight column.
pub(crate) fn age(call: &PersonCall) -> String {
    ui::time::age(asked_at(call))
}

/// One-line plain name of `call`: its title when set, else its stripped headline.
pub(crate) fn plain_name(call: &PersonCall) -> String {
    call.title
        .as_deref()
        .map(plain_line)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| plain_headline(call))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call_with(question: &str, headline: &str, title: Option<&str>) -> PersonCall {
        serde_json::from_value(serde_json::json!({
            "id": "ask-1",
            "project": "/sikemux",
            "kind": "taste",
            "title": title,
            "asker": { "agentId": "chief", "name": "Chief", "cli": "claude" },
            "question": question,
            "headline": headline,
            "options": [],
            "canHandBack": false,
            "state": "open",
            "raisedAt": 1,
        }))
        .unwrap()
    }

    #[test]
    fn splits_and_caches_markdown_question_for_popover_and_page() {
        let question = "Sign up for [GeekNews](https://news.hada.io) and [TabNews](https://www.tabnews.com.br) so `@Masaki` can publish both held launch drafts?\n\n**Pick:** Sign up as `sikemux` with `contact@nodelike.com`.\n\n**Against:** Takes ~2 minutes.";
        let call = call_with(question, "", None);

        let (headline, body) = question_parts(&call);
        assert_eq!(
            headline,
            "Sign up for [GeekNews](https://news.hada.io) and [TabNews](https://www.tabnews.com.br) so `@Masaki` can publish both held launch drafts?"
        );
        assert_eq!(
            body.as_deref(),
            Some(
                "**Pick:** Sign up as `sikemux` with `contact@nodelike.com`.\n\n**Against:** Takes ~2 minutes."
            )
        );

        let mut cache = None;
        let (first, changed) = RenderedCall::sync(&mut cache, &call, &[]);
        assert!(changed);
        assert!(first.body.is_some());
        let (second, changed) = RenderedCall::sync(&mut cache, &call, &[]);
        assert!(!changed);
        assert!(Rc::ptr_eq(&first, &second));
    }

    #[test]
    fn plain_preview_strips_markdown_links_code_and_bold() {
        let question = "Sign up for [GeekNews](https://news.hada.io) and [TabNews](https://www.tabnews.com.br) so `@Masaki` can publish?\n\n**Pick:** Sign up as `sikemux`.";
        let call = call_with(question, "", None);
        assert_eq!(
            plain_headline(&call),
            "Sign up for GeekNews and TabNews so @Masaki can publish?"
        );
        assert_eq!(
            plain_name(&call),
            "Sign up for GeekNews and TabNews so @Masaki can publish?"
        );

        let titled = call_with("**Pick:** Use `redis`", "", Some("**Cache** `store`"));
        assert_eq!(plain_name(&titled), "Cache store");
    }

    const ACCESSIBILITY_ASK: &str = "Apple blocks web PLA acceptance (/enroll/ forces Developer.app). Developer.app is already open and signed in as Kishore Gunalan, but Sikemux needs macOS Accessibility to click through it. Pick: grant Accessibility (toggle off/on if already listed) so @Suguha accepts the PLA up to the $99 button. Strongest point against: granting Accessibility lets Sikemux drive macOS app UIs.";

    #[test]
    fn long_single_paragraph_ask_takes_its_title_as_headline() {
        let call = call_with(ACCESSIBILITY_ASK, "", Some("Accessibility for Developer"));
        let (headline, body) = question_parts(&call);
        assert_eq!(headline, "Accessibility for Developer");
        assert_eq!(body.as_deref(), Some(ACCESSIBILITY_ASK));
    }

    #[test]
    fn long_single_paragraph_ask_without_title_splits_after_first_sentence() {
        let call = call_with(&format!("{ACCESSIBILITY_ASK}\n\nMore below."), "", None);
        let (headline, body) = question_parts(&call);
        assert_eq!(
            headline,
            "Apple blocks web PLA acceptance (/enroll/ forces Developer.app)."
        );
        let body = body.unwrap();
        assert!(body.starts_with("Developer.app is already open"));
        assert!(body.ends_with("drive macOS app UIs.\n\nMore below."));
    }

    #[test]
    fn short_single_sentence_ask_keeps_its_line() {
        let call = call_with("Ship `v0.3.1` to stable now?", "", Some("Stable release"));
        assert_eq!(
            question_parts(&call),
            ("Ship `v0.3.1` to stable now?".to_owned(), None)
        );
    }
}
