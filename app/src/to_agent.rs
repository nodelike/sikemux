//! Text handed to an agent from elsewhere in the window, such as a terminal's selection or an
//! editor's problem: to one open in the project, or a new chat started for it.

use std::future::Future;
use std::path::PathBuf;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{AppContext as _, Context, SharedString, Task, WeakEntity, Window};
use sikemux_view::chat::TERMINAL_FENCE;
use sikemux_view::workspace::LauncherInfo;
use tokio::sync::oneshot;

use crate::core::Target;
use crate::hosts::{HostChoice, Place};
use crate::icons::Icon;
use crate::run_place::RunsAt;
use crate::tabs::chats;
use crate::toast;
use crate::workbench::{Strip, Workbench};

/// An agent text can go to.
#[derive(Clone)]
pub struct Choice {
    pub label: SharedString,
    pub provider: String,
    pub to: Recipient,
}

#[derive(Clone)]
pub enum Recipient {
    Agent(String),
    NewChat {
        place: Place,
        launcher: String,
        project: String,
    },
}

/// The project's agents, the one in front first and the rest in tab order, then a new chat with
/// each agent whose CLI is installed.
pub fn choices(bench: &Workbench) -> Vec<Choice> {
    let Some(project) = bench.project() else {
        return Vec::new();
    };
    let strip = Strip::Project(project.id.clone());
    let front = bench.front_tab(&strip).and_then(|tab| bench.chat_in(tab));
    let tabbed = bench
        .tabs(&strip)
        .iter()
        .flat_map(chats)
        .filter(|id| Some(*id) != front);
    let mut agents = bench.agents_of(&project.id);
    let open = front.into_iter().chain(tabbed).filter_map(|id| {
        let at = agents.iter().position(|agent| agent.id == *id)?;
        let agent = agents.swap_remove(at);
        Some(Choice {
            label: agent.title.into(),
            provider: agent.provider,
            to: Recipient::Agent(agent.id),
        })
    });
    let installed = |launcher: &&LauncherInfo| {
        !matches!(launcher.status.as_deref(), Some("missing" | "broken"))
    };
    let runs = match bench.runs_at(&bench.place(), &project.id) {
        RunsAt::There => Some((bench.place(), project.id.clone())),
        RunsAt::OrgHost { host, project } => Some((Place::Account(host), project)),
        RunsAt::Nowhere => None,
    };
    let fresh = (runs.iter())
        .flat_map(|(place, project)| {
            (bench.launchers_at(place).iter()).map(move |launcher| (place, project, launcher))
        })
        .filter(|(_, _, launcher)| installed(launcher))
        .map(|(place, project, launcher)| Choice {
            label: t!("New {agent} chat", agent = launcher.label).into(),
            provider: launcher.provider.clone(),
            to: Recipient::NewChat {
                place: place.clone(),
                launcher: launcher.id.clone(),
                project: project.clone(),
            },
        });
    open.chain(fresh).collect()
}

/// Who text goes to when the person picks no one: the project's agent that was in front last,
/// else the first of its [`choices`].
pub fn nearest(bench: &Workbench) -> Option<Recipient> {
    let strip = Strip::Project(bench.project()?.id.clone());
    let tabs = bench.tabs(&strip);
    let last = (bench.shown()?.layout.recent.iter())
        .filter_map(|recent| tabs.iter().find(|tab| tab.id == *recent))
        .find_map(|tab| bench.chat_in(tab));
    match last {
        Some(agent) => Some(Recipient::Agent(agent.clone())),
        None => Some(choices(bench).into_iter().next()?.to),
    }
}

/// Puts `text` in the composer of the agent `to` names, starting its chat first when it is a
/// new one, and brings the agent forward. Nothing goes when `text` comes to nothing.
pub fn send(
    bench: &mut Workbench,
    to: Recipient,
    text: impl Future<Output = Option<String>> + 'static,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let agent = match to {
        Recipient::Agent(agent) => Task::ready(Some(agent)),
        Recipient::NewChat {
            place,
            launcher,
            project,
        } => {
            let agent = bench.start_chat_for(place, launcher, project, cx);
            cx.background_spawn(async move { agent.await.ok() })
        }
    };
    cx.spawn_in(window, async move |bench, cx| {
        let (Some(text), Some(agent)) = (text.await, agent.await) else {
            return;
        };
        let _ = bench.update_in(cx, |bench, window, cx| {
            bench.deliver(&agent, text, window, cx)
        });
    })
    .detach();
}

/// The "Send to Agent…" submenu under `label`: each of the project's choices hands who it names
/// to `chosen`, or one row says there is no agent to take it.
pub fn submenu(
    popup: PopupMenu,
    label: impl Into<SharedString>,
    bench: WeakEntity<Workbench>,
    chosen: impl Fn(&mut Workbench, Recipient, &mut Window, &mut Context<Workbench>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let choices = bench
        .upgrade()
        .map(|bench| choices(bench.read(cx)))
        .unwrap_or_default();
    popup.submenu_with_icon(
        Some(Icon::Message.into()),
        label,
        window,
        cx,
        crate::ui::menu(move |mut menu, _, _| {
            if choices.is_empty() {
                return menu.item(PopupMenuItem::new(t!("No agents available")).disabled(true));
            }
            for choice in &choices {
                let (bench, chosen, to) = (bench.clone(), chosen.clone(), choice.to.clone());
                menu = menu.item(PopupMenuItem::new(choice.label.clone()).on_click(
                    move |_, window, cx| {
                        let _ = bench.update(cx, |bench, cx| chosen(bench, to.clone(), window, cx));
                    },
                ));
            }
            menu
        }),
    )
}

/// [`submenu`] for text known as the menu opens, which the chosen agent is sent.
pub fn submenu_with_text(
    popup: PopupMenu,
    label: impl Into<SharedString>,
    bench: WeakEntity<Workbench>,
    text: String,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let chosen =
        move |bench: &mut Workbench, to, window: &mut Window, cx: &mut Context<Workbench>| {
            send(
                bench,
                to,
                std::future::ready(Some(text.clone())),
                window,
                cx,
            )
        };
    submenu(popup, label, bench, chosen, window, cx)
}

/// `text` in a fenced code block whose fence no run of backticks in it can close.
pub fn code_fence(text: &str) -> String {
    tagged_fence("", text)
}

/// The same for text of the terminal `session`, which the block names.
pub fn terminal_fence(session: u64, text: &str) -> String {
    tagged_fence(&format!("{TERMINAL_FENCE}:{session}"), text)
}

fn tagged_fence(tag: &str, text: &str) -> String {
    let longest = text
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}{tag}\n{}\n{fence}", text.trim_end_matches('\n'))
}

impl Workbench {
    /// Starts the chat a [`Recipient::NewChat`] names, bringing its host forward, and gives the
    /// agent's id once it is there.
    pub(crate) fn start_chat_for(
        &mut self,
        place: Place,
        launcher: String,
        project: String,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<String> {
        let (started, agent) = oneshot::channel();
        Target::new(&self.asks, place.clone()).start_chat(launcher, project, None, Some(started));
        if let Place::Account(host) = place {
            if self.place() != Place::Account(host.clone()) {
                self.choose_host(HostChoice::Account(host), cx);
            }
        }
        agent
    }

    /// Attaches the file to the chat in front, or to the first one there is to send to,
    /// and says `said` once it is there.
    pub(crate) fn add_file_to_chat(
        &mut self,
        path: PathBuf,
        said: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, _, agent)) = self.front_agent() {
            self.attach(&agent, vec![path], window, cx);
            self.open_agent(&agent, cx);
            self.notify(toast::success(said.clone()), cx);
            return;
        }
        if let Some(choice) = choices(self).into_iter().next() {
            match choice.to {
                Recipient::Agent(agent) => {
                    self.attach(&agent, vec![path], window, cx);
                    self.open_agent(&agent, cx);
                    self.notify(toast::success(said.clone()), cx);
                }
                Recipient::NewChat {
                    place,
                    launcher,
                    project,
                } => {
                    let agent_rx = self.start_chat_for(place, launcher, project, cx);
                    cx.spawn_in(window, async move |bench, cx| {
                        if let Ok(agent) = agent_rx.await {
                            let _ = bench.update_in(cx, |bench, window, cx| {
                                bench.attach(&agent, vec![path], window, cx);
                                bench.open_agent(&agent, cx);
                                bench.notify(toast::success(said), cx);
                            });
                        }
                    })
                    .detach();
                }
            }
        }
    }
}
