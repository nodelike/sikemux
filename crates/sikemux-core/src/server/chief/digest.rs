use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::{CallState, PersonCall};
use sikemux_view::turn::TurnPhase;
use sikemux_view::workspace::ProjectInfo;
use sikemux_wire::protocol::ChatContext;

use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
use crate::server::Core;

use super::{
    called, ensure_seat, is_chief, project_of_chief, quoted, scope_projects_of_chief,
    PendingDigest, DIGEST_CHARS, MOST_FEEDS, MOST_NOTES,
};

pub(crate) const WORKSPACE_DIR_CHARS: usize = 1_200;

pub(crate) async fn digest(
    core: &Arc<Core>,
    chief: &str,
    carries_carryover: bool,
) -> Vec<ChatContext> {
    if !is_chief(core, chief) {
        return Vec::new();
    }
    let (core, chief) = (core.clone(), chief.to_owned());
    super::super::connection::blocking(move || {
        if carries_carryover {
            checkpoint_digest_baseline(&core, &chief);
            return Ok(Vec::new());
        }
        let digest = digest_now(&core, &chief);
        Ok(can_start_untold(&core, &chief)
            .into_iter()
            .chain(standing_roles_untold(&core, &chief))
            .chain(hosts_untold(&core, &chief))
            .chain(workspace_directory_untold(&core, &chief))
            .chain(digest)
            .collect())
    })
    .await
    .unwrap_or_default()
}

/// Advances `@Chief`'s digest baseline across a Turn-1 `<sikemux-carryover>` handoff without
/// double-injecting pre-rotation state, recording rollback state in `in_flight_digest`.
fn checkpoint_digest_baseline(core: &Core, chief: &str) {
    let Some(project) = project_of_chief(core, chief) else {
        return;
    };
    ensure_seat(core, chief, &project.id);
    if core.chiefs().in_flight_digest.locked().contains_key(chief) {
        return;
    }
    let now = epoch_ms();
    let mut saved = core.chiefs().state.locked();
    let Some(seat) = saved.seats.get_mut(chief) else {
        return;
    };
    let prev_digested = std::mem::replace(&mut seat.digested, now);
    let feeds = std::mem::take(&mut seat.feeds);
    let wrote = std::mem::take(&mut seat.wrote);
    let notes = std::mem::take(&mut seat.notes);
    core.chiefs().in_flight_digest.locked().insert(
        chief.to_owned(),
        PendingDigest {
            prev_digested,
            feeds,
            wrote,
            notes,
        },
    );
}

/// Strips volatile quota tags so `can-start` dedup only triggers on actual catalog changes.
pub(super) fn can_start_key(text: &str) -> String {
    text.lines()
        .map(|line| {
            let clean = line.replace(" (stale)", "");
            if let Some((before, after)) = clean.split_once("; left: ") {
                if let Some((_, rest)) = after.split_once("):") {
                    return format!("{before}):{rest}");
                }
            }
            clean
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn can_start_untold(core: &Core, chief: &str) -> Vec<ChatContext> {
    let project = project_of_chief(core, chief).map(|project| project.path);
    let catalog =
        super::super::can_start::for_chief(core, project.as_deref().unwrap_or(Path::new("")));
    let static_text: String = catalog
        .static_contexts
        .iter()
        .map(|context| context.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let static_key = can_start_key(&static_text);
    let forgot = (core.chats().get(chief)).map_or(0, |chat| chat.meter.forgot_at());
    let now = epoch_ms();
    let outcome = core.chiefs().seat(chief, |seat| {
        let catalog_told = (seat.can_start.as_ref())
            .is_some_and(|(was, at)| can_start_key(was) == static_key && *at > forgot);
        if !catalog_told {
            seat.can_start = Some((static_key.clone(), now));
        }
        let fresh_quota = seat.quota_told.as_ref().is_none_or(|(_, at)| *at <= forgot);
        let mut told_map = match &seat.quota_told {
            Some((map, at)) if *at > forgot => map.clone(),
            _ => std::collections::BTreeMap::new(),
        };
        let mut changed = Vec::new();
        for (idx, room) in catalog.rooms.iter().enumerate() {
            let prev = told_map.get(&room.cli).map(Vec::as_slice);
            if super::super::can_start::quota_changed(prev, &room.accounts) {
                changed.push(idx);
                told_map.insert(room.cli.clone(), room.accounts.clone());
            }
        }
        told_map.retain(|cli, _| catalog.rooms.iter().any(|room| room.cli == *cli));
        if !changed.is_empty() || fresh_quota {
            seat.quota_told = Some((told_map, now));
        }
        (catalog_told, changed)
    });
    let (catalog_told, changed) = match outcome {
        Some(outcome) => outcome,
        None => (false, (0..catalog.rooms.len()).collect()),
    };
    let mut contexts = if catalog_told {
        Vec::new()
    } else {
        catalog.static_contexts
    };
    let changed_rooms: Vec<&super::super::can_start::AgentRoom> = changed
        .into_iter()
        .filter_map(|idx| catalog.rooms.get(idx))
        .collect();
    contexts.extend(super::super::can_start::room_context(&changed_rooms));
    contexts
}

fn standing_roles_untold(core: &Core, chief: &str) -> Option<ChatContext> {
    const STANDING_ROLES_CHARS: usize = 600;
    let project = core.names().get(chief)?.project;
    let open = core.open_agents();
    let roles: Vec<String> = (core.names().roles_in(&project).into_iter())
        .filter(|(agent, _, _)| open.contains(agent))
        .map(|(_, name, role)| format!("@{name}: {role}"))
        .collect();
    if roles.is_empty() {
        core.chiefs().seat(chief, |seat| {
            seat.standing_roles = None;
        });
        return None;
    }
    let text = crate::text::clipped(&roles.join("; "), STANDING_ROLES_CHARS);
    let forgot = (core.chats().get(chief)).map_or(0, |chat| chat.meter.forgot_at());
    let now = epoch_ms();
    let told = core.chiefs().seat(chief, |seat| {
        let told =
            (seat.standing_roles.as_ref()).is_some_and(|(was, at)| *was == text && *at > forgot);
        if !told {
            seat.standing_roles = Some((text.clone(), now));
        }
        told
    });
    (told != Some(true)).then(|| {
        crate::sessions::for_agent::sikemux_context("standing-roles", "Standing roles", &text)
    })
}

/// Strips volatile pressure hints so `hosts` dedup only fires on topology or CLI changes.
pub(super) fn hosts_key(text: &str) -> String {
    text.split("; ")
        .map(|entry| {
            if let Some((before, rest)) = entry.split_once(", pressure:") {
                if let Some((_, after)) = rest.split_once(", update-peer:") {
                    format!("{before}, update-peer:{after}")
                } else if let Some((_, after)) = rest.rsplit_once(')') {
                    format!("{before}){after}")
                } else {
                    before.to_owned()
                }
            } else {
                entry.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn hosts_untold(core: &Core, chief: &str) -> Option<ChatContext> {
    use super::super::hosts::machine::{status_here, HostStatus, PROTOCOL_GEN};
    const GIB: u64 = 1 << 30;
    const HOSTS_CHARS: usize = 900;

    let links = core.servers().all_links();
    if links.is_empty() {
        core.chiefs().seat(chief, |seat| {
            seat.hosts_told = None;
        });
        return None;
    }
    let has_git = project_of_chief(core, chief)
        .is_none_or(|project| crate::server::launching::project_has_git(core, &project.path));
    let band_line = |name: &str, status: &HostStatus| -> String {
        let total_gb = (status.memory_total + GIB / 2) / GIB;
        let mut parts = vec![
            format!("{}/{}", status.os, status.arch),
            format!("{}c", status.cores),
            format!("{total_gb}GB"),
        ];
        if !status.capabilities.is_empty() {
            parts.push(status.capabilities.join("/"));
        }
        if has_git {
            let key_tools: Vec<&str> = status
                .tools
                .iter()
                .filter(|tool| {
                    matches!(
                        tool.as_str(),
                        "cargo" | "node" | "docker" | "kache" | "sccache"
                    )
                })
                .map(String::as_str)
                .collect();
            if !key_tools.is_empty() {
                parts.push(format!("tools:{}", key_tools.join("/")));
            }
        }
        if !status.clis.is_empty() {
            let clis = status
                .clis
                .iter()
                .map(|entry| {
                    let band = if entry.auth_expired {
                        "auth-expired"
                    } else {
                        match entry.room_pct {
                            0 => "exhausted",
                            1..=20 => "low",
                            _ => "ok",
                        }
                    };
                    format!("{}:{band}", entry.cli)
                })
                .collect::<Vec<_>>()
                .join(",");
            parts.push(format!("clis:{clis}"));
        }
        if let Some(hint) = status.pressure_hint() {
            let qualified =
                if status.pressure.disk > super::super::hosts::machine::PressureLevel::None {
                    format!("{hint} [disk applies to builds/own checkouts, shared read-only ok]")
                } else {
                    hint
                };
            parts.push(format!("pressure:{qualified}"));
        }
        if status.protocol_gen != PROTOCOL_GEN {
            parts.push(format!("update-peer:gen{}", status.protocol_gen));
        }
        format!("{name} ({})", parts.join(", "))
    };
    let mut lines = vec![band_line("this", &status_here(core))];
    let mut sorted_links = links;
    sikemux_base::sort::by(&mut sorted_links, |a, b| a.name.cmp(&b.name));
    for link in sorted_links {
        if core.hosts().is_connected(&link.id) {
            if let Some(status) = core.hosts().machines.get(&link.id) {
                lines.push(band_line(&link.name, &status));
            } else if let Some(gen) = core.hosts().machines.incompatible_gen(&link.id) {
                lines.push(format!("{} (connected, update-peer:gen{gen})", link.name));
            } else {
                lines.push(format!("{} (connected, {})", link.name, link.platform));
            }
        } else {
            lines.push(format!("{} (away)", link.name));
        }
    }
    let text = crate::text::clipped(&lines.join("; "), HOSTS_CHARS);
    let key = hosts_key(&text);
    let forgot = (core.chats().get(chief)).map_or(0, |chat| chat.meter.forgot_at());
    let now = epoch_ms();
    let told = core.chiefs().seat(chief, |seat| {
        let told = (seat.hosts_told.as_ref())
            .is_some_and(|(was, at)| hosts_key(was) == key && *at > forgot);
        if !told {
            seat.hosts_told = Some((key.clone(), now));
        }
        told
    });
    (told != Some(true))
        .then(|| crate::sessions::for_agent::sikemux_context("hosts", "Linked hosts", &text))
}

/// Renders the sibling project directory for a chief's Space while enforcing org-space isolation.
pub(crate) fn format_workspace_directory(
    core: &Core,
    space: &sikemux_view::workspace::SpaceInfo,
    exclude_project: Option<&ProjectInfo>,
) -> Option<String> {
    let mut seen_paths: HashSet<std::path::PathBuf> = HashSet::new();
    let exclude_id = exclude_project.map(|project| {
        seen_paths.insert(project.path.clone());
        project.id.as_str()
    });
    let mut siblings: Vec<(bool, Option<String>, ProjectInfo)> = Vec::new();

    for member in core.workspaces().projects_in_space(&space.id) {
        if exclude_id == Some(member.id.as_str()) || !seen_paths.insert(member.path.clone()) {
            continue;
        }
        siblings.push((false, None, member));
    }

    if space.org_id.is_none() {
        for other_id in &space.overlap_spaces {
            if other_id == &space.id {
                continue;
            }
            let Some(other) = core.workspaces().space_info(other_id) else {
                continue;
            };
            if other.org_id.is_some() {
                continue;
            }
            for member in core.workspaces().projects_in_space(&other.id) {
                let member_path = member.path.to_string_lossy();
                if super::super::shares::boundary_org_id(core, &member_path).is_some() {
                    continue;
                }
                if exclude_id == Some(member.id.as_str()) || !seen_paths.insert(member.path.clone())
                {
                    continue;
                }
                siblings.push((true, Some(other.name.clone()), member));
            }
        }
    }

    if siblings.is_empty() {
        return None;
    }

    sikemux_base::sort::by(&mut siblings, |(a_ov, _, a), (b_ov, _, b)| {
        a_ov.cmp(b_ov)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.path.cmp(&b.path))
    });

    let space_name = crate::text::one_line(&space.name);
    let header = format!(
        "Workspace \"{space_name}\" sibling projects (consult read-only with {} before proposing overlapping domains, brands, APIs, or shared assets):",
        sikemux_base::cli::tool_hints::worker_read_aside("chief:<project>"),
    );
    let mut out = header;
    let total = siblings.len();
    let mut included = 0usize;
    for (idx, (_, overlap_name, sibling)) in siblings.iter().enumerate() {
        let card = super::super::project_cards::card_for(core, sibling);
        let line = super::super::project_cards::format_directory_line(
            &card,
            false,
            overlap_name.as_deref(),
        );
        let remaining = total.saturating_sub(idx + 1);
        let suffix_reserve = if remaining > 0 {
            format!(
                "\n+{remaining} more via {}",
                sikemux_base::cli::tool_hints::WORKER_LIST_ALL
            )
            .chars()
            .count()
        } else {
            0
        };
        let candidate_chars = out.chars().count() + 1 + line.chars().count() + suffix_reserve;
        if candidate_chars > WORKSPACE_DIR_CHARS {
            break;
        }
        out.push('\n');
        out.push_str(&line);
        included += 1;
    }
    let omitted = total.saturating_sub(included);
    if omitted > 0 {
        let more = format!(
            "\n+{omitted} more via {}",
            sikemux_base::cli::tool_hints::WORKER_LIST_ALL
        );
        if out.chars().count() + more.chars().count() <= WORKSPACE_DIR_CHARS {
            out.push_str(&more);
        }
    }
    let text = if out.chars().count() > WORKSPACE_DIR_CHARS {
        crate::text::clipped(&out, WORKSPACE_DIR_CHARS)
    } else {
        out
    };
    Some(text)
}

pub(crate) fn workspace_directory_untold(core: &Core, chief: &str) -> Option<ChatContext> {
    let project = project_of_chief(core, chief)?;
    let Some(space) = core.workspaces().space_of_path(&project.path) else {
        core.chiefs().seat(chief, |seat| {
            seat.workspace_dir = None;
        });
        return None;
    };
    let Some(text) = format_workspace_directory(core, &space, Some(&project)) else {
        core.chiefs().seat(chief, |seat| {
            seat.workspace_dir = None;
        });
        return None;
    };

    ensure_seat(core, chief, &project.id);
    let forgot = (core.chats().get(chief)).map_or(0, |chat| chat.meter.forgot_at());
    let now = epoch_ms();
    let told = core.chiefs().seat(chief, |seat| {
        let told =
            (seat.workspace_dir.as_ref()).is_some_and(|(was, at)| *was == text && *at > forgot);
        if !told {
            seat.workspace_dir = Some((text.clone(), now));
        }
        told
    });
    (told != Some(true)).then(|| {
        crate::sessions::for_agent::sikemux_context(
            "workspace-directory",
            "Workspace directory",
            &text,
        )
    })
}

pub(crate) fn digest_delivered(core: &Core, chief: &str, ok: bool) {
    let Some(pending) = core.chiefs().in_flight_digest.locked().remove(chief) else {
        return;
    };
    if ok {
        let saved = core.chiefs().state.locked();
        core.chiefs().kept.save_soon(&*saved);
        return;
    }
    core.chiefs().seat(chief, |seat| {
        if pending.prev_digested < seat.digested {
            seat.digested = pending.prev_digested;
        }
        let mut feeds = pending.feeds;
        feeds.append(&mut seat.feeds);
        if feeds.len() > MOST_FEEDS {
            let over = feeds.len() - MOST_FEEDS;
            feeds.drain(..over);
        }
        seat.feeds = feeds;
        let mut wrote = pending.wrote;
        for agent in seat.wrote.drain(..) {
            if !wrote.contains(&agent) {
                wrote.push(agent);
            }
        }
        seat.wrote = wrote;
        let mut notes = pending.notes;
        notes.append(&mut seat.notes);
        if notes.len() > MOST_NOTES {
            let over = notes.len() - MOST_NOTES;
            notes.drain(..over);
        }
        seat.notes = notes;
    });
}

fn digest_now(core: &Core, chief: &str) -> Option<ChatContext> {
    let project = project_of_chief(core, chief)?;
    ensure_seat(core, chief, &project.id);
    if core.chiefs().in_flight_digest.locked().contains_key(chief) {
        return None;
    }
    let now = epoch_ms();
    let (since, feeds, wrote, notes) = {
        let mut saved = core.chiefs().state.locked();
        let seat = saved.seats.get_mut(chief)?;
        let since = std::mem::replace(&mut seat.digested, now);
        let feeds = std::mem::take(&mut seat.feeds);
        let wrote = std::mem::take(&mut seat.wrote);
        let notes = std::mem::take(&mut seat.notes);
        core.chiefs().in_flight_digest.locked().insert(
            chief.to_owned(),
            PendingDigest {
                prev_digested: since,
                feeds: feeds.clone(),
                wrote: wrote.clone(),
                notes: notes.clone(),
            },
        );
        (since, feeds, wrote, notes)
    };
    let (watched_ids, watched_paths) = scope_projects_of_chief(core, &project);
    let agents: Vec<String> = (core.workspaces().agent_projects().into_iter())
        .filter(|(agent, id)| watched_ids.contains(id) && agent != chief)
        .map(|(agent, _)| agent)
        .collect();
    let mut agent_lines = Vec::new();
    let turns = super::super::turn_state::all(core);
    for agent in &agents {
        let Some(turn) = turns.get(agent).filter(|turn| turn.since >= since) else {
            continue;
        };
        let reported = super::super::messages::reported_at(core, agent, chief)
            .is_some_and(|at| at >= turn.since);
        if turn.state == TurnPhase::Working || reported {
            continue;
        }
        let title = core.workspaces().title(agent).unwrap_or_default();
        agent_lines.push((
            turn.since,
            format!(
                "- {} ended a turn on {}. Its state: {}",
                called(core, agent),
                quoted(&title),
                quoted(&super::super::chat::cap::standing(turn, now))
            ),
        ));
    }
    let mut person_lines = Vec::new();
    let mut quoted_answers: HashSet<(String, String)> = HashSet::new();
    let mut calls = Vec::new();
    for watched in &watched_paths {
        if let Some(history) = super::super::person_calls::history(core, watched) {
            calls.extend(history);
        }
    }
    let asked_by_chief = |call: &PersonCall| {
        call.asker.agent_id == chief || call.joined.iter().any(|joined| joined.agent_id == chief)
    };
    for call in calls.iter().filter(|call| !asked_by_chief(call)) {
        if call.raised_at >= since && call.state == CallState::Open {
            agent_lines.push((
                call.raised_at,
                format!(
                    "- {} raised a call to the person: {}",
                    called(core, &call.asker.agent_id),
                    quoted(&call.question)
                ),
            ));
        }
        if let Some(answer) = call.answer.as_ref().filter(|answer| answer.at >= since) {
            let asker = called(core, &call.asker.agent_id);
            let question = quoted(&call.question);
            let line = match (answer.option.as_ref(), answer.words.as_ref()) {
                (Some(id), _) => {
                    let picked = (call.options.iter())
                        .find(|option| &option.id == id)
                        .map(|option| format!("picked {}", quoted(&option.label)))
                        .unwrap_or_else(|| "picked an option".to_owned());
                    format!("- answered {asker}'s call {question}: {picked}")
                }
                (None, Some(words))
                    if quoted_answers.insert((call.asker.agent_id.clone(), words.clone())) =>
                {
                    format!(
                        "- answered {asker}'s call {question}: in their words {}",
                        quoted(words)
                    )
                }
                (None, Some(_)) => {
                    format!("- answered {asker}'s call {question}: in the same words")
                }
                (None, None) => format!("- answered {asker}'s call {question}"),
            };
            person_lines.push((answer.at, line));
        }
    }
    let wrote: Vec<String> = (wrote.into_iter())
        .filter(|agent| agents.contains(agent))
        .collect();
    person_lines.extend(typed_since(
        core,
        chief,
        &wrote,
        feeds,
        since,
        &quoted_answers,
    ));
    let notes: Vec<(u64, String)> = (notes.into_iter())
        .map(|(at, text)| (at, format!("- {text}")))
        .collect();
    let sections = [
        (
            "What agents of the project did, their words quoted as they wrote them:",
            agent_lines,
        ),
        ("What the person did, from Sikemux's record:", person_lines),
        ("From Sikemux:", notes),
    ];
    let text = digest_text(sections)?;
    Some(crate::sessions::for_agent::sikemux_context(
        "digest",
        "Since your last turn",
        &text,
    ))
}

fn typed_since(
    core: &Core,
    chief: &str,
    wrote: &[String],
    feeds: Vec<(String, String)>,
    since: u64,
    quoted_answers: &HashSet<(String, String)>,
) -> Vec<(u64, String)> {
    let mut feeds: Vec<(String, String)> = (feeds.into_iter())
        .filter(|(agent, _)| wrote.contains(agent))
        .collect();
    for agent in wrote {
        if let Some(feed) = core.chats().heard(agent) {
            feeds.push((agent.clone(), feed.id().to_owned()));
        }
    }
    feeds.sort();
    feeds.dedup();
    let places = core.workspaces().places();
    let said_at = |agent: &str| {
        (places.get(agent))
            .and_then(|(place, _)| place.said_at)
            .unwrap_or(since)
    };
    let mut lines = Vec::new();
    let mut heard: HashSet<String> = HashSet::new();
    for (agent, feed) in &feeds {
        for said in super::super::why::persons_said_in(core, feed) {
            let Some(at) = said.at.filter(|at| *at >= since) else {
                continue;
            };
            heard.insert(agent.clone());
            if said.command {
                continue;
            }
            let line = match said.words {
                Some(words) if quoted_answers.contains(&(agent.clone(), words.clone())) => format!(
                    "- wrote to {}, the words that answered its call",
                    called(core, agent)
                ),
                Some(words) => format!(
                    "- wrote to {}: {}{}",
                    called(core, agent),
                    quoted(&words),
                    mentioned(core, chief, &said.mentions)
                ),
                None => format!("- wrote to {}", called(core, agent)),
            };
            lines.push((at, line));
        }
    }
    for agent in wrote.iter().filter(|agent| !heard.contains(*agent)) {
        let at = said_at(agent);
        let line = match core.workspaces().in_terminal(agent) {
            true => format!(
                "- wrote to {} in its terminal; Sikemux keeps no record of a terminal's words",
                called(core, agent)
            ),
            false => format!(
                "- wrote to {}; Sikemux could not read the words back",
                called(core, agent)
            ),
        };
        lines.push((at, line));
    }
    lines
}

fn mentioned(core: &Core, chief: &str, mentions: &[(String, String)]) -> String {
    if mentions.is_empty() {
        return String::new();
    }
    let project = |agent: &str| core.workspaces().agent(agent).map(|agent| agent.project);
    let links: Vec<String> = (mentions.iter())
        .map(|(title, agent)| match agent == chief {
            true => format!("{title} is you"),
            false if project(agent) != project(chief) => {
                let elsewhere = (project(agent).and_then(|id| core.workspaces().project_info(&id)))
                    .map_or_else(|| "another project".to_owned(), |info| info.name);
                format!("{title} is {agent} of {elsewhere}, not you")
            }
            false => format!("{title} is {agent}"),
        })
        .collect();
    format!(" ({})", links.join("; "))
}

fn digest_text<const N: usize>(sections: [(&str, Vec<(u64, String)>); N]) -> Option<String> {
    const HEAD: &str = "What happened in the project since your last turn, as Sikemux keeps it.";
    let mut all: Vec<(u64, usize, String)> = (sections.iter().enumerate())
        .flat_map(|(section, (_, lines))| {
            lines
                .iter()
                .map(move |(at, line)| (*at, section, line.clone()))
        })
        .collect();
    if all.is_empty() {
        return None;
    }
    sikemux_base::sort::by_key(&mut all, |(at, _, _)| std::cmp::Reverse(*at));
    let headings: usize = (sections.iter())
        .map(|(heading, _)| heading.chars().count() + 2)
        .sum();
    let mut room = DIGEST_CHARS.saturating_sub(HEAD.chars().count() + headings + 40);
    let mut kept = Vec::new();
    let mut left_out = 0;
    for (at, section, line) in all {
        match room.checked_sub(line.chars().count() + 1) {
            Some(left) if left_out == 0 => {
                room = left;
                kept.push((at, section, line));
            }
            _ => left_out += 1,
        }
    }
    sikemux_base::sort::by_key(&mut kept, |(at, _, _)| *at);
    let mut text = HEAD.to_owned();
    if left_out > 0 {
        text.push_str(&format!("\n({left_out} earlier lines left out.)"));
    }
    for (index, (heading, _)) in sections.iter().enumerate() {
        let lines: Vec<&String> = (kept.iter())
            .filter(|(_, section, _)| *section == index)
            .map(|(_, _, line)| line)
            .collect();
        if lines.is_empty() {
            continue;
        }
        text.push_str(&format!("\n\n{heading}"));
        for line in lines {
            text.push('\n');
            text.push_str(line);
        }
    }
    Some(text)
}
