//! Central `Place`-keyed application store for `sikemux-tui`.

pub mod chat;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ratatui::layout::Rect;
use sikemux_calls::hosts::HostRow;
use sikemux_calls::worktree::WorktreeReview;
use sikemux_corekit::wall_clock::{calendar, Zone};
use sikemux_git::diff::DiffRow;
use sikemux_git::status::GitStatus;
use sikemux_view::calls::{CallState, PersonCall};
use sikemux_view::device::{DeviceView, RecentInfo};
use sikemux_view::inbox::AgentShown;
use sikemux_view::layout::{Pane, PaneKind};
use sikemux_view::owners::Owners;
use sikemux_view::theme::{Palette, ThemeSummary};
use sikemux_view::workspace::{AgentFace, ProjectInfo, SpaceInfo};
use sikemux_wire::protocol::{Attention, ChatInfo};

use crate::composer::{Composer, MentionCandidate, MentionKind};
use crate::graphics::GraphicsEngine;
use crate::place::Place;
use crate::store::chat::ChatStore;
use crate::terminal::TerminalCaps;
use crate::theme::TuiTheme;

/// Breakpoints for the 3-width responsive layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutTier {
    /// `< 85` cols (e.g. 60-col split or phone SSH).
    Narrow,
    /// `85..130` cols (e.g. 100-col standard terminal).
    Medium,
    /// `>= 130` cols (e.g. 160-col wide workstation).
    Wide,
}

impl LayoutTier {
    pub fn of_width(width: u16) -> Self {
        if width >= 130 {
            Self::Wide
        } else if width >= 85 {
            Self::Medium
        } else {
            Self::Narrow
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusPane {
    LeftRail,
    Transcript,
    Ask,
    #[default]
    Composer,
    RightRail,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RightTab {
    #[default]
    Agents,
    Files,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NarrowTab {
    Projects,
    #[default]
    Chat,
    Agents,
    Files,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectChildKind {
    Agents,
    Changes,
    Asks,
}

/// One selectable row in the Left Workspace Rail (`HOSTS` + collapsible `PROJECTS` tree).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeftRow {
    HostsHeader,
    ThisHost,
    LinkedHost {
        index: usize,
    },
    ProjectsHeader,
    Project {
        project_id: String,
    },
    ProjectChild {
        project_id: String,
        kind: ProjectChildKind,
    },
}

/// One selectable row in the Right Rail `AGENTS` tab (active agent, pinned chat, or recent chat).
#[derive(Clone, Debug)]
pub enum RightAgentRow {
    Agent {
        agent: Box<AgentShown>,
        depth: usize,
        ask_count: usize,
    },
    Pinned {
        recent: RecentInfo,
    },
    Recent {
        recent: RecentInfo,
    },
}

/// Interactive pane and control rectangles recorded each frame for mouse hit-testing.
#[derive(Clone, Debug, Default)]
pub struct UiRects {
    pub left_rail: Rect,
    pub left_row_indices: Vec<Option<usize>>,
    pub right_rail: Rect,
    pub right_tab_agents: Rect,
    pub right_tab_files: Rect,
    pub scope_project_pill: Rect,
    pub scope_all_pill: Rect,
    pub agents_list_area: Rect,
    pub agents_row_indices: Vec<Option<usize>>,
    pub files_list_area: Rect,
    pub files_row_indices: Vec<Option<usize>>,
    pub center_transcript: Rect,
    pub composer_area: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting { socket: String },
    Connected { version: String, socket: String },
    Reconnecting { socket: String, reason: String },
}

#[derive(Clone, Debug)]
pub enum Overlay {
    None,
    Help,
    NewChat {
        project_idx: usize,
        launcher_idx: usize,
        model_idx: usize,
        field: usize,
    },
    QuickSwitch {
        query: String,
        selected: usize,
    },
    ThemePicker {
        selected: usize,
    },
    FindInChat {
        query: String,
    },
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    pub is_error: bool,
    pub until: Instant,
}

/// State belonging to one Sikemux host (`Place::This` in v0; linked hosts in Phase 2).
pub struct PlaceState {
    pub connection: ConnectionState,
    pub device_view: Option<DeviceView>,
    pub active_agent: Option<String>,
    pub active_project: Option<String>,
    pub project_active_agent: HashMap<String, String>,
    pub chats: HashMap<String, ChatStore>,
    pub git_repo: Option<String>,
    pub git_status: Option<GitStatus>,
    pub selected_file: Option<String>,
    pub file_diff: Vec<DiffRow>,
    pub diff_scroll: usize,
    pub change_owners: Option<Owners>,
    pub agent_review: Option<WorktreeReview>,
    pub hosts: Vec<HostRow>,
    pub hosts_error: Option<String>,
    pub themes: Vec<ThemeSummary>,
    pub project_entries: Vec<String>,
}

impl Default for PlaceState {
    fn default() -> Self {
        Self {
            connection: ConnectionState::Connecting {
                socket: String::new(),
            },
            device_view: None,
            active_agent: None,
            active_project: None,
            project_active_agent: HashMap::new(),
            chats: HashMap::new(),
            git_repo: None,
            git_status: None,
            selected_file: None,
            file_diff: Vec::new(),
            diff_scroll: 0,
            change_owners: None,
            agent_review: None,
            hosts: Vec::new(),
            hosts_error: None,
            themes: Vec::new(),
            project_entries: Vec::new(),
        }
    }
}

pub struct AppState {
    pub caps: TerminalCaps,
    pub theme: TuiTheme,
    pub graphics: GraphicsEngine,
    pub places: BTreeMap<Place, PlaceState>,
    pub active_place: Place,
    pub focus: FocusPane,
    pub right_tab: RightTab,
    pub narrow_tab: NarrowTab,
    pub all_projects: bool,
    pub hosts_collapsed: bool,
    pub projects_collapsed: bool,
    pub left_selected: usize,
    pub agent_selected: usize,
    pub file_selected: usize,
    pub ask_option_selected: usize,
    pub composer: Composer,
    pub overlay: Overlay,
    pub toast: Option<Toast>,
    pub should_quit: bool,
    pub last_transcript_heights: Vec<(String, usize)>,
    pub last_transcript_viewport: usize,
    pub last_size: (u16, u16),
    pub ui_rects: UiRects,
    pub now_override_ms: Option<u64>,
    /// Clock times read in UTC rather than this host's zone, so a fixture draws the same anywhere.
    pub clock_utc: bool,
}

impl AppState {
    pub fn new(caps: TerminalCaps) -> Self {
        let theme = TuiTheme::default_aura_noir(caps.no_color, caps.dark_background);
        let graphics = GraphicsEngine::new(caps.kitty_graphics, caps.cell_metrics);
        let mut places = BTreeMap::new();
        places.insert(Place::This, PlaceState::default());
        Self {
            caps,
            theme,
            graphics,
            places,
            active_place: Place::This,
            focus: FocusPane::Composer,
            right_tab: RightTab::Agents,
            narrow_tab: NarrowTab::Chat,
            all_projects: false,
            hosts_collapsed: false,
            projects_collapsed: false,
            left_selected: 0,
            agent_selected: 0,
            file_selected: 0,
            ask_option_selected: 0,
            composer: Composer::new(),
            overlay: Overlay::None,
            toast: None,
            should_quit: false,
            last_transcript_heights: Vec::new(),
            last_transcript_viewport: 20,
            last_size: (120, 36),
            ui_rects: UiRects::default(),
            now_override_ms: None,
            clock_utc: false,
        }
    }

    pub fn place(&self) -> &PlaceState {
        self.places.get(&self.active_place).unwrap_or_else(|| {
            static EMPTY: std::sync::OnceLock<PlaceState> = std::sync::OnceLock::new();
            EMPTY.get_or_init(PlaceState::default)
        })
    }

    pub fn place_mut(&mut self) -> &mut PlaceState {
        self.places.entry(self.active_place.clone()).or_default()
    }

    pub fn place_for_mut(&mut self, place: &Place) -> &mut PlaceState {
        self.places.entry(place.clone()).or_default()
    }

    pub fn apply_palette(&mut self, palette: &Palette) {
        self.theme = TuiTheme::from_palette(palette, self.caps.no_color, self.caps.dark_background);
    }

    pub fn show_toast(&mut self, text: impl Into<String>, is_error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            is_error,
            until: Instant::now() + Duration::from_secs(3),
        });
    }

    pub fn active_toast(&self) -> Option<&Toast> {
        self.toast.as_ref().filter(|t| Instant::now() < t.until)
    }

    pub fn device_view(&self) -> Option<&DeviceView> {
        self.place().device_view.as_ref()
    }

    pub fn agent_face<'a>(&'a self, agent: &'a AgentShown) -> Option<&'a AgentFace> {
        if let Some(face) = agent.face.as_ref() {
            return Some(face);
        }
        self.device_view()?
            .workspace
            .agents
            .iter()
            .find(|a| a.id == agent.agent_id)
            .and_then(|a| a.face.as_ref())
    }

    pub fn active_chat(&self) -> Option<&ChatStore> {
        let id = self.place().active_agent.as_deref()?;
        self.place().chats.get(id)
    }

    pub fn active_chat_mut(&mut self) -> Option<&mut ChatStore> {
        let id = self.place().active_agent.clone()?;
        self.place_mut().chats.get_mut(&id)
    }

    pub fn active_chat_info(&self) -> Option<&ChatInfo> {
        let id = self.place().active_agent.as_deref()?;
        self.device_view()?.chats.iter().find(|c| c.agent_id == id)
    }

    pub fn active_agent_shown(&self) -> Option<&AgentShown> {
        self.agent_shown(self.place().active_agent.as_deref()?)
    }

    pub fn agent_shown(&self, id: &str) -> Option<&AgentShown> {
        let view = self.device_view()?;
        view.inbox
            .agents
            .iter()
            .chain(view.inbox.kept.iter())
            .find(|a| a.agent_id == id)
    }

    pub fn active_agent_busy(&self) -> bool {
        if let Some(chat) = self.active_chat() {
            if chat.view.head.running {
                return true;
            }
        }
        self.active_chat_info().is_some_and(|c| c.running)
            || self.active_agent_shown().is_some_and(|a| a.busy)
    }

    pub fn now_ms(&self) -> u64 {
        self.now_override_ms.unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0)
        })
    }

    /// Formats relative age matching `app/src/ui/time.rs` (`now`, `5m`, `3h`, `4d`, `2mo`, `1y`).
    /// The time of day at `at_ms`, as `15:19`.
    pub fn clock_time(&self, at_ms: u64) -> String {
        let zone = if self.clock_utc {
            Zone::Utc
        } else {
            Zone::Host
        };
        calendar(at_ms, zone)
            .map(|at| format!("{:02}:{:02}", at.tm_hour, at.tm_min))
            .unwrap_or_default()
    }

    pub fn format_age(&self, at_ms: u64) -> String {
        let seconds = self.now_ms().saturating_sub(at_ms) / 1000;
        match seconds {
            0..60 => "now".to_owned(),
            60..3600 => format!("{}m", seconds / 60),
            3600..86_400 => format!("{}h", seconds / 3600),
            86_400..2_592_000 => format!("{}d", seconds / 86_400),
            2_592_000..31_536_000 => format!("{}mo", seconds / 2_592_000),
            _ => format!("{}y", seconds / 31_536_000),
        }
    }

    /// Spaces available in the current host's workspace.
    pub fn spaces(&self) -> &[SpaceInfo] {
        self.device_view()
            .map(|v| v.workspace.spaces.as_slice())
            .unwrap_or(&[])
    }

    /// Visible projects (excluding internal `space_home` folders).
    pub fn visible_projects(&self) -> Vec<&ProjectInfo> {
        let Some(view) = self.device_view() else {
            return Vec::new();
        };
        view.workspace
            .projects
            .iter()
            .filter(|p| !p.space_home)
            .collect()
    }

    pub fn active_project_info(&self) -> Option<&ProjectInfo> {
        let pid = self.place().active_project.as_deref()?;
        self.device_view()?
            .workspace
            .projects
            .iter()
            .find(|p| p.id == pid)
    }

    pub fn active_project_name(&self) -> String {
        self.active_project_info()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Workspace".to_owned())
    }

    pub fn total_local_agents(&self) -> usize {
        self.device_view()
            .map(|v| v.inbox.agents.len().saturating_add(v.inbox.kept.len()))
            .unwrap_or(0)
    }

    pub fn project_agent_count(&self, project_id: &str) -> usize {
        let Some(view) = self.device_view() else {
            return 0;
        };
        view.inbox
            .agents
            .iter()
            .chain(view.inbox.kept.iter())
            .filter(|a| a.project.as_deref() == Some(project_id))
            .count()
    }

    pub fn project_open_asks(&self, project_id: &str) -> usize {
        let Some(view) = self.device_view() else {
            return 0;
        };
        let calls = view
            .calls
            .iter()
            .filter(|c| c.state == CallState::Open && !c.snoozed() && c.project == project_id)
            .count();
        let perms = view
            .attentions
            .iter()
            .filter(|a| {
                view.inbox
                    .agents
                    .iter()
                    .chain(view.inbox.kept.iter())
                    .any(|ag| {
                        ag.agent_id == a.agent_id && ag.project.as_deref() == Some(project_id)
                    })
            })
            .count();
        calls.saturating_add(perms)
    }

    /// Flattened selectable rows for the Left Workspace Rail (`HOSTS` + collapsible `PROJECTS` tree).
    pub fn left_rows(&self) -> Vec<LeftRow> {
        let mut rows = Vec::new();
        rows.push(LeftRow::HostsHeader);
        if !self.hosts_collapsed {
            rows.push(LeftRow::ThisHost);
            for idx in 0..self.place().hosts.len() {
                rows.push(LeftRow::LinkedHost { index: idx });
            }
        }
        rows.push(LeftRow::ProjectsHeader);
        if !self.projects_collapsed {
            let active = self.place().active_project.as_deref();
            for project in self.visible_projects() {
                rows.push(LeftRow::Project {
                    project_id: project.id.clone(),
                });
                if active == Some(project.id.as_str()) {
                    rows.push(LeftRow::ProjectChild {
                        project_id: project.id.clone(),
                        kind: ProjectChildKind::Agents,
                    });
                    rows.push(LeftRow::ProjectChild {
                        project_id: project.id.clone(),
                        kind: ProjectChildKind::Changes,
                    });
                    if self.project_open_asks(&project.id) > 0 || project.calls > 0 {
                        rows.push(LeftRow::ProjectChild {
                            project_id: project.id.clone(),
                            kind: ProjectChildKind::Asks,
                        });
                    }
                }
            }
        }
        rows
    }

    /// Builds the Right Rail `AGENTS` tab rows mirroring the Mac GUI:
    /// `@Chief` first, then active agents with subagent tree nesting, then `PINNED`, then `RECENT`.
    pub fn right_agent_rows(&self) -> Vec<RightAgentRow> {
        let Some(view) = self.device_view() else {
            return Vec::new();
        };
        let active_proj = self.place().active_project.as_deref();
        let in_scope = |project: Option<&str>| -> bool {
            if self.all_projects {
                true
            } else {
                match active_proj {
                    Some(pid) => project == Some(pid),
                    None => true,
                }
            }
        };

        let open_calls_for = |agent_id: &str| -> usize {
            let calls = view
                .calls
                .iter()
                .filter(|c| {
                    c.state == CallState::Open
                        && !c.snoozed()
                        && (c.asker.agent_id == agent_id
                            || c.shown_in.iter().any(|s| s == agent_id))
                })
                .count();
            let perms = view
                .attentions
                .iter()
                .filter(|a| a.agent_id == agent_id)
                .count();
            calls.saturating_add(perms)
        };

        let agents: Vec<&AgentShown> = view
            .inbox
            .agents
            .iter()
            .chain(view.inbox.kept.iter())
            .filter(|a| in_scope(a.project.as_deref()))
            .collect();

        let id_set: HashSet<&str> = agents.iter().map(|a| a.agent_id.as_str()).collect();
        let mut children_by_lead: HashMap<&str, Vec<&AgentShown>> = HashMap::new();
        let mut chiefs: Vec<&AgentShown> = Vec::new();
        let mut others: Vec<&AgentShown> = Vec::new();

        for agent in &agents {
            if let Some(lead) = agent.lead.as_deref() {
                if id_set.contains(lead) && lead != agent.agent_id {
                    children_by_lead.entry(lead).or_default().push(agent);
                    continue;
                }
            }
            if agent.chief {
                chiefs.push(agent);
            } else {
                others.push(agent);
            }
        }

        let mut rows = Vec::new();
        for root in chiefs.into_iter().chain(others) {
            push_agent_tree(root, 0, &children_by_lead, &open_calls_for, &mut rows);
        }

        // Pinned chats (ordered by `workspace.pinned`, matching Mac GUI)
        let pin_order = &view.workspace.pinned;
        let mut pinned_recent: Vec<&RecentInfo> = view
            .recent
            .iter()
            .filter(|r| r.pinned && r.agent_id.is_none() && in_scope(Some(r.project.as_str())))
            .collect();
        pinned_recent.sort_by_key(|r| {
            pin_order
                .iter()
                .position(|k| k.provider == r.provider && k.session_id == r.id)
                .unwrap_or(usize::MAX)
        });
        for recent in pinned_recent.into_iter().take(8) {
            rows.push(RightAgentRow::Pinned {
                recent: recent.clone(),
            });
        }

        // Recent saved chats (not currently open and not pinned), newest first
        let mut unpinned_recent: Vec<&RecentInfo> = view
            .recent
            .iter()
            .filter(|r| !r.pinned && r.agent_id.is_none() && in_scope(Some(r.project.as_str())))
            .collect();
        unpinned_recent.sort_by_key(|a| std::cmp::Reverse(a.active_at));
        for recent in unpinned_recent.into_iter().take(12) {
            rows.push(RightAgentRow::Recent {
                recent: recent.clone(),
            });
        }

        rows
    }

    /// Count of open agents currently in scope (for the `AGENTS (N)` tab badge).
    pub fn scoped_agent_count(&self) -> usize {
        if self.all_projects {
            self.total_local_agents()
        } else if let Some(pid) = self.place().active_project.as_deref() {
            self.project_agent_count(pid)
        } else {
            self.total_local_agents()
        }
    }

    /// Open `PersonCall`s visible for the currently active agent.
    pub fn active_calls(&self) -> Vec<&PersonCall> {
        let Some(view) = self.device_view() else {
            return Vec::new();
        };
        let agent_id = self.place().active_agent.as_deref();
        view.calls
            .iter()
            .filter(|c| c.state == CallState::Open && !c.snoozed())
            .filter(|c| {
                agent_id
                    .is_none_or(|id| c.asker.agent_id == id || c.shown_in.iter().any(|s| s == id))
            })
            .collect()
    }

    /// Total open asks + permissions across the current host.
    pub fn total_open_asks(&self) -> usize {
        let Some(view) = self.device_view() else {
            return 0;
        };
        let calls = view
            .calls
            .iter()
            .filter(|c| c.state == CallState::Open && !c.snoozed())
            .count();
        calls.saturating_add(view.attentions.len())
    }

    /// Open tool permission prompts for the active agent.
    pub fn active_attentions(&self) -> Vec<&Attention> {
        let Some(view) = self.device_view() else {
            return Vec::new();
        };
        let Some(agent_id) = self.place().active_agent.as_deref() else {
            return Vec::new();
        };
        view.attentions
            .iter()
            .filter(|a| a.agent_id == agent_id)
            .collect()
    }

    /// Mention autocomplete candidates matching `@query` (agents first, then project files).
    pub fn mention_candidates(&self, query: &str) -> Vec<MentionCandidate> {
        let needle = query.to_ascii_lowercase();
        let mut out = Vec::new();
        if let Some(view) = self.device_view() {
            for agent in view.inbox.agents.iter().chain(view.inbox.kept.iter()) {
                let raw_name = agent.name.as_deref().unwrap_or(agent.title.as_str());
                let label = if raw_name.starts_with('@') {
                    raw_name.to_owned()
                } else {
                    format!("@{raw_name}")
                };
                if needle.is_empty()
                    || label.to_ascii_lowercase().contains(&needle)
                    || agent.title.to_ascii_lowercase().contains(&needle)
                {
                    out.push(MentionCandidate {
                        label,
                        subtitle: format!("{} · {}", agent.cli, agent.label),
                        kind: MentionKind::Agent {
                            agent_id: agent.agent_id.clone(),
                        },
                    });
                }
                if out.len() >= 6 {
                    break;
                }
            }
        }
        for entry in &self.place().project_entries {
            if out.len() >= 8 {
                break;
            }
            if needle.is_empty() || entry.to_ascii_lowercase().contains(&needle) {
                out.push(MentionCandidate {
                    label: format!("@{entry}"),
                    subtitle: "file".to_owned(),
                    kind: MentionKind::File {
                        path: entry.clone(),
                    },
                });
            }
        }
        out
    }

    pub fn active_project_path(&self) -> Option<String> {
        if let Some(pid) = self.place().active_project.as_deref() {
            if let Some(p) = self
                .device_view()
                .and_then(|v| v.workspace.projects.iter().find(|p| p.id == pid))
            {
                return Some(p.path.to_string_lossy().into_owned());
            }
        }
        if let Some(agent) = self.active_agent_shown() {
            if let Some(pid) = agent.project.as_deref() {
                if let Some(p) = self
                    .device_view()
                    .and_then(|v| v.workspace.projects.iter().find(|p| p.id == pid))
                {
                    return Some(p.path.to_string_lossy().into_owned());
                }
            }
        }
        self.device_view()
            .and_then(|v| v.workspace.projects.iter().find(|p| !p.space_home))
            .map(|p| p.path.to_string_lossy().into_owned())
    }

    pub fn toggle_all_projects(&mut self) {
        self.all_projects = !self.all_projects;
        self.sync_agent_selected();
    }

    /// Saves the currently active agent as the remembered agent for its owning project.
    pub fn remember_active_agent(&mut self) {
        let Some(agent_id) = self.place().active_agent.clone() else {
            return;
        };
        let project_id = self
            .agent_shown(&agent_id)
            .and_then(|a| a.project.clone())
            .or_else(|| self.place().active_project.clone());
        if let Some(pid) = project_id {
            self.place_mut().project_active_agent.insert(pid, agent_id);
        }
    }

    /// Picks the agent to focus for `project_id`: remembered in this session, else the core's
    /// active tab for the project, else `@Chief`, else the project's first open agent.
    pub fn pick_project_agent(&self, project_id: &str) -> Option<String> {
        let view = self.device_view()?;
        let remembered = self
            .place()
            .project_active_agent
            .get(project_id)
            .map(String::as_str);
        pick_project_agent_from_view(view, project_id, remembered)
    }

    /// Moves the right-rail cursor to the currently active agent row when visible.
    pub fn sync_agent_selected(&mut self) {
        let Some(active_id) = self.place().active_agent.as_deref() else {
            self.agent_selected = 0;
            return;
        };
        let pos = self.right_agent_rows().iter().position(
            |row| matches!(row, RightAgentRow::Agent { agent, .. } if agent.agent_id == active_id),
        );
        self.agent_selected = pos.unwrap_or(0);
    }

    /// Applies an incoming `DeviceView` snapshot and selects a sensible default project and agent
    /// when none is chosen yet.
    pub fn on_device_view(&mut self, place: Place, view: DeviceView) -> Option<String> {
        let auto_selected = {
            let state = self.place_for_mut(&place);

            let active_proj_missing = state.active_project.as_deref().is_none_or(|pid| {
                !view
                    .workspace
                    .projects
                    .iter()
                    .any(|p| !p.space_home && p.id == pid)
            });
            if active_proj_missing {
                let first_proj = view
                    .layout
                    .active_project
                    .as_deref()
                    .filter(|pid| {
                        view.workspace
                            .projects
                            .iter()
                            .any(|p| !p.space_home && p.id == *pid)
                    })
                    .map(str::to_owned)
                    .or_else(|| {
                        view.workspace
                            .projects
                            .iter()
                            .find(|p| !p.space_home && p.agents > 0)
                            .or_else(|| view.workspace.projects.iter().find(|p| !p.space_home))
                            .map(|p| p.id.clone())
                    });
                if first_proj.is_some() || state.active_project.is_none() {
                    state.active_project = first_proj;
                }
            }

            let active_open_agent = state.active_agent.as_deref().and_then(|id| {
                view.inbox
                    .agents
                    .iter()
                    .chain(view.inbox.kept.iter())
                    .find(|a| a.agent_id == id)
            });
            let picked = if let Some(agent) = active_open_agent {
                if let Some(pid) = agent.project.clone() {
                    state
                        .project_active_agent
                        .insert(pid, agent.agent_id.clone());
                }
                None
            } else {
                let active_proj = state.active_project.clone();
                let pick = match active_proj.as_deref() {
                    Some(pid) => {
                        let remembered = state.project_active_agent.get(pid).map(String::as_str);
                        pick_project_agent_from_view(&view, pid, remembered)
                    }
                    None => view
                        .inbox
                        .agents
                        .first()
                        .or_else(|| view.inbox.kept.first())
                        .map(|a| a.agent_id.clone()),
                };
                state.active_agent = pick.clone();
                if let (Some(pid), Some(id)) = (active_proj, pick.as_ref()) {
                    state.project_active_agent.insert(pid, id.clone());
                }
                pick
            };
            state.device_view = Some(view);
            picked
        };

        auto_selected
    }
}

fn pane_agent_id(pane: &Pane) -> Option<&str> {
    match pane {
        Pane::View {
            kind: PaneKind::Agent,
            target,
            ..
        } => Some(target.as_str()),
        Pane::View { .. } => None,
        Pane::Split { panes, .. } => panes.iter().find_map(pane_agent_id),
    }
}

fn layout_project_agent<'a>(view: &'a DeviceView, project_id: &str) -> Option<&'a str> {
    let strip = view.layout.projects.get(project_id)?;
    let active_tab = strip
        .active
        .as_deref()
        .and_then(|id| strip.tabs.iter().find(|tab| tab.id == id));
    active_tab
        .and_then(|tab| pane_agent_id(&tab.pane))
        .or_else(|| strip.tabs.iter().find_map(|tab| pane_agent_id(&tab.pane)))
}

fn pick_project_agent_from_view(
    view: &DeviceView,
    project_id: &str,
    remembered: Option<&str>,
) -> Option<String> {
    let open_in_project = |id: &str| {
        view.inbox
            .agents
            .iter()
            .chain(view.inbox.kept.iter())
            .any(|a| a.agent_id == id && a.project.as_deref() == Some(project_id))
    };

    if let Some(id) = remembered.filter(|id| open_in_project(id)) {
        return Some(id.to_owned());
    }
    if let Some(id) = layout_project_agent(view, project_id).filter(|id| open_in_project(id)) {
        return Some(id.to_owned());
    }
    let mut in_project = view
        .inbox
        .agents
        .iter()
        .chain(view.inbox.kept.iter())
        .filter(|a| a.project.as_deref() == Some(project_id));
    let first = in_project.clone().next();
    in_project
        .find(|a| a.chief)
        .or(first)
        .map(|a| a.agent_id.clone())
}

fn push_agent_tree<'a>(
    agent: &'a AgentShown,
    depth: usize,
    children: &HashMap<&'a str, Vec<&'a AgentShown>>,
    open_calls_for: &impl Fn(&str) -> usize,
    out: &mut Vec<RightAgentRow>,
) {
    out.push(RightAgentRow::Agent {
        agent: Box::new(agent.clone()),
        depth,
        ask_count: open_calls_for(&agent.agent_id),
    });
    if depth >= 3 {
        return;
    }
    if let Some(kids) = children.get(agent.agent_id.as_str()) {
        for kid in kids {
            push_agent_tree(kid, depth + 1, children, open_calls_for, out);
        }
    }
}
