//! Text handed to an agent from elsewhere in the window, such as a terminal's selection or an
//! editor's problem: to one open in the project, or a new chat started for it.

use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine as _;
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, AppContext, ClipboardItem, Context, Entity, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, PathPromptOptions,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window,
};
use sikemux_calls::call;
use sikemux_calls::harness::{
    PageParams, ShareDeliverableParams, SharePageParams, ShareSource, StopDeliverableShareParams,
};
use sikemux_calls::send_teammate::{
    CancelSendParams, ContinueReceivedChatParams, ForwardAskParams, ReclaimAskParams,
    SendArtifactParams, SendBackAskParams, SendChatParams, SendHtmlParams, SendScreenshotParams,
    SendTargetsParams, SendTeammateTarget, SendWorkRequestParams,
};
use sikemux_view::layout::PaneKind;
use sikemux_view::teammates::Teammate;
use sikemux_view::workspace::LauncherInfo;
use tokio::sync::oneshot;

use crate::chat::composer::{Act, Composer};
use crate::core::Target;
use crate::editor::deck::Deck;
use crate::editor::FileKey;
use crate::icons::Icon;
use crate::picture::Picture;
use crate::tabs::shows;
use crate::theme::{
    self, radius_2, radius_4, ui_text, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3,
    SPACE_4, TEXT_2XS, TEXT_SM, TEXT_XS,
};
use crate::toast;
use crate::ui;
use crate::ui::list_picker;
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
    NewChat { launcher: String, project: String },
}

/// The project's agents, the one in front first and the rest in tab order, then a new chat with
/// each agent whose CLI is installed.
pub fn choices(bench: &Workbench) -> Vec<Choice> {
    let Some(project) = bench.project() else {
        return Vec::new();
    };
    let strip = Strip::Project(project.id.clone());
    let front = bench
        .front_tab(&strip)
        .and_then(|tab| shows(tab, PaneKind::Agent));
    let tabbed = bench
        .tabs(&strip)
        .iter()
        .filter_map(|tab| shows(tab, PaneKind::Agent))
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
    let fresh = bench
        .launchers()
        .iter()
        .filter(installed)
        .map(|launcher| Choice {
            label: t!("New {agent} chat", agent = launcher.label).into(),
            provider: launcher.provider.clone(),
            to: Recipient::NewChat {
                launcher: launcher.id.clone(),
                project: project.id.clone(),
            },
        });
    open.chain(fresh).collect()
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
        Recipient::NewChat { launcher, project } => {
            let (started, agent) = oneshot::channel();
            bench
                .target()
                .start_chat(launcher, project, None, Some(started));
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
    let longest = text
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}\n{}\n{fence}", text.trim_end_matches('\n'))
}

// ---------- Send to Teammate modal ----------

/// What the Send to Teammate modal is sending.
#[derive(Clone)]
pub enum SendSubject {
    Ask {
        id: String,
        project: Option<String>,
        asker_name: String,
    },
    Artifact {
        page_id: String,
        title: String,
        project: Option<String>,
    },
    Deck {
        key: FileKey,
        title: String,
        project: Option<String>,
        deck: Arc<Deck>,
    },
    Chat {
        agent_id: String,
        project: Option<String>,
    },
    Screenshot {
        picture: Picture,
        name: String,
        project: Option<String>,
    },
    /// A piece of work for a teammate to take on, and the artifact that goes with it: its id
    /// and its name.
    WorkRequest {
        project: Option<String>,
        page: Option<(String, String)>,
    },
}

impl SendSubject {
    /// A work request about what the window has in front, with no artifact along.
    pub(crate) fn work_request(bench: &Workbench) -> Self {
        let project = (bench.project()).map(|project| project.path.to_string_lossy().into_owned());
        Self::WorkRequest {
            project,
            page: None,
        }
    }

    fn project(&self) -> Option<String> {
        match self {
            Self::Ask { project, .. }
            | Self::Artifact { project, .. }
            | Self::Deck { project, .. }
            | Self::Chat { project, .. }
            | Self::Screenshot { project, .. }
            | Self::WorkRequest { project, .. } => project.clone(),
        }
    }
}

pub struct SendToTeammate {
    subject: SendSubject,
    query: Entity<InputState>,
    /// The words that go along: a note, or what a work request says past its title.
    note: Entity<TextareaState>,
    targets: Option<Vec<SendTeammateTarget>>,
    /// The one teammate offered, when the person picked them before the subject.
    only: Option<String>,
    chosen: Option<String>,
    sending_member: Option<String>,
    error: Option<String>,
    link: Option<LinkWork>,
    work: Option<WorkDraft>,
    _typing: [Subscription; 2],
}

/// A work request's title and the files it names.
struct WorkDraft {
    title: Entity<InputState>,
    files: Vec<PathBuf>,
    _titling: Subscription,
}

/// The most lines the note shows before it scrolls.
const NOTE_LINES: usize = 6;

const MAX_WORK_FILES: usize = 16;

/// How a file is named to the teammate: from the project's folder when it is in it, else by
/// its name alone, so no path on this computer goes along.
fn sent_file(path: &std::path::Path, project: Option<&str>) -> String {
    let within = project.and_then(|project| path.strip_prefix(project).ok());
    match (within, path.file_name()) {
        (Some(within), _) => within.to_string_lossy().into_owned(),
        (None, Some(name)) => name.to_string_lossy().into_owned(),
        (None, None) => path.to_string_lossy().into_owned(),
    }
}

/// What the artifact's public link is doing from the modal's foot.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkWork {
    Making,
    Stopping,
    Copied,
}

impl SendToTeammate {
    /// The teammates whose names hold what is typed in the search, online ones first.
    fn shown(&self, cx: &App) -> Vec<&SendTeammateTarget> {
        let typed = self.query.read(cx).value().trim().to_lowercase();
        self.targets
            .iter()
            .flatten()
            .filter(|target| typed.is_empty() || target.person.name.to_lowercase().contains(&typed))
            .collect()
    }

    fn chosen_target(&self) -> Option<&SendTeammateTarget> {
        let chosen = self.chosen.as_deref()?;
        self.targets
            .iter()
            .flatten()
            .find(|target| target.person.member == chosen)
    }

    fn choose_first(&mut self, cx: &App) {
        self.chosen = self
            .shown(cx)
            .into_iter()
            .find(|target| target.connected)
            .map(|target| target.person.member.clone());
    }

    fn step(&mut self, by: isize, cx: &App) {
        let reachable: Vec<String> = self
            .shown(cx)
            .into_iter()
            .filter(|target| target.connected)
            .map(|target| target.person.member.clone())
            .collect();
        let at = (self.chosen.as_ref())
            .and_then(|chosen| reachable.iter().position(|member| member == chosen));
        let next = match at {
            Some(at) => list_picker::stepped(at, by, reachable.len()),
            None if by < 0 => reachable.len().saturating_sub(1),
            None => 0,
        };
        if let Some(member) = reachable.get(next) {
            self.chosen = Some(member.clone());
        }
    }
}

const CONTEXT: &str = "SendToTeammate";

pub fn install(cx: &mut App) {
    list_picker::bind("SendToTeammate > Input", list_picker::Tab::Nothing, cx);
}

fn first_name(name: &str) -> &str {
    name.split_whitespace()
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(name)
}

impl Workbench {
    pub(crate) fn open_send_to_teammate(
        &mut self,
        subject: SendSubject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_send_to(subject, None, window, cx);
    }

    /// Offers `subject` to the one teammate `member` names.
    pub(crate) fn open_send_to_member(
        &mut self,
        subject: SendSubject,
        member: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_send_to(subject, Some(member), window, cx);
    }

    fn open_send_to(
        &mut self,
        subject: SendSubject,
        only: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = subject.project();
        let asks_work = matches!(subject, SendSubject::WorkRequest { .. });
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search teammates")));
        let (note_lines, note_hint) = match asks_work {
            true => (
                3,
                t!("Details: what done looks like, links, limits (optional)"),
            ),
            false => (1, t!("Add a line (optional)")),
        };
        let note = cx.new(|cx| {
            (TextareaState::new(window, cx).auto_grow(note_lines, NOTE_LINES))
                .submit_on_enter(true)
                .placeholder(note_hint)
        });
        // Return reaches the modal before the note; this hears ⌘Return, which sends as well.
        let sending = cx.subscribe_in(&note, window, |bench, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = event {
                bench.send_to_chosen(window, cx);
            }
        });
        let work = asks_work.then(|| {
            let title =
                cx.new(|cx| InputState::new(window, cx).placeholder(t!("What do you need done?")));
            // A work request cannot go without a title, so its Send follows what is typed.
            let titling = cx.subscribe_in(&title, window, |_, _, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    cx.notify();
                }
            });
            WorkDraft {
                title,
                files: Vec::new(),
                _titling: titling,
            }
        });
        let typing = cx.subscribe_in(&query, window, |bench, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                if let Some(state) = bench.overlays.sending_teammate.as_mut() {
                    state.choose_first(cx);
                    cx.notify();
                }
            }
        });
        match (&only, &work) {
            (None, _) => query.update(cx, |field, cx| field.focus(window, cx)),
            (Some(_), Some(work)) => work.title.update(cx, |field, cx| field.focus(window, cx)),
            (Some(_), None) => note.update(cx, |field, cx| field.focus(window, cx)),
        }
        self.overlays.sending_teammate = Some(SendToTeammate {
            subject,
            query,
            note,
            targets: None,
            chosen: only.clone(),
            only,
            sending_member: None,
            error: None,
            link: None,
            work,
            _typing: [typing, sending],
        });
        cx.notify();

        let asked = self
            .target()
            .request_typed::<call::SendTargets>(SendTargetsParams { project });
        cx.spawn(async move |bench, cx| {
            let reply = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                let Some(state) = bench.overlays.sending_teammate.as_mut() else {
                    return;
                };
                match reply {
                    Ok(mut targets) => {
                        if let Some(member) = &state.only {
                            targets.retain(|target| &target.person.member == member);
                        }
                        targets.sort_by_key(|target| (!target.online, !target.connected));
                        state.targets = Some(targets);
                        state.choose_first(cx);
                    }
                    Err(error) => {
                        state.targets = Some(Vec::new());
                        state.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether the arrows move through what is written rather than through the teammates: in
    /// a work request's details, in a note of more than one line, and with one teammate offered.
    fn arrows_move_in_note(&self, window: &Window, cx: &App) -> bool {
        (self.overlays.sending_teammate.as_ref()).is_some_and(|state| {
            let note = state.note.read(cx);
            note.focus_handle(cx).is_focused(window)
                && (state.work.is_some() || state.only.is_some() || note.value().contains('\n'))
        })
    }

    fn step_send_target(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.arrows_move_in_note(window, cx) {
            return cx.propagate();
        }
        if let Some(state) = self.overlays.sending_teammate.as_mut() {
            state.step(by, cx);
            cx.notify();
        }
    }

    /// Asks which files a work request names, and adds them to it.
    fn add_work_files(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t!("Add").into()),
        });
        cx.spawn(async move |bench, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                let work = (bench.overlays.sending_teammate.as_mut())
                    .and_then(|state| state.work.as_mut());
                if let Some(work) = work {
                    for path in paths {
                        if work.files.len() < MAX_WORK_FILES && !work.files.contains(&path) {
                            work.files.push(path);
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn send_to_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = (self.overlays.sending_teammate.as_ref())
            .and_then(SendToTeammate::chosen_target)
            .cloned();
        if let Some(target) = chosen {
            self.dispatch_send_to_teammate(target, window, cx);
        }
    }

    pub(crate) fn close_send_to_teammate(&mut self, cx: &mut Context<Self>) {
        self.overlays.sending_teammate = None;
        cx.notify();
    }

    fn dispatch_send_to_teammate(
        &mut self,
        target: SendTeammateTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.overlays.sending_teammate.as_mut() else {
            return;
        };
        if state.sending_member.is_some() || !target.connected {
            return;
        }
        let subject = state.subject.clone();
        let note_text = state.note.read(cx).value().trim().to_owned();
        let asked = state.work.as_ref().map(|work| {
            let project = subject.project();
            let files = (work.files.iter())
                .map(|path| sent_file(path, project.as_deref()))
                .collect();
            (work.title.read(cx).value().trim().to_owned(), files)
        });
        if let (Some(work), Some((title, _))) = (&state.work, &asked) {
            if title.is_empty() {
                let field = work.title.clone();
                field.update(cx, |field, cx| field.focus(window, cx));
                return;
            }
        }
        state.sending_member = Some(target.person.member.clone());
        state.error = None;
        let note = (!note_text.is_empty()).then_some(note_text.clone());
        cx.notify();

        let rpc_target = self.target();
        let org = target.org.clone();
        let member = target.person.member.clone();
        let display_name = target.person.name.clone();
        let short_name = first_name(&display_name).to_owned();

        cx.spawn_in(window, async move |bench, cx| {
            let sent = match subject.clone() {
                SendSubject::Ask { id, .. } => {
                    rpc_target
                        .request_typed::<call::ForwardAskToTeammate>(ForwardAskParams {
                            id,
                            org,
                            member,
                            note,
                        })
                        .await
                }
                SendSubject::Artifact { page_id, .. } => {
                    rpc_target
                        .request_typed::<call::SendArtifactToTeammate>(SendArtifactParams {
                            page_id,
                            org,
                            member,
                            note,
                        })
                        .await
                }
                SendSubject::Deck {
                    title,
                    project,
                    deck,
                    ..
                } => {
                    let html_title = title.clone();
                    let html = cx
                        .background_executor()
                        .spawn(async move { crate::editor::deck::to_html(&deck, &html_title) })
                        .await;
                    rpc_target
                        .request_typed::<call::SendHtmlToTeammate>(SendHtmlParams {
                            title,
                            html,
                            project,
                            org,
                            member,
                            note,
                        })
                        .await
                }
                SendSubject::Chat { agent_id, .. } => {
                    rpc_target
                        .request_typed::<call::SendChatToTeammate>(SendChatParams {
                            agent_id,
                            org,
                            member,
                            note,
                        })
                        .await
                }
                SendSubject::Screenshot {
                    picture,
                    name,
                    project,
                } => {
                    let (path, base64) = match picture {
                        Picture::File(path) => (Some(path.to_string_lossy().into_owned()), None),
                        Picture::Sent { image, .. } => (
                            None,
                            Some(base64::engine::general_purpose::STANDARD.encode(&image.bytes)),
                        ),
                        Picture::Remote(remote) => match remote.fetch().await {
                            Ok(data) => (None, Some(data.data)),
                            Err(error) => {
                                let _ = bench.update(cx, |bench, cx| {
                                    if let Some(state) = bench.overlays.sending_teammate.as_mut() {
                                        state.sending_member = None;
                                        state.error = Some(error);
                                        cx.notify();
                                    }
                                });
                                return;
                            }
                        },
                    };
                    rpc_target
                        .request_typed::<call::SendScreenshotToTeammate>(SendScreenshotParams {
                            path,
                            base64,
                            name,
                            project,
                            org,
                            member,
                            note,
                        })
                        .await
                }
                SendSubject::WorkRequest { project, page } => {
                    let (title, files) = asked.unwrap_or_default();
                    rpc_target
                        .send_work_request(SendWorkRequestParams {
                            org,
                            member,
                            title,
                            details: note_text,
                            project,
                            page_ids: page.into_iter().map(|(id, _)| id).collect(),
                            files,
                        })
                        .await
                }
            };

            let _ = bench.update(cx, |bench, cx| match sent {
                Ok(result) => {
                    bench.overlays.sending_teammate = None;
                    let asks_work = matches!(subject, SendSubject::WorkRequest { .. });
                    let text = match (asks_work, result.queued) {
                        (true, true) => t!("Work request queued for {who}", who = short_name),
                        (true, false) => t!("Work request sent to {who}", who = short_name),
                        (false, true) => t!("Queued for {who}, host asleep", who = short_name),
                        (false, false) => t!("Sent to {who}", who = short_name),
                    };
                    // A work request already with a teammate cannot be called back.
                    let item_id = result.item_id.clone().filter(|_| !asks_work);
                    let is_ask = matches!(subject, SendSubject::Ask { .. });
                    let undo_bench = cx.weak_entity();
                    let undo_who = short_name.clone();
                    if let Some(item_id) = item_id {
                        bench.notify(
                            toast::undoable(text, move |_, cx| {
                                let _ = undo_bench.update(cx, |bench, cx| {
                                    if is_ask {
                                        bench.reclaim_forwarded_ask(&item_id, &undo_who, cx);
                                    } else {
                                        bench.cancel_teammate_send(&item_id, cx);
                                    }
                                });
                            }),
                            cx,
                        );
                    } else {
                        bench.notify(toast::success(text), cx);
                    }
                    cx.notify();
                }
                Err(error) => {
                    if let Some(state) = bench.overlays.sending_teammate.as_mut() {
                        state.sending_member = None;
                        state.error = Some(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn reclaim_forwarded_ask(
        &mut self,
        id: &str,
        teammate_name: &str,
        cx: &mut Context<Self>,
    ) {
        let asked = self
            .target()
            .request_typed::<call::ReclaimForwardedAsk>(ReclaimAskParams { id: id.to_owned() });
        let who = first_name(teammate_name).to_owned();
        cx.spawn(async move |bench, cx| {
            let reply = asked.await;
            let _ = bench.update(cx, |bench, cx| match reply {
                Ok(()) => {
                    bench.notify(toast::info(t!("Taken back from {who}", who = who)), cx);
                }
                Err(error) => {
                    bench.notify(toast::error(error), cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn send_back_forwarded_ask(
        &mut self,
        id: &str,
        sender_name: &str,
        cx: &mut Context<Self>,
    ) {
        let asked = self
            .target()
            .request_typed::<call::SendBackForwardedAsk>(SendBackAskParams {
                id: id.to_owned(),
                note: None,
            });
        let who = first_name(sender_name).to_owned();
        cx.spawn(async move |bench, cx| {
            let reply = asked.await;
            let _ = bench.update(cx, |bench, cx| match reply {
                Ok(()) => {
                    bench.notify(toast::info(t!("Sent back to {who}", who = who)), cx);
                }
                Err(error) => {
                    bench.notify(toast::error(error), cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn cancel_teammate_send(&mut self, item_id: &str, cx: &mut Context<Self>) {
        let asked = self
            .target()
            .request_typed::<call::CancelTeammateSend>(CancelSendParams {
                item_id: item_id.to_owned(),
            });
        cx.spawn(async move |bench, cx| {
            let reply = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                if matches!(reply, Ok(true)) {
                    bench.notify(toast::info(t!("Send undone")), cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn continue_received_chat(&mut self, page_id: &str, cx: &mut Context<Self>) {
        let project = self
            .project()
            .map(|p| p.path.to_string_lossy().into_owned());
        let asked =
            self.target()
                .request_typed::<call::ContinueReceivedChat>(ContinueReceivedChatParams {
                    page_id: page_id.to_owned(),
                    project,
                });
        cx.spawn(async move |bench, cx| {
            let reply = asked.await;
            let _ = bench.update(cx, |bench, cx| match reply {
                Ok(resumed) => {
                    bench.open_agent(&resumed.agent_id, cx);
                    bench.notify(toast::success(t!("Your own chat, on your host")), cx);
                }
                Err(error) => {
                    bench.notify(toast::error(error), cx);
                }
            });
        })
        .detach();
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
                Recipient::NewChat { launcher, project } => {
                    let (started, agent_rx) = oneshot::channel();
                    self.target()
                        .start_chat(launcher, project, None, Some(started));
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

    fn copy_picture_to_clipboard(
        &mut self,
        picture: Picture,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match picture {
            Picture::File(path) => {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    path.to_string_lossy().into_owned(),
                ));
                self.notify(
                    toast::success(t!("Copied image path for {name}", name = name)),
                    cx,
                );
            }
            Picture::Sent { image, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_image(image.as_ref()));
                self.notify(toast::success(t!("Image copied")), cx);
            }
            Picture::Remote(remote) => {
                cx.spawn_in(window, async move |bench, cx| {
                    let fetched = remote.fetch().await;
                    let _ = bench.update(cx, |bench, cx| match fetched {
                        Ok(data) => {
                            if let Ok(bytes) =
                                base64::engine::general_purpose::STANDARD.decode(&data.data)
                            {
                                let fmt = match data.mime.as_str() {
                                    "image/jpeg" => gpui_kit::ImageFormat::Jpeg,
                                    "image/webp" => gpui_kit::ImageFormat::Webp,
                                    "image/gif" => gpui_kit::ImageFormat::Gif,
                                    _ => gpui_kit::ImageFormat::Png,
                                };
                                cx.write_to_clipboard(ClipboardItem::new_image(
                                    &gpui_kit::Image::from_bytes(fmt, bytes),
                                ));
                                bench.notify(toast::success(t!("Image copied")), cx);
                            }
                        }
                        Err(error) => bench.notify(toast::error(error), cx),
                    });
                })
                .detach();
            }
        }
    }
}

/// What the modal's head says is being sent: its mark, what kind of thing, and its name.
fn subject_head(subject: &SendSubject, bench: &Workbench) -> (Icon, &'static str, String) {
    match subject {
        SendSubject::Ask { asker_name, .. } => (
            Icon::Bell,
            t!("Send ask"),
            t!("Ask from @{asker}", asker = asker_name),
        ),
        SendSubject::Artifact { title, .. } => (Icon::File, t!("Send artifact"), title.clone()),
        SendSubject::Deck { title, .. } => (Icon::Presentation, t!("Send deck"), title.clone()),
        SendSubject::Chat { agent_id, .. } => (
            Icon::Message,
            t!("Send chat"),
            bench
                .agent_by_id(agent_id)
                .map(|row| row.title)
                .unwrap_or_else(|| agent_id.clone()),
        ),
        SendSubject::Screenshot { name, .. } => (Icon::Image, t!("Send screenshot"), name.clone()),
        SendSubject::WorkRequest { .. } => (
            Icon::Briefcase,
            t!("Send work request"),
            t!("A task for a teammate to take on").to_owned(),
        ),
    }
}

/// One thing that goes with a work request: its mark, its name, and a way to leave it out.
fn attached_chip(
    id: SharedString,
    mark: AnyElement,
    name: String,
    t: &Tokens,
    on_drop: impl Fn(&mut Workbench, &mut Context<Workbench>) + 'static,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let (hover, ink) = (t.surface_hover, t.text_primary);
    let drop = BaseButton::new(SharedString::from(format!("{id}-drop")))
        .accessibility_label(t!("Leave out {name}", name = name))
        .size(px(16.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .text_color(t.text_tertiary)
        .hover(move |s| s.bg(hover).text_color(ink))
        .on_click(cx.listener(move |bench, _, _, cx| {
            on_drop(bench, cx);
            cx.notify();
        }))
        .child(ui::icon(Icon::Close, 9.));
    div()
        .id(id)
        .h(px(24.))
        .max_w(px(220.))
        .pl(px(7.))
        .pr(px(4.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(radius_2())
        .border(theme::border())
        .border_color(t.border)
        .text_size(ui_text(TEXT_2XS))
        .text_color(t.text_secondary)
        .child(mark)
        .child(div().min_w_0().truncate().child(name))
        .child(drop)
        .into_any_element()
}

/// What goes with a work request: the artifact it was started from and the files added to it.
fn work_attached(
    state: &SendToTeammate,
    work: &WorkDraft,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let SendSubject::WorkRequest { page, project } = &state.subject else {
        return None;
    };
    if page.is_none() && work.files.is_empty() {
        return None;
    }
    let page = page.as_ref().map(|(_, title)| {
        attached_chip(
            "send-tm-work-page".into(),
            (ui::icon(Icon::Presentation, 12.).text_color(t.text_tertiary)).into_any_element(),
            title.clone(),
            t,
            |bench, _| {
                let subject = (bench.overlays.sending_teammate.as_mut()).map(|s| &mut s.subject);
                if let Some(SendSubject::WorkRequest { page, .. }) = subject {
                    *page = None;
                }
            },
            cx,
        )
    });
    let files: Vec<AnyElement> = (work.files.iter().enumerate())
        .map(|(at, path)| {
            let name = sent_file(path, project.as_deref());
            let held = path.clone();
            attached_chip(
                SharedString::from(format!("send-tm-work-file-{at}")),
                crate::file_icons::glyph(&name, 12., cx),
                name,
                t,
                move |bench, _| {
                    let work = (bench.overlays.sending_teammate.as_mut())
                        .and_then(|state| state.work.as_mut());
                    if let Some(work) = work {
                        work.files.retain(|kept| kept != &held);
                    }
                },
                cx,
            )
        })
        .collect();
    Some(
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .children(page)
            .children(files)
            .into_any_element(),
    )
}

/// A quiet button on the modal's foot.
fn foot_action(id: &'static str, t: &Tokens) -> BaseButton {
    let (hover, ink) = (t.surface_hover, t.text_primary);
    BaseButton::new(id)
        .h(px(28.))
        .px(SPACE_2)
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_1H)
        .rounded(radius_2())
        .text_size(ui_text(TEXT_XS))
        .text_color(t.text_secondary)
        .hover(move |s| s.bg(hover).text_color(ink))
}

/// Public link controls on the modal's foot: one click makes the link if needed and copies it;
/// while shared, offers a way to stop and shows on hover who can open it.
fn public_link_buttons(
    shared: bool,
    work: Option<LinkWork>,
    t: &Tokens,
    on_copy: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    on_stop: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let busy = matches!(work, Some(LinkWork::Making | LinkWork::Stopping));
    let (mark, label) = match work {
        Some(LinkWork::Making) => (ui::working(12., t.text_tertiary), t!("Making link…")),
        Some(LinkWork::Copied) => (
            ui::icon(Icon::Check, 13.)
                .text_color(t.live)
                .into_any_element(),
            t!("Copied"),
        ),
        _ => (
            ui::icon(Icon::Link, 13.)
                .text_color(t.text_tertiary)
                .into_any_element(),
            t!("Copy public link"),
        ),
    };
    let copy = foot_action("send-tm-copy-art-link", t)
        .accessibility_label(label)
        .disabled(busy)
        .on_click(cx.listener(move |bench, _, window, cx| on_copy(bench, window, cx)))
        .child(mark)
        .child(label);
    if !shared {
        return vec![copy.into_any_element()];
    }
    let stop_label = match work {
        Some(LinkWork::Stopping) => t!("Stopping…"),
        _ => t!("Stop sharing"),
    };
    let open_to = t!("Anyone with the link · title and name visible");
    vec![
        copy.tooltip(ui::tooltip(open_to)).into_any_element(),
        foot_action("send-tm-stop-art-link", t)
            .accessibility_label(stop_label)
            .tooltip(ui::tooltip(open_to))
            .disabled(busy)
            .on_click(cx.listener(move |bench, _, window, cx| on_stop(bench, window, cx)))
            .child(stop_label)
            .into_any_element(),
    ]
}

fn artifact_link(
    bench: &Workbench,
    page_id: &str,
    work: Option<LinkWork>,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let shared = bench.pages.share_of(page_id).is_some();
    let (copy_id, stop_id) = (page_id.to_owned(), page_id.to_owned());
    public_link_buttons(
        shared,
        work,
        t,
        move |bench, window, cx| bench.copy_public_link(&copy_id, window, cx),
        move |bench, window, cx| bench.stop_public_link(&stop_id, window, cx),
        cx,
    )
}

fn deck_link(
    bench: &Workbench,
    key: &FileKey,
    title: &str,
    work: Option<LinkWork>,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let shared = bench.editors.read(cx).deck_share_of(key).is_some();
    let (copy_key, stop_key, title) = (key.clone(), key.clone(), title.to_owned());
    public_link_buttons(
        shared,
        work,
        t,
        move |bench, window, cx| bench.copy_deck_public_link(&copy_key, &title, window, cx),
        move |bench, window, cx| bench.stop_deck_public_link(&stop_key, window, cx),
        cx,
    )
}

impl Workbench {
    /// Copies page `id`'s public link, making it first when the page is not shared yet.
    fn copy_public_link(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.public_link_busy() {
            return;
        }
        if let Some(url) = self.pages.share_of(id).map(|share| share.url.clone()) {
            self.public_link_copied(url, cx);
            return;
        }
        let target = self
            .pages
            .place_of(id)
            .map(|place| crate::core::Target::new(&self.asks, place))
            .unwrap_or_else(|| self.target());
        let asked = target.request_typed::<call::SharePage>(SharePageParams {
            id: id.to_owned(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
        });
        self.set_link_work(Some(LinkWork::Making), cx);
        let id = id.to_owned();
        cx.spawn_in(window, async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.set_link_work(None, cx);
                match answer {
                    Ok(share) => {
                        let url = share.url.clone();
                        bench.pages.shared_now(&id, Some(share));
                        bench.public_link_copied(url, cx);
                    }
                    Err(error) => bench.notify(toast::error(error), cx),
                }
            });
        })
        .detach();
    }

    fn stop_public_link(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.public_link_busy() {
            return;
        }
        let target = self
            .pages
            .place_of(id)
            .map(|place| crate::core::Target::new(&self.asks, place))
            .unwrap_or_else(|| self.target());
        let stopped = target.request_typed::<call::StopPageShare>(PageParams::new(id));
        self.set_link_work(Some(LinkWork::Stopping), cx);
        let id = id.to_owned();
        cx.spawn_in(window, async move |bench, cx| {
            let answer = stopped.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.set_link_work(None, cx);
                match answer {
                    Ok(()) => {
                        bench.pages.shared_now(&id, None);
                        bench.notify(toast::success(t!("Stopped sharing")), cx);
                    }
                    Err(error) => bench.notify(toast::error(error), cx),
                }
            });
        })
        .detach();
    }

    fn public_link_busy(&self) -> bool {
        (self.overlays.sending_teammate.as_ref())
            .is_some_and(|state| matches!(state.link, Some(LinkWork::Making | LinkWork::Stopping)))
    }

    fn set_link_work(&mut self, work: Option<LinkWork>, cx: &mut Context<Self>) {
        if let Some(state) = self.overlays.sending_teammate.as_mut() {
            state.link = work;
            cx.notify();
        }
    }

    /// Puts `url` on the clipboard and shows it was copied, on the foot and in a toast.
    fn public_link_copied(&mut self, url: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.notify(toast::success(t!("Public link copied")), cx);
        self.set_link_work(Some(LinkWork::Copied), cx);
    }

    /// Copies a deck's public deliverable link, creating it first if the deck is not shared yet.
    pub(crate) fn copy_deck_public_link(
        &mut self,
        key: &FileKey,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.public_link_busy() || self.editors.read(cx).deck_share_busy(key) {
            return;
        }
        if let Some(url) = self
            .editors
            .read(cx)
            .deck_share_of(key)
            .map(|share| share.url.clone())
        {
            self.public_link_copied(url, cx);
            return;
        }
        let target = Target::new(&self.asks, key.place.clone());
        let path = key.path.to_string_lossy().into_owned();
        let asked = target.share_deliverable(ShareDeliverableParams {
            items: vec![ShareSource::File { path, title: None }],
            title: Some(title.to_owned()),
            share_id: None,
            told: true,
            strip_speaker_notes: true,
        });
        let key = key.clone();
        self.editors.update(cx, |editors, cx| {
            editors.set_deck_share_busy(&key, true, cx)
        });
        self.set_link_work(Some(LinkWork::Making), cx);
        cx.spawn_in(window, async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.editors.update(cx, |editors, cx| {
                    editors.set_deck_share_busy(&key, false, cx);
                });
                bench.set_link_work(None, cx);
                match answer {
                    Ok(made) => {
                        let url = made.share.url.clone();
                        bench.editors.update(cx, |editors, cx| {
                            editors.set_deck_share(&key, Some(made.share), cx);
                        });
                        bench.public_link_copied(url, cx);
                    }
                    Err(error) => bench.notify(toast::error(error), cx),
                }
            });
        })
        .detach();
    }

    /// Stops a deck's public deliverable link immediately.
    pub(crate) fn stop_deck_public_link(
        &mut self,
        key: &FileKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.public_link_busy() || self.editors.read(cx).deck_share_busy(key) {
            return;
        }
        let Some(share_id) = self
            .editors
            .read(cx)
            .deck_share_of(key)
            .map(|share| share.share_id.clone())
        else {
            return;
        };
        let target = Target::new(&self.asks, key.place.clone());
        let path = key.path.to_string_lossy().into_owned();
        let stopped = target.stop_deliverable_share(StopDeliverableShareParams {
            share_id: Some(share_id),
            path: None,
            items: vec![ShareSource::File { path, title: None }],
        });
        let key = key.clone();
        self.editors.update(cx, |editors, cx| {
            editors.set_deck_share_busy(&key, true, cx)
        });
        self.set_link_work(Some(LinkWork::Stopping), cx);
        cx.spawn_in(window, async move |bench, cx| {
            let answer = stopped.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.editors.update(cx, |editors, cx| {
                    editors.set_deck_share_busy(&key, false, cx);
                });
                bench.set_link_work(None, cx);
                match answer {
                    Ok(()) => {
                        bench.editors.update(cx, |editors, cx| {
                            editors.set_deck_share(&key, None, cx);
                        });
                        bench.notify(toast::success(t!("Stopped sharing")), cx);
                    }
                    Err(error) => bench.notify(toast::error(error), cx),
                }
            });
        })
        .detach();
    }
}

/// A teammate's photo, or their initials on a quiet tint of their own hue.
fn avatar(person: &Teammate, size: f32, bench: &Workbench, cx: &App) -> AnyElement {
    if person.picture.is_some() {
        return crate::task_list::face(person, size, &bench.asks, cx);
    }
    ui::quiet_initials(&person.name, &person.member, size).into_any_element()
}

fn status(target: &SendTeammateTarget, sending: bool, t: &Tokens) -> AnyElement {
    let line = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(ui_text(TEXT_2XS))
        .text_color(t.text_tertiary);
    if sending {
        return line
            .text_color(t.accent)
            .child(t!("Sending…"))
            .into_any_element();
    }
    if target.online {
        return line
            .child(div().size(px(6.)).rounded_full().bg(t.live))
            .child(t!("online"))
            .into_any_element();
    }
    if target.connected {
        let label = if target.queued_count > 0 {
            t!("{count} queued", count = target.queued_count)
        } else {
            t!("host asleep").to_owned()
        };
        return line
            .child(div().size(px(6.)).rounded_full().bg(t.text_disabled))
            .child(label)
            .into_any_element();
    }
    line.text_color(t.text_disabled)
        .child(t!("not connected"))
        .into_any_element()
}

/// The shared Send to Teammate modal for Asks, Artifacts, Chats and Screenshots.
pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let state = bench.overlays.sending_teammate.as_ref()?;
    let t = Tokens::get(cx).clone();
    let hover = t.surface_hover;
    let busy = state.sending_member.is_some();

    let (mark, kind, title) = subject_head(&state.subject, bench);
    let head = div()
        .h(px(44.))
        .flex_none()
        .pl(SPACE_4)
        .pr(SPACE_2H)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(ui_text(TEXT_SM))
        .child(ui::icon(mark, 14.).text_color(t.text_tertiary))
        .child(div().flex_none().text_color(t.text_secondary).child(kind))
        .child(div().flex_none().text_color(t.text_disabled).child("·"))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(title),
        )
        .child(ui::close_button(
            "send-tm-close",
            t!("Close"),
            cx.listener(|bench, _, _, cx| bench.close_send_to_teammate(cx)),
            cx,
        ));

    let quiet = |words: SharedString| {
        div()
            .px(SPACE_2)
            .py(SPACE_3)
            .text_size(ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .child(words)
            .into_any_element()
    };
    let shown = state.shown(cx);
    let list: AnyElement = match &state.targets {
        None => quiet(t!("Loading teammates…").into()),
        Some(targets) if targets.is_empty() => quiet(
            t!("No teammates connected yet. Connect a project in Settings to send to teammates.")
                .into(),
        ),
        Some(_) if shown.is_empty() => quiet(t!("No teammates match").into()),
        Some(_) => div()
            .id("send-tm-list")
            .w_full()
            .min_h_0()
            .max_h(px(264.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(shown.iter().map(|target| {
                let member = target.person.member.clone();
                let chosen = state.chosen.as_deref() == Some(member.as_str());
                let sending = state.sending_member.as_deref() == Some(member.as_str());
                let enabled = target.connected && !busy;
                BaseButton::new(SharedString::from(format!("send-tm-row-{member}")))
                    .w_full()
                    .h(px(36.))
                    .flex_none()
                    .px(SPACE_2)
                    .flex()
                    .items_center()
                    .gap(SPACE_2H)
                    .rounded(radius_2())
                    .disabled(!enabled)
                    .when(!target.connected, |row| row.opacity(0.5))
                    .when(chosen, |row| row.bg(t.surface_chosen))
                    .when(enabled && !chosen, |row| row.hover(move |s| s.bg(hover)))
                    .on_click(cx.listener(move |bench, _, _, cx| {
                        if let Some(state) = bench.overlays.sending_teammate.as_mut() {
                            state.chosen = Some(member.clone());
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .size(px(24.))
                            .flex_none()
                            .rounded_full()
                            .overflow_hidden()
                            .child(avatar(&target.person, 24., bench, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(ui_text(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .child(target.person.name.clone()),
                    )
                    .child(status(target, sending, &t))
            }))
            .into_any_element(),
    };

    let picking: AnyElement = match &state.only {
        None => div()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .border_t(theme::border())
                    .border_color(t.border)
                    .child(ui::Field::new(&state.query).icon(Icon::Search).flush()),
            )
            .child(
                div()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .px(SPACE_2)
                    .py(SPACE_2)
                    .child(list),
            )
            .into_any_element(),
        Some(_) => div()
            .min_h_0()
            .flex()
            .flex_col()
            .px(SPACE_2)
            .pb(SPACE_2)
            .child(list)
            .into_any_element(),
    };

    let chosen = state.chosen_target();
    let send_label: SharedString = match (chosen, busy) {
        (_, true) => t!("Sending…").into(),
        (Some(target), false) if !target.online && target.connected => {
            t!("Queue for {who}", who = first_name(&target.person.name)).into()
        }
        (Some(target), false) => t!("Send to {who}", who = first_name(&target.person.name)).into(),
        (None, false) => t!("Send").into(),
    };
    let untitled =
        (state.work.as_ref()).is_some_and(|work| work.title.read(cx).value().trim().is_empty());
    let can_send = chosen.is_some_and(|target| target.connected) && !busy && !untitled;
    let this = cx.weak_entity();
    let on_send: Act = {
        let this = this.clone();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| bench.send_to_chosen(window, cx))
                .ok();
        })
    };
    let composer = Composer::new(&state.note, "", "", on_send, Rc::new(|_, _| {}))
        .slim()
        .send_label(send_label)
        .can_send_empty(true)
        .hold_send(!can_send)
        .text_scale(TEXT_XS / 14.5);
    // A work request's title heads the card, ruled off from its details like a letter's subject.
    let composer = match &state.work {
        None => composer,
        Some(work) => {
            let on_add: Act = Rc::new(move |_: &mut Window, cx: &mut App| {
                this.update(cx, |bench, cx| bench.add_work_files(cx)).ok();
            });
            let attached = work_attached(state, work, &t, cx);
            let title = div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(32.))
                        .flex()
                        .items_center()
                        .text_size(ui_text(TEXT_XS))
                        .font_weight(FontWeight::MEDIUM)
                        .child(Input::new(&work.title).appearance(false)),
                )
                .child(
                    div()
                        .mx(-SPACE_2)
                        .mt(SPACE_1)
                        .when(attached.is_some(), |rule| rule.mb(SPACE_2))
                        .h(px(1.))
                        .bg(t.border),
                );
            composer.header(title.into_any_element()).attachments(
                attached,
                on_add,
                Rc::new(|_, _, _| false),
                |_, _, _| div(),
            )
        }
    };
    // The composer brings its own room at the sides and under it.
    let note_bar = div().flex_none().pt(SPACE_2).child(composer);

    let error_line = state.error.as_deref().map(|err| {
        div()
            .flex_none()
            .px(SPACE_4)
            .mt(-SPACE_2)
            .pb(SPACE_3)
            .text_size(ui_text(TEXT_2XS))
            .text_color(t.danger)
            .child(err.to_owned())
    });

    let secondary_action = |id: &'static str, icon: Icon, label: &'static str| {
        foot_action(id, &t)
            .accessibility_label(label)
            .child(ui::icon(icon, 13.).text_color(t.text_tertiary))
            .child(label)
    };

    let secondary_actions: Vec<AnyElement> = match &state.subject {
        SendSubject::Ask { .. } | SendSubject::WorkRequest { .. } => Vec::new(),
        SendSubject::Artifact {
            page_id,
            title,
            project,
        } => {
            let mut actions = artifact_link(bench, page_id, state.link, &t, cx);
            let asked = SendSubject::WorkRequest {
                project: project.clone(),
                page: Some((page_id.clone(), title.clone())),
            };
            let as_work = secondary_action(
                "send-tm-as-work",
                Icon::Briefcase,
                t!("Send as work request"),
            )
            .on_click(cx.listener(move |bench, _, window, cx| {
                let only =
                    (bench.overlays.sending_teammate.as_ref()).and_then(|state| state.only.clone());
                bench.open_send_to(asked.clone(), only, window, cx);
            }));
            actions.push(as_work.into_any_element());
            actions
        }
        SendSubject::Deck { key, title, .. } => deck_link(bench, key, title, state.link, &t, cx),
        SendSubject::Chat { agent_id, .. } => {
            let agent = agent_id.clone();
            let existing_url = bench.share_of(agent_id).map(|s| s.url.clone());
            vec![secondary_action(
                "send-tm-copy-chat-link",
                Icon::Link,
                t!("Copy read-only link"),
            )
            .on_click(cx.listener(move |bench, _, window, cx| {
                bench.close_send_to_teammate(cx);
                if let Some(url) = &existing_url {
                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                    bench.notify(toast::success(t!("Read-only link copied")), cx);
                } else {
                    bench.open_share(&agent, window, cx);
                }
            }))
            .into_any_element()]
        }
        SendSubject::Screenshot { picture, name, .. } => {
            let (pic_copy, name_copy) = (picture.clone(), name.clone());
            let pic_save = picture.clone();
            vec![
                secondary_action("send-tm-copy-img", Icon::Copy, t!("Copy image"))
                    .on_click(cx.listener(move |bench, _, window, cx| {
                        bench.close_send_to_teammate(cx);
                        bench.copy_picture_to_clipboard(
                            pic_copy.clone(),
                            name_copy.clone(),
                            window,
                            cx,
                        );
                    }))
                    .into_any_element(),
                secondary_action("send-tm-save-img", Icon::Download, t!("Save to Downloads"))
                    .on_click(cx.listener(move |bench, _, window, cx| {
                        bench.close_send_to_teammate(cx);
                        bench.keep_picture(&pic_save, window, cx);
                    }))
                    .into_any_element(),
            ]
        }
    };
    // The foot's words end at the card's edge, as each teammate's status does.
    let foot = (!secondary_actions.is_empty()).then(|| {
        div()
            .flex_none()
            .px(SPACE_2)
            .pb(SPACE_2)
            .when(error_line.is_none(), |foot| foot.mt(-SPACE_2))
            .flex()
            .items_center()
            .justify_end()
            .gap(SPACE_1)
            .children(secondary_actions)
    });

    let card = div()
        .id("send-to-teammate-panel")
        .key_context(CONTEXT)
        .w(px(480.))
        .max_w_full()
        .max_h_full()
        .overflow_hidden()
        .rounded(radius_4())
        .bg(crate::see_through::overlay(t.surface_overlay, &t))
        .border(theme::border())
        .border_color(t.border_strong)
        .shadow(t.shadow_float())
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_action(cx.listener(|bench, _: &list_picker::Next, window, cx| {
            bench.step_send_target(1, window, cx)
        }))
        .on_action(cx.listener(|bench, _: &list_picker::Previous, window, cx| {
            bench.step_send_target(-1, window, cx)
        }))
        .on_action(cx.listener(|bench, _: &list_picker::Choose, window, cx| {
            bench.send_to_chosen(window, cx)
        }))
        .on_action(
            cx.listener(|bench, _: &list_picker::Close, _, cx| bench.close_send_to_teammate(cx)),
        )
        .on_key_down(cx.listener(|bench, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key.as_str() == "escape" {
                bench.close_send_to_teammate(cx);
                cx.stop_propagation();
            }
        }))
        .child(head)
        .child(picking)
        .child(note_bar)
        .children(error_line)
        .children(foot);

    Some(
        div()
            .id("send-to-teammate-backdrop")
            .absolute()
            .inset_0()
            .p(SPACE_4)
            .bg(gpui_kit::Hsla {
                a: 0.55,
                ..t.surface_sunken
            })
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|bench, _, _, cx| bench.close_send_to_teammate(cx)),
            )
            .child(card)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use gpui::{size, Bounds, Modifiers, Pixels, Render, TestAppContext, VisualTestContext};
    use tokio::sync::mpsc;

    use super::*;
    use crate::core::Link;

    struct Shown(Entity<Workbench>);

    impl Render for Shown {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let dialogs = self
                .0
                .update(cx, |bench, cx| crate::overlays::dialogs(bench, cx));
            div().relative().size_full().children(dialogs)
        }
    }

    fn settle(window: &mut VisualTestContext) {
        for _ in 0..3 {
            window.update(|window, _| window.refresh());
            window.run_until_parked();
        }
    }

    fn panel_bounds(window: &mut VisualTestContext) -> Bounds<Pixels> {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        window.update(|window, _| {
            for element in gpui_base::test_support::snapshots(window) {
                if !element.visible() {
                    continue;
                }
                let in_panel = element
                    .path()
                    .iter()
                    .any(|part| part.to_string() == "send-to-teammate-panel");
                if in_panel {
                    let b = element.bounds();
                    min_x = min_x.min(f32::from(b.left()));
                    min_y = min_y.min(f32::from(b.top()));
                    max_x = max_x.max(f32::from(b.right()));
                    max_y = max_y.max(f32::from(b.bottom()));
                }
            }
        });
        assert!(
            min_x.is_finite() && min_y.is_finite() && max_x > min_x && max_y > min_y,
            "send-to-teammate-panel descendants should be visible in test snapshots"
        );
        Bounds::from_corners(
            gpui_kit::point(px(min_x), px(min_y)),
            gpui_kit::point(px(max_x), px(max_y)),
        )
    }

    #[gpui::test]
    fn send_artifact_modal_is_centered_and_stays_inside_small_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::install(cx);
        });
        let (_updates, from_core) = mpsc::unbounded_channel();
        let (asks, _asked) = mpsc::unbounded_channel();
        let link = Link {
            updates: from_core,
            asks,
        };

        let mut bench_handle = None;
        let (_, window) = cx.add_window_view(|window, cx| {
            let bench = cx.new(|cx| Workbench::new(link, window, cx));
            bench.update(cx, |bench, cx| {
                bench.open_send_to_teammate(
                    SendSubject::Artifact {
                        page_id: "page-1".into(),
                        title: "Q3 Launch Plan".into(),
                        project: None,
                    },
                    window,
                    cx,
                );
                if let Some(state) = bench.overlays.sending_teammate.as_mut() {
                    state.targets = Some(
                        (1..=10)
                            .map(|i| SendTeammateTarget {
                                person: Teammate {
                                    member: format!("m{i}"),
                                    name: format!("Teammate {i}"),
                                    picture: None,
                                    you: false,
                                },
                                org: "org-1".into(),
                                org_name: "Acme".into(),
                                online: i % 2 == 1,
                                connected: true,
                                queued_count: usize::from(i % 2 == 0),
                            })
                            .collect(),
                    );
                    state.choose_first(cx);
                }
            });
            bench_handle = Some(bench.clone());
            let shown = cx.new(|_| Shown(bench));
            gpui_kit::base::Root::new(shown, window, cx)
        });
        let bench = bench_handle.expect("workbench created");

        window.simulate_resize(size(px(1400.), px(900.)));
        settle(window);

        let b = panel_bounds(window);
        let center_x = f32::from(b.center().x);
        let center_y = f32::from(b.center().y);
        assert!(
            (center_x - 700.).abs() < 24.,
            "modal should be horizontally centered (center_x={center_x}, bounds={b:?})"
        );
        assert!(
            (center_y - 450.).abs() < 24.,
            "modal should be vertically centered (center_y={center_y}, bounds={b:?})"
        );

        // Resize to a short, narrow window: panel must remain inside the viewport with margin.
        window.simulate_resize(size(px(420.), px(340.)));
        settle(window);

        let small = panel_bounds(window);
        assert!(
            f32::from(small.left()) >= 12. && f32::from(small.right()) <= 408.,
            "modal should fit horizontally inside small window (bounds={small:?})"
        );
        assert!(
            f32::from(small.top()) >= 12. && f32::from(small.bottom()) <= 328.,
            "modal should fit vertically inside small window (bounds={small:?})"
        );

        // Clicking outside the card on the backdrop still dismisses the modal.
        window.simulate_click(gpui_kit::point(px(6.), px(6.)), Modifiers::none());
        settle(window);
        window.update(|_, cx| {
            assert!(
                bench.read(cx).overlays.sending_teammate.is_none(),
                "clicking backdrop should close SendToTeammate modal"
            );
        });
    }
}
