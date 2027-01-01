//! What can be done to an agent, wherever it is shown: its rail row or its header.

use std::rc::Rc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::WindowExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{App, ClickEvent, ClipboardItem, Context, WeakEntity, Window};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

use sikemux_view::workspace::{PinnedChat, WorkspaceAgent};
use sikemux_wire::protocol::PermissionMode;

use crate::agents::rows::AgentRow;
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::store::SharedStore;
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;
use sikemux_calls::call;
use sikemux_calls::names::{HireAgentParams, RenameAgentParams};
use sikemux_calls::params::AgentParams;
use sikemux_calls::workspace::AgentPatch;
use sikemux_calls::workspace::PinnedParams;
use sikemux_calls::workspace::UpdateAgentParams;

/// What a link's parts escape, as a browser's encodeURIComponent does.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// How the agent shows under the header whose menu this is.
pub struct HeaderView {
    pub in_terminal: bool,
    pub has_chat: bool,
    pub working: bool,
}

/// The agent's menu as it was when it was drawn.
pub struct AgentMenu {
    bench: WeakEntity<Workbench>,
    id: String,
    name: Option<String>,
    title: String,
    own_tags: Vec<String>,
    asleep: bool,
    /// The host whose core its calls go to.
    place: Place,
    /// Its record on this host. An agent on another host has none, and its menu leaves out
    /// what works on one: its buddy, pin, project, worktree, permissions, share and link.
    record: Option<WorkspaceAgent>,
    /// Its row, for an agent on another host, which that host closes.
    elsewhere: Option<AgentRow>,
    /// The other agents of its project, which Close Others closes.
    others: Vec<String>,
    /// Whether it can move to another project now, as the Mac's canMoveAgentToProject says.
    can_move: bool,
    pinned: Vec<PinnedChat>,
    can_skip_permissions: bool,
    /// Whether it runs as a chat, which can be shared read-only.
    can_share: bool,
    link: Option<String>,
    /// Its header is on screen, where its title can be edited in place.
    in_front: bool,
    /// Agents wear faces, which it can have one of its own of.
    faces_on: bool,
    /// It is the @Chief of its project or space, which keeps its own seat.
    chief: bool,
    snoozed: bool,
    settled: bool,
    /// Every tag on this host's chats, in order.
    tags: Vec<String>,
}

impl AgentMenu {
    pub fn new(bench: &Workbench, agent_id: &str, cx: &Context<Workbench>) -> Option<Self> {
        let workspace = &bench.shown()?.workspace;
        let mut agent = workspace
            .agents
            .iter()
            .find(|agent| agent.id == agent_id)?
            .clone();
        if let Some(mode) = bench.effective_permission_mode(agent_id) {
            agent.permission_mode = mode;
        }
        let catalog = bench.reads.catalog.kind(&agent.provider);
        let row = bench.agent_by_id(agent_id);
        let project = workspace
            .projects
            .iter()
            .find(|project| project.id == agent.project);
        let link = agent
            .resume_id
            .as_ref()
            .zip(project)
            .map(|(resume, project)| {
                format!(
                    "sikemux://agent/{}/{}?project={}",
                    agent.provider,
                    utf8_percent_encode(resume, COMPONENT),
                    utf8_percent_encode(&project.path.to_string_lossy(), COMPONENT)
                )
            });
        Some(Self {
            bench: cx.entity().downgrade(),
            others: workspace
                .agents
                .iter()
                .filter(|other| other.project == agent.project && other.id != agent.id)
                .filter(|other| !bench.agent_by_id(&other.id).is_some_and(|row| row.chief))
                .filter(|other| {
                    !workspace.pinned.iter().any(|kept| {
                        kept.provider == other.provider
                            && Some(&kept.session_id) == other.resume_id.as_ref()
                    })
                })
                .map(|other| other.id.clone())
                .collect(),
            can_move: agent.worktree.is_some()
                || (agent.resume_id.is_none()
                    || catalog.is_some_and(|kind| kind.relocatable_sessions)
                        && (agent.asleep
                            || row.as_ref().is_none_or(|row| {
                                !matches!(
                                    row.status,
                                    sikemux_wire::protocol::AgentStatus::Working
                                        | sikemux_wire::protocol::AgentStatus::Blocked
                                ) && row.tasks + row.subagents == 0
                            }))),
            pinned: workspace.pinned.clone(),
            can_skip_permissions: catalog
                .is_some_and(|kind| kind.can_skip_asking(bench.in_terminal(&agent.id))),
            can_share: catalog.is_some_and(|kind| kind.chat.is_some()),
            link,
            in_front: bench.agent().is_some_and(|front| front.id == agent.id),
            faces_on: bench.shown().is_some_and(|view| view.face_style.on),
            chief: row.as_ref().is_some_and(|row| row.chief),
            snoozed: row.as_ref().is_some_and(|row| row.snoozed_until.is_some()),
            settled: row.as_ref().is_some_and(|row| row.settled_at.is_some()),
            tags: (workspace.agents.iter())
                .flat_map(|agent| agent.tags.iter().cloned())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect(),
            id: agent.id.clone(),
            name: agent.name.clone(),
            title: agent.title.clone(),
            own_tags: agent.tags.clone(),
            asleep: agent.asleep,
            place: bench.place(),
            record: Some(agent),
            elsewhere: None,
        })
    }

    /// The menu of `row`, wherever its agent runs: the whole menu for one on the host in
    /// front, and for one on another host what that host does to it from its row.
    pub fn of_row(bench: &Workbench, row: &AgentRow, cx: &Context<Workbench>) -> Option<Self> {
        if row.place == bench.place() {
            return Self::new(bench, &row.id, cx);
        }
        let place = bench.asked_at(row);
        let in_use = (bench.view_at(&row.place).into_iter())
            .flat_map(|view| &view.workspace.agents)
            .flat_map(|agent| agent.tags.iter().cloned());
        Some(Self {
            bench: cx.entity().downgrade(),
            id: row.id.clone(),
            name: row.name.clone(),
            title: row.handle().map_or_else(String::new, |_| row.title.clone()),
            own_tags: row.tags.clone(),
            asleep: row.status == sikemux_wire::protocol::AgentStatus::Asleep,
            others: Vec::new(),
            can_move: false,
            pinned: Vec::new(),
            can_skip_permissions: false,
            can_share: false,
            link: None,
            in_front: false,
            faces_on: false,
            chief: row.chief,
            snoozed: row.snoozed_until.is_some(),
            settled: row.settled_at.is_some(),
            tags: in_use
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect(),
            place,
            record: None,
            elsewhere: Some(row.clone()),
        })
    }

    /// The menu in the agent's own header: what its header had no room for, then every other
    /// choice under More, then leaving the chat and ending its agent.
    pub fn in_header(
        self: &Rc<Self>,
        view: &HeaderView,
        mut popup: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        if view.has_chat {
            let (id, terminal) = (self.id.clone(), !view.in_terminal);
            let (label, icon) = match terminal {
                true => (t!("Switch to TUI"), Icon::Terminal),
                false => (t!("Switch to GUI"), Icon::Agent),
            };
            let row = ui::MenuRow::new(label).icon(icon);
            popup = popup.item(
                (row.when(view.working, |row| row.hint(t!("when the turn ends"))))
                    .item(cx)
                    .disabled(view.working)
                    .on_click(self.on_bench(move |bench, _| bench.switch_view(&id, terminal))),
            );
            let (bench, id) = (self.bench.clone(), self.id.clone());
            popup = popup.submenu_with_icon(
                Some(Icon::HandOff.into()),
                t!("Hand off"),
                window,
                cx,
                ui::menu(move |popup, _, cx| match bench.upgrade() {
                    Some(shown) => crate::batons::handoff_menu(
                        shown.read(cx),
                        &id,
                        sikemux_calls::baton::BatonReason::Manual,
                        bench.clone(),
                        popup,
                    ),
                    None => popup,
                }),
            );
        }
        popup = match self.pin_item() {
            Some(pin) => popup.item(pin),
            None => popup,
        };
        let rest = self.clone();
        popup = popup.submenu_with_icon(
            Some(Icon::More.into()),
            t!("More"),
            window,
            cx,
            ui::menu(move |popup, window, cx| rest.fill(true, popup, window, cx)),
        );
        let (left, ended) = (self.id.clone(), self.id.clone());
        let end = ui::MenuRow::new(t!("End {name}", name = self.called()))
            .icon(Icon::Close)
            .danger(true)
            .item(cx);
        popup
            .separator()
            .item(
                PopupMenuItem::new(t!("Leave chat"))
                    .icon(Icon::ArrowLeft)
                    .action(Box::new(crate::workbench::actions::CloseTab))
                    .on_click(self.on_bench(move |bench, cx| bench.leave_agent(&left, cx))),
            )
            .item(end.on_click(
                self.on_bench(move |bench, cx| bench.close_agents(vec![ended.clone()], cx)),
            ))
    }

    pub fn build(
        &self,
        popup: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        self.fill(false, popup, window, cx)
    }

    /// Every choice, or `under_header` those the header's own menu doesn't lead with.
    fn fill(
        &self,
        under_header: bool,
        mut popup: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let id = self.id.clone();
        let record = self.record.as_ref();
        let asked = self.place.clone();
        if !self.chief {
            popup = self.identity_items(popup);
        }
        if record.is_some() && self.elsewhere.is_none() && asked == Place::This {
            let open = (cx.global::<SharedStore>().0.read(cx).windows)
                .showing(&id, window.window_handle().window_id())
                .is_some();
            let (bench, shown, place) = (self.bench.clone(), id.clone(), asked.clone());
            popup = popup.item(
                PopupMenuItem::new(crate::fronts::window_choice(open))
                    .icon(Icon::Window)
                    .on_click(move |_, window, cx| {
                        let _ = bench.update(cx, |bench, cx| {
                            bench.open_agent_window(&shown, place.clone(), window, cx)
                        });
                    }),
            );
        }
        if let Some(pin) = self.pin_item().filter(|_| !under_header) {
            popup = popup.item(pin);
        }
        if record.is_some() && !self.chief {
            popup = popup.item(self.hire_item());
        }
        popup = crate::agents::tags::menu_item(
            popup,
            self.bench.clone(),
            asked.clone(),
            &id,
            self.own_tags.clone(),
            self.tags.clone(),
            window,
            cx,
        );
        popup = crate::agents::settled::menu_items(
            popup,
            self.bench.clone(),
            asked.clone(),
            &id,
            self.snoozed,
            self.settled,
            window,
            cx,
        );
        if self.asleep {
            let (row, place, local) = (id.clone(), asked, record.is_some());
            popup = popup.item(PopupMenuItem::new(t!("Resume")).icon(Icon::Run).on_click(
                self.on_bench(move |bench, cx| match local {
                    true => bench.open_agent(&row, cx),
                    false => {
                        Target::new(&bench.asks, place.clone()).call_typed::<call::ReopenAgent>(
                            AgentParams {
                                agent_id: row.clone(),
                            },
                        )
                    }
                }),
            ));
        } else if record.is_none_or(|agent| agent.resume_id.is_some()) {
            popup = popup.item(PopupMenuItem::new(t!("Sleep")).icon(Icon::Moon).on_click(
                self.on_bench({
                    let (id, place) = (id.clone(), asked);
                    move |bench, _| {
                        Target::new(&bench.asks, place.clone()).call_typed::<call::SleepAgent>(
                            AgentParams {
                                agent_id: id.clone(),
                            },
                        )
                    }
                }),
            ));
        }
        if let Some(agent) = record.filter(|agent| !agent.asleep && agent.resume_id.is_some()) {
            popup = popup.item(
                PopupMenuItem::new(if agent.keep_alive {
                    t!("Allow Auto-Sleep")
                } else {
                    t!("Keep Alive")
                })
                .icon(Icon::Coffee)
                .on_click({
                    let (id, keep_alive) = (id.clone(), !agent.keep_alive);
                    self.on_bench(move |bench, _| {
                        Target::here(&bench.asks).call_typed::<call::UpdateAgent>(
                            UpdateAgentParams::new(
                                id.clone(),
                                AgentPatch {
                                    keep_alive: Some(keep_alive),
                                    ..AgentPatch::default()
                                },
                            ),
                        )
                    })
                }),
            );
        }
        if record.is_some() && !(under_header && self.can_share) {
            let (bench, baton_agent) = (self.bench.clone(), id.clone());
            popup = popup.item(
                PopupMenuItem::new(t!("Hand off baton"))
                    .icon(Icon::HandOff)
                    .on_click(move |_, _, cx| {
                        let _ = bench.update(cx, |bench, cx| {
                            bench.create_baton(
                                &baton_agent,
                                sikemux_calls::baton::BatonReason::Manual,
                                false,
                                cx,
                            );
                        });
                    }),
            );
        }
        if record.is_some() {
            let (bench, moved) = (self.bench.clone(), id.clone());
            popup = popup.item(
                PopupMenuItem::new(t!("Move to Project…"))
                    .icon(Icon::Folder)
                    .disabled(!self.can_move)
                    .on_click(move |_, window, cx| {
                        let (bench, moved) = (bench.clone(), moved.clone());
                        window.defer(cx, move |window, cx| {
                            let _ = bench
                                .update(cx, |bench, cx| bench.pick_project_for(&moved, window, cx));
                        });
                    }),
            );
        }
        if record.is_some_and(|agent| agent.worktree.is_some()) {
            let (bench, removed) = (self.bench.clone(), id.clone());
            popup = popup.separator().item(
                PopupMenuItem::new(t!("Remove worktree…"))
                    .icon(Icon::Trash)
                    .on_click(move |_, window, cx| {
                        let _ = bench
                            .update(cx, |bench, cx| bench.remove_worktree(&removed, window, cx));
                    }),
            );
        }
        let Some(agent) = record else {
            let row = self.elsewhere.clone();
            return popup.separator().item(
                PopupMenuItem::new(t!("End {name}", name = self.called()))
                    .icon(Icon::Close)
                    .on_click(self.on_bench(move |bench, cx| {
                        if let Some(row) = &row {
                            bench.close_elsewhere(row, cx);
                        }
                    })),
            );
        };
        popup = popup.separator();
        if !under_header {
            popup = popup.item(
                PopupMenuItem::new(t!("End {name}", name = self.called()))
                    .icon(Icon::Close)
                    .on_click(self.on_bench({
                        let id = id.clone();
                        move |bench, cx| bench.close_agents(vec![id.clone()], cx)
                    })),
            );
        }
        popup = popup.item(
            PopupMenuItem::new(t!("End Others"))
                .icon(Icon::Close)
                .disabled(self.others.is_empty())
                .on_click(self.on_bench({
                    let others = self.others.clone();
                    move |bench, cx| bench.close_agents(others.clone(), cx)
                })),
        );
        if self.can_skip_permissions {
            let yolo = agent.permission_mode == PermissionMode::Bypass;
            let mode = if yolo {
                PermissionMode::WorkspaceWrite
            } else {
                PermissionMode::Bypass
            };
            popup = popup.separator().item(
                PopupMenuItem::new(if yolo {
                    t!("Disable YOLO Mode")
                } else {
                    t!("Enable YOLO Mode")
                })
                .icon(if yolo { Icon::Lock } else { Icon::BoltFill })
                .on_click(self.on_bench({
                    let id = id.clone();
                    move |bench, cx| bench.switch_mode(&id, mode, cx)
                })),
            );
        }
        popup = popup.separator();
        if self.can_share && !under_header {
            let (bench, shared) = (self.bench.clone(), id.clone());
            popup = popup.item(
                PopupMenuItem::new(t!("Share Read-Only…"))
                    .icon(Icon::Share)
                    .on_click(move |_, window, cx| {
                        let (bench, shared) = (bench.clone(), shared.clone());
                        window.defer(cx, move |window, cx| {
                            let _ =
                                bench.update(cx, |bench, cx| bench.open_share(&shared, window, cx));
                        });
                    }),
            );
        }
        let link = self.link.clone();
        popup.item(
            PopupMenuItem::new(t!("Copy Link"))
                .icon(Icon::Link)
                .disabled(link.is_none())
                .on_click(move |_, window, cx| {
                    if let Some(link) = &link {
                        cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                        window.push_notification(toast::success(t!("Copied link")), cx);
                    }
                }),
        )
    }

    /// What it is called and how it looks, which a chief takes from its seat instead.
    fn identity_items(&self, mut popup: PopupMenu) -> PopupMenu {
        let (bench, renamed, name, place) = (
            self.bench.clone(),
            self.id.clone(),
            self.name.clone().unwrap_or_default(),
            self.place.clone(),
        );
        popup = popup.item(
            PopupMenuItem::new(t!("Rename…"))
                .icon(Icon::Pencil)
                .on_click(move |_, _, cx| {
                    let (renamed, name, place) = (renamed.clone(), name.clone(), place.clone());
                    let _ = bench.update(cx, |bench, cx| {
                        bench.prompt(
                            t!("Rename agent"),
                            name.clone(),
                            move |bench, typed, _, _| {
                                if !typed.is_empty() && typed != name {
                                    Target::new(&bench.asks, place.clone())
                                        .call_typed::<call::RenameAgent>(RenameAgentParams {
                                            agent_id: renamed.clone(),
                                            name: typed,
                                        });
                                }
                            },
                            cx,
                        )
                    });
                }),
        );
        let (bench, retitled, title, in_front, place) = (
            self.bench.clone(),
            self.id.clone(),
            self.title.clone(),
            self.in_front,
            self.place.clone(),
        );
        popup = popup.item(
            PopupMenuItem::new(t!("Edit Title…"))
                .icon(Icon::Pencil)
                .on_click(move |_, window, cx| {
                    let (bench, retitled, title) = (bench.clone(), retitled.clone(), title.clone());
                    let place = place.clone();
                    if in_front {
                        window.defer(cx, move |window, cx| {
                            let _ = bench.update(cx, |bench, cx| {
                                bench.retitle(&retitled, false, window, cx)
                            });
                        });
                        return;
                    }
                    let _ = bench.update(cx, |bench, cx| {
                        bench.prompt(
                            t!("Edit title"),
                            title.clone(),
                            move |bench, typed, _, _| {
                                if !typed.is_empty() && typed != title {
                                    Target::new(&bench.asks, place.clone())
                                        .call_typed::<call::UpdateAgent>(UpdateAgentParams::new(
                                            retitled.clone(),
                                            AgentPatch {
                                                title: Some(typed),
                                                renamed: Some(true),
                                                ..AgentPatch::default()
                                            },
                                        ));
                                }
                            },
                            cx,
                        )
                    });
                }),
        );
        if self.faces_on && self.record.is_some() {
            let (bench, picked) = (self.bench.clone(), self.id.clone());
            popup = popup.item(
                PopupMenuItem::new(t!("Change Buddy…"))
                    .icon(Icon::User)
                    .on_click(move |_, _, cx| {
                        let _ = bench.update(cx, |bench, cx| bench.open_buddy_picker(&picked, cx));
                    }),
            );
        }
        popup
    }

    /// Pins the chat to the rail, or takes its pin away; none for a chat not started yet.
    fn pin_item(&self) -> Option<PopupMenuItem> {
        let agent = self.record.as_ref()?;
        let pin = PinnedChat {
            provider: agent.provider.clone(),
            session_id: agent.resume_id.clone()?,
            title: agent.title.clone(),
            project: agent.cwd.clone(),
        };
        let is_pin =
            |kept: &PinnedChat| kept.provider == pin.provider && kept.session_id == pin.session_id;
        let pinned = self.pinned.iter().any(is_pin);
        let mut chats: Vec<PinnedChat> = (self.pinned.iter())
            .filter(|kept| !is_pin(kept))
            .cloned()
            .collect();
        if !pinned {
            chats.push(pin.clone());
        }
        let (label, icon) = match pinned {
            true => (t!("Unpin from the rail"), Icon::PinOff),
            false => (t!("Pin to the rail"), Icon::Pin),
        };
        Some(
            PopupMenuItem::new(label)
                .icon(icon)
                .on_click(self.on_bench(move |bench, _| {
                    Target::here(&bench.asks).call_typed::<call::SetPinnedChats>(PinnedParams {
                        chats: chats.clone(),
                    })
                })),
        )
    }

    /// `@name`, or its title when it has none.
    fn called(&self) -> String {
        (self.name.as_ref()).map_or_else(|| self.title.clone(), |name| format!("@{name}"))
    }

    /// "Hire…": asks for the role's name and what it covers, as "Marketer: reach and growth".
    fn hire_item(&self) -> PopupMenuItem {
        let (bench, hired) = (self.bench.clone(), self.id.clone());
        let name = self.name.clone().unwrap_or_default();
        PopupMenuItem::new(t!("Hire…"))
            .icon(Icon::Briefcase)
            .on_click(move |_, _, cx| {
                let (hired, initial) = (hired.clone(), format!("{name}: "));
                let _ = bench.update(cx, |bench, cx| {
                    bench.prompt(
                        t!("Hire for a standing role, as Role: what it covers"),
                        initial,
                        move |bench, typed, window, cx| {
                            let Some((name, role)) = typed.split_once(':') else {
                                window.push_notification(
                                    toast::error(t!(
                                        "Write the role's name, a colon, then what it covers"
                                    )),
                                    cx,
                                );
                                return;
                            };
                            let (name, role) = (name.trim(), role.trim());
                            if name.is_empty() || role.is_empty() {
                                return;
                            }
                            Target::here(&bench.asks).call_typed::<call::HireAgent>(
                                HireAgentParams {
                                    agent_id: hired.clone(),
                                    name: name.trim_start_matches('@').to_owned(),
                                    role: role.to_owned(),
                                },
                            );
                        },
                        cx,
                    )
                });
            })
    }

    /// A menu item's click that works on the bench.
    fn on_bench(
        &self,
        work: impl Fn(&mut Workbench, &mut Context<Workbench>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let bench = self.bench.clone();
        move |_, _, cx| {
            let _ = bench.update(cx, |bench, cx| work(bench, cx));
        }
    }
}
