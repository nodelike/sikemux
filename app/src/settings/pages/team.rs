//! Settings -> Team: 1-tap org repo onboarding, pending org rule approvals, local repo detection,
//! connected projects (with Pause, Disconnect, polyrepo child repos, and auto-connect prefixes),
//! and local-only projects.

use std::collections::HashSet;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled, Window,
};
use sikemux_calls::board::{
    BoardParams, ConnectOrgReposParams, DismissOrgOnboardingParams, DismissShareSuggestionParams,
    RequestOrgRepoApprovalParams, SetAutoConnectPrefixParams, SetSharePausedParams,
    SetTeammateAskTrustParams, ShareProjectParams,
};
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_corekit::accounts;
use sikemux_view::calls::AnswerCallParams;
use sikemux_view::device::OrgRole;
use sikemux_view::teammates::{
    ApprovalEntryKind, AutoConnectPrefix, OrgOnboardingOffer, PendingOrgApproval,
    ProjectAskSummary, ProjectOrgAccess, RepoAllowStatus, ShareSuggestion, SharedChildRepo,
    SuggestionReason, TeamOrg, TeamProject, TeamSharing, TeammateTrust, TeammateTrustState,
};

use crate::core::Target;
use crate::icons::Icon;
use crate::settings::index::Page::Team;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_3, SPACE_4, TEXT_2XS_H, TEXT_SM};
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
        "Teammates",
        "team teammates trust allow revoke decline access asks",
    ),
    section(
        Team,
        "Connected projects",
        "team connect share project pause resume disconnect repositories polyrepo detected suggested auto-connect allowlist",
    ),
    section(
        Team,
        "Only you",
        "team unconnected unshared private local projects connect",
    ),
    section(
        Team,
        "Orgs",
        "orgs org team teams groups plan billing members console sso audit new org allowed repositories",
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
    pub(super) auto_connect_opt_in: HashSet<String>,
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
                            Some(repo) => {
                                t!("Connected {repo} to {org}", repo = repo, org = org_name)
                            }
                            None => t!("{name} is connected to {org}", name = name, org = org_name),
                        };
                        bench.notify(toast::success(message), cx);
                        read(bench, cx);
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!("Could not update connection: {error}", error = error)),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    });
}

fn request_repo_approval(
    this: &Entity<Workbench>,
    project: String,
    display_name: String,
    org: String,
    org_name: String,
    repo: Option<String>,
    cx: &mut App,
) {
    let busy_key = match &repo {
        Some(slug) => format!("req:{org}:{project}:{slug}"),
        None => format!("req:{org}:{project}"),
    };
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let target = Target::here(&bench.asks);
        let asked =
            target.request_typed::<call::RequestOrgRepoApproval>(RequestOrgRepoApprovalParams {
                org,
                project: project.clone(),
                repo,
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
                            toast::success(t!(
                                "Requested approval for {name} in {org}",
                                name = display_name,
                                org = org_name
                            )),
                            cx,
                        );
                        if bench
                            .project()
                            .is_some_and(|open| open.path.to_string_lossy() == project)
                        {
                            let place = bench.place();
                            let target = Target::here(&bench.asks);
                            let asked = target
                                .request_typed::<call::ProjectSharing>(BoardParams { project });
                            cx.spawn(async move |bench, cx| {
                                if let Ok(sharing) = asked.await {
                                    let _ = bench.update(cx, |bench, cx| {
                                        if bench.place() == place {
                                            bench.feeds.at_mut(&place).sharing = Some(sharing);
                                            bench.parts.redraw_stage(cx);
                                        }
                                    });
                                }
                            })
                            .detach();
                        }
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!("Could not request approval: {error}", error = error)),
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
                        bench.notify(toast::success(t!("Disconnected {name}", name = name)), cx);
                        read(bench, cx);
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!("Could not disconnect: {error}", error = error)),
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
                            t!("{org} paused for {name}", org = org_name, name = name)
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

fn toggle_auto_connect_opt_in(this: &Entity<Workbench>, org: String, cx: &mut App) {
    this.update(cx, |bench, cx| {
        super::change_form(
            bench,
            cx,
            |pages| pages.team.as_mut(),
            |fields, _| {
                if !fields.auto_connect_opt_in.remove(&org) {
                    fields.auto_connect_opt_in.insert(org);
                }
            },
        );
    });
}

fn connect_org_repos(
    this: &Entity<Workbench>,
    org: String,
    org_name: String,
    auto_connect_prefixes: Vec<AutoConnectPrefix>,
    cx: &mut App,
) {
    let busy_key = format!("onboard:{org}");
    let enabled_auto = !auto_connect_prefixes.is_empty();
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let target = Target::here(&bench.asks);
        let asked = target.request_typed::<call::ConnectOrgRepos>(ConnectOrgReposParams {
            org: org.clone(),
            auto_connect_prefixes,
        });
        let busy_done = busy_key.clone();
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                set_busy(bench, &busy_done, false, cx);
                match outcome {
                    Ok(result) => {
                        super::change_pages(bench, cx, |pages, _| {
                            let fields = pages.team.get_or_insert_default();
                            fields.data = Some(result.sharing);
                            fields.stale = false;
                            fields.auto_connect_opt_in.remove(&org);
                        });
                        let message = match (result.connected, result.skipped_conflicts) {
                            (0, 0) => t!("No new repositories to connect to {org}", org = org_name),
                            (1, 0) => t!("Connected 1 repository to {org}", org = org_name),
                            (n, 0) => {
                                if enabled_auto {
                                    t!(
                                        "Connected {count} repositories to {org} and enabled auto-connect",
                                        count = n,
                                        org = org_name
                                    )
                                } else {
                                    t!(
                                        "Connected {count} repositories to {org}",
                                        count = n,
                                        org = org_name
                                    )
                                }
                            }
                            (n, skipped) => t!(
                                "Connected {count} repositories to {org} ({skipped} skipped, already connected elsewhere)",
                                count = n,
                                org = org_name,
                                skipped = skipped
                            ),
                        };
                        bench.notify(toast::success(message), cx);
                        if let Some(project) = bench.project() {
                            let folder = project.path.to_string_lossy().into_owned();
                            let place = bench.place();
                            let target = Target::here(&bench.asks);
                            let asked = target.request_typed::<call::ProjectSharing>(BoardParams {
                                project: folder,
                            });
                            cx.spawn(async move |bench, cx| {
                                if let Ok(sharing) = asked.await {
                                    let _ = bench.update(cx, |bench, cx| {
                                        if bench.place() == place {
                                            bench.feeds.at_mut(&place).sharing = Some(sharing);
                                            bench.parts.redraw_stage(cx);
                                        }
                                    });
                                }
                            })
                            .detach();
                        }
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!("Could not connect repositories: {error}", error = error)),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    });
}

fn dismiss_org_onboarding(this: &Entity<Workbench>, org: String, org_name: String, cx: &mut App) {
    let busy_key = format!("onboard:{org}");
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let target = Target::here(&bench.asks);
        let asked =
            target.request_typed::<call::DismissOrgOnboarding>(DismissOrgOnboardingParams {
                org: org.clone(),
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
                            fields.auto_connect_opt_in.remove(&org);
                        });
                        bench.notify(
                            toast::success(t!("Skipped {org} suggestions for now", org = org_name)),
                            cx,
                        );
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!(
                                "Could not dismiss suggestions: {error}",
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

fn disable_auto_connect_prefix(this: &Entity<Workbench>, prefix: AutoConnectPrefix, cx: &mut App) {
    let slug = format!("{}/{}", prefix.git_host, prefix.git_owner);
    let busy_key = format!("autoconnect:{}:{slug}", prefix.org);
    this.update(cx, |bench, cx| {
        set_busy(bench, &busy_key, true, cx);
        let target = Target::here(&bench.asks);
        let asked =
            target.request_typed::<call::SetAutoConnectPrefix>(SetAutoConnectPrefixParams {
                org: prefix.org,
                git_host: prefix.git_host,
                git_owner: prefix.git_owner,
                enabled: false,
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
                            toast::success(t!("Auto-connect turned off for {slug}", slug = slug)),
                            cx,
                        );
                    }
                    Err(error) => {
                        bench.notify(
                            toast::error(t!(
                                "Could not update auto-connect: {error}",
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
            crate::task_list::show_section(bench, &agent_id, None, cx);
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
        return t!("Not a git repository. Open a git repo or a folder of git repos to connect.")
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

fn onboarding_card(
    offer: &OrgOnboardingOffer,
    auto_connect_checked: bool,
    busy: &HashSet<String>,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let is_busy = busy.contains(&format!("onboard:{}", offer.org));
    let headline = match offer.repo_count {
        1 => t!("{org} matches 1 repo on this host", org = offer.org_name),
        n => t!(
            "{org} matches {count} repos on this host",
            org = offer.org_name,
            count = n
        ),
    };

    let preview_line = if offer.repo_names.is_empty() {
        None
    } else {
        let shown = offer.repo_names.join(", ");
        let extra = (offer.repo_count as usize).saturating_sub(offer.repo_names.len());
        let text = if extra > 0 {
            t!("{names} and {extra} more", names = shown, extra = extra)
        } else {
            shown
        };
        Some(text)
    };

    let conflict_line = (offer.conflict_count > 0).then(|| match offer.conflict_count {
        1 => t!("1 matching repo is already connected to another org and will be skipped.")
            .to_owned(),
        n => t!(
            "{count} matching repos are already connected to another org and will be skipped.",
            count = n
        ),
    });

    let toggle_this = this.clone();
    let toggle_org = offer.org.clone();
    let auto_label = if offer.prefixes.len() == 1 {
        t!("Auto-connect future repos under this Git org")
    } else {
        t!("Auto-connect future repos under these Git orgs")
    };

    let dismiss_this = this.clone();
    let dismiss_org = offer.org.clone();
    let dismiss_org_name = offer.org_name.clone();

    let connect_this = this.clone();
    let connect_org = offer.org.clone();
    let connect_org_name = offer.org_name.clone();
    let connect_prefixes = if auto_connect_checked {
        offer.prefixes.clone()
    } else {
        Vec::new()
    };

    div()
        .w_full()
        .rounded(theme::radius_3())
        .border(theme::border())
        .border_color(t.accent.opacity(0.35))
        .bg(t.accent.opacity(0.06))
        .p(SPACE_4)
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(SPACE_3)
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(SPACE_3)
                        .min_w_0()
                        .child(
                            ui::mark_box(28., ui::icon(Icon::Users, 15.))
                                .bg(t.accent.opacity(0.14))
                                .text_color(t.accent),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(theme::ui_text(TEXT_SM))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.text_primary)
                                        .child(headline),
                                )
                                .children(preview_line.map(|line| {
                                    div()
                                        .text_size(theme::ui_text(TEXT_2XS_H))
                                        .text_color(t.text_secondary)
                                        .child(line)
                                }))
                                .children(conflict_line.map(|line| {
                                    div()
                                        .text_size(theme::ui_text(TEXT_2XS_H))
                                        .text_color(t.text_tertiary)
                                        .child(line)
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .flex_none()
                        .child(
                            ui::Button::new(
                                SharedString::from(format!("team-onboard-dismiss-{}", offer.org)),
                                t!("Not now"),
                                ui::Variant::Ghost,
                            )
                            .disabled(is_busy)
                            .on_click(move |_, _, cx| {
                                dismiss_org_onboarding(
                                    &dismiss_this,
                                    dismiss_org.clone(),
                                    dismiss_org_name.clone(),
                                    cx,
                                );
                            }),
                        )
                        .child(
                            ui::Button::new(
                                SharedString::from(format!("team-onboard-connect-{}", offer.org)),
                                t!("Connect all"),
                                ui::Variant::Primary,
                            )
                            .disabled(is_busy)
                            .on_click(move |_, _, cx| {
                                connect_org_repos(
                                    &connect_this,
                                    connect_org.clone(),
                                    connect_org_name.clone(),
                                    connect_prefixes.clone(),
                                    cx,
                                );
                            }),
                        ),
                ),
        )
        .when(!offer.prefixes.is_empty(), |card| {
            card.child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(SPACE_2)
                    .pl(px(40.))
                    .children(offer.prefixes.iter().map(|prefix| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(theme::radius_2())
                            .border(theme::border())
                            .border_color(t.line_soft)
                            .bg(t.surface_raised)
                            .text_size(theme::ui_text(TEXT_2XS_H))
                            .text_color(t.text_secondary)
                            .child(ui::icon(git_host_icon(&prefix.git_host), 12.))
                            .child(format!("{}/{}", prefix.git_host, prefix.git_owner))
                    })),
            )
            .child(
                div()
                    .pl(px(40.))
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        Checkbox::new(SharedString::from(format!(
                            "team-onboard-auto-{}",
                            offer.org
                        )))
                        .checked(auto_connect_checked)
                        .disabled(is_busy)
                        .on_click(move |_, _, cx| {
                            toggle_auto_connect_opt_in(&toggle_this, toggle_org.clone(), cx);
                        }),
                    )
                    .child(
                        div()
                            .text_size(theme::ui_text(TEXT_2XS_H))
                            .text_color(t.text_secondary)
                            .child(auto_label),
                    ),
            )
        })
        .into_any_element()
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
                    (t!("Connected to {org}", org = conflict), false)
                } else if child.checked {
                    if !child.shared_by.is_empty() {
                        (
                            t!("You and {who}", who = join_names(&child.shared_by)),
                            false,
                        )
                    } else {
                        (t!("Connected").to_owned(), false)
                    }
                } else if child.allow_status == RepoAllowStatus::ApprovalRequired {
                    (t!("Not on {org}'s allowed list", org = org.name), false)
                } else if child.allow_status == RepoAllowStatus::ApprovalPending {
                    (t!("Pending approval").to_owned(), false)
                } else if child.allow_status == RepoAllowStatus::NoRemote {
                    (t!("Add a git remote to request approval").to_owned(), false)
                } else if let Some(found) = suggestion {
                    match &found.reason {
                        SuggestionReason::AdminApproved { .. } => {
                            (t!("Allowed by {org}", org = org.name), true)
                        }
                        SuggestionReason::TeammateShared { teammates } => (
                            t!(
                                "{who} connected it to {org}",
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
                    (t!("Not connected").to_owned(), false)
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
            let allow_blocked = !checked && child.allow_status != RepoAllowStatus::Allowed;
            let disabled =
                project_busy || child.conflict_org.is_some() || !org.active || allow_blocked;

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
                                    "Keep one repository connected, or disconnect the folder"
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

            let approval_action = (!checked && child.conflict_org.is_none() && org.active)
                .then(|| match child.allow_status {
                    RepoAllowStatus::ApprovalRequired => {
                        let req_this = this.clone();
                        let req_proj = project.project.clone();
                        let req_child_name = child.name.clone();
                        let req_org = org.org.clone();
                        let req_org_name = org.name.clone();
                        let req_slug = child.repo_slug.clone();
                        let req_busy = match &req_slug {
                            Some(slug) => busy
                                .contains(&format!("req:{}:{}:{slug}", org.org, project.project)),
                            None => busy.contains(&format!("req:{}:{}", org.org, project.project)),
                        };
                        Some(
                            div()
                                .ml_auto()
                                .child(
                                    ui::Button::new(
                                        SharedString::from(format!(
                                            "team-child-request-{}-{}-{}",
                                            org.org, project.project, child.rel_path
                                        )),
                                        t!("Request approval"),
                                        ui::Variant::Outline,
                                    )
                                    .icon(Icon::Lock)
                                    .disabled(req_busy || project_busy)
                                    .on_click(
                                        move |_, _, cx| {
                                            request_repo_approval(
                                                &req_this,
                                                req_proj.clone(),
                                                req_child_name.clone(),
                                                req_org.clone(),
                                                req_org_name.clone(),
                                                req_slug.clone(),
                                                cx,
                                            );
                                        },
                                    ),
                                )
                                .into_any_element(),
                        )
                    }
                    RepoAllowStatus::ApprovalPending => Some(
                        div()
                            .ml_auto()
                            .flex()
                            .items_center()
                            .gap(SPACE_1H)
                            .text_size(theme::ui_text(TEXT_2XS_H))
                            .text_color(t.warn)
                            .child(ui::dot(ui::Tone::Pending, cx))
                            .child(t!("Pending approval"))
                            .into_any_element(),
                    ),
                    _ => None,
                })
                .flatten();

            let inline_actions = if approval_action.is_some() {
                None
            } else {
                suggestion.map(|found| {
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
                    let is_strong = matches!(
                        found.reason,
                        SuggestionReason::TeammateShared { .. }
                            | SuggestionReason::AdminApproved { .. }
                    );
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
                                t!("Connect"),
                                if is_strong {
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
                                        joined_label: Some(join_child_name.clone()),
                                    },
                                    cx,
                                );
                            }),
                        )
                })
            };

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
                .children(approval_action)
                .children(inline_actions)
        }))
        .into_any_element()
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
                rows::row_parts(
                    Some(mark),
                    tm.person.name.clone(),
                    Some(about),
                    controls,
                    cx,
                )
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
    paused: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let text = if paused {
        t!("Paused: teammates get nothing from this project").to_owned()
    } else {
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
                t!("View in Tasks"),
                ui::Variant::Ghost,
            )
            .on_click(move |_, _, cx| {
                open_project_tasks(&view_this, folder.clone(), cx);
            }),
        )
        .into_any_element()
}

fn shared_project_row(
    bench: &Workbench,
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
            .child(t!("Connected"))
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
    let disconnect_button = ui::Button::new(
        SharedString::from(format!("team-disconnect-{}-{}", org.org, project.project)),
        t!("Disconnect"),
        ui::Variant::Ghost,
    )
    .disabled(share_busy || pause_busy)
    .on_click(move |_, _, cx| {
        unshare_project(
            &unshare_this,
            unshare_proj.clone(),
            unshare_name.clone(),
            cx,
        );
    });

    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(state_pill)
        .children(pause_button)
        .child(disconnect_button);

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

    let asks_line = project
        .asks
        .as_ref()
        .filter(|summary| summary.today_count > 0)
        .map(|summary| project_asks_line(bench, project, summary, paused, this, cx));
    let has_children = project.is_polyrepo && !project.children.is_empty();

    if has_children || asks_line.is_some() {
        div()
            .flex()
            .flex_col()
            .child(main_row)
            .children(asks_line)
            .when(has_children, |col| {
                col.child(child_rows(project, org, suggestions, busy, this, cx))
            })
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
    let is_strong = matches!(
        suggestion.reason,
        SuggestionReason::TeammateShared { .. } | SuggestionReason::AdminApproved { .. }
    );
    let share_busy = busy.contains(&format!("share:{}", suggestion.project));
    let dismiss_busy = busy.contains(&format!(
        "dismiss:{}:{}",
        suggestion.org, suggestion.project_key
    ));

    let (mark, about): (AnyElement, String) = match &suggestion.reason {
        SuggestionReason::AdminApproved {
            git_host,
            git_owner,
            git_repo,
        } => {
            let slug = match git_repo {
                Some(repo) => format!("{git_host}/{git_owner}/{repo}"),
                None => format!("{git_host}/{git_owner}"),
            };
            (
                ui::mark_box(24., ui::icon(git_host_icon(git_host), 15.))
                    .text_color(t.accent)
                    .into_any_element(),
                t!(
                    "Allowed by {org} ({slug})",
                    org = suggestion.org_name,
                    slug = slug
                ),
            )
        }
        SuggestionReason::TeammateShared { teammates } => {
            let first = teammates.first().map(String::as_str).unwrap_or("T");
            (
                initial_mark(first, true, cx),
                t!(
                    "Connected by {who} in {org}",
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
                "Same Git org ({owner}) as {repo}. Nobody connected it yet.",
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
    let joined_label = Some(suggestion.name.clone());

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
                t!("Connect"),
                if is_strong {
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
    auto_connect: &'a [&'a AutoConnectPrefix],
    busy: &'a HashSet<String>,
}

fn auto_connect_row(
    prefix: &AutoConnectPrefix,
    busy: &HashSet<String>,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let slug = format!("{}/{}", prefix.git_host, prefix.git_owner);
    let is_busy = busy.contains(&format!("autoconnect:{}:{slug}", prefix.org));
    let mark = ui::mark_box(24., ui::icon(git_host_icon(&prefix.git_host), 15.))
        .text_color(t.accent)
        .into_any_element();
    let disable_this = this.clone();
    let disable_prefix = prefix.clone();
    let control = ui::Button::new(
        SharedString::from(format!("team-autoconnect-off-{}-{slug}", prefix.org)),
        t!("Turn off"),
        ui::Variant::Ghost,
    )
    .disabled(is_busy)
    .on_click(move |_, _, cx| {
        disable_auto_connect_prefix(&disable_this, disable_prefix.clone(), cx);
    });
    rows::row_with(
        Some(mark),
        slug,
        Some(t!("Auto-connects new local repos under this Git org").into()),
        control,
        cx,
    )
    .into_any_element()
}

fn org_section(
    bench: &Workbench,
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
        auto_connect,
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

    let can_manage = matches!(org.role, OrgRole::Owner | OrgRole::Admin);
    let header_actions = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(can_manage, |row| {
            row.child(open_web(
                format!("team-org-repos-{}", org.org),
                t!("Allowed repos"),
                format!("/orgs/{}/repos", org.org),
                ui::Variant::Outline,
                this,
            ))
        })
        .child(open_web(
            format!("team-org-console-{}", org.org),
            t!("Console"),
            "/team",
            ui::Variant::Outline,
            this,
        ))
        .into_any_element();

    let body: AnyElement =
        if shared_projects.is_empty() && top_suggestions.is_empty() && auto_connect.is_empty() {
            rows::note(
                t!(
                    "No projects on this host are connected to {org} yet.",
                    org = org.name
                ),
                cx,
            )
        } else {
            div()
                .flex()
                .flex_col()
                .children(shared_projects.iter().map(|project| {
                    shared_project_row(bench, project, org, child_suggestions, busy, this, cx)
                }))
                .children(
                    top_suggestions
                        .iter()
                        .map(|suggestion| suggestion_row(suggestion, busy, this, cx)),
                )
                .children(
                    auto_connect
                        .iter()
                        .map(|prefix| auto_connect_row(prefix, busy, this, cx)),
                )
                .into_any_element()
        };

    rows::section_with(
        org.name.clone(),
        Some(meta),
        Some(header_actions),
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

            let access_for = |org_id: &str| -> Option<&ProjectOrgAccess> {
                project.org_access.iter().find(|entry| entry.org == org_id)
            };

            let mut subtitle = repo_kind_label(project);
            let control: AnyElement = match (project.shareable, active_orgs) {
                (false, _) | (true, []) => ui::Button::new(
                    SharedString::from(format!("team-only-share-{}", project.project)),
                    t!("Connect"),
                    ui::Variant::Outline,
                )
                .icon(Icon::Share)
                .disabled(true)
                .into_any_element(),
                (true, [org]) => {
                    let status = access_for(&org.org)
                        .map(|entry| entry.status)
                        .unwrap_or(RepoAllowStatus::Allowed);
                    match status {
                        RepoAllowStatus::Allowed => {
                            let share_this = this.clone();
                            let proj = project.project.clone();
                            let name = project.name.clone();
                            let org_id = org.org.clone();
                            let org_name = org.name.clone();
                            ui::Button::new(
                                SharedString::from(format!("team-only-share-{}", project.project)),
                                t!("Connect"),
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
                        RepoAllowStatus::ApprovalRequired => {
                            subtitle = t!("Not on {org}'s allowed list", org = org.name);
                            let req_this = this.clone();
                            let proj = project.project.clone();
                            let name = project.name.clone();
                            let org_id = org.org.clone();
                            let org_name = org.name.clone();
                            let req_busy =
                                busy.contains(&format!("req:{}:{}", org.org, project.project));
                            ui::Button::new(
                                SharedString::from(format!(
                                    "team-only-request-{}",
                                    project.project
                                )),
                                t!("Request approval"),
                                ui::Variant::Outline,
                            )
                            .icon(Icon::Lock)
                            .disabled(req_busy || share_busy)
                            .on_click(move |_, _, cx| {
                                request_repo_approval(
                                    &req_this,
                                    proj.clone(),
                                    name.clone(),
                                    org_id.clone(),
                                    org_name.clone(),
                                    None,
                                    cx,
                                );
                            })
                            .into_any_element()
                        }
                        RepoAllowStatus::ApprovalPending => {
                            subtitle = t!("Waiting for an admin in {org}", org = org.name);
                            div()
                                .flex()
                                .items_center()
                                .gap(SPACE_1H)
                                .text_size(theme::ui_text(TEXT_2XS_H))
                                .text_color(t.warn)
                                .child(ui::dot(ui::Tone::Pending, cx))
                                .child(t!("Pending approval"))
                                .into_any_element()
                        }
                        RepoAllowStatus::NoRemote => {
                            subtitle = t!(
                                "Add a git remote to request approval for {org}",
                                org = org.name
                            );
                            ui::Button::new(
                                SharedString::from(format!("team-only-share-{}", project.project)),
                                t!("Connect"),
                                ui::Variant::Outline,
                            )
                            .icon(Icon::Share)
                            .disabled(true)
                            .into_any_element()
                        }
                    }
                }
                (true, many) => {
                    let org_choices: Vec<(String, String, u32, RepoAllowStatus)> = many
                        .iter()
                        .map(|org| {
                            let status = access_for(&org.org)
                                .map(|entry| entry.status)
                                .unwrap_or(RepoAllowStatus::Allowed);
                            (org.org.clone(), org.name.clone(), org.people, status)
                        })
                        .collect();
                    let any_allowed = org_choices
                        .iter()
                        .any(|(_, _, _, status)| *status == RepoAllowStatus::Allowed);
                    let all_pending = org_choices
                        .iter()
                        .all(|(_, _, _, status)| *status == RepoAllowStatus::ApprovalPending);
                    if all_pending {
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_1H)
                            .text_size(theme::ui_text(TEXT_2XS_H))
                            .text_color(t.warn)
                            .child(ui::dot(ui::Tone::Pending, cx))
                            .child(t!("Pending approval"))
                            .into_any_element()
                    } else {
                        let share_this = this.clone();
                        let proj = project.project.clone();
                        let name = project.name.clone();
                        let trigger = ui::Button::new(
                            SharedString::from(format!("team-only-share-menu-{}", project.project)),
                            if any_allowed {
                                t!("Connect")
                            } else {
                                t!("Request approval")
                            },
                            ui::Variant::Outline,
                        )
                        .icon(if any_allowed { Icon::Share } else { Icon::Lock })
                        .trail(ui::icon(Icon::ChevronDown, 12.))
                        .disabled(share_busy);
                        ui::menu_button(
                            SharedString::from(format!("team-only-menu-{}", project.project)),
                            Anchor::BottomRight,
                            trigger,
                            move |mut popup, _, cx| {
                                popup = popup.label(t!("Connect to")).item(
                                    MenuRow::new(t!("Only you"))
                                        .item(cx)
                                        .checked(true)
                                        .disabled(true),
                                );
                                for (org_id, org_name, people, status) in &org_choices {
                                    let share_this = share_this.clone();
                                    let proj = proj.clone();
                                    let name = name.clone();
                                    let org_id = org_id.clone();
                                    let org_name = org_name.clone();
                                    match status {
                                        RepoAllowStatus::Allowed => {
                                            let mut row = MenuRow::new(org_name.clone());
                                            let count = people_label(*people);
                                            if !count.is_empty() {
                                                row = row.hint(count);
                                            }
                                            popup = popup.item(row.item(cx).on_click(
                                                move |_, _, cx| {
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
                                                },
                                            ));
                                        }
                                        RepoAllowStatus::ApprovalRequired => {
                                            let row = MenuRow::new(org_name.clone())
                                                .hint(t!("Request approval"))
                                                .icon(Icon::Lock);
                                            popup = popup.item(row.item(cx).on_click(
                                                move |_, _, cx| {
                                                    request_repo_approval(
                                                        &share_this,
                                                        proj.clone(),
                                                        name.clone(),
                                                        org_id.clone(),
                                                        org_name.clone(),
                                                        None,
                                                        cx,
                                                    );
                                                },
                                            ));
                                        }
                                        RepoAllowStatus::ApprovalPending => {
                                            let row = MenuRow::new(org_name.clone())
                                                .hint(t!("Pending approval"));
                                            popup = popup.item(row.item(cx).disabled(true));
                                        }
                                        RepoAllowStatus::NoRemote => {
                                            let row = MenuRow::new(org_name.clone())
                                                .hint(t!("Needs a git remote"));
                                            popup = popup.item(row.item(cx).disabled(true));
                                        }
                                    }
                                }
                                popup
                            },
                        )
                        .into_any_element()
                    }
                }
            };

            rows::row_with(
                Some(mark),
                project.name.clone(),
                Some(subtitle.into()),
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
            t!("Sign in on Account to join an org and connect projects."),
            cx,
        )];
    }

    let Some(fields) = pages.team.as_ref() else {
        return vec![rows::note(t!("Loading team connections…"), cx)];
    };
    let Some(data) = fields.data.as_ref() else {
        return vec![rows::note(t!("Loading team connections…"), cx)];
    };

    let mut sections = Vec::new();
    for offer in &data.onboarding {
        sections.push(onboarding_card(
            offer,
            fields.auto_connect_opt_in.contains(&offer.org),
            &fields.busy,
            this,
            cx,
        ));
    }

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

    if !data.teammates.is_empty() || !data.orgs.is_empty() {
        sections.push(teammates_section(
            bench,
            &data.teammates,
            data.orgs.len() > 1,
            &fields.busy,
            lit("Teammates"),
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
        let org_auto_connect: Vec<&AutoConnectPrefix> = data
            .auto_connect_prefixes
            .iter()
            .filter(|prefix| prefix.org == org.org)
            .collect();
        sections.push(org_section(
            bench,
            OrgSectionData {
                org,
                shared_projects: &shared_here,
                top_suggestions: &org_top_suggestions,
                child_suggestions: &child_suggestions,
                auto_connect: &org_auto_connect,
                busy: &fields.busy,
            },
            lit("Connected projects"),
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
