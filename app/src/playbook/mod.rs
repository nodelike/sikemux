//! A project's Playbook in a tab of its own: what the person decided once that every later
//! agent goes by, then the project's settings: what Sikemux keeps for it, its processes and
//! check command, the repository its Git views use, and its sikemux.json.

mod automation;
mod decisions;
mod landing;
mod new_trigger;
mod places;
mod rules;
pub(crate) mod said;
mod setup;

use crate::ui::Clicks;
pub(crate) use decisions::{overrule, reopen_card, undo_overrule};
pub(crate) use rules::{
    flip_kept_scope as flip_rule_scope, restore as restore_rule, undo_kept as undo_rule,
};

use sikemux_calls::tasks::ProjectConfigRead;
use sikemux_calls::tasks::ProjectParams;
use sikemux_calls::tasks::TrustProjectParams;
use sikemux_corekit::tasks::config::ConfigError;
use sikemux_corekit::tasks::config::ConfigLoad;
use sikemux_corekit::tasks::config::ProjectCheck;
use sikemux_corekit::tasks::config::Stated;
use sikemux_view::layout::At;
use sikemux_view::layout::OpenTab;
use sikemux_view::prefs::PreferenceChange;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
};
use sikemux_calls::playbook::PlaybookParams;
use sikemux_calls::tasks::Source;
use sikemux_calls::tasks::TaskView;
use sikemux_view::layout::PaneKind;
use sikemux_view::playbook::Playbook;
use sikemux_view::workspace::ProjectInfo;

use crate::icons::Icon;
use crate::motion;
use crate::settings::{self, rows};
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_3H, SPACE_6, TEXT_2XS_H,
    TEXT_3XS, TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, Button, Field, IconButton, Variant};
use crate::workbench::Workbench;
use sikemux_agents::git::status::DiscoveredRepo;
use sikemux_calls::call;
use sikemux_calls::git::call as git_call;
use sikemux_calls::tasks::RemoveTaskParams;
use sikemux_calls::tasks::SetCheckParams;
use sikemux_calls::workspace::UpdateProjectParams;

#[derive(Clone, Copy, Default, PartialEq)]
enum Page {
    #[default]
    Rules,
    Places,
    Landing,
    Automation,
    General,
    Processes,
    Setup,
    Git,
    Config,
}

/// What the Playbook decided, above the settings, which a hairline parts.
const DECIDED: [(Page, &str, Icon); 4] = [
    (Page::Rules, n!("Rules"), Icon::Book),
    (Page::Places, n!("Places"), Icon::Shield),
    (Page::Landing, n!("Landing"), Icon::Merge),
    (Page::Automation, n!("Automation"), Icon::Bolt),
];

const SETTINGS: [(Page, &str, Icon); 5] = [
    (Page::General, n!("General"), Icon::Settings),
    (Page::Processes, n!("Processes"), Icon::Run),
    (Page::Setup, n!("Setup"), Icon::Wrench),
    (Page::Git, "Git", Icon::Git),
    (Page::Config, "sikemux.json", Icon::Code),
];

/// What a project's Playbook tab keeps between frames.
pub struct PlaybookTab {
    page: Page,
    /// What the core last said of the project's sikemux.json.
    config: Option<ProjectConfigRead>,
    /// The repositories directly inside the project's folder.
    repos: Option<Vec<DiscoveredRepo>>,
    /// What a new checkout of the project runs, and its last check on fresh checkouts.
    setup: Option<sikemux_calls::setup::SetupState>,
    check: Entity<InputState>,
    /// The name of a place the person adds, and what it is recognised by.
    place_name: Entity<InputState>,
    place_fact: Entity<InputState>,
    /// While the person adds a place, which kind of fact recognises it.
    adding: Option<usize>,
    /// Whether the check field has been given the command sikemux.json names.
    check_filled: bool,
    filter: Entity<InputState>,
    space: rows::Choice,
    /// What the space choice was made with, so it is remade when that changes.
    spaces: SpaceOffer,
    /// The folders of found tasks the person opened.
    opened: HashSet<String>,
    /// Sensitive rule/fact entry ids the person clicked to reveal in this tab.
    revealed: HashSet<u64>,
    /// Whether the quiet dreaming strip at the top of Rules is expanded into the dream log.
    dream_log_open: bool,
    /// Dream change ids whose before/after diff is expanded in the dream log.
    dream_changes_open: HashSet<String>,
    /// Entry ids currently running an on-demand staleness check.
    checking_stale: HashSet<u64>,
    new_trigger: Option<new_trigger::NewTrigger>,
    _typing: Vec<Subscription>,
}

impl Workbench {
    /// Opens the Playbook of the project in front on its Rules page.
    pub(crate) fn open_rules(&mut self) {
        let folder = self
            .project()
            .map(|project| project.path.to_string_lossy().into_owned());
        if let Some(tab) = folder.and_then(|folder| self.project_settings.get_mut(&folder)) {
            tab.page = Page::Rules;
        }
        self.open_playbook();
    }

    /// Opens the Playbook of the project in front.
    pub fn open_playbook(&self) {
        if let Some(project) = self.project().map(|project| project.id.clone()) {
            self.open_project_settings(&project);
        }
    }

    /// Opens the Playbook of project `id`, in `folder`, on its Automation page.
    pub(crate) fn open_automation(
        &mut self,
        id: &str,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project_settings.contains_key(folder) {
            make(self, folder.to_owned(), window, cx);
        }
        if let Some(tab) = self.project_settings.get_mut(folder) {
            tab.page = Page::Automation;
        }
        self.open_project_settings(id);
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

    /// Reads every Playbook held again, as after the core says one moved.
    pub(crate) fn playbooks_moved(&self, cx: &mut Context<Self>) {
        for folder in self.playbooks.keys() {
            self.reload_playbook(folder, cx);
        }
    }

    pub(crate) fn playbook_of(&self, folder: &str) -> Option<&Playbook> {
        self.playbooks.get(folder)?.as_ref()
    }

    /// Reads the Playbook of the project in `folder` once, to keep it from then on.
    pub(crate) fn want_playbook(&mut self, folder: &str, cx: &mut Context<Self>) {
        if self.playbooks.contains_key(folder) {
            return;
        }
        self.playbooks.insert(folder.to_owned(), None);
        self.reload_playbook(folder, cx);
    }

    fn reload_playbook(&self, folder: &str, cx: &mut Context<Self>) {
        let asked = self
            .target()
            .request_typed::<call::Playbook>(PlaybookParams {
                project: folder.to_owned(),
            });
        let folder = folder.to_owned();
        cx.spawn(async move |bench, cx| {
            let Ok(playbook) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                bench.playbooks.insert(folder, Some(playbook));
                bench.parts.redraw_stage(cx);
                bench.redraw_composers(cx);
            });
        })
        .detach();
    }

    fn project_at(&self, folder: &str) -> Option<&ProjectInfo> {
        self.projects()
            .iter()
            .find(|project| project.path == Path::new(folder))
    }

    fn settings_of(&mut self, folder: &str) -> Option<&mut PlaybookTab> {
        self.project_settings.get_mut(folder)
    }

    pub(super) fn toggle_reveal(&mut self, folder: &str, id: u64, cx: &mut Context<Self>) {
        if let Some(settings) = self.project_settings.get_mut(folder) {
            if !settings.revealed.remove(&id) {
                settings.revealed.insert(id);
            }
        }
        self.parts.redraw_stage(cx);
    }

    pub(super) fn toggle_dream_log(&mut self, folder: &str, cx: &mut Context<Self>) {
        if let Some(settings) = self.project_settings.get_mut(folder) {
            settings.dream_log_open = !settings.dream_log_open;
        }
        self.parts.redraw_stage(cx);
    }

    pub(super) fn toggle_dream_change(
        &mut self,
        folder: &str,
        change_id: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(settings) = self.project_settings.get_mut(folder) {
            if !settings.dream_changes_open.remove(&change_id) {
                settings.dream_changes_open.insert(change_id);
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
        if let Some(settings) = self.project_settings.get_mut(folder) {
            if checking {
                settings.checking_stale.insert(id);
            } else {
                settings.checking_stale.remove(&id);
            }
        }
        self.parts.redraw_stage(cx);
    }

    pub(super) fn apply_dream_state(
        &mut self,
        folder: &str,
        dreaming: sikemux_view::playbook::DreamState,
        cx: &mut Context<Self>,
    ) {
        if let Some(Some(playbook)) = self.playbooks.get_mut(folder) {
            playbook.dreaming = Some(dreaming);
        }
        self.reload_playbook(folder, cx);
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

    fn reload_config(&self, folder: &str, cx: &mut Context<Self>) {
        let asked = self
            .target()
            .request_typed::<call::ProjectConfig>(ProjectParams {
                project: folder.to_owned(),
            });
        let folder = folder.to_owned();
        cx.spawn(async move |bench, cx| {
            let Ok(config) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                if let Some(settings) = bench.settings_of(&folder) {
                    settings.config = Some(config);
                }
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
    }

    fn save_check(&self, folder: &str, cx: &mut Context<Self>) {
        let Some(settings) = self.project_settings.get(folder) else {
            return;
        };
        let typed = settings.check.read(cx).value().trim().to_owned();
        let saved = settings.config.as_ref().map_or("", check_command);
        if typed == saved {
            return;
        }
        let saving = self
            .target()
            .request_typed::<call::SetCheck>(SetCheckParams {
                project: folder.to_owned(),
                command: typed,
            });
        let folder = folder.to_owned();
        self.report(
            saving,
            t!("The check command was not saved"),
            move |bench, _, cx| bench.reload_config(&folder, cx),
            cx,
        );
    }

    fn trust_config(&self, folder: &str, cx: &mut Context<Self>) {
        let Some(fingerprint) = self
            .project_settings
            .get(folder)
            .and_then(|settings| settings.config.as_ref())
            .and_then(|config| match &config.load {
                ConfigLoad::Valid { fingerprint, .. } => Some(fingerprint.clone()),
                ConfigLoad::Invalid { fingerprint, .. } => fingerprint.clone(),
                ConfigLoad::Absent { .. } => None,
            })
        else {
            return;
        };
        let trusting = self
            .target()
            .request_typed::<call::TrustProject>(TrustProjectParams {
                project: folder.to_owned(),
                fingerprint,
            });
        let folder = folder.to_owned();
        cx.spawn(async move |bench, cx| {
            if trusting.await.is_ok() {
                let _ = bench.update(cx, |bench, cx| bench.reload_config(&folder, cx));
            }
        })
        .detach();
    }

    fn remove_task(&mut self, folder: &str, task: &TaskView, cx: &mut Context<Self>) {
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

    fn set_project_map<T>(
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
        settings::set(self, change(map));
    }
}

fn make(bench: &mut Workbench, folder: String, window: &mut Window, cx: &mut Context<Workbench>) {
    let check = cx.new(|cx| InputState::new(window, cx).placeholder(t!("pnpm check")));
    let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Filter processes")));
    let place_name = cx.new(|cx| {
        InputState::new(window, cx).placeholder(t!("Its name, such as acme.dev on Vercel"))
    });
    let place_fact = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("Its address, command or name, as the menu shows"))
    });
    let saving = {
        let folder = folder.clone();
        cx.subscribe(&check, move |bench, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                bench.save_check(&folder, cx);
            }
        })
    };
    let filtering = cx.subscribe(&filter, |bench, _, event: &InputEvent, cx| {
        if let InputEvent::Change = event {
            bench.parts.redraw_stage(cx);
        }
    });
    let (space, spaces) = space_choice(bench, &folder, window, cx);
    bench.project_settings.insert(
        folder.clone(),
        PlaybookTab {
            page: Page::default(),
            config: None,
            repos: None,
            setup: None,
            check,
            place_name,
            place_fact,
            adding: None,
            check_filled: false,
            filter,
            space,
            spaces,
            opened: HashSet::new(),
            revealed: HashSet::new(),
            dream_log_open: false,
            dream_changes_open: HashSet::new(),
            checking_stale: HashSet::new(),
            new_trigger: None,
            _typing: vec![saving, filtering],
        },
    );
    bench.reload_config(&folder, cx);
    bench.playbooks.insert(folder.clone(), None);
    bench.reload_playbook(&folder, cx);
    bench.reload_setup(&folder, cx);
    let finding =
        bench
            .target()
            .request_typed::<git_call::DiscoverRepos>(git_call::DiscoverRepos {
                root: folder.clone(),
            });
    cx.spawn(async move |bench, cx| {
        let repos = finding.await.ok();
        let _ = bench.update(cx, |bench, cx| {
            if let Some(settings) = bench.settings_of(&folder) {
                settings.repos = Some(repos.unwrap_or_default());
            }
            bench.parts.redraw_stage(cx);
        });
    })
    .detach();
    bench.parts.redraw_stage(cx);
}

/// The spaces a project can be put in, and the one it is in; the first offer is none of its own.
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
                labels: vec![t!("No Space").into()],
                spaces: Vec::new(),
                chosen: 0,
            };
        };
        let unchosen = crate::space_editor::unchosen_label(workspace, project.into_iter());
        let chosen = project
            .filter(|project| !project.space_followed)
            .and_then(|project| project.space.as_ref())
            .and_then(|chosen| {
                workspace
                    .spaces
                    .iter()
                    .position(|space| space.id == *chosen)
            })
            .map_or(0, |at| at + 1);
        Self {
            labels: std::iter::once(unchosen)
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

/// The dropdown of spaces the project can be listed under, and what it offers.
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

fn playbook_inherited_profile_name(bench: &Workbench, folder: &str) -> String {
    let profiles = bench.browser_profiles();
    bench
        .project_at(folder)
        .and_then(|p| p.space.as_deref())
        .and_then(|sid| {
            bench
                .shown()
                .and_then(|view| view.workspace.spaces.iter().find(|s| s.id == sid))
        })
        .and_then(|space| space.browser_profile.as_deref())
        .and_then(|pid| profiles.iter().find(|p| p.id == pid))
        .map(|p| p.name.clone())
        .unwrap_or_else(|| bench.global_default_browser_profile().name)
}

/// The settings tab of the project in `folder`.
pub fn pane(
    bench: &Workbench,
    folder: &str,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let Some(settings) = bench.project_settings.get(folder) else {
        let folder = folder.to_owned();
        cx.defer_in(window, move |bench, window, cx| {
            make(bench, folder, window, cx)
        });
        return ui::pane(cx).into_any_element();
    };
    if let (false, Some(config)) = (settings.check_filled, &settings.config) {
        let check = check_command(config).to_owned();
        let folder = folder.to_owned();
        cx.defer_in(window, move |bench, window, cx| {
            if let Some(settings) = bench.settings_of(&folder) {
                settings.check_filled = true;
                settings
                    .check
                    .update(cx, |input, cx| input.set_value(check, window, cx));
            }
        });
    }
    if settings.spaces != SpaceOffer::of(bench, folder) {
        let folder = folder.to_owned();
        cx.defer_in(window, move |bench, window, cx| {
            remake_space(bench, folder, window, cx)
        });
    }
    let t = Tokens::get(cx).clone();
    let this = cx.entity();
    let name = bench
        .project_at(folder)
        .map_or_else(|| folder.to_owned(), |project| project.name.clone());
    let invalid = settings
        .config
        .as_ref()
        .is_some_and(|config| matches!(config.load, ConfigLoad::Invalid { .. }));
    let playbook = bench.playbook_of(folder);
    let counts = playbook.map(|playbook| {
        (
            playbook.rules.len(),
            places::production(&playbook.places),
            playbook.automation.len(),
        )
    });
    let page_row = |&(page, label, icon): &(Page, &'static str, Icon)| {
        let (this, folder) = (this.clone(), folder.to_owned());
        let on = settings.page == page;
        let ink = if on { t.text_primary } else { t.text_secondary };
        let count = match (page, counts) {
            (Page::Rules, Some((rules, _, _))) => rules,
            (Page::Places, Some((_, places, _))) => places,
            (Page::Automation, Some((_, _, lines))) => lines,
            _ => 0,
        };
        div()
            .id(SharedString::from(format!("project-page-{label}")))
            .flex()
            .items_center()
            .gap(SPACE_2)
            .h(px(28.))
            .px(SPACE_2)
            .rounded(theme::radius_2())
            .text_size(crate::theme::ui_text(TEXT_SM))
            .text_color(ink)
            .when(on, |row| row.bg(t.surface_chosen))
            .when(!on, |row| row.hover(|row| row.bg(t.surface_hover)))
            .child(ui::icon(icon, 13.).text_color(ink))
            .child(div().flex_1().child(crate::i18n::tr(label)))
            .when(count > 0, |row| {
                row.child(
                    div()
                        .text_size(crate::theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(count.to_string()),
                )
            })
            .when(page == Page::Config && invalid, |row| {
                row.child(div().text_color(t.danger).child("!"))
            })
            .clicks(move |_, _, cx| {
                this.update(cx, |bench, cx| {
                    if let Some(settings) = bench.settings_of(&folder) {
                        settings.page = page;
                    }
                    if page == Page::Setup {
                        bench.reload_setup(&folder, cx);
                    }
                    bench.parts.redraw_stage(cx);
                })
            })
    };
    let nav = DECIDED
        .iter()
        .map(page_row)
        .map(IntoElement::into_any_element)
        .chain([div()
            .h(px(1.))
            .mx(SPACE_2)
            .my(SPACE_1H)
            .bg(t.line_soft)
            .into_any_element()])
        .chain(
            SETTINGS
                .iter()
                .map(page_row)
                .map(IntoElement::into_any_element),
        )
        .collect::<Vec<_>>();
    let revealed = PathBuf::from(folder);
    let side = div()
        .w(px(200.))
        .flex_none()
        .flex()
        .flex_col()
        .gap(SPACE_0)
        .p(SPACE_3)
        .border_r(crate::theme::border())
        .border_color(t.border)
        .child(
            div()
                .px(SPACE_2)
                .pb(SPACE_2H)
                .flex()
                .flex_col()
                .gap(SPACE_0)
                .child(
                    div()
                        .text_size(crate::theme::ui_text(15.))
                        .text_color(t.text_primary)
                        .truncate()
                        .child(name),
                )
                .child(
                    ui::mono(
                        crate::ui::path::tilde(folder, bench.home_at(&bench.place()).as_deref()),
                        TEXT_3XS,
                        cx,
                    )
                    .truncate(),
                ),
        )
        .children(nav)
        .child(div().flex_1())
        .child(
            Button::new(
                "project-reveal",
                crate::i18n::tr(ui::REVEAL),
                Variant::Outline,
            )
            .icon(Icon::Folder)
            .on_click(move |_, _, cx| cx.reveal_path(&revealed)),
        );
    let body: Vec<AnyElement> = match settings.page {
        Page::Rules => rules::page(
            playbook,
            folder,
            &settings.revealed,
            &settings.checking_stale,
            &this,
            cx,
        ),
        Page::Places => places::page(settings, playbook, folder, &this, cx),
        Page::Landing => landing::page(playbook, folder, &this, cx),
        Page::Automation => automation::page(settings, playbook, folder, &this, cx),
        Page::General => vec![general(bench, settings, folder, &this, cx)],
        Page::Processes => tasks(bench, settings, folder, &this, cx),
        Page::Setup => setup::page(settings, folder, &this, cx),
        Page::Git => vec![git(bench, settings, folder, &this, cx)],
        Page::Config => vec![config(settings, folder, &this, cx)],
    };
    let sheet = div()
        .max_w(px(720.))
        .flex()
        .flex_col()
        .gap(px(28.))
        .px(px(28.))
        .py(SPACE_6)
        .children(body);
    let content = if settings.page == Page::Rules {
        let strip = rules::dream_strip(playbook, folder, settings.dream_log_open, &this, cx);
        let log = settings
            .dream_log_open
            .then(|| rules::dream_log(playbook, folder, &settings.dream_changes_open, &this, cx));
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rows::card_fill(cx))
            .children(strip)
            .child(
                div()
                    .id(SharedString::from(format!("project-settings-{folder}")))
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(log.flatten())
                    .child(sheet),
            )
            .into_any_element()
    } else {
        div()
            .id(SharedString::from(format!("project-settings-{folder}")))
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .bg(rows::card_fill(cx))
            .child(sheet)
            .into_any_element()
    };
    ui::pane(cx)
        .flex()
        .child(side)
        .child(content)
        .into_any_element()
}

fn general(
    bench: &Workbench,
    settings: &PlaybookTab,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let preferences = bench.preferences();
    let worktree = bench
        .project_at(folder)
        .is_some_and(|project| project.worktree_default);
    let servers = crate::editor::language_servers_allowed(bench, folder);
    let (on_worktree, on_servers) = (this.clone(), this.clone());
    let (worktree_folder, servers_folder) = (folder.to_owned(), folder.to_owned());
    let defaults = preferences.agent_worktree_defaults.clone();
    let body = div()
        .child(rows::row(
            t!("New chats start in a worktree"),
            Some(t!("An agent gets its own checkout, so its edits stay off your branch until you merge them.")),
            Switch::new("project-worktree").checked(worktree).on_change(
                move |on: &bool, _, cx| {
                    let on = *on;
                    let defaults = defaults.clone();
                    on_worktree.update(cx, |bench, _| {
                        bench.set_project_map(
                            PreferenceChange::AgentWorktreeDefaults,
                            defaults,
                            &worktree_folder,
                            on.then_some(true),
                        )
                    })
                },
            ),
            cx,
        ))
        .child(rows::row(
            t!("Language servers"),
            Some(t!("They can run code from the project, such as its build scripts. Only allow them for projects you trust.")),
            Switch::new("project-language-servers").checked(servers).on_change(
                move |on: &bool, _, cx| {
                    let on = *on;
                    on_servers.update(cx, |bench, _| {
                        crate::editor::allow_language_servers(bench, servers_folder.clone(), on)
                    })
                },
            ),
            cx,
        ))
        .child(rows::row(
            t!("Space"),
            Some(t!("The rail shows the project under this space.")),
            settings.space.view(),
            cx,
        ))
        .child({
            let pinned_profile_id = preferences.project_browser_profiles.get(folder).cloned();
            let project_name = bench
                .project_at(folder)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| folder.to_owned());
            let inherited_name = playbook_inherited_profile_name(bench, folder);
            let picker = crate::browser_profiles::profile_picker_trigger(
                SharedString::from(format!("playbook-bp-picker-{folder}")),
                bench,
                this.downgrade(),
                crate::browser_profiles::PickerMode::Playbook {
                    folder: folder.to_owned(),
                    project_name,
                    pinned_profile_id,
                    inherited_name,
                },
                gpui_kit::Anchor::TopRight,
                false,
            );
            rows::row(
                t!("Browser profile"),
                Some(t!("Tabs and agents in this project use it.")),
                picker,
                cx,
            )
        })
        .child({
            let t = Tokens::get(cx);
            let resolved = bench
                .project_at(folder)
                .and_then(|p| p.browser_profile.clone())
                .unwrap_or_else(|| sikemux_view::browser_profiles::ResolvedBrowserProfile {
                    profile: bench.global_default_browser_profile(),
                    source: sikemux_view::browser_profiles::ProfileSource::Global,
                    source_label: None,
                });
            let is_pinned =
                resolved.source == sikemux_view::browser_profiles::ProfileSource::Playbook;
            let source_text = match resolved.source {
                sikemux_view::browser_profiles::ProfileSource::Playbook => t!("pinned here").into(),
                sikemux_view::browser_profiles::ProfileSource::Space => match resolved.source_label.as_deref() {
                    Some(space) if !space.is_empty() => format!("from Space {space}"),
                    _ => t!("from Space").into(),
                },
                _ => t!("global default").into(),
            };
            let open_settings = this.clone();
            rows::row(
                t!("Agents open tabs as"),
                Some(t!("Unless a tab or agent overrides.")),
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(crate::theme::ui_text(TEXT_XS))
                            .text_color(t.text_primary)
                            .child(ui::icon(Icon::User, 12.).text_color(t.text_tertiary))
                            .child(resolved.profile.name),
                    )
                    .child(
                        div()
                            .text_size(crate::theme::ui_text(TEXT_2XS_H))
                            .text_color(if is_pinned { t.accent } else { t.text_tertiary })
                            .child(source_text),
                    )
                    .child(
                        Button::new("project-profile-manage", t!("Manage…"), Variant::Ghost)
                            .sized(24., 8., TEXT_2XS_H)
                            .on_click(move |_, window, cx| {
                                open_settings.update(cx, |bench, cx| {
                                    crate::settings::open(
                                        bench,
                                        crate::settings::Page::Browser,
                                        window,
                                        cx,
                                    );
                                });
                            }),
                    ),
                cx,
            )
        });
    rows::section(
        t!("General"),
        None,
        Some(t!("Kept in Sikemux, not in the repository.").into()),
        false,
        body,
        cx,
    )
}

/// Whether the person made the task, for the team or for themselves, rather than the build
/// files it was found in.
fn own(task: &TaskView) -> bool {
    !matches!(task.source, Source::Detected | Source::Rerun)
}

fn run_button(
    id: SharedString,
    task: &TaskView,
    folder: &str,
    this: &Entity<Workbench>,
) -> IconButton {
    let label = &task.label;
    let (this, folder) = (this.clone(), folder.to_owned());
    let task_id = task.id.clone();
    IconButton::new(id, Icon::Run, t!("Run {label}", label = label))
        .small()
        .on_click(move |_, _, cx| {
            this.update(cx, |bench, cx| {
                bench.start_task_in(folder.clone(), &task_id, cx)
            })
        })
}

fn tasks(
    bench: &Workbench,
    settings: &PlaybookTab,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let listed = bench
        .feeds
        .in_front()
        .tasks
        .as_ref()
        .filter(|read| read.project.as_os_str() == folder)
        .map(|read| read.tasks.clone());
    let all = listed.clone().unwrap_or_default();
    let mine: Vec<&TaskView> = all.iter().filter(|task| own(task)).collect();
    let mine_rows = mine.iter().enumerate().map(|(at, task)| {
        let (remove, folder_owned, task_owned) = (this.clone(), folder.to_owned(), (*task).clone());
        let cwd = task.cwd.clone();
        div()
            .flex()
            .items_center()
            .gap(SPACE_3)
            .px(SPACE_3H)
            .py(SPACE_2)
            .border_b(crate::theme::border())
            .border_color(t.line_soft)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(SPACE_0)
                    .child(
                        div()
                            .text_size(crate::theme::ui_text(TEXT_SM))
                            .text_color(t.text_primary)
                            .child(task.label.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(theme::mono_font())
                            .text_size(crate::theme::ui_text(TEXT_2XS_H))
                            .text_color(t.text_tertiary)
                            .child(task.command.clone()),
                    ),
            )
            .when(cwd != ".", |row| row.child(ui::meta(cwd, cx)))
            .child(ui::meta(
                if task.source == Source::Personal {
                    t!("Only me")
                } else {
                    t!("Team")
                },
                cx,
            ))
            .child(run_button(
                SharedString::from(format!("own-run-{at}")),
                task,
                folder,
                this,
            ))
            .child({
                let (editing, folder, task) = (this.clone(), folder.to_owned(), (*task).clone());
                IconButton::new(
                    SharedString::from(format!("own-edit-{at}")),
                    Icon::Pencil,
                    t!("Edit"),
                )
                .small()
                .on_click(move |_, window, cx| {
                    editing.update(cx, |bench, cx| bench.edit_task(&folder, &task, window, cx))
                })
            })
            .child(
                IconButton::new(
                    SharedString::from(format!("own-remove-{at}")),
                    Icon::Trash,
                    t!("Remove"),
                )
                .small()
                .on_click(move |_, _, cx| {
                    remove.update(cx, |bench, cx| {
                        bench.remove_task(&folder_owned, &task_owned, cx)
                    })
                }),
            )
            .into_any_element()
    });
    let mine_body: AnyElement = match (&listed, mine.is_empty()) {
        (None, _) => rows::note(t!("Reading the project's processes…"), cx),
        (Some(_), true) => rows::note(t!("No processes of your own yet."), cx),
        (Some(_), false) => div().children(mine_rows).into_any_element(),
    };
    let adding = this.clone();
    let add = Button::new("project-add-task", t!("Add a process"), Variant::Outline)
        .icon(Icon::Plus)
        .on_click(move |_, window, cx| adding.update(cx, |bench, cx| bench.add_task(window, cx)));
    let mut sections = vec![rows::section_with(
        t!("Your processes"),
        None,
        Some(add.into_any_element()),
        Some(t!("Commands you and agents start. For the team goes in sikemux.json, which you commit; Only me stays in .sikemux/, which Git ignores.").into()),
        false,
        mine_body,
        cx,
    )];
    let found: Vec<&TaskView> = all.iter().filter(|task| !own(task)).collect();
    if !found.is_empty() {
        let words = settings.filter.read(cx).value().trim().to_lowercase();
        let shown: Vec<&TaskView> = found
            .iter()
            .copied()
            .filter(|task| {
                words.is_empty()
                    || format!("{} {} {}", task.label, task.command, task.cwd)
                        .to_lowercase()
                        .contains(&words)
            })
            .collect();
        let mut folders: Vec<(String, Vec<&TaskView>)> = Vec::new();
        for task in &shown {
            let cwd = task.cwd.clone();
            match folders.iter_mut().find(|(each, _)| *each == cwd) {
                Some((_, group)) => group.push(task),
                None => folders.push((cwd, vec![task])),
            }
        }
        let single = folders.len() == 1;
        let groups = folders.into_iter().map(|(cwd, group)| {
            let open =
                !words.is_empty() || single || settings.opened.contains(&cwd) != (cwd == ".");
            let (toggle, folder_owned, cwd_owned) = (this.clone(), folder.to_owned(), cwd.clone());
            let suffix = format!(" ({cwd})");
            let head = div()
                .id(SharedString::from(format!("found-folder-{cwd}")))
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .px(SPACE_3H)
                .py(px(7.))
                .text_size(crate::theme::ui_text(TEXT_XS_H))
                .text_color(t.text_secondary)
                .hover(|row| row.bg(t.surface_hover))
                .child(motion::turn(
                    format!("task-folder-chevron:{cwd}"),
                    motion::fold_angle(open),
                    motion::LIST_FOLD,
                    ui::icon(Icon::Chevron, 11.),
                ))
                .child(div().flex_1().child(if cwd == "." {
                    t!("Project root").to_owned()
                } else {
                    cwd.clone()
                }))
                .child(ui::meta(group.len().to_string(), cx))
                .clicks(move |_, _, cx| {
                    toggle.update(cx, |bench, cx| {
                        if let Some(settings) = bench.settings_of(&folder_owned) {
                            if !settings.opened.remove(&cwd_owned) {
                                settings.opened.insert(cwd_owned.clone());
                            }
                        }
                        bench.parts.redraw_stage(cx);
                    })
                });
            let tasks = group
                .into_iter()
                .enumerate()
                .filter(|_| open)
                .map(|(at, task)| {
                    let label = task.label.clone();
                    let label = label
                        .strip_suffix(&suffix)
                        .map_or(label.clone(), str::to_owned);
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_3)
                        .pl(px(31.))
                        .pr(SPACE_3H)
                        .py(px(5.))
                        .child(
                            div()
                                .w(px(160.))
                                .flex_none()
                                .truncate()
                                .text_size(crate::theme::ui_text(TEXT_XS_H))
                                .text_color(t.text_primary)
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(theme::mono_font())
                                .text_size(crate::theme::ui_text(TEXT_2XS_H))
                                .text_color(t.text_tertiary)
                                .child(task.command.clone()),
                        )
                        .child(run_button(
                            SharedString::from(format!("found-run-{cwd}-{at}")),
                            task,
                            folder,
                            this,
                        ))
                });
            div()
                .border_b(crate::theme::border())
                .border_color(t.line_soft)
                .child(head)
                .children(tasks)
                .into_any_element()
        });
        let body = div()
            .child(
                div()
                    .px(SPACE_3H)
                    .py(SPACE_2H)
                    .border_b(crate::theme::border())
                    .border_color(t.line_soft)
                    .child(Field::new(&settings.filter)),
            )
            .children(groups)
            .when(shown.is_empty(), |body| {
                body.child(rows::note(t!("No process matches."), cx))
            });
        sections.push(rows::section(
            t!("Found in the build files"),
            Some(match shown.len() {
                1 => t!("1 process").into(),
                count => t!("{count} processes", count = count).into(),
            }),
            Some(t!("Read from package.json, Cargo, Maven, Gradle and the rest; change those files to change these.").into()),
            false,
            body,
            cx,
        ));
    }
    let invalid = settings
        .config
        .as_ref()
        .is_some_and(|config| matches!(config.load, ConfigLoad::Invalid { .. }));
    sections.push(rows::section(
        t!("Check"),
        None,
        Some(t!("Sikemux runs it on each commit, and agents run it on a card's change when its pull request has no CI.").into()),
        false,
        rows::row(
            t!("Check command"),
            Some(if invalid {
                t!("sikemux.json has mistakes; fix them to change the check.")
            } else {
                t!("Saved in sikemux.json for everyone. Leave it empty for none.")
            }),
            div().w(px(240.)).child(Field::new(&settings.check).mono()),
            cx,
        ),
        cx,
    ));
    sections
}

fn git(
    bench: &Workbench,
    settings: &PlaybookTab,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let itself = bench
        .project_at(folder)
        .is_some_and(|project| project.git.is_some());
    let preferences = bench.preferences();
    let chosen = preferences.default_git_repos.get(folder).cloned();
    let body: AnyElement = match &settings.repos {
        _ if itself => rows::note(
            t!("This project folder is a repository itself, so its Git views use it."),
            cx,
        ),
        None => rows::note(t!("Looking for repositories…"), cx),
        Some(repos) if repos.is_empty() => rows::note(
            t!("There is no repository in this folder or the folders directly inside it."),
            cx,
        ),
        Some(repos) => {
            let choice = |id: SharedString,
                          on: bool,
                          mark: Option<Icon>,
                          name: String,
                          detail: String,
                          changes: u64,
                          pick: Option<String>| {
                let (this, folder, repos) = (
                    this.clone(),
                    folder.to_owned(),
                    preferences.default_git_repos.clone(),
                );
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap(SPACE_2H)
                    .px(SPACE_3H)
                    .py(px(9.))
                    .border_b(crate::theme::border())
                    .border_color(t.line_soft)
                    .when(on, |row| row.bg(t.surface_chosen))
                    .when(!on, |row| row.hover(|row| row.bg(t.surface_hover)))
                    .children(mark.map(|mark| ui::icon(mark, 12.).text_color(t.text_secondary)))
                    .child(
                        div()
                            .text_size(crate::theme::ui_text(TEXT_SM))
                            .text_color(t.text_primary)
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(crate::theme::ui_text(TEXT_2XS_H))
                            .text_color(t.text_tertiary)
                            .child(detail),
                    )
                    .when(changes > 0, |row| {
                        row.child(ui::meta(t!("{changes} changed", changes = changes), cx))
                    })
                    .clicks(move |_, _, cx| {
                        let (repos, pick) = (repos.clone(), pick.clone());
                        this.update(cx, |bench, _| {
                            bench.set_project_map(
                                PreferenceChange::DefaultGitRepos,
                                repos,
                                &folder,
                                pick,
                            )
                        })
                    })
                    .into_any_element()
            };
            let only = repos.len() == 1;
            let first = choice(
                "repo-ask".into(),
                chosen.is_none(),
                None,
                if only {
                    t!("The only one inside")
                } else {
                    t!("Ask each time")
                }
                .to_owned(),
                match repos.as_slice() {
                    [repo] => repo.name.clone(),
                    _ => t!("the Git pane lists them").to_owned(),
                },
                0,
                None,
            );
            let listed = repos.iter().map(|repo| {
                let path = repo.path.clone();
                let branch = repo.branch.as_str();
                choice(
                    SharedString::from(format!("repo-{path}")),
                    chosen.as_deref() == Some(path.as_str()),
                    Some(Icon::Git),
                    repo.name.clone(),
                    if branch.is_empty() {
                        t!("no commits")
                    } else {
                        branch
                    }
                    .to_owned(),
                    repo.changes as u64,
                    Some(path),
                )
            });
            let opened = chosen.as_deref().and_then(|chosen| {
                Path::new(chosen)
                    .file_name()
                    .map(|name| t!("Git views open {name}.", name = name.to_string_lossy()))
            });
            div()
                .child(first)
                .children(listed)
                .children(opened.map(|opened| rows::note(opened, cx)))
                .into_any_element()
        }
    };
    rows::section(
        t!("Default git repository"),
        None,
        Some(t!("When the project folder holds several repositories, its Git pane, the branch in the top bar, the diff pane and new agent worktrees use this one.").into()),
        false,
        body,
        cx,
    )
}

fn config(
    settings: &PlaybookTab,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let Some(config) = &settings.config else {
        return rows::section(
            "sikemux.json",
            None,
            None,
            false,
            rows::note(t!("Reading sikemux.json…"), cx),
            cx,
        );
    };
    let trusted = config.trusted;
    let errors: &[ConfigError] = match &config.load {
        ConfigLoad::Invalid { errors, .. } => errors,
        _ => &[],
    };
    let (label, about) = match (&config.load, trusted) {
        (ConfigLoad::Absent { .. }, _) => (
            t!("Not made yet"),
            t!("Adding a process for the team makes it.").to_owned(),
        ),
        (ConfigLoad::Invalid { .. }, _) => (
            t!("Has mistakes"),
            match errors.len() {
                1 => t!("1 problem; Sikemux ignores the file until it is fixed.").to_owned(),
                count => t!(
                    "{count} problems; Sikemux ignores the file until they are fixed.",
                    count = count
                ),
            },
        ),
        (_, true) => (
            t!("Trusted"),
            t!("Sikemux runs its commands without asking until the file changes.").to_owned(),
        ),
        (_, false) => (
            t!("Not trusted yet"),
            t!("Sikemux asks before it runs any of its commands.").to_owned(),
        ),
    };
    let path = PathBuf::from(match &config.load {
        ConfigLoad::Absent { path }
        | ConfigLoad::Invalid { path, .. }
        | ConfigLoad::Valid { path, .. } => path,
    });
    let (valid, absent) = (
        matches!(config.load, ConfigLoad::Valid { .. }),
        matches!(config.load, ConfigLoad::Absent { .. }),
    );
    let (trusting, opening, folder) = (this.clone(), this.clone(), folder.to_owned());
    let controls = div()
        .flex()
        .gap(SPACE_1H)
        .when(valid && !trusted, |controls| {
            controls.child(
                Button::new("config-trust", t!("Trust"), Variant::Outline).on_click(
                    move |_, _, cx| {
                        trusting.update(cx, |bench, cx| bench.trust_config(&folder, cx))
                    },
                ),
            )
        })
        .when(!absent, |controls| {
            controls.child(
                Button::new("config-open", t!("Open"), Variant::Outline).on_click(
                    move |_, _, cx| opening.update(cx, |bench, cx| bench.open_file(&path, cx)),
                ),
            )
        });
    let mistakes = errors.iter().map(|error| {
        div()
            .flex()
            .gap(SPACE_2)
            .px(SPACE_3H)
            .py(SPACE_1H)
            .text_size(crate::theme::ui_text(TEXT_XS))
            .child(
                div()
                    .font_family(theme::mono_font())
                    .text_color(t.text_secondary)
                    .child(error.path.clone()),
            )
            .child(
                div()
                    .text_color(t.text_tertiary)
                    .child(error.message.clone()),
            )
    });
    rows::section(
        "sikemux.json",
        None,
        Some(t!("The project's actions, processes and preview, checked into the repository for everyone who opens it.").into()),
        false,
        div()
            .child(rows::row_with(None, label, Some(about.into()), controls, cx))
            .children(mistakes),
        cx,
    )
}

/// The command the project checks itself with, when it names one rather than CI.
fn check_command(config: &ProjectConfigRead) -> &str {
    let ConfigLoad::Valid { config, .. } = &config.load else {
        return "";
    };
    match config.check.as_ref().and_then(Stated::given) {
        Some(ProjectCheck::Command(command)) => command,
        _ => "",
    }
}
