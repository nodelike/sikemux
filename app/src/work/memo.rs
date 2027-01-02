//! One Work read top to bottom in one column: where it stands and who has it, what it needs
//! now, what it made, and one Activity line of everything that happened, then the composer
//! writing about it. No tabs; a block with nothing to say takes no room.

use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, Canvas, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
};

use super::list::{button, key_id};
use sikemux_view::calls::CallPage;
use sikemux_view::now::AskSaid;
use sikemux_view::work::{RunOutcome, WorkRun};

use super::model::{Event, Holder, Lifecycle, Output, OutputFrom, With, WorkItem, WorkState};
use super::parts::{self, Faces};
use super::{Page, Source, EVENTS, FILES};
use crate::chat::page::tab_frame;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, SPACE_4};
use crate::ui::{self, Clicks};

const COLUMN: f32 = 720.;
const SIDE_WIDE: f32 = 40.;
const SIDE_NARROW: f32 = 16.;
/// How far above the message box the page starts to fade.
const FOOT_FADE: f32 = 36.;
/// A note longer than this reads in a quote card under its line.
const QUOTE: usize = 120;
/// Lines of a request shown before the rest folds away.
const REQUEST_LINES: usize = 3;
/// A wide guess at a letter's width, so a request that may be cut always offers the rest.
const LETTER: f32 = 7.;

pub(super) fn memo(
    page: &mut Page,
    item: &WorkItem,
    window: &mut Window,
    cx: &mut Context<Page>,
) -> AnyElement {
    let this = cx.entity().downgrade();
    let faces = page.faces(cx);
    let narrow = page.is_narrow();
    let side = match narrow {
        true => SIDE_NARROW,
        false => SIDE_WIDE,
    };
    let composer = writing(page, item, window, cx);
    let runs = page.runs_of(item, cx);
    let watch = watch_band(item, narrow, side, &this, cx);
    let surface = Tokens::get(cx).surface;
    let activity = item.activity();
    // Each block is its own child of the scroll, so a jump can land on Activity.
    let said = page.request_of(item, cx);
    let (ask, drag) = ask(page, item, side, window, cx).unzip();
    let mut blocks: Vec<AnyElement> =
        vec![head(item, &activity, &faces, &this, cx).into_any_element()];
    blocks.extend(
        ask.or_else(|| stage(page, item, said.as_deref(), &this, cx))
            .map(IntoElement::into_any_element),
    );
    blocks.extend(also(page, item, &this, cx).map(IntoElement::into_any_element));
    blocks.extend(
        said.and_then(|said| request(page, item, &said, side, &this, cx))
            .map(IntoElement::into_any_element),
    );
    blocks.extend(wakes(page, item, &this, cx).map(IntoElement::into_any_element));
    blocks.extend(ledger(item, &runs, &this, cx).map(IntoElement::into_any_element));
    blocks.extend(files(page, item, &this, cx).map(IntoElement::into_any_element));
    let activity_at = blocks.len();
    blocks.extend(timeline(page, &activity, &faces, &this, cx).map(IntoElement::into_any_element));
    page.activity_at = activity_at;
    let scroll = div()
        .id(SharedString::from(format!("work-memo-{}", page.agent)))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&page.memo_scroll)
        .pt(px(20.))
        .pb(px(match composer.is_some() {
            true => 28. + FOOT_FADE,
            false => 28.,
        }))
        .px(px(side))
        .children(blocks.into_iter().enumerate().map(|(at, block)| {
            div()
                .w_full()
                .max_w(px(COLUMN))
                .mx_auto()
                .when(at > 0, |it| it.pt(px(20.)))
                .child(block)
        }));
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .bg(surface)
        .child(super::width_probe(page, cx))
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(scroll)
                .when(composer.is_some() && watch.is_none(), |it| {
                    it.child(foot_fade(cx))
                })
                .children(drag),
        )
        .children(watch)
        .children(composer.map(|(owner, view)| {
            let composer = view.into_element().isolated().into_any_element();
            let words = t!("Drop files to send with your message");
            let stack = div()
                .relative()
                .w_full()
                .max_w(px(COLUMN) + SPACE_4 * 2.)
                .mx_auto()
                .child(composer);
            div()
                .flex_none()
                .px((px(side) - SPACE_4).max(px(0.)))
                .child(crate::calls::takes_files(
                    stack,
                    &owner,
                    words,
                    &page.bench,
                    cx,
                ))
        }))
        .into_any_element()
}

/// Lets the words that scroll under the message box thin out before its edge.
fn foot_fade(cx: &App) -> Div {
    let surface = Tokens::get(cx).surface;
    let fade = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(FOOT_FADE));
    match crate::see_through::clear(cx) {
        true => fade,
        false => fade.bg(gpui_kit::linear_gradient(
            0.,
            gpui_kit::linear_color_stop(surface, 0.),
            gpui_kit::linear_color_stop(surface.opacity(0.), 1.),
        )),
    }
}

/// State, title, then one row that stays the same width however many hands it passed through:
/// who has it and for how long, everyone else who touched it, and how many hand-offs.
fn head(
    item: &WorkItem,
    activity: &[Event],
    faces: &Faces,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx);
    let with = item.with();
    let besides = match &with {
        Some((With::Holder(holder), _)) => Some(holder),
        // An agent's face here would read as somebody having it; Activity names who began it.
        Some((With::Nobody, _)) => Some(&Holder::Agents),
        Some(_) => None,
        None => item.finisher().map(|(who, _)| who),
    };
    let others = item.participants(besides);
    let handoffs = item.handoffs();
    let place: Vec<&str> = [item.group.as_deref(), item.stage.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let holder = div().flex().items_center().gap(SPACE_1H).min_w_0();
    let quiet = |words: String| {
        div()
            .text_color(t.text_tertiary)
            .font_features(theme::tabular())
            .child(words)
    };
    let holder = match (&with, item.finisher()) {
        (Some((with, since)), _) => holder
            .child(quiet(t!("With").to_owned()))
            .child(match with {
                With::Holder(who) => parts::named_face(who, item.with_agent(), 20., faces, cx),
                _ => parts::with_face(with, 20., &faces.me, cx),
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_primary)
                    .child(match with {
                        With::Holder(who) => parts::named_words(who, item.with_agent()),
                        _ => parts::with_words(with),
                    }),
            )
            .when(matches!(with, With::Outside { .. }), |it| {
                it.child(parts::external_tag())
            })
            .child(quiet(format!("· {}", ui::time::ago(*since)))),
        (None, Some((who, agent))) => holder
            .child(quiet(t!("Done by").to_owned()))
            .child(parts::named_face(who, agent, 20., faces, cx))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_secondary)
                    .child(parts::named_words(who, agent)),
            )
            .child(quiet(format!("· {}", ui::time::ago(item.since)))),
        (None, None) => holder.child(quiet(ui::time::ago(item.since))),
    };
    let divider = || div().w(px(1.)).h(px(14.)).bg(t.line);
    let pile = parts::facepile(&others, 20., &faces.me, cx);
    let jump = (handoffs > 0 && !activity.is_empty()).then(|| {
        let this = this.clone();
        let words = match handoffs {
            1 => t!("1 handoff").to_owned(),
            count => t!("{count} handoffs", count = count),
        };
        div()
            .id("work-handoffs")
            .role(Role::Button)
            .aria_label(SharedString::from(words.clone()))
            .test_support()
            .cursor_pointer()
            .text_color(t.text_secondary)
            .hover(|it| it.text_color(t.text_primary))
            .child(words)
            .clicks(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| page.show_handoffs(cx));
            })
    });
    div()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(parts::state_pill(item, cx))
                .children(parts::standing_tag(item))
                .children(parts::trust_badge(item.production))
                .when(!place.is_empty(), |it| {
                    it.child(
                        div()
                            .text_size(theme::ui_text(theme::TEXT_XS_H))
                            .text_color(t.text_tertiary)
                            .child(place.join(" · ")),
                    )
                }),
        )
        .child(
            div()
                .text_size(theme::ui_text(theme::TEXT_XL))
                .line_height(theme::ui_text(26.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_primary)
                .child(item.title.clone()),
        )
        .child(
            div()
                .min_h(px(24.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(SPACE_3)
                .gap_y(SPACE_1)
                .whitespace_nowrap()
                .text_size(theme::ui_text(theme::TEXT_SM))
                .child(holder)
                .when_some(pile, |it, pile| it.child(divider()).child(pile))
                .when_some(jump, |it, jump| it.child(divider()).child(jump)),
        )
}

/// How Work with no ask to answer stands, and the button that moves it. Work nobody has says so
/// in the head, and there is nothing to do or open.
fn stage(
    page: &Page,
    item: &WorkItem,
    said: Option<&[AskSaid]>,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Option<Div> {
    match item.state {
        WorkState::WithOthers if item.unowned() => None,
        _ => Some(strip(page, item, said, this, cx)),
    }
}

/// `text` on one line.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What was asked for, in the asker's own words, then whatever was said under it since. None
/// when it only repeats the title.
fn request(
    page: &Page,
    item: &WorkItem,
    said: &[AskSaid],
    side: f32,
    this: &WeakEntity<Page>,
    cx: &mut App,
) -> Option<Div> {
    let t = Tokens::get(cx).clone();
    let (text, images, later) = match said.split_first() {
        Some((first, later)) => (first.text.trim().to_owned(), &first.images[..], later),
        None => (item.request.clone()?, &[][..], &[][..]),
    };
    if images.is_empty() && later.is_empty() && one_line(&text) == one_line(&item.title) {
        return None;
    }
    let from = match (&item.requester, &item.requester_agent) {
        _ if said.is_empty() => None,
        (Holder::You, _) => Some(t!("from you").to_owned()),
        (who, agent) => Some(t!(
            "from {name}",
            name = parts::named_words(who, agent.as_deref())
        )),
    };
    let room = (page.pane_width.get() - side * 2.).clamp(200., COLUMN) - 28.;
    let letters = (room / LETTER).max(1.) as usize;
    let lines: usize = (text.lines())
        .map(|line| line.chars().count().div_ceil(letters).max(1))
        .sum();
    let long = lines > REQUEST_LINES;
    let open = page.request_open;
    let pictures = |at: usize, images: &[String], cx: &mut App| {
        let thumbs: Vec<Div> = (images.iter().enumerate())
            .map(|(nth, path)| {
                crate::picture::thumb(
                    SharedString::from(format!("work-request-{at}-{nth}")),
                    crate::picture::Picture::File(path.into()),
                    px(120.),
                    px(80.),
                    page.bench.clone(),
                    t.text_tertiary,
                    None,
                    cx,
                )
            })
            .collect();
        (!thumbs.is_empty()).then(|| div().flex().flex_wrap().gap(SPACE_1H).children(thumbs))
    };
    let mut card = div()
        .mt(SPACE_2)
        .px(px(13.))
        .py(px(11.))
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .rounded(theme::radius_3())
        .border_1()
        .border_color(t.line)
        .bg(t.surface_sunken)
        .text_size(theme::ui_text(theme::TEXT_SM))
        .line_height(theme::ui_text(20.))
        .text_color(t.text_primary)
        .when(!text.is_empty(), |it| {
            it.child(match long && !open {
                true => (div().line_clamp(REQUEST_LINES).text_ellipsis()).child(one_line(&text)),
                false => div().child(text),
            })
        })
        .children(pictures(0, images, cx));
    if open {
        for (at, said) in later.iter().enumerate() {
            let kind = match said.call {
                Some(_) => t!("Answered"),
                None => t!("Follow-up"),
            };
            card = card.child(
                div()
                    .pt(SPACE_2)
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .border_t_1()
                    .border_color(t.line_soft)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_color(t.text_tertiary)
                            .child(kind)
                            .child(parts::stamp(ui::time::ago(said.at), cx)),
                    )
                    .children((said.call.as_ref()).map(|call| {
                        (div().text_color(t.text_tertiary)).child(call.question.clone())
                    }))
                    .when(!said.text.trim().is_empty(), |it| {
                        it.child(div().child(said.text.trim().to_owned()))
                    })
                    .children(pictures(at + 1, &said.images, cx)),
            );
        }
    }
    let more = (long || !later.is_empty()).then(|| {
        let this = this.clone();
        let words = match open {
            true => t!("Show less"),
            false => t!("Show all"),
        };
        div().flex().child(
            div()
                .id("work-request-all")
                .role(Role::Button)
                .aria_label(SharedString::from(words))
                .test_support()
                .cursor_pointer()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.accent)
                .hover(|it| it.text_color(t.text_primary))
                .child(words)
                .clicks(move |_, _, cx| {
                    let _ = this.update(cx, |page, cx| {
                        page.request_open = !page.request_open;
                        cx.notify();
                    });
                }),
        )
    });
    Some(
        div()
            .child(
                parts::section_head(t!("Request"), None, cx)
                    .children(from.map(|from| div().text_color(t.text_tertiary).child(from))),
            )
            .child(card.children(more)),
    )
}

/// The ask the Work shows, straight on its page, and the layer that follows a drag across its
/// words. The composer under the page settles it.
fn ask(
    page: &mut Page,
    item: &WorkItem,
    side: f32,
    window: &mut Window,
    cx: &mut App,
) -> Option<(Div, Canvas<()>)> {
    let id = page.shown_ask(item)?.to_owned();
    let put = crate::calls::Put {
        title: &item.title,
        room: (page.pane_width.get() - side * 2.).clamp(0., COLUMN),
        scroll: page.memo_scroll.clone(),
    };
    (page.ask).draw(&id, put, &page.bench, window, cx)
}

/// The other asks open on `item`, each of which the page can show in place of the one it does.
fn also(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> Option<Div> {
    let bench = page.bench.upgrade()?;
    // With no ask shown, the Work's own line tells and opens the one it waits on.
    let told = page.shown_ask(item).or(item.call.as_deref());
    let calls: Vec<_> = (item.asks.iter())
        .filter(|id| Some(id.as_str()) != told)
        .filter_map(|id| Some((id, bench.read(cx).call_at(id)?.1)))
        .collect();
    let count = calls.len();
    let rows: Vec<AnyElement> = (calls.into_iter().enumerate())
        .map(|(at, (id, call))| {
            let (this, id) = (this.clone(), id.clone());
            let show = move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |page, cx| page.show_ask(&id, window, cx));
            };
            let ends = (at == 0, at + 1 == count);
            crate::calls::also_row(call, ends, &page.bench, show, cx)
        })
        .collect();
    let t = Tokens::get(cx);
    (!rows.is_empty()).then(|| {
        let rows = rows.into_iter().enumerate().map(|(at, row)| {
            div()
                .when(at > 0, |it| it.border_t_1().border_color(t.line))
                .child(row)
        });
        div()
            .child(parts::section_head(
                t!("Also on this work"),
                Some(count),
                cx,
            ))
            .child(
                div()
                    .mt(SPACE_1H)
                    .rounded(theme::radius_3())
                    .border_1()
                    .border_color(t.border)
                    .bg(t.surface_card)
                    .overflow_hidden()
                    .children(rows),
            )
    })
}

fn source_button(
    page: &Page,
    item: &WorkItem,
    id: &str,
    this: &WeakEntity<Page>,
) -> Option<ui::Button> {
    let source = page.source_of(item)?;
    let (words, icon) = match &source {
        Source::Ask(_) => (t!("Open ask"), Icon::Bell),
        Source::Chat(_) => (t!("Open chat"), Icon::Message),
        Source::Link(_) => (t!("Open link"), Icon::ExternalLink),
    };
    let this = this.clone();
    Some(
        button(&format!("{id}-source"), words, ui::Variant::Ghost)
            .icon(icon)
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| page.open_source(&source, cx));
            }),
    )
}

/// A one-line card for Work that needs nothing from the person now: its mark, the core's line,
/// and the one button it may carry.
fn strip(
    page: &Page,
    item: &WorkItem,
    said: Option<&[AskSaid]>,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx);
    let id = key_id(&item.key);
    let line = Some(item.line.clone()).filter(|line| !line.trim().is_empty());
    let live = page.is_live(item, cx);
    // The core's line for Work on the move is its request cut short, which sits right below.
    let asked = (said.and_then(|said| said.first())).map(|first| one_line(&first.text));
    let repeats = |line: &str| {
        let line = one_line(line.trim_end_matches('…'));
        (asked.iter().chain([&item.title])).any(|told| told.starts_with(&line))
    };
    let check = || (item.can_check).then(|| check_button(page, item, this).into_any_element());
    let (mark, words, note): (AnyElement, String, Option<AnyElement>) = match item.state {
        WorkState::NeedsYou => (
            ui::icon(Icon::Clock, 14.)
                .text_color(t.text_tertiary)
                .into_any_element(),
            match item.snoozed_until {
                Some(until) => t!("Snoozed until {time}", time = ui::time::clock(until)),
                None => (line.clone()).unwrap_or_else(|| t!("Waiting on you").to_owned()),
            },
            (item.call.clone().filter(|_| item.snoozed_until.is_some())).map(|call| {
                let this = this.clone();
                button(&format!("{id}-wake"), t!("Wake now"), ui::Variant::Outline)
                    .icon(Icon::Bell)
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |page, cx| page.wake(&call, cx));
                    })
                    .into_any_element()
            }),
        ),
        WorkState::Running => (
            match live {
                true => crate::ui::sign_in::spinner("work-live", cx),
                false => parts::state_mark(item.state, 14., cx),
            },
            (line.clone())
                .filter(|line| !repeats(line))
                .unwrap_or_else(|| t!("In progress").to_owned()),
            live.then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .text_size(theme::ui_text(theme::TEXT_XS_H))
                    .text_color(t.accent)
                    .child(div().size(px(6.)).rounded_full().bg(t.accent))
                    .child(t!("Live"))
                    .into_any_element()
            }),
        ),
        WorkState::WithOthers => (
            parts::state_mark(item.state, 14., cx),
            line.clone().unwrap_or_else(|| {
                t!("Nothing is needed from you until it comes back.").to_owned()
            }),
            check(),
        ),
        WorkState::BlockedExternal => (
            parts::state_mark(item.state, 14., cx),
            line.clone()
                .unwrap_or_else(|| t!("Waiting outside").to_owned()),
            check(),
        ),
        WorkState::Watching => (
            parts::state_mark(item.state, 14., cx),
            (item.standing.as_ref())
                .and_then(|standing| standing.last_run_summary.clone())
                .filter(|words| !words.trim().is_empty())
                .or(line.clone().filter(|line| line != t!("Watching")))
                .unwrap_or_else(|| t!("Watching. Nothing needs you.").to_owned()),
            None,
        ),
        WorkState::Paused => (
            parts::state_mark(item.state, 14., cx),
            t!("Paused. Its triggers are held until you resume.").to_owned(),
            None,
        ),
        WorkState::Done => (
            parts::state_mark(item.state, 14., cx),
            line.clone()
                .unwrap_or_else(|| t!("Done {when}", when = ui::time::ago(item.since))),
            (item.dropped.as_ref().zip(item.task)).map(|(_, task)| {
                let this = this.clone();
                button(&format!("{id}-undrop"), t!("Undo"), ui::Variant::Outline)
                    .icon(Icon::Undo)
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |page, cx| page.undrop(task, cx));
                    })
                    .into_any_element()
            }),
        ),
    };
    let checked = blocker_note(item, cx).or_else(|| standing_note(item, cx));
    let context = (item.context.clone())
        .filter(|context| Some(context) != line.as_ref())
        .map(|context| parts::prose(context, 8, cx));
    div()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .child(
            div()
                .min_h(px(46.))
                .px(px(14.))
                .py(SPACE_2)
                .flex()
                .items_center()
                .gap(SPACE_3)
                .rounded(theme::radius_3())
                .border_1()
                .border_color(t.border)
                .bg(t.surface_card)
                .text_size(theme::ui_text(theme::TEXT_SM))
                .child(div().flex_none().child(mark))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_color(t.text_primary)
                                .line_clamp(2)
                                .text_ellipsis()
                                .child(words),
                        )
                        .children(checked),
                )
                .children(note.map(|note| div().flex_none().child(note)))
                .children(
                    source_button(page, item, &id, this)
                        .map(|btn| div().flex_none().mr(px(-6.)).child(btn)),
                ),
        )
        .children(context)
}

/// When the core last looked outside, and when it looks next.
fn blocker_note(item: &WorkItem, cx: &App) -> Option<Div> {
    let blocker = item.blocker.as_ref()?;
    let words = match (blocker.last_checked_at, blocker.next_check_at) {
        (Some(last), _) => t!("Checked {when}", when = ui::time::ago(last)),
        (None, Some(next)) => t!("Next check {time}", time = ui::time::clock(next)),
        (None, None) => t!("Waiting {age}", age = ui::time::age(blocker.since)),
    };
    Some(ui::meta(words, cx))
}

/// When a standing Work last ran and when it runs next, or since when it has been paused.
fn standing_note(item: &WorkItem, cx: &App) -> Option<Div> {
    let standing = item.standing.as_ref()?;
    let words = match item.state {
        WorkState::Paused => t!("Paused {when}", when = ui::time::ago(standing.paused_at?)),
        WorkState::Watching => match (standing.last_run_at, next_run(item)) {
            (Some(last), Some(next)) => t!(
                "Last run {when} · next {time}",
                when = ui::time::ago(last),
                time = ui::time::clock(next)
            ),
            (Some(last), None) => t!("Last run {when}", when = ui::time::ago(last)),
            (None, Some(next)) => t!("Next run {time}", time = ui::time::clock(next)),
            (None, None) => return None,
        },
        _ => return None,
    };
    Some(ui::meta(words, cx))
}

/// The soonest any of its triggers fires.
fn next_run(item: &WorkItem) -> Option<u64> {
    let soonest = item
        .triggers
        .iter()
        .filter_map(|trigger| trigger.next_at)
        .min();
    soonest.or_else(|| {
        item.standing
            .as_ref()
            .and_then(|standing| standing.next_run_at)
    })
}

/// What wakes the Work and the rules it keeps, each one quiet line that unfolds; a Work with
/// neither takes no room at all.
fn wakes(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> Option<Div> {
    if item.triggers.is_empty() && item.rules.is_empty() {
        return None;
    }
    let t = Tokens::get(cx);
    let bar = |id: &'static str, icon: Icon, words: &'static str, count: usize, gist: String| {
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(SharedString::from(words))
            .test_support()
            .h(px(36.))
            .px(SPACE_3)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .cursor_pointer()
            .hover(|it| it.bg(t.surface_hover))
            .text_size(theme::ui_text(theme::TEXT_SM))
            .whitespace_nowrap()
            .child(ui::icon(icon, 13.).flex_none().text_color(t.text_tertiary))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_secondary)
                    .child(words),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(t.text_tertiary)
                    .font_features(theme::tabular())
                    .child(count.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_tertiary)
                    .child(gist),
            )
    };
    let chevron = |open: bool| {
        ui::icon(
            match open {
                true => Icon::ChevronDown,
                false => Icon::Chevron,
            },
            12.,
        )
        .flex_none()
        .text_color(t.text_tertiary)
    };
    let line = |at_left: AnyElement, words: String, inherited: bool, right: Option<String>| {
        div()
            .min_h(px(30.))
            .py(SPACE_1H)
            .pl(px(33.))
            .pr(SPACE_3)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .border_t_1()
            .border_color(t.line_soft)
            .text_size(theme::ui_text(theme::TEXT_SM))
            .child(at_left)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(t.text_secondary)
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(words),
            )
            .when(inherited, |it| it.child(ui::Tag::new(t!("Inherited"))))
            .children(right.map(|right| parts::stamp(right, cx)))
    };
    let mut card = div()
        .flex()
        .flex_col()
        .rounded(theme::radius_3())
        .border_1()
        .border_color(t.line)
        .overflow_hidden();
    if !item.triggers.is_empty() {
        let open = page.triggers_open;
        let gist = match open {
            true => String::new(),
            false => (item.triggers.iter())
                .map(|trigger| parts::trigger_words(&trigger.when))
                .collect::<Vec<_>>()
                .join(", "),
        };
        let next = next_run(item).filter(|_| !open && item.state != WorkState::Paused);
        let this = this.clone();
        card = card.child(
            bar(
                "work-triggers",
                Icon::Timer,
                t!("Triggers"),
                item.triggers.len(),
                gist,
            )
            .children(
                next.map(|next| parts::stamp(t!("next {time}", time = ui::time::clock(next)), cx)),
            )
            .when(item.state == WorkState::Paused, |it| {
                it.child(parts::stamp(t!("held"), cx))
            })
            .child(chevron(open))
            .clicks(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.triggers_open = !page.triggers_open;
                    cx.notify();
                });
            }),
        );
        if open {
            card = card.children(item.triggers.iter().map(|trigger| {
                let words = match trigger.title.trim() {
                    "" => parts::trigger_words(&trigger.when),
                    title => format!("{title} · {}", parts::trigger_words(&trigger.when)),
                };
                line(
                    ui::icon(parts::trigger_icon(&trigger.when), 12.)
                        .flex_none()
                        .text_color(t.text_tertiary)
                        .into_any_element(),
                    words,
                    false,
                    trigger.next_at.map(ui::time::clock),
                )
            }));
        }
    }
    if !item.rules.is_empty() {
        let open = page.rules_open;
        let gist = (item.rules.first())
            .filter(|_| !open)
            .map(|rule| rule.text.clone())
            .unwrap_or_default();
        let this = this.clone();
        card = card.child(
            bar(
                "work-rules",
                Icon::Book,
                t!("Playbook"),
                item.rules.len(),
                gist,
            )
            .when(!item.triggers.is_empty(), |it| {
                it.border_t_1().border_color(t.line_soft)
            })
            .child(chevron(open))
            .clicks(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.rules_open = !page.rules_open;
                    cx.notify();
                });
            }),
        );
        if open {
            card = card.children(item.rules.iter().map(|rule| {
                line(
                    div()
                        .flex_none()
                        .size(px(4.))
                        .rounded_full()
                        .bg(t.text_tertiary)
                        .into_any_element(),
                    rule.text.clone(),
                    rule.inherited,
                    None,
                )
            }));
        }
    }
    Some(card)
}

/// A standing Work's recent runs, newest first: how each ended, what it saw, and the Work it
/// grew into when one was promoted.
fn ledger(item: &WorkItem, runs: &[WorkRun], this: &WeakEntity<Page>, cx: &App) -> Option<Div> {
    if runs.is_empty() || item.lifecycle != Lifecycle::Standing {
        return None;
    }
    let t = Tokens::get(cx);
    let month = (item.standing.as_ref())
        .filter(|standing| standing.runs_30d > 0)
        .map(|standing| {
            t!(
                "{runs} in 30 days · {handled} handled on their own",
                runs = standing.runs_30d,
                handled = standing.auto_handled_30d
            )
        });
    let rows = runs.iter().enumerate().map(|(at, run)| {
        let (words, color) = parts::outcome_words(run.outcome, t);
        let summary = (run.summary.clone())
            .filter(|summary| !summary.trim().is_empty())
            .unwrap_or_else(|| match run.outcome {
                RunOutcome::Running => t!("Running now").to_owned(),
                _ => t!("No notes").to_owned(),
            });
        let action: Option<AnyElement> = match (run.promoted_work_id, item.task) {
            (Some(child), _) => {
                let this = this.clone();
                Some(
                    button(
                        &format!("work-run-{at}-child"),
                        t!("Work #{id}", id = child),
                        ui::Variant::Ghost,
                    )
                    .icon(Icon::ArrowRight)
                    .on_click(move |_, window, cx| {
                        let _ = this.update(cx, |page, cx| {
                            page.show(format!("task:{child}"), window, cx)
                        });
                    })
                    .into_any_element(),
                )
            }
            (None, Some(work_id)) if run.outcome == RunOutcome::Escalated => {
                let (this, run_id, key) = (this.clone(), run.run_id.clone(), item.key.clone());
                Some(
                    button(
                        &format!("work-run-{at}-promote"),
                        t!("Promote"),
                        ui::Variant::Ghost,
                    )
                    .on_click(move |_, _, cx| {
                        let (run_id, key) = (run_id.clone(), key.clone());
                        let _ =
                            this.update(cx, |page, cx| page.promote_run(work_id, run_id, key, cx));
                    })
                    .into_any_element(),
                )
            }
            _ => None,
        };
        div()
            .h(px(36.))
            .px(SPACE_3)
            .flex()
            .items_center()
            .gap(SPACE_3)
            .when(at > 0, |it| it.border_t_1().border_color(t.line_soft))
            .whitespace_nowrap()
            .text_size(theme::ui_text(theme::TEXT_SM))
            .child(
                div()
                    .w(px(76.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(div().size(px(6.)).flex_none().rounded_full().bg(color))
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::ui_text(theme::TEXT_XS_H))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_secondary)
                            .child(words),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_primary)
                    .child(summary),
            )
            .children(run.trigger_label.clone().map(|label| {
                div()
                    .flex_none()
                    .max_w(px(140.))
                    .truncate()
                    .text_size(theme::ui_text(theme::TEXT_XS_H))
                    .text_color(t.text_tertiary)
                    .child(label)
            }))
            .children(action.map(|action| div().flex_none().mr(px(-6.)).child(action)))
            .child(
                div()
                    .w(px(56.))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .child(parts::stamp(ui::time::ago(run.started_at), cx)),
            )
    });
    Some(
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(parts::section_head(t!("Runs"), None, cx))
                    .child(div().flex_1())
                    .children(month.map(|month| parts::stamp(month, cx))),
            )
            .child(
                div()
                    .mt(SPACE_2)
                    .rounded(theme::radius_3())
                    .border_1()
                    .border_color(t.line)
                    .overflow_hidden()
                    .children(rows),
            ),
    )
}

/// The calm band over the composer while a standing Work watches or rests: what it waits for,
/// and the one button that acts now.
fn watch_band(
    item: &WorkItem,
    narrow: bool,
    side: f32,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Option<Div> {
    let work_id = item
        .task
        .filter(|_| item.lifecycle == Lifecycle::Standing)?;
    let t = Tokens::get(cx);
    let paused = match item.state {
        WorkState::Watching => false,
        WorkState::Paused => true,
        _ => return None,
    };
    let (words, detail) = match paused {
        false => (
            t!("Watching"),
            next_run(item).map(|next| t!("next run {time}", time = ui::time::clock(next))),
        ),
        true => (
            t!("Paused"),
            Some(t!("nothing runs until you resume").to_owned()),
        ),
    };
    let this = this.clone();
    let act = match paused {
        false => button("work-watch-run", t!("Run now"), ui::Variant::Ghost)
            .icon(Icon::Run)
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| page.run_now(work_id, cx));
            }),
        true => button("work-watch-resume", t!("Resume"), ui::Variant::Outline)
            .icon(Icon::Resume)
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| page.set_paused(work_id, false, cx));
            }),
    };
    let row = div()
        .w_full()
        .max_w(px(COLUMN))
        .mx_auto()
        .h(px(36.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .whitespace_nowrap()
        .text_size(theme::ui_text(theme::TEXT_XS_H))
        .child(parts::state_mark(item.state, 12., cx))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_secondary)
                .child(words),
        )
        .children(detail.map(|detail| {
            div()
                .min_w_0()
                .truncate()
                .text_color(t.text_tertiary)
                .child(format!("· {detail}"))
        }))
        .child(div().flex_1())
        .child(div().flex_none().mr(px(-6.)).child(act));
    Some(
        div()
            .flex_none()
            .px(px(match narrow {
                true => SIDE_NARROW,
                false => side,
            }))
            .border_t_1()
            .border_color(t.line_soft)
            .bg(t.surface_sunken)
            .child(row),
    )
}

/// Asks the core to look at an outside wait now; reads Checking until it answers.
fn check_button(page: &Page, item: &WorkItem, this: &WeakEntity<Page>) -> ui::Button {
    let checking = page.checking.contains(&item.key);
    let (this, work) = (this.clone(), item.clone());
    let words = match checking {
        true => t!("Checking…"),
        false => t!("Check now"),
    };
    button(
        &format!("{}-check", key_id(&item.key)),
        words,
        ui::Variant::Outline,
    )
    .icon(Icon::Refresh)
    .pressed(checking)
    .on_click(move |_, _, cx| {
        let _ = this.update(cx, |page, cx| page.check_now(&work, cx));
    })
}

/// The artifacts the Work made or points at, a few rows and the rest a click away. One the ask
/// above already shows is left out, and with none left there is no block.
fn files(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &mut App) -> Option<Div> {
    let (outputs, cards, target) = {
        let bench = page.bench.upgrade()?;
        let bench = bench.read(cx);
        let asked: Vec<&str> = (page.shown_ask(item))
            .and_then(|id| bench.call_at(id))
            .map(|(_, call)| {
                (call.pages())
                    .flat_map(|page| [page.id.as_str(), bench.pages.listed_as(&page.id)])
                    .collect()
            })
            .unwrap_or_default();
        let outputs: Vec<&Output> = (item.outputs.iter())
            .filter(|output| {
                !asked.contains(&output.page.as_str()) && !asked.contains(&output.latest.as_str())
            })
            .collect();
        (outputs, bench.calls.clone(), bench.target())
    };
    if outputs.is_empty() {
        return None;
    }
    let shown = match page.files_all {
        true => outputs.len(),
        false => outputs.len().min(FILES),
    };
    let rows = (outputs.iter().take(shown).enumerate())
        .map(|(at, output)| {
            let artifact = CallPage {
                id: output.page.clone(),
                title: (output.title.clone()).unwrap_or_else(|| t!("Artifact").to_owned()),
                version: output.version,
                updated_at: None,
            };
            let from = match &output.from {
                Some(OutputFrom::Agent(name)) => crate::calls::artifact_by(name),
                Some(OutputFrom::Shared(name)) => t!("Shared by {who}", who = name).into(),
                None => SharedString::default(),
            };
            let (this, work) = (this.clone(), item.clone());
            let id = output.page.clone();
            let open = Rc::new(move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |page, cx| page.open_output(&id, &work, cx));
            });
            let mut row =
                crate::calls::page_row(&artifact, from, at > 0, open, &cards, &target, cx);
            row.at_foot = at + 1 == shown;
            row.render(cx)
        })
        .collect();
    let more = (outputs.len() > FILES).then(|| {
        let this = this.clone();
        let words = match page.files_all {
            true => t!("Show fewer").to_owned(),
            false => t!("View all {count}", count = outputs.len()),
        };
        div().ml(px(-9.)).mt(SPACE_1).flex().child(
            button("work-files-all", words, ui::Variant::Ghost).on_click(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.files_all = !page.files_all;
                    cx.notify();
                });
            }),
        )
    });
    Some(
        div()
            .child(parts::section_head(
                t!("Files & links"),
                Some(outputs.len()),
                cx,
            ))
            .child(
                div()
                    .mt(SPACE_2)
                    .child(tab_frame("work-files".into(), rows, cx)),
            )
            .children(more),
    )
}

/// One newest-first line of everything that happened, hand-offs among it; a quiet switch shows
/// only the hand-offs.
fn timeline(
    page: &Page,
    activity: &[Event],
    faces: &Faces,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Option<Div> {
    let t = Tokens::get(cx);
    let oldest = activity.len().checked_sub(1);
    let said: Vec<(usize, &Event)> = (activity.iter().enumerate())
        .filter(|(at, event)| {
            event.note.is_some() || event.handoff.is_some() || Some(*at) == oldest
        })
        .collect();
    if said.is_empty() {
        return None;
    }
    let handoffs = said
        .iter()
        .filter(|(_, event)| event.handoff.is_some())
        .count();
    let only_handoffs = page.activity_handoffs && handoffs > 0;
    let picked: Vec<(usize, &Event)> = (said.iter().copied())
        .filter(|(_, event)| !only_handoffs || event.handoff.is_some())
        .collect();
    let shown = match page.activity_all {
        true => picked.len(),
        false => picked.len().min(EVENTS),
    };
    let toggle = (handoffs > 0).then(|| {
        let side =
            |id: &'static str, label: &'static str, words: String, lit: bool, handoffs: bool| {
                let this = this.clone();
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(SharedString::from(label))
                    .test_support()
                    .cursor_pointer()
                    .text_color(match lit {
                        true => t.text_primary,
                        false => t.text_tertiary,
                    })
                    .hover(|it| it.text_color(t.text_primary))
                    .child(words)
                    .clicks(move |_, _, cx| {
                        let _ = this.update(cx, |page, cx| {
                            page.activity_handoffs = handoffs;
                            cx.notify();
                        });
                    })
            };
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .text_size(theme::ui_text(theme::TEXT_XS_H))
            .child(side(
                "work-activity-all",
                t!("All"),
                t!("All").to_owned(),
                !only_handoffs,
                false,
            ))
            .child(div().w(px(1.)).h(px(12.)).bg(t.line))
            .child(side(
                "work-activity-handoffs",
                t!("Handoffs"),
                t!("Handoffs ({count})", count = handoffs),
                only_handoffs,
                true,
            ))
    });
    let earlier = (picked.len() > shown).then(|| {
        let this = this.clone();
        let words = match picked.len() - shown {
            1 => t!("1 earlier update").to_owned(),
            count => t!("{count} earlier updates", count = count),
        };
        div().ml(px(-9.)).flex().child(
            button("work-activity-earlier", words, ui::Variant::Ghost)
                .icon(Icon::ChevronDown)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |page, cx| {
                        page.activity_all = true;
                        cx.notify();
                    });
                }),
        )
    });
    Some(
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(parts::section_head(t!("Activity"), Some(said.len()), cx))
                    .child(div().flex_1())
                    .children(toggle),
            )
            .child(
                div().mt(SPACE_2).flex().flex_col().gap(SPACE_3).children(
                    (picked.into_iter().take(shown))
                        .map(|(at, event)| event_row(event, Some(at) == oldest, faces, cx)),
                ),
            )
            .children(earlier),
    )
}

fn event_row(event: &Event, first: bool, faces: &Faces, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let agent = event.agent.as_deref();
    let who = parts::named_words(&event.who, agent);
    let strong = |words: String| {
        div()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .child(words)
    };
    let quiet = |words: String| div().text_color(t.text_tertiary).child(words);
    let note = event.note.clone();
    let long = note
        .as_ref()
        .is_some_and(|note| note.chars().count() > QUOTE);
    let (mark, line): (Div, Div) = match &event.handoff {
        Some(handoff) => {
            let from = parts::named_words(&handoff.from, handoff.from_agent.as_deref());
            let mut line = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(SPACE_1)
                .min_w_0();
            if handoff.from != event.who {
                line = line
                    .child(div().text_color(t.text_secondary).child(t!("Handed to")))
                    .child(strong(who))
                    .child(quiet(match handoff.held >= 1000 {
                        true => t!(
                            "· {held} with {from}",
                            held = ui::time::total(handoff.held as f64),
                            from = from
                        ),
                        false => t!("· from {from}", from = from),
                    }));
                if let Some(groups) = &handoff.groups {
                    line = line.child(quiet(format!("· {groups}")));
                }
            } else if let (Some(from_group), Some(to_group)) =
                (&handoff.from_group, &handoff.to_group)
            {
                line = line
                    .child(div().text_color(t.text_secondary).child(t!("Handed to")))
                    .child(strong(to_group.clone()))
                    .child(quiet(match handoff.held >= 1000 {
                        true => t!(
                            "· {held} in {from}",
                            held = ui::time::total(handoff.held as f64),
                            from = from_group
                        ),
                        false => t!("· from {from}", from = from_group),
                    }));
            } else {
                line = line
                    .child(div().text_color(t.text_secondary).child(t!("Handed to")))
                    .child(strong(who));
            }
            let mark = div()
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(t.line)
                .child(ui::icon(Icon::ArrowRight, 11.).text_color(t.text_tertiary));
            (mark, line)
        }
        None => {
            let line = div()
                .flex()
                .items_baseline()
                .gap(SPACE_1)
                .min_w_0()
                .child(strong(who))
                .child(match (&note, long) {
                    (Some(note), false) => div()
                        .min_w_0()
                        .text_color(t.text_secondary)
                        .child(note.clone()),
                    _ if first => quiet(t!("started this").to_owned()),
                    _ => quiet(t!("added a note").to_owned()),
                });
            (parts::named_face(&event.who, agent, 20., faces, cx), line)
        }
    };
    let quote = (note.filter(|_| long || event.handoff.is_some())).map(|note| {
        div()
            .mt(SPACE_1H)
            .px(SPACE_3)
            .py(SPACE_2)
            .rounded(theme::radius_2())
            .bg(t.surface_sunken)
            .text_size(theme::ui_text(theme::TEXT_SM))
            .line_height(theme::ui_text(19.))
            .text_color(t.text_secondary)
            .line_clamp(6)
            .text_ellipsis()
            .child(note)
    });
    div()
        .flex()
        .items_start()
        .gap(SPACE_3)
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(div().flex_none().child(mark))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pt(px(1.))
                .flex()
                .flex_col()
                .child(line)
                .children(quote),
        )
        .child(
            div()
                .flex_none()
                .pt(px(2.))
                .child(parts::stamp(ui::time::ago(event.at), cx)),
        )
}

/// The shared composer, writing about the Work to whom [`Page::writes_to`] picks.
fn writing(
    page: &Page,
    item: &WorkItem,
    window: &mut Window,
    cx: &mut Context<Page>,
) -> Option<(String, gpui_kit::Entity<crate::chat::ComposerView>)> {
    (page.bench)
        .update(cx, |bench, cx| {
            let (owner, hint) = page.writes_to(bench, item, cx)?;
            let settles = (page.shown_ask(item))
                .and_then(|id| bench.call_at(id))
                .map(|(_, call)| crate::calls::reply::Settles::of(call, bench, cx));
            let view = bench.work_view(&owner, hint.into(), settles, window, cx)?;
            Some((owner, view))
        })
        .ok()
        .flatten()
}
