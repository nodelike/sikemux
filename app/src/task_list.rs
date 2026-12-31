//! The project's task list as the core sends it, and what teammates sharing the project asked of
//! its agents. The Work page (`crate::work`) draws the tasks themselves.

use std::collections::HashSet;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled, WeakEntity,
};
use sikemux_calls::board::{BoardParams, BoardUpdateParams, TeammateAskingParams};
use sikemux_calls::call;
use sikemux_calls::peer_a2a::SetTeammateA2ATrustParams;
use sikemux_view::peer_a2a::{A2AThreadSummary, A2ATrustLevel, A2ATrustPosture};
use sikemux_view::task_list::{
    AskingOff, ProjectTasks, SharedBy, TaskOf, TaskSection, TeammateAsk, TeammateAsks,
};
use sikemux_view::teammates::{Teammate, TeammateTrust, TeammateTrustState};

use crate::core::{Asks, Target};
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
    let threads = crate::chat::team_thread::on_project(bench, &list.project, cx);
    let asks = (list.asked.is_some() || !threads.is_empty())
        .then(|| teammates(bench, agent, list.asked.as_ref(), &threads, handle, cx));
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

/// The project's Team section: threads where teammates' agents work with the person's, then each
/// teammate who asked or wants to reach this project's agents, with how far they may.
fn teammates(
    bench: &Workbench,
    agent: &str,
    asks: Option<&TeammateAsks>,
    threads: &[&A2AThreadSummary],
    handle: &WeakEntity<Workbench>,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx).clone();
    let view = bench.desks.read(cx).task_views.get(agent);
    let unfolded = view.is_some_and(|view| view.teammates_unfolded);
    let none = HashSet::new();
    let open_teammates = view.map_or(&none, |view| &view.open_teammates);
    let people: &[TeammateTrust] = asks.map_or(&[], |asks| &asks.teammates);
    let pause = asks.filter(|asks| asks.off.is_none()).map(|_| {
        let handle = handle.clone();
        ui::Button::new("teammates-pause", t!("Pause"), ui::Variant::Ghost)
            .sized(20., 7., theme::TEXT_2XS_H)
            .tooltip(t!("Teammates' agents stop reaching yours on this project"))
            .on_click(move |_, _, cx| {
                let _ = handle.update(cx, |bench, cx| set_asking(bench, None, true, cx));
            })
    });
    let off = asks.and_then(|asks| asks.off).map(|off| {
        let (title, why) = match off {
            AskingOff::Stopped => (
                t!("Paused on this project"),
                t!("teammates' agents get the board's facts only"),
            ),
            AskingOff::Unpaid => (t!("Team is off"), t!("the org's Team plan is unpaid")),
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
    let folds = !unfolded && people.len() > FOLDED + 1;
    let shown = if folds { FOLDED } else { people.len() };
    let thread_rows = (threads.iter())
        .map(|thread| crate::chat::team_thread::row(bench, agent, thread, handle, cx));
    let rows = people.iter().take(shown).map(|tm| {
        let member_asks: Vec<&TeammateAsk> = (asks.iter())
            .flat_map(|asks| asks.asks.iter())
            .filter(|ask| ask.by.member == tm.person.member)
            .collect();
        let open = open_teammates.contains(&tm.person.member);
        teammate_group_row(bench, agent, tm, &member_asks, open, handle, cx)
    });
    let count = (!people.is_empty()).then_some(people.len());
    div()
        .child(cap(t!("Team"), count, &t, cx).children(pause))
        .child(
            div()
                .mt(px(6.))
                .mx(px(-6.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(off)
                .children(thread_rows)
                .children(rows)
                .when(folds, |it| {
                    let handle = handle.clone();
                    let agent = agent.to_owned();
                    it.child(
                        more("tasks-more-teammates", people.len() - FOLDED, &t).clicks(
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
        t!("Resume"),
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

    let reach = reach_of(bench, &tm.org, &tm.person.member, tm.state);
    let (subtitle, subtitle_color) = match reach.posture {
        A2ATrustPosture::Pending => (
            t!(
                "Requested access · {age}",
                age = ui::time::age(tm.updated_at)
            ),
            t.warn,
        ),
        _ => {
            let count = match member_asks.len() {
                0 => None,
                1 => Some(t!("1 ask").to_owned()),
                n => Some(t!("{count} asks", count = n)),
            };
            let at = (tm.last_asked_at).or_else(|| member_asks.first().map(|ask| ask.at));
            let asked = count.map(|count| match at.map(ui::time::age) {
                Some(age) if age == "now" => t!("{count} · just now", count = count),
                Some(age) => t!("{count} · {age} ago", count = count, age = age),
                None => count,
            });
            let text = match (asked, reach.note()) {
                (Some(asked), Some(note)) => format!("{asked} · {note}"),
                (Some(asked), None) => asked,
                (None, Some(note)) => note.to_owned(),
                (None, None) => String::new(),
            };
            (text, t.text_tertiary)
        }
    };
    let controls = posture_controls(&id, &tm.person, &reach, handle);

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

/// How far a teammate's agents may reach the person's, as the core keeps it.
pub(crate) struct Reach {
    pub(crate) org: String,
    pub(crate) posture: A2ATrustPosture,
    pub(crate) ceiling: Option<A2ATrustLevel>,
    pub(crate) org_allows: bool,
}

impl Reach {
    /// What the ladder alone does not say.
    pub(crate) fn note(&self) -> Option<&'static str> {
        match self.posture {
            _ if !self.org_allows => Some(t!("Off by org policy")),
            A2ATrustPosture::Paused => Some(t!("Paused")),
            A2ATrustPosture::Allowed { level } if self.ceiling.is_some_and(|cap| cap < level) => {
                Some(t!("Limited by your org"))
            }
            _ => None,
        }
    }
}

const LEVELS: [A2ATrustLevel; 3] = [
    A2ATrustLevel::PullOnly,
    A2ATrustLevel::DirectChief,
    A2ATrustLevel::DirectWorker,
];

fn rung_names() -> [&'static str; 4] {
    [
        t!("Off"),
        t!("Manual"),
        t!("Active"),
        t!("Active + Workers"),
    ]
}

fn rung_tips() -> Vec<SharedString> {
    vec![
        t!("Their agents can't reach yours").into(),
        t!("Their agents' messages wait until yours pick them up").into(),
        t!("Their agents can wake @Chief on shared projects").into(),
        t!("Their agents can also talk to @Chief's workers").into(),
    ]
}

/// The rung `posture` stands on; a paused teammate stands on none, so Off can still be chosen.
fn rung_of(posture: A2ATrustPosture) -> Option<usize> {
    match posture {
        A2ATrustPosture::Allowed { level } => {
            Some(1 + LEVELS.iter().position(|it| *it == level).unwrap_or(0))
        }
        A2ATrustPosture::Pending | A2ATrustPosture::Revoked => Some(0),
        A2ATrustPosture::Paused => None,
    }
}

fn rung_name(posture: A2ATrustPosture) -> &'static str {
    (rung_of(posture).and_then(|rung| rung_names().get(rung).copied()))
        .unwrap_or_else(|| t!("Paused"))
}

fn posture_at(rung: usize) -> A2ATrustPosture {
    match rung.checked_sub(1).and_then(|at| LEVELS.get(at)) {
        Some(level) => A2ATrustPosture::Allowed { level: *level },
        None => A2ATrustPosture::Revoked,
    }
}

/// Teammate `member` of org `org`'s reach, from the trust list once the core sent it, else from
/// what the project's list says of them.
pub(crate) fn reach_of(
    bench: &Workbench,
    org: &str,
    member: &str,
    state: TeammateTrustState,
) -> Reach {
    let entry = (bench.feeds.this.team_trust.iter())
        .filter(|entry| entry.member == member)
        .max_by_key(|entry| {
            let same_org = entry.org_id == org || entry.org_slug.as_deref() == Some(org);
            (same_org, entry.updated_at)
        });
    match entry {
        Some(entry) => Reach {
            org: entry.org_id.clone(),
            posture: entry.posture,
            ceiling: entry.org_max_level,
            org_allows: entry.org_a2a_enabled,
        },
        None => Reach {
            org: org.to_owned(),
            posture: match state {
                TeammateTrustState::Pending => A2ATrustPosture::Pending,
                TeammateTrustState::Allowed => A2ATrustPosture::Allowed {
                    level: A2ATrustLevel::PullOnly,
                },
                TeammateTrustState::Revoked => A2ATrustPosture::Revoked,
            },
            ceiling: None,
            org_allows: true,
        },
    }
}

/// Decline and Allow while `person` waits for access, else the ladder of how far their agents
/// may reach the person's.
pub(crate) fn posture_controls(
    key: &str,
    person: &Teammate,
    reach: &Reach,
    handle: &WeakEntity<Workbench>,
) -> AnyElement {
    let choose = {
        let (handle, org, member, name) = (
            handle.clone(),
            reach.org.clone(),
            person.member.clone(),
            person.name.clone(),
        );
        let ceiling = reach.ceiling;
        move |posture: A2ATrustPosture, cx: &mut App| {
            let _ = handle.update(cx, |bench, cx| {
                set_posture(bench, &org, &member, &name, posture, ceiling, cx)
            });
        }
    };
    if reach.posture == A2ATrustPosture::Pending {
        let allow = choose.clone();
        return div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                ui::Button::new(
                    SharedString::from(format!("{key}-decline")),
                    t!("Decline"),
                    ui::Variant::Ghost,
                )
                .sized(20., 7., theme::TEXT_2XS_H)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    choose(A2ATrustPosture::Revoked, cx);
                }),
            )
            .child(
                ui::Button::new(
                    SharedString::from(format!("{key}-allow")),
                    t!("Allow"),
                    ui::Variant::Primary,
                )
                .sized(20., 8., theme::TEXT_2XS_H)
                .tooltip(t!("Allow as Manual: their agents' messages wait for yours"))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    allow(posture_at(1), cx);
                }),
            )
            .into_any_element();
    }
    let at = rung_of(reach.posture);
    let words = (rung_names().into_iter())
        .map(|word| (SharedString::from(word), None))
        .collect();
    div()
        .flex_none()
        .child(
            ui::Segmented::words(
                SharedString::from(format!("{key}-reach")),
                words,
                at.unwrap_or(usize::MAX),
            )
            .tips(rung_tips())
            .disabled_because((!reach.org_allows).then_some(t!("Off by org policy")))
            .on_select(move |rung, _, cx| {
                if Some(*rung) != at {
                    choose(posture_at(*rung), cx);
                }
            }),
        )
        .into_any_element()
}

/// Sets how far teammate `member`'s agents may reach the person's, within their org's ceiling.
pub(crate) fn set_posture(
    bench: &mut Workbench,
    org: &str,
    member: &str,
    name: &str,
    posture: A2ATrustPosture,
    ceiling: Option<A2ATrustLevel>,
    cx: &mut Context<Workbench>,
) {
    if let (A2ATrustPosture::Allowed { level }, Some(cap)) = (posture, ceiling) {
        if level > cap {
            let most = rung_name(A2ATrustPosture::Allowed { level: cap });
            bench.notify(
                toast::info(t!("Your org allows up to {rung}", rung = most)),
                cx,
            );
            return;
        }
    }
    let first = first_name(name).to_owned();
    let asked = Target::here(&bench.asks).request_typed::<call::SetTeammateA2ATrust>(
        SetTeammateA2ATrustParams {
            org_id: org.to_owned(),
            member: member.to_owned(),
            name: Some(name.to_owned()),
            posture,
        },
    );
    bench.report(
        asked,
        t!("Could not change teammate access"),
        move |bench, entry, cx| {
            let rung = rung_name(entry.posture);
            bench.notify(toast::success(format!("{first}: {rung}")), cx);
            let trust = &mut bench.feeds.this.team_trust;
            trust.retain(|it| !(it.org_id == entry.org_id && it.member == entry.member));
            trust.push(entry);
            reread(bench);
            crate::settings::team_changed(bench, cx);
            bench.parts.redraw_stage(cx);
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

fn folder(bench: &Workbench) -> Option<String> {
    (bench.project()).map(|project| project.path.to_string_lossy().into_owned())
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
