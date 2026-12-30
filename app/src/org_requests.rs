//! What people ask of an organization's project managers: changing a request before approving it,
//! and asking for a project that has no folder on this computer yet.

mod queue;

use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
};
use sikemux_calls::call;
use sikemux_calls::org_catalog::{
    OrgCatalogApproveRequestParams, OrgCatalogListParams, OrgCatalogRejectRequestParams,
    OrgCatalogRequestParams, OrgProjectAsk,
};
use sikemux_view::calls::CallState;
use sikemux_view::org_catalog::{
    GitProvider, OrgProjectRequestCall, ProjectDefaultAccess, ProjectRequestKind,
    ProjectRequestResolutionKind, ProjectRole, ProposedProjectRepo,
};

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::org_sharing::{small_note, who_sees};
use crate::theme::{self, Tokens, SPACE_1, SPACE_2, SPACE_3, TEXT_SM};
use crate::toast;
use crate::ui::{self, dialog, select_across, IconButton, Pick, Segmented};
use crate::workbench::Workbench;

pub(crate) use queue::{queue, tabs};

/// How tall the review grows before it scrolls.
const REVIEW_HEIGHT: f32 = 600.;
/// How wide the boxes of a marked sheet are.
const BOX_WIDTH: f32 = 364.;
const ROLES: [ProjectRole; 3] = [
    ProjectRole::Lead,
    ProjectRole::Contributor,
    ProjectRole::Viewer,
];

pub(crate) fn provider_mark(provider: GitProvider) -> Icon {
    match provider {
        GitProvider::Github => Icon::Github,
        GitProvider::Gitlab => Icon::Gitlab,
        GitProvider::BitbucketCloud | GitProvider::BitbucketDc => Icon::Bitbucket,
        GitProvider::Generic => Icon::Folder,
    }
}

pub(crate) fn role_name(role: ProjectRole) -> &'static str {
    match role {
        ProjectRole::Lead => t!("Lead"),
        ProjectRole::Contributor => t!("Contributor"),
        ProjectRole::Viewer => t!("Viewer"),
    }
}

/// Whether the project asked for would be seen by the whole organization.
pub(crate) fn seen_by_all(request: &OrgProjectRequestCall) -> bool {
    request.proposed_default_access == Some(ProjectDefaultAccess::AllMembers)
}

/// Whether this app knows what the request asks for well enough to change it.
pub(crate) fn can_change(request: &OrgProjectRequestCall) -> bool {
    request.kind != ProjectRequestKind::Unknown
}

/// The open requests that wait on the person in `org`.
pub(crate) fn asked_in(bench: &Workbench, org: &str) -> BTreeSet<String> {
    bench
        .views()
        .flat_map(|(_, view)| view.calls.iter())
        .filter(|call| call.state == CallState::Open)
        .filter_map(|call| call.org_project_request.as_ref())
        .filter(|request| request.org_id == org)
        .map(|request| request.request_id.clone())
        .collect()
}

/// Keeps what is open over the window in step with the asks: a review closes once someone else
/// answered its request, and the list of requests is read again.
pub(crate) fn follow_asks(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let answered = (bench.overlays.reviewing_request.as_ref())
        .filter(|open| open.working.is_none())
        .and_then(|open| open.call.as_deref())
        .is_some_and(|id| {
            !(bench.call_at(id)).is_some_and(|(_, call)| call.state == CallState::Open)
        });
    if answered {
        bench.overlays.reviewing_request = None;
    }
    bench.follow_requests(cx);
}

#[derive(Clone, Copy, PartialEq)]
enum Answer {
    Approve,
    Reject,
}

/// A request being changed before it is approved, or rejected with a note.
pub struct Reviewing {
    place: Place,
    /// The ask it was opened from, which the request leaves with.
    call: Option<String>,
    request: OrgProjectRequestCall,
    who: String,
    /// What approving does, for a request that brings a project or code.
    becomes: Option<ProjectRequestResolutionKind>,
    can_create_projects: bool,
    name: Entity<InputState>,
    about: Entity<InputState>,
    access: ProjectDefaultAccess,
    discoverable: bool,
    /// The projects the code could join, once read: id and name.
    targets: Vec<(SharedString, SharedString)>,
    target: Option<SharedString>,
    repos: Vec<ProposedProjectRepo>,
    link: Entity<InputState>,
    role: Option<ProjectRole>,
    trust: bool,
    note: Entity<InputState>,
    working: Option<Answer>,
    refused: Option<SharedString>,
    _typed: Vec<Subscription>,
}

impl Reviewing {
    fn creates(&self) -> bool {
        self.becomes == Some(ProjectRequestResolutionKind::CreateProject)
    }

    fn attaches(&self) -> bool {
        self.becomes == Some(ProjectRequestResolutionKind::AttachRepo)
    }

    fn coded(&self, cx: &App) -> bool {
        !self.repos.is_empty() || !typed(&self.link, cx).is_empty()
    }

    /// Whether everything approving needs is there.
    fn ready(&self, cx: &App) -> bool {
        match self.becomes {
            Some(ProjectRequestResolutionKind::CreateProject) => !typed(&self.name, cx).is_empty(),
            Some(ProjectRequestResolutionKind::AttachRepo) => {
                self.target.is_some() && self.coded(cx)
            }
            None => true,
        }
    }

    /// The role the request leaves its sender with when nobody picks one.
    fn usual_role(&self) -> Option<ProjectRole> {
        match self.becomes {
            Some(ProjectRequestResolutionKind::CreateProject) => Some(ProjectRole::Lead),
            Some(ProjectRequestResolutionKind::AttachRepo) => None,
            None => (self.request.requested_role).or(Some(ProjectRole::Contributor)),
        }
    }

    fn approval(&self, cx: &App) -> OrgCatalogApproveRequestParams {
        let name = typed(&self.name, cx);
        let about = typed(&self.about, cx);
        let creates = self.creates();
        let renamed = self.request.proposed_name.as_deref() != Some(name.as_str());
        let reworded = self
            .request
            .proposed_description
            .as_deref()
            .unwrap_or_default()
            != about;
        let link = typed(&self.link, cx);
        let links = self.becomes.is_some() && !link.is_empty();
        OrgCatalogApproveRequestParams {
            org_id: self.request.org_id.clone(),
            request_id: self.request.request_id.clone(),
            resolution_kind: self.becomes,
            target_project_id: (self.target.as_ref())
                .filter(|_| self.attaches())
                .map(ToString::to_string),
            name: (creates && renamed).then_some(name),
            slug: None,
            description: (creates && reworded).then_some(about),
            default_access: creates.then_some(self.access),
            discoverable: creates
                .then_some(self.discoverable && self.access == ProjectDefaultAccess::AssignedOnly),
            repos: self.becomes.map(|_| self.repos.clone()),
            add_remotes: links.then_some(link).into_iter().collect(),
            role_override: self.role,
            add_repo_rules: (self.trust && self.coded(cx)).then_some(true),
            decision_note: self.note(cx),
        }
    }

    fn note(&self, cx: &App) -> Option<String> {
        Some(typed(&self.note, cx)).filter(|note| !note.is_empty())
    }
}

fn typed(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().trim().to_owned()
}

fn input(
    value: Option<String>,
    hint: &'static str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Entity<InputState> {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx).placeholder(hint);
        if let Some(value) = value {
            state.set_value(value, window, cx);
        }
        state
    })
}

/// Draws the window again as the person types in `input`, forgetting what was refused.
fn redraw_as_typed(
    input: &Entity<InputState>,
    forget: fn(&mut Workbench),
    cx: &mut Context<Workbench>,
) -> Subscription {
    cx.subscribe(input, move |bench, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            forget(bench);
            cx.notify();
        }
    })
}

impl Workbench {
    /// Opens the request behind the ask `id`, to change it before approving.
    pub(crate) fn review_asked_request(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = self.call_at(id).and_then(|(place, call)| {
            let who = call.from_person.as_ref()?.name.clone();
            Some((place, call.org_project_request.clone()?, who))
        });
        if let Some((place, request, who)) = found {
            self.review_request(place, Some(id.to_owned()), request, who, window, cx);
        }
    }

    pub(crate) fn review_request(
        &mut self,
        place: Place,
        call: Option<String>,
        request: OrgProjectRequestCall,
        who: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The list of requests knows no ask, though one may stand for the same request.
        let call = call.or_else(|| {
            let mut asks = self.views().flat_map(|(_, view)| view.calls.iter());
            let ask = asks.find(|call| {
                call.state == CallState::Open
                    && (call.org_project_request.as_ref()).is_some_and(|held| {
                        (&held.org_id, &held.request_id) == (&request.org_id, &request.request_id)
                    })
            });
            ask.map(|call| call.id.clone())
        });
        let admin = crate::servers::is_org_admin(self, &request.org_id);
        let becomes = match request.kind {
            ProjectRequestKind::CreateProject => Some(ProjectRequestResolutionKind::CreateProject),
            ProjectRequestKind::AttachRepo => Some(ProjectRequestResolutionKind::AttachRepo),
            ProjectRequestKind::AccessProject => None,
            ProjectRequestKind::Unknown => return,
        };
        let name = input(
            request.proposed_name.clone(),
            t!("Project name"),
            window,
            cx,
        );
        let about = input(
            request.proposed_description.clone(),
            t!("Optional"),
            window,
            cx,
        );
        let link = input(None, t!("Paste a repository link"), window, cx);
        let note = input(None, t!("Optional"), window, cx);
        let forget = |bench: &mut Workbench| {
            if let Some(open) = bench.overlays.reviewing_request.as_mut() {
                open.refused = None;
            }
        };
        let typed = [&name, &link].map(|input| redraw_as_typed(input, forget, cx));
        let target = request.target_project_id.clone().map(SharedString::from);
        let target_name = request.target_project_name.clone().map(SharedString::from);
        self.overlays.reviewing_request = Some(Reviewing {
            place: place.clone(),
            call,
            who,
            becomes,
            can_create_projects: admin,
            name,
            about,
            access: (request.proposed_default_access).unwrap_or(ProjectDefaultAccess::AssignedOnly),
            discoverable: request.proposed_discoverable,
            targets: target.clone().zip(target_name).into_iter().collect(),
            target,
            repos: request.proposed_repos.clone(),
            link,
            role: None,
            trust: false,
            note: note.clone(),
            working: None,
            refused: None,
            _typed: typed.into(),
            request: request.clone(),
        });
        cx.notify();
        if becomes.is_none() {
            return;
        }
        let asked = Target::new(&self.asks, place).request_typed::<call::OrgCatalogDirectory>(
            OrgCatalogListParams {
                org_id: request.org_id,
            },
        );
        cx.spawn(async move |bench, cx| {
            let Ok(read) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                let Some(open) = bench.review_of(&note) else {
                    return;
                };
                open.can_create_projects = read.can_create_projects;
                for row in read.projects {
                    let id = SharedString::from(row.id);
                    let known = open.targets.iter().any(|(held, _)| *held == id);
                    if !known && (admin || row.can_manage) {
                        open.targets.push((id, row.name.into()));
                    }
                }
                sikemux_base::sort::by_key(&mut open.targets, |(_, name)| name.to_lowercase());
                cx.notify();
            });
        })
        .detach();
    }

    /// The open review, unless it was closed or opened again since `note` was its note.
    fn review_of(&mut self, note: &Entity<InputState>) -> Option<&mut Reviewing> {
        (self.overlays.reviewing_request.as_mut()).filter(|open| open.note == *note)
    }

    fn change_review(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Reviewing)) {
        let open = self.overlays.reviewing_request.as_mut();
        if let Some(open) = open.filter(|open| open.working.is_none()) {
            open.refused = None;
            change(open);
            cx.notify();
        }
    }

    fn answer_review(&mut self, answer: Answer, cx: &mut Context<Self>) {
        let Some(open) = self.overlays.reviewing_request.as_ref() else {
            return;
        };
        if open.working.is_some() || (answer == Answer::Approve && !open.ready(cx)) {
            return;
        }
        let target = Target::new(&self.asks, open.place.clone());
        let note = open.note.clone();
        let asked: std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>>>> =
            match answer {
                Answer::Approve => {
                    let asked =
                        target.request_typed::<call::OrgCatalogApproveRequest>(open.approval(cx));
                    Box::pin(async move { asked.await.map(drop) })
                }
                Answer::Reject => {
                    let asked = target.request_typed::<call::OrgCatalogRejectRequest>(
                        OrgCatalogRejectRequestParams {
                            org_id: open.request.org_id.clone(),
                            request_id: open.request.request_id.clone(),
                            decision_note: open.note(cx),
                        },
                    );
                    Box::pin(async move { asked.await.map(drop) })
                }
            };
        self.change_review(cx, |open| open.working = Some(answer));
        cx.spawn(async move |bench, cx| {
            let answered = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                match (answered, bench.review_of(&note)) {
                    (Ok(()), open) => {
                        if open.is_some() {
                            bench.overlays.reviewing_request = None;
                        }
                        bench.notify(toast::success(answered_words(answer)), cx);
                        bench.read_requests(cx);
                    }
                    (Err(error), Some(open)) => {
                        open.working = None;
                        open.refused = Some(ui::sentence_case(&error).into());
                        bench.read_requests(cx);
                    }
                    (Err(error), None) => {
                        let title = t!("The request was not answered");
                        let said = toast::error(format!("{title}: {error}")).autohide(false);
                        bench.notify(said, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn close_request_review(&mut self, cx: &mut Context<Self>) {
        self.overlays.reviewing_request = None;
        cx.notify();
    }
}

fn answered_words(answer: Answer) -> &'static str {
    match answer {
        Answer::Approve => t!("Approved"),
        Answer::Reject => t!("Rejected"),
    }
}

/// The repositories the project gets, each with a way out, over a box for one more.
fn repositories(open: &Reviewing, cx: &mut Context<Workbench>) -> Div {
    let t = Tokens::get(cx).clone();
    let rows: Vec<Div> = (open.repos.iter().enumerate())
        .map(|(at, repo)| {
            let id = SharedString::from(format!("review-repo-{at}"));
            div()
                .h(px(32.))
                .flex()
                .items_center()
                .gap(SPACE_2)
                .when(at > 0, |row| {
                    row.border_t(theme::border()).border_color(t.border)
                })
                .child(ui::icon(provider_mark(repo.provider), 14.).text_color(t.text_secondary))
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-name")))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_SM))
                        .text_color(t.text_primary)
                        .child(repo.alias.clone())
                        .tooltip(ui::tooltip(repo.remote_url.clone())),
                )
                .child(
                    IconButton::new(id, Icon::Close, t!("Remove")).on_click(cx.listener(
                        move |bench, _, _, cx| {
                            bench.change_review(cx, |open| {
                                if at < open.repos.len() {
                                    open.repos.remove(at);
                                }
                            })
                        },
                    )),
                )
        })
        .collect();
    let org = open.request.org_name.as_deref();
    let trust = (open.request.can_add_repo_rules && open.coded(cx)).then(|| {
        let this = cx.entity();
        let org = org.unwrap_or(t!("organization"));
        let several = open.repos.len() + usize::from(!typed(&open.link, cx).is_empty()) > 1;
        let label = match several {
            true => t!(
                "Also allow these repositories for other {org} projects",
                org = org
            ),
            false => t!(
                "Also allow this repository for other {org} projects",
                org = org
            ),
        };
        Checkbox::new("review-trust")
            .checked(open.trust)
            .label(label)
            .on_click(move |on, _, cx| {
                let on = *on;
                this.update(cx, |bench, cx| {
                    bench.change_review(cx, |open| open.trust = on)
                })
            })
    });
    let held = (!rows.is_empty()).then(|| div().flex().flex_col().children(rows));
    dialog::group(t!("Repositories"), cx)
        .children(held)
        .child(dialog::boxed(&open.link, false, cx))
        .children(trust)
}

pub fn review_view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let open = bench.overlays.reviewing_request.as_ref()?;
    let t = Tokens::get(cx).clone();
    let this = cx.entity();
    let org = open.request.org_name.as_deref();
    let org = org.unwrap_or(t!("the organization")).to_owned();
    let first = open.who.split_whitespace().next().unwrap_or(&open.who);

    // Only those who may make projects can turn code for one into a new one.
    let adds_only =
        open.request.kind == ProjectRequestKind::AttachRepo && !open.can_create_projects;
    let becomes = (open.becomes.is_some() && !adds_only).then(|| {
        let this = this.clone();
        let words = [t!("New project"), t!("Existing project")];
        let picker = Segmented::words(
            "review-becomes",
            words.map(|word| (word.into(), None)).to_vec(),
            usize::from(open.attaches()),
        )
        .on_select(move |&index, _, cx| {
            this.update(cx, |bench, cx| {
                bench.change_review(cx, |open| {
                    open.role = None;
                    open.becomes = Some(match index {
                        0 => ProjectRequestResolutionKind::CreateProject,
                        _ => ProjectRequestResolutionKind::AttachRepo,
                    })
                })
            });
        });
        dialog::group(t!("Approve as"), cx).child(div().flex().child(picker))
    });
    let created = open.creates().then(|| {
        let this = this.clone();
        let who = who_sees(
            "review",
            &org,
            (open.access, open.discoverable),
            move |(access, discoverable), cx| {
                this.update(cx, |bench, cx| {
                    bench.change_review(cx, |open| {
                        open.access = access;
                        open.discoverable = discoverable;
                    })
                });
            },
            cx,
        );
        div()
            .flex()
            .flex_col()
            .gap(SPACE_3)
            .child(dialog::field(t!("Name"), &open.name, false, cx))
            .child(dialog::field(t!("Description"), &open.about, false, cx))
            .child(who)
    });
    let joined = open.attaches().then(|| {
        let shown = (open.targets.iter())
            .find(|(id, _)| Some(id) == open.target.as_ref())
            .map_or(t!("Choose a project").into(), |(_, name)| name.clone());
        let picks = (open.targets.iter())
            .map(|(id, name)| Pick::new(id.clone(), name.clone()))
            .collect();
        let this = this.clone();
        dialog::group(t!("Project"), cx).child(select_across(
            "review-target",
            px(BOX_WIDTH),
            shown,
            picks,
            open.target.clone(),
            open.targets.is_empty(),
            move |id, _, cx| {
                this.update(cx, |bench, cx| {
                    bench.change_review(cx, |open| open.target = Some(id.clone()))
                });
            },
            cx,
        ))
    });
    let usual = open.usual_role();
    let role = {
        let this = this.clone();
        // Adding code changes nobody's role unless one is picked.
        let offers: Vec<Option<ProjectRole>> = (usual.is_none().then_some(None).into_iter())
            .chain(ROLES.map(Some))
            .collect();
        let picked = open.role.or(usual);
        let at = offers.iter().position(|role| *role == picked);
        let words = (offers.iter())
            .map(|role| (role.map_or(t!("No change"), role_name).into(), None))
            .collect();
        let picker = Segmented::words("review-role", words, at.unwrap_or_default()).on_select(
            move |&index, _, cx| {
                let role = offers.get(index).copied().flatten();
                this.update(cx, |bench, cx| {
                    bench.change_review(cx, |open| {
                        open.role = role.filter(|role| Some(*role) != open.usual_role())
                    })
                });
            },
        );
        dialog::group(t!("{who}'s role", who = first), cx).child(div().flex().child(picker))
    };
    let repos = open.becomes.is_some().then(|| repositories(open, cx));
    let body = dialog::marked_body()
        .id("review-request")
        .pt(SPACE_3)
        .gap(SPACE_3)
        .children(becomes)
        .children(created)
        .children(joined)
        .children(repos)
        .child(role)
        .child(dialog::field(
            t!("Note for {who}", who = first),
            &open.note,
            false,
            cx,
        ))
        .children((open.refused.clone()).map(|why| small_note(why, &t).text_color(t.danger)));
    let body = dialog::LongBody {
        body,
        tallest: px(REVIEW_HEIGHT),
    }
    .into_any_element();

    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.close_request_review(cx)))
    };
    let give = |answer: Answer| -> dialog::Answer {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.answer_review(answer, cx)))
    };
    let (yes, no) = (give(Answer::Approve), give(Answer::Reject));
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "review-cancel",
            t!("Cancel").into(),
            None,
            close.clone(),
            cx,
        ))
        .child(
            dialog::button("review-reject", t!("Reject").into(), None, no, cx)
                .disabled(open.working == Some(Answer::Approve))
                .busy(open.working == Some(Answer::Reject)),
        )
        .child(
            dialog::button(
                "review-approve",
                t!("Approve").into(),
                Some(t.accent),
                yes.clone(),
                cx,
            )
            .disabled(!open.ready(cx) || open.working == Some(Answer::Reject))
            .busy(open.working == Some(Answer::Approve)),
        );
    let project = match open.request.kind {
        ProjectRequestKind::CreateProject => open.request.proposed_name.as_deref(),
        _ => open.request.target_project_name.as_deref(),
    };
    let title = t!(
        "{who}'s request for {project}",
        who = first,
        project = project.unwrap_or(t!("a project"))
    );
    Some(
        dialog::marked_sheet(Icon::FolderPlus, title.into(), body, foot, yes, close, cx)
            .into_any_element(),
    )
}

/// A project the person asks an organization for, while they say what it is.
pub struct Asking {
    place: Place,
    org_id: String,
    org: String,
    name: Entity<InputState>,
    link: Entity<InputState>,
    reason: Entity<InputState>,
    working: bool,
    refused: Option<SharedString>,
    _typed: Vec<Subscription>,
}

impl Workbench {
    pub(crate) fn ask_for_project(
        &mut self,
        place: Place,
        (org_id, org): (String, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = input(None, t!("Project name"), window, cx);
        name.update(cx, |state, cx| state.focus(window, cx));
        let link = input(None, t!("Optional"), window, cx);
        let forget = |bench: &mut Workbench| {
            if let Some(open) = bench.overlays.asking_for_project.as_mut() {
                open.refused = None;
            }
        };
        let typed = [&name, &link].map(|input| redraw_as_typed(input, forget, cx));
        self.overlays.asking_for_project = Some(Asking {
            place,
            org_id,
            org,
            name,
            link,
            reason: input(None, t!("Optional"), window, cx),
            working: false,
            refused: None,
            _typed: typed.into(),
        });
        cx.notify();
    }

    fn send_project_ask(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.overlays.asking_for_project.as_mut() else {
            return;
        };
        let name = typed(&open.name, cx);
        if open.working || name.is_empty() {
            return;
        }
        open.working = true;
        open.refused = None;
        let link = typed(&open.link, cx);
        let reason = typed(&open.reason, cx);
        let asked = Target::new(&self.asks, open.place.clone())
            .request_typed::<call::OrgCatalogRequest>(OrgCatalogRequestParams {
                org_id: open.org_id.clone(),
                ask: OrgProjectAsk::NewProject {
                    name: name.clone(),
                    remotes: (!link.is_empty()).then_some(link).into_iter().collect(),
                },
                reason: (!reason.is_empty()).then_some(reason),
            });
        let (org, sheet) = (open.org.clone(), open.name.clone());
        cx.notify();
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                let open =
                    (bench.overlays.asking_for_project.as_mut()).filter(|open| open.name == sheet);
                match (answer, open) {
                    (Ok(_), open) => {
                        if open.is_some() {
                            bench.overlays.asking_for_project = None;
                            bench.show_requests(cx);
                        }
                        let said = t!("Requested {name} in {org}", name = name, org = org);
                        bench.notify(toast::success(said), cx);
                    }
                    (Err(error), Some(open)) => {
                        open.working = false;
                        open.refused = Some(ui::sentence_case(&error).into());
                    }
                    (Err(error), None) => {
                        let title = t!("The request was not sent");
                        let said = toast::error(format!("{title}: {error}")).autohide(false);
                        bench.notify(said, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn close_project_ask(&mut self, cx: &mut Context<Self>) {
        self.overlays.asking_for_project = None;
        cx.notify();
    }
}

pub fn ask_view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let open = bench.overlays.asking_for_project.as_ref()?;
    let t = Tokens::get(cx).clone();
    let this = cx.entity();
    let body = dialog::marked_body()
        .pt(SPACE_3)
        .gap(SPACE_3)
        .child(dialog::field(t!("Name"), &open.name, false, cx))
        .child(dialog::field(t!("Repository link"), &open.link, false, cx))
        .child(dialog::field(t!("Reason"), &open.reason, false, cx))
        .child(
            small_note(
                t!("{org}'s project managers will review this. Once approved, it appears in your projects.", org = open.org),
                &t,
            )
            .mt(SPACE_1),
        )
        .children((open.refused.clone()).map(|why| small_note(why, &t).text_color(t.danger)))
        .into_any_element();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.close_project_ask(cx)))
    };
    let yes: dialog::Answer =
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.send_project_ask(cx)));
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "ask-project-cancel",
            t!("Cancel").into(),
            None,
            close.clone(),
            cx,
        ))
        .child(
            dialog::button(
                "ask-project-yes",
                t!("Send request").into(),
                Some(t.accent),
                yes.clone(),
                cx,
            )
            .disabled(typed(&open.name, cx).is_empty())
            .busy(open.working),
        );
    let title = t!("Request a project in {org}", org = open.org).into();
    Some(
        dialog::marked_sheet(Icon::FolderPlus, title, body, foot, yes, close, cx)
            .into_any_element(),
    )
}
