//! The tab rail's Terminals page: the project's processes, failures first, then its shells, then
//! the terminals on its chats' desks.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled,
};
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_calls::ports::PortOwner;
use sikemux_calls::session::SessionParams;
use sikemux_calls::tasks::RunView;
use sikemux_view::layout::{At, OpenTab, PaneKind, Tab as LayoutTab};
use sikemux_view::runs::RunStatus;
use sikemux_wire::protocol::{SessionId, SessionInfo};
use sikemux_wire::pty::shell_protocol::SshLink;

use crate::agents::rows::AgentRow;
use crate::agents::{
    elsewhere_chip, faded, new_row, other_host, page_body, page_header, rail_empty, scope_switch,
    EDGE_FADE,
};
use crate::core::Target;
use crate::desk::DeskItem;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::process_share;
use crate::reads::Read;
use crate::theme::{Tokens, SPACE_1, SPACE_2, SPACE_2H, TEXT_2XS};
use crate::ui::{self, IconButton, Row};
use crate::workbench::actions;
use crate::workbench::{Strip, Workbench};

/// The most letters of a shell's folder a row shows.
const SHOWN_FOLDER: usize = 22;

/// The project's processes and shells, or every project's, to bring forward or start.
pub(crate) fn terminals_page(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let strips: Vec<Strip> = if bench.rails.all_projects {
        (bench.projects().iter())
            .map(|project| Strip::Project(project.id.clone()))
            .chain([Strip::Terminals])
            .collect()
    } else {
        bench.strip().into_iter().collect()
    };
    let processes: Vec<AnyElement> = (processes(bench).into_iter())
        .map(|listed| process_row(bench, listed, cx))
        .collect();
    let shells = shell_rows(bench, &strips, cx);
    let in_chats: Vec<AnyElement> = (chat_terminals(bench).into_iter())
        .map(|listed| chat_terminal_row(bench, listed, cx))
        .collect();
    let only_shells = processes.is_empty();
    let only_chats = only_shells && shells.is_empty();
    let empty = (only_chats && in_chats.is_empty()).then(|| nothing(bench, &strips, cx));
    let connects = !bench.reads.ssh_hosts.is_empty() || !bench.reads.tailscale.peers.is_empty();
    let terminals = starts_here(bench);
    page_body()
        .child(page_header(t!("Terminals"), bench, cx))
        .child(
            div()
                .flex_none()
                .pt(SPACE_1)
                .px(SPACE_2H)
                .children(terminals.then(|| {
                    new_row(
                        "new-terminal",
                        Icon::Plus,
                        t!("New terminal"),
                        opens_in_project(bench).then_some(actions::NewTerminal::ID),
                        cx,
                    )
                    .children(elsewhere_chip("new-terminal-copy", bench, cx))
                    .on_click(cx.listener(|bench, _, _, cx| bench.new_terminal(cx)))
                }))
                .when(connects, |tools| {
                    tools.child(
                        new_row(
                            "connect-ssh",
                            Icon::Server,
                            t!("New SSH terminal"),
                            actions::OpenHost::ID,
                            cx,
                        )
                        .on_click(cx.listener(|bench, _, window, cx| {
                            bench.toggle_picker(crate::pickers::picker::Picking::Hosts, window, cx)
                        })),
                    )
                })
                .child(div().mt(SPACE_2).child(scope_switch(bench, cx))),
        )
        .child(faded(
            div()
                .id("terminals-scroll")
                .size_full()
                .pt(px(EDGE_FADE))
                .px(SPACE_2H)
                .pb(px(EDGE_FADE))
                .overflow_y_scroll()
                .children(empty)
                .when(!processes.is_empty(), |page| {
                    page.child(
                        ui::Group::new(t!("Processes"), "")
                            .first()
                            .children(processes),
                    )
                })
                .when(!shells.is_empty(), |page| {
                    page.child(
                        ui::Group::new(t!("Shells"), "")
                            .when(only_shells, ui::Group::first)
                            .children(shells),
                    )
                })
                .when(!in_chats.is_empty(), |page| {
                    page.child(
                        ui::Group::new(t!("In chats"), "")
                            .when(only_chats, ui::Group::first)
                            .children(in_chats),
                    )
                }),
            cx,
        ))
        .into_any_element()
}

/// Whether the New terminal shortcut opens one in the project, not on the desk of a chat in front.
fn opens_in_project(bench: &Workbench) -> bool {
    bench.chat_for_new_terminal().is_none()
}

/// Whether a new terminal can open in the project in front, whose work may be kept elsewhere.
fn starts_here(bench: &Workbench) -> bool {
    !opens_in_project(bench) || bench.runs_processes()
}

fn nothing(bench: &Workbench, strips: &[Strip], cx: &App) -> AnyElement {
    if strips.is_empty() {
        return rail_empty(
            Icon::Terminal,
            t!("No project open"),
            Some((actions::OpenProject::ID, t!("to open one"))),
            cx,
        )
        .into_any_element();
    }
    let title = match (bench.rails.all_projects, bench.project(), other_host(bench)) {
        (false, Some(project), Some(host)) => {
            t!(
                "No terminals in {project} on {host}",
                project = project.name,
                host = host
            )
        }
        _ => t!("No terminals open").to_owned(),
    };
    rail_empty(
        Icon::Terminal,
        title,
        (opens_in_project(bench) && starts_here(bench))
            .then_some((actions::NewTerminal::ID, t!("to start one"))),
        cx,
    )
    .into_any_element()
}

fn session_in_front(bench: &Workbench, id: u64) -> Option<&SessionInfo> {
    (bench.shown()?.sessions.iter()).find(|session| session.id == id)
}

/// The last run of each process that is going, or that failed and whose terminal is still
/// there to read: failures first, then the newest.
fn processes(bench: &Workbench) -> Vec<&RunView> {
    let here = bench.watched.project.as_deref();
    let mut keys = std::collections::HashSet::new();
    let mut listed: Vec<&RunView> = (bench.feeds.in_front().runs.iter().rev())
        .filter(|listed| bench.rails.all_projects || Some(listed.run.project.as_str()) == here)
        .filter(|listed| keys.insert(listed.terminal_key.as_str()))
        .filter(|listed| {
            listed.run.status.is_active()
                || failed(listed)
                    && (listed.run.pty_id).is_none_or(|id| session_in_front(bench, id).is_some())
        })
        .collect();
    sikemux_base::sort::by_key(&mut listed, |listed| !failed(listed));
    listed
}

fn failed(listed: &RunView) -> bool {
    listed.run.status == RunStatus::Failed
}

/// Whether the Terminals page has anything open to list.
pub(crate) fn any_listed(bench: &Workbench) -> bool {
    let is_terminal = |tab: &LayoutTab| {
        crate::tabs::first_view(&tab.pane).is_some_and(|(kind, _)| kind == PaneKind::Terminal)
    };
    bench.rails.all_projects
        || (bench.strip()).is_some_and(|strip| bench.tabs(&strip).iter().any(is_terminal))
        || !processes(bench).is_empty()
        || !chat_terminals(bench).is_empty()
}

/// Whether a process the Terminals page lists has failed.
pub(crate) fn any_failed(bench: &Workbench) -> bool {
    processes(bench).first().is_some_and(|first| failed(first))
}

fn noted(text: impl Into<SharedString>, ink: Option<Hsla>, cx: &App) -> AnyElement {
    ui::mono(text, TEXT_2XS, cx)
        .flex_none()
        .whitespace_nowrap()
        .pr(SPACE_1)
        .when_some(ink, |note, ink| note.text_color(ink))
        .into_any_element()
}

fn process_row(bench: &Workbench, listed: &RunView, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let run = &listed.run;
    let broke = failed(listed);
    let going = run.status.is_active();
    let label = run.label.clone().unwrap_or_else(|| run.task_id.clone());
    let served = (run.pty_id).and_then(|session| bench.served_by(&bench.place(), session));
    let elsewhere = (bench.rails.all_projects)
        .then(|| {
            (bench.projects().iter())
                .find(|project| project.path.as_os_str() == run.project.as_str())
        })
        .flatten()
        .map(|project| project.name.clone());
    let note = match (run.exit_code, &served, run.status) {
        (Some(code), ..) if broke => Some((t!("exit {code}", code = code), Some(t.danger))),
        _ if broke => Some((t!("failed").to_owned(), Some(t.danger))),
        (_, _, RunStatus::AwaitingTrust) => Some((t!("needs approval").to_owned(), Some(t.warn))),
        (_, _, RunStatus::Starting) => Some((t!("starting").to_owned(), None)),
        (_, _, RunStatus::Stopping) => Some((t!("stopping").to_owned(), None)),
        (_, Some((port, _)), _) => Some((format!(":{port}"), None)),
        _ => None,
    };
    let ready = !broke && run.status == RunStatus::Running;
    let carded = process_share::card_open(bench, listed);
    let shared = ready
        .then(|| process_share::row_note(bench, listed, cx))
        .flatten();
    let front = bench
        .tab()
        .and_then(|tab| crate::tabs::first_view(&tab.pane));
    let chosen = run.pty_id.is_some_and(|id| {
        front.is_some_and(|(kind, target)| kind == PaneKind::Terminal && *target == id.to_string())
    });
    let row = Row::new(
        SharedString::from(format!("process-{}", run.execution_id)),
        label.clone(),
    )
    .mark(
        22.,
        ui::icon(Icon::Terminal, 15.).text_color(if broke { t.danger } else { t.live }),
    )
    .chosen(chosen)
    .held(carded)
    .when_some(elsewhere, |row, project| row.detail(project))
    .when(!carded, |row| row.tip(run.command.clone()))
    .children(reading_eye(
        run.pty_id.and_then(|id| session_in_front(bench, id)),
        cx,
    ))
    .children(shared.or_else(|| note.map(|(note, ink)| noted(note, ink, cx))))
    .on_click(cx.listener({
        let (session, project, label) = (run.pty_id, run.project.clone(), label.clone());
        move |bench, _, _, cx| {
            bench.close_share_card(cx);
            bench.open_process(session, &project, &label)
        }
    }));
    let mut buttons: Vec<AnyElement> = Vec::new();
    let serves = served.is_some();
    if let Some((port, url)) = served.filter(|_| going && bench.place() == Place::This) {
        buttons.push(
            IconButton::new(
                SharedString::from(format!("process-page-{}", run.execution_id)),
                Icon::Globe,
                t!("Open localhost:{port}", port = port),
            )
            .small()
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.open_url(&url);
            })
            .into_any_element(),
        );
    }
    if ready && serves {
        buttons.extend(process_share::row_button(bench, listed, cx));
    }
    if going {
        let execution = run.execution_id.clone();
        buttons.push(
            IconButton::new(
                SharedString::from(format!("process-stop-{execution}")),
                Icon::Stop,
                t!("Stop {label}", label = label),
            )
            .small()
            .on_click(cx.listener(move |bench, _, _, cx| {
                cx.stop_propagation();
                bench.stop_run(&execution);
            }))
            .into_any_element(),
        );
    } else {
        let (project, task) = (run.project.clone(), run.task_id.clone());
        buttons.push(
            IconButton::new(
                SharedString::from(format!("process-again-{}", run.execution_id)),
                Icon::Refresh,
                t!("Run {label} again", label = label),
            )
            .small()
            .on_click(cx.listener(move |bench, _, _, cx| {
                cx.stop_propagation();
                bench.start_task_in(project.clone(), &task, cx);
            }))
            .into_any_element(),
        );
    }
    let row = ui::with_buttons(row, buttons).into_any_element();
    process_share::with_card(bench, listed, row, cx)
}

/// A row for each terminal tab of `strips` no process runs in, which brings it to the front.
fn shell_rows(bench: &Workbench, strips: &[Strip], cx: &mut Context<Workbench>) -> Vec<AnyElement> {
    let front = bench.tab().map(|tab| tab.id.clone());
    let running: Vec<String> = (processes(bench).iter())
        .filter_map(|listed| listed.run.pty_id.map(|id| id.to_string()))
        .collect();
    let mut rows = Vec::new();
    for strip in strips {
        let project = match strip {
            Strip::Project(id) if bench.rails.all_projects => (bench.projects().iter())
                .find(|project| &project.id == id)
                .map(|project| project.name.clone()),
            _ => None,
        };
        for tab in bench.tabs(strip) {
            let Some((PaneKind::Terminal, target)) = crate::tabs::first_view(&tab.pane) else {
                continue;
            };
            if running.contains(target) {
                continue;
            }
            let session = target
                .parse()
                .ok()
                .and_then(|id| session_in_front(bench, id));
            let chosen = front.as_deref() == Some(tab.id.as_str());
            rows.push(shell_row(
                bench,
                strip,
                tab,
                session,
                project.clone(),
                chosen,
                cx,
            ));
        }
    }
    rows
}

fn shell_row(
    bench: &Workbench,
    strip: &Strip,
    tab: &LayoutTab,
    session: Option<&SessionInfo>,
    project: Option<String>,
    chosen: bool,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let alias = session.and_then(|session| session.ssh_alias.clone());
    let (glyph, ink) = match &alias {
        Some(_) => (Icon::Server, t.ssh),
        None => (Icon::Terminal, t.live),
    };
    let folder = session
        .and_then(|session| session.folder.as_deref())
        .map(|folder| {
            let home = (bench.place() == Place::This)
                .then(ui::path::this_home)
                .flatten();
            let folder = ui::path::tilde(folder, home.as_deref());
            noted(ui::path::middle(&folder, SHOWN_FOLDER), None, cx)
        });
    let link = session
        .filter(|_| alias.is_some())
        .map(|session| match session.ssh {
            Some(SshLink::Connecting) => noted(t!("connecting"), None, cx),
            Some(SshLink::Disconnected) => noted(t!("disconnected"), Some(t.danger), cx),
            Some(SshLink::Connected) | None => noted("ssh", None, cx),
        });
    let name = match (&alias, &tab.title) {
        (Some(alias), None) => SharedString::from(alias.clone()),
        _ => crate::tabs::label(bench, tab),
    };
    let (shown, id) = (strip.clone(), tab.id.clone());
    let row = Row::new(SharedString::from(format!("terminal-{}", tab.id)), name)
        .mark(22., ui::icon(glyph, 15.).text_color(ink))
        .chosen(chosen)
        .when_some(project, |row, project| row.detail(project))
        .children(reading_eye(session, cx))
        .children(link.or(folder))
        .on_click(cx.listener(move |bench, _, _, cx| bench.activate_tab(&shown, &id, cx)));
    ui::with_menu(
        SharedString::from(format!("terminal-menu-{}", tab.id)),
        crate::tabs::tab_menu(strip, tab, cx),
        row,
        cx,
    )
}

/// A terminal on a chat's desk.
struct ChatTerminal<'a> {
    chat: AgentRow,
    session: &'a SessionInfo,
}

/// The terminals on the desks of the chats of the project in front, or of every project, in the
/// order the rail lists the chats, so a row stays put when its command ends.
fn chat_terminals(bench: &Workbench) -> Vec<ChatTerminal<'_>> {
    let projects = if bench.rails.all_projects {
        bench.folded_all()
    } else {
        bench.folded_all_in_front().into_iter().collect()
    };
    let mut listed: Vec<ChatTerminal> = Vec::new();
    for chat in (projects.iter()).flat_map(|project| bench.agents_of_folded(project)) {
        let held = (bench.view_at(&chat.place))
            .and_then(|view| view.layout.desk_terminals.get(&chat.id))
            .into_iter()
            .flatten();
        listed.extend(
            held.filter_map(|id| bench.session_at(&chat.place, *id))
                .map(|session| ChatTerminal {
                    chat: chat.clone(),
                    session,
                }),
        );
    }
    listed
}

fn chat_terminal_row(
    bench: &Workbench,
    listed: ChatTerminal,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let ChatTerminal { chat, session } = listed;
    let id = session.id;
    let running = session.command.is_some();
    let label = crate::terminal::desk_name_of(session);
    let served = bench.served_by(&chat.place, id);
    let host = match &chat.place {
        Place::This => None,
        Place::Account(key) => Some(bench.host_name(key)),
    };
    let handle = (bench.agent_handle(&chat.id)).map(|handle| format!("@{handle}"));
    let whose = match &handle {
        Some(handle) if *handle != chat.title => format!("{} {handle}", chat.title),
        _ => chat.title.clone(),
    };
    let runs = match &host {
        Some(host) => t!("{command} on {host}", command = label, host = host),
        None => label.clone(),
    };
    let row = Row::new(
        SharedString::from(format!("chat-terminal-{id}")),
        label.clone(),
    )
    .mark(
        22.,
        ui::icon(Icon::Terminal, 15.).text_color(if running { t.live } else { t.text_tertiary }),
    )
    .chosen(bench.desk_shows_terminal(&chat.id, &chat.place, id, cx))
    .tip(Some(format!("{whose}\n{runs}")))
    .children(reading_eye(Some(session), cx))
    .children(served.as_ref().map(|(port, _)| {
        div()
            .id("port")
            .flex_none()
            .overflow_hidden()
            .group_hover(ui::MENU_ROW, |port| port.w_0().ml(-SPACE_2).opacity(0.))
            .child(ui::mono(format!(":{port}"), TEXT_2XS, cx).whitespace_nowrap())
    }))
    .children(host.map(|host| host_tag(bench, &chat.place, host, cx)))
    .children(handle.map(|handle| {
        ui::text(handle, TEXT_2XS, FontWeight::MEDIUM)
            .flex_none()
            .whitespace_nowrap()
            .text_color(t.text_tertiary)
    }))
    .on_click(cx.listener({
        let (chat, place) = (chat.id.clone(), chat.place.clone());
        move |bench, _, _, cx| bench.open_chat_terminal(&chat, place.clone(), id, cx)
    }));
    let mut buttons: Vec<AnyElement> = Vec::new();
    if let Some((port, url)) = served.filter(|_| chat.place == Place::This) {
        let chat = chat.id.clone();
        buttons.push(
            IconButton::new(
                SharedString::from(format!("chat-terminal-page-{id}")),
                Icon::Globe,
                t!("Open localhost:{port}", port = port),
            )
            .small()
            .on_click(cx.listener(move |bench, _, _, cx| {
                cx.stop_propagation();
                if !bench.open_on_desk(&chat, &url, cx) {
                    cx.open_url(&url);
                }
            }))
            .into_any_element(),
        );
    }
    let place = chat.place.clone();
    if running {
        buttons.push(
            IconButton::new(
                SharedString::from(format!("chat-terminal-stop-{id}")),
                Icon::Stop,
                t!("Stop {label}", label = label),
            )
            .small()
            .on_click(cx.listener(move |bench, _, _, cx| {
                cx.stop_propagation();
                Target::new(&bench.asks, place.clone())
                    .call_typed::<call::StopCommand>(SessionParams { id });
            }))
            .into_any_element(),
        );
    } else {
        let agent = chat.id.clone();
        buttons.push(
            IconButton::new(
                SharedString::from(format!("chat-terminal-close-{id}")),
                Icon::Close,
                t!("Close terminal"),
            )
            .small()
            .on_click(cx.listener(move |bench, _, _, cx| {
                cx.stop_propagation();
                let item = DeskItem::Terminal {
                    place: place.clone(),
                    session: id,
                    title: label.clone(),
                };
                bench.close_desk_item(&agent, item, cx);
                bench.parts.redraw_stage(cx);
                bench.parts.redraw(&bench.parts.agents, cx);
            }))
            .into_any_element(),
        );
    }
    ui::with_buttons(row, buttons)
}

/// The other host a chat's terminal runs on.
fn host_tag(bench: &Workbench, place: &Place, name: SharedString, cx: &App) -> ui::Tag {
    ui::Tag::new(name)
        .icon(crate::hosts::host_icon(bench.host_kind_at(place)))
        .ink(Tokens::get(cx).host)
}

/// A terminal the person can let an agent read.
pub(crate) struct Readable {
    pub id: u64,
    pub name: String,
    /// The command it runs, when it is a process.
    pub command: Option<String>,
    pub ssh: bool,
}

/// The terminals `agent` can be let read: those open in its project and in no project, on its
/// own host.
pub(crate) fn readable(bench: &Workbench, agent: &str) -> Vec<Readable> {
    let Some(view) = (bench.agent_by_id(agent)).and_then(|row| bench.view_at(&row.place)) else {
        return Vec::new();
    };
    let project = (view.workspace.agents.iter())
        .find(|saved| saved.id == agent)
        .map(|saved| saved.project.as_str());
    let strips = project
        .and_then(|project| view.layout.projects.get(project))
        .into_iter()
        .chain([&view.layout.terminals]);
    let mut found: Vec<Readable> = Vec::new();
    for tab in strips.flat_map(|strip| &strip.tabs) {
        let first = crate::tabs::first_view(&tab.pane).map(|(_, target)| target);
        for pane in crate::panes::views(&tab.pane).filter(|pane| pane.kind == PaneKind::Terminal) {
            let Some(session) = (view.sessions.iter())
                .find(|session| session.id.to_string() == *pane.target)
                .filter(|session| session.agent_id.is_none())
            else {
                continue;
            };
            if found.iter().any(|terminal| terminal.id == session.id) {
                continue;
            }
            let name = (tab.title.clone().filter(|_| first == Some(pane.target)))
                .unwrap_or_else(|| crate::terminal::name_of(session));
            found.push(Readable {
                id: session.id,
                name,
                command: session.task.as_ref().map(|task| task.command.clone()),
                ssh: session.ssh_alias.is_some(),
            });
        }
    }
    found
}

/// The eye on a terminal an agent may read.
fn reading_eye(session: Option<&SessionInfo>, cx: &App) -> Option<AnyElement> {
    (!session?.readers.is_empty()).then(|| {
        ui::icon(Icon::Eye, 12.)
            .flex_none()
            .text_color(Tokens::get(cx).accent)
            .into_any_element()
    })
}

impl Workbench {
    /// Reads the names in ~/.ssh/config, which say whether there is anything to connect to.
    pub(crate) fn read_ssh_hosts(&self) {
        Target::here(&self.asks).answer::<call::SshHosts>(Read::SshHosts, NoParams {});
    }

    /// The port the terminal `session` of the host at `place` listens on, and its page.
    pub(crate) fn served_by(&self, place: &Place, session: SessionId) -> Option<(u16, String)> {
        (self.feeds.at(place)?.ports.iter())
            .find(|port| match &port.listening.owner {
                PortOwner::Terminal { session_id, .. } | PortOwner::Task { session_id, .. } => {
                    *session_id == session
                }
                PortOwner::Agent { session_id, .. } => *session_id == Some(session),
            })
            .map(|port| (port.listening.port, port.url.clone()))
    }

    /// Brings forward the terminal of a process of the project at `project`.
    fn open_process(&mut self, session: Option<u64>, project: &str, label: &str) {
        let project = (self.projects().iter())
            .find(|open| open.path.as_os_str() == project)
            .map(|open| open.id.clone());
        if let (Some(session), Some(project)) = (session, project) {
            self.open_in_front(
                OpenTab::new(
                    At::project(&project),
                    PaneKind::Terminal,
                    session.to_string(),
                )
                .titled(label),
            );
        }
    }
}
