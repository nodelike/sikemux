//! Text handed to an agent from elsewhere in the window, such as a terminal's selection or an
//! editor's problem: to one open in the project, or a new chat started for it.

use std::future::Future;
use std::path::PathBuf;

use base64::Engine as _;
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, AppContext, ClipboardItem, Context, Entity, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Task, WeakEntity, Window,
};
use sikemux_calls::call;
use sikemux_calls::send_teammate::{
    CancelSendParams, ContinueReceivedChatParams, ForwardAskParams, ReclaimAskParams,
    SendArtifactParams, SendBackAskParams, SendChatParams, SendScreenshotParams, SendTargetsParams,
    SendTeammateTarget,
};
use sikemux_view::layout::PaneKind;
use sikemux_view::workspace::LauncherInfo;
use tokio::sync::oneshot;

use crate::icons::Icon;
use crate::picture::Picture;
use crate::tabs::shows;
use crate::theme::{
    self, radius_2, radius_3, ui_text, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, TEXT_2XS,
    TEXT_3XS_H, TEXT_XS,
};
use crate::toast;
use crate::ui;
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

// ---------- Unified "Send to Teammate" dropdown (Decision #523) ----------

/// What the unified "Send to Teammate" dropdown is sending.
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
    Chat {
        agent_id: String,
        project: Option<String>,
    },
    Screenshot {
        picture: Picture,
        name: String,
        project: Option<String>,
    },
}

impl SendSubject {
    fn project(&self) -> Option<String> {
        match self {
            Self::Ask { project, .. }
            | Self::Artifact { project, .. }
            | Self::Chat { project, .. }
            | Self::Screenshot { project, .. } => project.clone(),
        }
    }

    fn footer_note(&self) -> String {
        match self {
            Self::Ask { asker_name, .. } => t!(
                "Their answer goes straight to @{asker}.",
                asker = asker_name
            ),
            Self::Artifact { .. } => {
                t!("A copy goes to their host, sealed end to end. No link is made.").to_owned()
            }
            Self::Chat { .. } => {
                t!("They get the chat as it stands now, read only, secrets scrubbed.").to_owned()
            }
            Self::Screenshot { .. } => {
                t!("The picture goes to their host, sealed end to end. No link is made.").to_owned()
            }
        }
    }
}

pub struct SendToTeammate {
    subject: SendSubject,
    note: Entity<InputState>,
    targets: Option<Vec<SendTeammateTarget>>,
    /// The one teammate offered, when the person picked them before the subject.
    only: Option<String>,
    sending_member: Option<String>,
    error: Option<String>,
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
        let project = subject.project();
        let note =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("Add a line (optional)")));
        self.overlays.sending_teammate = Some(SendToTeammate {
            subject,
            note,
            targets: None,
            only: None,
            sending_member: None,
            error: None,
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
                        state.targets = Some(targets);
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

    /// Offers `subject` to the one teammate `member` names.
    pub(crate) fn open_send_to_member(
        &mut self,
        subject: SendSubject,
        member: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_send_to_teammate(subject, window, cx);
        if let Some(state) = self.overlays.sending_teammate.as_mut() {
            state.only = Some(member);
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
        state.sending_member = Some(target.person.member.clone());
        state.error = None;
        let subject = state.subject.clone();
        let note_text = state.note.read(cx).value().trim().to_owned();
        let note = (!note_text.is_empty()).then_some(note_text);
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
            };

            let _ = bench.update(cx, |bench, cx| match sent {
                Ok(result) => {
                    bench.overlays.sending_teammate = None;
                    let text = if result.queued {
                        t!("Queued for {who}, host asleep", who = short_name)
                    } else {
                        t!("Sent to {who}", who = short_name)
                    };
                    let item_id = result.item_id.clone();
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

    pub(crate) fn add_received_screenshot_to_chat(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, _, agent)) = self.front_agent() {
            self.attach(&agent, vec![path], window, cx);
            self.open_agent(&agent, cx);
            self.notify(toast::success(t!("Added screenshot to chat")), cx);
            return;
        }
        if let Some(choice) = choices(self).into_iter().next() {
            match choice.to {
                Recipient::Agent(agent) => {
                    self.attach(&agent, vec![path], window, cx);
                    self.open_agent(&agent, cx);
                    self.notify(toast::success(t!("Added screenshot to chat")), cx);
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
                                bench.notify(toast::success(t!("Added screenshot to chat")), cx);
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

/// Renders the unified "Send to Teammate" dropdown overlay across Asks, Artifacts, Chats,
/// and Screenshots.
pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let state = bench.overlays.sending_teammate.as_ref()?;
    let t = Tokens::get(cx).clone();
    let hover = t.surface_hover;
    let ink = t.text_primary;

    let note_input = div()
        .w_full()
        .h(px(32.))
        .px(SPACE_2)
        .rounded(radius_2())
        .bg(t.surface_sunken)
        .border(theme::border())
        .border_color(t.border)
        .flex()
        .items_center()
        .child(Input::new(&state.note).appearance(false));

    let group_label = div()
        .w_full()
        .pt(px(2.))
        .pb(px(4.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .text_size(ui_text(TEXT_3XS_H))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_tertiary)
                .child(t!("SEND TO")),
        )
        .child(div().flex_1().h(theme::border()).bg(t.border));

    let rows_body: AnyElement = match &state.targets {
        None => div()
            .py(SPACE_2)
            .px(SPACE_2)
            .text_size(ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .child(t!("Loading teammates…"))
            .into_any_element(),
        Some(targets) if targets.is_empty() => div()
            .py(SPACE_2)
            .px(SPACE_2)
            .text_size(ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .child(t!(
                "No teammates connected yet. Connect a project in Settings to send to teammates."
            ))
            .into_any_element(),
        Some(targets) => div()
            .id("send-tm-list")
            .w_full()
            .max_h(px(220.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(targets.iter().enumerate().map(|(ix, target)| {
                let busy = state.sending_member.is_some();
                let is_sending =
                    state.sending_member.as_deref() == Some(target.person.member.as_str());
                let enabled = target.connected && !busy;
                let avatar = crate::task_list::face(&target.person, 20., &bench.asks, cx);
                let status: AnyElement = if is_sending {
                    div()
                        .text_size(ui_text(TEXT_2XS))
                        .text_color(t.accent)
                        .child(t!("Sending…"))
                        .into_any_element()
                } else if target.online {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(ui_text(TEXT_2XS))
                        .text_color(t.text_tertiary)
                        .child(div().size(px(6.)).rounded_full().bg(t.live))
                        .child(t!("online"))
                        .into_any_element()
                } else if target.connected {
                    let label = if target.queued_count > 0 {
                        t!("{count} queued", count = target.queued_count)
                    } else {
                        t!("host asleep").to_owned()
                    };
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(ui_text(TEXT_2XS))
                        .text_color(t.text_tertiary)
                        .child(ui::icon(Icon::Moon, 11.).text_color(t.text_tertiary))
                        .child(label)
                        .into_any_element()
                } else {
                    div()
                        .text_size(ui_text(TEXT_2XS))
                        .text_color(t.text_disabled)
                        .child(t!("not connected"))
                        .into_any_element()
                };
                let clicked_target = target.clone();
                BaseButton::new(SharedString::from(format!("send-tm-row-{ix}")))
                    .w_full()
                    .h(px(32.))
                    .px(SPACE_2)
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .rounded(radius_2())
                    .disabled(!enabled)
                    .when(!target.connected, |row| row.opacity(0.5))
                    .when(enabled, |row| row.hover(move |s| s.bg(hover)))
                    .on_click(cx.listener(move |bench, _, window, cx| {
                        bench.dispatch_send_to_teammate(clicked_target.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .size(px(20.))
                            .rounded_full()
                            .overflow_hidden()
                            .flex_none()
                            .child(avatar),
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
                    .child(status)
            }))
            .into_any_element(),
    };

    let footer = div()
        .px(SPACE_1)
        .pt(px(2.))
        .text_size(ui_text(TEXT_2XS))
        .text_color(t.text_tertiary)
        .child(state.subject.footer_note());

    let error_line = state.error.as_deref().map(|err| {
        div()
            .px(SPACE_1)
            .text_size(ui_text(TEXT_2XS))
            .text_color(t.danger)
            .child(err.to_owned())
    });

    let secondary_action = |id: &'static str, icon: Icon, label: &'static str| {
        BaseButton::new(id)
            .w_full()
            .h(px(30.))
            .px(SPACE_2)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .rounded(radius_2())
            .text_size(ui_text(13.))
            .text_color(t.text_secondary)
            .hover(move |s| s.bg(hover).text_color(ink))
            .child(ui::icon(icon, 14.).text_color(t.text_tertiary))
            .child(label)
    };

    let secondary_block: Option<AnyElement> = match &state.subject {
        SendSubject::Ask { .. } => None,
        SendSubject::Artifact { page_id, title, .. } => {
            let (id, title) = (page_id.clone(), title.clone());
            let existing_url = bench.pages.share_of(page_id).map(|s| s.url.clone());
            Some(
                div()
                    .w_full()
                    .pt(SPACE_1H)
                    .mt(SPACE_1)
                    .border_t(theme::border())
                    .border_color(t.border)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        secondary_action(
                            "send-tm-copy-art-link",
                            Icon::Link,
                            t!("Copy public link"),
                        )
                        .on_click(cx.listener(move |bench, _, _, cx| {
                            bench.close_send_to_teammate(cx);
                            if let Some(url) = &existing_url {
                                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                                bench.notify(toast::success(t!("Public link copied")), cx);
                            } else {
                                bench.open_page_share(&id, &title, cx);
                            }
                        })),
                    )
                    .into_any_element(),
            )
        }
        SendSubject::Chat { agent_id, .. } => {
            let agent = agent_id.clone();
            let existing_url = bench.share_of(agent_id).map(|s| s.url.clone());
            Some(
                div()
                    .w_full()
                    .pt(SPACE_1H)
                    .mt(SPACE_1)
                    .border_t(theme::border())
                    .border_color(t.border)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        secondary_action(
                            "send-tm-copy-chat-link",
                            Icon::Link,
                            t!("Copy read-only link"),
                        )
                        .on_click(cx.listener(
                            move |bench, _, window, cx| {
                                bench.close_send_to_teammate(cx);
                                if let Some(url) = &existing_url {
                                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                                    bench.notify(toast::success(t!("Read-only link copied")), cx);
                                } else {
                                    bench.open_share(&agent, window, cx);
                                }
                            },
                        )),
                    )
                    .into_any_element(),
            )
        }
        SendSubject::Screenshot { picture, name, .. } => {
            let (pic_copy, name_copy) = (picture.clone(), name.clone());
            let pic_save = picture.clone();
            Some(
                div()
                    .w_full()
                    .pt(SPACE_1H)
                    .mt(SPACE_1)
                    .border_t(theme::border())
                    .border_color(t.border)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        secondary_action("send-tm-copy-img", Icon::Copy, t!("Copy image"))
                            .on_click(cx.listener(move |bench, _, window, cx| {
                                bench.close_send_to_teammate(cx);
                                bench.copy_picture_to_clipboard(
                                    pic_copy.clone(),
                                    name_copy.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        secondary_action(
                            "send-tm-save-img",
                            Icon::Download,
                            t!("Save to Downloads"),
                        )
                        .on_click(cx.listener(
                            move |bench, _, window, cx| {
                                bench.close_send_to_teammate(cx);
                                bench.keep_picture(&pic_save, window, cx);
                            },
                        )),
                    )
                    .into_any_element(),
            )
        }
    };

    let card = div()
        .id("send-to-teammate-panel")
        .w(px(320.))
        .p(SPACE_3)
        .rounded(radius_3())
        .bg(crate::see_through::overlay(t.surface_overlay, &t))
        .border(theme::border())
        .border_color(t.border_strong)
        .shadow(t.shadow_float())
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_key_down(cx.listener(|bench, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key.as_str() == "escape" {
                bench.close_send_to_teammate(cx);
                cx.stop_propagation();
            }
        }))
        .child(note_input)
        .child(group_label)
        .child(rows_body)
        .children(error_line)
        .child(footer)
        .children(secondary_block);

    Some(
        div()
            .id("send-to-teammate-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui_kit::Hsla {
                a: 0.45,
                ..t.surface_sunken
            })
            .flex()
            .items_start()
            .justify_center()
            .pt(px(88.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|bench, _, _, cx| bench.close_send_to_teammate(cx)),
            )
            .child(card)
            .into_any_element(),
    )
}
