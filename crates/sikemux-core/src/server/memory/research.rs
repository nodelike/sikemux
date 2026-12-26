//! Agent Research Tools (`research_ingest`, `research_read`, `research_query`, `research_patch`)
//! over `memory.sqlite3` v3 (`sources`, `source_chunks`, `source_chunks_fts`, `entries` with
//! `kind = 'topic_card'`, `entries_fts`, `memory_edges`).
//!
//! Cloud-ready invariants:
//! - Globally unique IDs (`src-<uuidv7>`, `card-<uuidv7>`, `clm-<uuidv7>`, `op-<uuidv7>`, `edge-<uuidv7>`).
//! - Logical `project_key` / `store_key` / `org_id` (zero host-local path dependencies).
//! - Sync-ready revision metadata (`version`, `updated_at_ms`, `origin_host_id`, `applied_op_ids`).
//! - Content-addressed compressed payloads (`content_sha256` + zstd in `sources`).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use uuid::Uuid;

use super::dream::store::{
    insert_edge, org_id_for_store_key, verify_org_partition, EdgeRelation, MemoryEdge,
};
use super::index::build_fts_query;
use super::person::run;
use super::sources::{
    ingest_source, read_source_window, resolve_project_source_scopes, search_source_chunks,
    IngestSourceRequest, TrustClass,
};
use super::{PERSONAL, SPACE_PREFIX};
use crate::cli::protocol::HarnessRequest;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::space::taint::WriteTarget;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

pub(crate) const TOPIC_CARD_KIND: &str = "topic_card";
const MAX_APPLIED_OPS: usize = 256;
const MAX_CLAIMS: usize = 64;
const MAX_TRIGGERS: usize = 32;
const MAX_CONSTRAINTS: usize = 32;
const MAX_DEAD_ENDS: usize = 32;
const MAX_SOURCE_REFS: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ClaimStatus {
    #[default]
    Active,
    Superseded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopicClaim {
    pub(crate) claim_id: String,
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) evidence: Vec<String>,
    #[serde(default)]
    pub(crate) status: ClaimStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) superseded_by: Option<String>,
    pub(crate) updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) origin_host_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopicDeadEnd {
    pub(crate) approach: String,
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) evidence: Vec<String>,
    pub(crate) recorded_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopicCard {
    pub(crate) card_id: String,
    pub(crate) topic_key: String,
    pub(crate) title: String,
    pub(crate) store_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) project_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) org_id: Option<String>,
    #[serde(default)]
    pub(crate) plain_triggers: Vec<String>,
    #[serde(default)]
    pub(crate) claims: Vec<TopicClaim>,
    #[serde(default)]
    pub(crate) constraints: Vec<String>,
    #[serde(default)]
    pub(crate) rejected_dead_ends: Vec<TopicDeadEnd>,
    #[serde(default)]
    pub(crate) source_refs: Vec<String>,
    pub(crate) version: u64,
    pub(crate) created_at_ms: u64,
    pub(crate) updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) deleted_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) actor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) origin_host_id: Option<String>,
    #[serde(default)]
    pub(crate) applied_op_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TopicCardHit {
    pub(crate) card: TopicCard,
    pub(crate) score: f64,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ResearchScope {
    #[default]
    Project,
    Space,
    Personal,
    Org,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum QueryScope {
    #[default]
    All,
    Project,
    Space,
    Personal,
    Org,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum QueryKind {
    #[default]
    All,
    Cards,
    Sources,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IngestParams {
    title: String,
    text: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    trust_class: Option<TrustClass>,
    #[serde(default)]
    scope: ResearchScope,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    canonical_url: Option<String>,
    #[serde(default)]
    published_at: Option<u64>,
    #[serde(default)]
    topics: Vec<String>,
    #[serde(default)]
    metadata: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadParams {
    #[serde(default)]
    source_ref: Option<String>,
    #[serde(default)]
    source_id: Option<String>,
    #[serde(default)]
    anchor: Option<String>,
    #[serde(default)]
    chunk_index: Option<usize>,
    #[serde(default)]
    char_offset: Option<usize>,
    #[serde(default)]
    window_chars: Option<usize>,
    #[serde(default)]
    scope: Option<ResearchScope>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QueryParams {
    query: String,
    #[serde(default)]
    kind: QueryKind,
    #[serde(default)]
    scope: QueryScope,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PatchClaimInput {
    #[serde(default)]
    pub(crate) claim_id: Option<String>,
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) evidence: Vec<String>,
    #[serde(default)]
    pub(crate) status: Option<ClaimStatus>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PatchDeadEndInput {
    pub(crate) approach: String,
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) evidence: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchParams {
    #[serde(default)]
    card_id: Option<String>,
    #[serde(default)]
    topic_key: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    scope: ResearchScope,
    #[serde(default)]
    plain_triggers: Vec<String>,
    #[serde(default)]
    claims: Vec<PatchClaimInput>,
    #[serde(default)]
    constraints: Vec<String>,
    #[serde(default)]
    rejected_dead_ends: Vec<PatchDeadEndInput>,
    #[serde(default)]
    source_refs: Vec<String>,
    #[serde(default)]
    retire: bool,
    #[serde(default)]
    op_id: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct PatchCardRequest {
    pub(crate) store_key: String,
    pub(crate) project_key: Option<String>,
    pub(crate) org_id: Option<String>,
    pub(crate) card_id: Option<String>,
    pub(crate) topic_key: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) plain_triggers: Vec<String>,
    pub(crate) claims: Vec<PatchClaimInput>,
    pub(crate) constraints: Vec<String>,
    pub(crate) rejected_dead_ends: Vec<PatchDeadEndInput>,
    pub(crate) source_refs: Vec<String>,
    pub(crate) retire: bool,
    pub(crate) op_id: Option<String>,
    pub(crate) origin_host_id: Option<String>,
    pub(crate) created_by: String,
}

#[derive(Clone, Debug)]
pub(crate) struct PatchCardResult {
    pub(crate) card: TopicCard,
    pub(crate) created: bool,
    pub(crate) idempotent_replay: bool,
    pub(crate) op_id: String,
}

/// Deterministic 63-bit row key derived from a globally unique ID. Used only for SQLite's
/// `(key, kind, id, nth)` / `memory_edges.(from_id, to_id)` integer columns — never exposed
/// externally as a canonical identifier.
pub(crate) fn stable_row_id(global_id: &str) -> u64 {
    let mut hasher = Sha256::new();
    hasher.update(global_id.as_bytes());
    let digest = hasher.finalize();
    let bytes: [u8; 8] = digest
        .get(..8)
        .and_then(|slice| slice.try_into().ok())
        .unwrap_or_default();
    let raw = u64::from_be_bytes(bytes);
    let positive = raw & 0x7FFF_FFFF_FFFF_FFFF;
    if positive == 0 {
        1
    } else {
        positive
    }
}

pub(crate) fn normalize_topic_key(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if matches!(ch, '-' | '_' | ' ' | '/' | '.' | ':') && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    trimmed.chars().take(96).collect()
}

pub(crate) fn parse_source_ref(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix("src:").unwrap_or(trimmed);
    if let Some((id, anchor)) = stripped.split_once('@') {
        let anchor = anchor.trim();
        (
            id.trim().to_owned(),
            (!anchor.is_empty()).then(|| anchor.to_owned()),
        )
    } else {
        (stripped.trim().to_owned(), None)
    }
}

fn clean_strings(items: &[String], max_items: usize, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in items {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let clipped: String = trimmed.chars().take(max_chars).collect();
        let key = clipped.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(clipped);
            if out.len() >= max_items {
                break;
            }
        }
    }
    out
}

fn push_unique_ci(dst: &mut Vec<String>, items: &[String], max_items: usize, max_chars: usize) {
    let mut seen: HashSet<String> = dst.iter().map(|s| s.to_ascii_lowercase()).collect();
    for raw in items {
        if dst.len() >= max_items {
            break;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let clipped: String = trimmed.chars().take(max_chars).collect();
        let key = clipped.to_ascii_lowercase();
        if seen.insert(key) {
            dst.push(clipped);
        }
    }
}

fn card_fts_fields(card: &TopicCard) -> (String, String, String) {
    let mut text_parts = Vec::new();
    text_parts.push(card.topic_key.clone());
    text_parts.push(card.title.clone());
    for claim in &card.claims {
        if claim.status == ClaimStatus::Active {
            text_parts.push(claim.text.clone());
        }
    }
    for constraint in &card.constraints {
        text_parts.push(constraint.clone());
    }
    let mut why_parts = Vec::new();
    for dead in &card.rejected_dead_ends {
        text_parts.push(dead.approach.clone());
        why_parts.push(dead.reason.clone());
    }
    let about = card.plain_triggers.join(" ");
    (text_parts.join(" "), about, why_parts.join(" "))
}

struct CallerScopeContext {
    store_key: String,
    org_id: Option<String>,
    project_key: Option<String>,
    caller_space_id: Option<String>,
    caller_org_id: Option<String>,
}

fn resolve_caller_context(
    core: &Core,
    project: &str,
    scope: ResearchScope,
) -> Result<CallerScopeContext, String> {
    let space = core.workspaces().space_of_path(Path::new(project));
    let caller_space_id = space.as_ref().map(|s| s.id.clone());
    let space_org = space.as_ref().and_then(|s| s.org_id.clone());
    let project_key = Some(crate::server::space::repo_key_for_project(core, project));
    let state = core.memory().state.locked();

    let (store_key, org_id) = match scope {
        ResearchScope::Personal => (PERSONAL.to_owned(), None),
        ResearchScope::Space => {
            let sk = state
                .space_key_of(project)
                .ok_or_else(|| "this project does not belong to a Space".to_owned())?;
            (sk, space_org.clone())
        }
        ResearchScope::Org => {
            if let Some(shared) = state.org_shared(project).first() {
                (shared.key(), Some(shared.org.clone()))
            } else if let Some(wide) = state.wide_shared(project).first() {
                (wide.key(), Some(wide.org.clone()))
            } else if let Some(org) = space_org.as_deref() {
                (format!("org:{org}:wide"), Some(org.to_owned()))
            } else {
                return Err("this project is not connected to a shared organization".to_owned());
            }
        }
        ResearchScope::Project => {
            let sk = state.key_of(project);
            let org = space_org.clone().or_else(|| {
                state
                    .org_shared(project)
                    .first()
                    .map(|entry| entry.org.clone())
            });
            (sk, org)
        }
    };
    let caller_org_id = space_org.or_else(|| {
        state
            .org_shared(project)
            .first()
            .map(|entry| entry.org.clone())
    });
    Ok(CallerScopeContext {
        store_key,
        org_id,
        project_key,
        caller_space_id,
        caller_org_id,
    })
}

fn write_target_for_store<'a>(store_key: &'a str, org_id: Option<&'a str>) -> WriteTarget<'a> {
    if store_key == PERSONAL {
        WriteTarget::Personal
    } else if let Some(space_id) = store_key.strip_prefix(SPACE_PREFIX) {
        WriteTarget::Space { space_id, org_id }
    } else if let Some(org) = store_key
        .strip_prefix("org:")
        .and_then(|rest| rest.split(':').next())
        .filter(|org| !org.is_empty())
    {
        WriteTarget::Org { org_id: org }
    } else {
        WriteTarget::Project { org_id }
    }
}

fn scopes_for_query(
    core: &Core,
    project: &str,
    scope: QueryScope,
) -> Vec<(String, Option<String>)> {
    let all = resolve_project_source_scopes(core, project);
    match scope {
        QueryScope::All => all,
        QueryScope::Personal => all.into_iter().filter(|(sk, _)| sk == PERSONAL).collect(),
        QueryScope::Space => all
            .into_iter()
            .filter(|(sk, _)| sk.starts_with(SPACE_PREFIX))
            .collect(),
        QueryScope::Org => all
            .into_iter()
            .filter(|(sk, org)| sk.starts_with("org:") || org.is_some())
            .collect(),
        QueryScope::Project => {
            let state = core.memory().state.locked();
            let key = state.key_of(project);
            all.into_iter().filter(|(sk, _)| sk == &key).collect()
        }
    }
}

pub(crate) fn load_topic_card_by_id_conn(
    conn: &Connection,
    card_id: &str,
    store_keys: &[String],
) -> Result<Option<TopicCard>, String> {
    let row_id = stable_row_id(card_id) as i64;
    let body: Option<String> = if store_keys.is_empty() {
        conn.query_row(
            "SELECT body FROM entries
             WHERE kind = ?1 AND id = ?2
             LIMIT 1",
            params![TOPIC_CARD_KIND, row_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("failed to load topic card `{card_id}`: {e}"))?
    } else {
        let places = vec!["?"; store_keys.len()].join(", ");
        let sql = format!(
            "SELECT body FROM entries
             WHERE kind = ? AND id = ? AND key IN ({places})
             LIMIT 1"
        );
        let mut values: Vec<rusqlite::types::Value> = Vec::with_capacity(2 + store_keys.len());
        values.push(TOPIC_CARD_KIND.to_owned().into());
        values.push(row_id.into());
        for sk in store_keys {
            values.push(sk.clone().into());
        }
        conn.query_row(&sql, params_from_iter(values), |row| row.get(0))
            .optional()
            .map_err(|e| format!("failed to load topic card `{card_id}`: {e}"))?
    };
    let Some(raw) = body else {
        return Ok(None);
    };
    let card: TopicCard =
        serde_json::from_str(&raw).map_err(|e| format!("corrupt topic card `{card_id}`: {e}"))?;
    if card.card_id != card_id {
        return Ok(None);
    }
    Ok(Some(card))
}

pub(crate) fn load_topic_card_by_topic_key_conn(
    conn: &Connection,
    store_key: &str,
    topic_key: &str,
) -> Result<Option<TopicCard>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT body FROM entries
             WHERE key = ?1 AND kind = ?2
             ORDER BY rowid DESC",
        )
        .map_err(|e| format!("failed to query topic cards: {e}"))?;
    let rows = stmt
        .query_map(params![store_key, TOPIC_CARD_KIND], |row| {
            row.get::<_, String>(0)
        })
        .map_err(|e| format!("failed to read topic cards: {e}"))?;
    for row in rows {
        let raw = row.map_err(|e| format!("failed to read topic card row: {e}"))?;
        if let Ok(card) = serde_json::from_str::<TopicCard>(&raw) {
            if card.topic_key == topic_key {
                return Ok(Some(card));
            }
        }
    }
    Ok(None)
}

pub(crate) fn upsert_topic_card_conn(
    conn: &mut Connection,
    req: &PatchCardRequest,
    now_ms: u64,
) -> Result<PatchCardResult, String> {
    let store_key = req.store_key.trim();
    if store_key.is_empty() {
        return Err("store_key is required".to_owned());
    }
    if store_key.starts_with("org:") {
        verify_org_partition(store_key, req.org_id.as_deref())?;
    }

    let existing = if let Some(cid) = req
        .card_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        load_topic_card_by_id_conn(conn, cid, &[store_key.to_owned()])?
            .ok_or_else(|| format!("topic card `{cid}` not found in scope `{store_key}`"))?
            .into()
    } else if let Some(raw_key) = req
        .topic_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let norm_key = normalize_topic_key(raw_key);
        if norm_key.is_empty() {
            return Err("topicKey must contain at least one alphanumeric character".to_owned());
        }
        load_topic_card_by_topic_key_conn(conn, store_key, &norm_key)?
    } else {
        return Err("either cardId or topicKey is required".to_owned());
    };

    let op_id = req
        .op_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("op-{}", Uuid::now_v7()));

    if let Some(card) = existing.as_ref() {
        if card.org_id.as_deref() != req.org_id.as_deref() {
            return Err("org boundary violation: topic card belongs to a different org".to_owned());
        }
        if card.applied_op_ids.iter().any(|seen| seen == &op_id) {
            return Ok(PatchCardResult {
                card: card.clone(),
                created: false,
                idempotent_replay: true,
                op_id,
            });
        }
    }

    let (mut card, created) = match existing {
        Some(mut card) => {
            if let Some(title) = req
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                card.title = title.chars().take(160).collect();
            }
            if let Some(raw_key) = req
                .topic_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let norm = normalize_topic_key(raw_key);
                if !norm.is_empty() {
                    card.topic_key = norm;
                }
            }
            (card, false)
        }
        None => {
            let raw_key = req
                .topic_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "topicKey is required when creating a new topic card".to_owned())?;
            let topic_key = normalize_topic_key(raw_key);
            if topic_key.is_empty() {
                return Err("topicKey must contain at least one alphanumeric character".to_owned());
            }
            let title = req
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(raw_key)
                .chars()
                .take(160)
                .collect();
            (
                TopicCard {
                    card_id: format!("card-{}", Uuid::now_v7()),
                    topic_key,
                    title,
                    store_key: store_key.to_owned(),
                    project_key: req.project_key.clone(),
                    org_id: req.org_id.clone(),
                    plain_triggers: Vec::new(),
                    claims: Vec::new(),
                    constraints: Vec::new(),
                    rejected_dead_ends: Vec::new(),
                    source_refs: Vec::new(),
                    version: 0,
                    created_at_ms: now_ms,
                    updated_at_ms: now_ms,
                    deleted_at_ms: None,
                    actor_id: Some(req.created_by.clone()),
                    origin_host_id: req.origin_host_id.clone(),
                    applied_op_ids: Vec::new(),
                },
                true,
            )
        }
    };

    push_unique_ci(
        &mut card.plain_triggers,
        &req.plain_triggers,
        MAX_TRIGGERS,
        120,
    );
    push_unique_ci(
        &mut card.constraints,
        &req.constraints,
        MAX_CONSTRAINTS,
        240,
    );

    let mut newly_linked_sources = Vec::new();
    for raw_ref in &req.source_refs {
        let trimmed = raw_ref.trim();
        if trimmed.is_empty() || card.source_refs.len() >= MAX_SOURCE_REFS {
            continue;
        }
        if !card.source_refs.iter().any(|existing| existing == trimmed) {
            card.source_refs.push(trimmed.to_owned());
            newly_linked_sources.push(trimmed.to_owned());
        }
    }

    for input in &req.claims {
        let text = input.text.trim();
        if text.is_empty() {
            continue;
        }
        let evidence = clean_strings(&input.evidence, 16, 200);
        for ev in &evidence {
            if ev.starts_with("src:")
                && card.source_refs.len() < MAX_SOURCE_REFS
                && !card.source_refs.iter().any(|s| s == ev)
            {
                card.source_refs.push(ev.clone());
                newly_linked_sources.push(ev.clone());
            }
        }
        if let Some(cid) = input
            .claim_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(existing_claim) = card.claims.iter_mut().find(|c| c.claim_id == cid) {
                existing_claim.text = text.chars().take(500).collect();
                push_unique_ci(&mut existing_claim.evidence, &evidence, 16, 200);
                if let Some(status) = input.status {
                    existing_claim.status = status;
                }
                existing_claim.updated_at_ms = now_ms;
                existing_claim.origin_host_id = req.origin_host_id.clone();
                continue;
            }
        }
        if card.claims.len() < MAX_CLAIMS {
            card.claims.push(TopicClaim {
                claim_id: format!("clm-{}", Uuid::now_v7()),
                text: text.chars().take(500).collect(),
                evidence,
                status: input.status.unwrap_or(ClaimStatus::Active),
                superseded_by: None,
                updated_at_ms: now_ms,
                origin_host_id: req.origin_host_id.clone(),
            });
        }
    }

    for dead in &req.rejected_dead_ends {
        let approach = dead.approach.trim();
        let reason = dead.reason.trim();
        if approach.is_empty()
            || reason.is_empty()
            || card.rejected_dead_ends.len() >= MAX_DEAD_ENDS
        {
            continue;
        }
        if card
            .rejected_dead_ends
            .iter()
            .any(|existing| existing.approach.eq_ignore_ascii_case(approach))
        {
            continue;
        }
        let evidence = clean_strings(&dead.evidence, 8, 200);
        card.rejected_dead_ends.push(TopicDeadEnd {
            approach: approach.chars().take(200).collect(),
            reason: reason.chars().take(360).collect(),
            evidence,
            recorded_at_ms: now_ms,
        });
    }

    if req.retire {
        card.deleted_at_ms = Some(now_ms);
    }
    card.version = card.version.saturating_add(1);
    card.updated_at_ms = now_ms;
    card.actor_id = Some(req.created_by.clone());
    card.origin_host_id = req.origin_host_id.clone();
    card.applied_op_ids.push(op_id.clone());
    if card.applied_op_ids.len() > MAX_APPLIED_OPS {
        let drop_n = card.applied_op_ids.len() - MAX_APPLIED_OPS;
        card.applied_op_ids.drain(0..drop_n);
    }

    let body_json =
        serde_json::to_string(&card).map_err(|e| format!("failed to serialize topic card: {e}"))?;
    let source_refs_json = (!card.source_refs.is_empty())
        .then(|| serde_json::to_string(&card.source_refs).ok())
        .flatten();
    let mut topics_for_col = vec![card.topic_key.clone()];
    for trigger in &card.plain_triggers {
        if !topics_for_col
            .iter()
            .any(|t| t.eq_ignore_ascii_case(trigger))
        {
            topics_for_col.push(trigger.clone());
        }
    }
    let topics_json = serde_json::to_string(&topics_for_col).ok();
    let row_key_id = stable_row_id(&card.card_id) as i64;
    let (fts_text, fts_about, fts_why) = card_fts_fields(&card);
    let deleted_at_ms = card.deleted_at_ms.map(|ts| ts as i64);
    let updated_at_ms = card.updated_at_ms as i64;

    let tx = conn
        .transaction()
        .map_err(|e| format!("failed to start topic card tx: {e}"))?;
    let rowid: i64 = tx
        .query_row(
            "INSERT INTO entries (
                key, kind, id, nth, pos, body, deleted_at_ms, updated_at_ms,
                entry_subtype, source_refs_json, topics_json
             ) VALUES (?1, ?2, ?3, 0, 0, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (key, kind, id, nth) DO UPDATE SET
                body = excluded.body,
                deleted_at_ms = excluded.deleted_at_ms,
                updated_at_ms = excluded.updated_at_ms,
                entry_subtype = excluded.entry_subtype,
                source_refs_json = excluded.source_refs_json,
                topics_json = excluded.topics_json
             RETURNING rowid",
            params![
                store_key,
                TOPIC_CARD_KIND,
                row_key_id,
                body_json,
                deleted_at_ms,
                updated_at_ms,
                TOPIC_CARD_KIND,
                source_refs_json,
                topics_json,
            ],
            |row| row.get(0),
        )
        .map_err(|e| format!("failed to persist topic card: {e}"))?;

    tx.execute("DELETE FROM entries_fts WHERE rowid = ?1", [rowid])
        .map_err(|e| format!("failed to clear topic card fts: {e}"))?;
    if card.deleted_at_ms.is_none() {
        tx.execute(
            "INSERT INTO entries_fts (rowid, text, about, why) VALUES (?1, ?2, ?3, ?4)",
            params![rowid, fts_text, fts_about, fts_why],
        )
        .map_err(|e| format!("failed to index topic card fts: {e}"))?;
    }

    let edge_org = org_id_for_store_key(store_key).or_else(|| req.org_id.clone());
    for source_ref in &newly_linked_sources {
        let (src_id, _) = parse_source_ref(source_ref);
        if src_id.is_empty() {
            continue;
        }
        let reason = json!({
            "fromRef": card.card_id,
            "toRef": source_ref,
            "opId": op_id,
            "originHostId": req.origin_host_id,
        })
        .to_string();
        let edge = MemoryEdge {
            edge_id: format!("edge-{}", Uuid::now_v7()),
            store_key: store_key.to_owned(),
            org_id: edge_org.clone(),
            from_kind: TOPIC_CARD_KIND.to_owned(),
            from_id: stable_row_id(&card.card_id),
            to_kind: "source".to_owned(),
            to_id: stable_row_id(&src_id),
            relation: EdgeRelation::DerivedFrom,
            valid_at: now_ms,
            invalid_at: None,
            reason: Some(reason),
            created_by: req.created_by.clone(),
        };
        insert_edge(&tx, &edge).map_err(|e| format!("failed to record topic card edge: {e}"))?;
    }

    tx.commit()
        .map_err(|e| format!("failed to commit topic card: {e}"))?;

    Ok(PatchCardResult {
        card,
        created,
        idempotent_replay: false,
        op_id,
    })
}

/// Fast (<10 ms) FTS5/BM25 search across Living Topic Cards (`entries.kind = 'topic_card'`)
/// with 2.0x BM25 boost on `plain_triggers` (`about` column) and strict scope/org isolation.
pub(crate) fn search_topic_cards_scoped_conn(
    conn: &Connection,
    scopes: &[(String, Option<String>)],
    query: &str,
    limit: usize,
) -> Result<Vec<TopicCardHit>, String> {
    let Some(fts) = build_fts_query(query) else {
        return Ok(Vec::new());
    };
    let mut keys: Vec<(&str, Option<&str>)> = Vec::new();
    for (sk, org) in scopes {
        let sk = sk.trim();
        if sk.is_empty() {
            continue;
        }
        if sk.starts_with("org:") {
            verify_org_partition(sk, org.as_deref())?;
        }
        let pair = (sk, org.as_deref());
        if !keys.contains(&pair) {
            keys.push(pair);
        }
    }
    if keys.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let scope_map: HashMap<&str, Option<&str>> = keys.iter().copied().collect();
    let places = vec!["?"; keys.len()].join(", ");
    let sql = format!(
        "SELECT e.key, e.body, -bm25(entries_fts, 1.0, 2.0, 0.6) AS score
         FROM entries_fts
         JOIN entries e ON e.rowid = entries_fts.rowid
         WHERE entries_fts MATCH ?
           AND e.kind = ?
           AND e.key IN ({places})
         ORDER BY score DESC
         LIMIT ?"
    );
    let mut values: Vec<rusqlite::types::Value> = Vec::with_capacity(3 + keys.len());
    values.push(fts.into());
    values.push(TOPIC_CARD_KIND.to_owned().into());
    for (sk, _) in &keys {
        values.push((*sk).to_owned().into());
    }
    values.push((limit.clamp(1, 50) as i64).into());

    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("failed to prepare topic card search: {e}"))?;
    let rows = stmt
        .query_map(params_from_iter(values), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, f64>(2)?,
            ))
        })
        .map_err(|e| format!("failed to query topic cards: {e}"))?;

    let mut hits = Vec::new();
    let mut seen_ids = HashSet::new();
    for row in rows {
        let (store_key, body, raw_score) =
            row.map_err(|e| format!("failed to read topic card search row: {e}"))?;
        let Ok(card) = serde_json::from_str::<TopicCard>(&body) else {
            continue;
        };
        if card.deleted_at_ms.is_some() {
            continue;
        }
        let expected_org = scope_map.get(store_key.as_str()).copied().flatten();
        if card.org_id.as_deref() != expected_org {
            continue;
        }
        if seen_ids.insert(card.card_id.clone()) {
            hits.push(TopicCardHit {
                card,
                score: raw_score.max(0.0),
            });
        }
    }
    Ok(hits)
}

pub(crate) fn search_topic_cards_for_project(
    core: &Core,
    project: &str,
    query: &str,
    limit: usize,
) -> Vec<TopicCardHit> {
    let scopes = resolve_project_source_scopes(core, project);
    if scopes.is_empty() {
        return Vec::new();
    }
    let db = core.memory().db.locked();
    search_topic_cards_scoped_conn(db.connection(), &scopes, query, limit).unwrap_or_default()
}

pub(crate) fn format_topic_card_compact(card: &TopicCard, max_claims: usize) -> Value {
    let active_claims: Vec<Value> = card
        .claims
        .iter()
        .filter(|c| c.status == ClaimStatus::Active)
        .take(max_claims)
        .map(|c| {
            json!({
                "claimId": c.claim_id,
                "text": c.text,
                "evidence": c.evidence,
            })
        })
        .collect();
    json!({
        "cardId": card.card_id,
        "topicKey": card.topic_key,
        "title": card.title,
        "version": card.version,
        "plainTriggers": card.plain_triggers,
        "claims": active_claims,
        "constraints": card.constraints,
        "rejectedDeadEnds": card.rejected_dead_ends,
        "sourceRefs": card.source_refs,
        "projectKey": card.project_key,
        "updatedAtMs": card.updated_at_ms,
        "deletedAtMs": card.deleted_at_ms,
        "actorId": card.actor_id,
        "originHostId": card.origin_host_id,
    })
}

/// `research_ingest`: save raw primary source (transcript, web doc, audit, note) into
/// `memory.sqlite3` v3 (`sources` + `source_chunks` + `source_chunks_fts`), zstd-compressed
/// and content-hashed by SHA-256 with trust class and logical project identity.
pub(crate) async fn tool_ingest(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "research_ingest")?;
    let input: IngestParams =
        serde_json::from_value(request.params.clone()).map_err(|e| e.to_string())?;
    let project = crate::server::caller::project_of(core, request);
    let core = core.clone();
    run(move || {
        let CallerScopeContext {
            store_key,
            org_id,
            project_key,
            caller_space_id,
            caller_org_id,
        } = resolve_caller_context(&core, &project, input.scope)?;
        let origin_host_id = core.remote().core_id();
        let now = epoch_ms();
        let mut metadata = match input.metadata {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        metadata.insert("originHostId".into(), json!(origin_host_id));
        if let Some(pk) = project_key.as_deref() {
            metadata.insert("projectKey".into(), json!(pk));
        }
        metadata.insert("updatedAtMs".into(), json!(now));

        let res = ingest_source(
            &core,
            IngestSourceRequest {
                store_key: store_key.clone(),
                org_id: org_id.clone(),
                kind: input.kind.unwrap_or_else(|| "note".to_owned()),
                title: input.title,
                author: input.author,
                canonical_url: input.canonical_url,
                published_at: input.published_at,
                raw_text: input.text,
                trust_class: Some(input.trust_class.unwrap_or(TrustClass::ExternalUntrusted)),
                topics: input.topics,
                metadata: Value::Object(metadata),
                agent_id: Some(agent),
                caller_space_id,
                caller_org_id,
            },
        )?;
        Ok(json!({
            "sourceId": res.source.source_id,
            "sourceRef": format!("src:{}", res.source.source_id),
            "contentSha256": res.source.content_sha256,
            "deduplicated": res.deduplicated,
            "chunkCount": res.chunk_count,
            "trustClass": res.source.trust_class.as_str(),
            "storeKey": res.source.store_key,
            "projectKey": project_key,
            "originHostId": origin_host_id,
            "ingestedAt": res.source.ingested_at,
            "rawChars": res.source.raw_chars,
        }))
    })
    .await
}

/// `research_read`: pull an exact anchored chunk/timestamp window (`src:<id>@timestamp`,
/// `chunkIndex`, or `charOffset`) on demand from `sources` / `source_chunks`.
pub(crate) async fn tool_read(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "research_read")?;
    let input: ReadParams =
        serde_json::from_value(request.params.clone()).map_err(|e| e.to_string())?;
    let project = crate::server::caller::project_of(core, request);
    let core = core.clone();
    run(move || {
        let (parsed_id, parsed_anchor) = match input.source_ref.as_deref() {
            Some(raw) if !raw.trim().is_empty() => parse_source_ref(raw),
            _ => (String::new(), None),
        };
        let source_id = input
            .source_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.strip_prefix("src:").unwrap_or(s).to_owned())
            .unwrap_or(parsed_id);
        if source_id.is_empty() {
            return Err("sourceRef or sourceId is required".to_owned());
        }
        let anchor = input
            .anchor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or(parsed_anchor)
            .or_else(|| input.chunk_index.map(|idx| format!("chunk:{idx}")));
        let window_chars = input.window_chars.unwrap_or(3_200);

        let candidate_orgs: Vec<Option<String>> = if let Some(scope) = input.scope {
            let ctx = resolve_caller_context(&core, &project, scope)?;
            vec![ctx.org_id]
        } else {
            let mut orgs = Vec::new();
            for (_, org) in resolve_project_source_scopes(&core, &project) {
                if !orgs.contains(&org) {
                    orgs.push(org);
                }
            }
            if orgs.is_empty() {
                orgs.push(None);
            }
            orgs
        };

        let mut last_err = None;
        for expected_org in candidate_orgs {
            match read_source_window(
                &core,
                &source_id,
                expected_org.as_deref(),
                anchor.as_deref(),
                input.char_offset,
                window_chars,
                Some(&agent),
            ) {
                Ok(Some(win)) => {
                    return Ok(json!({
                        "sourceId": win.source_id,
                        "sourceRef": win.source_ref,
                        "title": win.title,
                        "trustClass": win.trust_class.as_str(),
                        "untrusted": win.trust_class.is_untrusted(),
                        "anchor": win.anchor,
                        "charStart": win.char_start,
                        "charEnd": win.char_end,
                        "totalChars": win.total_chars,
                        "text": win.text,
                    }));
                }
                Ok(None) => continue,
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }
        if let Some(err) = last_err {
            Err(err)
        } else {
            Err(format!("source `{source_id}` was not found in this scope"))
        }
    })
    .await
}

/// `research_query`: fast FTS5/BM25 search across Living Topic Cards (`entries.kind = 'topic_card'`)
/// and primary source chunks (`source_chunks_fts`), returning compact IDs, theses, and anchors.
pub(crate) async fn tool_query(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "research_query")?;
    let input: QueryParams =
        serde_json::from_value(request.params.clone()).map_err(|e| e.to_string())?;
    let project = crate::server::caller::project_of(core, request);
    let core = core.clone();
    run(move || {
        let started = Instant::now();
        let query = input.query.trim();
        if query.is_empty() {
            return Err("query is required".to_owned());
        }
        let limit = input.limit.unwrap_or(8).clamp(1, 50);
        let scopes = scopes_for_query(&core, &project, input.scope);

        let cards: Vec<Value> = if matches!(input.kind, QueryKind::All | QueryKind::Cards) {
            let db = core.memory().db.locked();
            search_topic_cards_scoped_conn(db.connection(), &scopes, query, limit)?
                .into_iter()
                .map(|hit| {
                    let mut val = format_topic_card_compact(&hit.card, 5);
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("score".into(), json!(hit.score));
                    }
                    val
                })
                .collect()
        } else {
            Vec::new()
        };

        let sources: Vec<Value> = if matches!(input.kind, QueryKind::All | QueryKind::Sources) {
            search_source_chunks(&core, &scopes, query, limit, Some(&agent))?
                .into_iter()
                .map(|hit| {
                    json!({
                        "sourceId": hit.source_id,
                        "sourceRef": hit.source_ref,
                        "chunkIndex": hit.chunk_index,
                        "anchor": hit.anchor_label,
                        "title": hit.title,
                        "kind": hit.kind,
                        "trustClass": hit.trust_class.as_str(),
                        "untrusted": hit.trust_class.is_untrusted(),
                        "score": hit.score,
                        "excerpt": crate::text::clipped(&crate::text::one_line(&hit.body), 220),
                    })
                })
                .collect()
        } else {
            Vec::new()
        };

        Ok(json!({
            "query": query,
            "cards": cards,
            "sources": sources,
            "elapsedMs": started.elapsed().as_millis() as u64,
        }))
    })
    .await
}

/// `research_patch`: structured create/update on a Living Topic Card inside `memory.sqlite3`,
/// assigning globally unique IDs (`card-<uuidv7>`, `clm-<uuidv7>`, `op-<uuidv7>`), monotonic
/// version, `originHostId`, logical `projectKey`, and `memory_edges` back to primary sources.
pub(crate) async fn tool_patch(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "research_patch")?;
    let input: PatchParams =
        serde_json::from_value(request.params.clone()).map_err(|e| e.to_string())?;
    let project = crate::server::caller::project_of(core, request);
    let core = core.clone();
    run(move || {
        let CallerScopeContext {
            store_key,
            org_id,
            project_key,
            caller_space_id,
            caller_org_id,
        } = resolve_caller_context(&core, &project, input.scope)?;
        let target = write_target_for_store(&store_key, org_id.as_deref());
        core.space().taint().check_space_boundary_write(
            Some(&agent),
            caller_space_id.as_deref(),
            caller_org_id.as_deref(),
            target,
        )?;
        let origin_host_id = core.remote().core_id();
        let req = PatchCardRequest {
            store_key: store_key.clone(),
            project_key,
            org_id,
            card_id: input.card_id,
            topic_key: input.topic_key,
            title: input.title,
            plain_triggers: input.plain_triggers,
            claims: input.claims,
            constraints: input.constraints,
            rejected_dead_ends: input.rejected_dead_ends,
            source_refs: input.source_refs,
            retire: input.retire,
            op_id: input.op_id,
            origin_host_id,
            created_by: agent,
        };
        let result = {
            let mut db = core.memory().db.locked();
            upsert_topic_card_conn(db.connection_mut(), &req, epoch_ms())?
        };
        if !result.idempotent_replay {
            let change_owner = (store_key != PERSONAL).then_some(store_key);
            core.memory().record_change(
                change_owner,
                format!(
                    "Updated topic card {} ({} v{})",
                    result.card.card_id, result.card.topic_key, result.card.version
                ),
            );
        }
        Ok(json!({
            "card": format_topic_card_compact(&result.card, MAX_CLAIMS),
            "created": result.created,
            "idempotentReplay": result.idempotent_replay,
            "opId": result.op_id,
        }))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::memory::db::Db;
    use crate::server::memory::dream::store::list_edges_for_store;
    use crate::server::memory::sources::{
        ingest_source_conn, read_source_window_conn, search_source_chunks_scoped_conn,
    };

    #[test]
    fn research_ingest_read_query_and_patch_roundtrip_with_cloud_invariants() {
        let (mut db, _) = Db::open(None, "memory");
        let conn = db.connection_mut();
        let store_key = "repo:nodelike/sikemux";

        let transcript = "[00:01:10] Alice: Why does prompt caching drop when dynamic memory is prepended?\n\
            [00:04:45] Bob: Because any dynamic tokens before the frozen brief bust the KV cache prefix.\n\
            [00:12:30] Alice: Keep the frozen brief first and inject research radar strictly after it.\n";

        let ingested = ingest_source_conn(
            conn,
            &IngestSourceRequest {
                store_key: store_key.to_owned(),
                org_id: None,
                kind: "transcript".to_owned(),
                title: "Prompt Cache Architecture Review".to_owned(),
                author: Some("Alice".to_owned()),
                canonical_url: None,
                published_at: None,
                raw_text: transcript.to_owned(),
                trust_class: Some(TrustClass::InternalAuthored),
                topics: vec!["prompt-cache".to_owned()],
                metadata: json!({
                    "originHostId": "host-temple-1",
                    "projectKey": "nodelike/sikemux",
                }),
                ..Default::default()
            },
            10_000,
        )
        .expect("ingest succeeds");
        assert!(ingested.source.source_id.starts_with("src-"));
        assert!(!ingested.deduplicated);
        assert_eq!(ingested.source.content_sha256.len(), 64);

        // Dedupe on identical content hash.
        let deduped = ingest_source_conn(
            conn,
            &IngestSourceRequest {
                store_key: store_key.to_owned(),
                org_id: None,
                kind: "transcript".to_owned(),
                title: "Duplicate".to_owned(),
                raw_text: transcript.to_owned(),
                trust_class: Some(TrustClass::InternalAuthored),
                ..Default::default()
            },
            10_500,
        )
        .expect("dedupe succeeds");
        assert!(deduped.deduplicated);
        assert_eq!(deduped.source.source_id, ingested.source.source_id);

        // Read window by exact timestamp anchor.
        let source_ref = format!("src:{}@00:12:30", ingested.source.source_id);
        let (parsed_id, parsed_anchor) = parse_source_ref(&source_ref);
        let win =
            read_source_window_conn(conn, &parsed_id, None, parsed_anchor.as_deref(), None, 400)
                .expect("read succeeds")
                .expect("window present");
        assert!(win.text.contains("frozen brief first"));
        assert_eq!(win.anchor, "00:12:30");

        // Create Living Topic Card with problem-phrased triggers and source edge.
        let patched = upsert_topic_card_conn(
            conn,
            &PatchCardRequest {
                store_key: store_key.to_owned(),
                project_key: Some("nodelike/sikemux".to_owned()),
                org_id: None,
                card_id: None,
                topic_key: Some("prompt-cache-prefix".to_owned()),
                title: Some("Prompt Cache Prefix Discipline".to_owned()),
                plain_triggers: vec![
                    "cache miss on turn one".to_owned(),
                    "kv prefix busted".to_owned(),
                ],
                claims: vec![PatchClaimInput {
                    claim_id: None,
                    text: "Frozen PinnedBrief must precede memory-jit so KV cache stays hot."
                        .to_owned(),
                    evidence: vec![source_ref.clone()],
                    status: None,
                }],
                constraints: vec!["Pre-turn radar stays under 400 tokens".to_owned()],
                rejected_dead_ends: vec![PatchDeadEndInput {
                    approach: "Prepending dynamic memory before brief".to_owned(),
                    reason: "Invalidates entire prompt cache prefix every turn".to_owned(),
                    evidence: vec![source_ref.clone()],
                }],
                source_refs: vec![source_ref.clone()],
                retire: false,
                op_id: Some("op-fixed-1".to_owned()),
                origin_host_id: Some("host-temple-1".to_owned()),
                created_by: "agent-test".to_owned(),
            },
            20_000,
        )
        .expect("patch create succeeds");
        assert!(patched.created);
        assert!(!patched.idempotent_replay);
        assert!(patched.card.card_id.starts_with("card-"));
        assert_eq!(patched.card.version, 1);
        assert_eq!(patched.card.claims.len(), 1);
        assert!(patched.card.claims[0].claim_id.starts_with("clm-"));
        assert_eq!(
            patched.card.origin_host_id.as_deref(),
            Some("host-temple-1")
        );
        assert_eq!(patched.card.actor_id.as_deref(), Some("agent-test"));
        assert_eq!(patched.card.deleted_at_ms, None);
        assert_eq!(
            patched.card.project_key.as_deref(),
            Some("nodelike/sikemux")
        );

        // Replaying same op_id is idempotent and does not bump version.
        let replay = upsert_topic_card_conn(
            conn,
            &PatchCardRequest {
                store_key: store_key.to_owned(),
                project_key: Some("nodelike/sikemux".to_owned()),
                org_id: None,
                card_id: Some(patched.card.card_id.clone()),
                topic_key: None,
                title: None,
                plain_triggers: vec![],
                claims: vec![],
                constraints: vec![],
                rejected_dead_ends: vec![],
                source_refs: vec![],
                retire: false,
                op_id: Some("op-fixed-1".to_owned()),
                origin_host_id: Some("host-temple-1".to_owned()),
                created_by: "agent-test".to_owned(),
            },
            20_100,
        )
        .expect("replay succeeds");
        assert!(replay.idempotent_replay);
        assert_eq!(replay.card.version, 1);

        // Verify memory_edges linked the card to the source.
        let edges = list_edges_for_store(conn, store_key, true).expect("edges query");
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].relation, EdgeRelation::DerivedFrom);
        assert!(edges[0].edge_id.starts_with("edge-"));

        // Verify FTS5 recall hits via plain_triggers in <10ms AND source_chunks_fts hits.
        let t0 = Instant::now();
        let scopes = vec![(store_key.to_owned(), None)];
        let card_hits = search_topic_cards_scoped_conn(conn, &scopes, "cache miss turn one", 5)
            .expect("card search");
        let src_hits = search_source_chunks_scoped_conn(conn, &scopes, "KV cache prefix", 5)
            .expect("source search");
        assert!(
            t0.elapsed().as_millis() < 100,
            "query took unexpectedly long: {:?}",
            t0.elapsed()
        );
        assert_eq!(card_hits.len(), 1);
        assert_eq!(card_hits[0].card.card_id, patched.card.card_id);
        assert_eq!(src_hits.len(), 1);
        assert_eq!(src_hits[0].source_id, ingested.source.source_id);

        // Soft-delete sets deleted_at_ms tombstone, keeps row in DB, and removes it from FTS.
        let retired = upsert_topic_card_conn(
            conn,
            &PatchCardRequest {
                store_key: store_key.to_owned(),
                project_key: Some("nodelike/sikemux".to_owned()),
                org_id: None,
                card_id: Some(patched.card.card_id.clone()),
                topic_key: None,
                title: None,
                plain_triggers: vec![],
                claims: vec![],
                constraints: vec![],
                rejected_dead_ends: vec![],
                source_refs: vec![],
                retire: true,
                op_id: Some("op-retire-1".to_owned()),
                origin_host_id: Some("host-temple-1".to_owned()),
                created_by: "agent-test".to_owned(),
            },
            25_000,
        )
        .expect("retire succeeds");
        assert_eq!(retired.card.deleted_at_ms, Some(25_000));
        assert_eq!(retired.card.version, 2);
        let after_retire = search_topic_cards_scoped_conn(conn, &scopes, "cache miss turn one", 5)
            .expect("search after retire");
        assert!(after_retire.is_empty());
        let tombstone =
            load_topic_card_by_id_conn(conn, &patched.card.card_id, &[store_key.to_owned()])
                .expect("load tombstone")
                .expect("tombstone row remains persisted");
        assert_eq!(tombstone.deleted_at_ms, Some(25_000));
    }

    #[test]
    fn topic_card_search_enforces_strict_org_isolation() {
        let (mut db, _) = Db::open(None, "memory");
        let conn = db.connection_mut();

        let _ = upsert_topic_card_conn(
            conn,
            &PatchCardRequest {
                store_key: "org:org-alpha:wide".to_owned(),
                project_key: None,
                org_id: Some("org-alpha".to_owned()),
                card_id: None,
                topic_key: Some("pricing-playbook".to_owned()),
                title: Some("Alpha Pricing Playbook".to_owned()),
                plain_triggers: vec!["enterprise annual contract discount".to_owned()],
                claims: vec![PatchClaimInput {
                    claim_id: None,
                    text: "Max 15% annual discount without CFO signoff.".to_owned(),
                    evidence: vec![],
                    status: None,
                }],
                constraints: vec![],
                rejected_dead_ends: vec![],
                source_refs: vec![],
                retire: false,
                op_id: None,
                origin_host_id: Some("host-a".to_owned()),
                created_by: "agent-a".to_owned(),
            },
            1_000,
        )
        .expect("alpha card created");

        // Org Beta must never see Org Alpha's topic card.
        let beta_hits = search_topic_cards_scoped_conn(
            conn,
            &[("org:org-beta:wide".to_owned(), Some("org-beta".to_owned()))],
            "enterprise annual contract discount",
            5,
        )
        .expect("beta search");
        assert!(beta_hits.is_empty());

        // Attempting mismatched org on org-alpha store must error.
        let err = search_topic_cards_scoped_conn(
            conn,
            &[("org:org-alpha:wide".to_owned(), Some("org-beta".to_owned()))],
            "enterprise annual contract discount",
            5,
        )
        .expect_err("org boundary violation must error");
        assert!(err.contains("org boundary violation"));
    }
}
