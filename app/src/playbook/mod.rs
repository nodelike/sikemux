use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window,
};
use sikemux_calls::call;
use sikemux_calls::git::call as git_call;
use sikemux_calls::playbook::PlaybookParams;
use sikemux_calls::setup::SetupState;
use sikemux_calls::tasks::{
    ProjectConfigRead, ProjectParams, RemoveTaskParams, SetCheckParams, Source, TaskView,
};
use sikemux_calls::workspace::UpdateProjectParams;
use sikemux_tasks::config::{ConfigLoad, ProjectCheck, Stated};
use sikemux_view::git::DiscoveredRepo;
use sikemux_view::layout::{At, OpenTab, PaneKind};
use sikemux_view::playbook::Playbook;
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::workspace::ProjectInfo;

mod commands;
mod decisions;
mod layout;
mod memory;
mod new_trigger;
pub(crate) mod said;
mod schedules;
mod settings;
mod shared;
mod team;

pub(crate) use layout::{clickable_pill, quiet_word_pill};

pub(crate) use decisions::{overrule, reopen_card, undo_overrule};
pub(crate) use memory::{
    flip_kept_scope as flip_rule_scope, restore as restore_rule, undo_kept as undo_rule,
};

use self::decisions::DecisionFilter;
use self::memory::{DraftMemory, Inspector, MemoryScope};
use crate::icons::Icon;
use crate::settings::rows;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_SM, TEXT_XS,
};
use crate::toast;
use crate::ui::{self, Field, IconButton};
use crate::workbench::Workbench;

const COLUMN_WIDTH: f32 = 768.;
const WIDE_COLUMN: f32 = 860.;
const PAD_X: f32 = 32.;
const PAD_X_NARROW: f32 = 20.;
const GUTTER_BREAKPOINT: f32 = 780.;
/// Wide enough for every tab's full name on one line.
const ROWS_BREAKPOINT: f32 = 520.;
/// Wide enough for the name, the branch, every tab and the filter on one line.
const STRIP_BREAKPOINT: f32 = 920.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Memory,
    Decisions,
    Team,
    Schedules,
    Settings,
}

/// Each tab's name, and the shorter one a narrow pane has room for.
const TABS: [(Tab, &str, &str); 5] = [
    (Tab::Memory, n!("Rules & Memory"), n!("Rules")),
    (Tab::Decisions, n!("Decisions"), n!("Decisions")),
    (Tab::Team, n!("Team & Safety"), n!("Team")),
    (Tab::Schedules, n!("Schedules"), n!("Schedules")),
    (Tab::Settings, n!("Settings"), n!("Settings")),
];

pub struct PlaybookTab {
    tab: Tab,
    pane_width: Rc<Cell<f32>>,
    scroll: ScrollHandle,
    filter: Entity<InputState>,
    mem_scope: MemoryScope,
    mem_pinned_only: bool,
    mem_stale_only: bool,
    mem_inspector: Option<Inspector>,
    mem_editing: bool,
    mem_draft: DraftMemory,
    mem_editor: Entity<TextareaState>,
    revealed: HashSet<u64>,
    checking_stale: HashSet<u64>,
    dec_filter: DecisionFilter,
    open_decision: Option<(Option<u64>, u64)>,
    overruling_decision: Option<(Option<u64>, u64)>,
    overrule_input: Entity<InputState>,
    config: Option<ProjectConfigRead>,
    setup: Option<SetupState>,
    repos: Option<Vec<DiscoveredRepo>>,
    space: rows::Choice,
    spaces: SpaceOffer,
    check: Entity<InputState>,
    name: Entity<InputState>,
    /// The project's name as the field was last filled in with.
    name_was: String,
    /// The repositories of a project with none here are listed one by one.
    repos_shown: bool,
    new_trigger: Option<new_trigger::NewTrigger>,
    confirm_remove: bool,
    shared: shared::Shared,
    _inputs: Vec<Subscription>,
}

impl PlaybookTab {
    fn wide_gutter(&self) -> bool {
        self.pane_width.get() > GUTTER_BREAKPOINT
    }

    /// How wide the tabs and what is under them may grow.
    fn column(&self) -> f32 {
        let width = match self.wide_gutter() {
            true => WIDE_COLUMN,
            false => COLUMN_WIDTH,
        };
        width + PAD_X * 2.
    }

    fn pad_x(&self) -> f32 {
        match self.wide_rows() {
            true => PAD_X,
            false => PAD_X_NARROW,
        }
    }

    fn wide_rows(&self) -> bool {
        self.pane_width.get() > ROWS_BREAKPOINT
    }

    fn one_line_strip(&self) -> bool {
        self.pane_width.get() > STRIP_BREAKPOINT
    }
}

impl Workbench {
    pub(crate) fn open_rules(&mut self, cx: &mut Context<Self>) {
        if let Some(folder) = self
            .project()
            .map(|project| project.path.to_string_lossy().into_owned())
        {
            self.land_on_memory(&folder, cx);
        }
        self.open_playbook();
    }

    pub fn open_playbook(&self) {
        if let Some(project) = self.project().map(|project| project.id.clone()) {
            self.open_project_settings(&project);
        }
    }

    pub(crate) fn land_on_memory(&mut self, folder: &str, cx: &mut Context<Self>) {
        match self.project_settings.get_mut(folder) {
            Some(tab) => {
                tab.tab = Tab::Memory;
                tab.mem_scope = MemoryScope::Project;
                tab.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
                self.parts.redraw_stage(cx);
            }
            None => self.playbook_opens_on = Some((folder.to_owned(), Tab::Memory)),
        }
    }

    /// Opens the project on its Settings, where code that isn't on this host is fetched.
    pub(crate) fn open_repositories(&mut self, id: &str) {
        let Some(project) = self.projects().iter().find(|project| project.id == id) else {
            return;
        };
        let folder = project.path.to_string_lossy().into_owned();
        match self.project_settings.get_mut(&folder) {
            Some(tab) => tab.tab = Tab::Settings,
            None => self.playbook_opens_on = Some((folder, Tab::Settings)),
        }
        self.open_project_settings(id);
    }

    pub(crate) fn open_automation(
        &mut self,
        id: &str,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_playbook_tab(folder, window, cx);
        if let Some(settings) = self.project_settings.get_mut(folder) {
            settings.tab = Tab::Schedules;
        }
        self.open_project_settings(id);
        self.parts.redraw_stage(cx);
    }

    pub fn open_project_settings(&self, id: &str) {
        let Some(project) = self.projects().iter().find(|project| project.id == id) else {
            return;
        };
        self.open_in_front(OpenTab::new(
            At::project(&project.id),
            PaneKind::ProjectSettings,
            project.path.to_string_lossy(),
        ));
    }

    pub(crate) fn playbooks_moved(&self, cx: &mut Context<Self>) {
        let folders: Vec<String> = self.playbooks.keys().cloned().collect();
        for folder in folders {
            self.reload_playbook(&folder, cx);
        }
    }

    /// Takes the Playbook of the project whose folder moved from `old` to `new` along: what
    /// was read of it shows until it is read again, and its tab opens on the page it was on.
    pub(crate) fn playbook_moved(&mut self, old: &str, new: &str, cx: &mut Context<Self>) {
        if let Some(read) = self.playbooks.remove(old) {
            self.playbooks.insert(new.to_owned(), read);
            self.reload_playbook(new, cx);
        }
        if let Some(tab) = self.project_settings.remove(old) {
            self.playbook_opens_on = Some((new.to_owned(), tab.tab));
        }
    }

    pub(crate) fn playbook_of(&self, folder: &str) -> Option<&Playbook> {
        self.playbooks.get(folder).and_then(Option::as_ref)
    }

    pub(crate) fn want_playbook(&mut self, folder: &str, cx: &mut Context<Self>) {
        if self.playbooks.contains_key(folder) {
            return;
        }
        self.playbooks.insert(folder.to_owned(), None);
        self.reload_playbook(folder, cx);
    }

    pub(crate) fn project_at(&self, folder: &str) -> Option<&ProjectInfo> {
        self.projects()
            .iter()
            .find(|project| project.path == Path::new(folder))
    }

    pub(super) fn remove_task(&mut self, folder: &str, task: &TaskView, cx: &mut Context<Self>) {
        let (id, label) = (&task.id, &task.label);
        let body = match task.source {
            Source::Personal => t!("It comes out of .sikemux/tasks.json."),
            _ => t!("It comes out of sikemux.json; commit that to remove it for the team."),
        };
        let (folder, id) = (folder.to_owned(), id.to_owned());
        self.confirm(
            t!("Remove {label}?", label = label),
            body,
            t!("Remove"),
            true,
            move |bench, yes, _, _| {
                if yes {
                    bench
                        .target()
                        .call_typed::<call::RemoveTask>(RemoveTaskParams {
                            project: folder.clone(),
                            task_id: id.clone(),
                        });
                }
            },
            cx,
        );
    }

    pub(super) fn set_project_map<T>(
        &self,
        change: fn(BTreeMap<String, T>) -> PreferenceChange,
        mut map: BTreeMap<String, T>,
        folder: &str,
        value: Option<T>,
    ) {
        match value {
            Some(value) => map.insert(folder.to_owned(), value),
            None => map.remove(folder),
        };
        crate::settings::set(self, change(map));
    }

    pub(super) fn reload_playbook(&self, folder: &str, cx: &mut Context<Self>) {
        let asked = self
            .target()
            .request_typed::<call::Playbook>(PlaybookParams {
                project: folder.to_owned(),
            });
        let folder = folder.to_owned();
        cx.spawn(async move |bench, cx| {
            let playbook = match asked.await {
                Ok(playbook) => playbook,
                Err(error) => {
                    let _ = bench.update(cx, |bench, cx| {
                        bench.notify(
                            toast::error(t!(
                                "Could not load project settings: {error}",
                                error = error
                            )),
                            cx,
                        );
                    });
                    return;
                }
            };
            let _ = bench.update(cx, |bench, cx| {
                bench.playbooks.insert(folder.clone(), Some(playbook));
                bench.parts.redraw_stage(cx);
                bench.redraw_composers(cx);
                if bench.project_settings.contains_key(&folder) {
                    bench.reload_shared(&folder, cx);
                }
            });
        })
        .detach();
    }

    fn settings_of(&mut self, folder: &str) -> Option<&mut PlaybookTab> {
        self.project_settings.get_mut(folder)
    }

    pub(super) fn set_playbook_tab(&mut self, folder: &str, tab: Tab, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings_of(folder) {
            settings.tab = tab;
            settings.confirm_remove = false;
            settings.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        }
        if tab == Tab::Settings {
            self.reload_setup(folder, cx);
        }
        self.parts.redraw_stage(cx);
    }

    pub(super) fn open_memory_entry(
        &mut self,
        folder: &str,
        id: u64,
        edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self
            .playbook_of(folder)
            .and_then(|p| memory::find_entry(p, id))
            .map(|e| e.text.clone())
            .unwrap_or_default();
        if let Some(settings) = self.settings_of(folder) {
            settings.mem_inspector = Some(Inspector::Entry(id));
            settings.mem_editing = edit;
            if edit {
                settings.mem_editor.update(cx, |ed, cx| {
                    ed.set_value(text, window, cx);
                    ed.focus(window, cx);
                });
            }
        }
        self.parts.redraw_stage(cx);
    }

    pub(super) fn open_memory_new(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space_home = self
            .playbook_of(folder)
            .is_some_and(|playbook| playbook.space_home);
        if let Some(settings) = self.settings_of(folder) {
            settings.mem_inspector = Some(Inspector::New);
            settings.mem_editing = false;
            let store = match settings.mem_scope {
                MemoryScope::Yours => sikemux_view::memory::Store::Personal,
                MemoryScope::Space => sikemux_view::memory::Store::Space,
                _ if space_home => sikemux_view::memory::Store::Space,
                _ => sikemux_view::memory::Store::Project,
            };
            settings.mem_draft = DraftMemory {
                knowledge: false,
                store,
                pinned: false,
                sensitive: false,
            };
            settings.mem_editor.update(cx, |ed, cx| {
                ed.set_value("", window, cx);
                ed.focus(window, cx);
            });
        }
        self.parts.redraw_stage(cx);
    }

    pub(super) fn close_memory_inspector(&mut self, folder: &str, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings_of(folder) {
            settings.mem_inspector = None;
            settings.mem_editing = false;
        }
        self.parts.redraw_stage(cx);
    }

    pub(super) fn toggle_reveal(&mut self, folder: &str, id: u64, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings_of(folder) {
            if !settings.revealed.remove(&id) {
                settings.revealed.insert(id);
            }
        }
        self.parts.redraw_stage(cx);
    }

    pub(super) fn set_checking_stale(
        &mut self,
        folder: &str,
        id: u64,
        checking: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(settings) = self.settings_of(folder) {
            if checking {
                settings.checking_stale.insert(id);
            } else {
                settings.checking_stale.remove(&id);
            }
        }
        self.parts.redraw_stage(cx);
    }

    pub(super) fn apply_playbook(
        &mut self,
        folder: &str,
        playbook: Playbook,
        cx: &mut Context<Self>,
    ) {
        self.playbooks.insert(folder.to_owned(), Some(playbook));
        self.parts.redraw_stage(cx);
    }

    fn reload_config(&self, folder: &str, window: &Window, cx: &mut Context<Self>) {
        let asked = self
            .target()
            .request_typed::<call::ProjectConfig>(ProjectParams {
                project: folder.to_owned(),
            });
        let folder = folder.to_owned();
        let handle = window.window_handle();
        cx.spawn(async move |bench, cx| {
            let Ok(config) = asked.await else {
                return;
            };
            let _ = handle.update(cx, |_, window, cx| {
                let _ = bench.update(cx, |bench, cx| {
                    let check = check_command(&config).to_owned();
                    if let Some(settings) = bench.settings_of(&folder) {
                        settings.config = Some(config);
                        settings
                            .check
                            .update(cx, |input, cx| input.set_value(check, window, cx));
                    }
                    bench.parts.redraw_stage(cx);
                });
            });
        })
        .detach();
    }

    fn save_check_command(&mut self, folder: &str, cx: &mut Context<Self>) {
        let Some(settings) = self.project_settings.get(folder) else {
            return;
        };
        let command = settings.check.read(cx).value().trim().to_owned();
        let saved = settings.config.as_ref().map_or("", check_command);
        if command == saved {
            return;
        }
        let asked = self
            .target()
            .request_typed::<call::SetCheck>(SetCheckParams {
                project: folder.to_owned(),
                command: command.clone(),
            });
        let folder = folder.to_owned();
        self.report(
            asked,
            t!("Check command was not saved"),
            move |bench, _, cx| {
                let msg = if command.is_empty() {
                    t!("Check command cleared")
                } else {
                    t!("Check command saved")
                };
                bench.notify(toast::success(msg), cx);
                bench.reload_playbook(&folder, cx);
            },
            cx,
        );
    }

    fn reload_repos(&self, folder: &str, cx: &mut Context<Self>) {
        let asked =
            self.target()
                .request_typed::<git_call::DiscoverRepos>(git_call::DiscoverRepos {
                    root: folder.to_owned(),
                });
        let folder = folder.to_owned();
        cx.spawn(async move |bench, cx| {
            let Ok(repos) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                if let Some(settings) = bench.settings_of(&folder) {
                    settings.repos = Some(repos);
                }
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
    }

    fn ensure_playbook_tab(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.project_settings.contains_key(folder) {
            return;
        }
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Filter…")));
        let mem_editor = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 12)
                .placeholder(t!("Say it the way you would tell an agent."))
        });
        let overrule_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("What should happen instead?")));
        let check = cx.new(|cx| InputState::new(window, cx).placeholder("pnpm check"));

        let name_was = (self.project_at(folder)).map_or_else(String::new, |held| held.name.clone());
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name_was.clone()));

        let (folder_check, folder_name) = (folder.to_owned(), folder.to_owned());
        let subs = vec![
            cx.subscribe(&filter, |bench, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    bench.parts.redraw_stage(cx);
                }
            }),
            cx.subscribe(&mem_editor, |bench, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    bench.parts.redraw_stage(cx);
                }
            }),
            cx.subscribe(&check, move |bench, _, event, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    bench.save_check_command(&folder_check, cx);
                }
            }),
            cx.subscribe(&name, move |bench, input, event, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let typed = input.read(cx).value().to_string();
                    let Some(id) = bench.project_at(&folder_name).map(|held| held.id.clone())
                    else {
                        return;
                    };
                    bench.save_project_name(bench.place(), &id, &typed, cx);
                }
            }),
        ];

        let (space, spaces) = space_choice(self, folder, window, cx);
        let tab = (self.playbook_opens_on.take_if(|(opens, _)| opens == folder))
            .map_or_else(Tab::default, |(_, tab)| tab);
        self.project_settings.insert(
            folder.to_owned(),
            PlaybookTab {
                tab,
                pane_width: Rc::new(Cell::new(960.)),
                scroll: ScrollHandle::new(),
                filter,
                mem_scope: MemoryScope::Project,
                mem_pinned_only: false,
                mem_stale_only: false,
                mem_inspector: None,
                mem_editing: false,
                mem_draft: DraftMemory::default(),
                mem_editor,
                revealed: HashSet::new(),
                checking_stale: HashSet::new(),
                dec_filter: DecisionFilter::All,
                open_decision: None,
                overruling_decision: None,
                overrule_input,
                config: None,
                setup: None,
                repos: None,
                space,
                spaces,
                check,
                name,
                name_was,
                repos_shown: false,
                new_trigger: None,
                confirm_remove: false,
                shared: shared::Shared::default(),
                _inputs: subs,
            },
        );
        self.want_playbook(folder, cx);
        self.reload_config(folder, window, cx);
        self.reload_setup(folder, cx);
        self.reload_repos(folder, cx);
        self.reload_shared(folder, cx);
    }
}

#[derive(PartialEq)]
struct SpaceOffer {
    labels: Vec<SharedString>,
    spaces: Vec<String>,
    chosen: usize,
}

impl SpaceOffer {
    fn of(bench: &Workbench, folder: &str) -> Self {
        let project = bench.project_at(folder);
        let Some(workspace) = bench.shown().map(|view| &view.workspace) else {
            return Self {
                labels: vec![t!("No Workspace").into()],
                spaces: Vec::new(),
                chosen: 0,
            };
        };
        let chosen = project
            .and_then(|project| project.space.as_ref())
            .and_then(|chosen| {
                workspace
                    .spaces
                    .iter()
                    .position(|space| space.id == *chosen)
            })
            .map_or(0, |at| at + 1);
        Self {
            labels: std::iter::once(t!("No Workspace").into())
                .chain(
                    workspace
                        .spaces
                        .iter()
                        .map(|space| space.name.clone().into()),
                )
                .collect(),
            spaces: (workspace.spaces.iter())
                .map(|space| space.id.clone())
                .collect(),
            chosen,
        }
    }
}

fn space_choice(
    bench: &Workbench,
    folder: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> (rows::Choice, SpaceOffer) {
    let offer = SpaceOffer::of(bench, folder);
    let (offered, folder) = (offer.spaces.clone(), folder.to_owned());
    let choice = rows::Choice::new(
        offer.labels.clone(),
        offer.chosen,
        move |bench, at, _| {
            let Some(project) = bench.project_at(&folder).map(|project| project.id.clone()) else {
                return;
            };
            let space = at.checked_sub(1).and_then(|at| offered.get(at)).cloned();
            bench
                .target()
                .call_typed::<call::UpdateProject>(UpdateProjectParams::space(project, space));
        },
        window,
        cx,
    );
    (choice, offer)
}

fn remake_space(
    bench: &mut Workbench,
    folder: String,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let (space, spaces) = space_choice(bench, &folder, window, cx);
    if let Some(settings) = bench.settings_of(&folder) {
        settings.space = space;
        settings.spaces = spaces;
    }
    bench.parts.redraw_stage(cx);
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

pub(super) fn inherited_profile(bench: &Workbench, folder: &str) -> (Option<String>, String) {
    use sikemux_view::browser_profiles::ProfileSource;

    let project = bench.project_at(folder);
    if let Some(resolved) = project.and_then(|p| p.browser_profile.as_ref()) {
        if resolved.source != ProfileSource::Playbook {
            let parent = (resolved.source == ProfileSource::ParentProject)
                .then(|| resolved.source_label.clone())
                .flatten();
            return (parent, resolved.profile.name.clone());
        }
    }

    if let Some(view) = bench.shown() {
        if !project.is_some_and(|p| p.space_home) {
            let target = normalize_lexical(Path::new(folder));
            for ancestor in target.ancestors().skip(1) {
                if let Some(parent) = view.workspace.projects.iter().find(|candidate| {
                    !candidate.space_home
                        && normalize_lexical(&candidate.path) == ancestor
                        && candidate
                            .browser_profile
                            .as_ref()
                            .is_some_and(|r| r.source == ProfileSource::Playbook)
                }) {
                    if let Some(resolved) = parent.browser_profile.as_ref() {
                        return (Some(parent.name.clone()), resolved.profile.name.clone());
                    }
                }
            }
        }
    }

    let profiles = bench.browser_profiles();
    let name = project
        .and_then(|p| p.space.as_deref())
        .and_then(|sid| {
            bench
                .shown()
                .and_then(|view| view.workspace.spaces.iter().find(|s| s.id == sid))
        })
        .and_then(|space| space.browser_profile.as_deref())
        .and_then(|pid| profiles.iter().find(|p| p.id == pid))
        .map(|p| p.name.clone())
        .unwrap_or_else(|| bench.global_default_browser_profile().name);
    (None, name)
}

pub fn pane(
    bench: &Workbench,
    folder: &str,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let this = cx.entity();
    let Some(settings) = bench.project_settings.get(folder) else {
        let folder_owned = folder.to_owned();
        let this_init = this.clone();
        let handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                this_init.update(cx, |bench, cx| {
                    bench.ensure_playbook_tab(&folder_owned, window, cx);
                    bench.parts.redraw_stage(cx);
                });
            });
        });
        return ui::pane(cx)
            .bg(rows::card_fill(cx))
            .child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(Tokens::get(cx).text_tertiary)
                    .child(t!("Reading…")),
            )
            .into_any_element();
    };

    if SpaceOffer::of(bench, folder) != settings.spaces {
        let folder = folder.to_owned();
        cx.defer_in(window, move |bench, window, cx| {
            remake_space(bench, folder, window, cx);
        });
    }

    if let Some(name) = (bench.project_at(folder))
        .map(|project| &project.name)
        .filter(|name| **name != settings.name_was)
    {
        let (folder, name) = (folder.to_owned(), name.clone());
        cx.defer_in(window, move |bench, window, cx| {
            if let Some(settings) = bench.settings_of(&folder) {
                settings.name_was.clone_from(&name);
                (settings.name).update(cx, |input, cx| input.set_value(name, window, cx));
            }
        });
    }

    let t = Tokens::get(cx).clone();
    let playbook = bench.playbook_of(folder);
    let query_raw = settings.filter.read(cx).value().to_string();
    let query = query_raw.trim().to_lowercase();
    let header = top_strip(bench, settings, folder, !query.is_empty(), &this, cx);

    let also_bar = (!query.is_empty())
        .then(|| {
            let mut other_hits: Vec<(Tab, &'static str, usize)> = Vec::new();
            for (tab, label, _) in TABS {
                if tab == settings.tab {
                    continue;
                }
                let n = match tab {
                    Tab::Memory => memory::filter_count(settings, playbook, &query),
                    Tab::Decisions => decisions::filter_count(playbook, &query),
                    Tab::Team => team::filter_count(bench, playbook, folder, &query, cx),
                    Tab::Schedules => schedules::filter_count(playbook, &query),
                    Tab::Settings => settings::filter_count(bench, settings, folder, &query, cx),
                };
                if n > 0 {
                    other_hits.push((tab, label, n));
                }
            }
            (!other_hits.is_empty()).then(|| {
                div()
                    .mb(px(14.))
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(SPACE_1)
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(div().mr(SPACE_1).child(t!("Also in")))
                    .children(other_hits.into_iter().map(|(tab, label, count)| {
                        let (this_go, folder_go) = (this.clone(), folder.to_owned());
                        BaseButton::new(SharedString::from(format!("home-also-{tab:?}")))
                            .h(px(24.))
                            .px(px(8.))
                            .rounded(theme::radius_2())
                            .flex()
                            .items_center()
                            .gap(SPACE_1)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_secondary)
                            .hover({
                                let hover = t.surface_hover;
                                let ink = t.text_primary;
                                move |s| s.bg(hover).text_color(ink)
                            })
                            .on_click(move |_, _, cx| {
                                let folder = folder_go.clone();
                                this_go.update(cx, |bench, cx| {
                                    bench.set_playbook_tab(&folder, tab, cx)
                                });
                            })
                            .child(crate::i18n::tr(label))
                            .child(
                                div()
                                    .text_size(theme::ui_text(TEXT_2XS))
                                    .font_features(theme::tabular())
                                    .text_color(t.text_tertiary)
                                    .child(count.to_string()),
                            )
                    }))
            })
        })
        .flatten();

    let content = match settings.tab {
        Tab::Memory => memory::page(settings, playbook, folder, &query, &this, cx),
        Tab::Decisions => decisions::page(bench, settings, playbook, folder, &query, &this, cx),
        Tab::Team => team::page(bench, settings, playbook, folder, &query, &this, cx),
        Tab::Schedules => schedules::page(bench, settings, playbook, folder, &query, &this, cx),
        Tab::Settings => settings::page(bench, settings, playbook, folder, &query, &this, cx),
    };

    let access = (bench.project_at(folder))
        .filter(|_| query.is_empty())
        .and_then(|project| crate::org_projects::access_line(bench, project, &this, cx))
        .map(|line| div().mb(px(14.)).child(line));

    let inspector = (settings.tab == Tab::Memory)
        .then(|| memory::inspector(settings, playbook, folder, &this, cx))
        .flatten();

    let main_scroll = div()
        .id(SharedString::from(format!("home-scroll-{folder}")))
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        .overflow_y_scroll()
        .track_scroll(&settings.scroll)
        .child(
            div()
                .w_full()
                .max_w(px(settings.column()))
                .mx_auto()
                .px(px(settings.pad_x()))
                .pt(px(26.))
                .pb(px(96.))
                .flex()
                .flex_col()
                .children(also_bar)
                .children(access)
                .children(content),
        );

    let width_cell = settings.pane_width.clone();
    let measure = canvas(
        move |bounds, window, _| {
            let next: f32 = bounds.size.width.into();
            let prev = width_cell.get();
            if next > 1. && (next - prev).abs() > 2. {
                let crossed = [GUTTER_BREAKPOINT, ROWS_BREAKPOINT, STRIP_BREAKPOINT]
                    .into_iter()
                    .any(|at| (prev > at) != (next > at));
                width_cell.set(next);
                if crossed {
                    window.refresh();
                }
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full();

    ui::pane(cx)
        .bg(rows::card_fill(cx))
        .child(
            div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .child(measure)
                .child(header)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_row()
                        .child(main_scroll)
                        .children(inspector),
                ),
        )
        .into_any_element()
}

fn top_strip(
    bench: &Workbench,
    settings: &PlaybookTab,
    folder: &str,
    has_query: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let project = bench.project_at(folder);
    let project_name = project
        .map(|project| {
            (bench.overlays.naming_project.as_ref())
                .filter(|naming| naming.names(&bench.place(), &project.id))
                .map_or_else(|| project.name.clone(), |naming| naming.typed(cx).into())
        })
        .unwrap_or_else(|| crate::ui::path::file_name(Path::new(folder)));
    let access = project.and_then(crate::org_projects::access_tag);
    let several = project.filter(|project| project.repo_count() > 1);
    let git = match several {
        Some(project) => {
            let (here, all) = (project.local_repo_count(), project.repo_count());
            let held = match here == all {
                true => t!("{n} repos", n = all),
                false => t!("{here}/{all} repos", here = here, all = all),
            };
            let changed = (bench.git_repos().into_iter().flatten())
                .filter(|repo| repo.changes > 0)
                .count();
            let moved = (changed > 0).then(|| t!("· {n} changed", n = changed));
            Some((held.to_owned(), moved.map(|moved| moved.to_owned())))
        }
        None => project
            .filter(|project| project.has_local_repos())
            .and_then(|project| project.git.as_ref())
            .filter(|git| !git.branch.is_empty())
            .map(|git| {
                let mut moved = Vec::new();
                if git.ahead > 0 {
                    moved.push(format!("↑{}", git.ahead));
                }
                if git.behind > 0 {
                    moved.push(format!("↓{}", git.behind));
                }
                let moved = (!moved.is_empty()).then(|| moved.join(" "));
                (git.branch.clone(), moved)
            }),
    };
    let git_pill = git.map(|(held, moved)| {
        BaseButton::new("home-strip-branch")
            .h(px(24.))
            .px(px(7.))
            .rounded(theme::radius_2())
            .flex()
            // A count is short and says nothing once cut; a branch's name can give way.
            .map(|pill| match several.is_some() {
                true => pill.flex_none(),
                false => pill.min_w_0().max_w(px(260.)),
            })
            .items_center()
            .gap(px(5.))
            .font_family(theme::mono_font())
            .text_size(theme::ui_text(TEXT_2XS))
            .text_color(t.text_tertiary)
            .hover({
                let hover = t.surface_hover;
                let ink = t.text_secondary;
                move |s| s.bg(hover).text_color(ink)
            })
            .on_click(|_, window, cx| {
                crate::keymap::dispatch(crate::workbench::actions::FocusGit::ID, window, cx);
            })
            .child(ui::icon(Icon::Git, 12.).text_color(t.text_tertiary))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_secondary)
                    .child(held),
            )
            .children(moved)
    });

    let roomy = settings.wide_rows();
    let tab_pad = if roomy { 10. } else { 7. };
    let tabs = TABS.into_iter().map(|(tab, label, short)| {
        let active = settings.tab == tab;
        let (this_tab, folder_tab) = (this.clone(), folder.to_owned());
        BaseButton::new(SharedString::from(format!("home-tab-{tab:?}")))
            .accessibility_label(crate::i18n::tr(label))
            .relative()
            .h(px(26.))
            .px(px(tab_pad))
            .rounded(theme::radius_2())
            .flex()
            .flex_none()
            .items_center()
            .text_size(theme::ui_text(TEXT_SM))
            .font_weight(FontWeight::MEDIUM)
            .when(active, |btn| {
                btn.bg(t.surface_chosen).text_color(t.text_primary)
            })
            .when(!active, |btn| {
                let hover = t.surface_hover;
                let ink = t.text_secondary;
                btn.text_color(t.text_tertiary)
                    .hover(move |s| s.bg(hover).text_color(ink))
            })
            .on_click(move |_, _, cx| {
                let folder = folder_tab.clone();
                this_tab.update(cx, |bench, cx| bench.set_playbook_tab(&folder, tab, cx));
            })
            .child(crate::i18n::tr(if roomy { label } else { short }))
    });

    let clear_btn = has_query.then(|| {
        let filter = settings.filter.clone();
        IconButton::new("home-filter-clear", Icon::Close, t!("Clear filter"))
            .small()
            .on_click(move |_, window, cx| {
                filter.update(cx, |input, cx| input.set_value("", window, cx));
            })
    });

    let tabs = (div().flex().items_center())
        .when(roomy, |tabs| tabs.gap(px(2.)))
        .children(tabs);
    let name = div()
        .min_w(px(48.))
        .max_w(px(180.))
        .truncate()
        .text_size(theme::ui_text(TEXT_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text_primary)
        .child(project_name);
    let filter_width = match (settings.wide_rows(), has_query) {
        (true, true) => 196.,
        (true, false) | (false, true) => 148.,
        (false, false) => 108.,
    };
    let filter = div()
        .w(px(filter_width))
        .flex_none()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Field::new(&settings.filter).small().aligned()),
        )
        .children(clear_btn);
    let gap = || div().flex_1().min_w(px(8.));
    let row = || div().h(px(44.)).flex().items_center().gap(SPACE_1H);

    let rows = if settings.one_line_strip() {
        let rule = div()
            .w(theme::border())
            .h(px(14.))
            .mx(SPACE_1)
            .flex_none()
            .bg(t.line);
        vec![row()
            .child(name)
            .children(access)
            .children(git_pill)
            .child(rule)
            .child(tabs.flex_none())
            .child(gap())
            .child(filter)]
    } else {
        // The tabs start where the name does, past their own padding.
        vec![
            row()
                .child(name)
                .children(access)
                .children(git_pill)
                .child(gap())
                .child(filter),
            tabs.flex_wrap().mx(px(-tab_pad)).pb(px(8.)),
        ]
    };

    div()
        .flex_none()
        .w_full()
        .border_b(theme::border())
        .border_color(t.line_soft)
        .child(
            div()
                .w_full()
                .max_w(px(settings.column()))
                .mx_auto()
                .px(px(settings.pad_x()))
                .flex()
                .flex_col()
                .children(rows),
        )
        .into_any_element()
}

pub(super) fn section_head(
    title: &str,
    count: Option<SharedString>,
    sub: Option<SharedString>,
    right: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .h(px(24.))
        .mb(px(4.))
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .child(
            div()
                .flex()
                .flex_none()
                .items_baseline()
                .gap(SPACE_2)
                .child(ui::caps(title, cx))
                .children(count.map(|c| {
                    div()
                        .text_size(theme::ui_text(TEXT_2XS))
                        .font_features(theme::tabular())
                        .text_color(t.text_tertiary)
                        .child(c)
                })),
        )
        .children(sub.map(|s| {
            div()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(s)
        }))
        .child(div().flex_1().min_w(px(12.)).h(theme::border()).bg(t.line))
        .children(right.map(|el| div().flex_none().child(el)))
        .into_any_element()
}

fn check_command(config: &ProjectConfigRead) -> &str {
    let ConfigLoad::Valid { config, .. } = &config.load else {
        return "";
    };
    match config.check.as_ref().and_then(Stated::given) {
        Some(ProjectCheck::Command(command)) => command,
        _ => "",
    }
}
