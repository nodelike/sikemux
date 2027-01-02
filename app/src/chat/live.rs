//! What is still going on under a chat's rows, stacked on its composer: the
//! permissions and questions the agent waits on, its plan, its teammates, its subagents at
//! work, its background tasks, the messages waiting their turn, and those share viewers wrote.

use std::rc::Rc;

use crate::ui::Clicks;
use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, linear_color_stop, linear_gradient, px, AnyElement, App, Context, Div, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, Pixels, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled,
};
use sikemux_calls::call;
use sikemux_calls::chat::QueuedParams;
use sikemux_view::chat::{
    AgentLetter, AsyncTask, ChatTrigger, PlanEntry, PlanStatus, QueuedMessage, SubagentCard,
    SubagentState, TaskState, TriggerWhen, WorkflowAgent, WorkflowAgentState,
};

use super::asked::{CardRoom, PEEK};
use super::mention::FILE;
use super::pills::IMAGE;
use super::teammates;
use super::tools::word;
use super::{Chat, Question};
use crate::agents::rows::AgentRow;
use crate::core::ChatAsk;
use crate::icons::Icon;
use crate::motion;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, SPACE_6,
    TEXT_2XS, TEXT_2XS_H, TEXT_3XS, TEXT_3XS_H, TEXT_XS, TEXT_XS_H,
};
use crate::ui;
use crate::ui::shimmer::shimmer;
use crate::workbench::Workbench;
use sikemux_wire::protocol::AgentStatus;

/// The line that says what kind of work a group is and how much of it, which
/// folds the group away; folded, it peeks at what the group holds.
pub struct Label {
    pub key: String,
    pub word: String,
    pub count: usize,
    /// Whether the group folds at all, and whether it is folded.
    pub folds: bool,
    pub folded: bool,
    pub icon: AnyElement,
    pub peek: Vec<String>,
    pub action: Option<AnyElement>,
}

impl Label {
    pub fn draw(self, agent: &str, cx: &mut Context<Workbench>) -> AnyElement {
        let t = Tokens::get(cx).clone();
        let (agent, key) = (agent.to_owned(), self.key.clone());
        let chevron = self.folds.then(|| {
            let chevron = motion::turn(
                format!("live-chevron:{key}"),
                motion::fold_angle(!self.folded),
                motion::DETAIL_FOLD,
                ui::icon(Icon::Chevron, 10.).text_color(t.text_disabled),
            );
            div()
                .ml_auto()
                .w(px(18.))
                .flex_none()
                .flex()
                .justify_center()
                .child(chevron)
        });
        div()
            .id(SharedString::from(format!("group:{}", self.key)))
            .w_full()
            .pt(SPACE_1H)
            .pb(SPACE_0)
            .pl(px(11.))
            .pr(SPACE_2)
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_size(crate::theme::ui_text(TEXT_3XS))
            .text_color(t.text_disabled)
            .when(self.folds, |label| {
                label.clicks(cx.listener(move |bench, _, _, cx| {
                    if let Some(chat) = bench.chats.open.get_mut(&agent) {
                        chat.toggle_group(&key);
                    }
                    bench.parts.redraw(&bench.parts.stage, cx);
                }))
            })
            .when(self.folded, |label| label.child(self.icon))
            .child(div().child(self.word.to_uppercase()))
            .child(
                div()
                    .font_family(theme::mono_font())
                    .text_color(t.text_tertiary)
                    .child(self.count.to_string()),
            )
            .when(self.folded, |label| {
                label.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .ml(SPACE_0)
                        .truncate()
                        .font_family(theme::mono_font())
                        .text_size(crate::theme::ui_text(TEXT_3XS_H))
                        .text_color(t.text_tertiary)
                        .child(self.peek.join(" · ")),
                )
            })
            .children(self.action)
            .children(chevron)
            .into_any_element()
    }
}

/// A group's rows under its label, folding open and shut as the label is pressed.
fn folding(key: &str, folded: bool, rows: Vec<AnyElement>) -> AnyElement {
    let key = key.to_owned();
    motion::with_window(move |window, cx| {
        let shown = motion::fold_share(
            SharedString::from(format!("live-fold:{key}")),
            !folded,
            window,
            cx,
        );
        if shown <= 0. {
            return div().into_any_element();
        }
        let rows = div().flex().flex_col().children(rows);
        let id = SharedString::from(format!("live-rows:{key}"));
        motion::folded(id, shown, rows, window, cx)
    })
    .into_any_element()
}

/// The colours of work going on: an agent's in the accent its card wears, a task's in green.
struct Tints {
    agent: Hsla,
    task: Hsla,
}

impl Tints {
    fn new(t: &Tokens) -> Tints {
        Tints {
            agent: theme::mix(t.accent, t.text_disabled, 0.62),
            task: theme::mix(t.live, t.text_disabled, 0.58),
        }
    }
}

fn tokens(tokens: Option<u64>) -> Option<String> {
    tokens.filter(|tokens| *tokens > 0).map(|tokens| {
        t!(
            "{tokens} tokens",
            tokens = crate::ui::numbers::compact(tokens as f64)
        )
    })
}

fn cost<const N: usize>(parts: [Option<String>; N]) -> Option<String> {
    let cost: Vec<String> = parts.into_iter().flatten().collect();
    (!cost.is_empty()).then(|| cost.join(" · "))
}

/// The kinds of running work, each with the mark the dock's header and rows show it by.
fn task_icon(kind: &str) -> Icon {
    match kind {
        "shell" => Icon::Terminal,
        "workflow" => Icon::Workflow,
        _ => Icon::Timer,
    }
}

fn task_kind(task: &AsyncTask) -> &str {
    if task.task_type.is_empty() {
        "task"
    } else {
        task.task_type.as_str()
    }
}

/// What a task row says beside its name: who started it, and the first thing that says more than the name.
fn task_detail(task: &AsyncTask) -> Option<String> {
    let said = [task.summary.as_deref(), Some(task.description.as_str())]
        .into_iter()
        .flatten()
        .find(|text| !text.is_empty() && *text != task.name);
    let owner = task
        .owner
        .as_ref()
        .map(|owner| t!("from {owner}", owner = owner));
    let detail: Vec<String> = owner.into_iter().chain(said.map(str::to_owned)).collect();
    (!detail.is_empty()).then(|| one_line(&detail.join(" · ")))
}

/// A task named by a whole script, such as a heredoc command, shows its first line that says something.
fn one_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// How long a task has run, as a clock reads it.
fn elapsed(task: &AsyncTask) -> Option<String> {
    let seconds = task.usage.as_ref()?.duration_ms / 1000;
    (seconds > 0).then(|| match seconds {
        s if s >= 3600 => format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60),
        s => format!("{}:{:02}", s / 60, s % 60),
    })
}

pub(super) const PLAN: &str = "plan";
pub(super) const TEAMMATES: &str = "teammates";
const RUNNING: &str = "dock";
const QUEUED: &str = "queued";
const HANDOFF: &str = "handoff";

/// How tall a long list in the dock stands before it scrolls.
const LIST_MOST: Pixels = px(264.);
/// Room every scrolling list pads itself with, for the ring around a focused row.
pub(super) const RING: Pixels = px(3.);

/// A group of the dock: what its header says, on its own or within the line the folded dock
/// draws, the button it offers, and its rows.
pub(super) struct Group {
    pub key: &'static str,
    pub words: Vec<AnyElement>,
    pub action: Option<AnyElement>,
    pub rows: Vec<AnyElement>,
}

/// How a group says what it holds.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Says {
    /// Over its open rows.
    Open,
    /// Alone, its rows folded away.
    Folded,
    /// On the one line several folded groups share, by its icon and count alone when `narrow`.
    Shared { narrow: bool },
}

impl Says {
    pub fn narrow(self) -> bool {
        self == Says::Shared { narrow: true }
    }
}

impl Chat {
    fn has_plan(&self) -> bool {
        (self.state.as_ref())
            .and_then(|head| head.plan.as_ref())
            .is_some_and(|plan| !plan.is_empty())
    }

    fn has_running(&self) -> bool {
        (self.state.as_ref())
            .is_some_and(|head| !head.running_subagents.is_empty() || !head.tasks.is_empty())
    }

    /// Whether the group `key` is drawn folded. The open question, the plan's steps and the two
    /// lists take turns, so what stands on the composer never crowds out the chat.
    fn shows_folded(&self, key: &str, question_open: bool) -> bool {
        let folded = |key: &str| self.groups_folded.contains(key);
        match key {
            PLAN => question_open || folded(PLAN),
            TEAMMATES | RUNNING => {
                question_open || (self.has_plan() && !folded(PLAN)) || folded(key)
            }
            _ => folded(key),
        }
    }

    /// Takes a press on a header of the dock.
    fn press_header(&mut self, fold: &Fold, open: &[&Question]) {
        let question_open = self.question_open(open);
        match fold {
            Fold::One(key @ (PLAN | TEAMMATES | RUNNING)) => {
                let opens = self.shows_folded(key, question_open);
                if question_open || (opens && *key != PLAN) {
                    self.fold(open, true);
                }
                match opens {
                    true => self.groups_folded.remove(*key),
                    false => self.groups_folded.insert((*key).to_owned()),
                };
            }
            Fold::One(key) => self.toggle_group(key),
            Fold::Open(keys) => {
                let lists = keys.iter().any(|key| matches!(*key, TEAMMATES | RUNNING));
                self.fold(open, true);
                for key in keys.iter().filter(|key| !(lists && **key == PLAN)) {
                    self.groups_folded.remove(*key);
                }
            }
        }
    }
}

/// The sheet standing on the composer's top edge, holding all that sits on the composer, a
/// hairline between each part: what the agent asks of the person, the messages waiting their
/// turn, its plan, its teammates, and what is running for it. Each group folds on its own; once
/// all are folded they share one line. The permission `requests` are a half of their own, which
/// alone gives way and scrolls in a short pane.
pub fn dock(
    bench: &Workbench,
    agent: &AgentRow,
    chat: &Chat,
    requests: Vec<AnyElement>,
    asks: Vec<AnyElement>,
    question_open: bool,
    cx: &mut Context<Workbench>,
) -> Vec<Div> {
    let waiting: Vec<Group> = [
        handoff(bench, agent, chat, cx),
        queued(bench, &agent.id, chat, cx),
    ]
    .into_iter()
    .flatten()
    .collect();
    let team = bench.teammates_of(&agent.id);
    let works = [
        (PLAN, chat.has_plan()),
        (TEAMMATES, !team.is_empty()),
        (RUNNING, chat.has_running()),
    ];
    let folded = |key: &str| chat.shows_folded(key, question_open);
    let all_folded = waiting.iter().all(|group| folded(group.key))
        && works.iter().all(|(key, held)| !held || folded(key));
    let parts = waiting.len() + works.iter().filter(|(_, held)| *held).count();
    let narrow = chat.card_room.narrow();
    let says = |key: &str| match (all_folded && parts > 1, folded(key)) {
        (true, _) => Says::Shared { narrow },
        (_, true) => Says::Folded,
        (_, false) => Says::Open,
    };
    let plan = plan(&agent.id, chat, says(PLAN), cx);
    let teammates = teammates::group(&agent.id, team, chat, says(TEAMMATES), cx);
    let running = running(agent, chat, says(RUNNING), cx);
    let groups: Vec<Group> = (waiting.into_iter())
        .chain([plan, teammates, running].into_iter().flatten())
        .collect();
    let all_folded = all_folded && !groups.is_empty();
    let t = Tokens::get(cx).clone();
    let mut parts: Vec<AnyElement> = asks;
    if all_folded {
        let keys: Vec<&'static str> = groups.iter().map(|group| group.key).collect();
        let mut words: Vec<AnyElement> = Vec::new();
        let mut action = None;
        let mut groups = groups;
        sikemux_base::sort::by_key(&mut groups, |group| match group.key {
            TEAMMATES => 0,
            RUNNING => 1,
            _ => 2,
        });
        for (at, group) in groups.into_iter().enumerate() {
            if at > 0 && !narrow {
                words.push(
                    div()
                        .text_color(t.text_disabled)
                        .child("·")
                        .into_any_element(),
                );
            }
            words.extend(group.words);
            action = match group.key {
                QUEUED => group.action.or(action),
                _ => action.or(group.action),
            };
        }
        parts.push(header(
            &agent.id,
            "dock-folded",
            Fold::Open(keys),
            words,
            action,
            true,
            &t,
            cx,
        ));
    } else {
        let mut groups = groups.into_iter().peekable();
        if let Some(group) = groups.next_if(|group| group.key == QUEUED) {
            parts.push(draw_group(&agent.id, group, &folded, &t, cx));
        }
        parts.extend(groups.map(|group| draw_group(&agent.id, group, &folded, &t, cx)));
    }
    let (asking, more) = (!requests.is_empty(), !parts.is_empty());
    let requests = asking.then(|| {
        let requests = chat.card_room.holds(ruled(requests, false, &t));
        half(requests, true, !more, &chat.card_room, cx).min_h(PEEK)
    });
    let rest = more.then(|| {
        let rest = div().px(SPACE_1H).children(ruled(parts, asking, &t));
        half(rest, !asking, true, &chat.card_room, cx)
    });
    requests.into_iter().chain(rest).collect()
}

/// The parts with a hairline between each, and one over the first when it `follows` others.
fn ruled(parts: Vec<AnyElement>, follows: bool, t: &Tokens) -> impl Iterator<Item = Div> {
    let line = t.line;
    parts.into_iter().enumerate().map(move |(at, part)| {
        div()
            .when(at > 0 || follows, |part| {
                part.child(div().h(px(1.)).mx(SPACE_2).my(SPACE_0).bg(line))
            })
            .child(part)
    })
}

/// A half of the sheet, `first` with its top edge and `last` down to the composer.
fn half(parts: Div, first: bool, last: bool, room: &Rc<CardRoom>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let inset = if room.tight() { SPACE_2 } else { SPACE_4 };
    let room = Rc::clone(room);
    let sheet = parts
        .w_full()
        .border_l(theme::border())
        .border_r(theme::border())
        .border_color(t.line)
        .when(first, |sheet| {
            sheet
                .pt(SPACE_1H)
                .rounded_t(theme::radius_3())
                .border_t(theme::border())
        })
        .map(|sheet| match last {
            true => sheet.pb(SPACE_1H).bg(linear_gradient(
                180.,
                linear_color_stop(t.surface_composer, 0.),
                linear_color_stop(t.surface, 1.),
            )),
            false => sheet.bg(t.surface_composer),
        });
    div()
        .on_children_prepainted(move |bounds, window, cx| {
            if let Some(column) = bounds.first() {
                room.fits(column.size.width, window, cx);
            }
        })
        .w_full()
        .px(SPACE_4)
        .flex()
        .justify_center()
        .child(
            div()
                .w_full()
                .max_w(super::column::composer(cx))
                .px(inset)
                .flex()
                .flex_col()
                .child(sheet),
        )
}

fn draw_group(
    agent: &str,
    group: Group,
    folded: &dyn Fn(&str) -> bool,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let folded = folded(group.key);
    let id = format!("dock-{}", group.key);
    let head = header(
        agent,
        &id,
        Fold::One(group.key),
        group.words,
        group.action,
        folded,
        t,
        cx,
    );
    div()
        .flex()
        .flex_col()
        .child(head)
        .child(folding(group.key, folded, group.rows))
        .into_any_element()
}

/// What pressing a header does: fold or unfold its own group, or open every group at once.
enum Fold {
    One(&'static str),
    Open(Vec<&'static str>),
}

/// A group's header, or the folded dock's one line: its words, its button, and the chevron.
#[allow(clippy::too_many_arguments)]
fn header(
    agent: &str,
    id: &str,
    fold: Fold,
    words: Vec<AnyElement>,
    action: Option<AnyElement>,
    folded: bool,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let agent = agent.to_owned();
    let chevron = motion::turn(
        SharedString::from(format!("{id}-chevron")),
        motion::fold_angle(true) * if folded { -1. } else { 1. },
        motion::DETAIL_FOLD,
        ui::icon(Icon::Chevron, 10.).text_color(t.text_tertiary),
    );
    div()
        .id(SharedString::from(id.to_owned()))
        .h(px(30.))
        .pl(SPACE_2H)
        .pr(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .rounded(theme::radius_2())
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_tertiary)
        .clicks(cx.listener(move |bench, _, _, cx| {
            bench.answer(
                &agent,
                |chat, open| {
                    chat.press_header(&fold, open);
                    None
                },
                cx,
            );
            bench.redraw_composer(&agent, cx);
            bench.parts.redraw(&bench.parts.stage, cx);
        }))
        .children(words)
        .child(div().flex_1())
        .children(action)
        .child(
            div()
                .w(px(18.))
                .flex_none()
                .flex()
                .justify_center()
                .child(chevron),
        )
        .into_any_element()
}

/// A group's count beside its icon, as its header says it.
pub(super) fn counted(icon: AnyElement, words: String, t: &Tokens) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .child(icon)
        .child(ui::text(words, TEXT_XS, FontWeight::MEDIUM).text_color(t.text_secondary))
        .into_any_element()
}

/// The plan the agent keeps for the turn, whatever agent it is, folded until the reader opens it.
fn plan(agent: &str, chat: &Chat, says: Says, cx: &App) -> Option<Group> {
    let plan = chat.state.as_ref()?.plan.as_ref()?;
    if plan.is_empty() {
        return None;
    }
    let t = Tokens::get(cx);
    let done = (plan.iter())
        .filter(|entry| entry.status == PlanStatus::Completed)
        .count();
    let count = div().font_features(theme::tabular()).child(t!(
        "{done} of {total}",
        done = done,
        total = plan.len()
    ));
    let icon = ui::icon(Icon::ListTodo, 12.)
        .text_color(t.text_tertiary)
        .into_any_element();
    let steps = div()
        .id("chat-plan-steps")
        .px(SPACE_2 + RING)
        .pt(RING)
        .pb(SPACE_1 + RING)
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .children(
            plan.iter()
                .enumerate()
                .map(|(index, entry)| plan_step(agent, index, entry, cx)),
        );
    let words = match says.narrow() {
        true => vec![icon, count.into_any_element()],
        false => vec![
            counted(icon, t!("Plan").into(), t),
            count.into_any_element(),
        ],
    };
    Some(Group {
        key: PLAN,
        words,
        action: None,
        rows: vec![scrolls(steps, &chat.plan_scroll)],
    })
}

/// A list that scrolls past its height, fading at the top and the foot over what is out of sight.
pub(super) fn scrolls(list: Stateful<Div>, scroll: &ScrollHandle) -> AnyElement {
    let list = list
        .max_h(LIST_MOST + RING * 2.)
        .overflow_y_scroll()
        .track_scroll(scroll);
    let (above, below) = fades(scroll);
    let scroll = scroll.clone();
    div()
        .m(-RING)
        .when(above + below > px(0.), |list| list.fade_edges(above, below))
        .on_children_prepainted(move |_, window, cx| {
            if fades(&scroll) != (above, below) {
                ui::redraw_after_paint(window, cx);
            }
        })
        .child(list)
        .into_any_element()
}

/// Scrolls a list until its row at `index` is in sight, clear of the fades.
pub(super) fn reveal(scroll: &ScrollHandle, index: usize) {
    let Some(row) = scroll.bounds_for_item(index) else {
        return;
    };
    let (view, mut offset) = (scroll.bounds(), scroll.offset());
    let highest = view.top() + SPACE_6 - row.top();
    let lowest = view.bottom() - SPACE_6 - row.bottom();
    offset.y = (offset.y.min(lowest).max(highest)).clamp(-scroll.max_offset().y, px(0.));
    scroll.set_offset(offset);
}

/// How far a list fades at the top and the foot: only over rows out of sight there.
fn fades(scroll: &ScrollHandle) -> (Pixels, Pixels) {
    let above = -scroll.offset().y;
    let below = scroll.max_offset().y - above;
    let fade = |hidden: Pixels| hidden.clamp(px(0.), SPACE_6);
    (fade(above), fade(below))
}

/// One step of a plan, with a mark for how it stands: ticked when done, working while under way,
/// an empty ring until then.
fn plan_step(agent: &str, index: usize, entry: &PlanEntry, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let mark = match entry.status {
        PlanStatus::Completed => ui::icon(Icon::Check, 12.)
            .text_color(t.text_tertiary)
            .into_any_element(),
        PlanStatus::InProgress => {
            ui::status_mark(&format!("plan:{agent}:{index}"), AgentStatus::Working, cx)
                .unwrap_or_else(|| div().into_any_element())
        }
        PlanStatus::Pending | PlanStatus::Unknown => div()
            .size(px(7.))
            .rounded_full()
            .border(theme::border())
            .border_color(t.text_disabled)
            .into_any_element(),
    };
    let ink = match entry.status {
        PlanStatus::Completed => t.text_tertiary,
        PlanStatus::InProgress => t.text_primary,
        PlanStatus::Pending | PlanStatus::Unknown => t.text_secondary,
    };
    div()
        .flex()
        .items_start()
        .gap(SPACE_2)
        .child(ui::mark_box(16., mark))
        .child(
            div()
                .min_w_0()
                .text_size(theme::ui_text(TEXT_XS))
                .line_height(px(16.))
                .text_color(ink)
                .child(entry.content.clone()),
        )
        .into_any_element()
}

/// The subagents and background tasks running for the chat, which fold down to a count of
/// each kind.
fn running(
    agent: &AgentRow,
    chat: &Chat,
    says: Says,
    cx: &mut Context<Workbench>,
) -> Option<Group> {
    let head = chat.state.as_ref()?;
    let subagents: &[SubagentCard] = &head.running_subagents;
    let tasks: &[AsyncTask] = &head.tasks;
    let count = subagents.len() + tasks.len();
    if count == 0 {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let tints = Tints::new(&t);
    let mut kinds: Vec<(&str, Vec<&AsyncTask>)> = Vec::new();
    for task in tasks {
        let kind = task_kind(task);
        match kinds.iter_mut().find(|(held, _)| *held == kind) {
            Some((_, group)) => group.push(task),
            None => kinds.push((kind, vec![task])),
        }
    }
    let live = div().size(px(6.)).flex_none().rounded_full().bg(t.live);
    let mut words = vec![counted(
        live.into_any_element(),
        match says.narrow() {
            true => count.to_string(),
            false => t!("{count} running", count = count),
        },
        &t,
    )];
    if says != Says::Open {
        let subagent = (!subagents.is_empty())
            .then(|| kind_count(ui::mark(&agent.provider, 13., cx), subagents.len(), &t));
        let tasks = kinds.iter().map(|(kind, group)| {
            let icon = ui::icon(task_icon(kind), 12.)
                .text_color(tints.task)
                .into_any_element();
            kind_count(icon, group.len(), &t)
        });
        words.push(
            div()
                .flex()
                .items_center()
                .map(|kinds| match says.narrow() {
                    true => kinds.gap(SPACE_2),
                    false => kinds.ml(SPACE_1).gap(SPACE_3),
                })
                .children(subagent.into_iter().chain(tasks))
                .into_any_element(),
        );
    }
    let stoppable: Vec<&AsyncTask> = (tasks.iter())
        .filter(|task| task.can_stop && !chat.stopping.contains(&task.async_task_id))
        .collect();
    let action = (stoppable.len() > 1).then(|| stop_all(&agent.id, &stoppable, &t, cx));
    let mut rows: Vec<AnyElement> = Vec::new();
    rows.extend(
        subagents
            .iter()
            .map(|card| subagent_row(agent, card, chat, &t, cx)),
    );
    for (kind, group) in &kinds {
        for task in group {
            rows.push(task_row_of(agent, kind, task, chat, &t, &tints, cx));
            rows.extend(
                task.agents
                    .iter()
                    .map(|worker| workflow_agent(agent, worker, &t, &tints, cx)),
            );
        }
    }
    Some(Group {
        key: RUNNING,
        words,
        action,
        rows,
    })
}

/// A kind of running work in the folded header: its mark and how many.
pub(super) fn kind_count(mark: AnyElement, count: usize, t: &Tokens) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .child(mark)
        .child(
            div()
                .font_features(theme::tabular())
                .text_color(t.text_tertiary)
                .child(count.to_string()),
        )
        .into_any_element()
}

/// Stops every task that can be stopped, as each row's own stop does.
fn stop_all(
    agent: &str,
    tasks: &[&AsyncTask],
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let agent = agent.to_owned();
    let ids: Vec<String> = tasks
        .iter()
        .map(|task| task.async_task_id.clone())
        .collect();
    let (ink, hover) = (t.text_tertiary, t.text_primary);
    BaseButton::new("dock-stop-all")
        .accessibility_label(t!("Stop all background tasks"))
        .h(px(22.))
        .px(SPACE_1H)
        .flex()
        .items_center()
        .rounded(theme::radius_1())
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(ink)
        .hover(move |button| button.text_color(hover))
        .on_click(cx.listener(move |bench, _, _, cx| {
            if let Some(chat) = bench.chats.open.get_mut(&agent) {
                chat.stopping.extend(ids.iter().cloned());
            }
            bench.parts.redraw_stage(cx);
            for id in &ids {
                bench.ask_chat(ChatAsk::StopTask {
                    agent: agent.clone(),
                    task: id.clone(),
                });
            }
        }))
        .child(t!("Stop all"))
        .into_any_element()
}

/// A row of running work: its mark, its name, what it is doing, then what it has cost and its end.
fn work_row(
    t: &Tokens,
    mark: AnyElement,
    name: impl IntoElement,
    detail: Option<(AnyElement, bool)>,
    meta: Option<String>,
    end: Option<AnyElement>,
) -> Div {
    div()
        .min_w_0()
        .h(px(30.))
        .pl(SPACE_2H)
        .pr(SPACE_1H)
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .rounded(theme::radius_2())
        .hover(|row| row.bg(t.surface_hover))
        .child(ui::mark_box(16., mark))
        .child(
            div()
                .text_size(theme::ui_text(TEXT_XS_H))
                .font_weight(FontWeight::MEDIUM)
                .min_w_0()
                .truncate()
                .text_color(t.text_primary)
                .child(name)
                .map(|name| match detail.is_some() {
                    true => name.flex_shrink(1.).max_w(gpui_kit::relative(0.5)),
                    false => name.flex_1(),
                }),
        )
        .children(detail.is_some().then(|| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_2XS))
                .text_color(t.text_tertiary)
                .children(detail.map(|(detail, command)| {
                    div()
                        .truncate()
                        .when(command, |detail| detail.font_family(theme::mono_font()))
                        .child(detail)
                }))
        }))
        .children(meta.map(|meta| {
            div()
                .flex_none()
                .font_features(theme::tabular())
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(meta)
        }))
        .child(
            div()
                .min_w(px(18.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .gap(SPACE_1H)
                .children(end),
        )
}

fn subagent_row(
    agent: &AgentRow,
    card: &SubagentCard,
    chat: &Chat,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let stop = card.can_stop.then(|| {
        let stopping = chat.stopping.contains(&card.session_id);
        stop(&agent.id, &card.session_id, &card.name, stopping, t, cx)
    });
    subagent_line(card, &agent.provider, stop, t, cx).into_any_element()
}

/// A subagent's row, drawn alike in the transcript and the dock: its name, what it is doing
/// or was asked, its model and what it has cost, then how it stands and `after`.
pub(super) fn subagent_line(
    card: &SubagentCard,
    provider: &str,
    after: Option<AnyElement>,
    t: &Tokens,
    cx: &gpui_kit::App,
) -> Div {
    let running = card.state == SubagentState::Running;
    let detail = match &card.last_tool {
        Some(tool) if running => shimmer(
            SharedString::from(format!("subagent-{}", card.session_id)),
            format!("{} {}", word(&tool.row), tool.row.target)
                .trim()
                .to_owned(),
        ),
        _ => one_line(&card.task).into_any_element(),
    };
    let calls = (card.calls > 0).then(|| match card.calls {
        1 => t!("1 call").to_owned(),
        calls => t!("{calls} calls", calls = calls),
    });
    let model = card.model.as_deref().map(ui::model_name);
    let tints = Tints::new(t);
    let ended = |mark: Icon, tint: Hsla, word: &str, ink: Hsla| -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .text_size(theme::ui_text(TEXT_2XS_H))
            .text_color(ink)
            .child(ui::icon(mark, 12.).text_color(tint))
            .child(word.to_owned())
            .into_any_element()
    };
    let quiet = t.text_tertiary;
    let state = match card.state {
        SubagentState::Running => ui::working(11., tints.agent),
        SubagentState::Completed => ended(Icon::Check, tints.task, t!("done"), quiet),
        SubagentState::Failed => ended(Icon::Warning, t.danger, t!("failed"), t.danger),
        SubagentState::Disconnected => ended(Icon::Plug, t.danger, t!("lost"), t.danger),
        SubagentState::Cancelled => ended(Icon::Close, t.text_disabled, t!("stopped"), quiet),
    };
    let end = div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .child(state)
        .children(after)
        .into_any_element();
    work_row(
        t,
        ui::mark(provider, 13., cx),
        card.name.clone(),
        Some((detail, false)),
        cost([model, tokens(card.tokens), calls]),
        Some(end),
    )
}

fn task_row_of(
    agent: &AgentRow,
    kind: &str,
    task: &AsyncTask,
    chat: &Chat,
    t: &Tokens,
    tints: &Tints,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let tint = if task.state == TaskState::Paused {
        t.text_disabled
    } else {
        tints.task
    };
    let stopping = chat.stopping.contains(&task.async_task_id);
    let stop = task
        .can_stop
        .then(|| stop(&agent.id, &task.async_task_id, &task.name, stopping, t, cx));
    let finished = task
        .agents
        .iter()
        .filter(|agent| {
            matches!(
                agent.state,
                WorkflowAgentState::Completed | WorkflowAgentState::Failed
            )
        })
        .count();
    let agents = (!task.agents.is_empty()).then(|| match task.agents.len() {
        1 => t!("{finished}/1 agent", finished = finished),
        total => t!(
            "{finished}/{total} agents",
            finished = finished,
            total = total
        ),
    });
    let used = task
        .usage
        .as_ref()
        .and_then(|usage| tokens(Some(usage.total_tokens)));
    let mark = ui::icon(task_icon(kind), 12.)
        .text_color(tint)
        .into_any_element();
    let detail = task_detail(task).map(|detail| {
        let detail = match task.state {
            TaskState::Running => shimmer(
                SharedString::from(format!("task-{}", task.async_task_id)),
                detail,
            ),
            _ => detail.into_any_element(),
        };
        (detail, matches!(kind, "shell" | "monitor"))
    });
    work_row(
        t,
        mark,
        one_line(&task.name),
        detail,
        cost([agents.or(used), elapsed(task)]),
        stop,
    )
    .into_any_element()
}

fn stop(
    agent: &str,
    id: &str,
    name: &str,
    stopping: bool,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let (agent, id, danger) = (agent.to_owned(), id.to_owned(), t.danger);
    BaseButton::new(SharedString::from(format!("stop:{id}")))
        .accessibility_label(t!("Stop {name}", name = name))
        .size(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_1())
        .text_color(t.text_disabled)
        .when(!stopping, |stop| {
            stop.hover(move |stop| stop.bg(Hsla { a: 0.16, ..danger }).text_color(danger))
        })
        .disabled(stopping)
        .on_click(cx.listener(move |bench, _, _, cx| {
            if let Some(chat) = bench.chats.open.get_mut(&agent) {
                chat.stopping.insert(id.clone());
            }
            bench.parts.redraw_stage(cx);
            bench.ask_chat(ChatAsk::StopTask {
                agent: agent.clone(),
                task: id.clone(),
            })
        }))
        .child(ui::icon(Icon::Close, 10.).text_color(t.text_disabled))
        .into_any_element()
}

/// One of the agents a workflow started, set in under the workflow.
fn workflow_agent(
    agent: &AgentRow,
    worker: &WorkflowAgent,
    t: &Tokens,
    tints: &Tints,
    cx: &gpui_kit::App,
) -> AnyElement {
    let detail = match worker.state {
        WorkflowAgentState::Failed => worker.error.clone().or(worker.phase.clone()),
        WorkflowAgentState::Running if worker.activity.is_some() => worker.activity.clone(),
        _ => worker.phase.clone(),
    };
    let calls = worker
        .tool_calls
        .filter(|calls| *calls > 0)
        .map(|calls| t!("{calls} tools", calls = calls));
    let end = match worker.state {
        WorkflowAgentState::Running => Some(ui::working(11., tints.agent)),
        WorkflowAgentState::Completed => Some(
            ui::icon(Icon::Check, 10.)
                .text_color(tints.task)
                .into_any_element(),
        ),
        WorkflowAgentState::Failed => Some(
            ui::icon(Icon::Close, 10.)
                .text_color(t.danger)
                .into_any_element(),
        ),
        WorkflowAgentState::Queued => None,
    };
    let quiet = matches!(
        worker.state,
        WorkflowAgentState::Queued | WorkflowAgentState::Completed
    );
    let mark = div()
        .when(quiet, |mark| mark.opacity(0.6))
        .child(ui::mark(&agent.provider, 13., cx))
        .into_any_element();
    work_row(
        t,
        mark,
        worker.label.clone(),
        detail.map(|detail| (detail.into_any_element(), false)),
        cost([tokens(worker.tokens), calls]),
        end,
    )
    .pl(px(36.))
    .into_any_element()
}

/// What a queued message says in its one line: its words, else what it carries.
fn queued_label(message: &QueuedMessage) -> String {
    if !message.text.is_empty() {
        return message.text.clone();
    }
    let paths = message
        .paths
        .iter()
        .map(|path| path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned());
    paths
        .chain(message.context.iter().map(|item| item.title.clone()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A queued message's one line, what it names drawn as the pills it was written with.
fn queued_words(
    bench: &Workbench,
    message: &QueuedMessage,
    agents: &[(String, String)],
    cx: &gpui_kit::App,
) -> AnyElement {
    let line = one_line(&queued_label(message));
    let named = super::attach::named(&message.text, &message.paths, &message.context, agents);
    let mut words = div()
        .flex()
        .items_center()
        .min_w_0()
        .overflow_hidden()
        .gap(SPACE_1);
    let mut run = Vec::new();
    for piece in pieces(&line, &named) {
        match piece {
            Piece::Word(word) => run.push(word),
            Piece::Pill { id, label } => {
                if !run.is_empty() {
                    words = words.child(std::mem::take(&mut run).join(" "));
                }
                let pill = super::attach::pill(&id, &label, None, bench, cx);
                words = words.child(
                    pill.flex_none()
                        .h(px(18.))
                        .text_size(theme::ui_text(TEXT_2XS)),
                );
            }
        }
    }
    if !run.is_empty() {
        let rest = div().min_w_0().flex_1().truncate().child(run.join(" "));
        words = words.child(rest);
    }
    words.into_any_element()
}

/// A word of a queued line, or a pill for something it names.
enum Piece {
    Word(String),
    Pill { id: String, label: SharedString },
}

/// How many words and pills a queued line lays out, more than any pane is wide.
const WORDS_LAID: usize = 48;

/// `text` with what `named` names in it as pills.
fn pieces(text: &str, named: &[super::Mention]) -> Vec<Piece> {
    let mut marks: Vec<(usize, usize, &super::Mention)> = Vec::new();
    for mention in named {
        let written = mention.written.as_str();
        let self_delimited =
            mention.id.starts_with(IMAGE) || written.starts_with('[') || written.starts_with('“');
        if self_delimited {
            let found = text.match_indices(written);
            marks.extend(found.map(|(at, written)| (at, at + written.len(), mention)));
        } else {
            let found = super::find_mention_ranges(text, written);
            marks.extend((found.into_iter()).map(|range| (range.start, range.end, mention)));
        }
    }
    sikemux_base::sort::by_key(&mut marks, |(at, end, _)| (*at, std::cmp::Reverse(*end)));
    let words = |text: &str| {
        text.split_whitespace()
            .map(|word| Piece::Word(word.to_owned()))
            .collect::<Vec<_>>()
    };
    let mut pieces = Vec::new();
    let mut from = 0;
    for (at, end, mention) in marks {
        if at < from || pieces.len() >= WORDS_LAID {
            continue;
        }
        pieces.extend(words(text.get(from..at).unwrap_or_default()));
        pieces.push(Piece::Pill {
            id: match mention.id.strip_prefix(IMAGE) {
                Some(name) => format!("{FILE}{name}"),
                None => mention.id.clone(),
            },
            label: mention.label.clone().into(),
        });
        from = end;
    }
    pieces.extend(words(text.get(from..).unwrap_or_default()));
    pieces.truncate(WORDS_LAID);
    pieces
}

/// What the chat's next message hands to the agent that took it over, or that starts it as a
/// fork, with a button to send it without.
fn handoff(
    bench: &Workbench,
    agent: &AgentRow,
    chat: &Chat,
    cx: &mut Context<Workbench>,
) -> Option<Group> {
    let handoff = chat.state.as_ref()?.handoff.as_ref()?;
    let t = Tokens::get(cx).clone();
    let mut said = Vec::new();
    if handoff.request {
        said.push(t!("first request").to_owned());
    }
    said.push(match handoff.exchanges {
        1 => t!("the latest exchange").to_owned(),
        count => t!("{count} latest exchanges", count = count),
    });
    match handoff.commands {
        0 => {}
        1 => said.push(t!("1 command").to_owned()),
        count => said.push(t!("{count} commands", count = count)),
    }
    said.push(t!(
        "~{thousands}k tokens",
        thousands = handoff.tokens.div_ceil(1000)
    ));
    let lead = match handoff.forked_from {
        Some(_) => t!(
            "Forked from a chat with {agent}",
            agent = bench.reads.catalog.label(&handoff.from)
        ),
        None => t!(
            "Hands over to {agent}",
            agent = bench.reads.catalog.label(&agent.provider)
        ),
    };
    let marks = div()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .child(ui::mark(&handoff.from, 12., cx))
        .when(handoff.forked_from.is_none(), |marks| {
            marks
                .child(div().text_color(t.text_disabled).child("→"))
                .child(ui::mark(&agent.provider, 12., cx))
        })
        .into_any_element();
    let words = vec![
        counted(marks, lead, &t),
        div()
            .text_color(t.text_tertiary)
            .child(said.join(" · "))
            .into_any_element(),
    ];
    let id = agent.id.clone();
    let leave_out = BaseButton::new(SharedString::from(format!("handoff-leave:{id}")))
        .h(px(20.))
        .px(px(7.))
        .flex()
        .items_center()
        .border(theme::border())
        .border_color(t.line)
        .rounded(theme::radius_1())
        .hover(|button| button.bg(t.surface_hover))
        .text_size(crate::theme::ui_text(TEXT_3XS_H))
        .text_color(t.text_secondary)
        .on_click(cx.listener(move |bench, _, _, cx| {
            bench.drop_handoff(&id);
            cx.stop_propagation();
        }))
        .child(t!("Leave out"))
        .into_any_element();
    Some(Group {
        key: HANDOFF,
        words,
        action: Some(leave_out),
        rows: Vec::new(),
    })
}

/// Messages the person sent while a turn runs, waiting for it to end; while it
/// takes words mid-turn, each can go into it now, or all at once. Under them, what other agents
/// sent that waits for the agent's next turn.
fn queued(
    bench: &Workbench,
    agent: &str,
    chat: &Chat,
    cx: &mut Context<Workbench>,
) -> Option<Group> {
    let head = chat.state.as_ref()?;
    let waiting = &head.queued;
    if waiting.is_empty() && head.mail.is_empty() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let live = Tints::new(&t).task;
    let steerable = head.running && head.capabilities.steering;
    let steer = |ids: Vec<String>, label: &str, keys: bool, cx: &mut Context<Workbench>| {
        let agent = agent.to_owned();
        let id = SharedString::from(format!("steer:{}", ids.join(",")));
        tinted_button(id, label, live, &t)
            .on_click(cx.listener(move |bench, _, _, _| {
                bench
                    .chat_target(&agent)
                    .call_typed::<call::SteerQueued>(QueuedParams {
                        agent_id: agent.clone(),
                        ids: ids.clone(),
                        message: None,
                    });
            }))
            .when(keys, |button| {
                button.child(
                    div()
                        .text_size(crate::theme::ui_text(9.5))
                        .text_color(t.text_disabled)
                        .child("⌘↵"),
                )
            })
            .into_any_element()
    };
    let all = waiting.iter().map(|message| message.id.clone()).collect();
    let action = (steerable && waiting.len() > 1).then(|| steer(all, t!("Steer all"), true, cx));
    let arrow = ui::icon(Icon::ArrowUp, 11.)
        .text_color(t.text_tertiary)
        .into_any_element();
    let words = vec![counted(
        arrow,
        t!("{count} queued", count = waiting.len() + head.mail.len()),
        &t,
    )];
    let named = super::attach::named_agents(bench, agent);
    let mut rows: Vec<AnyElement> = waiting
        .iter()
        .map(|message| {
            let steer_one = steerable.then(|| {
                steer(
                    vec![message.id.clone()],
                    t!("Steer"),
                    waiting.len() == 1,
                    cx,
                )
            });
            let (agent, id) = (agent.to_owned(), message.id.clone());
            let label = t!(
                "Drop {message} from the queue",
                message = queued_label(message)
            );
            let drop = remove_button(SharedString::from(format!("drop:{id}")), label, &t)
                .on_click(cx.listener(move |bench, _, _, _| {
                    bench
                        .chat_target(&agent)
                        .call_typed::<call::DropQueued>(QueuedParams {
                            agent_id: agent.clone(),
                            ids: vec![id.clone()],
                            message: None,
                        });
                }))
                .into_any_element();
            let icon = match message.text.is_empty() && !message.paths.is_empty() {
                true => Icon::Image,
                false => Icon::Message,
            };
            let mark = ui::icon(icon, 12.)
                .text_color(t.text_tertiary)
                .into_any_element();
            let end = div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .children(steer_one)
                .child(drop)
                .into_any_element();
            work_row(
                &t,
                mark,
                queued_words(bench, message, &named, cx),
                None,
                None,
                Some(end),
            )
            .into_any_element()
        })
        .collect();
    rows.extend(
        head.mail
            .iter()
            .map(|letter| mail_row(bench, letter, &t, cx)),
    );
    Some(Group {
        key: QUEUED,
        words,
        action,
        rows,
    })
}

/// A message another agent sent, or a trigger's prompt, waiting for the agent's next turn.
fn mail_row(bench: &Workbench, letter: &AgentLetter, t: &Tokens, cx: &gpui_kit::App) -> AnyElement {
    let (mark, sender) = match &letter.trigger {
        Some(trigger) => (
            ui::icon(Icon::Timer, 12.)
                .text_color(t.text_tertiary)
                .into_any_element(),
            trigger.title.clone(),
        ),
        None => (
            bench.agent_mark(&letter.agent_id, &letter.cli, 13., cx),
            format!("@{}", letter.name.trim_start_matches('@')),
        ),
    };
    let said = div().child(one_line(&letter.text)).into_any_element();
    work_row(t, mark, sender, Some((said, false)), None, None).into_any_element()
}

/// A small button of the dock, washed in `tint`.
fn tinted_button(id: SharedString, label: &str, tint: Hsla, t: &Tokens) -> BaseButton {
    BaseButton::new(id)
        .h(px(20.))
        .px(px(7.))
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .border(theme::border())
        .border_color(t.line)
        .rounded(theme::radius_1())
        .bg(Hsla { a: 0.08, ..tint })
        .hover(move |button| button.bg(Hsla { a: 0.18, ..tint }))
        .text_size(crate::theme::ui_text(TEXT_3XS_H))
        .text_color(t.text_primary)
        .child(label.to_owned())
}

/// The cross that takes a row out of the dock.
fn remove_button(id: SharedString, label: String, t: &Tokens) -> BaseButton {
    let danger = t.danger;
    BaseButton::new(id)
        .accessibility_label(label)
        .size(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_1())
        .text_color(t.text_disabled)
        .hover(move |remove| remove.bg(Hsla { a: 0.16, ..danger }).text_color(danger))
        .child(ui::icon(Icon::Close, 10.).text_color(t.text_disabled))
}

const WEEKDAYS: [&str; 7] = [
    n!("Sun"),
    n!("Mon"),
    n!("Tue"),
    n!("Wed"),
    n!("Thu"),
    n!("Fri"),
    n!("Sat"),
];

/// How often a trigger fires, in a few words; none for one that fires once.
pub(crate) fn repeats(when: &TriggerWhen) -> Option<String> {
    match when {
        TriggerWhen::Once { .. }
        | TriggerWhen::Webhook { .. }
        | TriggerWhen::Ci { .. }
        | TriggerWhen::Mail { .. } => None,
        TriggerWhen::Every { seconds } => Some(match seconds {
            86_400 => t!("every 1 day").to_owned(),
            s if s % 86_400 == 0 => t!("every {days} days", days = s / 86_400),
            s if s % 3_600 == 0 => t!("every {hours} h", hours = s / 3_600),
            s => t!("every {minutes} min", minutes = s.div_ceil(60)),
        }),
        TriggerWhen::Daily { weekdays, .. } => Some(match weekdays.as_slice() {
            [] => t!("daily").to_owned(),
            [1, 2, 3, 4, 5] => t!("weekdays").to_owned(),
            days => days
                .iter()
                .filter_map(|day| WEEKDAYS.get(usize::from(*day)))
                .map(|day| crate::i18n::tr(day))
                .collect::<Vec<_>>()
                .join(" "),
        }),
    }
}

/// When the trigger fires: on each request for a webhook, else how often and when next.
pub(crate) fn fires(trigger: &ChatTrigger) -> String {
    match &trigger.when {
        TriggerWhen::Webhook { .. } => return t!("on each request").to_owned(),
        TriggerWhen::Ci { on } => return t!("when CI on {on} ends", on = on),
        TriggerWhen::Mail { account, summary } => {
            return t!(
                "on mail in {account} ({summary})",
                account = account,
                summary = summary
            );
        }
        _ => {}
    }
    let next = trigger
        .next_at
        .and_then(|at| i64::try_from(at).ok())
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(crate::agents::limits::day_and_time)
        .unwrap_or_default();
    match repeats(&trigger.when) {
        Some(repeats) => t!("{repeats} · next {next}", repeats = repeats, next = next),
        None => next,
    }
}

/// A trigger's buttons: one that copies a webhook's address, and one that removes it.
fn trigger_buttons(
    trigger: &ChatTrigger,
    t: &Tokens,
    remove: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> (Option<BaseButton>, BaseButton) {
    let danger = t.danger;
    let remove = BaseButton::new(SharedString::from(format!("trigger-remove:{}", trigger.id)))
        .accessibility_label(t!("Remove trigger {title}", title = trigger.title))
        .size(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_1())
        .text_color(t.text_disabled)
        .hover(move |remove| remove.bg(Hsla { a: 0.16, ..danger }).text_color(danger))
        .on_click(remove)
        .child(ui::icon(Icon::Close, 10.).text_color(t.text_disabled));
    let copy = match &trigger.when {
        TriggerWhen::Webhook { url } => {
            let url = url.clone();
            Some(
                BaseButton::new(SharedString::from(format!("trigger-copy:{}", trigger.id)))
                    .accessibility_label(t!(
                        "Copy the address of trigger {title}",
                        title = trigger.title
                    ))
                    .size(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::radius_1())
                    .hover(|copy| copy.bg(t.surface_hover))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(url.clone()))
                    })
                    .child(ui::icon(Icon::Copy, 11.).text_color(t.text_disabled)),
            )
        }
        _ => None,
    };
    (copy, remove)
}

/// One trigger: what it is for, when it next fires, and a button that removes it.
pub fn trigger_row(
    trigger: &ChatTrigger,
    t: &Tokens,
    remove: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let (copy, remove) = trigger_buttons(trigger, t, remove);
    div()
        .min_w_0()
        .py(SPACE_1)
        .pl(px(11.))
        .pr(SPACE_2)
        .flex()
        .items_center()
        .gap(px(7.))
        .child(ui::icon(Icon::Timer, 12.).flex_none().text_color(t.cmd))
        .child(
            div()
                .flex_auto()
                .min_w_0()
                .truncate()
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.text_secondary)
                .child(trigger.title.clone()),
        )
        .child({
            let mut when = div()
                .min_w_0()
                .truncate()
                .font_family(theme::mono_font())
                .text_size(crate::theme::ui_text(TEXT_3XS))
                .text_color(t.text_disabled)
                .child(fires(trigger));
            when.style().flex_shrink = Some(4.);
            when
        })
        .children(copy)
        .child(remove)
        .into_any_element()
}
