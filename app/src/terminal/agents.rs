//! What passes between a terminal and the agents: who may read it, and its lines handed to one.

use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, ElementId, Entity, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, SharedString, StatefulInteractiveElement,
    Styled, Window,
};
use sikemux_calls::call;
use sikemux_calls::session::ReaderParams;
use sikemux_calls::spare::RunCommandParams;
use sikemux_view::device::DeviceView;
use sikemux_wire::protocol::{SessionId, SessionInfo};
use sikemux_wire::pty::shell_protocol::{PtyShellMetadataEvent, ShellBoundary, SshLink};
use sikemux_wire::terminal::GridPoint;
use tokio::sync::oneshot;

use super::{routed, session_info, TermKey, Terminal};
use crate::chat::terminal_card;
use crate::core::TerminalAsk;
use crate::desk::DeskItem;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, TEXT_XS};
use crate::to_agent::{self, Recipient};
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

/// The most lines of a failure an agent is handed; the end says why it failed.
const MOST_QUOTED: u64 = 200;
const PILL_HEIGHT: f32 = 22.;

/// What a terminal is called: its process, its SSH host, or how it was started.
pub(crate) fn name_of(session: &SessionInfo) -> String {
    (session.task.as_ref().map(|task| task.label.clone()))
        .or_else(|| session.ssh_alias.clone())
        .or_else(|| session.rail_name.clone())
        .or_else(|| session.window_title.clone())
        .or_else(|| session.title.clone())
        .or_else(|| session.shell.clone())
        .unwrap_or_else(|| t!("Terminal").to_owned())
}

/// What a terminal on a chat's desk is called: the command it runs now, else its shell.
pub(crate) fn desk_name_of(session: &SessionInfo) -> String {
    (session.command.clone())
        .or_else(|| session.shell.clone())
        .unwrap_or_else(|| name_of(session))
}

/// Whether the process a terminal ran ended badly, and not because it was stopped.
pub(crate) fn process_failed(session: &SessionInfo) -> bool {
    let exit = session.exit.as_ref();
    session.task.is_some() && !session.killed && exit.is_some_and(|exit| exit.code != Some(0))
}

/// The block of an agent's reply that suggests a command.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Suggested {
    pub agent: String,
    pub block: ElementId,
}

/// A command an agent suggested for one terminal.
pub(crate) struct Suggestion {
    pub id: TermKey,
    pub command: SharedString,
    pub whose: SharedString,
    pub over_ssh: bool,
    pub used: Option<Used>,
}

/// What became of a suggested command the person used.
#[derive(Clone, Copy)]
pub(crate) enum Used {
    Pasted,
    Ran {
        /// The terminal it was typed into, while that shell has yet to say how it ended.
        waiting: Option<TermKey>,
        started: bool,
        code: Option<i32>,
    },
}

/// The lines a command that failed took, and its exit code when it had one.
struct Failure {
    first: u64,
    last: u64,
    code: Option<i64>,
}

impl Terminal {
    fn blank(&self, line: u64) -> Option<bool> {
        let row = self.row(line)?;
        Some(row.spans.iter().all(|span| span.text.trim().is_empty()))
    }

    /// Whether text on any of these rows of the screen comes within `width` of its right edge.
    fn writes_past(&self, rows: std::ops::Range<u16>, width: Pixels) -> bool {
        let taken = (width / self.cell.width).ceil() as usize;
        let free = usize::from(self.screen.header.cols).saturating_sub(taken);
        let top = self.top_line();
        rows.filter_map(|row| self.row(top + u64::from(row)))
            .any(|row| row.text().trim_end().chars().count() > free)
    }

    /// The failure whose last line is on screen now: the process this terminal ran, or its
    /// shell's last command.
    fn failure(&self, session: &SessionInfo) -> Option<Failure> {
        let header = &self.screen.header;
        let end = header.history_end + u64::from(header.rows);
        let (first, last, code) = match &session.exit {
            Some(exit) => {
                let last = (end.checked_sub(1)).filter(|_| process_failed(session))?;
                (self.first_line(), last, exit.code.map(i64::from))
            }
            None => {
                let failed =
                    (self.shell.as_ref()?.failed).filter(|failed| failed.cols == header.cols)?;
                (failed.first, failed.last, Some(i64::from(failed.exit_code)))
            }
        };
        let last = (first..=last.min(end.saturating_sub(1)))
            .rev()
            .map_while(|line| Some((line, self.blank(line)?)))
            .find_map(|(line, blank)| (!blank).then_some(line))?;
        let top = self.top_line();
        (top..top + u64::from(header.rows))
            .contains(&last)
            .then_some(Failure {
                first: first.max((last + 1).saturating_sub(MOST_QUOTED)),
                last,
                code,
            })
    }
}

/// What floats over the terminal's text: the agents that may read it, and a way to ask one
/// about what just failed.
pub(super) fn floats(
    bench: &Workbench,
    this: &Entity<Workbench>,
    id: TermKey,
    terminal: &Terminal,
    window: &Window,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(session) = session_info(bench, id) else {
        return Vec::new();
    };
    let ask = terminal
        .failure(session)
        .filter(|_| session.agent_id.is_none() && terminal.cell.height > px(0.))
        .filter(|_| to_agent::nearest(bench).is_some())
        .map(|failure| ask_pill(this, id, terminal, failure, window, cx));
    let readers = (!session.readers.is_empty())
        .then(|| readers(bench, this, id, session, terminal, window, cx));
    ask.into_iter().chain(readers).collect()
}

/// A chip for each agent that may read the terminal, whose × stops it.
fn readers(
    bench: &Workbench,
    this: &Entity<Workbench>,
    id: TermKey,
    session: &SessionInfo,
    terminal: &Terminal,
    window: &Window,
    cx: &App,
) -> AnyElement {
    const CHIP_ROOM: Pixels = px(34.);
    const CHIP_WIDTH: Pixels = px(200.);
    let t = Tokens::get(cx);
    let chips = session.readers.iter().map(|agent| {
        let row = bench.agent_by_id(agent);
        let name = row.map_or_else(
            || t!("An agent").to_owned(),
            |row| match &row.name {
                Some(name) => format!("@{name}"),
                None => row.title,
            },
        );
        let reader = agent.clone();
        let stop = window.listener_for(this, move |bench, _: &gpui_kit::ClickEvent, _, _| {
            (bench.terminals.target(id, &bench.asks)).call_typed::<call::StopReading>(
                ReaderParams {
                    id: id.session,
                    agent_id: reader.clone(),
                },
            );
        });
        div()
            .h(px(24.))
            .pl(SPACE_2)
            .pr(SPACE_1)
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .rounded_full()
            .bg(t.surface_overlay)
            .border(theme::border())
            .border_color(t.border_strong)
            .shadow(theme::shadow_small())
            .font_family(theme::ui_font())
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_secondary)
            .child(ui::icon(Icon::Eye, 13.).flex_none().text_color(t.accent))
            .child(
                div()
                    .max_w(px(180.))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_primary)
                    .child(name),
            )
            .child(t!("reading"))
            .child(
                BaseButton::new(SharedString::from(format!("stop-reading-{agent}")))
                    .focusable(false)
                    .tab_stop(false)
                    .accessibility_label(t!("Stop reading"))
                    .size(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .text_color(t.text_tertiary)
                    .hover(|stop| stop.bg(t.surface_chosen).text_color(t.text_primary))
                    .tooltip(ui::tooltip(t!("Stop reading")))
                    .on_click(stop)
                    .child(ui::icon(Icon::Close, 11.)),
            )
    });
    let finding = terminal.find.is_some();
    let rows = terminal.screen.header.rows;
    let under = (CHIP_ROOM * session.readers.len() as f32 / terminal.cell.height).ceil() as u16;
    let covers = |rows: std::ops::Range<u16>| terminal.writes_past(rows, CHIP_WIDTH);
    let low = !finding && covers(0..under) && !covers(rows.saturating_sub(under)..rows);
    div()
        .absolute()
        .block_mouse_except_scroll()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .map(|chips| match low {
            true => chips.bottom(px(10.)),
            false => chips.top(px(if finding { 50. } else { 10. })),
        })
        .right(px(10.))
        .flex()
        .flex_col()
        .items_end()
        .gap(SPACE_1)
        .children(chips)
        .into_any_element()
}

/// The button at the end of a failure's last line that hands the failure to an agent.
fn ask_pill(
    this: &Entity<Workbench>,
    id: TermKey,
    terminal: &Terminal,
    failure: Failure,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let asked = terminal.asked == Some(failure.last);
    let row = (failure.last - terminal.top_line()) as f32;
    let top = SPACE_2 + terminal.cell.height * row + (terminal.cell.height - px(PILL_HEIGHT)) / 2.;
    let range = (
        GridPoint {
            line: failure.first,
            col: 0,
        },
        GridPoint {
            line: failure.last,
            col: terminal.screen.header.cols.saturating_sub(1),
        },
    );
    let ask = window.listener_for(this, move |bench, _: &gpui_kit::ClickEvent, window, cx| {
        let Some(to) = to_agent::nearest(bench) else {
            return;
        };
        if let Some(terminal) = bench.terminals.open.get_mut(&id) {
            terminal.asked = Some(failure.last);
        }
        bench.terminals.redraw(id, cx);
        hand_over(bench, id, range, failure.code, to, window, cx);
    });
    div()
        .absolute()
        .block_mouse_except_scroll()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .top(top)
        .right(px(10.))
        .child(
            BaseButton::new("ask-about-failure")
                .focusable(false)
                .tab_stop(false)
                .accessibility_label(t!("Ask an agent about this failure"))
                .h(px(PILL_HEIGHT))
                .pl(px(7.))
                .pr(px(9.))
                .flex()
                .items_center()
                .gap(px(5.))
                .rounded_full()
                .bg(t.surface_raised)
                .border(theme::border())
                .border_color(t.border_strong)
                .font_family(theme::ui_font())
                .font_weight(FontWeight::MEDIUM)
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_primary)
                .child(ui::icon(Icon::Agent, 12.).text_color(t.live))
                .child(t!("Ask"))
                .map(|pill| match asked {
                    true => pill.opacity(0.4),
                    false => pill
                        .cursor_pointer()
                        .hover(|pill| pill.bg(t.surface_overlay))
                        .tooltip(ui::tooltip(t!("Ask an agent about this failure")))
                        .on_click(ask),
                }),
        )
        .into_any_element()
}

/// Hands a failure to an agent as [`quote`] does, and puts the terminal beside its chat.
fn hand_over(
    bench: &mut Workbench,
    id: TermKey,
    range: (GridPoint, GridPoint),
    code: Option<i64>,
    to: Recipient,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if let Recipient::Agent(agent) = &to {
        bench.show_beside(agent, id, cx);
    }
    quote(bench, id, range, code, to, window, cx);
}

/// Puts lines of the terminal in an agent's composer, under a line saying which terminal they
/// came from and how its command ended, and brings the agent forward.
pub(super) fn quote(
    bench: &mut Workbench,
    id: TermKey,
    range: (GridPoint, GridPoint),
    code: Option<i64>,
    to: Recipient,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let chat_place = match &to {
        Recipient::Agent(agent) => bench.chat_target(agent).place().clone(),
        Recipient::NewChat { place, .. } => place.clone(),
    };
    // An agent names a terminal by its number, which means another one on another host.
    let known = (chat_place == bench.terminals.place(id)).then_some(id.session);
    let session = session_info(bench, id);
    let mut heading = match session {
        Some(session) => format!("From the terminal \"{}\"", name_of(session)),
        None => "From a terminal".to_owned(),
    };
    // The core tells the agent where a terminal it knows by number is.
    if let Some(session) = session.filter(|_| known.is_none()) {
        let folder = (bench.terminals.open.get(&id))
            .and_then(|terminal| terminal.shell.as_ref()?.cwd.as_ref())
            .or(session.project.as_ref());
        if session.ssh_alias.is_some() {
            heading.push_str(" over SSH");
        } else if let Some(folder) = folder {
            heading.push_str(&format!(" in {folder}"));
        }
    }
    if let Some(code) = code {
        heading.push_str(&format!(", exit {code}"));
    }
    let (reply, text) = oneshot::channel();
    let _ = bench.asks.send(routed(
        &bench.terminals.places,
        id,
        TerminalAsk::Text {
            range: Some(range),
            reply,
        },
    ));
    let text = async move {
        let text = text.await.ok()?;
        let fenced = match known {
            Some(session) => to_agent::terminal_fence(session, &text),
            None => to_agent::code_fence(&text),
        };
        Some(format!("{heading}:\n\n{fenced}\n"))
    };
    to_agent::send(bench, to, text, window, cx);
}

impl Workbench {
    /// Brings the terminal out on `agent`'s desk, beside its chat, when both live on the same host.
    pub(crate) fn show_beside(&mut self, agent: &str, id: TermKey, cx: &mut Context<Self>) {
        let place = self.terminals.place(id);
        if place != *self.chat_target(agent).place() {
            return;
        }
        let title = session_info(self, id).map_or_else(|| t!("Terminal").to_owned(), name_of);
        let session = id.session;
        self.put_on_desk(
            agent,
            DeskItem::Terminal {
                place,
                session,
                title,
            },
            true,
            cx,
        );
    }

    /// The terminals open here whose readers, end or connection `view` changes.
    pub(crate) fn terminals_moved(&self, place: &Place, view: &DeviceView) -> Vec<TermKey> {
        let Some(shown) = self.view_at(place) else {
            return Vec::new();
        };
        let state =
            |session: &SessionInfo| (session.readers.clone(), session.exit.clone(), session.ssh);
        (view.sessions.iter())
            .map(|session| (self.terminals.key(place, session.id), session))
            .filter(|(key, _)| self.terminals.open.contains_key(key))
            .filter(|(_, session)| {
                let before = shown.sessions.iter().find(|held| held.id == session.id);
                before.map(state) != Some(state(session))
            })
            .map(|(key, _)| key)
            .collect()
    }

    /// What the block `suggested` offers: its one line of `code`, for a terminal that is still
    /// there and is the person's own.
    pub(crate) fn suggestion(
        &self,
        suggested: &Suggested,
        session: SessionId,
        code: &str,
    ) -> Option<Suggestion> {
        let command = code.trim();
        if command.is_empty() || command.chars().any(char::is_control) {
            return None;
        }
        let place = self.chat_target(&suggested.agent).place().clone();
        let id = self.terminals.key(&place, session);
        let info = session_info(self, id).filter(|info| info.agent_id.is_none())?;
        let over_ssh = info.ssh_alias.is_some();
        Some(Suggestion {
            id,
            command: command.to_owned().into(),
            whose: terminal_card::whose(self, &name_of(info), &place, over_ssh),
            over_ssh,
            used: self.terminals.used.get(suggested).copied(),
        })
    }

    /// Runs a suggested command, or over SSH only puts it at the prompt, and shows the terminal
    /// beside the chat.
    pub(crate) fn use_suggestion(
        &mut self,
        suggested: &Suggested,
        suggestion: &Suggestion,
        cx: &mut Context<Self>,
    ) {
        let id = suggestion.id;
        if self.terminals.used.contains_key(suggested) {
            return;
        }
        let Some(session) = session_info(self, id) else {
            self.notify(toast::error(t!("That terminal is closed")), cx);
            return;
        };
        if session.ssh_alias.is_some() {
            if session.ssh != Some(SshLink::Connected) {
                self.notify(toast::error(t!("That terminal is not connected")), cx);
                return;
            }
            self.show_beside(&suggested.agent, id, cx);
            super::hand_to(self, id, suggestion.command.to_string(), cx);
            self.suggestion_used(suggested, Some(Used::Pasted), cx);
            return;
        }
        let used = Used::Ran {
            waiting: self.terminals.open.contains_key(&id).then_some(id),
            started: false,
            code: None,
        };
        self.suggestion_used(suggested, Some(used), cx);
        let asked = (self.terminals.target(id, &self.asks)).request_typed::<call::RunCommand>(
            RunCommandParams {
                id: id.session,
                command: suggestion.command.to_string(),
            },
        );
        let suggested = suggested.clone();
        cx.spawn(async move |bench, cx| {
            let ran = asked.await;
            let _ = bench.update(cx, |bench, cx| match ran {
                Ok(session) => {
                    let ran_in = TermKey { session, ..id };
                    if ran_in != id {
                        let used = Used::Ran {
                            waiting: None,
                            started: true,
                            code: None,
                        };
                        bench.suggestion_used(&suggested, Some(used), cx);
                    }
                    bench.show_beside(&suggested.agent, ran_in, cx);
                }
                Err(error) => {
                    bench.suggestion_used(&suggested, None, cx);
                    let said = t!("The command did not run: {error}", error = error);
                    bench.notify(toast::error(said), cx);
                }
            });
        })
        .detach();
    }

    fn suggestion_used(
        &mut self,
        suggested: &Suggested,
        used: Option<Used>,
        cx: &mut Context<Self>,
    ) {
        match used {
            Some(used) => self.terminals.used.insert(suggested.clone(), used),
            None => self.terminals.used.remove(suggested),
        };
        self.redraw_chat(&suggested.agent, cx);
    }

    /// Notes how a suggested command ended, once the shell it was typed into says so.
    pub(crate) fn suggestion_moved(
        &mut self,
        id: TermKey,
        event: &PtyShellMetadataEvent<u64>,
        cx: &mut Context<Self>,
    ) {
        let mut ended = Vec::new();
        for (suggested, used) in &mut self.terminals.used {
            let Used::Ran {
                waiting,
                started,
                code,
            } = used
            else {
                continue;
            };
            if *waiting != Some(id) {
                continue;
            }
            match event.boundary {
                ShellBoundary::CommandExecuted => *started = true,
                ShellBoundary::CommandFinished if *started => {
                    *code = event.exit_code;
                    *waiting = None;
                    ended.push(suggested.agent.clone());
                }
                _ => {}
            }
        }
        for agent in ended {
            self.redraw_chat(&agent, cx);
        }
    }
}
