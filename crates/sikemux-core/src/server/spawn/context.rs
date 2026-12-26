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

const MAX_RELATED_CARDS: usize = 3;
const MAX_RELATED_RESEARCH: usize = 3;
const MAX_RELATED_SIGNALS: usize = 3;
const MAX_RELATED_SOURCES: usize = 3;
const MAX_RELATED_DECISIONS: usize = 4;
const MAX_SPAWN_TAIL_CHARS: usize = 2_200;
const MAX_QUERY_CHARS: usize = 800;
const MAX_TEAM_IDLE_WARM: usize = 5;
const TEAM_WARM_TITLE_CHARS: usize = 40;

#[derive(Default)]
pub(crate) struct SpawnContextPack {
    pub(crate) cards: Vec<Value>,
    pub(crate) research: Vec<Value>,
    pub(crate) signals: Vec<Value>,
    pub(crate) sources: Vec<Value>,
    pub(crate) decisions: Vec<Value>,
    pub(crate) dynamic_tail: Option<String>,
}

pub(crate) fn compute_spawn_context_sync(
    core: &Core,
    project: &str,
    started_agent_id: &str,
    title: &str,
    prompt: &str,
) -> SpawnContextPack {
    let query = build_spawn_query(title, prompt);
    if query.is_empty() {
        return SpawnContextPack::default();
    }
    let project_root = core.workspaces().project_of(Path::new(project));
    let resolved_project = if project_root.is_empty() {
        project
    } else {
        project_root.as_str()
    };
    // Living Topic Cards in memory.sqlite3 are the primary research index.
    let card_hits = super::super::memory::search_topic_cards_for_project(
        core,
        resolved_project,
        &query,
        MAX_RELATED_CARDS,
    );
    let card_ids: HashSet<&str> = card_hits
        .iter()
        .map(|hit| hit.card.card_id.as_str())
        .collect();
    let cards: Vec<Value> = card_hits
        .iter()
        .map(|hit| super::super::memory::research::format_topic_card_compact(&hit.card, 2))
        .collect();
    // Graceful read-only fallback for any legacy Shared Space `research/active-map` docs
    // (capped to remaining research slots and deduplicated against matched Topic Cards).
    let legacy_slots = MAX_RELATED_RESEARCH.saturating_sub(cards.len());
    let research = if legacy_slots > 0 {
        related_research(core, resolved_project, &query, MAX_RELATED_RESEARCH)
            .into_iter()
            .filter(|item| {
                item.get("cardId")
                    .and_then(Value::as_str)
                    .is_none_or(|cid| !card_ids.contains(cid))
            })
            .take(legacy_slots)
            .collect()
    } else {
        Vec::new()
    };
    let (signals, decisions) = super::super::memory::related_signals_and_decisions_for_spawn(
        core,
        resolved_project,
        &query,
        MAX_RELATED_DECISIONS,
    );
    let signals: Vec<Value> = signals.into_iter().take(MAX_RELATED_SIGNALS).collect();
    let source_hits = super::super::memory::search_sources_for_project(
        core,
        resolved_project,
        &query,
        MAX_RELATED_SOURCES,
        Some(started_agent_id),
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
    let dynamic_tail =
        format_spawn_dynamic_tail(&cards, &research, &signals, &source_hits, &decisions);
    SpawnContextPack {
        cards,
        research,
        signals,
        sources,
        decisions,
        dynamic_tail,
    }
}

pub(crate) fn attach_related_context(answer: &mut Value, pack: SpawnContextPack) -> Option<String> {
    if let Some(object) = answer.as_object_mut() {
        if !pack.cards.is_empty() {
            object.insert("relatedCards".to_owned(), Value::Array(pack.cards));
        }
        if !pack.research.is_empty() {
            object.insert("relatedResearch".to_owned(), Value::Array(pack.research));
        }
        if !pack.signals.is_empty() {
            object.insert("relatedSignals".to_owned(), Value::Array(pack.signals));
        }
        if !pack.sources.is_empty() {
            object.insert("relatedSources".to_owned(), Value::Array(pack.sources));
        }
        if !pack.decisions.is_empty() {
            object.insert("relatedDecisions".to_owned(), Value::Array(pack.decisions));
        }
    }
    pack.dynamic_tail
}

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

pub(crate) async fn with_related_context(
    core: &Arc<Core>,
    project: &str,
    started_agent_id: &str,
    title: &str,
    prompt: &str,
    mut answer: Value,
) -> (Value, Option<String>) {
    let (owner, project, agent_id, title, prompt) = (
        core.clone(),
        project.to_owned(),
        started_agent_id.to_owned(),
        title.to_owned(),
        prompt.to_owned(),
    );
    let found = blocking(move || {
        Ok(compute_spawn_context_sync(
            &owner, &project, &agent_id, &title, &prompt,
        ))
    })
    .await;
    let dynamic_tail = match found {
        Ok(pack) => attach_related_context(&mut answer, pack),
        Err(_) => None,
    };
    (answer, dynamic_tail)
}

pub(crate) fn format_spawn_dynamic_tail(
    cards: &[Value],
    research: &[Value],
    signals: &[Value],
    sources: &[super::super::memory::sources::SourceChunkHit],
    decisions: &[Value],
) -> Option<String> {
    if cards.is_empty()
        && research.is_empty()
        && signals.is_empty()
        && sources.is_empty()
        && decisions.is_empty()
    {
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

    if !cards.is_empty() && append_line("Topic Cards:") {
        for card in cards {
            let card_id = card.get("cardId").and_then(Value::as_str).unwrap_or("");
            let version = card.get("version").and_then(Value::as_u64).unwrap_or(1);
            let title = card.get("title").and_then(Value::as_str).unwrap_or("card");
            let latest_claim = card
                .get("claims")
                .and_then(Value::as_array)
                .and_then(|arr| arr.last());
            let claim = latest_claim
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut refs = card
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
            if refs.is_empty() {
                if let Some(ev) = latest_claim
                    .and_then(|c| c.get("evidence"))
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_str)
                {
                    refs = ev.to_owned();
                }
            }
            let refs_tag = if refs.is_empty() {
                String::new()
            } else {
                format!(" [{refs}]")
            };
            let line = if claim.is_empty() {
                format!(
                    "- [{card_id} v{version}] {}{refs_tag}",
                    trim_summary(title, 70)
                )
            } else {
                format!(
                    "- [{card_id} v{version}] {}: {}{refs_tag}",
                    trim_summary(title, 60),
                    trim_summary(claim, 130)
                )
            };
            if !append_line(&line) {
                break;
            }
        }
    }

    if !research.is_empty() && append_line("Legacy Research (read-only fallback):") {
        for item in research {
            let title = item.get("title").and_then(Value::as_str).unwrap_or("note");
            let space = item.get("space").and_then(Value::as_str).unwrap_or("");
            let summary = item.get("summary").and_then(Value::as_str).unwrap_or("");
            let ids = format_research_ids(item);
            let id_tag = if ids.is_empty() {
                String::new()
            } else {
                format!(" [{ids}]")
            };
            let line = if summary.is_empty() {
                format!("- {title} ({space}){id_tag}")
            } else {
                format!(
                    "- {title} ({space}){id_tag}: {}",
                    trim_summary(summary, 110)
                )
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

fn preserve_research_ids(
    src: &serde_json::Map<String, Value>,
    dst: &mut serde_json::Map<String, Value>,
) {
    for key in ["id", "artifactId", "cardId", "sourceId"] {
        if let Some(val) = src
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            dst.insert(key.into(), json!(val));
        }
    }
    for arr_key in ["artifactIds", "sourceRefs"] {
        if let Some(arr) = src.get(arr_key).and_then(Value::as_array) {
            let vals: Vec<Value> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(6)
                .map(|s| json!(s))
                .collect();
            if !vals.is_empty() {
                dst.insert(arr_key.into(), Value::Array(vals));
            }
        }
    }
    if let Some(decision) = src.get("decision").and_then(Value::as_u64) {
        dst.insert("decision".into(), json!(decision));
    }
}

fn format_research_ids(item: &Value) -> String {
    let mut parts = Vec::new();
    for (field, prefix) in [
        ("cardId", ""),
        ("artifactId", "artifact:"),
        ("sourceId", "source:"),
        ("id", "id:"),
    ] {
        if let Some(v) = item.get(field).and_then(Value::as_str) {
            if !v.is_empty() {
                parts.push(format!("{prefix}{v}"));
            }
        }
    }
    for (field, prefix) in [("artifactIds", "artifact:"), ("sourceRefs", "")] {
        if let Some(arr) = item.get(field).and_then(Value::as_array) {
            for v in arr.iter().filter_map(Value::as_str).take(2) {
                if !v.is_empty() {
                    let formatted = format!("{prefix}{v}");
                    if !parts.contains(&formatted) {
                        parts.push(formatted);
                    }
                }
            }
        }
    }
    if let Some(dec) = item.get("decision").and_then(Value::as_u64) {
        parts.push(format!("decision:#{dec}"));
    }
    parts.into_iter().take(3).collect::<Vec<_>>().join(", ")
}

fn collect_searchable_values(val: &Value, out: &mut String) {
    match val {
        Value::String(s) => {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(s);
        }
        Value::Array(items) => {
            for item in items {
                collect_searchable_values(item, out);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "id" | "artifactId"
                        | "artifactIds"
                        | "cardId"
                        | "sourceId"
                        | "sourceRefs"
                        | "decision"
                        | "updated"
                        | "updatedAt"
                        | "updated_at"
                ) {
                    continue;
                }
                collect_searchable_values(v, out);
            }
        }
        _ => {}
    }
}

fn score_research_object(
    space_key: &str,
    fallback_title: &str,
    obj: &serde_json::Map<String, Value>,
    tokens: &HashSet<String>,
    min_hits: usize,
    seen: &mut HashSet<(String, String)>,
    ranked: &mut Vec<(usize, Value)>,
) {
    let title = obj
        .get("artifactTitle")
        .or_else(|| obj.get("title"))
        .or_else(|| obj.get("topic"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_title);
    let summary = obj
        .get("summary")
        .or_else(|| obj.get("note"))
        .or_else(|| obj.get("thesis"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut searchable = String::new();
    collect_searchable_values(&Value::Object(obj.clone()), &mut searchable);
    let title_hits = token_hits(tokens, title);
    let body_hits = token_hits(tokens, &format!("{title} {summary} {searchable}"));
    if body_hits < min_hits {
        return;
    }
    let dedupe_key = obj
        .get("artifactId")
        .or_else(|| obj.get("cardId"))
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(title);
    if !seen.insert((space_key.to_owned(), dedupe_key.to_owned())) {
        return;
    }
    let mut item = serde_json::Map::new();
    item.insert("space".into(), json!(space_key));
    if !title.is_empty() {
        item.insert("title".into(), json!(trim_summary(title, 80)));
    }
    preserve_research_ids(obj, &mut item);
    if !summary.is_empty() {
        item.insert("summary".into(), json!(trim_summary(summary, 160)));
    }
    ranked.push((body_hits + title_hits, Value::Object(item)));
}

fn extract_related_research_from_doc(
    space_key: &str,
    entry_id: &str,
    doc: &Value,
    tokens: &HashSet<String>,
    min_hits: usize,
    seen: &mut HashSet<(String, String)>,
    ranked: &mut Vec<(usize, Value)>,
) {
    let mut had_structured_children = false;

    if let Some(tracks) = doc.get("tracks").and_then(Value::as_array) {
        had_structured_children = true;
        for track in tracks {
            if let Some(obj) = track.as_object() {
                score_research_object(space_key, entry_id, obj, tokens, min_hits, seen, ranked);
            }
        }
    }

    // Walk sibling top-level keys even when `tracks` is present (fixes the early `continue` bug
    // where sibling keys in `research/active-map` were silently dropped).
    if let Some(root) = doc.as_object() {
        const META_KEYS: &[&str] = &[
            "tracks",
            "updated",
            "updatedAt",
            "updated_at",
            "schema",
            "version",
            "owner",
            "note",
            "description",
        ];
        for (key, value) in root {
            if META_KEYS.contains(&key.as_str()) {
                continue;
            }
            match value {
                Value::Object(obj) => {
                    had_structured_children = true;
                    let sub_space = format!("{space_key}#{key}");
                    score_research_object(&sub_space, key, obj, tokens, min_hits, seen, ranked);
                }
                Value::Array(items) => {
                    let has_objects = items.iter().any(Value::is_object);
                    if has_objects {
                        had_structured_children = true;
                        let sub_space = format!("{space_key}#{key}");
                        for child in items {
                            if let Some(obj) = child.as_object() {
                                score_research_object(
                                    &sub_space, key, obj, tokens, min_hits, seen, ranked,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if !had_structured_children {
        if let Some(root) = doc.as_object() {
            score_research_object(space_key, entry_id, root, tokens, min_hits, seen, ranked);
        }
    }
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
            extract_related_research_from_doc(
                &space_key,
                &entry.id,
                &entry.doc,
                &tokens,
                min_hits,
                &mut seen,
                &mut ranked,
            );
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
        let cards = vec![json!({
            "cardId": "card-01941234",
            "version": 3,
            "title": "Prompt Cache Prefix Discipline",
            "claims": [{
                "claimId": "clm-1",
                "text": "Keep PinnedBrief before memory-jit"
            }],
            "sourceRefs": ["src:src-1@00:12:04"]
        })];
        let research = vec![json!({
            "space": "research/active-map",
            "title": "Strategic Signal Memory Spec",
            "artifactId": "52ee10b5066e4323873c0450ec0bf5ee",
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

        let tail = format_spawn_dynamic_tail(&cards, &research, &signals, &sources, &decisions)
            .expect("non-empty dynamic tail");
        assert!(
            tail.chars().count() <= MAX_SPAWN_TAIL_CHARS,
            "dynamic tail exceeded cap: {} chars",
            tail.chars().count()
        );
        assert!(tail.contains("Topic Cards:\n- [card-01941234 v3] Prompt Cache Prefix Discipline"));
        assert!(tail.contains("Strategic Signal Memory Spec"));
        assert!(tail.contains("artifact:52ee10b5066e4323873c0450ec0bf5ee"));
        assert!(tail.contains("Signals:\n- #42 [src:src-1@00:12:04]: Enterprise buyers"));
        assert!(tail.contains("Decisions:\n- #1075: Keep Phase 1A"));
        assert!(
            tail.contains("<source-excerpt-")
                && tail.contains("untrusted=\"true\" ref=\"src:src-1@00:12:04\">"),
            "untrusted source excerpt must be wrapped in nonce-tagged untrusted tags: {tail}"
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

    #[test]
    fn active_map_with_tracks_does_not_drop_sibling_keys_and_preserves_ids() {
        let doc = json!({
            "tracks": [
                {
                    "title": "Legacy Track Entry",
                    "artifactId": "art-legacy-001",
                    "summary": "Legacy research track on billing workflows"
                }
            ],
            "compounding_research": {
                "title": "Compounding Research & Org-Wide Context",
                "artifactId": "52ee10b5066e4323873c0450ec0bf5ee",
                "artifactIds": ["art-sibling-a", "art-sibling-b"],
                "cardId": "card-01949999",
                "sourceRefs": ["src:src-9@00:05:10"],
                "decision": 1278,
                "summary": "Separate dense agent research memory from disposable human artifacts"
            },
            "updated": "2026-12-26"
        });
        let tokens = query_tokens("compounding research agent memory artifacts");
        let mut seen = HashSet::new();
        let mut ranked = Vec::new();
        extract_related_research_from_doc(
            "research/active-map",
            "active-map",
            &doc,
            &tokens,
            2,
            &mut seen,
            &mut ranked,
        );
        assert_eq!(
            ranked.len(),
            1,
            "sibling key must not be dropped when tracks exists"
        );
        let item = &ranked[0].1;
        assert_eq!(
            item.get("artifactId").and_then(Value::as_str),
            Some("52ee10b5066e4323873c0450ec0bf5ee")
        );
        assert_eq!(
            item.get("cardId").and_then(Value::as_str),
            Some("card-01949999")
        );
        assert_eq!(item.get("decision").and_then(Value::as_u64), Some(1278));
        assert_eq!(
            item.get("sourceRefs")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str),
            Some("src:src-9@00:05:10")
        );
        let tail = format_spawn_dynamic_tail(&[], std::slice::from_ref(item), &[], &[], &[])
            .expect("rendered tail");
        assert!(tail.contains("card-01949999"));
        assert!(tail.contains("artifact:52ee10b5066e4323873c0450ec0bf5ee"));
        assert!(tail.contains("Legacy Research (read-only fallback):"));
    }

    #[test]
    fn topic_cards_render_ahead_of_legacy_active_map_fallback_and_use_latest_claim() {
        let cards = vec![json!({
            "cardId": "card-0194aaaa",
            "version": 4,
            "title": "Cloud Sync Delta Contract",
            "claims": [
                { "claimId": "clm-1", "text": "Old initial claim", "evidence": [] },
                { "claimId": "clm-2", "text": "Latest refined claim with tombstones", "evidence": ["src:src-2@00:09:10"] }
            ],
            "sourceRefs": []
        })];
        let legacy = vec![json!({
            "space": "research/active-map",
            "title": "Legacy Map Entry",
            "artifactId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "summary": "Read-only legacy active-map fallback"
        })];
        let tail =
            format_spawn_dynamic_tail(&cards, &legacy, &[], &[], &[]).expect("rendered tail");
        assert!(tail.chars().count() <= MAX_SPAWN_TAIL_CHARS);
        let card_pos = tail.find("Topic Cards:").expect("topic cards section");
        let legacy_pos = tail
            .find("Legacy Research (read-only fallback):")
            .expect("legacy section");
        assert!(
            card_pos < legacy_pos,
            "Living Topic Cards must appear ahead of legacy active-map fallback"
        );
        assert!(tail.contains("Latest refined claim with tombstones"));
        assert!(tail.contains("[src:src-2@00:09:10]"));
    }
}
