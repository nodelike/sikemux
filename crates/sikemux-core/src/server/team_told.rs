//! What a chat is told of the team around it: what is open in its project and where its
//! workers stand, and who a teammate on another host is.

use std::collections::HashMap;

use sikemux_process::clock::epoch_ms;
use sikemux_view::calls::CallState;
use sikemux_view::turn::TurnState;

use super::chat::cap::{ago, standing, waited, LONGEST_OPEN};
use super::device_view::DeviceViewCore;
use super::messages::called_now;
use super::parts::Parts;
use super::workspace_state::WorkspaceParts;
use super::{board, chief, display, hosts, inbox, person_calls, roster, Core};

const MAX_OPEN_PERSON_REQUESTS: usize = 5;
const MAX_RECENT_UNASKED_ARTIFACTS: usize = 5;
const MAX_CARRYOVER_WORKING_STATES: usize = 4;
const MAX_CARRYOVER_ASSETS: usize = 8;
const RECENT_UNASKED_ARTIFACT_MS: u64 = 72 * 60 * 60 * 1000;
const MAX_CONTINUITY_TITLE_CHARS: usize = 80;
const MAX_OPEN_CALL_QUESTION_CHARS: usize = 140;

fn format_open_call_line(call: &sikemux_view::calls::PersonCall, now: u64) -> String {
    let snoozed = call.snoozed_until.map_or_else(String::new, |until| {
        format!(
            " (snoozed until {})",
            super::settling::format_until(until, now)
        )
    });
    let question = crate::text::clipped(
        &crate::text::one_line(&call.whole_text()),
        MAX_OPEN_CALL_QUESTION_CHARS,
    );
    format!(
        "- A call to the person from {}, open {}{snoozed}: {question}",
        crate::server::names::at_name(&call.asker.name),
        ago(now, call.raised_at),
    )
}

/// The calls open to the person in the chat's project, what the chat waits on, and where each
/// of its workers stands. Every entry is collapsed to a single line; active unsnoozed calls,
/// waits, and workers come ahead of snoozed calls so old snoozed calls cannot starve the budget.
pub(super) fn open_work(core: &Core, agent_id: &str) -> Vec<String> {
    let listed = roster::listed(core);
    let Some(own) = listed.iter().find(|agent| agent.agent_id == agent_id) else {
        return Vec::new();
    };
    let (chats, sessions) = core.ranked_infos();
    let turns: HashMap<String, TurnState> = inbox::view(core, &chats, &sessions)
        .agents
        .into_iter()
        .filter_map(|agent| Some((agent.agent_id, agent.turn?)))
        .collect();
    let now = epoch_ms();
    let (mut unsnoozed_calls, mut snoozed_calls): (Vec<_>, Vec<_>) = person_calls::shown(core)
        .into_iter()
        .filter(|call| call.state == CallState::Open && call.project == own.project)
        .partition(|call| call.snoozed_until.is_none());
    sikemux_base::sort::by(&mut unsnoozed_calls, |a, b| {
        b.raised_at.cmp(&a.raised_at).then_with(|| b.id.cmp(&a.id))
    });
    sikemux_base::sort::by(&mut snoozed_calls, |a, b| {
        b.raised_at.cmp(&a.raised_at).then_with(|| b.id.cmp(&a.id))
    });

    let mut lines: Vec<String> = unsnoozed_calls
        .iter()
        .map(|call| format_open_call_line(call, now))
        .collect();
    let turn = |agent: &roster::Listed| turns.get(&agent.agent_id);
    if let Some(wait) = turn(own).and_then(|turn| turn.wait.as_ref()) {
        lines.push(format!(
            "- You wait on {}",
            crate::text::one_line(&waited(wait, now))
        ));
    }
    let leads = core.workspaces().agent_leads();
    let mut workers: Vec<String> = (listed.iter())
        .filter(|agent| leads.get(&agent.agent_id).map(String::as_str) == Some(agent_id))
        .map(|worker| {
            let title = crate::text::one_line(worker.title.as_deref().unwrap_or("no title yet"));
            let stands = crate::text::one_line(
                &turn(worker).map_or_else(|| "not started".to_owned(), |turn| standing(turn, now)),
            );
            format!(
                "- Your worker {}: {title}. {stands}",
                called_now(core, &worker.agent_id)
            )
        })
        .collect();
    workers.sort();
    lines.extend(workers);
    lines.extend(
        snoozed_calls
            .iter()
            .map(|call| format_open_call_line(call, now)),
    );
    for line in &mut lines {
        let single = crate::text::one_line(line);
        if single.chars().count() > LONGEST_OPEN {
            *line = single
                .chars()
                .take(LONGEST_OPEN)
                .chain(" [cut]".chars())
                .collect();
        } else {
            *line = single;
        }
    }
    lines
}

/// Ultra-lean, strictly capped post-compaction continuity sections for `@Chief`:
/// open person-requested tasks and recent un-asked kept project artifacts (last 72h).
/// Returns `None` for non-chief agents or when both sections are empty.
pub(crate) fn chief_compaction_continuity(core: &Core, agent_id: &str) -> Option<String> {
    if !chief::is_chief(core, agent_id) {
        return None;
    }
    let project = core
        .names()
        .get(agent_id)
        .map(|named| named.project)
        .or_else(|| {
            core.workspaces()
                .agent(agent_id)
                .map(|agent| core.workspaces().project_of(&agent.cwd))
        })?;
    chief_compaction_continuity_for_project(core, &project, epoch_ms())
}

pub(crate) fn chief_compaction_continuity_for_project(
    core: &Core,
    project: &str,
    now: u64,
) -> Option<String> {
    let mut sections = Vec::new();

    let requests = board::open_person_requests(core, project, MAX_OPEN_PERSON_REQUESTS);
    if !requests.is_empty() {
        let mut lines = Vec::with_capacity(requests.len() + 1);
        lines.push("Open person requests:".to_owned());
        for req in requests {
            let title = crate::text::clipped(
                &crate::text::one_line(&req.title),
                MAX_CONTINUITY_TITLE_CHARS,
            );
            lines.push(format!(
                "- #{} {} ({}, {})",
                req.id,
                title,
                req.status,
                ago(now, req.at)
            ));
        }
        sections.push(lines.join("\n"));
    }

    let (open_call_ids, open_page_ids) = core.harness().questions.open_ask_page_refs(project);
    let min_at = now.saturating_sub(RECENT_UNASKED_ARTIFACT_MS);
    if let Ok(artifacts) = core.harness().page_index.recent_unasked_project_artifacts(
        project,
        min_at,
        &open_call_ids,
        &open_page_ids,
        MAX_RECENT_UNASKED_ARTIFACTS,
    ) {
        if !artifacts.is_empty() {
            let mut lines = Vec::with_capacity(artifacts.len() + 1);
            lines.push("Recent un-asked artifacts (last 72h):".to_owned());
            for artifact in artifacts {
                let title = crate::text::clipped(
                    &crate::text::one_line(&artifact.title),
                    MAX_CONTINUITY_TITLE_CHARS,
                );
                let agent = if !artifact.agent_name.trim().is_empty() {
                    crate::server::names::at_name(artifact.agent_name.trim())
                } else {
                    called_now(core, &artifact.agent_id)
                };
                lines.push(format!(
                    "- {} \"{}\" ({}, {})",
                    artifact.id,
                    title,
                    agent,
                    ago(now, artifact.at)
                ));
            }
            sections.push(lines.join("\n"));
        }
    }

    (!sections.is_empty()).then(|| sections.join("\n\n"))
}

/// Structured `WorkingStateStore` snapshot for active work items in `project`.
pub(super) fn carryover_working_state(
    core: &Core,
    agent_id: &str,
    project: &str,
) -> Option<String> {
    board::working_state_snapshot(
        core,
        project,
        agent_id,
        chief::is_chief(core, agent_id),
        MAX_CARRYOVER_WORKING_STATES,
        epoch_ms(),
    )
}

/// Compact `AssetRef` pointers for `project` (metadata/IDs only, never inlining artifact bodies).
pub(super) fn carryover_assets(core: &Core, _agent_id: &str, project: &str) -> Vec<String> {
    if project.is_empty() {
        return Vec::new();
    }
    let now = epoch_ms();
    let query = super::harness::page_index::AssetQuery {
        project: Some(project.to_owned()),
        limit: MAX_CARRYOVER_ASSETS as i64,
        ..Default::default()
    };
    let Ok(assets) = core.harness().page_index.list_asset_refs(&query) else {
        return Vec::new();
    };
    assets
        .into_iter()
        .map(|asset| {
            let title = crate::text::clipped(
                &crate::text::one_line(&asset.title),
                MAX_CONTINUITY_TITLE_CHARS,
            );
            let agent = if !asset.agent.trim().is_empty() {
                crate::server::names::at_name(asset.agent.trim())
            } else {
                called_now(core, &asset.agent_id)
            };
            let work_tag = asset
                .work_id
                .map_or_else(String::new, |work_id| format!(" work:#{work_id}"));
            let ver_tag = if asset.versions > 1 {
                format!(" v{}/{}", asset.version, asset.versions)
            } else {
                String::new()
            };
            let star_tag = if asset.starred || asset.pinned {
                " [starred]"
            } else {
                ""
            };
            format!(
                "- {} [{}] \"{}\"{work_tag}{ver_tag}{star_tag} ({}, {})",
                asset.id,
                asset.asset_kind.as_str(),
                title,
                agent,
                ago(now, asset.shown_at)
            )
        })
        .collect()
}

/// The note for an agent on a linked host, which messages and reads reach by its name and
/// that host's.
pub(super) fn note_elsewhere(core: &Core, caller: &str, id: &str) -> Option<String> {
    let Some(mate) = core.hosts().team.get(id) else {
        return hosts::peers::note(core, caller, id);
    };
    let host = hosts::name_of(core, &mate.host);
    let to = format!("{} on {host}", mate.name);
    let shown = inbox::foreign_shown(core, &mate);
    let cli = crate::agent_catalog::agent(&mate.cli).map_or(mate.cli.as_str(), |entry| entry.label);
    Some(
        [
            format!("@{to} is an agent of your team on another host, {host}, not the person."),
            format!("Agent id: {id}"),
            format!("CLI: {cli}"),
            format!("Status: {}", display::status_label(mate.status)),
            format!("Working on: {}", shown.title),
            format!(
                "To message it, call {}.",
                sikemux_base::cli::tool_hints::message_to(&to)
            ),
            format!(
                "To read what it said, call {}.",
                sikemux_base::cli::tool_hints::worker_read_target(&to)
            ),
        ]
        .join("\n"),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use sikemux_board::server::board_state::BoardParts;
    use sikemux_process::sync::Locked;

    use super::*;
    use crate::cli::protocol::HarnessRequest;
    use crate::server::board::{
        add_card, add_for_trigger, asked, change_card, Adding, By, CardStatus, Changes, Dropping,
    };
    use crate::server::harness::page_index::Shown;
    use crate::server::names::Starting;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    #[tokio::test]
    async fn chief_compaction_continuity_lists_capped_person_requests_and_recent_unasked_artifacts()
    {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let proj_a = dir.path().join("proj-a");
        let proj_b = dir.path().join("proj-b");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();
        let added = add_project(&core, AddProjectParams::at(proj_a.clone()))
            .await
            .unwrap();
        let project = added.path.to_string_lossy().into_owned();
        let other = proj_b.to_string_lossy().into_owned();

        let chief_id = "chief-a";
        let worker_id = "worker-a";
        core.workspaces().set_chief(&added.id, chief_id, 1).unwrap();
        core.names().name_chief(chief_id, &project);
        core.names().give(
            Starting {
                agent_id: worker_id,
                project: project.clone(),
                provider: None,
                resume_id: None,
            },
            HashSet::new(),
        );

        // Empty project yields None (zero token bloat).
        assert_eq!(chief_compaction_continuity(&core, chief_id), None);
        assert_eq!(chief_compaction_continuity(&core, worker_id), None);

        let now = epoch_ms();
        let hour = 60 * 60 * 1000u64;

        // 7 active person-requested tasks (oldest 2 must be capped out; top 5 newest kept).
        let mut person_ids = Vec::new();
        for i in 1..=7u64 {
            let id = {
                let mut state = core.boards().state.locked();
                let b = state.made(&project);
                b.ask(
                    format!("Person task {i}"),
                    now - (10 - i) * hour,
                    asked::Asked {
                        to: chief_id.to_owned(),
                        name: Some(format!("Work item {i}")),
                        in_turn: false,
                        owners: vec![asked::Holder {
                            agent: chief_id.to_owned(),
                            before: None,
                        }],
                        ..Default::default()
                    },
                )
            };
            person_ids.push(id);
        }

        // Noise that must NOT appear in Open person requests:
        // done person card, dropped person card, worker-created card, trigger card, other-project card.
        let (done_id, _) = add_card(
            &core,
            &project,
            &By::Person,
            Adding {
                title: "Finished person request".to_owned(),
                ..Adding::default()
            },
            None,
        )
        .unwrap();
        change_card(
            &core,
            &project,
            &By::Person,
            done_id,
            Changes {
                status: Some(CardStatus::Done),
                ..Changes::default()
            },
        )
        .unwrap();
        let (dropped_id, _) = add_card(
            &core,
            &project,
            &By::Person,
            Adding {
                title: "Dropped person request".to_owned(),
                ..Adding::default()
            },
            Some(worker_id),
        )
        .unwrap();
        change_card(
            &core,
            &project,
            &By::Person,
            dropped_id,
            Changes {
                drop: Some(Dropping::Drop {
                    why: "cancelled".to_owned(),
                    instead: None,
                }),
                ..Changes::default()
            },
        )
        .unwrap();
        let (worker_card, _) = add_card(
            &core,
            &project,
            &By::Agent(worker_id.to_owned()),
            Adding {
                title: "Internal worker subtask".to_owned(),
                ..Adding::default()
            },
            Some(worker_id),
        )
        .unwrap();
        let _ = add_for_trigger(&core, &project, (1, "host"), "ci-trigger", "{}", None).unwrap();
        let (other_card, _) = add_card(
            &core,
            &other,
            &By::Person,
            Adding {
                title: "Other project request".to_owned(),
                ..Adding::default()
            },
            None,
        )
        .unwrap();

        // Only tasks exist so far -> Recent un-asked artifacts header must be omitted.
        let tasks_only = chief_compaction_continuity_for_project(&core, &project, now).unwrap();
        assert!(tasks_only.contains("Open person requests:"));
        assert!(!tasks_only.contains("Recent un-asked artifacts"));

        // Add kept artifacts: 6 recent un-asked (including a 2-version doc), 1 stale (>72h),
        // 1 in another project, and 1 attached to an open ask.
        let index = &core.harness().page_index;
        let add_art = |id: &str, title: &str, proj: &str, at: u64| {
            index
                .add(&Shown {
                    id: id.to_owned(),
                    title: title.to_owned(),
                    project: proj.to_owned(),
                    agent: worker_id.to_owned(),
                    name: "Designer".to_owned(),
                    ask: None,
                })
                .unwrap();
            index.set_at_for_test(id, at);
        };
        // Two versions of the same artifact: only latest ("art-6-v2") should appear once.
        add_art("art-6-v1", "Work UI Spec", &project, now - 8 * hour);
        add_art("art-6-v2", "Work UI Spec", &project, now - hour);
        add_art("art-5", "Inbox Prototype", &project, now - 2 * hour);
        add_art("art-4", "Compaction Audit", &project, now - 3 * hour);
        add_art("art-3", "Needs You Mockup", &project, now - 4 * hour);
        add_art("art-2", "Library Spec", &project, now - 5 * hour);
        add_art("art-1", "Oldest Recent Spec", &project, now - 6 * hour);
        add_art("art-stale", "Four Days Old Spec", &project, now - 80 * hour);
        add_art("art-other", "Other Project Spec", &other, now - hour);
        add_art(
            "art-asked",
            "Pending Review Mockup",
            &project,
            now - 30 * 60_000,
        );

        // Open an ask that references `art-asked` (links `call` + attaches `page`).
        let ask_res = crate::server::questions::ask(
            &core,
            &HarnessRequest {
                id: "req-ask".into(),
                project: project.clone(),
                agent_id: Some(chief_id.into()),
                method: "ask".into(),
                params: serde_json::json!({
                    "title": "Pick a mockup",
                    "question": "Which layout looks better?",
                    "page": "art-asked",
                    "choices": ["Option A", "Option B"],
                }),
            },
        )
        .await
        .unwrap();
        let open_ask_id = ask_res["id"].as_str().unwrap().to_owned();
        index.link_calls(&["art-asked".to_owned()], &open_ask_id);

        // Non-chief worker still gets None.
        assert_eq!(chief_compaction_continuity(&core, worker_id), None);

        // Chief gets both ultra-lean sections, strictly capped to 5 items each, newest-first.
        let continuity = chief_compaction_continuity_for_project(&core, &project, now).unwrap();
        assert!(continuity.contains("Open person requests:"));
        assert!(continuity.contains("Recent un-asked artifacts (last 72h):"));

        // Top 5 newest person tasks (#7 down to #3) present in newest-first order; #1, #2 & noise excluded.
        let pos7 = continuity
            .find(&format!("#{} Work item 7", person_ids[6]))
            .unwrap();
        let pos3 = continuity
            .find(&format!("#{} Work item 3", person_ids[2]))
            .unwrap();
        assert!(pos7 < pos3);
        assert!(!continuity.contains(&format!("#{} ", person_ids[0])));
        assert!(!continuity.contains(&format!("#{} ", person_ids[1])));
        assert!(!continuity.contains(&format!("#{} ", done_id)));
        assert!(!continuity.contains(&format!("#{} ", dropped_id)));
        assert!(!continuity.contains(&format!("#{} ", worker_card)));
        assert!(!continuity.contains(&format!("#{} ", other_card)));
        assert!(!continuity.contains("ci-trigger"));

        // Top 5 newest un-asked kept artifacts (art-6-v2, art-5, art-4, art-3, art-2) present, newest-first.
        let a6 = continuity
            .find("- art-6-v2 \"Work UI Spec\" (@Designer,")
            .unwrap();
        let a2 = continuity
            .find("- art-2 \"Library Spec\" (@Designer,")
            .unwrap();
        assert!(a6 < a2);
        assert!(!continuity.contains("art-6-v1"));
        assert!(!continuity.contains("art-1"));
        assert!(!continuity.contains("art-stale"));
        assert!(!continuity.contains("art-other"));
        assert!(!continuity.contains("art-asked"));
    }

    #[tokio::test]
    async fn open_work_compacts_multiline_calls_and_ranks_unsnoozed_and_workers_before_snoozed() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let proj_dir = dir.path().join("proj-open-work");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let added = add_project(&core, AddProjectParams::at(proj_dir.clone()))
            .await
            .unwrap();
        let project = added.path.to_string_lossy().into_owned();

        let register = |id: &str, title: &str, lead: Option<&str>| {
            let draft: serde_json::Map<String, serde_json::Value> =
                serde_json::from_value(serde_json::json!({
                    "id": id,
                    "provider": "claude",
                    "project": added.id,
                    "cwd": proj_dir,
                    "title": title,
                    "lead": lead,
                    "asleep": true,
                    "permissionMode": "auto",
                }))
                .unwrap();
            core.workspaces().put_agent_draft(draft).unwrap();
        };

        let chief_id = "chief-ow";
        let worker_id = "worker-ow";
        let snoozed_asker = "hazamada-ow";
        register(chief_id, "Chief", None);
        core.workspaces().set_chief(&added.id, chief_id, 1).unwrap();
        core.names().name_chief(chief_id, &project);
        register(worker_id, "Fix compaction\ncontinuity", Some(chief_id));
        register(snoozed_asker, "Old DNS check", None);

        let multiline_snoozed =
            "Line 1: DNS verification still pending\nLine 2: check TXT record\nLine 3: update CNAME\nLine 4: extra details that used to blow up the facts section across many lines and push workers past the clip limit";
        let snoozed_res = crate::server::questions::ask(
            &core,
            &HarnessRequest {
                id: "req-snoozed".into(),
                project: project.clone(),
                agent_id: Some(snoozed_asker.into()),
                method: "ask".into(),
                params: serde_json::json!({
                    "title": "DNS check",
                    "question": multiline_snoozed,
                    "choices": ["Done", "Skip"],
                }),
            },
        )
        .await
        .unwrap();
        let snoozed_id = snoozed_res["id"].as_str().unwrap().to_owned();
        crate::server::questions::settle(&core);
        person_calls::snooze(
            &core,
            &crate::server::access::Peer::App,
            sikemux_view::calls::SnoozeCallParams {
                id: snoozed_id,
                until: Some(epoch_ms() + 3_600_000),
            },
        )
        .unwrap();
        crate::server::questions::settle(&core);

        let _fresh_res = crate::server::questions::ask(
            &core,
            &HarnessRequest {
                id: "req-fresh".into(),
                project: project.clone(),
                agent_id: Some(chief_id.into()),
                method: "ask".into(),
                params: serde_json::json!({
                    "title": "Pick layout",
                    "question": "Option A or Option B?\nSecond line context.",
                    "choices": ["Option A", "Option B"],
                }),
            },
        )
        .await
        .unwrap();
        crate::server::questions::settle(&core);

        let lines = open_work(&core, chief_id);
        assert!(
            lines.len() >= 3,
            "expected unsnoozed call, worker, and snoozed call: {lines:?}"
        );
        for line in &lines {
            assert!(
                !line.contains('\n'),
                "open_work line must be single-line: {line:?}"
            );
            assert!(line.chars().count() <= LONGEST_OPEN + " [cut]".len());
        }
        let unsnoozed_pos = lines
            .iter()
            .position(|line| line.contains("Option A or Option B? Second line context."))
            .expect("unsnoozed call present on one line");
        let worker_pos = lines
            .iter()
            .position(|line| {
                line.starts_with("- Your worker ") && line.contains("Fix compaction continuity")
            })
            .expect("worker present on one line");
        let snoozed_pos = lines
            .iter()
            .position(|line| {
                line.contains("snoozed until") && line.contains("DNS verification still pending")
            })
            .expect("snoozed call present on one line");

        assert!(unsnoozed_pos < worker_pos);
        assert!(worker_pos < snoozed_pos);
    }
}
