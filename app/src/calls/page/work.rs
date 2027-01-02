//! A teammate's request on the Calls page, taken or turned down in one click, and what a teammate
//! did with a request the person sent them.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{canvas, StatefulInteractiveElement};
use sikemux_view::calls::{CallWork, WorkStage};
use sikemux_view::teammates::Teammate;

use super::super::prose::{self, Prose};
use super::super::*;
use super::org_request;

/// Under this width a request's tag goes below its sender instead of beside them.
const ROOMY: f32 = 460.;
/// The same for a project request, whose sender line also names the org.
const ORG_ROOMY: f32 = 510.;

pub(in crate::calls) fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

fn clean_from_agent(from_agent: Option<&str>) -> Option<&str> {
    from_agent
        .map(|a| a.trim().trim_start_matches('@').trim())
        .filter(|a| !a.is_empty())
}

fn face_of(person: &Teammate, size: f32, through: Through, cx: &App) -> gpui_kit::Div {
    let face = match through.bench.upgrade() {
        Some(bench) => crate::task_list::face(person, size, &bench.read(cx).asks, cx),
        None => ui::initials(&person.name, &person.member, size, cx).into_any_element(),
    };
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .overflow_hidden()
        .child(face)
}

pub(super) fn tag(mark: Icon, words: &'static str, ink: Hsla) -> ui::Tag {
    ui::Tag::new(words).icon(mark).ink(ink)
}

/// The tag a list row and a card wear for a call about a request, saying which it is, in a word
/// where the row is `brief`.
pub(in crate::calls) fn work_tag(call: &PersonCall, brief: bool, t: &Tokens) -> Option<ui::Tag> {
    if let Some(request) = &call.org_project_request {
        return Some(org_request::tag_of(request, brief, t));
    }
    Some(match (call.work.as_ref()?, brief) {
        (CallWork::Request { .. }, false) => tag(Icon::Briefcase, t!("Work request"), t.accent),
        (CallWork::Request { .. }, true) => tag(Icon::Briefcase, t!("Request"), t.accent),
        (CallWork::Status { stage, .. }, _) => stage_tag(*stage, brief, t),
        (CallWork::Unknown, _) => return None,
    })
}

fn stage_tag(stage: WorkStage, brief: bool, t: &Tokens) -> ui::Tag {
    match (stage, brief) {
        (WorkStage::Accepted, _) => tag(Icon::CheckCircle, t!("Accepted"), t.live),
        (WorkStage::Declined, _) => ui::Tag::new(t!("Declined")).icon(Icon::CircleSlash),
        (WorkStage::Done, _) => tag(Icon::CheckCircle, t!("Done"), t.live),
        (WorkStage::Unknown, _) => ui::Tag::new(t!("Updated")).icon(Icon::Briefcase),
    }
}

/// Who a work call is from and what comes with it under their name, with the tag saying what it
/// is beside them, or under them where the column is `tight`.
pub(super) fn sender(
    call: &PersonCall,
    person: &Teammate,
    under: Option<String>,
    tight: bool,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> gpui_kit::Div {
    let age = ui::time::ago(prose::asked_at(call));
    let under = match under {
        Some(under) => format!("{under} · {age}"),
        None => age,
    };
    let (beside, below) = match tight {
        true => (None, work_tag(call, false, t)),
        false => (work_tag(call, false, t), None),
    };
    let row = div()
        .w_full()
        .px(px(11.))
        .py(px(9.))
        .rounded(theme::radius_3())
        .bg(t.surface_raised)
        .border(theme::border())
        .border_color(t.border)
        .flex()
        .items_center()
        .gap(px(10.))
        .child(face_of(person, 28., through, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .truncate()
                        .text_size(theme::ui_text(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(person.name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(theme::ui_text(12.))
                        .text_color(t.text_tertiary)
                        .child(under),
                ),
        )
        .children(beside);
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(12.))
        .child(row)
        .children(below)
}

/// A file the sender named, by its name alone: it lives on their host, so it opens nothing here.
fn file_chip(call_id: &str, at: usize, path: &str, t: &Tokens, cx: &App) -> AnyElement {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned();
    div()
        .id(SharedString::from(format!("call-work-file-{call_id}-{at}")))
        .h(px(26.))
        .max_w(px(260.))
        .pl(px(7.))
        .pr(px(9.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(radius_2())
        .border(theme::border())
        .border_color(t.border)
        .bg(t.surface_raised)
        .text_size(theme::ui_text(12.))
        .text_color(t.text_secondary)
        .tooltip(ui::tooltip(path.to_owned()))
        .child(crate::file_icons::glyph(&name, 13., cx))
        .child(div().min_w_0().truncate().child(name))
        .into_any_element()
}

/// The files a work request names, a chip each.
pub(in crate::calls) fn work_files(
    call: &PersonCall,
    t: &Tokens,
    cx: &App,
) -> Option<gpui_kit::Div> {
    let CallWork::Request { files, .. } = call.work.as_ref()? else {
        return None;
    };
    (!files.is_empty()).then(|| {
        div().flex().flex_wrap().gap(px(6.)).children(
            (files.iter().enumerate()).map(|(at, path)| file_chip(&call.id, at, path, t, cx)),
        )
    })
}

/// Where a request the person sent stands, in a line.
pub(in crate::calls) fn work_stands(call: &PersonCall, t: &Tokens) -> Option<gpui_kit::Div> {
    let CallWork::Status { stage, task } = call.work.as_ref()? else {
        return None;
    };
    let who = first_name(&call.from_person.as_ref()?.name);
    Some(
        div()
            .text_size(theme::ui_text(13.))
            .line_height(relative(1.55))
            .text_color(t.text_secondary)
            .child(stage_line(*stage, who, *task)),
    )
}

fn stage_line(stage: WorkStage, who: &str, task: Option<u64>) -> String {
    let took = match stage {
        WorkStage::Accepted => t!("{who} took this on.", who = who),
        WorkStage::Declined => return t!("{who} passed on this one.", who = who),
        WorkStage::Done => t!("{who} finished this.", who = who),
        WorkStage::Unknown => return t!("{who} updated this request.", who = who),
    };
    match (stage, task) {
        (WorkStage::Done, Some(task)) => t!(
            "{took} Task #{task} is closed on their board.",
            took = took,
            task = task
        ),
        (_, Some(task)) => t!(
            "{took} It is task #{task} on their board.",
            took = took,
            task = task
        ),
        (_, None) => took,
    }
}

/// What came with the request: the pages sent along, which open here, and the files it names.
fn attached(call: &PersonCall, through: Through, cx: &mut App) -> Option<gpui_kit::Div> {
    let pages = linked_page(
        SharedString::from(format!("call-work-pages-{}", call.id)),
        call,
        None,
        through,
        cx,
    );
    let chips = work_files(call, Tokens::get(cx), cx);
    if pages.is_none() && chips.is_none() {
        return None;
    }
    Some(
        div()
            .mt(px(16.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(ui::caps(t!("Attached"), cx))
            .children(pages)
            .children(chips),
    )
}

/// The card of a call about a request, where the column is `tight` or roomy: a teammate's
/// request with their details and what they sent, or what a teammate did with one of the
/// person's own. None for a kind of work call this build does not know.
pub(super) fn card(
    call: &PersonCall,
    tight: bool,
    through: Through,
    prose: &Prose<'_>,
    window: &mut Window,
    cx: &mut App,
) -> Option<gpui_kit::Div> {
    let person = call.from_person.as_ref()?;
    let t = Tokens::get(cx).clone();
    let headline = prose
        .selectable(prose.headline_only("call-page", &call.id, window, cx))
        .mt(px(if tight { 10. } else { 16. }));
    let card = div().flex_none().pb(px(10.)).flex().flex_col();
    if let Some(request) = &call.org_project_request {
        let from = sender(
            call,
            person,
            request.org_name.clone(),
            tight,
            through,
            &t,
            cx,
        );
        return Some(
            card.child(from)
                .child(headline)
                .children(org_request::details(call, request, person, cx)),
        );
    }
    match call.work.as_ref()? {
        CallWork::Request { from_agent, .. } => {
            let agent = clean_from_agent(from_agent.as_deref());
            let under = match (call.from_note.clone(), agent) {
                (Some(note), Some(agent)) => {
                    Some(t!("{note} · via @{agent}", note = note, agent = agent))
                }
                (Some(note), None) => Some(note),
                (None, Some(agent)) => Some(t!("via @{agent}", agent = agent)),
                (None, None) => None,
            };
            let details = prose.rendered.context.as_ref().map(|details| {
                prose
                    .selectable(prose::block(prose.pen.markdown(
                        SharedString::from(format!("call-work-details-{}", call.id)),
                        details,
                        window,
                        cx,
                    )))
                    .mt(px(8.))
            });
            let offers = |id: &str| call.options.iter().any(|option| option.id == id);
            let what_happens = (offers(ACCEPT) && offers(DECLINE)).then(|| {
                div()
                    .mt(px(16.))
                    .text_size(theme::ui_text(12.))
                    .line_height(relative(1.5))
                    .text_color(t.text_tertiary)
                    .child(t!(
                        "Hand it over and @Chief takes it from here. {who} hears either way.",
                        who = first_name(&person.name)
                    ))
            });
            Some(
                card.child(sender(call, person, under, tight, through, &t, cx))
                    .child(headline)
                    .children(details)
                    .children(attached(call, through, cx))
                    .children(what_happens),
            )
        }
        CallWork::Status { .. } => {
            let under = Some(t!("On a work request you sent").to_owned());
            let line = work_stands(call, &t).map(|line| line.mt(px(8.)));
            let note = (call.from_note.as_deref()).map(|note| said(call, t!("Note"), note, cx));
            Some(
                card.child(sender(call, person, under, tight, through, &t, cx))
                    .child(headline)
                    .children(line)
                    .children(note),
            )
        }
        CallWork::Unknown => None,
    }
}

/// Words the teammate wrote, boxed under a small heading.
pub(super) fn said(
    call: &PersonCall,
    heading: &'static str,
    words: &str,
    cx: &App,
) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    div()
        .mt(px(14.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(8.))
        .border(theme::border())
        .border_color(t.line)
        .bg(t.surface_card)
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(ui::caps(heading, cx))
        .child(
            div()
                .text_size(theme::ui_text(13.))
                .line_height(relative(1.55))
                .text_color(t.text_primary)
                .child(crate::ui::selectable::plain(
                    SharedString::from(format!("call-work-note-{}", call.id)),
                    words.to_owned(),
                )),
        )
}

/// The option of a work request that hands it to the chief.
pub(in crate::calls) const ACCEPT: &str = "accept";
const DECLINE: &str = "decline";

/// Whether the option `id` passes on a work request; its asker may offer options of its own.
pub(in crate::calls) fn turns_down(id: &str) -> bool {
    matches!(id, DECLINE | "discard" | "reject")
}

/// Keeps in `tight` whether the column of `call` has little room, redrawing once it changes.
pub(super) fn fits(call: &PersonCall, tight: &Rc<Cell<bool>>) -> impl IntoElement {
    let roomy = match call.org_project_request {
        Some(_) => ORG_ROOMY,
        None => ROOMY,
    };
    let tight = tight.clone();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let now = bounds.size.width < px(roomy);
            if tight.replace(now) != now {
                ui::redraw_after_paint(window, cx);
            }
        },
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests {
    use super::clean_from_agent;

    #[test]
    fn clean_from_agent_strips_leading_at_prefixes() {
        assert_eq!(clean_from_agent(Some("Chief")), Some("Chief"));
        assert_eq!(clean_from_agent(Some("@Chief")), Some("Chief"));
        assert_eq!(clean_from_agent(Some("@@Chief")), Some("Chief"));
        assert_eq!(clean_from_agent(Some("  @Chief  ")), Some("Chief"));
        assert_eq!(clean_from_agent(Some("")), None);
        assert_eq!(clean_from_agent(Some("@@@")), None);
        assert_eq!(clean_from_agent(None), None);
    }
}
