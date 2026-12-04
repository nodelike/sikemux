//! Settings -> Team: orgs, pending org rule approvals, Suggest-only local repo detection,
//! shared projects (with Pause and polyrepo child repos), and local-only projects.

use std::collections::HashSet;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled, Window,
};
use sikemux_calls::board::{
    BoardParams, DismissShareSuggestionParams, SetSharePausedParams, ShareProjectParams,
};
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_corekit::accounts;
use sikemux_view::calls::AnswerCallParams;
use sikemux_view::device::OrgRole;
use sikemux_view::teammates::{
    ApprovalEntryKind, PendingOrgApproval, ShareSuggestion, SharedChildRepo, SuggestionReason,
    TeamOrg, TeamProject, TeamSharing,
};

use crate::core::Target;
use crate::icons::Icon;
use crate::settings::index::Page::Team;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_4, TEXT_2XS_H, TEXT_SM};
use crate::toast;
use crate::ui::{self, MenuRow};
use crate::workbench::Workbench;

pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        Team,
        "Waiting for you",
        "team approvals approve rules keep drop pending waiting admin",
    ),
    section(
        Team,
        "Shared projects",
        "team share project pause resume repositories polyrepo detected suggested join",
    ),
    section(
        Team,
        "Only you",
        "team unshared private local projects share",
    ),
    section(
        Team,
        "Orgs",
        "orgs org team teams groups plan billing members console sso audit new org",
    ),
    row(Team, "Orgs", "Join org", "join org invite link token team"),
    row(
        Team,
        "Orgs",
        "Bring seat from another account",
        "add account org seat another work email fold bring merge",
    ),
];

#[derive(Default)]
pub struct Fields {
    pub(super) data: Option<TeamSharing>,
    pub(super) stale: bool,
    pub(super) busy: HashSet<String>,
}

pub(super) fn make(bench: &mut Workbench, _window: &mut Window, cx: &mut Context<Workbench>) {
    super::change_pages(bench, cx, |pages, _| {
        pages.team.get_or_insert_default().stale = false;
    });
    read(bench, cx);
}

pub(super) fn read(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    super::change_form(
        bench,
        cx,
        |pages| pages.team.as_mut(),
        |fields, _| fields.stale = false,
    );
    let asked = Target::here(&bench.asks).request_typed::<call::TeamSharing>(NoParams {});
    cx.spawn(async move |bench, cx| {
        let Ok(data) = asked.await else {
            return;
        };
        let _ = bench.update(cx, |bench, cx| {
            super::change_pages(bench, cx, |pages, _| {
                let fields = pages.team.get_or_insert_default();
                fields.data = Some(data);
                fields.stale = false;
            });
        });
    })
    .detach();
}

fn set_busy(bench: &Workbench, key: &str, on: bool, cx: &mut App) {
    super::change_form(
        bench,
        cx,
        |pages| pages.team.as_mut(),
        |fields, _| {
            if on {
                fields.busy.insert(key.to_owned());
            } else {
                fields.busy.remove(key);
            }
        },
    );
}

fn sync_front_sharing(
    bench: &mut Workbench,
    sharing: sikemux_view::teammates::ProjectSharing,
    cx: &mut Context<Workbench>,
) {
    let is_front = bench
        .project()
        .is_some_and(|project| project.path.to_string_lossy() == sharing.project);
    if is_front {
        let place = bench.place();
        bench.feeds.at_mut(&place).sharing = Some(sharing);
        bench.parts.redraw_stage(cx);
    }
}

struct ShareAction {
    project: String,
    name: String,
    org: String,
    org_name: String,
    children: Option<Vec<String>>,
    joined_label: Option<String>,
}

fn share_project(this: &Entity<Workbench>, action: ShareAction, cx: &mut App) {
    let ShareAction {
        project,
        name,
        org,
        org_name,
        children,
        joined_label,
    } = action;
    let busy_key = format!("share:{project}");
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let target = Target::here(&bench.asks);
        let asked = target.request_typed::<call::ShareProject>(ShareProjectParams {
            project: project.clone(),
            org,
            children,
        });
        let busy_done = busy_key.clone();
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                set_busy(bench, &busy_done, false, cx);
                match outcome {
                    Ok(sharing) => {
                        sync_front_sharing(bench, sharing, cx);
                        let message = match joined_label {
                            Some(repo) => t!("Joined {repo} in {org}", repo = repo, org = org_name),
                            None => t!("{name} is shared with {org}", name = name, org = org_name),
                        };
                        bench.notify(toast::success(message), cx);
                        read(bench, cx);
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!("Could not update sharing: {error}", error = error)),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    });
}

fn unshare_project(this: &Entity<Workbench>, project: String, name: String, cx: &mut App) {
    let busy_key = format!("share:{project}");
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let target = Target::here(&bench.asks);
        let asked = target.request_typed::<call::UnshareProject>(BoardParams { project });
        let busy_done = busy_key.clone();
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                set_busy(bench, &busy_done, false, cx);
                match outcome {
                    Ok(sharing) => {
                        sync_front_sharing(bench, sharing, cx);
                        bench.notify(toast::success(t!("Only you see {name}", name = name)), cx);
                        read(bench, cx);
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!("Could not stop sharing: {error}", error = error)),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    });
}

fn toggle_pause(
    this: &Entity<Workbench>,
    project: String,
    name: String,
    org_name: String,
    paused: bool,
    cx: &mut App,
) {
    let busy_key = format!("pause:{project}");
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let target = Target::here(&bench.asks);
        let asked = target
            .request_typed::<call::SetProjectSharePaused>(SetSharePausedParams { project, paused });
        let busy_done = busy_key.clone();
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                set_busy(bench, &busy_done, false, cx);
                match outcome {
                    Ok(sharing) => {
                        sync_front_sharing(bench, sharing, cx);
                        let message = if paused {
                            t!(
                                "{org} sharing paused for {name}",
                                org = org_name,
                                name = name
                            )
                        } else {
                            t!("{org} reads {name} again", org = org_name, name = name)
                        };
                        bench.notify(toast::success(message), cx);
                        read(bench, cx);
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!(
                                "Could not change pause state: {error}",
                                error = error
                            )),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    });
}

fn dismiss_suggestion(
    this: &Entity<Workbench>,
    org: String,
    project_key: String,
    name: String,
    cx: &mut App,
) {
    let busy_key = format!("dismiss:{org}:{project_key}");
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let target = Target::here(&bench.asks);
        let asked =
            target.request_typed::<call::DismissShareSuggestion>(DismissShareSuggestionParams {
                org,
                project_key,
            });
        let busy_done = busy_key.clone();
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                set_busy(bench, &busy_done, false, cx);
                match outcome {
                    Ok(data) => {
                        super::change_pages(bench, cx, |pages, _| {
                            let fields = pages.team.get_or_insert_default();
                            fields.data = Some(data);
                            fields.stale = false;
                        });
                        bench.notify(
                            toast::success(t!("{name} will not be suggested again", name = name)),
                            cx,
                        );
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!(
                                "Could not dismiss suggestion: {error}",
                                error = error
                            )),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    });
}

fn answer_approval(
    this: &Entity<Workbench>,
    approval: PendingOrgApproval,
    keep: bool,
    cx: &mut App,
) {
    let busy_key = format!("approval:{}", approval.call_id);
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let target = Target::here(&bench.asks);
        let option = if keep { "keep" } else { "drop" }.to_owned();
        let asked = target.request_typed::<call::AnswerCall>(AnswerCallParams {
            id: approval.call_id.clone(),
            option: Some(option),
            ..AnswerCallParams::default()
        });
        let busy_done = busy_key.clone();
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                set_busy(bench, &busy_done, false, cx);
                match outcome {
                    Ok(()) => {
                        let message = if keep {
                            t!(
                                "Kept. Every {org} agent on {repo} follows it.",
                                org = approval.org_name,
                                repo = approval.repo_name
                            )
                        } else {
                            t!("Dropped. It stays {who}'s own.", who = approval.member_name)
                        };
                        bench.notify(toast::success(message), cx);
                        read(bench, cx);
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!("Could not save your answer: {error}", error = error)),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    });
}

fn people_label(count: u32) -> String {
    match count {
        0 => String::new(),
        1 => t!("1 person").to_owned(),
        n => t!("{count} people", count = n),
    }
}

fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => t!("{a} and {b}", a = first, b = second),
        [first, rest @ ..] => t!("{a} and {n} others", a = first, n = rest.len()),
    }
}

fn repo_kind_label(project: &TeamProject) -> String {
    if !project.shareable {
        return t!("Not a git repository. Open a git repo or a folder of git repos to share.")
            .to_owned();
    }
    if project.is_polyrepo {
        match project.children.len() {
            1 => t!("Folder of 1 repository").to_owned(),
            n => t!("Folder of {count} repositories", count = n),
        }
    } else {
        t!("Repository").to_owned()
    }
}

fn git_host_icon(host: &str) -> Icon {
    match host {
        "github.com" => Icon::Github,
        "gitlab.com" => Icon::Gitlab,
        "bitbucket.org" => Icon::Bitbucket,
        h if h.contains("forgejo") || h == "codeberg.org" => Icon::Forgejo,
        h if h.contains("gitea") => Icon::Gitea,
        _ => Icon::Git,
    }
}

fn open_web(
    id: impl Into<SharedString>,
    label: &'static str,
    path: &'static str,
    variant: ui::Variant,
    this: &Entity<Workbench>,
) -> ui::Button {
    let this = this.clone();
    ui::Button::new(id.into(), label, variant)
        .trail(ui::icon(Icon::ExternalLink, 11.))
        .on_click(move |_, _, cx| {
            this.update(cx, |_, cx| {
                cx.open_url(&format!("{}{path}", accounts::app_base()))
            })
        })
}

fn initial_mark(name: &str, warm: bool, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let letter: String = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_owned());
    let (bg, fg) = if warm {
        (t.warn.opacity(0.16), t.warn)
    } else {
        (t.live.opacity(0.14), t.live)
    };
    div()
        .size(px(24.))
        .flex_none()
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(theme::ui_text(TEXT_2XS_H))
        .font_weight(FontWeight::SEMIBOLD)
        .child(letter)
        .into_any_element()
}

fn waiting_section(
    approvals: &[PendingOrgApproval],
    multi_org: bool,
    busy: &HashSet<String>,
    lit: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let body: AnyElement = if approvals.is_empty() {
        rows::note(t!("Nothing waits for you."), cx)
    } else {
        div()
            .flex()
            .flex_col()
            .children(approvals.iter().enumerate().map(|(idx, approval)| {
                let is_busy = busy.contains(&format!("approval:{}", approval.call_id));
                let title: SharedString = match approval.kind {
                    ApprovalEntryKind::Rule => {
                        if multi_org {
                            t!(
                                "{who}'s rule for {repo} · {org}",
                                who = approval.member_name,
                                repo = approval.repo_name,
                                org = approval.org_name
                            )
                            .into()
                        } else {
                            t!(
                                "{who}'s rule for {repo}",
                                who = approval.member_name,
                                repo = approval.repo_name
                            )
                            .into()
                        }
                    }
                    ApprovalEntryKind::Note => {
                        if multi_org {
                            t!(
                                "{who}'s note for {repo} · {org}",
                                who = approval.member_name,
                                repo = approval.repo_name,
                                org = approval.org_name
                            )
                            .into()
                        } else {
                            t!(
                                "{who}'s note for {repo}",
                                who = approval.member_name,
                                repo = approval.repo_name
                            )
                            .into()
                        }
                    }
                };
                let quote = format!("“{}”", approval.text);
                let about = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(rows::about_line(quote.into(), t.text_secondary))
                    .children(
                        approval
                            .not_kept
                            .as_ref()
                            .map(|why| rows::about_line(why.clone().into(), t.warn)),
                    )
                    .into_any_element();
                let drop_this = this.clone();
                let keep_this = this.clone();
                let drop_item = approval.clone();
                let keep_item = approval.clone();
                let controls = div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        ui::Button::new(
                            SharedString::from(format!("team-drop-{}", approval.call_id)),
                            t!("Drop"),
                            ui::Variant::Ghost,
                        )
                        .disabled(is_busy)
                        .on_click(move |_, _, cx| {
                            answer_approval(&drop_this, drop_item.clone(), false, cx);
                        }),
                    )
                    .child(
                        ui::Button::new(
                            SharedString::from(format!("team-keep-{}", approval.call_id)),
                            t!("Keep"),
                            ui::Variant::Primary,
                        )
                        .disabled(is_busy)
                        .on_click(move |_, _, cx| {
                            answer_approval(&keep_this, keep_item.clone(), true, cx);
                        }),
                    );
                rows::row_parts(
                    Some(initial_mark(&approval.member_name, idx % 2 == 0, cx)),
                    title,
                    Some(about),
                    controls,
                    cx,
                )
            }))
            .into_any_element()
    };
    let meta = (!approvals.is_empty()).then(|| approvals.len().to_string().into());
    rows::section(n!("Waiting for you"), meta, None, lit, body, cx)
}

fn child_rows(
    project: &TeamProject,
    org: &TeamOrg,
    suggestions: &[&ShareSuggestion],
    busy: &HashSet<String>,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let checked_now: Vec<String> = project
        .children
        .iter()
        .filter(|child| child.checked)
        .map(|child| child.rel_path.clone())
        .collect();
    let project_busy = busy.contains(&format!("share:{}", project.project));

    div()
        .flex()
        .flex_col()
        .pl(px(56.))
        .pr(SPACE_4)
        .pt(px(2.))
        .pb(SPACE_2)
        .border_b(theme::border())
        .border_color(t.line_soft)
        .children(project.children.iter().map(|child: &SharedChildRepo| {
            let suggestion = (!child.checked && child.conflict_org.is_none())
                .then(|| {
                    suggestions.iter().copied().find(|s| {
                        s.org == org.org
                            && s.project == project.project
                            && s.child_rel.as_deref() == Some(child.rel_path.as_str())
                    })
                })
                .flatten();
            let (hint_text, accent_hint): (String, bool) =
                if let Some(conflict) = &child.conflict_org {
                    (t!("Shared with {org}", org = conflict), false)
                } else if child.checked {
                    if !child.shared_by.is_empty() {
                        (
                            t!("You and {who}", who = join_names(&child.shared_by)),
                            false,
                        )
                    } else {
                        (t!("Shared").to_owned(), false)
                    }
                } else if let Some(found) = suggestion {
                    match &found.reason {
                        SuggestionReason::TeammateShared { teammates } => (
                            t!(
                                "{who} shares it with {org}",
                                who = join_names(teammates),
                                org = org.name
                            ),
                            true,
                        ),
                        SuggestionReason::SameGitOrg { sibling_name, .. } => {
                            (t!("Same Git org as {repo}", repo = sibling_name), true)
                        }
                    }
                } else {
                    (t!("Not shared").to_owned(), false)
                };

            let check_this = this.clone();
            let proj_path = project.project.clone();
            let proj_name = project.name.clone();
            let org_id = org.org.clone();
            let org_name = org.name.clone();
            let rel_path = child.rel_path.clone();
            let child_name = child.name.clone();
            let checked = child.checked;
            let current_checked = checked_now.clone();
            let disabled = project_busy || child.conflict_org.is_some() || !org.active;

            let checkbox = Checkbox::new(SharedString::from(format!(
                "team-child-{}-{}-{}",
                org.org, project.project, child.rel_path
            )))
            .checked(checked)
            .disabled(disabled)
            .on_click(move |_, _, cx| {
                let mut next = current_checked.clone();
                if checked {
                    next.retain(|rel| rel != &rel_path);
                    if next.is_empty() {
                        check_this.update(cx, |bench, cx| {
                            bench.notify(
                                toast::error(t!(
                                    "Keep one repository shared, or stop sharing the folder"
                                )),
                                cx,
                            );
                        });
                        return;
                    }
                } else if !next.contains(&rel_path) {
                    next.push(rel_path.clone());
                }
                share_project(
                    &check_this,
                    ShareAction {
                        project: proj_path.clone(),
                        name: proj_name.clone(),
                        org: org_id.clone(),
                        org_name: org_name.clone(),
                        children: Some(next),
                        joined_label: (!checked).then(|| child_name.clone()),
                    },
                    cx,
                );
            });

            let inline_actions = suggestion.map(|found| {
                let dismiss_this = this.clone();
                let join_this = this.clone();
                let dismiss_org = found.org.clone();
                let dismiss_key = found.project_key.clone();
                let dismiss_name = found.name.clone();
                let join_proj = project.project.clone();
                let join_proj_name = project.name.clone();
                let join_org = org.org.clone();
                let join_org_name = org.name.clone();
                let join_child_name = child.name.clone();
                let mut next_children = checked_now.clone();
                if !next_children.contains(&child.rel_path) {
                    next_children.push(child.rel_path.clone());
                }
                let is_teammate = matches!(found.reason, SuggestionReason::TeammateShared { .. });
                let dismiss_busy =
                    busy.contains(&format!("dismiss:{}:{}", found.org, found.project_key));
                div()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(
                        ui::Button::new(
                            SharedString::from(format!(
                                "team-child-dismiss-{}-{}",
                                found.org, found.project_key
                            )),
                            t!("Not now"),
                            ui::Variant::Ghost,
                        )
                        .disabled(dismiss_busy || project_busy)
                        .on_click(move |_, _, cx| {
                            dismiss_suggestion(
                                &dismiss_this,
                                dismiss_org.clone(),
                                dismiss_key.clone(),
                                dismiss_name.clone(),
                                cx,
                            );
                        }),
                    )
                    .child(
                        ui::Button::new(
                            SharedString::from(format!(
                                "team-child-join-{}-{}",
                                found.org, found.project_key
                            )),
                            if is_teammate { t!("Join") } else { t!("Share") },
                            if is_teammate {
                                ui::Variant::Primary
                            } else {
                                ui::Variant::Outline
                            },
                        )
                        .disabled(project_busy || !org.active)
                        .on_click(move |_, _, cx| {
                            share_project(
                                &join_this,
                                ShareAction {
                                    project: join_proj.clone(),
                                    name: join_proj_name.clone(),
                                    org: join_org.clone(),
                                    org_name: join_org_name.clone(),
                                    children: Some(next_children.clone()),
                                    joined_label: is_teammate.then(|| join_child_name.clone()),
                                },
                                cx,
                            );
                        }),
                    )
            });

            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(SPACE_2)
                .min_h(px(30.))
                .px(SPACE_2)
                .mx(-SPACE_2)
                .py(px(3.))
                .rounded(theme::radius_2())
                .hover(|style| style.bg(t.surface_hover))
                .child(checkbox)
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_SM))
                        .text_color(t.text_primary)
                        .child(child.name.clone()),
                )
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(if accent_hint {
                            t.accent
                        } else {
                            t.text_tertiary
                        })
                        .child(hint_text),
                )
                .children(inline_actions)
        }))
        .into_any_element()
}

fn shared_project_row(
    project: &TeamProject,
    org: &TeamOrg,
    suggestions: &[&ShareSuggestion],
    busy: &HashSet<String>,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let shared = project.shared.as_ref();
    let paused = shared.is_some_and(|s| s.paused);
    let share_busy = busy.contains(&format!("share:{}", project.project));
    let pause_busy = busy.contains(&format!("pause:{}", project.project));

    let state_pill: AnyElement = if !org.active {
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(TEXT_2XS_H))
            .text_color(t.warn)
            .child(ui::plan_lapsed_mark(10., cx))
            .child(t!("Plan lapsed"))
            .into_any_element()
    } else if paused {
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(TEXT_2XS_H))
            .text_color(t.warn)
            .child(ui::dot(ui::Tone::Pending, cx))
            .child(t!("Paused"))
            .into_any_element()
    } else {
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(TEXT_2XS_H))
            .text_color(t.text_secondary)
            .child(ui::dot(ui::Tone::Ok, cx))
            .child(t!("Shared"))
            .into_any_element()
    };

    let pause_button = org.active.then(|| {
        let pause_this = this.clone();
        let proj = project.project.clone();
        let name = project.name.clone();
        let org_name = org.name.clone();
        ui::Button::new(
            SharedString::from(format!("team-pause-{}-{}", org.org, project.project)),
            if paused { t!("Resume") } else { t!("Pause") },
            ui::Variant::Ghost,
        )
        .disabled(pause_busy || share_busy)
        .on_click(move |_, _, cx| {
            toggle_pause(
                &pause_this,
                proj.clone(),
                name.clone(),
                org_name.clone(),
                !paused,
                cx,
            );
        })
    });

    let unshare_this = this.clone();
    let unshare_proj = project.project.clone();
    let unshare_name = project.name.clone();
    let share_switch = Switch::new(SharedString::from(format!(
        "team-share-switch-{}-{}",
        org.org, project.project
    )))
    .checked(true)
    .disabled(share_busy)
    .on_change(move |on: &bool, _, cx| {
        if !*on {
            unshare_project(
                &unshare_this,
                unshare_proj.clone(),
                unshare_name.clone(),
                cx,
            );
        }
    });

    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(state_pill)
        .children(pause_button)
        .child(share_switch);

    let mark = ui::mark_box(
        24.,
        ui::icon(
            if project.is_polyrepo {
                Icon::Folder
            } else {
                Icon::Git
            },
            15.,
        ),
    )
    .text_color(t.text_tertiary)
    .into_any_element();

    let main_row = rows::row_with(
        Some(mark),
        project.name.clone(),
        Some(repo_kind_label(project).into()),
        controls,
        cx,
    );

    if project.is_polyrepo && !project.children.is_empty() {
        div()
            .flex()
            .flex_col()
            .child(main_row)
            .child(child_rows(project, org, suggestions, busy, this, cx))
            .into_any_element()
    } else {
        main_row.into_any_element()
    }
}

fn suggestion_row(
    suggestion: &ShareSuggestion,
    busy: &HashSet<String>,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let is_teammate = matches!(suggestion.reason, SuggestionReason::TeammateShared { .. });
    let share_busy = busy.contains(&format!("share:{}", suggestion.project));
    let dismiss_busy = busy.contains(&format!(
        "dismiss:{}:{}",
        suggestion.org, suggestion.project_key
    ));

    let (mark, about): (AnyElement, String) = match &suggestion.reason {
        SuggestionReason::TeammateShared { teammates } => {
            let first = teammates.first().map(String::as_str).unwrap_or("T");
            (
                initial_mark(first, true, cx),
                t!(
                    "Shared by {who} in {org}",
                    who = join_names(teammates),
                    org = suggestion.org_name
                ),
            )
        }
        SuggestionReason::SameGitOrg {
            git_host,
            git_owner,
            sibling_name,
        } => (
            ui::mark_box(24., ui::icon(git_host_icon(git_host), 15.))
                .text_color(t.text_primary)
                .into_any_element(),
            t!(
                "Same Git org ({owner}) as {repo}. Nobody shares it yet.",
                owner = git_owner,
                repo = sibling_name
            ),
        ),
    };

    let dismiss_this = this.clone();
    let dismiss_org = suggestion.org.clone();
    let dismiss_key = suggestion.project_key.clone();
    let dismiss_name = suggestion.name.clone();

    let accept_this = this.clone();
    let accept_proj = suggestion.project.clone();
    let accept_name = suggestion.name.clone();
    let accept_org = suggestion.org.clone();
    let accept_org_name = suggestion.org_name.clone();
    let accept_children = suggestion.child_rel.clone().map(|rel| vec![rel]);
    let joined_label = is_teammate.then(|| suggestion.name.clone());

    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            ui::Button::new(
                SharedString::from(format!(
                    "team-suggest-dismiss-{}-{}",
                    suggestion.org, suggestion.project_key
                )),
                t!("Not now"),
                ui::Variant::Ghost,
            )
            .disabled(dismiss_busy || share_busy)
            .on_click(move |_, _, cx| {
                dismiss_suggestion(
                    &dismiss_this,
                    dismiss_org.clone(),
                    dismiss_key.clone(),
                    dismiss_name.clone(),
                    cx,
                );
            }),
        )
        .child(
            ui::Button::new(
                SharedString::from(format!(
                    "team-suggest-accept-{}-{}",
                    suggestion.org, suggestion.project_key
                )),
                if is_teammate { t!("Join") } else { t!("Share") },
                if is_teammate {
                    ui::Variant::Primary
                } else {
                    ui::Variant::Outline
                },
            )
            .disabled(share_busy || dismiss_busy)
            .on_click(move |_, _, cx| {
                share_project(
                    &accept_this,
                    ShareAction {
                        project: accept_proj.clone(),
                        name: accept_name.clone(),
                        org: accept_org.clone(),
                        org_name: accept_org_name.clone(),
                        children: accept_children.clone(),
                        joined_label: joined_label.clone(),
                    },
                    cx,
                );
            }),
        );

    rows::row_with(
        Some(mark),
        suggestion.name.clone(),
        Some(about.into()),
        controls,
        cx,
    )
    .into_any_element()
}

struct OrgSectionData<'a> {
    org: &'a TeamOrg,
    shared_projects: &'a [&'a TeamProject],
    top_suggestions: &'a [&'a ShareSuggestion],
    child_suggestions: &'a [&'a ShareSuggestion],
    busy: &'a HashSet<String>,
}

fn org_section(
    section: OrgSectionData<'_>,
    lit: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let OrgSectionData {
        org,
        shared_projects,
        top_suggestions,
        child_suggestions,
        busy,
    } = section;
    let mut meta_parts: Vec<String> = vec![ui::org_role_name(org.role).to_owned()];
    let people = people_label(org.people);
    if !people.is_empty() {
        meta_parts.push(people);
    }
    if !org.active {
        meta_parts.push(t!("Plan lapsed").to_owned());
    } else if org.preview {
        meta_parts.push(t!("Free during preview").to_owned());
    }
    let meta: SharedString = meta_parts.join(" · ").into();

    let console = open_web(
        format!("team-org-console-{}", org.org),
        t!("Console"),
        "/team",
        ui::Variant::Outline,
        this,
    )
    .into_any_element();

    let body: AnyElement =
        if shared_projects.is_empty() && top_suggestions.is_empty() {
            rows::note(
                t!(
                    "No projects on this Mac are shared with {org} yet.",
                    org = org.name
                ),
                cx,
            )
        } else {
            div()
                .flex()
                .flex_col()
                .children(shared_projects.iter().map(|project| {
                    shared_project_row(project, org, child_suggestions, busy, this, cx)
                }))
                .children(
                    top_suggestions
                        .iter()
                        .map(|suggestion| suggestion_row(suggestion, busy, this, cx)),
                )
                .into_any_element()
        };

    rows::section_with(
        org.name.clone(),
        Some(meta),
        Some(console),
        None,
        lit,
        body,
        cx,
    )
}

fn only_you_section(
    projects: &[&TeamProject],
    active_orgs: &[&TeamOrg],
    busy: &HashSet<String>,
    lit: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let body = div()
        .flex()
        .flex_col()
        .children(projects.iter().map(|project| {
            let share_busy = busy.contains(&format!("share:{}", project.project));
            let mark = ui::mark_box(
                24.,
                ui::icon(
                    if project.is_polyrepo || !project.shareable {
                        Icon::Folder
                    } else {
                        Icon::Git
                    },
                    15.,
                ),
            )
            .text_color(t.text_tertiary)
            .into_any_element();

            let control: AnyElement = match (project.shareable, active_orgs) {
                (false, _) | (true, []) => ui::Button::new(
                    SharedString::from(format!("team-only-share-{}", project.project)),
                    t!("Share"),
                    ui::Variant::Outline,
                )
                .icon(Icon::Share)
                .disabled(true)
                .into_any_element(),
                (true, [org]) => {
                    let share_this = this.clone();
                    let proj = project.project.clone();
                    let name = project.name.clone();
                    let org_id = org.org.clone();
                    let org_name = org.name.clone();
                    ui::Button::new(
                        SharedString::from(format!("team-only-share-{}", project.project)),
                        t!("Share"),
                        ui::Variant::Outline,
                    )
                    .icon(Icon::Share)
                    .disabled(share_busy)
                    .on_click(move |_, _, cx| {
                        share_project(
                            &share_this,
                            ShareAction {
                                project: proj.clone(),
                                name: name.clone(),
                                org: org_id.clone(),
                                org_name: org_name.clone(),
                                children: None,
                                joined_label: None,
                            },
                            cx,
                        );
                    })
                    .into_any_element()
                }
                (true, many) => {
                    let share_this = this.clone();
                    let proj = project.project.clone();
                    let name = project.name.clone();
                    let org_choices: Vec<(String, String, u32)> = many
                        .iter()
                        .map(|org| (org.org.clone(), org.name.clone(), org.people))
                        .collect();
                    let trigger = ui::Button::new(
                        SharedString::from(format!("team-only-share-menu-{}", project.project)),
                        t!("Share"),
                        ui::Variant::Outline,
                    )
                    .icon(Icon::Share)
                    .trail(ui::icon(Icon::ChevronDown, 12.))
                    .disabled(share_busy);
                    ui::menu_button(
                        SharedString::from(format!("team-only-menu-{}", project.project)),
                        Anchor::BottomRight,
                        trigger,
                        move |mut popup, _, cx| {
                            popup = popup.label(t!("Share with")).item(
                                MenuRow::new(t!("Only you"))
                                    .item(cx)
                                    .checked(true)
                                    .disabled(true),
                            );
                            for (org_id, org_name, people) in &org_choices {
                                let share_this = share_this.clone();
                                let proj = proj.clone();
                                let name = name.clone();
                                let org_id = org_id.clone();
                                let org_name = org_name.clone();
                                let mut row = MenuRow::new(org_name.clone());
                                let count = people_label(*people);
                                if !count.is_empty() {
                                    row = row.hint(count);
                                }
                                popup = popup.item(row.item(cx).on_click(move |_, _, cx| {
                                    share_project(
                                        &share_this,
                                        ShareAction {
                                            project: proj.clone(),
                                            name: name.clone(),
                                            org: org_id.clone(),
                                            org_name: org_name.clone(),
                                            children: None,
                                            joined_label: None,
                                        },
                                        cx,
                                    );
                                }));
                            }
                            popup
                        },
                    )
                    .into_any_element()
                }
            };

            rows::row_with(
                Some(mark),
                project.name.clone(),
                Some(repo_kind_label(project).into()),
                control,
                cx,
            )
        }));

    rows::section(n!("Only you"), None, None, lit, body, cx)
}

fn orgs_management_section(
    bench: &Workbench,
    org_count: usize,
    lit: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let add_control: AnyElement = match bench.adding_account.as_ref() {
        Some(state) => {
            let copy_this = this.clone();
            let cancel_this = this.clone();
            let status = if state.busy {
                t!("Opening browser…")
            } else {
                t!("Waiting to bring seat…")
            };
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(ui::working(12., t.accent))
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_secondary)
                        .child(status),
                )
                .when(state.link.is_some(), |row| {
                    row.child(
                        ui::Button::new(
                            "team-add-copy",
                            if state.copied {
                                t!("Copied")
                            } else {
                                t!("Copy link")
                            },
                            ui::Variant::Outline,
                        )
                        .icon(if state.copied {
                            Icon::Check
                        } else {
                            Icon::Copy
                        })
                        .on_click(move |_, _, cx| {
                            copy_this.update(cx, |bench, cx| bench.copy_add_account_link(cx))
                        }),
                    )
                })
                .child(
                    ui::Button::new("team-add-cancel", t!("Cancel"), ui::Variant::Ghost).on_click(
                        move |_, _, cx| {
                            cancel_this.update(cx, |bench, cx| bench.cancel_add_account(cx))
                        },
                    ),
                )
                .into_any_element()
        }
        None => {
            let start_this = this.clone();
            ui::Button::new("team-add-account", t!("Bring seat"), ui::Variant::Outline)
                .on_click(move |_, _, cx| {
                    start_this.update(cx, |bench, cx| bench.start_add_account(cx))
                })
                .into_any_element()
        }
    };

    let join_this = this.clone();
    let join_button = ui::Button::new("team-join-org", t!("Join org"), ui::Variant::Outline)
        .icon(Icon::Plus)
        .on_click(move |_, _, cx| join_this.update(cx, |bench, cx| bench.prompt_join_org(cx)));

    let body = div()
        .flex()
        .flex_col()
        .child(rows::row(
            t!("Join org"),
            Some(t!(
                "Paste an org invite link to add its seat to this account."
            )),
            join_button,
            cx,
        ))
        .child(rows::row(
            t!("Bring seat from another account"),
            Some(t!(
                "Move an org seat from another Sikemux account into this one."
            )),
            add_control,
            cx,
        ))
        .child(rows::row_keeping_control(
            None,
            t!("People, groups, billing, SSO and audit are on app.sikemux.com"),
            None,
            open_web(
                "team-orgs-open",
                t!("Open"),
                "/team",
                ui::Variant::Outline,
                this,
            ),
            cx,
        ));

    rows::section_with(
        n!("Orgs"),
        (org_count > 0).then(|| org_count.to_string().into()),
        Some(
            open_web(
                "team-org-new",
                t!("New org"),
                "/team",
                ui::Variant::Outline,
                this,
            )
            .into_any_element(),
        ),
        Some(t!("The orgs you're in. Their model keys and skills show beside your own.").into()),
        lit,
        body,
        cx,
    )
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let account = bench.this_view().and_then(|view| view.account.as_deref());
    if account.is_none() {
        return vec![rows::note(
            t!("Sign in on Account to join an org and share projects."),
            cx,
        )];
    }

    let Some(fields) = pages.team.as_ref() else {
        return vec![rows::note(t!("Loading team sharing…"), cx)];
    };
    let Some(data) = fields.data.as_ref() else {
        return vec![rows::note(t!("Loading team sharing…"), cx)];
    };

    let mut sections = Vec::new();
    let manages_any = data
        .orgs
        .iter()
        .any(|org| matches!(org.role, OrgRole::Owner | OrgRole::Admin));
    if !data.approvals.is_empty() || manages_any {
        sections.push(waiting_section(
            &data.approvals,
            data.orgs.len() > 1,
            &fields.busy,
            lit("Waiting for you"),
            this,
            cx,
        ));
    }

    let child_suggestions: Vec<&ShareSuggestion> = data
        .suggestions
        .iter()
        .filter(|s| s.parent_shared)
        .collect();
    let top_suggestions: Vec<&ShareSuggestion> = data
        .suggestions
        .iter()
        .filter(|s| !s.parent_shared)
        .collect();
    let suggested_projects: HashSet<&str> =
        top_suggestions.iter().map(|s| s.project.as_str()).collect();

    for org in &data.orgs {
        let shared_here: Vec<&TeamProject> = data
            .projects
            .iter()
            .filter(|p| p.shared.as_ref().is_some_and(|s| s.org == org.org))
            .collect();
        let org_top_suggestions: Vec<&ShareSuggestion> = top_suggestions
            .iter()
            .copied()
            .filter(|s| s.org == org.org)
            .collect();
        sections.push(org_section(
            OrgSectionData {
                org,
                shared_projects: &shared_here,
                top_suggestions: &org_top_suggestions,
                child_suggestions: &child_suggestions,
                busy: &fields.busy,
            },
            lit("Shared projects"),
            this,
            cx,
        ));
    }

    let only_you: Vec<&TeamProject> = data
        .projects
        .iter()
        .filter(|p| p.shared.is_none() && !suggested_projects.contains(p.project.as_str()))
        .collect();
    let active_orgs: Vec<&TeamOrg> = data.orgs.iter().filter(|org| org.active).collect();
    if !only_you.is_empty() {
        sections.push(only_you_section(
            &only_you,
            &active_orgs,
            &fields.busy,
            lit("Only you"),
            this,
            cx,
        ));
    }

    sections.push(orgs_management_section(
        bench,
        data.orgs.len(),
        lit("Orgs"),
        this,
        cx,
    ));

    sections
}
