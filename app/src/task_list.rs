//! The project's task list as the core sends it, and what teammates sharing the project asked of
//! its agents. The Work page (`crate::work`) draws the tasks themselves.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled, WeakEntity,
};
use sikemux_calls::board::{
    BoardParams, BoardUpdateParams, SetTeammateAskTrustParams, TeammateAskingParams,
};
use sikemux_calls::call;
use sikemux_view::task_list::{
    AskingOff, ProjectTasks, SharedBy, TaskFact, TaskOf, TaskRow, TaskSection, TeammateAsk,
    TeammateAsks,
};
use sikemux_view::teammates::{Teammate, TeammateTrust, TeammateTrustState};
use sikemux_view::workspace::PullChecks;
use tokio::sync::mpsc::UnboundedSender;

use crate::core::{Ask, Target};
use crate::icons::Icon;
use crate::picture::{Picture, Remote};
use crate::reads::Read;
use crate::theme::{self, Tokens, SPACE_2};
use crate::toast;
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
    /// Which of the Share button's labels fits in the Tasks bar, longest first.
    pub(crate) share_fit: Rc<Cell<usize>>,
    /// Child repositories unchecked in the Share menu before sharing starts.
    pub(crate) share_unchecked: Rc<std::cell::RefCell<HashSet<String>>>,
}

pub(crate) fn watch(target: &Target, folder: &str) {
    let of_folder = || BoardParams {
        project: folder.to_owned(),
    };
    target.watch_folder::<call::ProjectTasks>(Read::TaskList, of_folder(), folder.to_owned());
    target.watch_folder::<call::ProjectSharing>(Read::Sharing, of_folder(), folder.to_owned());
}

/// Reads the list again, as after the person's calls moved.
pub(crate) fn reread(bench: &Workbench) {
    if let Some(project) = bench.project() {
        watch(&bench.target(), &project.path.to_string_lossy());
    }
}

/// The list of the project of agent `agent`'s desk, once the core has said.
pub(crate) fn of_desk<'a>(bench: &'a Workbench, agent: &str) -> Option<&'a ProjectTasks> {
    let folder = crate::calls::project_of(bench, agent)?;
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
    let view = bench.desks.read(cx).task_views.get(agent);
    let unfolded = view.is_some_and(|view| view.teammates_unfolded);
    let none = HashSet::new();
    let open = view.map_or(&none, |view| &view.open_teammates);
    let asks =
        (list.asked.as_ref()).map(|asks| teammates(bench, agent, asks, unfolded, open, handle, cx));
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

fn cap(words: &str, count: usize, t: &Tokens, cx: &App) -> Div {
    div()
        .h(px(22.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::caps(words, cx))
        .child(
            ui::caps(&count.to_string(), cx)
                .text_color(t.text_disabled)
                .font_features(theme::tabular()),
        )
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

/// User-grouped section of teammates who requested access or asked this project's agents.
fn teammates(
    bench: &Workbench,
    agent: &str,
    asks: &TeammateAsks,
    unfolded: bool,
    open_teammates: &HashSet<String>,
    handle: &WeakEntity<Workbench>,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx).clone();
    let pause_all = asks.off.is_none().then(|| {
        let handle = handle.clone();
        ui::Button::new("teammates-pause-all", t!("Pause all"), ui::Variant::Outline)
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                let _ = handle.update(cx, |bench, cx| set_asking(bench, None, true, cx));
            })
    });
    let off = asks.off.map(|off| {
        let (title, why) = match off {
            AskingOff::Stopped => (
                t!("Teammate asks are paused on this project"),
                t!("their agents get the board's facts only"),
            ),
            AskingOff::Unpaid => (t!("Asking is off"), t!("the org's Team plan is unpaid")),
        };
        let title = div()
            .min_w_0()
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .child(title)
            .into_any_element();
        line(slashed(&t), title, why, &t)
            .when(off == AskingOff::Stopped, |it| {
                it.child(resume_all("teammates-resume-all", handle))
            })
            .into_any_element()
    });
    let folds = !unfolded && asks.teammates.len() > FOLDED + 1;
    let shown = if folds { FOLDED } else { asks.teammates.len() };
    let rows = asks.teammates.iter().take(shown).map(|tm| {
        let member_asks: Vec<&TeammateAsk> = asks
            .asks
            .iter()
            .filter(|ask| ask.by.member == tm.person.member)
            .collect();
        let open = open_teammates.contains(&tm.person.member);
        teammate_group_row(bench, agent, tm, &member_asks, open, handle, cx)
    });
    let count = asks.teammates.len();
    div()
        .child(cap(t!("Asked by teammates"), count, &t, cx).children(pause_all))
        .child(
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
                        more("tasks-more-teammates", asks.teammates.len() - FOLDED, &t).clicks(
                            move |_, _, cx| {
                                let _ = handle.update(cx, |bench, cx| {
                                    bench.desks.update(cx, |desks, _| {
                                        let view =
                                            desks.task_views.entry(agent.clone()).or_default();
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

fn resume_all(key: &str, handle: &WeakEntity<Workbench>) -> ui::Button {
    let handle = handle.clone();
    ui::Button::new(
        SharedString::from(key.to_owned()),
        t!("Resume all"),
        ui::Variant::Outline,
    )
    .sized(20., 7., theme::TEXT_2XS_H)
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        let _ = handle.update(cx, |bench, cx| set_asking(bench, None, false, cx));
    })
}

fn first_name(name: &str) -> &str {
    name.split_whitespace()
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(name)
}

fn teammate_group_row(
    bench: &Workbench,
    agent: &str,
    tm: &TeammateTrust,
    member_asks: &[&TeammateAsk],
    open: bool,
    handle: &WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let member = tm.person.member.clone();
    let expandable = !member_asks.is_empty();
    let id = format!("teammate-group-{}", tm.person.member);
    let first = first_name(&tm.person.name).to_owned();

    let (subtitle, subtitle_color) = match tm.state {
        TeammateTrustState::Pending => (
            t!(
                "Requested access · {age}",
                age = ui::time::age(tm.updated_at)
            ),
            t.warn,
        ),
        TeammateTrustState::Allowed => {
            let count_label = match member_asks.len() {
                0 => t!("Allowed").to_owned(),
                1 => t!("1 ask").to_owned(),
                n => t!("{count} asks", count = n),
            };
            let text = match tm
                .last_asked_at
                .or_else(|| member_asks.first().map(|a| a.at))
            {
                Some(at) => {
                    let age = ui::time::age(at);
                    if age == "now" {
                        t!("{count} · just now", count = count_label)
                    } else {
                        t!("{count} · {age} ago", count = count_label, age = age)
                    }
                }
                None => count_label,
            };
            (text, t.text_tertiary)
        }
        TeammateTrustState::Revoked => {
            let text = match member_asks.len() {
                0 => t!("Revoked").to_owned(),
                1 => t!("Revoked · 1 past ask").to_owned(),
                n => t!("Revoked · {count} past asks", count = n),
            };
            (text, t.warn)
        }
    };

    let controls: AnyElement = match tm.state {
        TeammateTrustState::Pending => {
            let decline_handle = handle.clone();
            let allow_handle = handle.clone();
            let decline_org = tm.org.clone();
            let allow_org = tm.org.clone();
            let decline_member = tm.person.member.clone();
            let allow_member = tm.person.member.clone();
            let decline_name = tm.person.name.clone();
            let allow_name = tm.person.name.clone();
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    ui::Button::new(
                        SharedString::from(format!("{id}-decline")),
                        t!("Decline"),
                        ui::Variant::Ghost,
                    )
                    .sized(20., 7., theme::TEXT_2XS_H)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = decline_handle.update(cx, |bench, cx| {
                            set_teammate_trust(
                                bench,
                                Some(decline_org.clone()),
                                decline_member.clone(),
                                decline_name.clone(),
                                false,
                                cx,
                            )
                        });
                    }),
                )
                .child(
                    ui::Button::new(
                        SharedString::from(format!("{id}-allow")),
                        t!("Allow"),
                        ui::Variant::Primary,
                    )
                    .sized(20., 8., theme::TEXT_2XS_H)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = allow_handle.update(cx, |bench, cx| {
                            set_teammate_trust(
                                bench,
                                Some(allow_org.clone()),
                                allow_member.clone(),
                                allow_name.clone(),
                                true,
                                cx,
                            )
                        });
                    }),
                )
                .into_any_element()
        }
        TeammateTrustState::Allowed => {
            let handle = handle.clone();
            let org = tm.org.clone();
            let member = tm.person.member.clone();
            let name = tm.person.name.clone();
            ui::Button::new(
                SharedString::from(format!("{id}-revoke")),
                t!("Revoke"),
                ui::Variant::Outline,
            )
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let _ = handle.update(cx, |bench, cx| {
                    set_teammate_trust(
                        bench,
                        Some(org.clone()),
                        member.clone(),
                        name.clone(),
                        false,
                        cx,
                    )
                });
            })
            .into_any_element()
        }
        TeammateTrustState::Revoked => {
            let handle = handle.clone();
            let org = tm.org.clone();
            let member = tm.person.member.clone();
            let name = tm.person.name.clone();
            ui::Button::new(
                SharedString::from(format!("{id}-allow")),
                t!("Allow"),
                ui::Variant::Outline,
            )
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let _ = handle.update(cx, |bench, cx| {
                    set_teammate_trust(
                        bench,
                        Some(org.clone()),
                        member.clone(),
                        name.clone(),
                        true,
                        cx,
                    )
                });
            })
            .into_any_element()
        }
    };

    let toggles = {
        let (handle, agent, member) = (handle.clone(), agent.to_owned(), member.clone());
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
        .when(expandable, |row| {
            row.cursor_pointer()
                .when(!open, |row| row.hover(|it| it.bg(t.surface_hover)))
                .clicks(toggles)
        })
        .child(if expandable {
            crate::motion::turn(
                format!("{id}-chev"),
                crate::motion::fold_angle(open),
                crate::motion::DETAIL_FOLD,
                ui::icon(Icon::Chevron, 10.).text_color(t.text_disabled),
            )
            .into_any_element()
        } else {
            div().w(px(10.)).flex_none().into_any_element()
        })
        .child(face(&tm.person, 18., &bench.asks, cx))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(tm.person.name.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(theme::TEXT_XS))
                .text_color(subtitle_color)
                .child(subtitle),
        )
        .child(controls);

    let pending_question = (tm.state == TeammateTrustState::Pending)
        .then_some(tm.first_question.as_deref())
        .flatten()
        .filter(|q| !q.is_empty());

    if (!open || !expandable) && pending_question.is_none() {
        return head.into_any_element();
    }

    let nested = (open && expandable).then(|| {
        div()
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
            }))
    });

    div()
        .flex()
        .flex_col()
        .rounded(px(5.))
        .when(open && expandable, |card| card.bg(t.surface_hover))
        .child(head)
        .when_some(pending_question, |card, question| {
            card.child(
                div()
                    .pl(px(43.))
                    .pr(px(8.))
                    .pb(px(8.))
                    .text_size(theme::ui_text(theme::TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(t!(
                        "{who}'s first question: “{q}”",
                        who = first,
                        q = question
                    )),
            )
        })
        .children(nested)
        .into_any_element()
}

fn set_teammate_trust(
    bench: &mut Workbench,
    org: Option<String>,
    member: String,
    name: String,
    allow: bool,
    cx: &mut Context<Workbench>,
) {
    let first = first_name(&name).to_owned();
    let asked = Target::here(&bench.asks).request_typed::<call::SetTeammateAskTrust>(
        SetTeammateAskTrustParams {
            org,
            member,
            allow,
            name: Some(name),
        },
    );
    bench.report(
        asked,
        t!("Could not update teammate access"),
        move |bench, _, cx| {
            let done = if allow {
                t!("Allowed {name}", name = first)
            } else {
                t!("Revoked {name}", name = first)
            };
            bench.notify(toast::success(done), cx);
            reread(bench);
        },
        cx,
    );
}

fn set_asking(
    bench: &mut Workbench,
    member: Option<String>,
    stop: bool,
    cx: &mut Context<Workbench>,
) {
    let Some(project) = folder(bench) else {
        return;
    };
    let asked = (bench.target()).request_typed::<call::TeammateAsking>(TeammateAskingParams {
        project,
        member,
        stop,
    });
    bench.report(
        asked,
        t!("Asking was not changed"),
        move |bench, _, cx| {
            let done = if stop { t!("Paused") } else { t!("Resumed") };
            bench.notify(toast::success(done), cx);
            reread(bench);
        },
        cx,
    );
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

fn checks_words(checks: Option<PullChecks>, pull: bool) -> Option<&'static str> {
    Some(match (checks?, pull) {
        (PullChecks::Pending, true) => t!("checks running"),
        (PullChecks::Passing, true) => t!("checks passed"),
        (PullChecks::Failing, true) => t!("checks failed"),
        (PullChecks::Pending, false) => t!("CI running"),
        (PullChecks::Passing, false) => t!("CI green"),
        (PullChecks::Failing, false) => t!("CI red"),
    })
}

/// The muted line beside a row's title, saying what the core checked of it.
pub(crate) fn fact_words(row: &TaskRow) -> String {
    if let Some(dropped) = &row.dropped {
        return match &dropped.instead {
            Some(instead) => t!("superseded by {title}", title = instead),
            None => dropped.why.clone(),
        };
    }
    let with = |head: String, checks: Option<&str>| match checks {
        Some(checks) => format!("{head} · {checks}"),
        None => head,
    };
    match &row.fact {
        None => String::new(),
        Some(TaskFact::Landed { sha, checks }) => with(
            t!("landed {sha}", sha = sha.get(..7).unwrap_or(sha)),
            checks_words(*checks, false),
        ),
        Some(TaskFact::Pull { number, checks }) => with(
            t!("PR #{number}", number = number),
            checks_words(*checks, true),
        ),
        Some(TaskFact::Commits { count, checks }) => with(
            match count {
                1 => t!("1 commit").to_owned(),
                count => t!("{count} commits", count = count),
            },
            checks_words(*checks, false),
        ),
        Some(TaskFact::NoCommits) => t!("no commits yet").to_owned(),
        Some(TaskFact::NobodySince { at }) => {
            t!("nobody since {time}", time = ui::time::clock(*at))
        }
        Some(TaskFact::Call {
            choices,
            page,
            pictures,
            ..
        }) => {
            let mut parts = Vec::new();
            if *page {
                parts.push(t!("artifact").to_owned());
            }
            match (pictures, choices) {
                (0, 0) => {}
                (0, 1) => parts.push(t!("1 choice").to_owned()),
                (0, choices) => parts.push(t!("{count} choices", count = choices)),
                (1, _) => parts.push(t!("1 picture").to_owned()),
                (pictures, _) => parts.push(t!("{count} pictures", count = pictures)),
            }
            parts.join(" · ")
        }
    }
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
pub(crate) fn face(
    person: &Teammate,
    size: f32,
    asks: &UnboundedSender<Ask>,
    cx: &App,
) -> AnyElement {
    match &person.picture {
        Some(url) => gpui_kit::img(
            Picture::Remote(Remote::new(url.clone(), asks.clone())).source_at(px(size)),
        )
        .size(px(size))
        .flex_none()
        .rounded_full()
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
        result: None,
        depends_on: None,
        parent: None,
        undrop: false,
        opened: false,
    }
}

fn folder(bench: &Workbench) -> Option<String> {
    (bench.project()).map(|project| project.path.to_string_lossy().into_owned())
}

/// Opens what a row stands for: a call on the Calls page, a task the person asked on its sheet,
/// else the chat of the agent holding it. Finished work counts as opened from then on.
pub(crate) fn open(bench: &mut Workbench, agent: &str, row: &TaskRow, cx: &mut Context<Workbench>) {
    let id = match &row.of {
        TaskOf::Call { id } => return bench.open_in_asks(id, agent, cx),
        TaskOf::Task { id } => *id,
    };
    if matches!(row.section, TaskSection::Finished | TaskSection::Verified) {
        if let Some(project) = folder(bench) {
            (bench.target()).call_typed::<call::BoardUpdate>(BoardUpdateParams {
                opened: true,
                ..update(project, id)
            });
        }
    }
    if row.asked {
        if let Some(project) = bench.project() {
            let (project, folder) = (
                project.id.clone(),
                project.path.to_string_lossy().into_owned(),
            );
            return bench.open_sheet(project, folder, id, cx);
        }
    }
    if let Some(holder) = &row.holder {
        bench.open_agent(&holder.agent_id, cx);
    }
}
