//! How a chat stands, said at the end of its rows: what the agent is doing while a turn
//! runs, why the last turn failed and what can be done about it, and a session that
//! dropped.

use crate::ui::Clicks;
use sikemux_view::chat::{ChatCapabilities, PlanEntry, PlanStatus, SignInMethod};
use std::time::Instant;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
};
use sikemux_calls::agent_accounts::Authenticate;
use sikemux_calls::agent_accounts::ChatAccountsParams;
use sikemux_calls::call;
use sikemux_calls::Call;
use sikemux_view::agent_accounts::{by_hand, Profile};
use sikemux_view::chat::{
    ChatActivity, ChatConnection, FailureKind, ToolAction, ToolFamily, ToolIntent, ToolRow,
};
use sikemux_view::turn::{Remedy, TurnPhase, TurnState, TurnStep, TurnWaitKind};
use sikemux_wire::protocol::AgentStatus;

use super::team_thread::SessionMark;
use super::Chat;
use crate::accounts::Then;
use crate::agents::rows::AgentRow;
use crate::core::ChatAsk;
use crate::icons::Icon;
use crate::motion;
use crate::theme::{
    Tokens, SPACE_1H, SPACE_2, SPACE_3, TEXT_2XS, TEXT_3XS_H, TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::turn_line;
use crate::ui::{self, Button, Variant};
use crate::workbench::Workbench;

/// The line under the last row while a turn runs: what the agent is doing, and for how
/// long. Each second the app's clock draws this line again in place, leaving the chat around
/// it as it was.
pub struct Activity {
    provider: String,
    /// The core the chat's agent runs on, which takes the line's steps.
    target: crate::core::Target,
    /// The window, which says why the core refused a step.
    bench: Option<WeakEntity<Workbench>>,
    /// How the chat's turn stands, as the core last said.
    turn: Option<TurnState>,
    /// The step the person clicked on this turn's line, held until the turn moves on.
    taken: Option<TurnStep>,
    /// The chat's agent as the pane last drew it, whose face the line wears.
    agent: Option<AgentRow>,
    /// The mark of a team thread's session, which is no agent of the rail.
    session: Option<SessionMark>,
    /// The running turn's work is headed by its own line in the rows, which says what the
    /// agent is doing in this line's place.
    headed: bool,
    said: Said,
}

/// What a line says the agent is doing, and since when it has said anything.
pub(super) struct Said {
    label: Option<Doing>,
    /// The words the label had before, fading out as the new ones fade in, and since when.
    before: Option<(SharedString, Instant)>,
    since: Instant,
}

impl Said {
    pub(super) fn new() -> Self {
        Said {
            label: None,
            before: None,
            since: Instant::now(),
        }
    }

    /// Takes what the agent is doing now, and answers whether that changed.
    pub(super) fn set(&mut self, label: Option<Doing>) -> bool {
        if label == self.label {
            return false;
        }
        if self.label.is_none() {
            self.since = Instant::now();
        }
        self.before = self
            .label
            .take()
            .map(|before| (before.whole(), Instant::now()));
        self.label = label;
        true
    }

    pub(super) fn whole(&self) -> Option<SharedString> {
        self.label.as_ref().map(Doing::whole)
    }

    /// The words: the verb glinting, then what it is on, over the words said before as they
    /// fade out. Set at `size`, or as the line around them is.
    pub(super) fn words(
        &self,
        key: gpui::EntityId,
        size: Option<f32>,
        window: &mut Window,
        cx: &App,
    ) -> Option<Div> {
        let label = self.label.as_ref()?;
        let t = Tokens::get(cx);
        let swap = motion::TEXT_SWAP;
        let through = self
            .before
            .as_ref()
            .map(|(_, at)| (at.elapsed().as_secs_f32() / swap.duration.as_secs_f32()).min(1.))
            .filter(|through| *through < 1. && !cx.reduce_motion());
        if through.is_some() {
            window.request_animation_frame();
        }
        let shown = through.map_or(1., |through| swap.at(through));
        let what = label.what.clone().map(|what| {
            let what = div()
                .min_w_0()
                .truncate()
                .text_color(t.text_secondary)
                .child(what);
            if label.typed {
                what.font_family(crate::theme::mono_font())
                    .text_size(crate::theme::ui_text(TEXT_XS))
            } else {
                what.text_size(crate::theme::ui_text(TEXT_XS_H))
            }
        });
        let words = div()
            .relative()
            .min_w_0()
            .when_some(size, |words, size| {
                words.text_size(crate::theme::ui_text(size))
            })
            .child(
                div()
                    .opacity(shown)
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .min_w_0()
                    .when(!label.verb.is_empty(), |line| {
                        line.child(
                            div()
                                .flex_none()
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .child(crate::ui::shimmer::shimmer(
                                    format!("activity:{key}"),
                                    label.verb.clone(),
                                )),
                        )
                    })
                    .children(what)
                    .children(label.after.clone().map(|after| {
                        div()
                            .flex_none()
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .child(crate::ui::shimmer::shimmer(
                                format!("activity-after:{key}"),
                                after,
                            ))
                    })),
            )
            .children(through.and(self.before.as_ref()).map(|(before, _)| {
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .truncate()
                    .opacity(1. - shown)
                    .text_color(t.text_disabled)
                    .child(before.clone())
            }));
        Some(words)
    }
}

/// What the agent is doing, said as a verb and what it is on: the command it runs, the agent
/// it waits for, why it retries. A language puts the verb before or after what it is on, so the
/// words come from a whole sentence with `{what}` in it, split where `what` goes.
#[derive(Clone, PartialEq)]
pub struct Doing {
    verb: SharedString,
    /// The words after `what`, in a language that says them there.
    after: Option<SharedString>,
    what: Option<SharedString>,
    /// `what` is a command, set as typed.
    typed: bool,
}

impl Doing {
    pub(super) fn said(verb: impl Into<SharedString>) -> Self {
        Doing {
            verb: verb.into(),
            after: None,
            what: None,
            typed: false,
        }
    }

    fn on(sentence: &str, what: impl Into<SharedString>, typed: bool) -> Self {
        let what: SharedString = what.into();
        let (before, after) = sentence.split_once("{what}").unwrap_or((sentence, ""));
        let (before, after) = (before.trim(), after.trim());
        Doing {
            verb: before.to_owned().into(),
            after: (!after.is_empty()).then(|| after.to_owned().into()),
            what: Some(what),
            typed,
        }
    }

    /// Only the verb, when what it is on already shows above it.
    pub fn without_what(self) -> Self {
        let verb = match &self.after {
            Some(after) => format!("{} {after}", self.verb).trim().to_owned().into(),
            None => self.verb,
        };
        Doing::said(verb)
    }

    pub(super) fn whole(&self) -> SharedString {
        let parts = [Some(&self.verb), self.what.as_ref(), self.after.as_ref()];
        let words: Vec<&str> = parts
            .into_iter()
            .flatten()
            .map(|part| part.as_ref())
            .collect();
        words.join(" ").trim().to_owned().into()
    }
}

impl Activity {
    pub fn new(provider: &str, target: crate::core::Target) -> Self {
        Self {
            provider: provider.to_owned(),
            target,
            bench: None,
            turn: None,
            taken: None,
            agent: None,
            session: None,
            headed: false,
            said: Said::new(),
        }
    }

    pub fn set_headed(&mut self, headed: bool, cx: &mut Context<Self>) {
        if self.headed != headed {
            self.headed = headed;
            cx.notify();
        }
    }

    /// Whether the line says what the agent is doing, rather than how its turn stands.
    fn says_doing(&self) -> bool {
        self.said.label.is_some() && self.turn.as_ref().is_none_or(|turn| turn.on.is_none())
    }

    /// What this draws under the last row.
    pub(super) fn foot(&self) -> Foot {
        if self.says_doing() {
            return match self.headed {
                true => Foot::Bare,
                false => Foot::Doing,
            };
        }
        match &self.turn {
            Some(turn) => match turn.state {
                TurnPhase::Working if turn.on.is_none() => Foot::Due,
                TurnPhase::Failed | TurnPhase::NeedsYou | TurnPhase::Unknown => Foot::Bare,
                TurnPhase::Waiting if turn.wait.is_none() => Foot::Bare,
                _ => Foot::State,
            },
            None => Foot::Bare,
        }
    }

    /// Whether the line the rows head the running work with says it all, in place of this one.
    pub(super) fn heads_rows(&self) -> bool {
        self.headed && self.says_doing()
    }

    pub fn wear(&mut self, agent: &AgentRow, bench: WeakEntity<Workbench>, cx: &mut Context<Self>) {
        self.bench.get_or_insert(bench);
        let worn = self.agent.as_ref().is_some_and(|worn| {
            worn.id == agent.id
                && worn.provider == agent.provider
                && worn.face == agent.face
                && worn.group == agent.group
        });
        if !worn {
            self.agent = Some(agent.clone());
            cx.notify();
        }
    }

    /// Wears the mark of a team thread's session; answers whether it changed.
    pub(super) fn wear_session(&mut self, mark: SessionMark, cx: &mut Context<Self>) -> bool {
        let changed = self.session.as_ref() != Some(&mark);
        if changed {
            self.session = Some(mark);
            cx.notify();
        }
        changed
    }

    pub fn set_turn(&mut self, turn: Option<&TurnState>, cx: &mut Context<Self>) {
        if self.turn.as_ref() != turn {
            self.turn = turn.cloned();
            self.taken = None;
            cx.notify();
        }
    }

    fn mark(&self, cx: &App) -> AnyElement {
        match (&self.agent, &self.session) {
            (Some(agent), _) => agent.mark(21., cx),
            (None, Some(session)) => session.draw(&self.provider, 21., cx),
            (None, None) => ui::mark(&self.provider, 21., cx).into_any_element(),
        }
    }

    /// The line once the turn has ended, or while it works on a step it named: how it stands,
    /// said by the core, with the next steps as buttons. A failed turn's line is `trouble`'s. The
    /// calls a turn needs the person for are the chat's own rows below it, except one that only
    /// another chat shows, which the line opens there.
    fn state_line(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let turn = self.turn.as_ref()?;
        let elsewhere = match turn.state {
            TurnPhase::Failed => return None,
            TurnPhase::NeedsYou => Some(self.open_elsewhere(turn, cx)?),
            _ => None,
        };
        let maker = turn_line::maker(&self.provider, cx);
        let said = turn_line::said(turn, &maker, ui::time::now_ms())?;
        if turn_line::ticks(turn.state) {
            ui::clock::second(window, cx);
        }
        let take = |step: TurnStep, variant: Variant| {
            let label = turn_line::step_label(step)?;
            let agent = self.agent.as_ref()?.id.clone();
            let bench = self.bench.clone()?;
            let line = cx.entity().downgrade();
            Some(
                step_button(label, variant)
                    .disabled(self.taken.is_some())
                    .on_click(move |_, _, cx| {
                        let taken = super::shown::take(&bench, &agent, step, cx);
                        let line = line.clone();
                        line.update(cx, |line, cx| {
                            line.taken = Some(step);
                            cx.notify();
                        })
                        .ok();
                        cx.spawn(async move |cx| {
                            if !taken.await {
                                line.update(cx, |line, cx| {
                                    line.taken = None;
                                    cx.notify();
                                })
                                .ok();
                            }
                        })
                        .detach();
                    })
                    .into_any_element(),
            )
        };
        let buttons = match turn.state {
            TurnPhase::Done => (turn.done.iter())
                .flat_map(|done| &done.next)
                .filter_map(|next| {
                    let variant = match next.primary {
                        true => Variant::Primary,
                        false => Variant::Outline,
                    };
                    take(next.step, variant)
                })
                .collect(),
            TurnPhase::Waiting => self.go_first(turn, cx).into_iter().collect(),
            TurnPhase::Stopped => take(TurnStep::CarryOn, Variant::Outline)
                .into_iter()
                .collect(),
            _ => elsewhere.into_iter().collect(),
        };
        let key = SharedString::from(format!("turn:{}", cx.entity_id()));
        Some(
            centred(
                turn_line::line(self.mark(cx), &said, key, self.bench.as_ref(), buttons, cx)
                    .px(px(22.)),
                cx,
            )
            .pt(SPACE_3)
            .into_any_element(),
        )
    }

    /// Opens the call the turn needs the person for, when only another chat shows it.
    fn open_elsewhere(&self, turn: &TurnState, cx: &App) -> Option<AnyElement> {
        let agent = self.agent.as_ref()?.id.clone();
        let bench = self.bench.clone()?;
        let id = turn.call.as_ref()?.id.clone();
        let place = self.target.place();
        (bench.upgrade()?.read(cx)).waits_elsewhere(place, &id, &agent)?;
        let button = step_button(t!("Open ask"), Variant::Outline).on_click(move |_, _, cx| {
            bench
                .update(cx, |bench, cx| bench.open_in_asks(&id, &agent, cx))
                .ok();
        });
        Some(button.into_any_element())
    }

    /// Go first, while its heavy command waits in the host's line behind another.
    fn go_first(&self, turn: &TurnState, cx: &App) -> Option<AnyElement> {
        let wait = (turn.wait.as_ref()).filter(|wait| {
            wait.kind == TurnWaitKind::Line && wait.place.is_some_and(|at| at > 1)
        })?;
        let agent = self.agent.as_ref()?.id.as_str();
        let bench = self.bench.clone()?;
        let build = (bench
            .upgrade()?
            .read(cx)
            .this_view()?
            .load
            .as_ref()?
            .builds
            .iter())
        .find(|build| build.ahead.is_some() && build.agent_id.as_deref() == Some(agent))?
        .id;
        Some(
            crate::overload::go_first_button(
                "turn-go-first",
                self.target.clone(),
                build,
                wait.what.clone(),
                bench,
            )
            .sized(26., 10., TEXT_XS)
            .into_any_element(),
        )
    }

    pub fn set(&mut self, label: Option<Doing>, cx: &mut Context<Self>) {
        if self.said.set(label) {
            cx.notify();
        }
    }
}

impl Render for Activity {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.says_doing() {
            return self
                .state_line(window, cx)
                .unwrap_or_else(|| div().into_any_element());
        }
        if self.headed {
            return div().into_any_element();
        }
        ui::clock::second(window, cx);
        let t = Tokens::get(cx).clone();
        let seconds = self.said.since.elapsed().as_secs();
        let words = self.said.words(cx.entity_id(), Some(TEXT_SM), window, cx);
        let matrix = div().flex_none().child(crate::ui::state_mark::twinkle(
            SharedString::from(format!("activity-matrix:{}", cx.entity_id())),
            t.accent,
            0.92,
        ));
        let bar = div()
            .min_w_0()
            .py(px(LINE_PAD))
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(matrix)
            .children(words)
            .when(seconds > 0, |line| {
                line.child(
                    div()
                        .flex_none()
                        .font_family(crate::theme::mono_font())
                        .text_size(crate::theme::ui_text(TEXT_2XS))
                        .text_color(t.text_tertiary)
                        .child(format!("· {}", crate::ui::time::elapsed(seconds))),
                )
            });
        centred(div().px(px(22.)).child(bar), cx)
            .pt(SPACE_3)
            .into_any_element()
    }
}

fn step_button(label: &'static str, variant: Variant) -> Button {
    Button::new(
        SharedString::from(format!("turn-step-{label}")),
        label,
        variant,
    )
    .sized(26., 10., TEXT_XS)
}

/// The line under the last row.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Foot {
    #[default]
    Bare,
    /// What the agent is doing.
    Doing,
    /// Nothing yet, between the end of the work and how the core says it stands.
    Due,
    /// How the turn stands.
    State,
}

impl Foot {
    /// How tall it stands, with the space over it.
    pub(super) fn tall(self, window: &Window) -> f32 {
        let words = crate::theme::ui_text(TEXT_SM).to_pixels(window.rem_size());
        let line = window.text_style().line_height;
        let line = line.to_pixels(words.into(), window.rem_size());
        let tall = match self {
            Foot::Bare | Foot::Due => return 0.,
            Foot::Doing => px(2. * LINE_PAD) + line,
            Foot::State => px(turn_line::TALL).max(line),
        };
        (SPACE_3 + tall) / px(1.)
    }
}

/// The space over and under the words of the line under the last row.
const LINE_PAD: f32 = 5.;

/// The room after the chat's last row, kept on the footer rather than on the row so a row arriving
/// does not take it from the one before.
pub(super) const END_SPACE: f32 = 27.;

impl Chat {
    /// What the line under the last row says: nothing while a permission card already says
    /// what the turn waits on, else the running call's words, a retry, that it thinks,
    /// or that the agent is still on its way to a message sent to it.
    pub(super) fn activity(&self) -> Option<Doing> {
        if let Some(switching) = &self.switching {
            return Some(Doing::on(
                t!("Moving to {what}"),
                switching.name.clone(),
                false,
            ));
        }
        let head = self.state.as_ref()?;
        Some(match head.activity.as_ref()? {
            ChatActivity::Retrying {
                attempt,
                connection,
                reason,
            } => {
                let why = reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|why| !why.is_empty());
                let Some(why) = why else {
                    return Some(Doing::said(match (connection, attempt) {
                        (true, _) => t!("Reconnecting").to_owned(),
                        (false, Some(attempt)) => {
                            t!("Retrying, attempt {attempt}", attempt = attempt)
                        }
                        (false, None) => t!("Retrying").to_owned(),
                    }));
                };
                let sentence = match (connection, attempt) {
                    (true, _) => t!("Reconnecting: {what}").to_owned(),
                    (false, Some(attempt)) => {
                        t!("Retrying, attempt {attempt}: {what}", attempt = attempt)
                    }
                    (false, None) => t!("Retrying: {what}").to_owned(),
                };
                Doing::on(&sentence, why.to_owned(), false)
            }
            ChatActivity::Call { row } => doing(row),
            ChatActivity::Subagent { name, count } => {
                if *count > 1 {
                    Doing::said(t!("Waiting for {count} subagents", count = count))
                } else {
                    Doing::on(t!("Waiting for {what}"), name.clone(), false)
                }
            }
            ChatActivity::Thinking => Doing::said(t!("Thinking")),
            ChatActivity::Starting => Doing::said(t!("Starting agent")),
            ChatActivity::Connecting => Doing::said(t!("Connecting to agent session")),
        })
    }
}

impl Chat {
    /// Whether the agent is simply at work, which the line over its work says in one steady word.
    pub(super) fn just_works(&self) -> bool {
        use ChatActivity as A;
        let activity = (self.state.as_ref()).and_then(|head| head.activity.as_ref());
        self.switching.is_none()
            && matches!(
                activity,
                Some(A::Call { .. } | A::Subagent { .. } | A::Thinking)
            )
    }
}

/// What a running call is doing: its verb, and what it is on in its row's words.
fn doing(row: &ToolRow) -> Doing {
    use ToolFamily as F;
    use ToolIntent as I;
    let target = row.target.as_str();
    let subject = row.subject.as_deref().unwrap_or(target);
    if subject.trim().is_empty() {
        return said_action(row);
    }
    let agent = |name: &str| {
        if name.is_empty() || name.starts_with('@') {
            name.to_owned()
        } else {
            format!("@{name}")
        }
    };
    match (row.intent, row.family) {
        (I::Run | I::Test | I::Build | I::Git | I::Commit, F::Shell) => {
            Doing::on(t!("Running {what}"), target, true)
        }
        (I::Commit, _) => Doing::on(t!("Committing {what}"), target, false),
        (I::Wait, F::Waiting) if row.subject.is_some() => {
            Doing::on(t!("Waiting for {what}"), agent(subject), false)
        }
        (I::Wait, _) => Doing::on(t!("Waiting {what}"), target, false),
        (I::Message, _) => Doing::on(t!("Messaging {what}"), agent(subject), false),
        (I::Start, F::Agents) => Doing::on(t!("Starting {what}"), agent(subject), false),
        (I::Start, _) => Doing::on(t!("Starting {what}"), subject, false),
        (I::Read, F::Files | F::Shell) | (I::View, _) => {
            Doing::on(t!("Reading {what}"), subject, false)
        }
        (I::Search, F::Web) => Doing::on(t!("Searching the web for {what}"), subject, false),
        (I::Search, _) => Doing::on(t!("Searching for {what}"), subject, true),
        (I::List, _) => Doing::on(t!("Listing {what}"), subject, false),
        (I::Edit, _) => Doing::on(t!("Editing {what}"), target, false),
        (I::Write, _) => Doing::on(t!("Writing {what}"), target, false),
        (I::Open, _) => Doing::on(t!("Opening {what}"), target, false),
        (I::Click, F::Simulator) => Doing::on(t!("Tapping {what}"), target, false),
        (I::Click, _) => Doing::on(t!("Clicking {what}"), target, false),
        (I::Type, _) => Doing::on(t!("Typing {what}"), target, false),
        (I::Look, _) => Doing::said(t!("Taking a screenshot")),
        (I::Fetch, _) => Doing::on(t!("Reading {what}"), target, false),
        _ => said_action(row),
    }
}

/// A call's own word for what it does, or its kind's, when it says nothing it is on.
fn said_action(row: &ToolRow) -> Doing {
    match &row.activity {
        Some(activity) => Doing::said(activity.clone()),
        None => Doing::said(match row.action {
            ToolAction::Read => t!("Reading"),
            ToolAction::Edit => t!("Editing"),
            ToolAction::Delete => t!("Deleting"),
            ToolAction::Move => t!("Moving"),
            ToolAction::Search => t!("Searching"),
            ToolAction::Execute => t!("Running a command"),
            ToolAction::Think => t!("Thinking"),
            ToolAction::Fetch => t!("Fetching"),
            ToolAction::SwitchMode => t!("Switching mode"),
            ToolAction::Mcp | ToolAction::Other => t!("Working"),
        }),
    }
}

impl Workbench {
    /// Starts the session of `agent`'s chat again after it dropped, and attaches to it.
    pub fn reconnect(&mut self, agent: &str) {
        self.ask_chat(ChatAsk::Restart {
            agent: agent.to_owned(),
            held: false,
        });
    }

    /// A new chat with the same agent and account, in the same project.
    fn start_over(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(saved) = self
            .shown()
            .and_then(|view| view.workspace.agents.iter().find(|saved| saved.id == agent))
        else {
            return;
        };
        if !self.runs_there(&self.place(), &saved.project) {
            let (launcher, project) = (saved.provider.clone(), saved.project.clone());
            return self.open_chat_where_it_runs(
                self.place(),
                launcher,
                &project,
                None,
                (None, None),
                cx,
            );
        }
        let launcher = self.launchers().iter().find(|launcher| {
            launcher.provider == saved.provider
                && saved
                    .profile_id
                    .as_ref()
                    .is_none_or(|profile| launcher.id.ends_with(&format!(":{profile}")))
        });
        if let Some(launcher) = launcher {
            self.chat_target(agent).start_chat(
                launcher.id.clone(),
                saved.project.clone(),
                None,
                None,
            );
        }
    }

    /// Signs the chat's agent in the way it offered, then sends its failed turn again.
    fn authenticate_chat(&self, agent: &str, method: &str) {
        let target = self.chat_target(agent);
        let signed = target.request_typed::<call::AuthenticateChat>(Authenticate {
            agent_id: agent.to_owned(),
            method_id: method.to_owned(),
        });
        let agent = agent.to_owned();
        crate::desk::spawn(async move {
            match signed.await {
                Ok(_) => {
                    target.call_typed::<call::RetryFailed>(ChatAccountsParams { agent_id: agent })
                }
                Err(error) => eprintln!("sikemux: the agent did not sign in: {error}"),
            }
        });
    }

    /// Runs the agent's own sign-in in a terminal sheet when it has one, else opens the box
    /// that adds an account for it.
    fn sign_in_agent(&mut self, provider: &str, window: &mut Window, cx: &mut Context<Self>) {
        let sheet = self
            .agent_setup
            .found
            .iter()
            .flatten()
            .find(|found| found.kind == provider)
            .and_then(|found| crate::agents::setup::signing_in(&self.reads.catalog, found, None));
        match sheet {
            Some(sheet) => crate::agents::setup::run(self, sheet, cx),
            None => crate::accounts::sign_in_agent(self, provider, None, window, cx),
        }
    }

    /// Sends the chat's failed turn again.
    pub(crate) fn retry_failed(&self, agent: &str) {
        self.account_call::<call::RetryFailed>(agent);
    }

    fn account_call<C: Call<Params = ChatAccountsParams>>(&self, agent: &str) {
        self.chat_target(agent).call_typed::<C>(ChatAccountsParams {
            agent_id: agent.to_owned(),
        });
    }
}

/// What stands at the end of the rows when something went wrong: why the last turn
/// failed with what can be done about it, or that the session dropped.
pub(super) fn trouble(
    bench: &Workbench,
    agent: &AgentRow,
    chat: &Chat,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    // The line under the rows says where the chat is going instead.
    if chat.switching.is_some() {
        return None;
    }
    let head = chat.state.as_ref()?;
    let t = Tokens::get(cx).clone();
    let this = cx.weak_entity();
    let act = |label: &'static str,
               id: &'static str,
               run: fn(&mut Workbench, &str, &mut Context<Workbench>)| {
        action(&this, &agent.id, label, id, run).into_any_element()
    };
    let key = SharedString::from(format!("turn-failed:{}", agent.id));
    let failed = |parts: Vec<String>, buttons: Vec<AnyElement>, cx: &mut Context<Workbench>| {
        let said = turn_line::Said {
            word: t!("Failed").into(),
            phase: TurnPhase::Failed,
            parts: parts.into_iter().map(SharedString::from).collect(),
            agents: Vec::new(),
        };
        turn_line::line(agent.mark(21., cx), &said, key.clone(), None, buttons, cx)
            .flex_wrap()
            .px(px(22.))
            .py(SPACE_1H)
    };
    let dropped = matches!(
        head.connection,
        ChatConnection::Error | ChatConnection::Stopped
    );
    if dropped && !chat.is_new(cx) {
        let ended = head.ended.as_ref();
        let signed_out = ended.is_some_and(|ended| ended.failure == Some(FailureKind::SignIn));
        let reconnect = act(t!("Reconnect"), "chat-reconnect", |bench, agent, _| {
            bench.reconnect(agent)
        });
        let start_over = act(
            t!("Start new chat"),
            "chat-start-over",
            |bench, agent, cx| bench.start_over(agent, cx),
        );
        if signed_out {
            let name = bench.agent_name(&agent.provider);
            let offered = ended.map_or(&[][..], |ended| &ended.sign_in_methods);
            let (said, sign_in) = match &agent.place {
                crate::hosts::Place::This => {
                    let offered = terminal_sign_ins(bench, &agent.provider, offered, &this);
                    let (this, chat) = (this.clone(), agent.id.clone());
                    let provider = agent.provider.clone();
                    let kept_apart = chat_account(bench, agent, None)
                        .filter(|on| by_hand(&on.provider) && on.config_path.is_some())
                        .map(|on| on.id.clone());
                    let sign_in = Button::new(
                        "chat-sign-in-agent",
                        t!("Sign in to {name}", name = name),
                        Variant::Outline,
                    )
                    .on_click(move |_, window, cx| {
                        this.update(cx, |bench, cx| match &kept_apart {
                            Some(account) => crate::accounts::sign_in_then_move(
                                bench, &chat, account, window, cx,
                            ),
                            None => bench.sign_in_agent(&provider, window, cx),
                        })
                        .ok();
                    });
                    let sign_in = match offered.is_empty() {
                        true => vec![sign_in],
                        false => offered,
                    };
                    (t!("{agent} isn't signed in", agent = name), sign_in)
                }
                crate::hosts::Place::Account(key) => (
                    t!(
                        "{agent} isn't signed in on {host}",
                        agent = name,
                        host = bench.host_name(key)
                    ),
                    Vec::new(),
                ),
            };
            let parts = vec![
                said,
                t!("sign in, or pick another agent from the model menu").to_owned(),
            ];
            let buttons = (sign_in.into_iter())
                .map(IntoElement::into_any_element)
                .chain([reconnect, start_over])
                .collect();
            let row = failed(parts, buttons, cx);
            let card = signed_out_card(bench, agent, chat, Then::Reconnect, cx);
            let stack = div().flex().flex_col().child(row).children(card);
            return Some(centred(stack, cx).into_any_element());
        }
        let why = ended.and_then(|ended| ended.message.clone());
        let report = report_this(&agent.id, t!("The session dropped"), why.clone(), &this);
        let mut parts = vec![t!("the session dropped").to_owned()];
        parts.extend(why);
        let buttons = vec![reconnect, start_over, report];
        return Some(centred(failed(parts, buttons, cx), cx).into_any_element());
    }
    let error = head.error.clone()?;
    let failure = head.failure.as_ref();
    let network = failure.is_some_and(|failure| failure.kind == FailureKind::Network);
    let held = failure
        .is_some_and(|failure| matches!(failure.kind, FailureKind::Limit | FailureKind::Payment));
    let account = (held && agent.place == crate::hosts::Place::This)
        .then(|| chat_account(bench, agent, failure))
        .flatten();
    let maker = match account {
        Some(account) => crate::accounts::label(bench, account),
        None => turn_line::maker(&agent.provider, cx),
    };
    let verify_at = failure.and_then(|failure| failure.verify_at.clone());
    let parts = match head
        .turn
        .as_ref()
        .filter(|turn| turn.state == TurnPhase::Failed)
    {
        _ if verify_at.is_some() => error.lines().take(1).map(str::to_owned).collect(),
        Some(turn) => turn_line::said(turn, &maker, now_ms())
            .map(|said| said.parts.into_iter().map(String::from).collect())
            .unwrap_or_else(|| vec![error.clone()]),
        None if network => vec![t!("lost the connection to {maker}", maker = &maker)],
        None => vec![error],
    };
    let mut buttons = Vec::new();
    if network {
        buttons.push(act(t!("Retry now"), "chat-retry", |bench, agent, _| {
            bench.account_call::<call::RetryFailed>(agent)
        }));
        buttons.push(act(t!("Discard"), "chat-discard", |bench, agent, _| {
            bench.account_call::<call::DiscardFailed>(agent)
        }));
    }
    let kind = failure.map(|failure| failure.kind);
    // A failure with no known cause may be Sikemux's own.
    if matches!(kind, None | Some(FailureKind::Other | FailureKind::Unknown)) && verify_at.is_none()
    {
        buttons.push(report_this(&agent.id, &parts.join(": "), None, &this));
    }
    if held {
        let can = (head.turn.as_ref())
            .and_then(|turn| turn.failed.as_ref())
            .map(|failed| failed.can.as_slice())
            .unwrap_or_default();
        if can.contains(&Remedy::OtherAccount) {
            buttons.extend(other_accounts(bench, agent, failure, &this, cx));
        }
        let carry_on_with = failure.and_then(|failure| failure.carry_on_with.clone());
        if let Some(other) = carry_on_with {
            let (this, chat) = (this.clone(), agent.id.clone());
            let label = t!("Hand to {agent}", agent = bench.agent_name(&other));
            let button =
                Button::new("chat-hand-off", label, Variant::Outline).on_click(move |_, _, cx| {
                    let other = other.clone();
                    this.update(cx, |bench, cx| {
                        let to = crate::chat::model_picker::Moving {
                            profile: bench
                                .accounts
                                .current(&other)
                                .map(|profile| profile.id.clone()),
                            provider: other,
                            model: None,
                            model_provider: None,
                        };
                        bench.hand_off(&chat, to, false, cx);
                    })
                    .ok();
                });
            buttons.push(button.into_any_element());
        }
    }
    let verify = verify_at.is_some();
    if let Some(url) = verify_at {
        let verify = Button::new(
            "chat-verify-account",
            t!("Verify account"),
            Variant::Outline,
        )
        .on_click(move |_, _, cx| cx.open_url(&url));
        buttons.push(verify.into_any_element());
    } else if held {
        buttons.push(crate::batons::quota_banner_button(&agent.id, &this));
    }
    if held || verify {
        buttons.push(match chat.resumes_at() {
            Some(at) => quiet(
                &this,
                &agent.id,
                t!("Retry at {time}", time = turn_line::moment(at)),
                |bench, agent, _| bench.account_call::<call::CancelResume>(agent),
            )
            .tooltip(t!(
                "Sikemux sends your last message again then. Click to not send it."
            ))
            .into_any_element(),
            None => quiet(&this, &agent.id, t!("Retry").into(), |bench, agent, _| {
                bench.account_call::<call::RetryFailed>(agent)
            })
            .into_any_element(),
        });
    }
    if kind == Some(FailureKind::SignIn) {
        buttons.extend(
            account_ways(bench, agent, failure, &head.capabilities, &this)
                .into_iter()
                .map(IntoElement::into_any_element),
        );
    }
    let details = failure
        .and_then(|failure| failure.details.clone())
        .filter(|_| network);
    let details = details.map(|details| {
        div().pl(px(51.)).pr(px(22.)).pb(SPACE_1H).child(
            ui::mono(details, TEXT_3XS_H, cx)
                .whitespace_normal()
                .text_color(t.text_tertiary),
        )
    });
    let row = failed(parts, buttons, cx);
    let card = (kind == Some(FailureKind::SignIn))
        .then(|| signed_out_card(bench, agent, chat, Then::Retry, cx))
        .flatten();
    let stack = div()
        .flex()
        .flex_col()
        .child(row)
        .children(details)
        .children(card);
    Some(centred(stack, cx).into_any_element())
}

/// The sign-in card under a failed line, for a chat another host runs: one click there signs
/// its agent in on that host and picks the chat up again.
fn signed_out_card(
    bench: &Workbench,
    agent: &AgentRow,
    chat: &Chat,
    then: Then,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let card = super::sign_in_card::for_signed_out(bench, agent, chat, then, cx)?;
    Some(div().px(px(22.)).pt(SPACE_1H).pb(SPACE_2).child(card))
}

/// What an empty chat says while its session is not ready, in the welcome's place: that it
/// stopped or failed with a way back, or that a message waits for its agent to start. A
/// spawned agent's brief is that message, so its chat never shows the welcome. A chat taken
/// up again stays blank while its agent warms up unseen; None while the welcome belongs there.
pub(crate) fn connection_note(
    agent: &AgentRow,
    chat: &Chat,
    resumes: bool,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let connection = chat
        .state
        .as_ref()
        .map_or(ChatConnection::Connecting, |head| head.connection);
    let dropped = matches!(connection, ChatConnection::Error | ChatConnection::Stopped);
    let spawned = agent.lead.is_some();
    let awaits = chat.awaits_agent || spawned;
    if spawned && connection == ChatConnection::Ready {
        return Some(div().into_any_element());
    }
    if connection == ChatConnection::Ready || (!resumes && !dropped && !awaits) {
        return None;
    }
    if !dropped && !awaits {
        return Some(div().into_any_element());
    }
    let t = Tokens::get(cx).clone();
    let (icon, said) = match connection {
        ChatConnection::Starting => (Icon::Hourglass, t!("Starting agent…")),
        ChatConnection::Error => (Icon::Plug, t!("Structured session unavailable.")),
        ChatConnection::Stopped => (Icon::Plug, t!("Agent session stopped.")),
        _ => (Icon::Hourglass, t!("Connecting to agent session…")),
    };
    let this = cx.weak_entity();
    let row = div()
        .px(px(22.))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(SPACE_2)
        .child(ui::icon(icon, 14.).text_color(t.text_tertiary))
        .child(
            div()
                .text_size(crate::theme::ui_text(TEXT_SM))
                .text_color(t.text_secondary)
                .child(said),
        )
        .when(dropped, |row| {
            row.child(action(
                &this,
                &agent.id,
                t!("Reconnect"),
                "chat-reconnect",
                |bench, agent, _| bench.reconnect(agent),
            ))
            .child(action(
                &this,
                &agent.id,
                t!("Start new chat"),
                "chat-start-over",
                |bench, agent, cx| bench.start_over(agent, cx),
            ))
        });
    Some(centred(row, cx).into_any_element())
}

/// A quiet button that says what Sikemux will do on its own, such as when it retries.
fn quiet(
    this: &WeakEntity<Workbench>,
    agent: &str,
    label: String,
    run: fn(&mut Workbench, &str, &mut Context<Workbench>),
) -> Button {
    let (this, agent) = (this.clone(), agent.to_owned());
    Button::new(
        SharedString::from(format!("chat-quiet-{agent}")),
        label,
        Variant::Ghost,
    )
    .on_click(move |_, _, cx| {
        this.update(cx, |bench, cx| {
            run(bench, &agent, cx);
            bench.parts.redraw(&bench.parts.stage, cx);
        })
        .ok();
    })
}

fn saved<'a>(
    bench: &'a Workbench,
    agent: &AgentRow,
) -> Option<&'a sikemux_view::workspace::WorkspaceAgent> {
    bench.saved_agent_at(&agent.place, &agent.id)
}

/// The account the chat runs on, or ran on when its turn failed.
fn chat_account<'a>(
    bench: &'a Workbench,
    agent: &AgentRow,
    failure: Option<&sikemux_view::chat::ChatFailure>,
) -> Option<&'a Profile> {
    failure
        .and_then(|failure| failure.account.as_deref())
        .or_else(|| saved(bench, agent).and_then(|saved| saved.profile_id.as_deref()))
        .and_then(|id| bench.accounts.profile(id))
        .or_else(|| bench.accounts.current(&agent.provider))
}

/// The accounts the core says can take the chat on, once the one it runs on is at its limit, to
/// move it to as the chat's account control does: a button each for an agent whose chats only the
/// person moves, else one menu of them.
fn other_accounts(
    bench: &Workbench,
    agent: &AgentRow,
    failure: Option<&sikemux_view::chat::ChatFailure>,
    this: &WeakEntity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    if !matches!(
        bench.chat_target(&agent.id).place(),
        crate::hosts::Place::This
    ) {
        return Vec::new();
    }
    let on = chat_account(bench, agent, failure).map(|on| on.id.clone());
    let Some(takers) = on.and_then(|on| crate::accounts::takers(bench, &agent.id, &on, cx)) else {
        return Vec::new();
    };
    let others: Vec<(Profile, String)> = (takers.others.iter())
        .filter_map(|other| bench.accounts.profile(&other.id).cloned())
        .map(|other| {
            let name = crate::accounts::label(bench, &other);
            (other, name)
        })
        .collect();
    if by_hand(&agent.provider) {
        return carry_on_with(bench, agent, others, this);
    }
    if others.is_empty() {
        return Vec::new();
    }
    let (this, chat) = (this.clone(), agent.id.clone());
    let trigger = Button::new(
        "chat-other-account",
        t!("Use another account"),
        Variant::Outline,
    );
    vec![ui::menu_button(
        "chat-other-account-menu",
        gpui_kit::Anchor::BottomRight,
        trigger,
        move |mut popup, _, cx| {
            for (other, name) in &others {
                let (this, chat, other) = (this.clone(), chat.clone(), other.clone());
                popup = popup.item(ui::MenuRow::new(name.clone()).item(cx).on_click(
                    move |_, _, cx| {
                        this.update(cx, |bench, cx| {
                            crate::accounts::move_chat(bench, &chat, &other, cx)
                        })
                        .ok();
                    },
                ));
            }
            popup
        },
    )
    .into_any_element()]
}

/// "Carry on with Work · 62% left" for each account, the roomiest first and those not read last.
fn carry_on_with(
    bench: &Workbench,
    agent: &AgentRow,
    others: Vec<(Profile, String)>,
    this: &WeakEntity<Workbench>,
) -> Vec<AnyElement> {
    let model = saved(bench, agent).and_then(|saved| saved.model.as_deref());
    let left = |profile: &Profile| {
        crate::accounts::used(bench, profile, model)
            .map(|used| (100. - used).clamp(0., 100.).floor())
    };
    let mut others: Vec<(Profile, String, Option<f64>)> = (others.into_iter())
        .map(|(profile, name)| {
            let left = left(&profile);
            (profile, name, left)
        })
        .collect();
    sikemux_base::sort::by(&mut others, |a, b| {
        b.2.unwrap_or(-1.).total_cmp(&a.2.unwrap_or(-1.))
    });
    (others.into_iter())
        .map(|(profile, name, left)| {
            let label = match left {
                Some(left) => t!(
                    "Carry on with {name} · {left}% left",
                    name = name,
                    left = left
                ),
                None => t!("Carry on with {name}", name = name),
            };
            let (this, chat) = (this.clone(), agent.id.clone());
            Button::new(
                SharedString::from(format!("chat-carry-on-{}", profile.id)),
                label,
                Variant::Outline,
            )
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| {
                    crate::accounts::move_chat(bench, &chat, &profile, cx)
                })
                .ok();
            })
            .into_any_element()
        })
        .collect()
}

/// Opens a bug report about what went wrong in `agent`'s chat, said as `said`.
fn report_this(
    agent: &str,
    said: &str,
    more: Option<String>,
    this: &WeakEntity<Workbench>,
) -> AnyElement {
    let start = crate::screens::bug_report::Start::about(agent, said, more);
    crate::bug_ui::report_button("chat-report-this", start, this).into_any_element()
}

fn action(
    this: &WeakEntity<Workbench>,
    agent: &str,
    label: &'static str,
    id: &'static str,
    run: fn(&mut Workbench, &str, &mut Context<Workbench>),
) -> Button {
    let (this, agent) = (this.clone(), agent.to_owned());
    Button::new(id, label, Variant::Outline).on_click(move |_, _, cx| {
        this.update(cx, |bench, cx| {
            run(bench, &agent, cx);
            bench.parts.redraw(&bench.parts.stage, cx);
        })
        .ok();
    })
}

/// What the account the chat runs on can do about a turn it failed: sign in to it, or to the
/// agent when the chat has no account of its own.
fn account_ways(
    bench: &Workbench,
    agent: &AgentRow,
    failure: Option<&sikemux_view::chat::ChatFailure>,
    capabilities: &ChatCapabilities,
    this: &WeakEntity<Workbench>,
) -> Vec<Button> {
    let retry = action(
        this,
        &agent.id,
        t!("Retry"),
        "chat-retry-signed-in",
        |bench, agent, _| bench.retry_failed(agent),
    );
    // The accounts listed are this host's, and moving a chat to one is this host's to do. A
    // chat on another host signs in from the card under the line, or was signed in there.
    if !matches!(
        bench.chat_target(&agent.id).place(),
        crate::hosts::Place::This
    ) {
        return vec![retry];
    }
    let on = chat_account(bench, agent, failure).cloned();
    let name = match &on {
        Some(profile) => crate::accounts::label(bench, profile),
        None => bench
            .launchers()
            .iter()
            .find(|launcher| launcher.provider == agent.provider)
            .map_or_else(|| agent.provider.clone(), |launcher| launcher.label.clone()),
    };
    let on = on.filter(|on| !crate::accounts::signs_in_itself(on));
    if on.is_none() {
        let methods: Vec<Button> = (capabilities.sign_in_methods.iter())
            .filter_map(|method| {
                let SignInMethod::Agent {
                    id, name: label, ..
                } = method
                else {
                    return None;
                };
                let (this, chat, method) = (this.clone(), agent.id.clone(), id.to_owned());
                Some(
                    Button::new(
                        SharedString::from(format!("chat-sign-in-{id}")),
                        label.to_owned(),
                        Variant::Outline,
                    )
                    .on_click(move |_, _, cx| {
                        this.update(cx, |bench, _| bench.authenticate_chat(&chat, &method))
                            .ok();
                    }),
                )
            })
            .collect();
        if !methods.is_empty() {
            return methods;
        }
        let offered = &capabilities.sign_in_methods;
        let mut offered = terminal_sign_ins(bench, &agent.provider, offered, this);
        if !offered.is_empty() {
            offered.push(retry);
            return offered;
        }
    }
    let moves_on_sign_in = on.is_some();
    let (this, provider, account, chat) = (
        this.clone(),
        agent.provider.clone(),
        on.map(|on| on.id),
        agent.id.clone(),
    );
    let sign_in = Button::new(
        "chat-sign-in",
        t!("Sign in to {name}", name = name),
        Variant::Outline,
    )
    .on_click(move |_, window, cx| {
        this.update(cx, |bench, cx| match &account {
            Some(account) => crate::accounts::sign_in_then_move(bench, &chat, account, window, cx),
            None => bench.sign_in_agent(&provider, window, cx),
        })
        .ok();
    });
    match moves_on_sign_in {
        true => vec![sign_in],
        false => vec![sign_in, retry],
    }
}

/// The terminal sign-ins an agent offers itself, for one the catalog has no sign-in for.
fn terminal_sign_ins(
    bench: &Workbench,
    provider: &str,
    offered: &[SignInMethod],
    this: &WeakEntity<Workbench>,
) -> Vec<Button> {
    let known = bench.reads.catalog.kind(provider);
    if known.is_some_and(|known| known.login.is_some()) {
        return Vec::new();
    }
    let button = |method: &SignInMethod| {
        let SignInMethod::Terminal {
            id,
            name,
            args,
            env,
            ..
        } = method
        else {
            return None;
        };
        let (this, provider) = (this.clone(), provider.to_owned());
        let (args, env) = (args.clone(), env.clone());
        let button = Button::new(
            SharedString::from(format!("chat-sign-in-{id}")),
            name.clone(),
            Variant::Outline,
        );
        Some(button.on_click(move |_, _, cx| {
            this.update(cx, |bench, cx| {
                let (args, env) = (args.clone(), env.clone());
                crate::agents::setup::sign_in_offered(bench, &provider, args, env, cx);
            })
            .ok();
        }))
    };
    offered.iter().filter_map(button).collect()
}

/// A line at the end of the rows, in the column the rows are read in.
fn centred(line: Div, cx: &App) -> Div {
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(line.w_full().max_w(super::column::rows(cx)))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// The plan the agent keeps for the turn, folded behind its name until the reader opens it.
pub(super) fn plan(
    agent: &AgentRow,
    chat: &Chat,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let plan = chat.state.as_ref()?.plan.as_ref()?;
    let t = Tokens::get(cx).clone();
    let open = chat.plan_open;
    let this = cx.weak_entity();
    let agent = agent.id.clone();
    let done = (plan.iter())
        .filter(|entry| entry.status == PlanStatus::Completed)
        .count();
    let summary = div()
        .id("chat-plan")
        .flex()
        .items_center()
        .gap(px(5.))
        .text_size(crate::theme::ui_text(TEXT_2XS))
        .text_color(t.text_disabled)
        .cursor_pointer()
        .child(motion::turn(
            format!("plan-chevron:{agent}"),
            motion::fold_angle(open),
            motion::DETAIL_FOLD,
            ui::icon(Icon::Chevron, 10.).text_color(t.text_disabled),
        ))
        .child(t!("Plan"))
        .child(t!("{done} of {total}", done = done, total = plan.len()))
        .clicks({
            let agent = agent.clone();
            move |_, _, cx| {
                this.update(cx, |bench, cx| {
                    if let Some(chat) = bench.chats.open.get_mut(&agent) {
                        chat.plan_open = !chat.plan_open;
                    }
                    bench.parts.redraw_stage(cx);
                })
                .ok();
            }
        });
    let shown = open.then(|| {
        div()
            .id("chat-plan-steps")
            .mt(SPACE_2)
            .max_h(px(420.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(SPACE_1H)
            .children(
                plan.iter()
                    .enumerate()
                    .map(|(index, entry)| plan_step(&agent, index, entry, cx)),
            )
    });
    Some(
        centred(
            div()
                .px(px(22.))
                .py(SPACE_1H)
                .flex()
                .flex_col()
                .child(summary)
                .children(shown),
            cx,
        )
        .into_any_element(),
    )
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
            .border(crate::theme::border())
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
                .text_size(crate::theme::ui_text(TEXT_XS))
                .line_height(px(16.))
                .text_color(ink)
                .child(entry.content.clone()),
        )
        .into_any_element()
}
