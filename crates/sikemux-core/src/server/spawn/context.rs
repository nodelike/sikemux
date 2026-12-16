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
const MAX_RELATED_DECISIONS: usize = 4;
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
    title: &str,
    prompt: &str,
    mut answer: Value,
) -> Value {
    let query = build_spawn_query(title, prompt);
    if query.is_empty() {
        return answer;
    }
    let (owner, project) = (core.clone(), project.to_owned());
    let found = blocking(move || {
        let project_root = owner.workspaces().project_of(Path::new(&project));
        let resolved_project = if project_root.is_empty() {
            project.as_str()
        } else {
            project_root.as_str()
        };
        let research = related_research(&owner, resolved_project, &query, MAX_RELATED_RESEARCH);
        let decisions = super::super::memory::related_for_spawn(
            &owner,
            resolved_project,
            &query,
            MAX_RELATED_DECISIONS,
        );
        Ok((research, decisions))
    })
    .await;
    if let Ok((research, decisions)) = found {
        if let Some(object) = answer.as_object_mut() {
            if !research.is_empty() {
                object.insert("relatedResearch".to_owned(), Value::Array(research));
            }
            if !decisions.is_empty() {
                object.insert("relatedDecisions".to_owned(), Value::Array(decisions));
            }
        }
    }
    answer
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

fn related_research(core: &Core, project: &str, query: &str, limit: usize) -> Vec<Value> {
    let tokens = query_tokens(query);
    if tokens.is_empty() || limit == 0 {
        return Vec::new();
    }
    let min_hits = if tokens.len() <= 2 { 1 } else { 2 };
    let repo_key = super::super::space::repo_key_for_project(core, project);
    let ns = super::super::space::Scope::Project { repo_key }.namespace();
    let Ok(docs) = core
        .mods()
        .data()
        .list(&ns, "research", None, Some(50), &|_| None)
    else {
        return Vec::new();
    };
    let mut ranked: Vec<(usize, Value)> = Vec::new();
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
