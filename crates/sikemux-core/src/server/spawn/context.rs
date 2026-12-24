use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};

use super::super::connection::blocking;
use super::super::overlap;
use super::super::Core;
use crate::server::agent_now::AgentNowCore;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;

const MAX_RELATED_RESEARCH: usize = 3;
const MAX_RELATED_SIGNALS: usize = 3;
const MAX_RELATED_SOURCES: usize = 3;
const MAX_RELATED_DECISIONS: usize = 4;
const MAX_SPAWN_TAIL_CHARS: usize = 1_000;
const MAX_QUERY_CHARS: usize = 800;
const MAX_TEAM_IDLE_WARM: usize = 5;
const TEAM_WARM_TITLE_CHARS: usize = 40;

pub(super) async fn with_overlap(
    core: &Arc<Core>,
    lead: &str,
    started: &str,
    prompt: &str,
    mut answer: Value,
) -> Value {
    let (owner, lead, started, prompt) = (
        core.clone(),
        lead.to_owned(),
        started.to_owned(),
        prompt.to_owned(),
    );
    let found = blocking(move || Ok(overlap::of_brief(&owner, &lead, &started, &prompt))).await;
    if let Ok(Some(overlap)) = found {
        if let Some(object) = answer.as_object_mut() {
            object.insert("overlap".to_owned(), overlap);
        }
    }
    answer
}

pub(super) async fn with_related_context(
    core: &Arc<Core>,
    project: &str,
    started_agent_id: &str,
    title: &str,
    prompt: &str,
    mut answer: Value,
) -> (Value, Option<String>) {
    let query = build_spawn_query(title, prompt);
    if query.is_empty() {
        return (answer, None);
    }
    let (owner, project, agent_id) = (
        core.clone(),
        project.to_owned(),
        started_agent_id.to_owned(),
    );
    let found = blocking(move || {
        let project_root = owner.workspaces().project_of(Path::new(&project));
        let resolved_project = if project_root.is_empty() {
            project.as_str()
        } else {
            project_root.as_str()
        };
        let research = related_research(&owner, resolved_project, &query, MAX_RELATED_RESEARCH);
        let (signals, decisions) = super::super::memory::related_signals_and_decisions_for_spawn(
            &owner,
            resolved_project,
            &query,
            MAX_RELATED_DECISIONS,
        );
        let signals: Vec<Value> = signals.into_iter().take(MAX_RELATED_SIGNALS).collect();
        let source_hits = super::super::memory::search_sources_for_project(
            &owner,
            resolved_project,
            &query,
            MAX_RELATED_SOURCES,
            Some(&agent_id),
        );
        let sources: Vec<Value> = source_hits
            .iter()
            .map(|hit| {
                json!({
                    "sourceId": hit.source_id,
                    "sourceRef": hit.source_ref,
                    "title": trim_summary(&hit.title, 80),
                    "kind": hit.kind,
                    "trustClass": hit.trust_class.as_str(),
                    "anchor": hit.anchor_label,
                    "excerpt": trim_summary(&hit.body, 160),
                })
            })
            .collect();
        let tail = format_spawn_dynamic_tail(&research, &signals, &source_hits, &decisions);
        Ok((research, signals, sources, decisions, tail))
    })
    .await;
    let mut dynamic_tail = None;
    if let Ok((research, signals, sources, decisions, tail)) = found {
        dynamic_tail = tail;
        if let Some(object) = answer.as_object_mut() {
            if !research.is_empty() {
                object.insert("relatedResearch".to_owned(), Value::Array(research));
            }
            if !signals.is_empty() {
                object.insert("relatedSignals".to_owned(), Value::Array(signals));
            }
            if !sources.is_empty() {
                object.insert("relatedSources".to_owned(), Value::Array(sources));
            }
            if !decisions.is_empty() {
                object.insert("relatedDecisions".to_owned(), Value::Array(decisions));
            }
        }
    }
    (answer, dynamic_tail)
}

pub(crate) fn format_spawn_dynamic_tail(
    research: &[Value],
    signals: &[Value],
    sources: &[super::super::memory::sources::SourceChunkHit],
    decisions: &[Value],
) -> Option<String> {
    if research.is_empty() && signals.is_empty() && sources.is_empty() && decisions.is_empty() {
        return None;
    }
    let mut out = String::from("Related context for this work (retrieved at spawn):");
    let mut append_line = |line: &str| -> bool {
        let needed = line.chars().count() + 1;
        if out.chars().count() + needed > MAX_SPAWN_TAIL_CHARS {
            return false;
        }
        out.push('\n');
        out.push_str(line);
        true
    };

    if !research.is_empty() && append_line("Research:") {
        for item in research {
            let title = item.get("title").and_then(Value::as_str).unwrap_or("note");
            let space = item.get("space").and_then(Value::as_str).unwrap_or("");
            let summary = item.get("summary").and_then(Value::as_str).unwrap_or("");
            let line = if summary.is_empty() {
                format!("- {title} ({space})")
            } else {
                format!("- {title} ({space}): {}", trim_summary(summary, 110))
            };
            if !append_line(&line) {
                break;
            }
        }
    }

    if !signals.is_empty() && append_line("Signals:") {
        for item in signals {
            let id = item.get("id").and_then(Value::as_u64).unwrap_or(0);
            let summary = item.get("summary").and_then(Value::as_str).unwrap_or("");
            let refs = item
                .get("sourceRefs")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let line = if refs.is_empty() {
                format!("- #{id}: {}", trim_summary(summary, 110))
            } else {
                format!("- #{id} [{refs}]: {}", trim_summary(summary, 100))
            };
            if !append_line(&line) {
                break;
            }
        }
    }

    if !decisions.is_empty() && append_line("Decisions:") {
        for item in decisions {
            let id = item.get("id").and_then(Value::as_u64).unwrap_or(0);
            let summary = item.get("summary").and_then(Value::as_str).unwrap_or("");
            let line = format!("- #{id}: {}", trim_summary(summary, 110));
            if !append_line(&line) {
                break;
            }
        }
    }

    if !sources.is_empty() && append_line("Primary Sources:") {
        for hit in sources {
            let snippet = trim_summary(&hit.body, 110);
            let body = if hit.trust_class.is_untrusted() {
                super::super::memory::sources::format_untrusted_excerpt(&hit.source_ref, &snippet)
            } else {
                snippet
            };
            let line = format!(
                "- {} ({}): {body}",
                trim_summary(&hit.title, 60),
                hit.source_ref
            );
            if !append_line(&line) {
                break;
            }
        }
    }

    (out.lines().count() > 1).then_some(out)
}

fn build_spawn_query(title: &str, prompt: &str) -> String {
    let mut combined = String::new();
    let title = title.trim();
    if !title.is_empty() {
        combined.push_str(title);
        combined.push(' ');
    }
    let remaining = MAX_QUERY_CHARS.saturating_sub(combined.chars().count());
    for ch in prompt.trim().chars().take(remaining) {
        combined.push(ch);
    }
    combined.trim().to_owned()
}

fn query_tokens(text: &str) -> HashSet<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "into", "about", "after", "before",
        "your", "have", "will", "should", "must", "only", "when", "then", "also", "just", "make",
        "keep", "use", "using", "new", "add", "run", "fix",
    ];
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|tok| tok.len() >= 3 && !STOP.contains(&tok.as_str()))
        .collect()
}

fn token_hits(tokens: &HashSet<String>, haystack: &str) -> usize {
    let lower = haystack.to_lowercase();
    let words: HashSet<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3)
        .collect();
    tokens
        .iter()
        .filter(|tok| {
            words
                .iter()
                .any(|w| w.starts_with(tok.as_str()) || tok.starts_with(*w))
        })
        .count()
}

fn trim_summary(text: &str, max_chars: usize) -> String {
    let one = crate::text::one_line(text);
    if one.chars().count() <= max_chars {
        one
    } else {
        let head: String = one.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn research_namespaces_for_project(core: &Core, project: &str) -> Vec<String> {
    let repo_key = super::super::space::repo_key_for_project(core, project);
    let space = core.workspaces().space_of_path(Path::new(project));
    let org_id = space
        .as_ref()
        .and_then(|s| s.org_id.clone())
        .or_else(|| super::super::shares::effective_shared_org(core, project).map(|s| s.org));

    let mut namespaces = Vec::new();
    let mut push = |ns: String| {
        if !namespaces.contains(&ns) {
            namespaces.push(ns);
        }
    };

    push(
        super::super::space::Scope::Project {
            repo_key: repo_key.clone(),
        }
        .namespace(),
    );
    if let Some(space) = space {
        push(super::super::space::Scope::Space { space_id: space.id }.namespace());
    }
    if let Some(org) = org_id {
        push(
            super::super::space::Scope::Org {
                org_id: org.clone(),
                repo_key: Some(repo_key),
            }
            .namespace(),
        );
        push(
            super::super::space::Scope::Org {
                org_id: org,
                repo_key: None,
            }
            .namespace(),
        );
    }
    namespaces
}

fn related_research(core: &Core, project: &str, query: &str, limit: usize) -> Vec<Value> {
    let tokens = query_tokens(query);
    if tokens.is_empty() || limit == 0 {
        return Vec::new();
    }
    let min_hits = if tokens.len() <= 2 { 1 } else { 2 };
    let namespaces = research_namespaces_for_project(core, project);
    let mut ranked: Vec<(usize, Value)> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    for ns in namespaces {
        let Ok(docs) = core
            .mods()
            .data()
            .list(&ns, "research", None, Some(50), &|_| None)
        else {
            continue;
        };
        for entry in docs {
            let space_key = format!("research/{}", entry.id);
            if let Some(tracks) = entry.doc.get("tracks").and_then(Value::as_array) {
                for track in tracks {
                    let Some(obj) = track.as_object() else {
                        continue;
                    };
                    let title = obj
                        .get("artifactTitle")
                        .or_else(|| obj.get("title"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let summary = obj.get("summary").and_then(Value::as_str).unwrap_or("");
                    let touches = obj
                        .get("touches")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    let title_hits = token_hits(&tokens, title);
                    let body_hits = token_hits(&tokens, &format!("{title} {summary} {touches}"));
                    if body_hits < min_hits {
                        continue;
                    }
                    if !seen.insert((space_key.clone(), title.to_owned())) {
                        continue;
                    }
                    let mut item = serde_json::Map::new();
                    item.insert("space".into(), json!(space_key));
                    if !title.is_empty() {
                        item.insert("title".into(), json!(trim_summary(title, 80)));
                    }
                    if let Some(decision) = obj.get("decision").and_then(Value::as_u64) {
                        item.insert("decision".into(), json!(decision));
                    }
                    if !summary.is_empty() {
                        item.insert("summary".into(), json!(trim_summary(summary, 160)));
                    }
                    ranked.push((body_hits + title_hits, Value::Object(item)));
                }
                continue;
            }
            let title = entry
                .doc
                .get("title")
                .or_else(|| entry.doc.get("artifactTitle"))
                .and_then(Value::as_str)
                .unwrap_or(&entry.id);
            let summary = entry
                .doc
                .get("summary")
                .or_else(|| entry.doc.get("note"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let serialized = serde_json::to_string(&entry.doc).unwrap_or_default();
            let title_hits = token_hits(&tokens, title);
            let body_hits = token_hits(&tokens, &format!("{title} {serialized}"));
            if body_hits < min_hits {
                continue;
            }
            if !seen.insert((space_key.clone(), title.to_owned())) {
                continue;
            }
            let mut item = serde_json::Map::new();
            item.insert("space".into(), json!(space_key));
            item.insert("title".into(), json!(trim_summary(title, 80)));
            if let Some(decision) = entry.doc.get("decision").and_then(Value::as_u64) {
                item.insert("decision".into(), json!(decision));
            }
            if !summary.is_empty() {
                item.insert("summary".into(), json!(trim_summary(summary, 160)));
            }
            ranked.push((body_hits + title_hits, Value::Object(item)));
        }
    }
    ranked.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    ranked.into_iter().take(limit).map(|(_, v)| v).collect()
}

pub(super) fn with_team(core: &Core, lead: &str, started: &str, mut answer: Value) -> Value {
    let Some(team) = team_fact(core, lead, started) else {
        return answer;
    };
    if let Some(object) = answer.as_object_mut() {
        object.insert("team".to_owned(), team);
    }
    answer
}

fn team_fact(core: &Core, lead: &str, started: &str) -> Option<Value> {
    let agents = core.workspaces().agents();
    let project = agents
        .iter()
        .find(|agent| agent.id == lead)
        .map(|agent| agent.project.as_str())?;
    let mut active = 1usize;
    let mut idle_warm: Vec<(u64, String)> = Vec::new();
    for agent in &agents {
        if agent.project != project || agent.id == lead || agent.id == started {
            continue;
        }
        let unstarted = core
            .chats()
            .get(&agent.id)
            .is_some_and(|chat| chat.unstarted());
        let now = core.agent_now(&agent.id);
        let busy = (!unstarted && now.working_or_starting())
            || now.in_background()
            || core.harness().mailbox.has_waiting(&agent.id);
        if busy {
            if agent.lead.as_deref() == Some(lead) {
                active += 1;
            }
            continue;
        }
        let Some(worktree) = agent
            .worktree
            .as_ref()
            .filter(|worktree| !worktree.branch.is_empty())
        else {
            continue;
        };
        if core.inbox().stopped_by(&agent.id).is_some()
            || core.harness().questions.has_open(&agent.id)
            || !(now.resting() || agent.asleep)
        {
            continue;
        }
        let name = core.names().name_or_id(&agent.id);
        let label = format_warm_worker(
            &name,
            &agent.provider,
            agent.titled.then_some(agent.title.as_str()),
            &worktree.branch,
        );
        idle_warm.push((agent.created_at, label));
    }
    for foreign in core.hosts().team.all() {
        if foreign.agent_id == started || foreign.parent.as_deref() != Some(lead) {
            continue;
        }
        if matches!(
            foreign.status,
            sikemux_wire::protocol::AgentStatus::Working
                | sikemux_wire::protocol::AgentStatus::Starting
        ) {
            active += 1;
        }
    }
    if active <= 1 && idle_warm.is_empty() {
        return None;
    }
    idle_warm.sort_by_key(|a| std::cmp::Reverse(a.0));
    let total_warm = idle_warm.len();
    let shown: Vec<String> = idle_warm
        .into_iter()
        .take(MAX_TEAM_IDLE_WARM)
        .map(|(_, label)| label)
        .collect();
    let mut fact = serde_json::Map::new();
    fact.insert("active".to_owned(), active.into());
    if !shown.is_empty() {
        fact.insert("idleWarmCheckouts".to_owned(), shown.into());
        if total_warm > MAX_TEAM_IDLE_WARM {
            fact.insert(
                "moreIdleWarmCheckouts".to_owned(),
                (total_warm - MAX_TEAM_IDLE_WARM).into(),
            );
        }
    }
    Some(Value::Object(fact))
}

fn format_warm_worker(name: &str, cli: &str, title: Option<&str>, branch: &str) -> String {
    let shown = super::super::names::at_name(name);
    let title = title
        .map(crate::text::one_line)
        .filter(|title| !title.is_empty() && !title.eq_ignore_ascii_case(cli));
    match title {
        Some(title) => format!(
            "{shown} ({branch}): \"{}\"",
            crate::text::clipped(&title, TEAM_WARM_TITLE_CHARS).replace('"', "'")
        ),
        None => format!("{shown} ({branch})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::memory::sources::{SourceChunkHit, TrustClass};
    use crate::server::messages::with_brief_and_tail;

    #[test]
    fn spawn_dynamic_tail_injects_after_frozen_brief_and_wraps_untrusted_sources() {
        let research = vec![json!({
            "space": "research/active-map",
            "title": "Strategic Signal Memory Spec",
            "summary": "Three-layer memory with immutable Layer 1 sources"
        })];
        let signals = vec![json!({
            "id": 42,
            "kind": "knowledge",
            "subtype": "signal",
            "summary": "Enterprise buyers prioritize predictable annual billing",
            "sourceRefs": ["src:src-1@00:12:04"]
        })];
        let sources = vec![SourceChunkHit {
            chunk_id: "chk-1".to_owned(),
            source_id: "src-1".to_owned(),
            store_key: "/proj/demo".to_owned(),
            org_id: None,
            kind: "transcript".to_owned(),
            title: "Buyer Interview".to_owned(),
            author: None,
            trust_class: TrustClass::ExternalUntrusted,
            chunk_index: 0,
            anchor_label: "00:12:04".to_owned(),
            source_ref: "src:src-1@00:12:04".to_owned(),
            context_header: "[transcript | Buyer Interview]".to_owned(),
            body: "Annual billing unlocked CFO signoff in two days.".to_owned(),
            score: -1.5,
            ingested_at: 10_000,
        }];
        let decisions = vec![json!({
            "id": 1075,
            "kind": "decision",
            "summary": "Keep Phase 1A strictly MIT Core with zero new crates"
        })];

        let tail = format_spawn_dynamic_tail(&research, &signals, &sources, &decisions)
            .expect("non-empty dynamic tail");
        assert!(
            tail.chars().count() <= MAX_SPAWN_TAIL_CHARS,
            "dynamic tail exceeded cap: {} chars",
            tail.chars().count()
        );
        assert!(tail.contains("Strategic Signal Memory Spec"));
        assert!(tail.contains("Signals:\n- #42 [src:src-1@00:12:04]: Enterprise buyers"));
        assert!(tail.contains("Decisions:\n- #1075: Keep Phase 1A"));
        assert!(
            tail.contains("<source-excerpt untrusted=\"true\" ref=\"src:src-1@00:12:04\">"),
            "untrusted source excerpt must be wrapped in untrusted tags: {tail}"
        );

        let frozen_brief =
            "---\n\n**What Sikemux keeps for this project.**\n\nRules:\n- #1 Keep prefix frozen";
        let rendered = with_brief_and_tail(
            "Draft Q4 pricing memo".to_owned(),
            Some(frozen_brief.to_owned()),
            Some(tail.clone()),
        );
        let brief_pos = rendered.find(frozen_brief).expect("brief present");
        let tail_pos = rendered.find(&tail).expect("dynamic tail present");
        assert!(
            tail_pos > brief_pos + frozen_brief.len(),
            "dynamic tail must appear strictly AFTER the frozen static brief"
        );
        // Changing the dynamic tail never mutates the prefix up to the end of the brief.
        let rendered_other = with_brief_and_tail(
            "Draft Q4 pricing memo".to_owned(),
            Some(frozen_brief.to_owned()),
            Some("Related context for this work:\n- Other item".to_owned()),
        );
        assert_eq!(
            rendered.get(..brief_pos + frozen_brief.len()),
            rendered_other.get(..brief_pos + frozen_brief.len()),
            "Turn-1 prefix must stay byte-identical across dynamic tail variations"
        );
    }
}
