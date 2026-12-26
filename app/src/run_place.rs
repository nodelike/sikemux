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

fn is_host_of(view: &DeviceView, org: &str) -> bool {
    view.shed.as_ref().is_some_and(|shed| shed.org_id == org)
}

impl Workbench {
    fn held_at(&self, place: &Place, project: &str) -> Option<&ProjectInfo> {
        let view = self.feeds.at(place)?.view.as_deref()?;
        (view.workspace.projects.iter()).find(|held| held.id == project)
    }

    pub(crate) fn runs_at(&self, place: &Place, project: &str) -> RunsAt {
        let Some(link) = self.held_at(place, project).and_then(kept) else {
            return RunsAt::There;
        };
        let here = self.feeds.at(place).and_then(|feed| feed.view.as_deref());
        if here.is_some_and(|view| is_host_of(view, &link.org_id)) {
            return RunsAt::There;
        }
        let same = |held: &&ProjectInfo| {
            (held.org_project.as_ref())
                .is_some_and(|other| other.org_project_id == link.org_project_id)
        };
        (self.feeds.hosts())
            .filter(|(_, feed)| feed.reached)
            .find_map(|(host, feed)| {
                let view = feed.view.as_deref()?;
                let held = (is_host_of(view, &link.org_id))
                    .then(|| view.workspace.projects.iter().find(same))??;
                Some(RunsAt::OrgHost {
                    host: host.clone(),
                    project: held.id.clone(),
                })
            })
            .unwrap_or(RunsAt::Nowhere)
    }

    /// Whether new work in `project` starts on the host at `place` itself.
    pub(crate) fn runs_there(&self, place: &Place, project: &str) -> bool {
        matches!(self.runs_at(place, project), RunsAt::There)
    }

    /// Opens a new chat with `launcher` in `project`, on the organization's host when its work
    /// is kept there.
    pub(crate) fn open_chat_where_it_runs(
        &mut self,
        place: Place,
        launcher: String,
        project: &str,
        mode: Option<PermissionMode>,
        cx: &mut Context<Self>,
    ) {
        match self.runs_at(&place, project) {
            RunsAt::There => {
                Target::new(&self.asks, place).open_new_chat(launcher, project.to_owned(), mode)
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
                    .map(|known| known.id.clone());
                let Some(launcher) = there else {
                    let name = self.host_name(&host);
                    return self.notify(
                        toast::error(t!("{host} has no agent to start", host = name)),
                        cx,
                    );
                };
                Target::new(&self.asks, Place::Account(host.clone()))
                    .open_new_chat(launcher, project, mode);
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
                self.open_chat_where_it_runs(place, launcher, project, None, cx)
            }
            // The organization's host has agents of its own, whatever this one lacks.
            None if !self.runs_there(&place, project) => {
                self.open_chat_where_it_runs(place, String::new(), project, None, cx)
            }
            None => self.toggle_agent_palette(window, cx),
        }
    }
}

/// The line atop a project that says its work runs on the organization's host.
pub(crate) fn kept_line(bench: &Workbench, project: &ProjectInfo, cx: &App) -> Option<AnyElement> {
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
