//! Where new work in a project starts. An organization can ask for a project's work to run
//! only on a host of its own.

use gpui_kit::{
    div, px, AnyElement, App, Context, IntoElement, ParentElement, SharedString, Styled, Window,
};
use sikemux_view::device::DeviceView;
use sikemux_view::org_catalog::{OrgProjectLink, ProjectExecutionPolicy};
use sikemux_view::workspace::ProjectInfo;
use sikemux_wire::protocol::PermissionMode;

use crate::core::Target;
use crate::hosts::{HostChoice, Place};
use crate::icons::Icon;
use crate::org_projects::Access;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, TEXT_SM};
use crate::workbench::Workbench;
use crate::{toast, ui};

pub(crate) enum RunsAt {
    /// The host asked for.
    There,
    /// The organization's host `host`, where the same project is called `project`.
    OrgHost { host: String, project: String },
    /// Only the organization's host will do, and none that has the project answers.
    Nowhere,
}

/// The organization's rule for `project`, when it keeps the work on its own host.
fn kept(project: &ProjectInfo) -> Option<&OrgProjectLink> {
    (project.org_project.as_ref())
        .filter(|link| link.execution_policy == Some(ProjectExecutionPolicy::ShedOnly))
}

fn takes_work_of(view: &DeviceView, org: &str) -> bool {
    view.shed
        .as_ref()
        .is_some_and(|shed| shed.takes_work_of(org))
}

/// Whether `project` has files on its host, is getting them, or could get them.
pub(crate) fn has_files(project: &ProjectInfo) -> bool {
    !project.local_roots().is_empty()
        || project.cloning.is_some()
        || crate::org_projects::elsewhere(project).next().is_some()
}

impl Workbench {
    fn held_at(&self, place: &Place, project: &str) -> Option<&ProjectInfo> {
        let view = self.feeds.at(place)?.view.as_deref()?;
        (view.workspace.projects.iter()).find(|held| held.id == project)
    }

    /// Whether the organization's host runs `project` and has an agent to run it with.
    pub(crate) fn org_host_ready(&self, place: &Place, project: &str) -> bool {
        match self.runs_at(place, project) {
            RunsAt::OrgHost { host, .. } => !self.launchers_at(&Place::Account(host)).is_empty(),
            RunsAt::There | RunsAt::Nowhere => false,
        }
    }

    pub(crate) fn runs_at(&self, place: &Place, project: &str) -> RunsAt {
        let Some(link) = self.held_at(place, project).and_then(kept) else {
            return RunsAt::There;
        };
        let here = self.feeds.at(place).and_then(|feed| feed.view.as_deref());
        if here.is_some_and(|view| takes_work_of(view, &link.org_id)) {
            return RunsAt::There;
        }
        let same = |held: &&ProjectInfo| {
            (held.org_project.as_ref())
                .is_some_and(|other| other.org_project_id == link.org_project_id)
        };
        (self.feeds.hosts())
            .filter(|(_, feed)| feed.reached)
            .filter_map(|(host, feed)| {
                let view = feed.view.as_deref()?;
                let held = (takes_work_of(view, &link.org_id))
                    .then(|| view.workspace.projects.iter().find(same))??;
                Some((host, held, view.workspace.launchers.is_empty()))
            })
            .min_by_key(|(_, _, no_agents)| *no_agents)
            .map_or(RunsAt::Nowhere, |(host, held, _)| RunsAt::OrgHost {
                host: host.clone(),
                project: held.id.clone(),
            })
    }

    /// The core that runs work of `project`, held on the host at `place`, with the project's id
    /// there. Says why when none will.
    pub(crate) fn work_target(
        &self,
        place: Place,
        project: &str,
        cx: &mut Context<Self>,
    ) -> Option<(Target, String)> {
        match self.runs_at(&place, project) {
            RunsAt::There => Some((Target::new(&self.asks, place), project.to_owned())),
            RunsAt::OrgHost { host, project } => {
                Some((Target::new(&self.asks, Place::Account(host)), project))
            }
            RunsAt::Nowhere => {
                self.say_kept(&place, project, cx);
                None
            }
        }
    }

    /// Whether the project in front runs terminals and processes of its own on this host.
    pub(crate) fn runs_processes(&self) -> bool {
        self.project()
            .is_none_or(|project| self.runs_processes_of(&self.place(), project))
    }

    /// Whether `project`, held on the host at `place`, runs terminals and processes of its own
    /// there.
    pub(crate) fn runs_processes_of(&self, place: &Place, project: &ProjectInfo) -> bool {
        has_files(project) && self.runs_there(place, &project.id)
    }

    /// Why no chat can start in the project in front, when none can.
    pub(crate) fn no_chat_reason(&self) -> Option<SharedString> {
        let (place, project) = (self.place(), self.project()?);
        matches!(self.runs_at(&place, &project.id), RunsAt::Nowhere)
            .then(|| self.kept_words(&place, project))?
    }

    /// Whether new work in `project` starts on the host at `place` itself.
    pub(crate) fn runs_there(&self, place: &Place, project: &str) -> bool {
        matches!(self.runs_at(place, project), RunsAt::There)
    }

    /// Whether work of `project`, held in front, may be sent to `host`, or stay where it is
    /// without one.
    pub(crate) fn may_run_on(&self, project: &str, host: Option<&str>) -> bool {
        match (self.runs_at(&self.place(), project), host) {
            (RunsAt::There, None) => true,
            (RunsAt::There, Some(host)) => self
                .held_at(&self.place(), project)
                .and_then(kept)
                .is_none_or(|link| self.is_org_host(host, &link.org_id)),
            (RunsAt::OrgHost { host: org, .. }, Some(host)) => org == host,
            (RunsAt::OrgHost { .. }, None) | (RunsAt::Nowhere, _) => false,
        }
    }

    fn is_org_host(&self, host: &str, org: &str) -> bool {
        (self.feeds.host(host).and_then(|feed| feed.view.as_deref()))
            .is_some_and(|view| takes_work_of(view, org))
    }

    /// Opens a new chat with `launcher` in `project`, on the organization's host when its work
    /// is kept there.
    pub(crate) fn open_chat_where_it_runs(
        &mut self,
        place: Place,
        launcher: String,
        project: &str,
        mode: Option<PermissionMode>,
        model: (Option<String>, Option<String>),
        cx: &mut Context<Self>,
    ) {
        match self.runs_at(&place, project) {
            RunsAt::There => {
                let (target, project) = (Target::new(&self.asks, place), project.to_owned());
                match model.0.is_some() {
                    true => target.start_chat_as(launcher, project, mode, model, None),
                    false => target.open_new_chat(launcher, project, mode),
                }
            }
            RunsAt::OrgHost { host, project } => {
                let provider = launcher.split(':').next().unwrap_or(&launcher).to_owned();
                let there = (self.feeds.host(&host).and_then(|feed| feed.view.as_deref()))
                    .and_then(|view| {
                        let launchers = &view.workspace.launchers;
                        (launchers.iter())
                            .find(|known| known.provider == provider)
                            .or(launchers.first())
                    })
                    .map(|known| (known.id.clone(), known.provider.clone()));
                let Some((launcher, started)) = there else {
                    let name = self.host_name(&host);
                    return self.notify(
                        toast::error(t!("{host} has no agent to start", host = name)),
                        cx,
                    );
                };
                let target = Target::new(&self.asks, Place::Account(host.clone()));
                if started == provider && model.0.is_some() {
                    target.start_chat_as(launcher, project, mode, model, None);
                } else {
                    target.open_new_chat(launcher, project, mode);
                }
                if !provider.is_empty() && started != provider {
                    let words = t!(
                        "{host} doesn't have {wanted}, so {started} started instead.",
                        host = self.host_name(&host),
                        wanted = self.agent_name(&provider),
                        started = self.agent_name(&started)
                    );
                    self.notify(toast::info(words), cx);
                }
                self.choose_host(HostChoice::Account(host), cx);
            }
            RunsAt::Nowhere => self.say_kept(&place, project, cx),
        }
    }

    /// Says why nothing of `project` starts on the host at `place`.
    pub(crate) fn say_kept(&self, place: &Place, project: &str, cx: &mut Context<Self>) {
        let words = (self.held_at(place, project)).and_then(|held| self.kept_words(place, held));
        if let Some(words) = words {
            self.notify(toast::error(words), cx);
        }
    }

    /// Where the work of `project`, held on the host at `place`, runs instead.
    pub(crate) fn kept_words(&self, place: &Place, project: &ProjectInfo) -> Option<SharedString> {
        let org = || {
            crate::org_projects::org_of(self, project)
                .map_or_else(|| t!("Your team").to_owned(), |(_, org)| org.to_owned())
        };
        match self.runs_at(place, &project.id) {
            RunsAt::There => None,
            RunsAt::OrgHost { host, .. } => Some(
                t!(
                    "{org} runs this project on {host}. New chats start there.",
                    org = org(),
                    host = self.host_name(&host)
                )
                .into(),
            ),
            RunsAt::Nowhere => Some(
                t!(
                    "{org} runs this project on its own host, which isn't reachable from here right now.",
                    org = org()
                )
                .into(),
            ),
        }
    }

    /// Starts a chat with the agent the rail starts with, or offers every agent when there is
    /// none to start.
    pub(crate) fn start_usual_chat(
        &mut self,
        place: Place,
        project: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.launcher() {
            Some(launcher) => {
                let launcher = self.new_chat_launcher(launcher);
                self.open_chat_where_it_runs(place, launcher, project, None, (None, None), cx)
            }
            // The organization's host has agents of its own, whatever this one lacks.
            None if !self.runs_there(&place, project) => {
                self.open_chat_where_it_runs(place, String::new(), project, None, (None, None), cx)
            }
            None => self.toggle_agent_palette(window, cx),
        }
    }
}

/// The line atop a project that says its work runs on the organization's host.
pub(crate) fn kept_line(bench: &Workbench, project: &ProjectInfo, cx: &App) -> Option<AnyElement> {
    if Access::of(project).ended() {
        return None;
    }
    let t = Tokens::get(cx);
    let words = bench.kept_words(&bench.place(), project)?;
    Some(
        div()
            .min_h(px(40.))
            .py(SPACE_1H)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .text_size(theme::ui_text(TEXT_SM))
            .text_color(t.text_secondary)
            .child(
                ui::icon(Icon::Server, 14.)
                    .flex_none()
                    .text_color(t.text_tertiary),
            )
            .child(div().flex_1().min_w_0().child(words))
            .into_any_element(),
    )
}
