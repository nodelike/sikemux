//! Settings -> Team: what waits on an org's admins, whose agents may ask yours, and which projects
//! each org has beside the ones only you have.

use std::collections::HashSet;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, Entity, FontWeight, IntoElement, ParentElement,
    SharedString, Styled, Window,
};
use sikemux_accounts as accounts;
use sikemux_calls::board::SetTeammateAskTrustParams;
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_view::calls::AnswerCallParams;
use sikemux_view::device::AccountOrg;
use sikemux_view::org_catalog::{OrgProjectLink, OrgSyncState};
use sikemux_view::teammates::{
    ApprovalEntryKind, PendingOrgApproval, ProjectAskSummary, TeamOrg, TeamProject, TeamSharing,
    TeammateTrust, TeammateTrustState, WorkIntakeMode,
};
use sikemux_view::workspace::ProjectInfo;

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::org_directory::Purpose;
use crate::rail::PlaceMark;
use crate::settings::index::Page::Team;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::theme::{self, Tokens, SPACE_2, SPACE_4, TEXT_2XS_H};
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        Team,
        "Waiting for you",
        "team approvals approve rules keep drop pending waiting admin",
    ),
    section(
        Team,
        "Teammates",
        "team teammates trust allow revoke decline access asks work requests auto triage chief",
    ),
    section(
        Team,
        "Organization projects",
        "team org share publish link browse projects directory archive disconnect connected pause resume",
    ),
    section(
        Team,
        "Only you",
        "team unshared private local projects publish link share",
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

fn first_name(name: &str) -> &str {
    name.split_whitespace()
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(name)
}

fn set_teammate_trust(
    this: &Entity<Workbench>,
    org: String,
    member: String,
    name: String,
    allow: bool,
    cx: &mut App,
) {
    let busy_key = format!("trust:{org}:{member}");
    let first = first_name(&name).to_owned();
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let target = Target::here(&bench.asks);
        let asked = target.request_typed::<call::SetTeammateAskTrust>(SetTeammateAskTrustParams {
            org: Some(org),
            member,
            allow,
            name: Some(name),
            work_intake: None,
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
                        let message = if allow {
                            t!("Allowed {name}", name = first)
                        } else {
                            t!("Revoked {name}", name = first)
                        };
                        bench.notify(toast::success(message), cx);
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!(
                                "Could not update teammate access: {error}",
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

/// Sets whether a trusted teammate's work requests ask the person first or go to the chief.
fn set_work_intake(
    this: &Entity<Workbench>,
    teammate: &TeammateTrust,
    mode: WorkIntakeMode,
    cx: &mut App,
) {
    let (org, person) = (teammate.org.clone(), &teammate.person);
    let busy_key = format!("trust:{org}:{}", person.member);
    let first = first_name(&person.name).to_owned();
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let asked = Target::here(&bench.asks).request_typed::<call::SetTeammateAskTrust>(
            SetTeammateAskTrustParams {
                org: Some(org),
                member: person.member.clone(),
                allow: true,
                name: Some(person.name.clone()),
                work_intake: Some(mode),
            },
        );
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                set_busy(bench, &busy_key, false, cx);
                let said = match outcome {
                    Ok(data) => {
                        super::change_pages(bench, cx, |pages, _| {
                            let fields = pages.team.get_or_insert_default();
                            fields.data = Some(data);
                            fields.stale = false;
                        });
                        toast::success(match mode {
                            WorkIntakeMode::AskFirst => {
                                t!("{name}'s work requests ask you first", name = first)
                            }
                            WorkIntakeMode::AutoTriageChief => {
                                t!("{name}'s work requests go to @Chief", name = first)
                            }
                        })
                    }
                    Err(error) => {
                        toast::error(t!("Could not update work requests: {error}", error = error))
                    }
                };
                bench.notify(said, cx);
            });
        })
        .detach();
    });
}

/// Under a trusted teammate's row: what happens to the work they send.
fn work_intake_line(
    teammate: &TeammateTrust,
    busy: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let allowed = teammate.org_auto_triage_allowed;
    let auto = allowed && teammate.work_intake == WorkIntakeMode::AutoTriageChief;
    let locked = (!allowed).then(|| t!("Auto-triage is off by org policy"));
    let choice = ui::Segmented::words(
        SharedString::from(format!(
            "team-work-intake-{}-{}",
            teammate.org, teammate.person.member
        )),
        vec![
            (t!("Ask first").into(), None),
            (t!("Auto-triage with @Chief").into(), None),
        ],
        usize::from(auto),
    )
    .disabled_because(locked)
    .when(!busy, |choice| {
        let (this, teammate) = (this.clone(), teammate.clone());
        choice.on_select(move |at: &usize, _, cx| {
            let mode = match *at {
                0 => WorkIntakeMode::AskFirst,
                _ => WorkIntakeMode::AutoTriageChief,
            };
            if (mode == WorkIntakeMode::AutoTriageChief) != auto {
                set_work_intake(&this, &teammate, mode, cx);
            }
        })
    });
    let quiet = |words: &'static str| {
        div()
            .text_size(theme::ui_text(TEXT_2XS_H))
            .text_color(t.text_tertiary)
            .child(words)
    };
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(SPACE_2)
        .pl(px(56.))
        .pr(SPACE_4)
        .pb(px(10.))
        .border_b(theme::border())
        .border_color(t.line_soft)
        .child(quiet(t!("Work requests")).text_color(t.text_secondary))
        .children(locked.map(quiet))
        .child(div().flex_none().ml_auto().child(choice))
        .into_any_element()
}

fn open_project_tasks(this: &Entity<Workbench>, folder: String, cx: &mut App) {
    this.update(cx, |bench, cx| {
        let project_id = bench
            .projects()
            .iter()
            .find(|project| project.path.to_string_lossy() == folder)
            .map(|project| project.id.clone());
        let Some(project_id) = project_id else {
            return;
        };
        let agent_id = bench.this_view().and_then(|view| {
            view.workspace
                .agents
                .iter()
                .find(|agent| agent.project == project_id && !bench.is_child_agent(&agent.id))
                .or_else(|| {
                    view.workspace
                        .agents
                        .iter()
                        .find(|agent| agent.project == project_id)
                })
                .map(|agent| agent.id.clone())
        });
        if let Some(agent_id) = agent_id {
            bench.open_agent(&agent_id, cx);
            bench.show_tasks(&agent_id, cx);
        }
    });
}

fn people_label(count: u32) -> String {
    match count {
        0 => String::new(),
        1 => t!("1 person").to_owned(),
        n => t!("{count} people", count = n),
    }
}

/// An org's people where the window has them in front: how many are online, with a quiet
/// presence chip for each teammate.
fn people_row(bench: &Workbench, org: &TeamOrg, cx: &App) -> Option<AnyElement> {
    let t = Tokens::get(cx);
    let team = bench.team.read(cx);
    let shown = team.presence_in(&org.org)?;
    let online = match shown.online() {
        0 => t!("Nobody online").to_owned(),
        count => t!("{count} online", count = count),
    };
    let chips = div()
        .pt(px(6.))
        .flex()
        .flex_wrap()
        .gap(px(6.))
        .children(
            (shown.people.iter()).map(|teammate| crate::team_presence::chip(teammate, bench, cx)),
        )
        .into_any_element();
    let mark = ui::mark_box(24., ui::icon(Icon::Users, 15.))
        .text_color(t.text_tertiary)
        .into_any_element();
    Some(rows::row_parts(Some(mark), online, Some(chips), div(), cx).into_any_element())
}

fn open_web(
    id: impl Into<SharedString>,
    label: &'static str,
    path: impl Into<String>,
    variant: ui::Variant,
    this: &Entity<Workbench>,
) -> ui::Button {
    let this = this.clone();
    let path = path.into();
    ui::Button::new(id.into(), label, variant)
        .trail(ui::icon(Icon::ExternalLink, 11.))
        .on_click(move |_, _, cx| {
            let url = format!("{}{path}", accounts::app_base());
            this.update(cx, |_, cx| cx.open_url(&url))
        })
}

fn initial_mark(name: &str, warm: bool, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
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
        .child(ui::letters_of(name))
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

fn teammates_section(
    bench: &Workbench,
    teammates: &[TeammateTrust],
    multi_org: bool,
    busy: &HashSet<String>,
    lit: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let body: AnyElement = if teammates.is_empty() {
        rows::note(
            t!("When a teammate's agent asks yours for the first time, their request appears here."),
            cx,
        )
    } else {
        div()
            .flex()
            .flex_col()
            .children(teammates.iter().map(|tm| {
                let is_busy = busy.contains(&format!("trust:{}:{}", tm.org, tm.person.member));
                let mark = crate::task_list::face(&tm.person, 24., &bench.asks, cx);
                let org_suffix = if multi_org && !tm.org_name.is_empty() {
                    format!(" · {}", tm.org_name)
                } else {
                    String::new()
                };
                let (status_line, status_color) = match tm.state {
                    TeammateTrustState::Pending => (
                        format!(
                            "{}{org_suffix}",
                            t!(
                                "Requested access · {age}",
                                age = ui::time::age(tm.updated_at)
                            )
                        ),
                        t.warn,
                    ),
                    TeammateTrustState::Allowed => {
                        let summary = if tm.ask_count > 0 {
                            let count_label = match tm.ask_count {
                                1 => t!("1 ask").to_owned(),
                                n => t!("{count} asks", count = n),
                            };
                            match tm.last_asked_at {
                                Some(at) => {
                                    let age = ui::time::age(at);
                                    if age == "now" {
                                        t!("{count} · just now", count = count_label)
                                    } else {
                                        t!("{count} · {age} ago", count = count_label, age = age)
                                    }
                                }
                                None => count_label,
                            }
                        } else {
                            t!("Allowed across connected projects").to_owned()
                        };
                        (format!("{summary}{org_suffix}"), t.text_tertiary)
                    }
                    TeammateTrustState::Revoked => {
                        (format!("{}{org_suffix}", t!("Revoked")), t.warn)
                    }
                };
                let about = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(rows::about_line(status_line.into(), status_color))
                    .children(
                        (tm.state == TeammateTrustState::Pending)
                            .then_some(tm.first_question.as_deref())
                            .flatten()
                            .filter(|q| !q.is_empty())
                            .map(|q| rows::about_line(format!("“{q}”").into(), t.text_secondary)),
                    )
                    .into_any_element();
                let controls: AnyElement = match tm.state {
                    TeammateTrustState::Pending => {
                        let decline_this = this.clone();
                        let allow_this = this.clone();
                        let decline_org = tm.org.clone();
                        let allow_org = tm.org.clone();
                        let decline_member = tm.person.member.clone();
                        let allow_member = tm.person.member.clone();
                        let decline_name = tm.person.name.clone();
                        let allow_name = tm.person.name.clone();
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .child(
                                ui::Button::new(
                                    SharedString::from(format!(
                                        "team-trust-decline-{}-{}",
                                        tm.org, tm.person.member
                                    )),
                                    t!("Decline"),
                                    ui::Variant::Ghost,
                                )
                                .disabled(is_busy)
                                .on_click(move |_, _, cx| {
                                    set_teammate_trust(
                                        &decline_this,
                                        decline_org.clone(),
                                        decline_member.clone(),
                                        decline_name.clone(),
                                        false,
                                        cx,
                                    );
                                }),
                            )
                            .child(
                                ui::Button::new(
                                    SharedString::from(format!(
                                        "team-trust-allow-{}-{}",
                                        tm.org, tm.person.member
                                    )),
                                    t!("Allow"),
                                    ui::Variant::Primary,
                                )
                                .disabled(is_busy)
                                .on_click(move |_, _, cx| {
                                    set_teammate_trust(
                                        &allow_this,
                                        allow_org.clone(),
                                        allow_member.clone(),
                                        allow_name.clone(),
                                        true,
                                        cx,
                                    );
                                }),
                            )
                            .into_any_element()
                    }
                    TeammateTrustState::Allowed => {
                        let revoke_this = this.clone();
                        let revoke_org = tm.org.clone();
                        let revoke_member = tm.person.member.clone();
                        let revoke_name = tm.person.name.clone();
                        ui::Button::new(
                            SharedString::from(format!(
                                "team-trust-revoke-{}-{}",
                                tm.org, tm.person.member
                            )),
                            t!("Revoke"),
                            ui::Variant::Outline,
                        )
                        .disabled(is_busy)
                        .on_click(move |_, _, cx| {
                            set_teammate_trust(
                                &revoke_this,
                                revoke_org.clone(),
                                revoke_member.clone(),
                                revoke_name.clone(),
                                false,
                                cx,
                            );
                        })
                        .into_any_element()
                    }
                    TeammateTrustState::Revoked => {
                        let allow_this = this.clone();
                        let allow_org = tm.org.clone();
                        let allow_member = tm.person.member.clone();
                        let allow_name = tm.person.name.clone();
                        ui::Button::new(
                            SharedString::from(format!(
                                "team-trust-reallow-{}-{}",
                                tm.org, tm.person.member
                            )),
                            t!("Allow"),
                            ui::Variant::Outline,
                        )
                        .disabled(is_busy)
                        .on_click(move |_, _, cx| {
                            set_teammate_trust(
                                &allow_this,
                                allow_org.clone(),
                                allow_member.clone(),
                                allow_name.clone(),
                                true,
                                cx,
                            );
                        })
                        .into_any_element()
                    }
                };
                let intake = (tm.state == TeammateTrustState::Allowed)
                    .then(|| work_intake_line(tm, is_busy, this, cx));
                let row = rows::row_parts(
                    Some(mark),
                    tm.person.name.clone(),
                    Some(about),
                    controls,
                    cx,
                );
                div()
                    .flex()
                    .flex_col()
                    .child(row.when(intake.is_some(), |row| row.border_b(px(0.))))
                    .children(intake)
            }))
            .into_any_element()
    };
    let meta = (!teammates.is_empty()).then(|| teammates.len().to_string().into());
    rows::section(n!("Teammates"), meta, None, lit, body, cx)
}

fn project_asks_line(
    bench: &Workbench,
    project: &TeamProject,
    summary: &ProjectAskSummary,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let text = {
        let count_label = match summary.today_count {
            1 => t!("1 ask today").to_owned(),
            n => t!("{count} asks today", count = n),
        };
        match (&summary.last_by, summary.last_at) {
            (Some(person), Some(at)) => {
                let who = first_name(&person.name);
                let age = ui::time::age(at);
                if age == "now" {
                    t!(
                        "{count} · last from {who}, just now",
                        count = count_label,
                        who = who
                    )
                } else {
                    t!(
                        "{count} · last from {who}, {age} ago",
                        count = count_label,
                        who = who,
                        age = age
                    )
                }
            }
            _ => count_label,
        }
    };
    let faces =
        div()
            .flex()
            .items_center()
            .children(
                summary
                    .people
                    .iter()
                    .take(3)
                    .enumerate()
                    .map(|(ix, person)| {
                        div()
                            .when(ix > 0, |face| face.ml(px(-4.)))
                            .rounded_full()
                            .border(theme::border())
                            .border_color(t.surface)
                            .child(crate::task_list::face(person, 14., &bench.asks, cx))
                    }),
            );
    let view_this = this.clone();
    let folder = project.project.clone();
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .pl(px(56.))
        .pr(SPACE_4)
        .pt(px(2.))
        .pb(SPACE_2)
        .border_b(theme::border())
        .border_color(t.line_soft)
        .child(faces)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(text),
        )
        .child(
            ui::Button::new(
                SharedString::from(format!("team-view-tasks-{}", project.project)),
                t!("View in Work"),
                ui::Variant::Ghost,
            )
            .on_click(move |_, _, cx| {
                open_project_tasks(&view_this, folder.clone(), cx);
            }),
        )
        .into_any_element()
}

/// A project in one of the page's lists, with what its organization menu offers.
fn project_row(
    bench: &Workbench,
    project: &ProjectInfo,
    about: Option<SharedString>,
    asks: Option<&TeamProject>,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let mark = PlaceMark::of_project(bench, Some(project)).draw(15., cx);
    let mark = ui::mark_box(24., mark).into_any_element();
    let menu = crate::org_sharing::menu(bench, &Place::This, project, this.downgrade());
    let control = menu.map(|items| {
        let trigger = ui::Button::new(
            SharedString::from(format!("team-manage-{}", project.id)),
            t!("Manage"),
            ui::Variant::Ghost,
        )
        .trail(ui::icon(Icon::ChevronDown, 11.));
        ui::menu_button(
            SharedString::from(format!("team-manage-menu-{}", project.id)),
            Anchor::TopRight,
            trigger,
            move |popup, window, cx| items(popup, window, cx),
        )
    });
    let row = rows::row_with(
        Some(mark),
        project.name.clone(),
        about,
        div().children(control),
        cx,
    );
    let asked = asks
        .and_then(|told| told.asks.as_ref().map(|summary| (told, summary)))
        .filter(|(_, summary)| summary.today_count > 0)
        .map(|(told, summary)| project_asks_line(bench, told, summary, this, cx));
    match asked {
        Some(asked) => div()
            .flex()
            .flex_col()
            .child(row)
            .child(asked)
            .into_any_element(),
        None => row.into_any_element(),
    }
}

/// What the person may do in an organization's project, for the line under its name.
fn standing(link: &OrgProjectLink) -> &'static str {
    match link.org_sync_state {
        OrgSyncState::Revoked => t!("No longer shared with you"),
        OrgSyncState::Archived => t!("Archived"),
        OrgSyncState::Active if link.paused => {
            t!("Paused: teammates get nothing from this project")
        }
        OrgSyncState::Active if link.can_manage => t!("You can manage"),
        OrgSyncState::Active if link.can_write => t!("You can edit"),
        OrgSyncState::Active => t!("You can view"),
    }
}

fn org_section(
    bench: &Workbench,
    org: &AccountOrg,
    told: Option<&TeamSharing>,
    lit: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let team = told.and_then(|told| told.orgs.iter().find(|team| team.org == org.id));
    let mut meta_parts: Vec<String> = vec![ui::org_role_name(org.role).to_owned()];
    let people = team.map_or_else(String::new, |team| people_label(team.people));
    if !people.is_empty() {
        meta_parts.push(people);
    }
    if !org.active {
        meta_parts.push(t!("Plan lapsed").to_owned());
    } else if org.preview {
        meta_parts.push(t!("Free during preview").to_owned());
    }
    let meta: SharedString = meta_parts.join(" · ").into();

    let opens = |id: &str, label: String, purpose: Purpose| {
        let (this, org_id, org_name) = (this.clone(), org.id.clone(), org.name.clone());
        ui::Button::new(
            SharedString::from(format!("team-org-{id}-{}", org.id)),
            label,
            ui::Variant::Outline,
        )
        .on_click(move |_, window, cx| {
            this.update(cx, |bench, cx| {
                let purpose = purpose.clone();
                bench.open_org_directory(Place::This, &org_id, &org_name, purpose, window, cx);
            });
        })
    };
    let browse = opens("browse", t!("Browse projects").to_owned(), Purpose::Browse);
    let requests = match crate::org_requests::asked_in(bench, &org.id).len() {
        0 => t!("Requests").to_owned(),
        waiting => t!("Requests · {count}", count = waiting),
    };
    let requests = opens("requests", requests, Purpose::Requests);
    let header_actions = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(SPACE_2)
        .when(org.active, |row| row.child(browse).child(requests))
        .when(team.is_some(), |row| {
            row.child(open_web(
                format!("team-org-console-{}", org.id),
                t!("Console"),
                "/team",
                ui::Variant::Outline,
                this,
            ))
        })
        .into_any_element();

    let projects: Vec<AnyElement> = (projects(bench).iter())
        .filter_map(|project| Some((project, project.org_project.as_ref()?)))
        .filter(|(_, link)| link.org_id == org.id)
        .map(|(project, link)| {
            let folder = project.path.to_string_lossy();
            let asks = told.and_then(|told| told.projects.iter().find(|p| p.project == folder));
            project_row(bench, project, Some(standing(link).into()), asks, this, cx)
        })
        .collect();
    let none = projects.is_empty().then(|| {
        rows::note(
            t!("No {org} projects on this host yet.", org = org.name),
            cx,
        )
    });
    let body = div()
        .flex()
        .flex_col()
        .children(team.and_then(|team| people_row(bench, team, cx)))
        .children(projects)
        .children(none)
        .into_any_element();

    rows::section_with(
        org.name.clone(),
        None,
        Some(header_actions),
        Some(meta),
        lit,
        body,
        cx,
    )
}

fn projects(bench: &Workbench) -> &[ProjectInfo] {
    bench
        .this_view()
        .map_or(&[], |view| view.workspace.projects.as_slice())
}

/// The projects no organization has, each with what may be done about that.
fn only_you_section(
    bench: &Workbench,
    lit: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let own: Vec<AnyElement> = (projects(bench).iter())
        .filter(|project| project.org_project.is_none() && !project.space_home)
        .map(|project| {
            let about = (!project.kept_by_sikemux()).then(|| {
                let home = bench.home_at(&Place::This);
                ui::path::tilde(&project.path.to_string_lossy(), home.as_deref()).into()
            });
            project_row(bench, project, about, None, this, cx)
        })
        .collect();
    if own.is_empty() {
        return None;
    }
    let body = div().flex().flex_col().children(own);
    Some(rows::section(n!("Only you"), None, None, lit, body, cx))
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
    let orgs = crate::servers::orgs(bench);
    if account.is_none() && orgs.is_empty() {
        return vec![rows::note(
            t!("Sign in on Account to join an org and share projects with it."),
            cx,
        )];
    }
    let Some(fields) = pages.team.as_ref() else {
        return vec![rows::note(t!("Loading your team…"), cx)];
    };
    let told = fields.data.as_ref();
    let mut sections = Vec::new();

    if let Some(data) = told {
        let many = data.orgs.len() > 1;
        let manages_any = data.orgs.iter().any(|org| org.role.is_admin());
        // Never says nothing waits above an org whose requests do.
        let asked =
            (orgs.iter()).any(|org| !crate::org_requests::asked_in(bench, &org.id).is_empty());
        if !data.approvals.is_empty() || (manages_any && !asked) {
            let lit = lit("Waiting for you");
            let waiting = waiting_section(&data.approvals, many, &fields.busy, lit, this, cx);
            sections.push(waiting);
        }
        if !data.teammates.is_empty() || !data.orgs.is_empty() {
            sections.push(teammates_section(
                bench,
                &data.teammates,
                many,
                &fields.busy,
                lit("Teammates"),
                this,
                cx,
            ));
        }
    }
    for org in &orgs {
        let lit = lit("Organization projects");
        sections.push(org_section(bench, org, told, lit, this, cx));
    }
    sections.extend(only_you_section(bench, lit("Only you"), this, cx));
    if account.is_some() {
        let lit = lit("Orgs");
        sections.push(orgs_management_section(bench, orgs.len(), lit, this, cx));
    }
    sections
}
