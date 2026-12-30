//! Team threads: a teammate's agent and the person's working together in a session of its own.
//! The desk pane shows that session's chat and steers it; the composer's pill says what is on.

use std::cmp::Reverse;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, AppContext, Context, Entity, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, StyleRefinement,
    Styled, Subscription, WeakEntity, Window,
};
use sikemux_calls::call;
use sikemux_calls::peer_a2a::{A2AThreadControlParams, A2AThreadReplyParams, A2AThreadStopParams};
use sikemux_view::calls::PersonCall;
use sikemux_view::peer_a2a::{A2AThreadAction, A2AThreadState, A2AThreadSummary};
use sikemux_view::teammates::Teammate;
use sikemux_view::workspace::AgentFace;
use sikemux_wire::protocol::AgentGroup;

use super::composer::{Act, Composer};
use super::questions::{questions, Question};
use super::Chat;
use crate::agents::rows::AgentRow;
use crate::core::{ChatAsk, Target};
use crate::desk::DeskItem;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_2, SPACE_3, SPACE_4, TEXT_2XS_H, TEXT_SM, TEXT_XS};
use crate::toast;
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

/// How many lines the reply box grows to before it scrolls.
const STEER_LINES: usize = 6;

/// What an open team thread keeps between draws: the session chat it holds and its reply box.
pub(crate) struct Open {
    session: Option<String>,
    provider: String,
    reply: Entity<TextareaState>,
    _sending: Subscription,
}

impl Open {
    pub(crate) fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }
}

/// The mark a team thread's session wears, as an agent of the rail wears its own.
#[derive(Clone, PartialEq)]
pub(crate) struct SessionMark {
    id: String,
    provider: Option<String>,
    face: Option<AgentFace>,
    group: AgentGroup,
}

impl SessionMark {
    /// Its face, or the mark of its CLI, `cli` while the session rests, `size` across.
    pub(crate) fn draw(&self, cli: &str, size: f32, cx: &App) -> AnyElement {
        let provider = self.provider.as_deref().unwrap_or(cli);
        ui::agent_mark(&self.id, provider, self.face.as_ref(), self.group, size, cx)
    }
}

/// The mark of agent `id` when it is a team thread's session.
pub(crate) fn session_mark(bench: &Workbench, id: &str, cx: &App) -> Option<SessionMark> {
    let thread =
        (threads(bench).iter()).find(|thread| thread.session_agent_id.as_deref() == Some(id))?;
    Some(SessionMark {
        id: id.to_owned(),
        provider: thread.session_provider.clone(),
        face: thread.session_face.clone(),
        group: match standing(bench, thread, cx) {
            Standing::NeedsYou => AgentGroup::Blocked,
            Standing::Running => AgentGroup::Working,
            Standing::Waiting | Standing::Paused | Standing::Done => AgentGroup::Idle,
        },
    })
}

/// Puts each open team thread's mark on its session's chat, drawing again those that changed.
pub(crate) fn mark_sessions(bench: &Workbench, cx: &mut Context<Workbench>) {
    for session in bench.chats.team.values().filter_map(Open::session) {
        let (Some(chat), Some(mark)) = (
            bench.chats.open.get(session),
            session_mark(bench, session, cx),
        ) else {
            continue;
        };
        if (chat.activity_line).update(cx, |line, cx| line.wear_session(mark, cx)) {
            bench.redraw_chat(session, cx);
        }
    }
}

/// How a team thread stands, in the words the Work list uses.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Standing {
    NeedsYou,
    Running,
    Waiting,
    Paused,
    Done,
}

impl Standing {
    fn label(self) -> &'static str {
        match self {
            Standing::NeedsYou => t!("Needs you"),
            Standing::Running => t!("Running"),
            Standing::Waiting => t!("Waiting"),
            Standing::Paused => t!("Paused"),
            Standing::Done => t!("Done"),
        }
    }

    fn tint(self, t: &Tokens) -> Hsla {
        match self {
            Standing::NeedsYou => t.warn,
            Standing::Running => t.text_secondary,
            Standing::Waiting | Standing::Paused | Standing::Done => t.text_tertiary,
        }
    }
}

pub(crate) fn threads(bench: &Workbench) -> &[A2AThreadSummary] {
    &bench.feeds.this.team_threads
}

fn thread<'a>(bench: &'a Workbench, id: &str) -> Option<&'a A2AThreadSummary> {
    threads(bench).iter().find(|thread| thread.thread_id == id)
}

/// The teammate's name as their org gives it; never their member id, which can be an address.
fn name(thread: &A2AThreadSummary) -> String {
    (thread.peer_name.as_deref().map(str::trim))
        .filter(|name| !name.is_empty() && !name.contains('@'))
        .map_or_else(|| t!("Teammate").to_owned(), str::to_owned)
}

fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

fn person(thread: &A2AThreadSummary) -> Teammate {
    Teammate {
        member: thread.peer_member.clone(),
        name: name(thread),
        picture: None,
        you: false,
    }
}

fn same_folder(one: &str, other: &str) -> bool {
    one.trim_end_matches('/') == other.trim_end_matches('/')
}

/// The open team threads on project `folder`, what needs the person first, then the newest.
pub(crate) fn on_project<'a>(
    bench: &'a Workbench,
    folder: &str,
    cx: &App,
) -> Vec<&'a A2AThreadSummary> {
    let mut shown: Vec<&A2AThreadSummary> = threads(bench)
        .iter()
        .filter(|thread| thread.state != A2AThreadState::Closed)
        .filter(|thread| same_folder(&thread.bound_folder, folder))
        .collect();
    sikemux_base::sort::by_key(&mut shown, |thread| {
        (standing(bench, thread, cx), Reverse(thread.updated_at))
    });
    shown
}

/// The call the thread's session waits on the person with.
fn call_of<'a>(
    bench: &'a Workbench,
    thread: &A2AThreadSummary,
    cx: &App,
) -> Option<&'a PersonCall> {
    bench.waiting_call(&Place::This, thread.session_agent_id.as_deref()?, cx)
}

fn standing(bench: &Workbench, thread: &A2AThreadSummary, cx: &App) -> Standing {
    let asks_person = thread.session_agent_id.as_deref().is_some_and(|agent| {
        (bench.feeds.questions_outside_calls()).any(|question| question.asks(agent))
    }) || call_of(bench, thread, cx).is_some();
    match thread.state {
        A2AThreadState::Closed => Standing::Done,
        A2AThreadState::Escalated => Standing::NeedsYou,
        _ if asks_person => Standing::NeedsYou,
        A2AThreadState::Paused => Standing::Paused,
        A2AThreadState::Active if thread.running => Standing::Running,
        A2AThreadState::Active => Standing::Waiting,
    }
}

/// The composer's pill while team threads are open on the chat's project; it opens the one
/// that matters most on the chat's desk.
pub(super) fn pill(
    bench: &Workbench,
    agent: &AgentRow,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let folder = crate::calls::project_of(bench, &agent.id)?;
    let shown = on_project(bench, &folder, cx);
    let lead = *shown.first()?;
    let t = Tokens::get(cx).clone();
    let lead_standing = standing(bench, lead, cx);
    let needing = shown
        .iter()
        .filter(|thread| standing(bench, thread, cx) == Standing::NeedsYou)
        .count();
    let running = shown.iter().any(|thread| thread.running);
    let label = match (shown.len(), needing) {
        (1, _) => format!(
            "{} · {}",
            first_name(&name(lead)),
            lead_standing.label().to_lowercase()
        ),
        (count, 0) => t!("{count} team threads", count = count),
        (count, 1) => t!("{count} team threads · 1 needs you", count = count),
        (count, need) => t!(
            "{count} team threads · {need} need you",
            count = count,
            need = need
        ),
    };
    let ink = if needing > 0 { t.warn } else { t.text_tertiary };
    let hover_ink = t.text_primary;
    let (desk, id) = (agent.id.clone(), lead.thread_id.clone());
    Some(
        div()
            .id(SharedString::from(format!("composer-team-{}", agent.id)))
            .role(Role::Button)
            .aria_label(SharedString::from(label.clone()))
            .flex_none()
            .h(px(24.))
            .flex()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(ink)
            .hover(move |style| style.text_color(hover_ink))
            .tooltip(ui::tooltip(t!("Open the team thread")))
            .child(crate::task_list::face(&person(lead), 13., &bench.asks, cx))
            .child(label)
            .when(running, |pill| {
                pill.child(ui::working(10., t.text_tertiary))
            })
            .clicks(cx.listener(move |bench, _, window, cx| {
                open(bench, &desk, &id, window, cx);
            }))
            .into_any_element(),
    )
}

/// Team thread `thread` as a row of the Work view's Team section; it opens on agent `desk`'s desk.
pub(crate) fn row(
    bench: &Workbench,
    desk: &str,
    thread: &A2AThreadSummary,
    handle: &WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let now = standing(bench, thread, cx);
    let title = t!("{name}'s agent", name = first_name(&name(thread)));
    let (handle, desk, id) = (handle.clone(), desk.to_owned(), thread.thread_id.clone());
    div()
        .id(SharedString::from(format!(
            "team-thread-row-{}",
            thread.thread_id
        )))
        .role(Role::Button)
        .aria_label(SharedString::from(format!("{title}, {}", now.label())))
        .test_support()
        .h(px(34.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(px(5.))
        .cursor_pointer()
        .hover(|row| row.bg(t.surface_hover))
        .text_size(theme::ui_text(TEXT_SM))
        .whitespace_nowrap()
        .child(ui::icon(Icon::Message, 10.).text_color(t.text_disabled))
        .child(crate::task_list::face(
            &person(thread),
            18.,
            &bench.asks,
            cx,
        ))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(title),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .font_features(theme::tabular())
                .child(t!(
                    "Turn {turn} of {max} · {age}",
                    turn = thread.turns_seen,
                    max = thread.max_turns,
                    age = ui::time::age(thread.updated_at)
                )),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(now.tint(&t))
                .when(now == Standing::Running, |it| {
                    it.child(ui::working(10., t.text_tertiary))
                })
                .child(now.label()),
        )
        .clicks(move |_, window, cx| {
            let _ = handle.update(cx, |bench, cx| open(bench, &desk, &id, window, cx));
        })
        .into_any_element()
}

/// Opens team thread `id` in front on agent `desk`'s desk, holding its session's chat.
pub(crate) fn open(
    bench: &mut Workbench,
    desk: &str,
    id: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if !bench.chats.team.contains_key(id) {
        let reply = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, STEER_LINES)
                .submit_on_enter(true)
                .placeholder(t!("Steer this thread"))
        });
        let sends = id.to_owned();
        let sending = cx.subscribe_in(&reply, window, move |bench, _, event, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = event {
                send(bench, &sends, window, cx);
            }
        });
        let provider = (thread(bench, id).and_then(|thread| thread.session_provider.clone()))
            .or_else(|| Some(bench.agent_by_id(desk)?.provider))
            .unwrap_or_else(|| "claude".into());
        bench.chats.team.insert(
            id.to_owned(),
            Open {
                session: None,
                provider,
                reply,
                _sending: sending,
            },
        );
    }
    hold_session(bench, id, cx);
    mark_sessions(bench, cx);
    bench.put_on_desk(desk, DeskItem::TeamThread(id.to_owned()), true, cx);
    bench.parts.redraw_stage(cx);
}

/// Keeps the live session of open team thread `id` attached so its turns stream in.
fn hold_session(bench: &mut Workbench, id: &str, cx: &mut Context<Workbench>) {
    let (live, runs) = thread(bench, id)
        .filter(|thread| !thread.session_evicted)
        .map(|thread| {
            (
                thread.session_agent_id.clone(),
                thread.session_provider.clone(),
            )
        })
        .unwrap_or_default();
    let Some(open) = bench.chats.team.get_mut(id) else {
        return;
    };
    if let Some(runs) = runs {
        open.provider = runs;
    }
    if open.session == live
        && live
            .as_ref()
            .is_none_or(|agent| bench.chats.open.contains_key(agent))
    {
        return;
    }
    let (was, provider) = (
        std::mem::replace(&mut open.session, live.clone()),
        open.provider.clone(),
    );
    if let Some(was) = was.filter(|was| Some(was) != live.as_ref()) {
        let_go(bench, &was);
    }
    let Some(agent) = live else {
        return;
    };
    if let Some(chat) = bench.chats.open.get_mut(&agent) {
        if std::mem::take(&mut chat.resting) {
            let since = chat.resume_mark();
            bench.ask_chat(ChatAsk::Attach { agent, since });
        }
        return;
    }
    let mut chat = Chat::new(
        agent.clone(),
        &provider,
        cx.weak_entity(),
        Target::here(&bench.asks),
        bench.calls.clone(),
        bench.vault_cards.signal(),
        cx,
    );
    chat.rescale(bench.preferences().chat_text_scale as f32, cx);
    chat.said = true;
    bench.chats.open.insert(agent.clone(), chat);
    bench.ask_chat(ChatAsk::Attach { agent, since: None });
}

/// Lets session chat `agent` go once no open team thread holds it and no tab shows it.
fn let_go(bench: &mut Workbench, agent: &str) {
    if bench.chats.held_by_team(agent) || bench.ids_on_stage().iter().any(|shown| shown == agent) {
        return;
    }
    bench.chats.forget(agent);
    if bench.chats.open.remove(agent).is_some() {
        bench.ask_chat(ChatAsk::Detach {
            agent: agent.to_owned(),
        });
    }
}

/// Follows the core's list: an open thread whose session woke, moved or rested.
pub(crate) fn threads_changed(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let open: Vec<String> = bench.chats.team.keys().cloned().collect();
    for id in open {
        hold_session(bench, &id, cx);
    }
    mark_sessions(bench, cx);
}

/// Lets go of the open team threads no desk holds any more.
pub(crate) fn release(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let desks = bench.desks.read(cx);
    let gone: Vec<String> = (bench.chats.team.keys())
        .filter(|id| !desks.holds_team_thread(id))
        .cloned()
        .collect();
    for id in gone {
        if let Some(session) = bench.chats.team.remove(&id).and_then(|open| open.session) {
            let_go(bench, &session);
        }
    }
}

pub(crate) fn tab(
    bench: &Workbench,
    id: &str,
    cx: &mut Context<Workbench>,
) -> (AnyElement, String) {
    match thread(bench, id) {
        Some(thread) => (
            crate::task_list::face(&person(thread), 13., &bench.asks, cx),
            first_name(&name(thread)).to_owned(),
        ),
        None => (
            ui::icon(Icon::Users, 13.)
                .text_color(Tokens::get(cx).text_secondary)
                .into_any_element(),
            t!("Team thread").to_owned(),
        ),
    }
}

fn keep(bench: &mut Workbench, summary: A2AThreadSummary, cx: &mut Context<Workbench>) {
    let threads = &mut bench.feeds.this.team_threads;
    threads.retain(|thread| thread.thread_id != summary.thread_id);
    if summary.state != A2AThreadState::Closed {
        threads.push(summary);
    }
    bench.parts.redraw_stage(cx);
}

fn control(bench: &mut Workbench, id: &str, action: A2AThreadAction, cx: &mut Context<Workbench>) {
    let asked =
        Target::here(&bench.asks).request_typed::<call::A2AThreadControl>(A2AThreadControlParams {
            thread_id: id.to_owned(),
            action,
        });
    bench.report(
        asked,
        t!("The team thread did not change"),
        move |bench, summary, cx| {
            let done = match action {
                A2AThreadAction::Pause => t!("Thread paused"),
                A2AThreadAction::Resume => t!("Thread resumed"),
                A2AThreadAction::Close => t!("Thread closed"),
                A2AThreadAction::Escalate => t!("Thread escalated"),
            };
            bench.notify(toast::success(done), cx);
            keep(bench, summary, cx);
        },
        cx,
    );
}

fn stop(bench: &mut Workbench, id: &str, cx: &mut Context<Workbench>) {
    let asked =
        Target::here(&bench.asks).request_typed::<call::A2AThreadStop>(A2AThreadStopParams {
            thread_id: id.to_owned(),
        });
    bench.report(
        asked,
        t!("The team thread did not stop"),
        |bench, summary, cx| {
            bench.notify(toast::success(t!("Stopped")), cx);
            keep(bench, summary, cx);
        },
        cx,
    );
}

fn send(bench: &mut Workbench, id: &str, window: &mut Window, cx: &mut Context<Workbench>) {
    let Some(reply) = bench.chats.team.get(id).map(|open| open.reply.clone()) else {
        return;
    };
    let text = reply.read(cx).value().trim().to_owned();
    if text.is_empty() {
        return;
    }
    reply.update(cx, |reply, cx| reply.set_value("", window, cx));
    let sent =
        Target::here(&bench.asks).request_typed::<call::A2AThreadReply>(A2AThreadReplyParams {
            thread_id: id.to_owned(),
            text: text.clone(),
        });
    let id = id.to_owned();
    cx.spawn_in(window, async move |bench, cx| {
        let answer = sent.await;
        let _ = bench.update_in(cx, |bench, window, cx| {
            let said = match answer {
                Ok(summary) => {
                    keep(bench, summary, cx);
                    hold_session(bench, &id, cx);
                    toast::info(t!("Sent to the team thread"))
                }
                Err(error) => {
                    if reply.read(cx).value().is_empty() {
                        reply.update(cx, |reply, cx| reply.set_value(text, window, cx));
                    }
                    toast::error(t!("Not sent: {error}", error = error))
                }
            };
            bench.notify(said, cx);
        });
    })
    .detach();
}

fn small(
    key: String,
    label: &'static str,
    variant: ui::Variant,
    cx: &mut Context<Workbench>,
    then: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> ui::Button {
    ui::Button::new(SharedString::from(key), label, variant)
        .sized(20., 7., TEXT_2XS_H)
        .on_click(cx.listener(move |bench, _, window, cx| then(bench, window, cx)))
}

fn quiet(words: String, t: &Tokens) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .px(SPACE_4)
        .text_size(theme::ui_text(TEXT_SM))
        .text_color(t.text_tertiary)
        .child(words)
        .into_any_element()
}

/// Team thread `id` on agent `desk`'s desk: its session's chat, what it asks the person, and a
/// box to steer it.
pub(crate) fn pane(
    bench: &Workbench,
    desk: &str,
    id: &str,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let Some(thread) = thread(bench, id).cloned() else {
        return quiet(t!("This team thread is closed.").to_owned(), &t);
    };
    let now = standing(bench, &thread, cx);
    let first = first_name(&name(&thread)).to_owned();
    let open = bench.chats.team.get(id);
    let session = open.and_then(|open| open.session.as_deref());
    let chat = session.and_then(|agent| bench.chats.open.get(agent));
    let key = |what: &str| format!("team-thread-{what}-{desk}-{id}");

    let mut controls = div().flex_none().flex().items_center().gap(px(6.));
    match thread.state {
        A2AThreadState::Active => {
            let id = id.to_owned();
            controls = controls.child(small(key("pause"), t!("Pause"), ui::Variant::Ghost, cx, {
                move |bench, _, cx| control(bench, &id, A2AThreadAction::Pause, cx)
            }));
        }
        A2AThreadState::Paused | A2AThreadState::Escalated => {
            let id = id.to_owned();
            controls = controls.child(small(
                key("resume"),
                t!("Resume"),
                ui::Variant::Outline,
                cx,
                move |bench, _, cx| control(bench, &id, A2AThreadAction::Resume, cx),
            ));
        }
        A2AThreadState::Closed => {}
    }
    if thread.state != A2AThreadState::Closed {
        let id = id.to_owned();
        controls = controls.child(small(key("close"), t!("Close"), ui::Variant::Ghost, cx, {
            move |bench, _, cx| control(bench, &id, A2AThreadAction::Close, cx)
        }));
    }
    let project = thread
        .project_name
        .as_deref()
        .filter(|name| !name.trim().is_empty());
    let head = div()
        .flex_none()
        .h(px(40.))
        .px(SPACE_3)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .border_b(theme::border())
        .border_color(t.line)
        .text_size(theme::ui_text(TEXT_SM))
        .whitespace_nowrap()
        .child(crate::task_list::face(
            &person(&thread),
            18.,
            &bench.asks,
            cx,
        ))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(name(&thread)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text_tertiary)
                .children(project.map(|project| format!("· {project}"))),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(now.tint(&t))
                .when(now == Standing::Running, |it| {
                    it.child(ui::working(10., t.text_tertiary))
                })
                .child(now.label()),
        )
        .child(
            div()
                .flex_none()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .font_features(theme::tabular())
                .child(t!(
                    "Turn {turn} of {max}",
                    turn = thread.turns_seen,
                    max = thread.max_turns
                )),
        )
        .child(controls);

    let body = match chat {
        Some(chat) => div()
            .flex_1()
            .min_h_0()
            .relative()
            .child(
                chat.transcript
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
            .into_any_element(),
        None if thread.session_evicted && thread.blocked.is_some() => {
            quiet(t!("This thread's session is resting.").to_owned(), &t)
        }
        None if thread.session_evicted => quiet(
            t!("This thread's session is resting. Steer it to pick it back up.").to_owned(),
            &t,
        ),
        None => quiet(
            t!(
                "Nothing yet. {name}'s agent and yours start here.",
                name = first
            ),
            &t,
        ),
    };

    let asks = match (session, chat) {
        (Some(agent), Some(chat)) => {
            let open: Vec<&Question> = (bench.feeds.questions_outside_calls())
                .filter(|question| question.asks(agent))
                .collect();
            questions(agent, chat, &open, cx)
        }
        _ => None,
    };

    let instead = |words: String| {
        div()
            .flex_none()
            .m(SPACE_3)
            .min_h(px(36.))
            .flex()
            .items_center()
            .justify_center()
            .gap(SPACE_2)
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .child(div().min_w_0().child(words))
    };
    let foot: AnyElement = match (thread.state, open) {
        (A2AThreadState::Active, _) if thread.blocked.is_some() => {
            let id = id.to_owned();
            instead(thread.blocked.clone().unwrap_or_default())
                .when(thread.running, |foot| {
                    foot.child(small(
                        key("stop"),
                        t!("Stop"),
                        ui::Variant::Outline,
                        cx,
                        move |bench, _, cx| stop(bench, &id, cx),
                    ))
                })
                .into_any_element()
        }
        (A2AThreadState::Active, Some(open)) => {
            let act = |then: fn(&mut Workbench, &str, &mut Window, &mut Context<Workbench>)| {
                let (this, id) = (cx.weak_entity(), id.to_owned());
                Rc::new(move |window: &mut Window, cx: &mut App| {
                    this.update(cx, |bench, cx| then(bench, &id, window, cx))
                        .ok();
                }) as Act
            };
            let composer = Composer::new(
                &open.reply,
                &open.provider,
                "",
                act(send),
                act(|bench, id, _, cx| stop(bench, id, cx)),
            )
            .slim()
            .full_width()
            .running(thread.running)
            .steers(None);
            div()
                .flex_none()
                .pt(SPACE_3)
                .child(composer)
                .into_any_element()
        }
        (A2AThreadState::Active, None) => div().into_any_element(),
        (A2AThreadState::Closed, _) => div().into_any_element(),
        (A2AThreadState::Paused | A2AThreadState::Escalated, _) => {
            instead(t!("Resume the thread to steer it.").to_owned()).into_any_element()
        }
    };

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(t.surface)
        .child(head)
        .child(body)
        .children(asks.map(|card| div().flex_none().px(SPACE_4).child(card)))
        .children(call_of(bench, &thread, cx).map(|call| {
            let row = crate::calls::RowOnDesk {
                call: call.clone(),
                desk: desk.to_owned(),
                bench: cx.weak_entity(),
            };
            div().flex_none().px(SPACE_4).pt(SPACE_3).child(row)
        }))
        .child(foot)
        .into_any_element()
}
