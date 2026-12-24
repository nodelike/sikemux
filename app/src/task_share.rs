//! The Tasks view's Share button: who the project's board is shared with, picked from the orgs
//! whose Team plan is paid.

use gpui_kit::component::menu::PopupMenuItem;
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, FontWeight, IntoElement, ParentElement,
    SharedString, Styled,
};
use sikemux_calls::board::{
    BoardParams, RequestOrgRepoApprovalParams, SetSharePausedParams, ShareProjectParams,
};
use sikemux_calls::call;
use sikemux_view::teammates::{ProjectSharing, RepoAllowStatus, SuggestionReason, Teammate};

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{self, Tokens};
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

/// The button's height, and its width once it is its icon alone.
const BUTTON: f32 = 24.;

fn sharing(bench: &Workbench) -> Option<&ProjectSharing> {
    let sharing = bench.feeds.at(&bench.place())?.sharing.as_ref()?;
    let folder = bench.project()?.path.to_string_lossy();
    (sharing.project == folder && (sharing.shared.is_some() || !sharing.orgs.is_empty()))
        .then_some(sharing)
}

fn people(count: usize) -> String {
    match count {
        1 => t!("1 person").to_owned(),
        count => t!("{count} people", count = count),
    }
}

/// What the button can say, longest first; with no room for the last it shows its icon alone.
fn labels(sharing: &ProjectSharing) -> Vec<SharedString> {
    match &sharing.shared {
        None => {
            if !sharing.orgs.is_empty()
                && sharing
                    .orgs
                    .iter()
                    .all(|org| org.allow_status == RepoAllowStatus::ApprovalPending)
            {
                vec![t!("Pending approval").into(), t!("Pending").into()]
            } else if !sharing.orgs.is_empty()
                && sharing
                    .orgs
                    .iter()
                    .all(|org| org.allow_status != RepoAllowStatus::Allowed)
                && sharing
                    .orgs
                    .iter()
                    .any(|org| org.allow_status == RepoAllowStatus::ApprovalRequired)
            {
                vec![t!("Request approval").into(), t!("Request").into()]
            } else {
                vec![t!("Connect to team").into(), t!("Connect").into()]
            }
        }
        Some(shared) if shared.paused || !shared.on => {
            vec![t!("{org} paused", org = shared.name).into()]
        }
        Some(shared) => vec![
            t!(
                "Connected to {org} · {people}",
                org = shared.name,
                people = people(shared.people.len())
            )
            .into(),
            t!("Connected to {org}", org = shared.name).into(),
            shared.name.clone().into(),
        ],
    }
}

fn teammate_hint(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => t!("{who} connected it", who = one),
        [first, second] => t!("{a} and {b} connected it", a = first, b = second),
        [first, rest @ ..] => t!("{a} and {n} others connected it", a = first, n = rest.len()),
    }
}

/// The button, while the board is shared or there is an org to share it with, at the right of
/// agent `agent`'s Tasks bar, its label shortened to the room it has.
pub(crate) fn button(
    bench: &Workbench,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let sharing = sharing(bench)?.clone();
    let labels = labels(&sharing);
    let (fit, unchecked) = bench.desks.update(cx, |desks, _| {
        let view = desks.task_views.entry(agent.to_owned()).or_default();
        (view.share_fit.clone(), view.share_unchecked.clone())
    });
    let shown = fit.get().min(labels.len());
    let handle = cx.weak_entity();
    let asks = bench.asks.clone();
    let t = Tokens::get(cx);
    let label = (labels.get(shown).or(labels.first()))
        .cloned()
        .unwrap_or_default();
    let trigger = ui::Button::new("tasks-share-button", label, ui::Variant::Ghost)
        .icon(Icon::Share)
        .icon_only(shown == labels.len())
        .solid(t.surface_raised, t.surface_hover)
        .sized(BUTTON, 8., theme::TEXT_XS_H);
    let menu = ui::menu_button(
        "tasks-share",
        Anchor::TopRight,
        trigger,
        move |mut popup, _, cx| {
            let choose = |org: Option<String>, children: Option<Vec<String>>| {
                let handle = handle.clone();
                move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut App| {
                    let org = org.clone();
                    let children = children.clone();
                    let _ = handle.update(cx, |bench, cx| share(bench, org, children, cx));
                }
            };
            let choose_pause = |paused: bool, org_name: String| {
                let handle = handle.clone();
                move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut App| {
                    let org_name = org_name.clone();
                    let _ = handle.update(cx, |bench, cx| set_paused(bench, paused, org_name, cx));
                }
            };
            let choose_request = |org: String, org_name: String, repo: Option<String>| {
                let handle = handle.clone();
                move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut App| {
                    let org = org.clone();
                    let org_name = org_name.clone();
                    let repo = repo.clone();
                    let _ = handle.update(cx, |bench, cx| {
                        request_approval(bench, org, org_name, repo, cx)
                    });
                }
            };
            if !sharing.shareable && sharing.shared.is_none() {
                popup = popup
                    .item(ui::menu_label(t!("Connect this board to")))
                    .item(PopupMenuItem::element(|_, cx| unshareable_note(cx)).disabled(true));
                return popup;
            }
            match &sharing.shared {
                Some(shared) => {
                    popup = popup.item(ui::menu_label(match shared.on {
                        true => t!("Connected to {org}", org = shared.name),
                        false => t!("{org} paused", org = shared.name),
                    }));
                    for person in &shared.people {
                        let (face, asks) = (person.clone(), asks.clone());
                        let person = person.clone();
                        popup = popup.item(
                            ui::marked_item(
                                move |cx| crate::task_list::face(&face, 16., &asks, cx),
                                false,
                                move |_, cx| person_row(&person, cx),
                            )
                            .disabled(true),
                        );
                    }
                    if !sharing.children.is_empty() {
                        let checked_now: Vec<String> = sharing
                            .children
                            .iter()
                            .filter(|child| child.checked)
                            .map(|child| child.rel_path.clone())
                            .collect();
                        popup = popup
                            .separator()
                            .item(ui::menu_label(t!("Connected repositories")));
                        for child in &sharing.children {
                            let mut row = ui::MenuRow::new(child.name.clone());
                            if let Some(conflict) = &child.conflict_org {
                                row = row.hint(t!("Connected to {org}", org = conflict));
                            } else if !child.checked
                                && child.allow_status == RepoAllowStatus::ApprovalRequired
                            {
                                row = row.hint(t!("Request approval")).icon(Icon::Lock);
                            } else if !child.checked
                                && child.allow_status == RepoAllowStatus::ApprovalPending
                            {
                                row = row.hint(t!("Pending approval"));
                            } else if !child.checked
                                && child.allow_status == RepoAllowStatus::NoRemote
                            {
                                row = row.hint(t!("Needs a git remote"));
                            } else if !child.checked && !child.shared_by.is_empty() {
                                row = row.hint(teammate_hint(&child.shared_by));
                            }
                            let mut item = row.item(cx).checked(child.checked);
                            if child.conflict_org.is_some() {
                                item = item.disabled(true);
                            } else if !child.checked
                                && child.allow_status == RepoAllowStatus::ApprovalRequired
                            {
                                item = item.on_click(choose_request(
                                    shared.org.clone(),
                                    shared.name.clone(),
                                    child.repo_slug.clone(),
                                ));
                            } else if !child.checked
                                && child.allow_status != RepoAllowStatus::Allowed
                            {
                                item = item.disabled(true);
                            } else {
                                let mut next = checked_now.clone();
                                if child.checked {
                                    next.retain(|rel| rel != &child.rel_path);
                                } else {
                                    next.push(child.rel_path.clone());
                                }
                                if next.is_empty() {
                                    item = item.disabled(true);
                                } else {
                                    item =
                                        item.on_click(choose(Some(shared.org.clone()), Some(next)));
                                }
                            }
                            popup = popup.item(item);
                        }
                    }
                    popup = popup.separator();
                    if shared.on || shared.paused {
                        popup = popup.item(
                            ui::MenuRow::new(if shared.paused {
                                t!("Resume")
                            } else {
                                t!("Pause")
                            })
                            .icon(if shared.paused {
                                Icon::Run
                            } else {
                                Icon::Pause
                            })
                            .item(cx)
                            .on_click(choose_pause(!shared.paused, shared.name.clone())),
                        );
                    }
                    popup = popup.item(
                        ui::MenuRow::new(t!("Disconnect"))
                            .icon(Icon::Unlink)
                            .item(cx)
                            .on_click(choose(None, None)),
                    );
                }
                None => {
                    let unchecked_now = unchecked.borrow().clone();
                    let all_default = unchecked_now.is_empty()
                        && sharing
                            .children
                            .iter()
                            .all(|child| child.checked && child.conflict_org.is_none());
                    let default_children: Option<Vec<String>> =
                        (!sharing.children.is_empty() && !all_default).then(|| {
                            sharing
                                .children
                                .iter()
                                .filter(|child| {
                                    child.checked
                                        && child.conflict_org.is_none()
                                        && !unchecked_now.contains(&child.rel_path)
                                })
                                .map(|child| child.rel_path.clone())
                                .collect()
                        });
                    let can_share_children = default_children
                        .as_ref()
                        .is_none_or(|list| !list.is_empty());
                    let detected_suggestions: Vec<_> = sharing
                        .suggestions
                        .iter()
                        .filter(|s| {
                            matches!(
                                s.reason,
                                SuggestionReason::TeammateShared { .. }
                                    | SuggestionReason::AdminApproved { .. }
                            )
                        })
                        .collect();
                    if !detected_suggestions.is_empty() {
                        popup = popup.item(ui::menu_label(t!("Detected in your org")));
                        for suggestion in detected_suggestions {
                            let hint = match &suggestion.reason {
                                SuggestionReason::TeammateShared { teammates } => {
                                    teammate_hint(teammates)
                                }
                                SuggestionReason::AdminApproved { .. } => {
                                    t!("Allowed by {org}", org = suggestion.org_name)
                                }
                                SuggestionReason::SameGitOrg { .. } => continue,
                            };
                            let join_children = suggestion.child_rel.clone().map(|rel| vec![rel]);
                            let row = ui::MenuRow::new(t!(
                                "Connect {name} to {org}",
                                name = suggestion.name,
                                org = suggestion.org_name
                            ))
                            .hint(hint)
                            .icon(Icon::Users);
                            popup = popup.item(
                                row.item(cx)
                                    .on_click(choose(Some(suggestion.org.clone()), join_children)),
                            );
                        }
                        popup = popup.separator();
                    }
                    popup = popup
                        .item(ui::menu_label(t!("Connect this board to")))
                        .item(
                            ui::MenuRow::new(t!("Only you"))
                                .item(cx)
                                .checked(true)
                                .on_click(choose(None, None)),
                        );
                    for org in &sharing.orgs {
                        let item = match org.allow_status {
                            RepoAllowStatus::Allowed => {
                                let mut item = ui::MenuRow::new(org.name.clone())
                                    .hint(people(org.people as usize))
                                    .item(cx);
                                if can_share_children {
                                    item = item.on_click(choose(
                                        Some(org.org.clone()),
                                        default_children.clone(),
                                    ));
                                } else {
                                    item = item.disabled(true);
                                }
                                item
                            }
                            RepoAllowStatus::ApprovalRequired => ui::MenuRow::new(org.name.clone())
                                .hint(t!("Request approval"))
                                .icon(Icon::Lock)
                                .item(cx)
                                .on_click(choose_request(org.org.clone(), org.name.clone(), None)),
                            RepoAllowStatus::ApprovalPending => ui::MenuRow::new(org.name.clone())
                                .hint(t!("Pending approval"))
                                .item(cx)
                                .disabled(true),
                            RepoAllowStatus::NoRemote => ui::MenuRow::new(org.name.clone())
                                .hint(t!("Needs a git remote"))
                                .item(cx)
                                .disabled(true),
                        };
                        popup = popup.item(item);
                    }
                    if !sharing.children.is_empty() {
                        popup = popup
                            .separator()
                            .item(ui::menu_label(t!("Repositories in this folder")));
                        for child in &sharing.children {
                            let mut row = ui::MenuRow::new(child.name.clone());
                            if let Some(conflict) = &child.conflict_org {
                                row = row.hint(t!("Connected to {org}", org = conflict));
                            }
                            let is_checked = child.checked
                                && child.conflict_org.is_none()
                                && !unchecked_now.contains(&child.rel_path);
                            let mut item = row.item(cx).checked(is_checked);
                            if child.conflict_org.is_some() {
                                item = item.disabled(true);
                            } else {
                                let unchecked = unchecked.clone();
                                let rel = child.rel_path.clone();
                                let handle = handle.clone();
                                item = item.on_click(move |_, _, cx| {
                                    let mut set = unchecked.borrow_mut();
                                    if !set.remove(&rel) {
                                        set.insert(rel.clone());
                                    }
                                    drop(set);
                                    let _ = handle.update(cx, |bench, cx| {
                                        bench.parts.redraw_stage(cx);
                                    });
                                });
                            }
                            popup = popup.item(item);
                        }
                    }
                }
            }
            popup
                .separator()
                .item(PopupMenuItem::element(|_, cx| footnote(cx)).disabled(true))
        },
    );
    let drawn = Rc::new(Cell::new(0.));
    let told = drawn.clone();
    let right = div()
        .w_full()
        .flex()
        .justify_end()
        .child(menu)
        .on_children_prepainted(move |bounds, _, _| {
            told.set(bounds.first().map_or(0., |button| button.size.width.into()));
        });
    let room = div()
        .flex_1()
        .min_w(theme::SPACE_3 + px(BUTTON))
        .pl(theme::SPACE_3)
        .child(right)
        .on_children_prepainted(move |bounds, window, cx| {
            let Some(room) = bounds.first().map(|right| f32::from(right.size.width)) else {
                return;
            };
            let mut width = |label: &SharedString| -> f32 {
                ui::text_width(label, theme::TEXT_XS_H, FontWeight::MEDIUM, window, cx).into()
            };
            let around = match labels.get(shown) {
                Some(label) => drawn.get() - width(label),
                None => drawn.get() + f32::from(theme::SPACE_2),
            };
            let best = (labels.iter())
                .position(|label| around + width(label) <= room)
                .unwrap_or(labels.len());
            if best != fit.get() {
                fit.set(best);
                ui::redraw_after_paint(window, cx);
            }
        });
    Some(room.into_any_element())
}

fn person_row(person: &Teammate, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let name = match person.you {
        true => t!("{name} (you)", name = person.name),
        false => person.name.clone(),
    };
    div()
        .text_color(t.text_primary)
        .child(name)
        .into_any_element()
}

fn unshareable_note(cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .max_w(px(260.))
        .py(px(4.))
        .whitespace_normal()
        .text_size(theme::ui_text(theme::TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .child(t!(
            "Open a git repository or a folder of git repositories to connect this board."
        ))
        .into_any_element()
}

fn footnote(cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .max_w(px(260.))
        .py(px(4.))
        .whitespace_normal()
        .text_size(theme::ui_text(theme::TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .child(t!(
            "Teammates read the tasks; their agents can ask yours about one. Nobody else's project is connected by this."
        ))
        .into_any_element()
}

fn share(
    bench: &mut Workbench,
    org: Option<String>,
    children: Option<Vec<String>>,
    cx: &mut Context<Workbench>,
) {
    let Some(project) = bench.project() else {
        return;
    };
    let project = project.path.to_string_lossy().into_owned();
    share_project(bench, bench.place(), project, org, children, cx);
}

/// Connects the board of the project in `project`, on the host at `place`, to `org`, or to
/// nobody else when `org` is none.
pub(crate) fn share_project(
    bench: &mut Workbench,
    place: Place,
    project: String,
    org: Option<String>,
    children: Option<Vec<String>>,
    cx: &mut Context<Workbench>,
) {
    let shared = org.is_some();
    let target = Target::new(&bench.asks, place.clone());
    let asked: std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ProjectSharing, String>>>,
    > = match org {
        Some(org) => Box::pin(
            target.request_typed::<call::ShareProject>(ShareProjectParams {
                project,
                org,
                children,
            }),
        ),
        None => Box::pin(target.request_typed::<call::UnshareProject>(BoardParams { project })),
    };
    bench.report(
        asked,
        t!("The board's connection did not change"),
        move |bench, sharing, cx| {
            let words = match (shared, &sharing.shared) {
                (true, Some(with)) => t!("Connected to {org}", org = with.name),
                _ => t!("Only you see this board").to_owned(),
            };
            keep_sharing(bench, &place, sharing);
            bench.parts.redraw_stage(cx);
            crate::settings::team_changed(bench, cx);
            bench.notify(toast::success(words), cx);
        },
        cx,
    );
}

fn set_paused(bench: &mut Workbench, paused: bool, org_name: String, cx: &mut Context<Workbench>) {
    let Some(project) = bench.project() else {
        return;
    };
    let project = project.path.to_string_lossy().into_owned();
    pause_project(bench, bench.place(), project, paused, org_name, cx);
}

/// Pauses or resumes sharing the board of the project in `project`, on the host at `place`.
pub(crate) fn pause_project(
    bench: &mut Workbench,
    place: Place,
    project: String,
    paused: bool,
    org_name: String,
    cx: &mut Context<Workbench>,
) {
    let target = Target::new(&bench.asks, place.clone());
    let asked = target
        .request_typed::<call::SetProjectSharePaused>(SetSharePausedParams { project, paused });
    bench.report(
        asked,
        t!("The board's connection did not change"),
        move |bench, sharing, cx| {
            let words = if paused {
                t!("{org} paused", org = org_name)
            } else {
                t!("{org} reads this board again", org = org_name)
            };
            keep_sharing(bench, &place, sharing);
            bench.parts.redraw_stage(cx);
            crate::settings::team_changed(bench, cx);
            bench.notify(toast::success(words), cx);
        },
        cx,
    );
}

fn request_approval(
    bench: &mut Workbench,
    org: String,
    org_name: String,
    repo: Option<String>,
    cx: &mut Context<Workbench>,
) {
    let Some(project) = bench.project() else {
        return;
    };
    let project = project.path.to_string_lossy().into_owned();
    let target = bench.target();
    let asked =
        target.request_typed::<call::RequestOrgRepoApproval>(RequestOrgRepoApprovalParams {
            org,
            project: project.clone(),
            repo,
        });
    bench.report(
        asked,
        t!("Could not request approval"),
        move |bench, _, cx| {
            crate::settings::team_changed(bench, cx);
            bench.notify(
                toast::success(t!("Requested approval in {org}", org = org_name)),
                cx,
            );
            let place = bench.place();
            let target = bench.target();
            let refreshed = target.request_typed::<call::ProjectSharing>(BoardParams { project });
            cx.spawn(async move |bench, cx| {
                if let Ok(sharing) = refreshed.await {
                    let _ = bench.update(cx, |bench, cx| {
                        if bench.place() == place {
                            bench.feeds.at_mut(&place).sharing = Some(sharing);
                            bench.parts.redraw_stage(cx);
                        }
                    });
                }
            })
            .detach();
        },
        cx,
    );
}

/// Keeps what the core says of a project's sharing while the Share button shows that project.
fn keep_sharing(bench: &mut Workbench, place: &Place, sharing: ProjectSharing) {
    let shown = &mut bench.feeds.at_mut(place).sharing;
    if shown
        .as_ref()
        .is_none_or(|shown| shown.project == sharing.project)
    {
        *shown = Some(sharing);
    }
}
