//! A teammate's request about an org's projects on the Calls page: what they ask for, and the ways
//! to answer it.

use gpui_kit::StatefulInteractiveElement;
use sikemux_view::org_catalog::{OrgProjectRequestCall, ProjectRequestKind};
use sikemux_view::teammates::Teammate;

use super::super::*;
use super::work::{first_name, option_way, said, tag, way, Row};
use crate::org_requests;

pub(super) fn tag_of(request: &OrgProjectRequestCall, brief: bool, t: &Tokens) -> ui::Tag {
    let words = match request.kind {
        _ if brief => t!("Request"),
        ProjectRequestKind::AccessProject => t!("Access request"),
        ProjectRequestKind::AttachRepo => t!("Repository request"),
        _ => t!("Project request"),
    };
    tag(Icon::FolderPlus, words, t.accent)
}

/// What the request would change, under its headline.
pub(super) fn details(
    call: &PersonCall,
    request: &OrgProjectRequestCall,
    person: &Teammate,
    cx: &App,
) -> Vec<gpui_kit::Div> {
    let t = Tokens::get(cx);
    let trimmed = |words: &Option<String>| {
        let words = words.as_deref().unwrap_or_default().trim();
        (!words.is_empty()).then(|| words.to_owned())
    };
    let about = trimmed(&request.proposed_description).map(|about| {
        div()
            .mt(px(8.))
            .text_size(theme::ui_text(13.))
            .line_height(relative(1.55))
            .text_color(t.text_secondary)
            .child(about)
    });
    let reason = trimmed(&request.reason).map(|reason| said(call, t!("Reason"), &reason, cx));
    let block = |heading: &'static str, held: AnyElement| {
        div()
            .mt(px(14.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::caps(heading, cx))
            .child(held)
    };
    let repos = (!request.proposed_repos.is_empty()).then(|| {
        let chips = (request.proposed_repos.iter().enumerate()).map(|(at, repo)| {
            div()
                .id(SharedString::from(format!("call-repo-{}-{at}", call.id)))
                .h(px(26.))
                .max_w(px(260.))
                .px(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .rounded(px(6.))
                .border(theme::border())
                .border_color(t.line)
                .bg(t.surface_composer)
                .text_size(theme::ui_text(12.))
                .text_color(t.text_primary)
                .child(
                    ui::icon(org_requests::provider_mark(repo.provider), 13.)
                        .text_color(t.text_secondary),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .line_height(relative(ui::LABEL_LINE))
                        .child(repo.alias.clone()),
                )
                .tooltip(ui::tooltip(repo.remote_url.clone()))
        });
        let chips = div().flex().flex_wrap().gap(px(6.)).children(chips);
        block(t!("Repositories"), chips.into_any_element())
    });
    let who = first_name(&person.name);
    let project = request.target_project_name.as_deref();
    let project = project.unwrap_or(t!("the project"));
    let comes = match request.kind {
        ProjectRequestKind::CreateProject => Some(match org_requests::seen_by_all(request) {
            true => t!(
                "Approving creates it for everyone in {org}, with {who} as its lead.",
                org = request
                    .org_name
                    .as_deref()
                    .unwrap_or(t!("the organization")),
                who = who
            ),
            false => t!(
                "Approving creates it for the people added to it, with {who} as its lead.",
                who = who
            ),
        }),
        ProjectRequestKind::AttachRepo => Some(match request.proposed_repos.len() {
            1 => t!(
                "Approving adds that repository to {project} for everyone on it.",
                project = project
            ),
            _ => t!(
                "Approving adds the repositories to {project} for everyone on it.",
                project = project
            ),
        }),
        ProjectRequestKind::AccessProject => Some(t!(
            "Approving adds {who} to {project}.",
            who = who,
            project = project
        )),
        ProjectRequestKind::Unknown => None,
    };
    let comes = comes.map(|comes| {
        div()
            .mt(px(16.))
            .text_size(theme::ui_text(12.))
            .line_height(relative(1.5))
            .text_color(t.text_tertiary)
            .child(comes)
    });
    [about, reason, repos, comes]
        .into_iter()
        .flatten()
        .collect()
}

/// Reject it, change it first, or approve it as asked: the way on is last, as in a sheet.
pub(super) fn ways(
    call: &PersonCall,
    request: &OrgProjectRequestCall,
    armed: Option<&str>,
    row: Row,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
) -> Vec<AnyElement> {
    let mut ways: Vec<AnyElement> = (call.options.iter().enumerate().rev())
        .map(|(ix, option)| {
            let mark = match option.id.as_str() {
                "approve" => Icon::Check,
                _ => Icon::Close,
            };
            option_way(call, (ix, option), mark, armed, row, bench, t)
        })
        .collect();
    if org_requests::can_change(request) {
        let (bench, id) = (bench.clone(), call.id.clone());
        // Beside Approve, a narrow page leaves room for the first word alone.
        let words = match row.tight {
            true => t!("Change…"),
            false => t!("Change & Approve…"),
        };
        let change = way(
            format!("call-work-change-{}", call.id),
            (Icon::Pencil, words.into()),
            None,
            false,
            row,
            t,
        )
        .accessibility_label(t!("Change & Approve…"))
        .on_click(move |_, window, cx| {
            let _ = bench.update(cx, |bench, cx| bench.review_asked_request(&id, window, cx));
        });
        ways.insert(ways.len().min(1), change.into_any_element());
    }
    ways
}
