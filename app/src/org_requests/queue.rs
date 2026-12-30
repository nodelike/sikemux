//! An organization's own list of requests, beside its projects: what waits, and what was answered.

use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, uniform_list, AnyElement, Context, Div, FontWeight, IntoElement,
    ParentElement, SharedString, Styled, Window,
};
use sikemux_calls::call;
use sikemux_calls::org_catalog::{
    OrgCatalogApproveRequestParams, OrgCatalogCancelRequestParams, OrgCatalogListOrgRequestsParams,
    OrgProjectRequest,
};
use sikemux_view::org_catalog::{OrgProjectRequestCall, ProjectRequestKind, ProjectRequestStatus};

use super::{asked_in, role_name};
use crate::core::Target;
use crate::icons::Icon;
use crate::org_directory::{blank, reading, Directory, Purpose, LIST_HEIGHT};
use crate::theme::{self, Tokens, SPACE_1, SPACE_2, TEXT_2XS_H, TEXT_SM, TEXT_XS};
use crate::toast;
use crate::ui::{self, Button, Segmented, Variant};
use crate::workbench::Workbench;

/// How tall a request's row is, all alike so only the ones in view are drawn.
const REQUEST_HEIGHT: f32 = 52.;

/// What a request asks for, in a few words.
fn title_of(request: &OrgProjectRequest, open: &Directory) -> String {
    let project = (request.target_project_id.as_deref())
        .and_then(|id| open.project_name(id))
        .unwrap_or_else(|| t!("a project").to_owned());
    match (request.kind, request.proposed_repos.as_slice()) {
        (ProjectRequestKind::CreateProject, _) => {
            let name = (request.proposed_name.as_deref()).or(request.proposed_slug.as_deref());
            t!("Create {name}", name = name.unwrap_or(t!("a project")))
        }
        (ProjectRequestKind::AttachRepo, [only]) => {
            t!(
                "Add {repo} to {project}",
                repo = only.alias,
                project = project
            )
        }
        (ProjectRequestKind::AttachRepo, many) => t!(
            "Add {count} repositories to {project}",
            count = many.len(),
            project = project
        ),
        (ProjectRequestKind::AccessProject, _) => match request.requested_role {
            Some(role) => t!(
                "Access to {project} as {role}",
                project = project,
                role = role_name(role)
            ),
            None => t!("Access to {project}", project = project),
        },
        (ProjectRequestKind::Unknown, _) => t!("Project request").to_owned(),
    }
}

fn is_pending(request: &OrgProjectRequest) -> bool {
    request.status == ProjectRequestStatus::Pending
}

/// Whether `request` waits on the person's own word.
fn waits_here(request: &OrgProjectRequest) -> bool {
    is_pending(request)
        && request.can_decide == Some(true)
        && request.kind != ProjectRequestKind::Unknown
}

fn is_own(request: &OrgProjectRequest) -> bool {
    request.requester.as_ref().is_some_and(|person| person.you)
}

fn as_call(request: &OrgProjectRequest, open: &Directory, admin: bool) -> OrgProjectRequestCall {
    let target = request.target_project_id.as_deref();
    OrgProjectRequestCall {
        org_id: open.org_id.clone(),
        org_name: Some(open.org.clone()),
        request_id: request.id.clone(),
        kind: request.kind,
        proposed_name: request.proposed_name.clone(),
        proposed_slug: request.proposed_slug.clone(),
        proposed_description: request.proposed_description.clone(),
        proposed_default_access: request.proposed_default_access,
        proposed_discoverable: request.proposed_discoverable,
        target_project_id: request.target_project_id.clone(),
        target_project_name: target.and_then(|id| open.project_name(id)),
        proposed_repos: request.proposed_repos.clone(),
        requested_role: request.requested_role,
        requester: request.requester.as_ref().map(|person| person.name.clone()),
        requested_by_user_id: request.requested_by_user_id.clone(),
        requested_by_member_id: request.requested_by_member_id.clone(),
        reason: request.reason.clone(),
        can_add_repo_rules: admin,
        created_at: Some(request.created_at.clone()),
    }
}

impl Workbench {
    pub(crate) fn read_requests(&mut self, cx: &mut Context<Self>) {
        let Some(open) = (self.overlays.org_directory.as_ref()).filter(|open| open.browses())
        else {
            return;
        };
        let list = open.search();
        let asked = Target::new(&self.asks, open.place.clone())
            .request_typed::<call::OrgCatalogListOrgRequests>(OrgCatalogListOrgRequestsParams {
                org_id: open.org_id.clone(),
                status: None,
                kind: None,
                mine: None,
            });
        cx.spawn(async move |bench, cx| {
            let read = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                let open = bench.overlays.org_directory.as_mut();
                let Some(open) = open.filter(|open| open.is(&list)) else {
                    return;
                };
                open.requests = Some(match read {
                    Ok(mut read) => {
                        // What waits comes first, each part newest first.
                        sikemux_base::sort::by(&mut read.requests, |a, b| {
                            (is_pending(b).cmp(&is_pending(a)))
                                .then_with(|| b.created_at.cmp(&a.created_at))
                        });
                        Ok(Rc::new(read.requests))
                    }
                    Err(error) => Err(ui::sentence_case(&error)),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads the open list again when a request arrived for the person or was answered.
    pub(super) fn follow_requests(&mut self, cx: &mut Context<Self>) {
        let Some(open) = (self.overlays.org_directory.as_ref()).filter(|open| open.browses())
        else {
            return;
        };
        let asked = asked_in(self, &open.org_id);
        if asked == open.followed {
            return;
        }
        if let Some(open) = self.overlays.org_directory.as_mut() {
            open.followed = asked;
        }
        self.read_requests(cx);
    }

    /// Turns the open list to its requests, read again.
    pub(super) fn show_requests(&mut self, cx: &mut Context<Self>) {
        self.show_directory(Purpose::Requests, cx);
        self.read_requests(cx);
    }

    /// Marks the request busy while `asked` is out, then reads the list again.
    fn settle_row<T: 'static>(
        &mut self,
        request: String,
        asked: impl std::future::Future<Output = Result<T, String>> + 'static,
        (done, failed): (&'static str, &'static str),
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.overlays.org_directory.as_mut() {
            open.busy.insert(request.clone());
        }
        cx.notify();
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                if let Some(open) = bench.overlays.org_directory.as_mut() {
                    open.busy.remove(&request);
                }
                let said = match answer {
                    Ok(_) => toast::success(done),
                    Err(error) => toast::error(format!("{failed}: {error}")).autohide(false),
                };
                bench.notify(said, cx);
                bench.read_requests(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn approve_row(&mut self, request: &str, cx: &mut Context<Self>) {
        let Some(open) = &self.overlays.org_directory else {
            return;
        };
        let asked = Target::new(&self.asks, open.place.clone())
            .request_typed::<call::OrgCatalogApproveRequest>(OrgCatalogApproveRequestParams {
                org_id: open.org_id.clone(),
                request_id: request.to_owned(),
                ..Default::default()
            });
        let said = (t!("Approved"), t!("The request was not approved"));
        self.settle_row(request.to_owned(), asked, said, cx);
    }

    fn cancel_row(&mut self, request: &str, cx: &mut Context<Self>) {
        let Some(open) = &self.overlays.org_directory else {
            return;
        };
        let asked = Target::new(&self.asks, open.place.clone())
            .request_typed::<call::OrgCatalogCancelRequest>(OrgCatalogCancelRequestParams {
                org_id: open.org_id.clone(),
                request_id: request.to_owned(),
            });
        let said = (t!("Request cancelled"), t!("The request was not cancelled"));
        self.settle_row(request.to_owned(), asked, said, cx);
    }

    fn review_row(&mut self, request: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.overlays.org_directory else {
            return;
        };
        let admin = crate::servers::is_org_admin(self, &open.org_id);
        let held = open.requests.iter().flatten().flat_map(|list| list.iter());
        let found = { held }.find(|held| held.id == request).map(|held| {
            let who = held.requester.as_ref().map(|person| person.name.clone());
            let who = who.unwrap_or_else(|| t!("A teammate").to_owned());
            (open.place.clone(), as_call(held, open, admin), who)
        });
        if let Some((place, call, who)) = found {
            self.review_request(place, None, call, who, window, cx);
        }
    }
}

/// The two lists of an org, with the way to ask for a project for whoever can't make one.
pub(crate) fn tabs(open: &Directory, admin: bool, cx: &mut Context<Workbench>) -> Option<Div> {
    if !open.browses() {
        return None;
    }
    let waiting = (open.requests.iter().flatten())
        .flat_map(|list| list.iter())
        .filter(|request| waits_here(request))
        .count() as u64;
    let this = cx.entity();
    let picker = Segmented::words(
        "org-directory-tabs",
        vec![
            (t!("Projects").into(), None),
            (t!("Requests").into(), (waiting > 0).then_some(waiting)),
        ],
        usize::from(open.shows_requests()),
    )
    .on_select(move |&index, _, cx| {
        let purpose = match index {
            0 => Purpose::Browse,
            _ => Purpose::Requests,
        };
        this.update(cx, |bench, cx| bench.show_directory(purpose, cx));
    });
    let read = open.read.iter().flatten().next();
    let asks = !admin && read.is_some_and(|read| !read.can_create_projects);
    let ask = asks.then(|| {
        Button::new(
            "org-directory-request",
            t!("Request project"),
            Variant::Outline,
        )
        .icon(Icon::Plus)
        .sized(26., 10., TEXT_XS)
        .on_click(cx.listener(|bench, _, window, cx| {
            let open = bench.overlays.org_directory.as_ref();
            let into = open.map(|open| {
                let org = (open.org_id.clone(), open.org.clone());
                (open.place.clone(), org)
            });
            if let Some((place, org)) = into {
                bench.ask_for_project(place, org, window, cx);
            }
        }))
    });
    Some(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(picker)
            .children(ask),
    )
}

/// Every request the person may see in the org, what waits on them first.
pub(crate) fn queue(open: &Directory, cx: &mut Context<Workbench>) -> AnyElement {
    let list = match &open.requests {
        None => return reading(cx),
        Some(Err(why)) => {
            let title = t!("Couldn't read {org}'s requests", org = open.org);
            return blank(Icon::Warning, title, Some(why.clone()));
        }
        Some(Ok(list)) => list.clone(),
    };
    if list.is_empty() {
        let why = t!("When someone asks for a project or for access, it is listed here.");
        return blank(
            Icon::Inbox,
            t!("No requests").to_owned(),
            Some(why.to_owned()),
        );
    }
    let count = list.len();
    let tall = (count as f32 * REQUEST_HEIGHT).min(LIST_HEIGHT);
    uniform_list(
        "org-requests",
        count,
        cx.processor(move |bench, range: std::ops::Range<usize>, _, cx| {
            let Some(open) = bench.overlays.org_directory.as_ref() else {
                return Vec::new();
            };
            range
                .filter_map(|at| Some((at, list.get(at)?)))
                .map(|(at, request)| request_row(bench, open, at, request, cx))
                .collect()
        }),
    )
    .h(px(tall))
    .into_any_element()
}

fn request_row(
    bench: &Workbench,
    open: &Directory,
    at: usize,
    request: &OrgProjectRequest,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let own = is_own(request);
    let face = match &request.requester {
        Some(person) => crate::task_list::face(person, 20., &bench.asks, cx),
        None => ui::initials("?", &request.requested_by_member_id, 20., cx).into_any_element(),
    };
    let who = match &request.requester {
        Some(_) if own => t!("You").to_owned(),
        Some(person) => person.name.clone(),
        None => t!("A teammate").to_owned(),
    };
    let why = match is_pending(request) {
        true => request.reason.as_deref(),
        false => request.decision_note.as_deref(),
    };
    let when = (request.decided_at.as_deref()).unwrap_or(&request.created_at);
    let about = [
        Some(who),
        Some(ui::time::ago_written(when)),
        why.map(|why| why.trim().to_owned()),
    ];
    let about: Vec<String> = (about.into_iter().flatten())
        .filter(|word| !word.is_empty())
        .collect();
    let small = |name: &str, label: &'static str, variant: Variant| {
        let id = SharedString::from(format!("org-request-{name}-{}", request.id));
        Button::new(id, label, variant).sized(24., 9., TEXT_XS)
    };
    let ends = div().flex().flex_none().items_center().gap(SPACE_1);
    let id = request.id.clone();
    let ends = if open.busy.contains(&request.id) {
        ends.child(ui::working(12., t.text_tertiary))
    } else if waits_here(request) {
        let review = id.clone();
        ends.child(
            small("review", t!("Change & Approve…"), Variant::Ghost).on_click(
                cx.listener(move |bench, _, window, cx| bench.review_row(&review, window, cx)),
            ),
        )
        .child(
            small("approve", t!("Approve"), Variant::Outline)
                .on_click(cx.listener(move |bench, _, _, cx| bench.approve_row(&id, cx))),
        )
    } else if is_pending(request) {
        let cancel = own.then(|| {
            small("cancel", t!("Cancel"), Variant::Ghost)
                .on_click(cx.listener(move |bench, _, _, cx| bench.cancel_row(&id, cx)))
        });
        ends.child(ui::Tag::new(t!("Waiting"))).children(cancel)
    } else {
        ends.child(match request.status {
            ProjectRequestStatus::Approved => ui::Tag::new(t!("Approved")).ink(t.live),
            ProjectRequestStatus::Rejected => ui::Tag::new(t!("Rejected")).ink(t.danger),
            ProjectRequestStatus::Cancelled => ui::Tag::new(t!("Cancelled")),
            _ => ui::Tag::new(t!("Answered")),
        })
    };
    div()
        .h(px(REQUEST_HEIGHT))
        .w_full()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(at > 0, |row| {
            row.border_t(theme::border()).border_color(t.border)
        })
        .child(div().flex_none().child(face))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .line_height(relative(ui::LABEL_LINE))
                        .text_size(theme::ui_text(TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(title_of(request, open)),
                )
                .child(
                    div()
                        .truncate()
                        .line_height(relative(ui::LABEL_LINE))
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(about.join(" · ")),
                ),
        )
        .child(ends)
        .into_any_element()
}
