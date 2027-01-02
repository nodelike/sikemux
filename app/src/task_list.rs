//! The project's task list as the core sends it, and what teammates sharing the project asked of
//! its agents. The Work page (`crate::work`) draws the tasks themselves.

use std::collections::HashSet;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, WeakEntity,
};
use sikemux_calls::board::{BoardParams, BoardUpdateParams};
use sikemux_calls::call;
use sikemux_view::task_list::{
    AskingOff, ProjectTasks, SharedBy, TaskOf, TaskSection, TeammateAsk, TeammateAsks,
};
use sikemux_view::teammates::Teammate;

use crate::core::{Asks, Target};
use crate::icons::Icon;
use crate::picture::{Picture, Remote};
use crate::reads::Read;
use crate::theme::{self, Tokens, SPACE_2};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

/// A section shows this many rows until it is unfolded, once it holds more than one over.
const FOLDED: usize = 5;

/// What one desk's Tasks view keeps between draws.
#[derive(Default)]
pub(crate) struct View {
    teammates_unfolded: bool,
    /// Teammate member ids expanded to reveal their recent Q&As.
    open_teammates: HashSet<String>,
}

pub(crate) fn watch(target: &Target, folder: &str) {
    let project = folder.to_owned();
    target.watch_folder::<call::ProjectTasks>(
        Read::TaskList,
        BoardParams { project },
        folder.to_owned(),
    );
}

/// Reads the list again, as after the person's calls moved.
pub(crate) fn reread(bench: &Workbench) {
    if let Some(project) = bench.project() {
        watch(&bench.target(), &project.path.to_string_lossy());
    }
}

/// The list of the project of agent `agent`'s desk, once the core has said.
pub(crate) fn of_desk<'a>(bench: &'a Workbench, agent: &str) -> Option<&'a ProjectTasks> {
    of_project(bench, &crate::calls::project_of(bench, agent)?)
}

/// The tasks of the project at `folder`, while it is the one in front.
pub(crate) fn of_project<'a>(bench: &'a Workbench, folder: &str) -> Option<&'a ProjectTasks> {
    (bench.feeds.at(&bench.place())?.task_list.as_ref()).filter(|list| list.project == folder)
}

/// Who shares the project with the person and what teammates asked of its agents, when any.
pub(crate) fn teammates_block(
    bench: &Workbench,
    agent: &str,
    handle: &WeakEntity<Workbench>,
    cx: &App,
) -> Option<Div> {
    let t = Tokens::get(cx).clone();
    let list = of_desk(bench, agent)?;
    let notes = (!list.teammates.is_empty())
        .then(|| (list.shared_by.iter()).map(|org| shared_note(org, &t)))
        .into_iter()
        .flatten();
    let asks = (list.asked.as_ref())
        .filter(|asks| !asks.asks.is_empty() || asks.off == Some(AskingOff::Unpaid))
        .map(|asks| teammates(bench, agent, asks, handle, cx));
    let notes: Vec<Div> = notes.collect();
    (!notes.is_empty() || asks.is_some()).then(|| {
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .when(!notes.is_empty(), |it| {
                it.child(div().flex().flex_col().gap(px(6.)).children(notes))
            })
            .children(asks)
    })
}

fn cap(words: &str, count: Option<usize>, t: &Tokens, cx: &App) -> Div {
    div()
        .h(px(22.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::caps(words, cx))
        .children(count.map(|count| {
            ui::caps(&count.to_string(), cx)
                .text_color(t.text_disabled)
                .font_features(theme::tabular())
        }))
        .child(div().flex_1().h(px(1.)).bg(t.line))
}

/// Who shares the project with the person through org `org`, and what the person can do with
/// their tasks.
fn shared_note(org: &SharedBy, t: &Tokens) -> Div {
    let who = match org.people.as_slice() {
        [one] => t!(
            "{one} shares this project with {org}.",
            one = one.name,
            org = org.name
        ),
        [one, two] => t!(
            "{one} and {two} share this project with {org}.",
            one = one.name,
            two = two.name,
            org = org.name
        ),
        people => t!(
            "{count} teammates share this project with {org}.",
            count = people.len(),
            org = org.name
        ),
    };
    let what = match org.can_ask {
        true => t!("Others' tasks are read only; your agents can ask about them."),
        false => t!("Others' tasks are read only."),
    };
    div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(theme::ui_text(theme::TEXT_XS_H))
        .text_color(t.text_tertiary)
        .child(ui::icon(Icon::Users, 14.).text_color(t.text_tertiary))
        .child(div().min_w_0().child(format!("{who} {what}")))
}

/// The project's Team section: each teammate who asked this project's agents, and what they asked.
fn teammates(
    bench: &Workbench,
    agent: &str,
    asks: &TeammateAsks,
    handle: &WeakEntity<Workbench>,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx).clone();
    let view = bench.desks.read(cx).task_views.get(agent);
    let unfolded = view.is_some_and(|view| view.teammates_unfolded);
    let none = HashSet::new();
    let open_teammates = view.map_or(&none, |view| &view.open_teammates);
    let mut people: Vec<(&Teammate, Vec<&TeammateAsk>)> = Vec::new();
    for ask in &asks.asks {
        match (people.iter_mut()).find(|(person, _)| person.member == ask.by.member) {
            Some((_, theirs)) => theirs.push(ask),
            None => people.push((&ask.by, vec![ask])),
        }
    }
    let off = (asks.off == Some(AskingOff::Unpaid)).then(|| {
        let title = div()
            .min_w_0()
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .child(t!("Team is off"))
            .into_any_element();
        line(slashed(&t), title, t!("the org's Team plan is unpaid"), &t)
    });
    let folds = !unfolded && people.len() > FOLDED + 1;
    let shown = if folds { FOLDED } else { people.len() };
    let rows = people.iter().take(shown).map(|(person, theirs)| {
        let open = open_teammates.contains(&person.member);
        teammate_group_row(bench, agent, person, theirs, open, handle, cx)
    });
    let count = (!people.is_empty()).then_some(people.len());
    div().child(cap(t!("Team"), count, &t, cx)).child(
        div()
            .mt(px(6.))
            .mx(px(-6.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(off)
            .children(rows)
            .when(folds, |it| {
                let handle = handle.clone();
                let agent = agent.to_owned();
                it.child(
                    more("tasks-more-teammates", people.len() - FOLDED, &t).clicks(
                        move |_, _, cx| {
                            let _ = handle.update(cx, |bench, cx| {
                                bench.desks.update(cx, |desks, _| {
                                    let view = desks.task_views.entry(agent.clone()).or_default();
                                    view.teammates_unfolded = true;
                                });
                                bench.parts.redraw_stage(cx);
                            });
                        },
                    ),
                )
            }),
    )
}

/// A row of the teammates' section that is a state rather than a person row.
fn line(mark: AnyElement, title: AnyElement, why: &str, t: &Tokens) -> Div {
    div()
        .h(px(30.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(9.))
        .whitespace_nowrap()
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(mark)
        .child(title)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text_tertiary)
                .child(why.to_owned()),
        )
}

fn slashed(t: &Tokens) -> AnyElement {
    (ui::icon(Icon::CircleSlash, 12.).text_color(t.text_tertiary)).into_any_element()
}

fn teammate_group_row(
    bench: &Workbench,
    agent: &str,
    person: &Teammate,
    member_asks: &[&TeammateAsk],
    open: bool,
    handle: &WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let id = format!("teammate-group-{}", person.member);
    let count = match member_asks.len() {
        1 => t!("1 ask").to_owned(),
        n => t!("{count} asks", count = n),
    };
    let subtitle = match member_asks.first().map(|ask| ui::time::age(ask.at)) {
        Some(age) if age == "now" => t!("{count} · just now", count = count),
        Some(age) => t!("{count} · {age} ago", count = count, age = age),
        None => count,
    };
    let toggles = {
        let (handle, agent, member) = (handle.clone(), agent.to_owned(), person.member.clone());
        move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut App| {
            let _ = handle.update(cx, |bench, cx| {
                bench.desks.update(cx, |desks, _| {
                    let view = desks.task_views.entry(agent.clone()).or_default();
                    if !view.open_teammates.remove(&member) {
                        view.open_teammates.insert(member.clone());
                    }
                });
                bench.parts.redraw_stage(cx);
            });
        }
    };

    let head = div()
        .id(SharedString::from(id.clone()))
        .h(px(34.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(px(5.))
        .text_size(theme::ui_text(theme::TEXT_SM))
        .whitespace_nowrap()
        .cursor_pointer()
        .when(!open, |row| row.hover(|it| it.bg(t.surface_hover)))
        .clicks(toggles)
        .child(crate::motion::turn(
            format!("{id}-chev"),
            crate::motion::fold_angle(open),
            crate::motion::DETAIL_FOLD,
            ui::icon(Icon::Chevron, 10.).text_color(t.text_disabled),
        ))
        .child(face(person, 18., &bench.asks, cx))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(person.name.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(theme::TEXT_XS))
                .text_color(t.text_tertiary)
                .child(subtitle),
        );

    if !open {
        return head.into_any_element();
    }

    let nested = div()
        .pl(px(33.))
        .pr(px(8.))
        .pb(px(10.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .children(member_asks.iter().take(6).map(|ask| {
            let source = match &ask.from_work_of {
                Some(name) => t!(
                    "on {title} · answered from @{name}'s work",
                    title = ask.task_title,
                    name = name
                ),
                None => t!("on {title} · board facts only", title = ask.task_title),
            };
            div()
                .pt(px(8.))
                .border_t(theme::border())
                .border_color(t.line)
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(theme::ui_text(theme::TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(ui::mark(
                            ask.agent_cli.as_deref().unwrap_or_default(),
                            12.,
                            cx,
                        ))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_secondary)
                                .child(format!("@{}", ask.agent)),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(source))
                        .child(
                            div()
                                .flex_none()
                                .font_features(theme::tabular())
                                .child(ui::time::age(ask.at)),
                        ),
                )
                .child(
                    div()
                        .text_size(theme::ui_text(theme::TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(ask.question.clone()),
                )
                .child(
                    div()
                        .text_size(theme::ui_text(theme::TEXT_SM))
                        .text_color(t.text_secondary)
                        .child(ask.answer.clone()),
                )
        }));

    div()
        .flex()
        .flex_col()
        .rounded(px(5.))
        .bg(t.surface_hover)
        .child(head)
        .child(nested)
        .into_any_element()
}

fn more(key: &str, count: usize, t: &Tokens) -> gpui_kit::Stateful<Div> {
    div()
        .id(SharedString::from(key.to_owned()))
        .h(px(26.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(px(5.))
        .cursor_pointer()
        .hover(|more| more.bg(t.surface_hover))
        .text_size(theme::ui_text(theme::TEXT_XS))
        .text_color(t.text_tertiary)
        .child(ui::icon(Icon::Chevron, 12.).text_color(t.text_disabled))
        .child(t!("{count} more", count = count))
}

/// A person, by their picture and name, and the agent of theirs on a task, by its mark and name.
pub(crate) fn teammate_pill(
    person: &Teammate,
    agent: Option<(&str, &str)>,
    bench: &Workbench,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let size = 12.;
    div()
        .flex_none()
        .pl(theme::SPACE_1)
        .pr(theme::SPACE_1H)
        .flex()
        .items_center()
        .gap(px(5.))
        .rounded(theme::radius_2())
        .bg(t.surface_raised)
        .text_color(t.text_primary)
        .text_size(theme::ui_text(theme::TEXT_2XS_H))
        .whitespace_nowrap()
        .child(face(person, size, &bench.asks, cx))
        .child(person.name.clone())
        .when_some(agent, |pill, (name, cli)| {
            pill.child(div().text_color(t.text_disabled).child("·"))
                .child(ui::mark(cli, size, cx))
                .child(format!("@{name}"))
        })
        .into_any_element()
}

/// A person's picture, or their initials when they have none.
pub(crate) fn face(person: &Teammate, size: f32, asks: &Asks, cx: &App) -> AnyElement {
    match &person.picture {
        Some(url) => ui::photo(
            Picture::Remote(Remote::new(url.clone(), asks.clone())).source_at(px(size)),
            size,
        )
        .into_any_element(),
        None => ui::initials(&person.name, &person.member, size, cx).into_any_element(),
    }
}

fn update(project: String, id: u64) -> BoardUpdateParams {
    BoardUpdateParams {
        project,
        id,
        title: None,
        details: None,
        acceptance: None,
        promise: None,
        asserts: None,
        status: None,
        lifecycle: None,
        result: None,
        depends_on: None,
        parent: None,
        undrop: false,
        opened: false,
    }
}

/// Finished task `id` on `agent`'s desk counts as opened from now on.
pub(crate) fn seen_finished(bench: &Workbench, agent: &str, id: u64) {
    let waiting = of_desk(bench, agent).is_some_and(|list| {
        (list.rows.iter()).any(|row| {
            row.of == TaskOf::Task { id }
                && matches!(row.section, TaskSection::Finished | TaskSection::Verified)
        })
    });
    let project = crate::calls::project_of(bench, agent).filter(|_| waiting);
    if let Some(project) = project {
        (bench.target()).call_typed::<call::BoardUpdate>(BoardUpdateParams {
            opened: true,
            ..update(project, id)
        });
    }
}
