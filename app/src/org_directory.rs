//! An organization's projects, open to the person or not: finding one, asking to be let in, or
//! picking the one a project on this computer belongs to.

use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Subscription,
    Window,
};
use sikemux_calls::call;
use sikemux_calls::layout::ActivateProjectParams;
use sikemux_calls::org_catalog::{
    OrgCatalogBreakGlassParams, OrgCatalogCancelRequestParams, OrgCatalogListParams,
    OrgCatalogRequestParams, OrgCatalogSyncParams, OrgDirectory, OrgDirectoryProject,
    OrgProjectAsk, OrgProjectRequest,
};

use sikemux_view::workspace::ProjectInfo;

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_2, SPACE_3, TEXT_2XS_H, TEXT_LG, TEXT_SM, TEXT_XS,
};
use crate::toast;
use crate::ui::{self, dialog, Button, Variant};
use crate::workbench::Workbench;

/// The core refuses a shorter reason, since the audit log keeps it.
const SHORTEST_REASON: usize = 5;
/// Six rows and half of the next, so a longer list shows that it scrolls.
pub(crate) const LIST_HEIGHT: f32 = 358.;

/// What the list is open for.
#[derive(Clone, PartialEq)]
pub(crate) enum Purpose {
    Browse,
    /// What people ask of the org, beside its projects.
    Requests,
    /// Picking the org project this local project is.
    Link(String),
}

/// An organization's projects, while they are open over the window.
pub struct Directory {
    pub(crate) place: Place,
    pub(crate) org_id: String,
    pub(crate) org: String,
    purpose: Purpose,
    query: Entity<InputState>,
    /// What the server answered, once it has.
    pub(crate) read: Option<Result<OrgDirectory, String>>,
    /// What people asked for, once the server has said.
    pub(crate) requests: Option<Result<Rc<Vec<OrgProjectRequest>>, String>>,
    /// The requests that waited on the person when the list was last read.
    pub(crate) followed: BTreeSet<String>,
    pub(crate) busy: HashSet<String>,
    /// The project an admin is letting themselves into, and why.
    entering: Option<(String, Entity<InputState>)>,
    /// The project picked while the rail does not have it yet.
    opening: Option<String>,
    _typed: Subscription,
}

impl Directory {
    pub(crate) fn shows_requests(&self) -> bool {
        self.purpose == Purpose::Requests
    }

    /// Whether the org's own projects and requests are shown, rather than picked from.
    pub(crate) fn browses(&self) -> bool {
        !matches!(self.purpose, Purpose::Link(_))
    }

    /// The name of the org's project `id`, when the person can see it.
    pub(crate) fn project_name(&self, id: &str) -> Option<String> {
        let read = self.read.as_ref()?.as_ref().ok()?;
        let project = read.projects.iter().find(|project| project.id == id)?;
        Some(project.name.clone())
    }

    /// Whether this is still the list opened with `query` as its search.
    pub(crate) fn is(&self, query: &Entity<InputState>) -> bool {
        self.query == *query
    }

    pub(crate) fn search(&self) -> Entity<InputState> {
        self.query.clone()
    }

    fn found(&self, query: &str) -> Vec<&OrgDirectoryProject> {
        let Some(Ok(directory)) = &self.read else {
            return Vec::new();
        };
        let query = query.trim().to_lowercase();
        let about = |project: &OrgDirectoryProject| {
            project
                .description
                .clone()
                .unwrap_or_default()
                .to_lowercase()
        };
        (directory.projects.iter())
            .filter(|project| {
                project.name.to_lowercase().contains(&query) || about(project).contains(&query)
            })
            .collect()
    }
}

/// Whether an org could be asked to add `project`'s code. A repository without a remote is known
/// by its first commit, which has no `/`.
fn has_remote(project: &ProjectInfo) -> bool {
    project.repos.iter().any(|repo| {
        let known = repo
            .identity
            .as_deref()
            .and_then(|id| id.split("//").next());
        repo.remote_url.is_some() || known.is_some_and(|id| id.contains('/'))
    })
}

/// Closes the list once the project it was to link has left the rail or is in a catalog.
pub(crate) fn close_if_gone(bench: &mut Workbench) {
    let Some(open) = bench.overlays.org_directory.as_ref() else {
        return;
    };
    let Purpose::Link(project) = &open.purpose else {
        return;
    };
    let stands = (bench.project_on(&open.place, project))
        .is_some_and(|project| project.org_project.is_none());
    if !stands {
        bench.overlays.org_directory = None;
    }
}

impl Workbench {
    pub(crate) fn open_org_directory(
        &mut self,
        place: Place,
        org_id: &str,
        org: &str,
        purpose: Purpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = cx.new(|cx| {
            let state = InputState::new(window, cx).placeholder(t!("Find a project"));
            state.focus(window, cx);
            state
        });
        let typed = cx.subscribe(&query, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.overlays.org_directory = Some(Directory {
            place,
            org_id: org_id.to_owned(),
            org: org.to_owned(),
            purpose,
            query,
            read: None,
            requests: None,
            followed: crate::org_requests::asked_in(self, org_id),
            busy: HashSet::new(),
            entering: None,
            opening: None,
            _typed: typed,
        });
        self.read_directory(cx);
        self.read_requests(cx);
        cx.notify();
    }

    fn read_directory(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.overlays.org_directory else {
            return;
        };
        let list = open.query.clone();
        let asked = Target::new(&self.asks, open.place.clone())
            .request_typed::<call::OrgCatalogDirectory>(OrgCatalogListParams {
                org_id: open.org_id.clone(),
            });
        cx.spawn(async move |bench, cx| {
            let read = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                if let Some(open) = bench.directory_of(&list) {
                    open.read = Some(read.map_err(|error| ui::sentence_case(&error)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The open list, unless it was closed or opened again since `query` was its search.
    fn directory_of(&mut self, query: &Entity<InputState>) -> Option<&mut Directory> {
        (self.overlays.org_directory.as_mut()).filter(|open| open.is(query))
    }

    /// Shows the org's projects, or what people ask of it.
    pub(crate) fn show_directory(&mut self, purpose: Purpose, cx: &mut Context<Self>) {
        if let Some(open) = self.overlays.org_directory.as_mut() {
            open.purpose = purpose;
            cx.notify();
        }
    }

    fn close_directory(&mut self, cx: &mut Context<Self>) {
        self.overlays.org_directory = None;
        cx.notify();
    }

    /// Marks `project` busy while `asked` is out, then changes its row or says what went wrong.
    fn change_row<T: 'static>(
        &mut self,
        project: &str,
        asked: impl std::future::Future<Output = Result<T, String>> + 'static,
        failed: &'static str,
        then: impl FnOnce(&mut OrgDirectoryProject, T) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.overlays.org_directory.as_mut() else {
            return;
        };
        let (list, id) = (open.query.clone(), project.to_owned());
        open.busy.insert(id.clone());
        cx.notify();
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                if let Some(open) = bench.directory_of(&list) {
                    open.busy.remove(&id);
                }
                match answer {
                    Ok(answer) => {
                        let rows = bench
                            .directory_of(&list)
                            .and_then(|open| open.read.as_mut());
                        if let Some(Ok(read)) = rows {
                            if let Some(row) = read.projects.iter_mut().find(|row| row.id == id) {
                                then(row, answer);
                            }
                            return cx.notify();
                        }
                    }
                    Err(error) => {
                        let said = toast::error(format!("{failed}: {error}")).autohide(false);
                        bench.notify(said, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ask_into(&mut self, project: &str, cx: &mut Context<Self>) {
        let Some(open) = &self.overlays.org_directory else {
            return;
        };
        let target_project_id = project.to_owned();
        let shared = (open.read.iter().flatten())
            .flat_map(|read| &read.projects)
            .any(|row| row.id == project && row.has_access);
        let ask = match &open.purpose {
            Purpose::Link(project_id) if shared => OrgProjectAsk::AttachRepo {
                project_id: project_id.clone(),
                target_project_id,
            },
            _ => OrgProjectAsk::AccessProject { target_project_id },
        };
        let asked = Target::new(&self.asks, open.place.clone())
            .request_typed::<call::OrgCatalogRequest>(OrgCatalogRequestParams {
                org_id: open.org_id.clone(),
                ask,
                reason: None,
            });
        self.change_row(
            project,
            asked,
            t!("The request was not sent"),
            |row, request: OrgProjectRequest| row.pending_request_id = Some(request.id),
            cx,
        );
    }

    fn cancel_ask(&mut self, project: &str, request: String, cx: &mut Context<Self>) {
        let Some(open) = &self.overlays.org_directory else {
            return;
        };
        let asked = Target::new(&self.asks, open.place.clone())
            .request_typed::<call::OrgCatalogCancelRequest>(OrgCatalogCancelRequestParams {
                org_id: open.org_id.clone(),
                request_id: request,
            });
        self.change_row(
            project,
            asked,
            t!("The request was not cancelled"),
            |row, _| row.pending_request_id = None,
            cx,
        );
    }

    fn start_entering(&mut self, project: &str, window: &mut Window, cx: &mut Context<Self>) {
        let reason = cx.new(|cx| {
            let state = InputState::new(window, cx).placeholder(t!("Reason for access"));
            state.focus(window, cx);
            state
        });
        if let Some(open) = self.overlays.org_directory.as_mut() {
            open.entering = Some((project.to_owned(), reason));
            cx.notify();
        }
    }

    fn enter_as_admin(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.overlays.org_directory.as_mut() else {
            return;
        };
        let Some((project, reason)) = open.entering.clone() else {
            return;
        };
        let reason = reason.read(cx).value().trim().to_owned();
        if reason.chars().count() < SHORTEST_REASON {
            return;
        }
        open.entering = None;
        let asked = Target::new(&self.asks, open.place.clone())
            .request_typed::<call::OrgCatalogBreakGlass>(OrgCatalogBreakGlassParams {
                org_id: open.org_id.clone(),
                project_id: project.clone(),
                reason,
            });
        self.change_row(
            &project,
            asked,
            t!("Couldn't open as admin"),
            |row, _| {
                row.has_access = true;
                row.pending_request_id = None;
            },
            cx,
        );
    }

    /// Goes to the org project, bringing it into the rail first when it is not there yet.
    fn open_org_project(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(open) = self.overlays.org_directory.as_mut() else {
            return;
        };
        open.opening = Some(id.to_owned());
        let (place, org_id) = (open.place.clone(), open.org_id.clone());
        if self.open_arrived_project(cx) {
            return;
        }
        let asked = Target::new(&self.asks, place).request_typed::<call::OrgCatalogSync>(
            OrgCatalogSyncParams {
                org_id: Some(org_id),
            },
        );
        self.change_row(id, asked, t!("The project did not open"), |_, _| {}, cx);
    }

    /// Goes to the project picked in the list once the rail has it.
    pub(crate) fn open_arrived_project(&mut self, cx: &mut Context<Self>) -> bool {
        let waited = (self.overlays.org_directory.as_ref())
            .and_then(|open| Some((open.place.clone(), open.opening.clone()?)));
        waited.is_some_and(|(place, id)| self.go_to_org_project(&place, &id, cx))
    }

    fn go_to_org_project(&mut self, place: &Place, id: &str, cx: &mut Context<Self>) -> bool {
        let held = self.view_at(place).and_then(|view| {
            let mut projects = view.workspace.projects.iter();
            let found = projects.find(|project| {
                (project.org_project.as_ref()).is_some_and(|link| link.org_project_id == id)
            });
            found.map(|project| project.id.clone())
        });
        let Some(project) = held else {
            return false;
        };
        Target::new(&self.asks, place.clone())
            .call_typed::<call::ActivateProject>(ActivateProjectParams { project });
        self.close_directory(cx);
        true
    }
}

fn row(
    open: &Directory,
    project: &OrgDirectoryProject,
    admin: bool,
    remote: bool,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let small = |name: &str, label: String, variant: Variant| {
        let id = SharedString::from(format!("org-directory-{name}-{}", project.id));
        Button::new(id, label, variant).sized(24., 9., TEXT_XS)
    };
    let id = project.id.clone();
    let ask = |label: String| {
        let id = id.clone();
        small("ask", label, Variant::Outline)
            .on_click(cx.listener(move |bench, _, _, cx| bench.ask_into(&id, cx)))
    };
    let ends = div().flex().flex_none().items_center().gap(SPACE_1);
    let ends = if open.busy.contains(&project.id) {
        ends.child(ui::working(12., t.text_tertiary))
    } else if let Some(request) = project.pending_request_id.clone() {
        let id = id.clone();
        ends.child(ui::Tag::new(t!("Requested"))).child(
            small("cancel", t!("Cancel").to_owned(), Variant::Ghost).on_click(
                cx.listener(move |bench, _, _, cx| bench.cancel_ask(&id, request.clone(), cx)),
            ),
        )
    } else {
        match &open.purpose {
            _ if !project.has_access => {
                let enter = admin.then(|| {
                    let id = id.clone();
                    small("enter", t!("Enter as admin…").to_owned(), Variant::Ghost).on_click(
                        cx.listener(move |bench, _, window, cx| {
                            bench.start_entering(&id, window, cx)
                        }),
                    )
                });
                ends.children(enter)
                    .child(ask(t!("Request access").to_owned()))
            }
            Purpose::Link(local) if project.can_manage => {
                let (place, local) = (open.place.clone(), local.clone());
                let into = (
                    open.org_id.clone(),
                    project.id.clone(),
                    project.name.clone(),
                );
                ends.child(
                    small("link", t!("Link").to_owned(), Variant::Outline).on_click(cx.listener(
                        move |bench, _, _, cx| {
                            bench.close_directory(cx);
                            bench.connect_project(place.clone(), local.clone(), into.clone(), cx)
                        },
                    )),
                )
            }
            Purpose::Link(_) => {
                let ask = ask(t!("Ask to add").to_owned());
                ends.child(match remote {
                    true => ask,
                    false => ask
                        .disabled(true)
                        .tooltip(t!("Your project has no repository with a remote to add")),
                })
            }
            Purpose::Browse | Purpose::Requests => ends.child(
                small("open", t!("Open").to_owned(), Variant::Outline).on_click({
                    let id = id.clone();
                    cx.listener(move |bench, _, _, cx| bench.open_org_project(&id, cx))
                }),
            ),
        }
    };
    let repos = match project.repo_count {
        0 => None,
        1 => Some(t!("1 repository").to_owned()),
        count => Some(t!("{count} repositories", count = count)),
    };
    let about = [project.description.clone(), repos];
    let about: Vec<String> = about
        .into_iter()
        .flatten()
        .filter(|word| !word.is_empty())
        .collect();
    let name = div()
        .truncate()
        .text_size(theme::ui_text(TEXT_SM))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text_primary)
        .child(SharedString::from(project.name.clone()));
    let line = div()
        .py(SPACE_2)
        .min_h(px(48.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::org_mark(&open.org, &open.org_id, 16., cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(name)
                .when(!about.is_empty(), |words| {
                    words.child(
                        div()
                            .truncate()
                            .text_size(theme::ui_text(TEXT_2XS_H))
                            .text_color(t.text_tertiary)
                            .child(about.join(" · ")),
                    )
                }),
        )
        .child(ends);
    let entering = (open.entering.as_ref()).filter(|(id, _)| *id == project.id);
    div()
        .child(line)
        .children(entering.map(|(_, reason)| entering_block(reason, cx)))
        .into_any_element()
}

/// Why an admin is letting themselves in, under the project's row.
fn entering_block(reason: &Entity<InputState>, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx);
    let short = reason.read(cx).value().trim().chars().count() < SHORTEST_REASON;
    div()
        .pb(SPACE_3)
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(ui::Field::new(reason).small()),
                )
                .child(
                    Button::new("org-enter-cancel", t!("Cancel"), Variant::Ghost)
                        .sized(24., 9., TEXT_XS)
                        .on_click(cx.listener(|bench, _, _, cx| {
                            if let Some(open) = bench.overlays.org_directory.as_mut() {
                                open.entering = None;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new("org-enter-yes", t!("Enter"), Variant::Outline)
                        .sized(24., 9., TEXT_XS)
                        .disabled(short)
                        .on_click(cx.listener(|bench, _, _, cx| bench.enter_as_admin(cx))),
                ),
        )
        .child(
            div()
                .text_size(theme::ui_text(TEXT_XS))
                .line_height(theme::ui_text(TEXT_LG))
                .text_color(t.text_tertiary)
                .child(t!("The audit log keeps your name and this reason.")),
        )
        .into_any_element()
}

/// The list's place while there is nothing to list in it.
pub(crate) fn blank(icon: Icon, title: String, why: Option<String>) -> AnyElement {
    let state = ui::EmptyState::new(icon, title);
    centred(match why {
        Some(why) => state.why(why),
        None => state,
    })
}

/// The list's place while it is being read.
pub(crate) fn reading(cx: &App) -> AnyElement {
    centred(ui::working(16., Tokens::get(cx).text_tertiary))
}

fn centred(held: impl IntoElement) -> AnyElement {
    div()
        .h(px(200.))
        .flex()
        .items_center()
        .justify_center()
        .child(held)
        .into_any_element()
}

pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let open = bench.overlays.org_directory.as_ref()?;
    let t = Tokens::get(cx).clone();
    let admin = crate::servers::is_org_admin(bench, &open.org_id);
    let remote = match &open.purpose {
        Purpose::Browse | Purpose::Requests => false,
        Purpose::Link(id) => bench.project_on(&open.place, id).is_some_and(has_remote),
    };
    let query = open.query.read(cx).value();
    let found = open.found(&query);
    let list = match &open.read {
        None => reading(cx),
        Some(Err(why)) => blank(
            Icon::Warning,
            t!("Couldn't read {org}'s projects", org = open.org),
            Some(why.clone()),
        ),
        Some(Ok(_)) if found.is_empty() && !query.trim().is_empty() => {
            blank(Icon::Search, t!("Nothing matches").to_owned(), None)
        }
        Some(Ok(_)) if found.is_empty() => blank(
            Icon::Folder,
            t!("No projects to show").to_owned(),
            Some(t!(
                "Projects in {org} that you can open or ask about are listed here.",
                org = open.org
            )),
        ),
        Some(Ok(_)) => div()
            .id("org-directory-list")
            .max_h(px(LIST_HEIGHT))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .children(found.into_iter().enumerate().map(|(at, project)| {
                div()
                    .flex_none()
                    .when(at > 0, |held| {
                        held.border_t(theme::border()).border_color(t.border)
                    })
                    .child(row(open, project, admin, remote, cx))
            }))
            .into_any_element(),
    };
    let title = match &open.purpose {
        Purpose::Browse | Purpose::Requests => t!("{org} projects", org = open.org),
        Purpose::Link(project) => {
            let name = &bench.project_on(&open.place, project)?.name;
            t!(
                "Link {name} to a project in {org}",
                name = name,
                org = open.org
            )
        }
    };
    let body = dialog::marked_body()
        .pt(SPACE_2)
        .gap(SPACE_2)
        .children(crate::org_requests::tabs(open, admin, cx))
        .map(|body| match open.purpose {
            Purpose::Requests => body.child(crate::org_requests::queue(open, cx)),
            _ => body
                .child(ui::Field::new(&open.query).icon(Icon::Search))
                .child(list),
        })
        .into_any_element();
    let this = cx.entity();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.close_directory(cx)))
    };
    // Enter in the reason lets the admin in; anywhere else it answers nothing.
    let yes: dialog::Answer =
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.enter_as_admin(cx)));
    let foot = dialog::hinted_foot(dialog::escape(t!("close"), cx), cx).child(dialog::button(
        "org-directory-close",
        t!("Close").into(),
        None,
        close.clone(),
        cx,
    ));
    let head = dialog::head(Some(Icon::Folder.into()), title.into(), cx);
    Some(dialog::framed(px(560.), head, body, foot, yes, close, cx).into_any_element())
}
