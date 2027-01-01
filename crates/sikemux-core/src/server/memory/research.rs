//! Slim Agent Research Tools (`research_save`, `research_ingest`, `research_read_source`)
//! over `memory.sqlite3` v3 (`sources`, `source_chunks`, `entries` with `kind = 'topic_card'`,
//! `entries_fts`).
//!
//! Reads happen directly via native `ls`/`rg`/`read_file` against the read-only local Markdown
//! mirror (`mirror.rs`). Writes stay strictly transactional through `research_save` /
//! `research_ingest`, and untrusted source reads go through `research_read_source` so
//! `TaintRegistry::mark_untrusted` is enforced before bytes leave the core.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use uuid::Uuid;

use super::dream::store::verify_org_partition;
use super::index::build_fts_query;
use super::person::run;
use super::sources::{
    ingest_source, read_source_window, read_source_window_in_scopes,
    resolve_bound_project_source_scopes, resolve_project_source_scopes,
    strip_prompt_smuggling_unicode, IngestSourceRequest, TrustClass,
};
use super::{PERSONAL, SPACE_PREFIX};
use crate::cli::protocol::HarnessRequest;
use crate::cloud_state::{Redactor, Scope};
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
const MAX_FROM_FILE_BYTES: u64 = 512 * 1024;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TopicCardVersionState {
    pub(crate) card_id: String,
    pub(crate) topic_key: String,
    pub(crate) title: String,
    pub(crate) version: u64,
    pub(crate) updated_at_ms: u64,
    pub(crate) retired: bool,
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
    canonical_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadSourceParams {
    #[serde(default)]
    source_ref: Option<String>,
    #[serde(default)]
    source_id: Option<String>,
    #[serde(default)]
    anchor: Option<String>,
    #[serde(default)]
    char_offset: Option<usize>,
    #[serde(default)]
    window_chars: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveParams {
    #[serde(default)]
    card_id: Option<String>,
    #[serde(default)]
    topic_key: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    scope: ResearchScope,
    #[serde(default)]
    triggers: Vec<String>,
    #[serde(default)]
    add_claims: Vec<String>,
    #[serde(default)]
    add_constraints: Vec<String>,
    #[serde(default)]
    add_dead_ends: Vec<String>,
    #[serde(default)]
    sources: Vec<String>,
    #[serde(default)]
    markdown: Option<String>,
    #[serde(default)]
    from_file: Option<String>,
    #[serde(default)]
    base_version: Option<u64>,
    #[serde(default)]
    retire: bool,
    #[serde(default)]
    op_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SaveCardRequest {
    pub(crate) store_key: String,
    pub(crate) project_key: Option<String>,
    pub(crate) org_id: Option<String>,
    pub(crate) card_id: Option<String>,
    pub(crate) topic_key: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) triggers: Vec<String>,
    pub(crate) add_claims: Vec<String>,
    pub(crate) add_constraints: Vec<String>,
    pub(crate) add_dead_ends: Vec<String>,
    pub(crate) sources: Vec<String>,
    pub(crate) markdown: Option<String>,
    pub(crate) base_version: Option<u64>,
    pub(crate) retire: bool,
    pub(crate) op_id: Option<String>,
    pub(crate) origin_host_id: Option<String>,
    pub(crate) created_by: String,
}

#[derive(Clone, Debug)]
pub(crate) struct SaveCardResult {
    pub(crate) card: TopicCard,
    pub(crate) created: bool,
    pub(crate) idempotent_replay: bool,
    pub(crate) op_id: String,
}

#[derive(Clone, Debug, Default)]
struct ParsedMarkdownCard {
    title: Option<String>,
    triggers: Vec<String>,
    sources: Vec<String>,
    claims: Vec<(String, Vec<String>)>,
    constraints: Vec<String>,
    dead_ends: Vec<(String, String, Vec<String>)>,
}

/// Deterministic 63-bit row key derived from a globally unique ID. Used only for SQLite's
/// `(key, kind, id, nth)` integer column — never exposed externally as a canonical identifier.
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

fn canonical_card_ref(card: &TopicCard) -> String {
    let id = if card.card_id.starts_with("card-") {
        card.card_id.clone()
    } else {
        format!("card-{}", card.card_id)
    };
    format!("{id}@v{}", card.version)
}

fn sanitize_text(raw: &str, redactor: Option<&Redactor>, max_chars: usize) -> String {
    let stripped = strip_prompt_smuggling_unicode(raw);
    let redacted = match redactor {
        Some(r) => r.text(&stripped).into_owned(),
        None => stripped,
    };
    redacted.trim().chars().take(max_chars).collect()
}

fn push_unique_ci(
    dst: &mut Vec<String>,
    items: &[String],
    redactor: Option<&Redactor>,
    max_items: usize,
    max_chars: usize,
) {
    let mut seen: HashSet<String> = dst.iter().map(|s| s.to_ascii_lowercase()).collect();
    for raw in items {
        if dst.len() >= max_items {
            break;
        }
        let cleaned = sanitize_text(raw, redactor, max_chars);
        if cleaned.is_empty() {
            continue;
        }
        let key = cleaned.to_ascii_lowercase();
        if seen.insert(key) {
            dst.push(cleaned);
        }
    }
}

fn looks_like_source_ref(token: &str) -> bool {
    let t = token.trim();
    t.starts_with("src-") || t.starts_with("src:")
}

/// Splits an optional trailing `[src-..., src-...@anchor]` citation bracket off a prose bullet.
fn split_trailing_evidence(raw: &str) -> (&str, Vec<String>) {
    let trimmed = raw.trim();
    let Some(without_close) = trimmed.strip_suffix(']') else {
        return (trimmed, Vec::new());
    };
    let Some((before, bracket)) = without_close.rsplit_once('[') else {
        return (trimmed, Vec::new());
    };
    let parts: Vec<String> = bracket
        .split(',')
        .map(|part| part.trim().to_owned())
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() || !parts.iter().all(|part| looks_like_source_ref(part)) {
        return (trimmed, Vec::new());
    }
    (before.trim_end(), parts)
}

fn parse_dead_end_line(raw: &str) -> Option<(String, String, Vec<String>)> {
    let (body, evidence) = split_trailing_evidence(raw);
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    if let Some(rest) = body.strip_prefix("**") {
        if let Some((approach, tail)) = rest.split_once("**") {
            let reason = tail
                .trim_start()
                .strip_prefix(':')
                .unwrap_or(tail)
                .trim()
                .to_owned();
            let approach = approach.trim().to_owned();
            if !approach.is_empty() {
                return Some((approach, reason, evidence));
            }
        }
    }
    if let Some((approach, reason)) = body.split_once(':') {
        let approach = approach.trim().trim_matches('*').trim().to_owned();
        let reason = reason.trim().to_owned();
        if !approach.is_empty() {
            return Some((approach, reason, evidence));
        }
    }
    Some((body.to_owned(), String::new(), evidence))
}

fn parse_yaml_inline_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && in_quote.is_some() {
            escaped = true;
            continue;
        }
        match in_quote {
            Some(q) if ch == q => in_quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => in_quote = Some(ch),
            None if ch == ',' => {
                let item = current.trim().to_owned();
                if !item.is_empty() {
                    out.push(item);
                }
                current.clear();
            }
            None => current.push(ch),
        }
    }
    let tail = current.trim().to_owned();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    if let Some(inner) = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
    {
        return inner.to_owned();
    }
    trimmed.to_owned()
}

/// Parses canonical Topic Card Markdown (matching `mirror::render_topic_card_md`).
fn parse_topic_card_markdown(raw: &str) -> Result<ParsedMarkdownCard, String> {
    let normalized = raw.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Err("markdown body cannot be empty".to_owned());
    }

    let mut parsed = ParsedMarkdownCard::default();
    let mut lines = trimmed.lines().peekable();

    // Optional YAML frontmatter (`--- ... ---`).
    if lines.peek().is_some_and(|line| line.trim() == "---") {
        lines.next();
        let mut closed = false;
        for line in lines.by_ref() {
            if line.trim() == "---" {
                closed = true;
                break;
            }
            if let Some((key, val)) = line.split_once(':') {
                let key = key.trim().to_ascii_lowercase();
                let val = val.trim();
                match key.as_str() {
                    "triggers" => parsed.triggers.extend(parse_yaml_inline_list(val)),
                    "sources" => parsed.sources.extend(parse_yaml_inline_list(val)),
                    "title" => {
                        let t = unquote_yaml_scalar(val);
                        if !t.is_empty() {
                            parsed.title = Some(t);
                        }
                    }
                    _ => {}
                }
            }
        }
        if !closed {
            return Err("unterminated YAML frontmatter (`---`) in markdown".to_owned());
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        Claims,
        Constraints,
        DeadEnds,
    }
    let mut section = Section::None;

    for line in lines {
        let t = line.trim();
        if t.is_empty() || t == "_None._" || t == "_None_" {
            continue;
        }
        if let Some(h1) = t.strip_prefix("# ") {
            let h1 = h1.trim();
            if !h1.is_empty() && parsed.title.is_none() {
                parsed.title = Some(h1.to_owned());
            }
            continue;
        }
        if let Some(h2) = t.strip_prefix("## ") {
            let h2_lower = h2.trim().to_ascii_lowercase();
            section = if h2_lower.starts_with("claim") {
                Section::Claims
            } else if h2_lower.starts_with("constraint") {
                Section::Constraints
            } else if h2_lower.starts_with("dead end") || h2_lower.starts_with("rejected") {
                Section::DeadEnds
            } else {
                Section::None
            };
            continue;
        }
        let bullet = t.strip_prefix("- ").or_else(|| t.strip_prefix("* "));
        let Some(item) = bullet.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        match section {
            Section::Claims => {
                let (text, evidence) = split_trailing_evidence(item);
                if !text.is_empty() {
                    parsed.claims.push((text.to_owned(), evidence));
                }
            }
            Section::Constraints => {
                parsed.constraints.push(item.to_owned());
            }
            Section::DeadEnds => {
                if let Some(dead) = parse_dead_end_line(item) {
                    parsed.dead_ends.push(dead);
                }
            }
            Section::None => {}
        }
    }

    Ok(parsed)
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

/// Safely reads a `fromFile` draft on behalf of an agent while preserving sandbox isolation:
/// rejects symlinks, oversized files, and any path outside the agent's workspace, OS temp dir,
/// or permitted research mirror roots.
fn read_from_file_checked(
    raw_path: &str,
    allowed_roots: &[PathBuf],
    fallback_cwd: Option<&Path>,
) -> Result<String, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("fromFile cannot be empty".to_owned());
    }
    let candidate = PathBuf::from(trimmed);
    let resolved = if candidate.is_absolute() {
        candidate
    } else if let Some(cwd) = fallback_cwd {
        cwd.join(candidate)
    } else {
        return Err("fromFile must be an absolute path".to_owned());
    };
    let meta = fs::symlink_metadata(&resolved)
        .map_err(|e| format!("fromFile `{}` cannot be read: {e}", resolved.display()))?;
    if meta.file_type().is_symlink() {
        return Err("fromFile cannot be a symlink".to_owned());
    }
    if !meta.file_type().is_file() {
        return Err("fromFile must be a regular file".to_owned());
    }
    if meta.len() > MAX_FROM_FILE_BYTES {
        return Err(format!(
            "fromFile exceeds max size ({} bytes > {MAX_FROM_FILE_BYTES})",
            meta.len()
        ));
    }
    let canonical = sikemux_process::files::real_path(&resolved)
        .map_err(|e| format!("fromFile `{}` failed canonicalize: {e}", resolved.display()))?;
    let permitted = allowed_roots.iter().any(|root| {
        sikemux_process::files::real_path(root)
            .map(|canon_root| canonical.starts_with(&canon_root))
            .unwrap_or(false)
    });
    if !permitted {
        return Err(
            "fromFile must be inside the agent workspace, temp dir, or permitted research mirror"
                .to_owned(),
        );
    }
    fs::read_to_string(&canonical)
        .map_err(|e| format!("failed to read fromFile `{}`: {e}", canonical.display()))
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
    let card: TopicCard = sikemux_base::json::from_str(&raw)
        .map_err(|e| format!("corrupt topic card `{card_id}`: {e}"))?;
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
        if let Ok(card) = sikemux_base::json::from_str::<TopicCard>(&raw) {
            if card.topic_key == topic_key {
                return Ok(Some(card));
            }
        }
    }
    Ok(None)
}

/// Atomically creates, applies commutative additive deltas to, rewrites from Markdown (with
/// `base_version` CAS), or soft-deletes a Living Topic Card in `memory.sqlite3`.
pub(crate) fn save_topic_card_conn(
    conn: &mut Connection,
    req: &SaveCardRequest,
    now_ms: u64,
) -> Result<SaveCardResult, String> {
    let store_key = req.store_key.trim();
    if store_key.is_empty() {
        return Err("store_key is required".to_owned());
    }
    if store_key.starts_with("org:") {
        verify_org_partition(store_key, req.org_id.as_deref())?;
    }

    let is_org = req.org_id.is_some() || store_key.starts_with("org:");
    let redactor = is_org.then(|| Redactor::new(Scope::SharedOrg, None, Vec::new()));

    let op_id = req
        .op_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("op-{}", Uuid::now_v7()));

    let normalized_key = req
        .topic_key
        .as_deref()
        .map(normalize_topic_key)
        .filter(|s| !s.is_empty());

    let existing = if let Some(card_id) = req
        .card_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let card = load_topic_card_by_id_conn(conn, card_id, &[store_key.to_owned()])?;
        if card.is_none() {
            return Err(format!(
                "topic card `{card_id}` was not found in scope `{store_key}`"
            ));
        }
        card
    } else if let Some(key) = normalized_key.as_deref() {
        load_topic_card_by_topic_key_conn(conn, store_key, key)?
    } else {
        None
    };

    if let Some(ref card) = existing {
        if card.applied_op_ids.iter().any(|seen| seen == &op_id) {
            return Ok(SaveCardResult {
                card: card.clone(),
                created: false,
                idempotent_replay: true,
                op_id,
            });
        }
        if let Some(expected) = req.base_version {
            if card.version != expected {
                return Err(format!(
                    "version conflict: `{}` ({}) is at v{}, expected v{expected}; re-read the mirror and retry",
                    card.topic_key, card.card_id, card.version
                ));
            }
        } else if req.markdown.is_some() {
            return Err(format!(
                "baseVersion is required when rewriting existing card `{}` ({}, currently v{}) via markdown/fromFile",
                card.topic_key, card.card_id, card.version
            ));
        }
    } else if let Some(expected) = req.base_version {
        if expected != 0 {
            return Err(format!(
                "version conflict: card does not exist yet, expected v{expected}"
            ));
        }
    }

    let parsed_md = match req.markdown.as_deref() {
        Some(md) => Some(parse_topic_card_markdown(md)?),
        None => None,
    };

    let created = existing.is_none();
    let mut card = match existing {
        Some(card) => card,
        None => {
            if req.retire {
                return Err("cannot retire a topic card that does not exist".to_owned());
            }
            let topic_key = normalized_key.clone().ok_or_else(|| {
                "topicKey is required when creating a new Living Topic Card".to_owned()
            })?;
            let raw_title = req
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| parsed_md.as_ref().and_then(|md| md.title.as_deref()))
                .unwrap_or(&topic_key);
            let title = sanitize_text(raw_title, redactor.as_ref(), 160);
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
            }
        }
    };

    if let Some(title) = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        card.title = sanitize_text(title, redactor.as_ref(), 160);
    } else if let Some(md_title) = parsed_md.as_ref().and_then(|md| md.title.as_deref()) {
        let cleaned = sanitize_text(md_title, redactor.as_ref(), 160);
        if !cleaned.is_empty() {
            card.title = cleaned;
        }
    }

    if let Some(key) = normalized_key {
        if created {
            card.topic_key = key;
        }
    }

    // Full Markdown rewrite mode (CAS-guarded above for existing cards).
    if let Some(md) = parsed_md {
        if !md.triggers.is_empty() {
            card.plain_triggers.clear();
            push_unique_ci(
                &mut card.plain_triggers,
                &md.triggers,
                redactor.as_ref(),
                MAX_TRIGGERS,
                120,
            );
        }
        card.claims.clear();
        for (raw_text, evidence) in md.claims {
            if card.claims.len() >= MAX_CLAIMS {
                break;
            }
            let text = sanitize_text(&raw_text, redactor.as_ref(), 500);
            if text.is_empty() {
                continue;
            }
            let mut clean_ev = Vec::new();
            push_unique_ci(&mut clean_ev, &evidence, None, 16, 200);
            push_unique_ci(&mut card.source_refs, &clean_ev, None, MAX_SOURCE_REFS, 200);
            card.claims.push(TopicClaim {
                claim_id: format!("clm-{}", Uuid::now_v7()),
                text,
                evidence: clean_ev,
                status: ClaimStatus::Active,
                superseded_by: None,
                updated_at_ms: now_ms,
                origin_host_id: req.origin_host_id.clone(),
            });
        }
        card.constraints.clear();
        push_unique_ci(
            &mut card.constraints,
            &md.constraints,
            redactor.as_ref(),
            MAX_CONSTRAINTS,
            240,
        );
        card.rejected_dead_ends.clear();
        for (raw_approach, raw_reason, evidence) in md.dead_ends {
            if card.rejected_dead_ends.len() >= MAX_DEAD_ENDS {
                break;
            }
            let approach = sanitize_text(&raw_approach, redactor.as_ref(), 200);
            if approach.is_empty() {
                continue;
            }
            let reason = sanitize_text(&raw_reason, redactor.as_ref(), 360);
            let mut clean_ev = Vec::new();
            push_unique_ci(&mut clean_ev, &evidence, None, 8, 200);
            push_unique_ci(&mut card.source_refs, &clean_ev, None, MAX_SOURCE_REFS, 200);
            card.rejected_dead_ends.push(TopicDeadEnd {
                approach,
                reason,
                evidence: clean_ev,
                recorded_at_ms: now_ms,
            });
        }
        if !md.sources.is_empty() {
            push_unique_ci(
                &mut card.source_refs,
                &md.sources,
                None,
                MAX_SOURCE_REFS,
                200,
            );
        }
    }

    // Commutative additive deltas (safe for concurrent parallel swarm workers).
    push_unique_ci(
        &mut card.plain_triggers,
        &req.triggers,
        redactor.as_ref(),
        MAX_TRIGGERS,
        120,
    );
    push_unique_ci(
        &mut card.source_refs,
        &req.sources,
        None,
        MAX_SOURCE_REFS,
        200,
    );
    push_unique_ci(
        &mut card.constraints,
        &req.add_constraints,
        redactor.as_ref(),
        MAX_CONSTRAINTS,
        240,
    );

    for raw_claim in &req.add_claims {
        if card.claims.len() >= MAX_CLAIMS {
            break;
        }
        let (body, inline_ev) = split_trailing_evidence(raw_claim);
        let text = sanitize_text(body, redactor.as_ref(), 500);
        if text.is_empty() {
            continue;
        }
        let mut evidence = Vec::new();
        push_unique_ci(&mut evidence, &inline_ev, None, 16, 200);
        push_unique_ci(&mut card.source_refs, &evidence, None, MAX_SOURCE_REFS, 200);

        let key = text.to_ascii_lowercase();
        if let Some(existing_claim) = card
            .claims
            .iter_mut()
            .find(|c| c.status == ClaimStatus::Active && c.text.to_ascii_lowercase() == key)
        {
            push_unique_ci(&mut existing_claim.evidence, &evidence, None, 16, 200);
            existing_claim.updated_at_ms = now_ms;
            continue;
        }

        card.claims.push(TopicClaim {
            claim_id: format!("clm-{}", Uuid::now_v7()),
            text,
            evidence,
            status: ClaimStatus::Active,
            superseded_by: None,
            updated_at_ms: now_ms,
            origin_host_id: req.origin_host_id.clone(),
        });
    }

    for raw_dead in &req.add_dead_ends {
        if card.rejected_dead_ends.len() >= MAX_DEAD_ENDS {
            break;
        }
        let Some((raw_approach, raw_reason, inline_ev)) = parse_dead_end_line(raw_dead) else {
            continue;
        };
        let approach = sanitize_text(&raw_approach, redactor.as_ref(), 200);
        if approach.is_empty() {
            continue;
        }
        let reason = sanitize_text(&raw_reason, redactor.as_ref(), 360);
        let mut evidence = Vec::new();
        push_unique_ci(&mut evidence, &inline_ev, None, 8, 200);
        push_unique_ci(&mut card.source_refs, &evidence, None, MAX_SOURCE_REFS, 200);

        if let Some(existing_dead) = card
            .rejected_dead_ends
            .iter_mut()
            .find(|d| d.approach.eq_ignore_ascii_case(&approach))
        {
            if !reason.is_empty() {
                existing_dead.reason = reason;
            }
            push_unique_ci(&mut existing_dead.evidence, &evidence, None, 8, 200);
            existing_dead.recorded_at_ms = now_ms;
        } else {
            card.rejected_dead_ends.push(TopicDeadEnd {
                approach,
                reason,
                evidence,
                recorded_at_ms: now_ms,
            });
        }
    }

    if req.retire {
        card.deleted_at_ms = Some(now_ms);
    } else if card.deleted_at_ms.is_some() {
        card.deleted_at_ms = None;
    }

    card.version = card.version.saturating_add(1);
    card.updated_at_ms = now_ms;
    card.actor_id = Some(req.created_by.clone());
    if req.origin_host_id.is_some() {
        card.origin_host_id = req.origin_host_id.clone();
    }
    if req.project_key.is_some() && card.project_key.is_none() {
        card.project_key = req.project_key.clone();
    }
    card.applied_op_ids.push(op_id.clone());
    if card.applied_op_ids.len() > MAX_APPLIED_OPS {
        let excess = card.applied_op_ids.len() - MAX_APPLIED_OPS;
        card.applied_op_ids.drain(0..excess);
    }

    let row_id = stable_row_id(&card.card_id) as i64;
    let body_json =
        serde_json::to_string(&card).map_err(|e| format!("failed to encode topic card: {e}"))?;
    let source_refs_json = serde_json::to_string(&card.source_refs)
        .map_err(|e| format!("failed to encode topic card source_refs: {e}"))?;
    let topics_json = serde_json::to_string(&card.plain_triggers)
        .map_err(|e| format!("failed to encode topic card triggers: {e}"))?;
    let (fts_text, fts_about, fts_why) = card_fts_fields(&card);

    let tx = conn
        .savepoint()
        .map_err(|e| format!("failed to open topic card savepoint: {e}"))?;

    tx.execute(
        "INSERT INTO stores (key, meta)
         VALUES (?1, '{}')
         ON CONFLICT(key) DO NOTHING",
        [store_key],
    )
    .map_err(|e| format!("failed to ensure memory store `{store_key}`: {e}"))?;

    let rowid: i64 = tx
        .query_row(
            "INSERT INTO entries (
                 key, kind, id, nth, pos, body, updated_at_ms, deleted_at_ms,
                 entry_subtype, source_refs_json, topics_json
             )
             VALUES (?1, ?2, ?3, 0, 0, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(key, kind, id, nth) DO UPDATE SET
                 body = excluded.body,
                 updated_at_ms = excluded.updated_at_ms,
                 deleted_at_ms = excluded.deleted_at_ms,
                 entry_subtype = excluded.entry_subtype,
                 source_refs_json = excluded.source_refs_json,
                 topics_json = excluded.topics_json
             RETURNING rowid",
            params![
                store_key,
                TOPIC_CARD_KIND,
                row_id,
                body_json,
                card.updated_at_ms as i64,
                card.deleted_at_ms.map(|v| v as i64),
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

    tx.commit()
        .map_err(|e| format!("failed to commit topic card: {e}"))?;

    Ok(SaveCardResult {
        card,
        created,
        idempotent_replay: false,
        op_id,
    })
}

fn merge_ci_strings(a: &[String], b: &[String], max_len: usize) -> Vec<String> {
    let mut by_key: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for item in a.iter().chain(b.iter()) {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        by_key
            .entry(key)
            .and_modify(|existing| {
                if trimmed < existing.as_str() {
                    *existing = trimmed.to_owned();
                }
            })
            .or_insert_with(|| trimmed.to_owned());
    }
    by_key.into_values().take(max_len).collect()
}

fn merge_claims(local: &[TopicClaim], remote: &[TopicClaim]) -> Vec<TopicClaim> {
    let mut by_id: std::collections::BTreeMap<String, TopicClaim> =
        std::collections::BTreeMap::new();
    for claim in local.iter().chain(remote.iter()) {
        by_id
            .entry(claim.claim_id.clone())
            .and_modify(|existing| {
                let incoming_newer = (claim.updated_at_ms, claim.text.as_str())
                    > (existing.updated_at_ms, existing.text.as_str());
                if incoming_newer {
                    existing.text = claim.text.clone();
                    if claim.origin_host_id.is_some() {
                        existing.origin_host_id = claim.origin_host_id.clone();
                    }
                } else if existing.origin_host_id.is_none() && claim.origin_host_id.is_some() {
                    existing.origin_host_id = claim.origin_host_id.clone();
                }
                existing.evidence = merge_ci_strings(&existing.evidence, &claim.evidence, 8);
                // Supersession is monotonic: once superseded on any host, it stays superseded.
                if claim.status == ClaimStatus::Superseded
                    || existing.status == ClaimStatus::Superseded
                {
                    let pick_superseded = match (existing.status, claim.status) {
                        (ClaimStatus::Superseded, ClaimStatus::Superseded) => {
                            if incoming_newer {
                                claim
                                    .superseded_by
                                    .clone()
                                    .or_else(|| existing.superseded_by.clone())
                            } else {
                                existing
                                    .superseded_by
                                    .clone()
                                    .or_else(|| claim.superseded_by.clone())
                            }
                        }
                        (ClaimStatus::Superseded, ClaimStatus::Active) => {
                            existing.superseded_by.clone()
                        }
                        (ClaimStatus::Active, ClaimStatus::Superseded) => {
                            claim.superseded_by.clone()
                        }
                        (ClaimStatus::Active, ClaimStatus::Active) => None,
                    };
                    existing.status = ClaimStatus::Superseded;
                    existing.superseded_by = pick_superseded;
                }
                existing.updated_at_ms = existing.updated_at_ms.max(claim.updated_at_ms);
            })
            .or_insert_with(|| {
                let mut cloned = claim.clone();
                cloned.evidence = merge_ci_strings(&cloned.evidence, &[], 8);
                cloned
            });
    }
    let mut merged: Vec<TopicClaim> = by_id.into_values().collect();
    if merged.len() > MAX_CLAIMS {
        sikemux_base::sort::by(&mut merged, |a, b| {
            let a_active = a.status == ClaimStatus::Active;
            let b_active = b.status == ClaimStatus::Active;
            b_active
                .cmp(&a_active)
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
                .then_with(|| a.claim_id.cmp(&b.claim_id))
        });
        merged.truncate(MAX_CLAIMS);
        sikemux_base::sort::by(&mut merged, |a, b| a.claim_id.cmp(&b.claim_id));
    }
    merged
}

fn merge_dead_ends(local: &[TopicDeadEnd], remote: &[TopicDeadEnd]) -> Vec<TopicDeadEnd> {
    let mut by_key: std::collections::BTreeMap<String, TopicDeadEnd> =
        std::collections::BTreeMap::new();
    for dead in local.iter().chain(remote.iter()) {
        let key = dead.approach.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        by_key
            .entry(key)
            .and_modify(|existing| {
                let incoming_newer = (dead.recorded_at_ms, dead.reason.as_str())
                    > (existing.recorded_at_ms, existing.reason.as_str());
                if !dead.reason.is_empty() && (incoming_newer || existing.reason.is_empty()) {
                    existing.reason = dead.reason.clone();
                }
                if dead.approach < existing.approach {
                    existing.approach = dead.approach.clone();
                }
                existing.evidence = merge_ci_strings(&existing.evidence, &dead.evidence, 8);
                existing.recorded_at_ms = existing.recorded_at_ms.max(dead.recorded_at_ms);
            })
            .or_insert_with(|| {
                let mut cloned = dead.clone();
                cloned.evidence = merge_ci_strings(&cloned.evidence, &[], 8);
                cloned
            });
    }
    by_key.into_values().take(MAX_DEAD_ENDS).collect()
}

fn merge_op_ids(local: &[String], remote: &[String]) -> Vec<String> {
    let mut set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for op in local.iter().chain(remote.iter()) {
        if !op.is_empty() {
            set.insert(op.clone());
        }
    }
    let mut out: Vec<String> = set.into_iter().collect();
    if out.len() > MAX_APPLIED_OPS {
        let excess = out.len() - MAX_APPLIED_OPS;
        out.drain(0..excess);
    }
    out
}

/// Deterministic, commutative, associative, and idempotent merge of two `TopicCard` replicas
/// edited concurrently on different hosts.
pub(crate) fn merge_topic_cards(local: &TopicCard, remote: &TopicCard) -> TopicCard {
    if local == remote {
        return local.clone();
    }

    let local_ops: HashSet<&str> = local.applied_op_ids.iter().map(String::as_str).collect();
    let remote_ops: HashSet<&str> = remote.applied_op_ids.iter().map(String::as_str).collect();
    let applied_op_ids = merge_op_ids(&local.applied_op_ids, &remote.applied_op_ids);

    // Deterministic tie-breaker for LWW scalar fields: (updated_at_ms, version, card_id, title).
    let remote_wins_scalar = (
        remote.updated_at_ms,
        remote.version,
        remote.card_id.as_str(),
        remote.title.as_str(),
    ) > (
        local.updated_at_ms,
        local.version,
        local.card_id.as_str(),
        local.title.as_str(),
    );
    let primary = if remote_wins_scalar { remote } else { local };
    let secondary = if remote_wins_scalar { local } else { remote };

    let claims = merge_claims(&local.claims, &remote.claims);
    let plain_triggers =
        merge_ci_strings(&local.plain_triggers, &remote.plain_triggers, MAX_TRIGGERS);
    let constraints = merge_ci_strings(&local.constraints, &remote.constraints, MAX_CONSTRAINTS);
    let rejected_dead_ends = merge_dead_ends(&local.rejected_dead_ends, &remote.rejected_dead_ends);
    let mut source_refs =
        merge_ci_strings(&local.source_refs, &remote.source_refs, MAX_SOURCE_REFS);
    for c in &claims {
        source_refs = merge_ci_strings(&source_refs, &c.evidence, MAX_SOURCE_REFS);
    }
    for d in &rejected_dead_ends {
        source_refs = merge_ci_strings(&source_refs, &d.evidence, MAX_SOURCE_REFS);
    }

    let created_at_ms = match (local.created_at_ms, remote.created_at_ms) {
        (0, r) => r,
        (l, 0) => l,
        (l, r) => l.min(r),
    };
    let updated_at_ms = local.updated_at_ms.max(remote.updated_at_ms);

    let deleted_at_ms = match (local.deleted_at_ms, remote.deleted_at_ms) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(del_ts), None) => (del_ts >= remote.updated_at_ms).then_some(del_ts),
        (None, Some(del_ts)) => (del_ts >= local.updated_at_ms).then_some(del_ts),
        (None, None) => None,
    };

    let card_id = if local.card_id <= remote.card_id {
        local.card_id.clone()
    } else {
        remote.card_id.clone()
    };

    let mut merged = TopicCard {
        card_id,
        topic_key: primary.topic_key.clone(),
        title: primary.title.clone(),
        store_key: primary.store_key.clone(),
        project_key: primary
            .project_key
            .clone()
            .or_else(|| secondary.project_key.clone()),
        org_id: primary.org_id.clone().or_else(|| secondary.org_id.clone()),
        plain_triggers,
        claims,
        constraints,
        rejected_dead_ends,
        source_refs,
        version: local.version.max(remote.version),
        created_at_ms,
        updated_at_ms,
        deleted_at_ms,
        actor_id: primary
            .actor_id
            .clone()
            .or_else(|| secondary.actor_id.clone()),
        origin_host_id: primary
            .origin_host_id
            .clone()
            .or_else(|| secondary.origin_host_id.clone()),
        applied_op_ids,
    };

    // Determine whether one replica strictly subsumes the other (fast-forward / replay) or whether
    // both hosts made concurrent edits that require advancing `version = max(v) + 1`.
    let local_subsumes = remote_ops.is_subset(&local_ops)
        && local.version >= remote.version
        && local.updated_at_ms >= remote.updated_at_ms;
    let remote_subsumes = local_ops.is_subset(&remote_ops)
        && remote.version >= local.version
        && remote.updated_at_ms >= local.updated_at_ms;

    if local_subsumes && !remote_subsumes {
        merged.version = local.version;
    } else if remote_subsumes && !local_subsumes {
        merged.version = remote.version;
    } else if !(local_subsumes && remote_subsumes) {
        // Concurrent divergence (disjoint applied_op_ids or incomparable states): bump version
        // deterministically so both hosts converge to the exact same version + payload.
        merged.version = local.version.max(remote.version).saturating_add(1);
    }

    merged
}

/// Persists a `TopicCard` into `entries` + `entries_fts`, merging deterministically with any
/// existing local card sharing the same `card_id` or `topic_key` in `incoming.store_key`.
/// Returns `(final_card, changed)`.
pub(crate) fn upsert_merged_topic_card_conn(
    conn: &Connection,
    incoming: &TopicCard,
) -> Result<(TopicCard, bool), String> {
    let mut existing: Option<(i64, TopicCard)> = None;
    {
        let mut stmt = conn
            .prepare("SELECT id, body FROM entries WHERE key = ?1 AND kind = ?2")
            .map_err(|e| format!("failed to query existing topic cards for merge: {e}"))?;
        let rows = stmt
            .query_map(params![incoming.store_key, TOPIC_CARD_KIND], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| format!("failed to read existing topic cards for merge: {e}"))?;
        for row in rows.flatten() {
            if let Ok(card) = sikemux_base::json::from_str::<TopicCard>(&row.1) {
                if card.card_id == incoming.card_id || card.topic_key == incoming.topic_key {
                    existing = Some((row.0, card));
                    break;
                }
            }
        }
    }

    let (old_row_id, final_card) = match existing {
        Some((old_id, local)) => {
            let merged = merge_topic_cards(&local, incoming);
            if merged == local {
                return Ok((local, false));
            }
            (Some(old_id), merged)
        }
        None => (None, incoming.clone()),
    };

    let row_id = stable_row_id(&final_card.card_id) as i64;
    let body_json = serde_json::to_string(&final_card)
        .map_err(|e| format!("failed to encode merged topic card: {e}"))?;
    let source_refs_json = serde_json::to_string(&final_card.source_refs)
        .map_err(|e| format!("failed to encode merged topic card source_refs: {e}"))?;
    let topics_json = serde_json::to_string(&final_card.plain_triggers)
        .map_err(|e| format!("failed to encode merged topic card triggers: {e}"))?;
    let (fts_text, fts_about, fts_why) = card_fts_fields(&final_card);

    conn.execute(
        "INSERT INTO stores (key, meta) VALUES (?1, '{}') ON CONFLICT(key) DO NOTHING",
        [&final_card.store_key],
    )
    .map_err(|e| format!("failed to ensure store for merged topic card: {e}"))?;

    if let Some(prev_id) = old_row_id {
        if prev_id != row_id {
            if let Ok(old_rowid) = conn.query_row(
                "SELECT rowid FROM entries WHERE key = ?1 AND kind = ?2 AND id = ?3 AND nth = 0",
                params![final_card.store_key, TOPIC_CARD_KIND, prev_id],
                |r| r.get::<_, i64>(0),
            ) {
                let _ = conn.execute("DELETE FROM entries_fts WHERE rowid = ?1", [old_rowid]);
            }
            let _ = conn.execute(
                "DELETE FROM entries WHERE key = ?1 AND kind = ?2 AND id = ?3 AND nth = 0",
                params![final_card.store_key, TOPIC_CARD_KIND, prev_id],
            );
        }
    }

    let rowid: i64 = conn
        .query_row(
            "INSERT INTO entries (
                 key, kind, id, nth, pos, body, updated_at_ms, deleted_at_ms,
                 entry_subtype, source_refs_json, topics_json
             )
             VALUES (?1, ?2, ?3, 0, 0, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(key, kind, id, nth) DO UPDATE SET
                 body = excluded.body,
                 updated_at_ms = excluded.updated_at_ms,
                 deleted_at_ms = excluded.deleted_at_ms,
                 entry_subtype = excluded.entry_subtype,
                 source_refs_json = excluded.source_refs_json,
                 topics_json = excluded.topics_json
             RETURNING rowid",
            params![
                final_card.store_key,
                TOPIC_CARD_KIND,
                row_id,
                body_json,
                final_card.updated_at_ms as i64,
                final_card.deleted_at_ms.map(|v| v as i64),
                TOPIC_CARD_KIND,
                source_refs_json,
                topics_json,
            ],
            |row| row.get(0),
        )
        .map_err(|e| format!("failed to upsert merged topic card: {e}"))?;

    let _ = conn.execute("DELETE FROM entries_fts WHERE rowid = ?1", [rowid]);
    if final_card.deleted_at_ms.is_none() {
        conn.execute(
            "INSERT INTO entries_fts (rowid, text, about, why) VALUES (?1, ?2, ?3, ?4)",
            params![rowid, fts_text, fts_about, fts_why],
        )
        .map_err(|e| format!("failed to index merged topic card fts: {e}"))?;
    }

    Ok((final_card, true))
}

/// Collects the most recently updated active `TopicCard`s across `store_keys`, capped by both card
/// count and serialized byte budget (for lightweight Iroh spawn delta catchup).
pub(crate) fn collect_recent_topic_cards_conn(
    conn: &Connection,
    store_keys: &[String],
    max_cards: usize,
    max_bytes: usize,
) -> Vec<TopicCard> {
    if store_keys.is_empty() || max_cards == 0 || max_bytes == 0 {
        return Vec::new();
    }
    let mut cards = Vec::new();
    for store_key in store_keys {
        let Ok(mut stmt) = conn.prepare(
            "SELECT body FROM entries
             WHERE key = ?1 AND kind = ?2 AND deleted_at_ms IS NULL
             ORDER BY updated_at_ms DESC
             LIMIT ?3",
        ) else {
            continue;
        };
        let Ok(rows) = stmt.query_map(
            params![store_key, TOPIC_CARD_KIND, max_cards as i64],
            |row| row.get::<_, String>(0),
        ) else {
            continue;
        };
        for raw in rows.flatten() {
            if let Ok(card) = sikemux_base::json::from_str::<TopicCard>(&raw) {
                cards.push(card);
            }
        }
    }
    sikemux_base::sort::by(&mut cards, |a, b| {
        b.updated_at_ms
            .cmp(&a.updated_at_ms)
            .then_with(|| a.card_id.cmp(&b.card_id))
    });
    let mut out = Vec::new();
    let mut used_bytes = 0usize;
    let mut seen_ids = HashSet::new();
    for card in cards {
        if out.len() >= max_cards {
            break;
        }
        if !seen_ids.insert(card.card_id.clone()) {
            continue;
        }
        let est = serde_json::to_vec(&card).map(|v| v.len()).unwrap_or(0);
        if !out.is_empty() && used_bytes.saturating_add(est) > max_bytes {
            break;
        }
        used_bytes = used_bytes.saturating_add(est);
        out.push(card);
    }
    out
}

/// Batch-looks up live Living Topic Card versions & tombstone states by canonical UUID `card_id`s
/// in a single SQLite query (<1 ms) for artifact projection staleness calculation.
pub(crate) fn lookup_topic_card_versions_conn(
    conn: &Connection,
    card_ids: &[String],
) -> Result<HashMap<String, TopicCardVersionState>, String> {
    let mut wanted: HashSet<&str> = HashSet::new();
    let mut row_ids: Vec<i64> = Vec::new();
    let mut seen_rows: HashSet<i64> = HashSet::new();
    for id in card_ids {
        let trimmed = id.trim();
        if trimmed.is_empty() || !wanted.insert(trimmed) {
            continue;
        }
        let row_id = stable_row_id(trimmed) as i64;
        if seen_rows.insert(row_id) {
            row_ids.push(row_id);
        }
    }
    if row_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let places = vec!["?"; row_ids.len()].join(", ");
    let sql = format!(
        "SELECT body FROM entries
         WHERE kind = ? AND id IN ({places})"
    );
    let mut values: Vec<rusqlite::types::Value> = Vec::with_capacity(1 + row_ids.len());
    values.push(TOPIC_CARD_KIND.to_owned().into());
    for row_id in row_ids {
        values.push(row_id.into());
    }
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("failed to prepare topic card version lookup: {e}"))?;
    let rows = stmt
        .query_map(params_from_iter(values), |row| row.get::<_, String>(0))
        .map_err(|e| format!("failed to query topic card versions: {e}"))?;
    let mut out = HashMap::new();
    for row in rows {
        let body = row.map_err(|e| format!("failed to read topic card version row: {e}"))?;
        let Ok(card) = sikemux_base::json::from_str::<TopicCard>(&body) else {
            continue;
        };
        if wanted.contains(card.card_id.as_str()) {
            out.insert(
                card.card_id.clone(),
                TopicCardVersionState {
                    card_id: card.card_id,
                    topic_key: card.topic_key,
                    title: card.title,
                    version: card.version,
                    updated_at_ms: card.updated_at_ms,
                    retired: card.deleted_at_ms.is_some(),
                },
            );
        }
    }
    Ok(out)
}

pub(crate) fn lookup_topic_card_versions(
    core: &Core,
    card_ids: &[String],
) -> HashMap<String, TopicCardVersionState> {
    if card_ids.is_empty() {
        return HashMap::new();
    }
    let db = core.memory().db.locked();
    lookup_topic_card_versions_conn(db.connection(), card_ids).unwrap_or_default()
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
    let allowed_pairs: HashSet<(&str, Option<&str>)> = keys.iter().copied().collect();
    let mut unique_store_keys: Vec<&str> = Vec::with_capacity(keys.len());
    for (sk, _) in &keys {
        if !unique_store_keys.contains(sk) {
            unique_store_keys.push(*sk);
        }
    }
    let places = vec!["?"; unique_store_keys.len()].join(", ");
    let sql = format!(
        "SELECT e.key, e.body, -bm25(entries_fts, 1.0, 2.0, 0.6) AS score
         FROM entries_fts
         JOIN entries e ON e.rowid = entries_fts.rowid
         WHERE entries_fts MATCH ?
           AND e.kind = ?
           AND e.deleted_at_ms IS NULL
           AND e.key IN ({places})
         ORDER BY score DESC
         LIMIT ?"
    );
    let mut values: Vec<rusqlite::types::Value> = Vec::with_capacity(3 + unique_store_keys.len());
    values.push(fts.into());
    values.push(TOPIC_CARD_KIND.to_owned().into());
    for sk in &unique_store_keys {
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
        let Ok(card) = sikemux_base::json::from_str::<TopicCard>(&body) else {
            continue;
        };
        if card.deleted_at_ms.is_some() {
            continue;
        }
        if !allowed_pairs.contains(&(store_key.as_str(), card.org_id.as_deref())) {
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

/// `research_save`: create, apply commutative additive deltas to, rewrite from Markdown/`fromFile`
/// (with `baseVersion` CAS), or retire a Living Topic Card, and synchronously refresh the local
/// read-only Markdown mirror (`<0.5 ms`).
pub(crate) async fn tool_save(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "research_save")?;
    let input: SaveParams =
        serde_json::from_value(request.params.clone()).map_err(|e| e.to_string())?;
    if input.markdown.is_some() && input.from_file.is_some() {
        return Err("pass either `markdown` or `fromFile`, not both".to_owned());
    }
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

        let markdown = match input.from_file.as_deref() {
            Some(path) => {
                let mut allowed_roots =
                    super::mirror::permitted_scope_dirs_for_project(&core, &project);
                if !project.trim().is_empty() {
                    allowed_roots.push(PathBuf::from(&project));
                }
                allowed_roots.push(std::env::temp_dir());
                let fallback_cwd =
                    (!project.trim().is_empty()).then(|| Path::new(project.as_str()));
                Some(read_from_file_checked(path, &allowed_roots, fallback_cwd)?)
            }
            None => input.markdown,
        };

        let origin_host_id = core.servers().any_core_id();
        let mirror_org_id = org_id.clone();
        let req = SaveCardRequest {
            store_key: store_key.clone(),
            project_key,
            org_id,
            card_id: input.card_id,
            topic_key: input.topic_key,
            title: input.title,
            triggers: input.triggers,
            add_claims: input.add_claims,
            add_constraints: input.add_constraints,
            add_dead_ends: input.add_dead_ends,
            sources: input.sources,
            markdown,
            base_version: input.base_version,
            retire: input.retire,
            op_id: input.op_id,
            origin_host_id,
            created_by: agent,
        };
        let result = {
            let mut db = core.memory().db.locked();
            save_topic_card_conn(db.connection_mut(), &req, epoch_ms())?
        };
        let mirror_path = super::mirror::sync_topic_card_for_core(
            &core,
            &store_key,
            mirror_org_id.as_deref(),
            &result.card.card_id,
        );
        if !result.idempotent_replay {
            let change_owner = (store_key != PERSONAL).then_some(store_key);
            core.memory().record_change(
                change_owner,
                format!(
                    "Saved topic card {} ({} v{})",
                    result.card.card_id, result.card.topic_key, result.card.version
                ),
            );
        }
        Ok(json!({
            "cardId": result.card.card_id,
            "topicKey": result.card.topic_key,
            "version": result.card.version,
            "ref": canonical_card_ref(&result.card),
            "mirrorPath": mirror_path.map(|p| p.display().to_string()),
            "created": result.created,
            "retired": result.card.deleted_at_ms.is_some(),
            "idempotentReplay": result.idempotent_replay,
            "opId": result.op_id,
        }))
    })
    .await
}

/// `research_ingest`: store an immutable primary source (zstd-compressed, SHA-256 deduplicated,
/// trust-classified) and refresh the local mirror (`sources/trusted/` for trusted sources,
/// `SOURCES.md` catalog-only for `external_untrusted`).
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
        let origin_host_id = core.servers().any_core_id();
        let now = epoch_ms();
        let mut metadata = serde_json::Map::new();
        metadata.insert("originHostId".into(), json!(origin_host_id));
        if let Some(pk) = project_key.as_deref() {
            metadata.insert("projectKey".into(), json!(pk));
        }
        metadata.insert("updatedAtMs".into(), json!(now));

        let res = ingest_source(
            &core,
            IngestSourceRequest {
                store_key,
                org_id,
                kind: input.kind.unwrap_or_else(|| "note".to_owned()),
                title: input.title,
                author: None,
                canonical_url: input.canonical_url,
                published_at: None,
                raw_text: input.text,
                trust_class: Some(input.trust_class.unwrap_or(TrustClass::ExternalUntrusted)),
                topics: Vec::new(),
                metadata: Value::Object(metadata),
                acl_fingerprint: None,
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
            "ingestedAt": res.source.ingested_at,
            "rawChars": res.source.raw_chars,
        }))
    })
    .await
}

fn format_window_text(win: &super::sources::SourceWindow) -> String {
    if win.trust_class.is_untrusted() {
        super::sources::format_untrusted_excerpt(&win.source_ref, &win.text)
    } else {
        win.text.clone()
    }
}

/// `research_read_source`: pull an anchored or paginated excerpt window from an ingested source.
/// Atomically marks the calling session untrusted before returning bytes from `external_untrusted`
/// sources and wraps untrusted text in a per-render random nonce XML envelope.
pub(crate) async fn tool_read_source(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "research_read_source")?;
    let input: ReadSourceParams =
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
            .or(parsed_anchor);
        let window_chars = input.window_chars.unwrap_or(3_600);

        if let Some(ext_taint) = core.space().taint().external_chat(&agent) {
            if !crate::server::peer_a2a::is_verified_same_org_a2a_consult(&core, &ext_taint)
                || !crate::server::space::taint::is_folder_within(&project, &ext_taint.bound_folder)
            {
                return Err(
                    "Blocked by external A2A ChatTaint sandbox: `research.read.source` is hard-blocked outside verified same-org bound-project consults."
                        .into(),
                );
            }
            let bound_scopes = resolve_bound_project_source_scopes(&core, &project);
            return match read_source_window_in_scopes(
                &core,
                &source_id,
                &bound_scopes,
                anchor.as_deref(),
                input.char_offset,
                window_chars,
                Some(&agent),
                true,
            )? {
                Some(win) => Ok(json!({
                    "sourceId": win.source_id,
                    "sourceRef": win.source_ref,
                    "title": win.title,
                    "trustClass": win.trust_class.as_str(),
                    "untrusted": win.trust_class.is_untrusted(),
                    "anchor": win.anchor,
                    "charStart": win.char_start,
                    "charEnd": win.char_end,
                    "totalChars": win.total_chars,
                    "text": format_window_text(&win),
                })),
                None => Err(format!(
                    "Blocked by external A2A ChatTaint sandbox: source `{source_id}` is not in the bound project's research scope."
                )),
            };
        }

        let caller_scopes = resolve_project_source_scopes(&core, &project);
        let caller_primary_store = caller_scopes.first().map(|(k, _)| k.clone());
        let mut candidate_orgs = Vec::new();
        for (_, org) in caller_scopes {
            if !candidate_orgs.contains(&org) {
                candidate_orgs.push(org);
            }
        }
        if candidate_orgs.is_empty() {
            candidate_orgs.push(None);
        }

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
                    let mut policy_scopes = Vec::new();
                    if !win.store_key.is_empty() {
                        policy_scopes.push(win.store_key.clone());
                    }
                    if let Some(org) = expected_org.as_deref() {
                        let canonical = crate::server::space::taint::canonical_org_key(org);
                        policy_scopes.push(format!("org:{canonical}"));
                    }
                    let egress_policy = core
                        .space()
                        .summary_egress()
                        .effective_for_scopes(&policy_scopes);
                    if let Some(policy) = egress_policy {
                        let taint_key = if win.store_key.is_empty() {
                            policy.scope_key.clone()
                        } else {
                            win.store_key.clone()
                        };
                        core.space().taint().mark_summary_only_with_excerpt(
                            &agent,
                            &taint_key,
                            Some(&win.text),
                        );
                        // Fail closed when caller's primary store cannot be resolved (neither
                        // caller_primary_store nor expected_org known -> treat as cross-scope).
                        let crosses_scope = match (caller_primary_store.as_deref(), expected_org.as_deref()) {
                            (Some(primary), _) => !win.store_key.is_empty() && primary != win.store_key,
                            (None, Some(_)) => true,
                            (None, None) => true,
                        } || expected_org.is_some();
                        if crosses_scope {
                            let project_root_path = std::path::Path::new(&project);
                            let report = crate::server::space::summary_egress::enforce_strict(
                                &crate::server::space::summary_egress::SummaryEgressRequest {
                                    text: &win.text,
                                    mode: crate::server::space::summary_egress::SummaryEgressMode::SanitizeToSummary,
                                    policy,
                                    source_refs: vec![win.source_ref.clone()],
                                    raw_source_excerpts: Vec::new(),
                                    project_root: (!project.is_empty()).then_some(project_root_path),
                                },
                            )
                            .map_err(|reason| {
                                format!(
                                    "Cross-boundary research read blocked by SummaryOnlyEgressGate: {reason}"
                                )
                            })?;
                            let sanitized_text = if win.trust_class.is_untrusted() {
                                super::sources::format_untrusted_excerpt(
                                    &win.source_ref,
                                    &report.sanitized_text,
                                )
                            } else {
                                report.sanitized_text
                            };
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
                                "summaryOnlyEnforced": true,
                                "redactedCategories": report.redacted_categories,
                                "strippedVerbatimBlocks": report.stripped_verbatim_blocks,
                                "attribution": report.attribution,
                                "text": sanitized_text,
                            }));
                        }
                    }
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
                        "text": format_window_text(&win),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::memory::db::Db;
    use crate::server::memory::dream::store::list_edges_for_store;
    use crate::server::memory::sources::{ingest_source_conn, read_source_window_conn};

    #[test]
    fn save_commutative_deltas_idempotency_retire_and_zero_edges() {
        let (mut db, _) = Db::open(None, "memory");
        let conn = db.connection_mut();
        let store_key = "repo:nodelike/sikemux";

        let src = ingest_source_conn(
            conn,
            &IngestSourceRequest {
                store_key: store_key.to_owned(),
                org_id: None,
                kind: "transcript".to_owned(),
                title: "Bitter Lesson Architecture Review".to_owned(),
                raw_text: "[00:01:00] Plain markdown + rg outperforms JSON query DSLs.\n\n[00:14:20] Keep mirror strictly read-only."
                    .to_owned(),
                trust_class: Some(TrustClass::ExternalUntrusted),
                ..Default::default()
            },
            1_000,
        )
        .expect("ingest source");
        let src_ref = format!("{}@00:14:20", src.source.source_id);

        // Create card with commutative additive deltas.
        let v1 = save_topic_card_conn(
            conn,
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                project_key: Some(store_key.to_owned()),
                topic_key: Some("markdown-mirror".to_owned()),
                title: Some("Disposable Markdown Mirror".to_owned()),
                triggers: vec!["markdown mirror".to_owned(), "bitter lesson".to_owned()],
                add_claims: vec![format!(
                    "Plain markdown + rg beats bespoke JSON query DSLs [{src_ref}]"
                )],
                add_constraints: vec!["Mirror must stay read-only under OS cache dir".to_owned()],
                add_dead_ends: vec![format!(
                    "**8-opcode patch DSL**: 2870 B schema and schema drift [{src_ref}]"
                )],
                sources: vec![src.source.source_id.clone()],
                op_id: Some("op-save-1".to_owned()),
                origin_host_id: Some("host-mac".to_owned()),
                created_by: "agent-1".to_owned(),
                ..Default::default()
            },
            2_000,
        )
        .expect("save v1");

        assert!(v1.created);
        assert!(!v1.idempotent_replay);
        assert_eq!(v1.card.version, 1);
        assert_eq!(v1.card.claims.len(), 1);
        let first_claim = v1.card.claims.first().expect("first claim");
        assert_eq!(first_claim.evidence, vec![src_ref.clone()]);
        assert_eq!(v1.card.rejected_dead_ends.len(), 1);
        let first_dead = v1.card.rejected_dead_ends.first().expect("first dead end");
        assert_eq!(first_dead.approach, "8-opcode patch DSL");
        assert_eq!(first_dead.reason, "2870 B schema and schema drift");

        // Zero write-only research `memory_edges` rows emitted.
        let edges = list_edges_for_store(conn, store_key, false).expect("list edges");
        assert!(edges.is_empty(), "research_save must not emit memory_edges");

        // Idempotent replay with same op_id does not bump version.
        let replay = save_topic_card_conn(
            conn,
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                card_id: Some(v1.card.card_id.clone()),
                add_claims: vec!["Should be ignored on replay".to_owned()],
                op_id: Some("op-save-1".to_owned()),
                created_by: "agent-1".to_owned(),
                ..Default::default()
            },
            2_500,
        )
        .expect("idempotent replay");
        assert!(replay.idempotent_replay);
        assert_eq!(replay.card.version, 1);

        // Concurrent worker appends another claim commutatively -> v2 keeps both.
        let v2 = save_topic_card_conn(
            conn,
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                topic_key: Some("markdown-mirror".to_owned()),
                add_claims: vec!["Untrusted bodies stay out of sources/trusted/".to_owned()],
                created_by: "agent-2".to_owned(),
                ..Default::default()
            },
            3_000,
        )
        .expect("save v2");
        assert_eq!(v2.card.version, 2);
        assert_eq!(v2.card.claims.len(), 2);

        // Anchored read window wraps untrusted excerpt in nonce XML boundary.
        let win = read_source_window_conn(
            conn,
            &src.source.source_id,
            None,
            Some("00:14:20"),
            None,
            1_000,
        )
        .expect("read window")
        .expect("window exists");
        assert!(win.trust_class.is_untrusted());
        let framed = format_window_text(&win);
        assert!(framed.starts_with("<source-excerpt-"));
        assert!(framed.contains("untrusted=\"true\""));
        assert!(framed.contains("Keep mirror strictly read-only."));

        // Retire soft-deletes card & removes it from active FTS search.
        let retired = save_topic_card_conn(
            conn,
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                card_id: Some(v1.card.card_id.clone()),
                retire: true,
                created_by: "agent-1".to_owned(),
                ..Default::default()
            },
            4_000,
        )
        .expect("retire");
        assert_eq!(retired.card.version, 3);
        assert_eq!(retired.card.deleted_at_ms, Some(4_000));
        let hits = search_topic_cards_scoped_conn(
            conn,
            &[(store_key.to_owned(), None)],
            "bitter lesson",
            5,
        )
        .expect("search after retire");
        assert!(hits.is_empty());
    }

    #[test]
    fn save_markdown_enforces_base_version_cas_and_parses_canonical_format() {
        let (mut db, _) = Db::open(None, "memory");
        let conn = db.connection_mut();
        let store_key = "repo:nodelike/sikemux";

        let initial_md = "\
---
triggers: [\"cas rewrite\", \"markdown save\"]
sources: [\"src-019b4a11-0000-7000-8000-000000000001\"]
---

# Mirror Write Path

## Claims

- Commutative deltas avoid merge conflicts [src-019b4a11-0000-7000-8000-000000000001@p1]

## Constraints

- Always validate baseVersion on full rewrites

## Dead Ends

- **Bidirectional watcher**: Causes rename races and loses agent ID
";
        let v1 = save_topic_card_conn(
            conn,
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                topic_key: Some("mirror-write-path".to_owned()),
                markdown: Some(initial_md.to_owned()),
                created_by: "agent-1".to_owned(),
                ..Default::default()
            },
            10_000,
        )
        .expect("create from markdown");
        assert_eq!(v1.card.version, 1);
        assert_eq!(v1.card.title, "Mirror Write Path");
        assert_eq!(v1.card.plain_triggers, vec!["cas rewrite", "markdown save"]);
        assert_eq!(v1.card.claims.len(), 1);
        assert_eq!(
            v1.card.claims.first().expect("first claim").evidence,
            vec!["src-019b4a11-0000-7000-8000-000000000001@p1"]
        );
        assert_eq!(
            v1.card.constraints,
            vec!["Always validate baseVersion on full rewrites"]
        );
        assert_eq!(v1.card.rejected_dead_ends.len(), 1);
        assert_eq!(
            v1.card
                .rejected_dead_ends
                .first()
                .expect("first dead end")
                .approach,
            "Bidirectional watcher"
        );

        // Missing baseVersion on existing-card markdown rewrite is rejected.
        let missing_cas = save_topic_card_conn(
            conn,
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                card_id: Some(v1.card.card_id.clone()),
                markdown: Some("# Updated\n\n## Claims\n\n- New claim\n".to_owned()),
                created_by: "agent-2".to_owned(),
                ..Default::default()
            },
            11_000,
        )
        .expect_err("must require baseVersion");
        assert!(missing_cas.contains("baseVersion is required"));

        // Stale baseVersion is rejected with version conflict.
        let stale_cas = save_topic_card_conn(
            conn,
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                card_id: Some(v1.card.card_id.clone()),
                markdown: Some("# Updated\n\n## Claims\n\n- New claim\n".to_owned()),
                base_version: Some(99),
                created_by: "agent-2".to_owned(),
                ..Default::default()
            },
            11_500,
        )
        .expect_err("must reject stale baseVersion");
        assert!(stale_cas.contains("version conflict"));

        // Matching baseVersion succeeds and bumps to v2.
        let v2 = save_topic_card_conn(
            conn,
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                card_id: Some(v1.card.card_id.clone()),
                markdown: Some(
                    "# Mirror Write Path v2\n\n## Claims\n\n- Consolidated clean claim\n\n## Constraints\n\n_None._\n\n## Dead Ends\n\n_None._\n"
                        .to_owned(),
                ),
                base_version: Some(1),
                created_by: "agent-2".to_owned(),
                ..Default::default()
            },
            12_000,
        )
        .expect("rewrite with matching baseVersion");
        assert_eq!(v2.card.version, 2);
        assert_eq!(v2.card.title, "Mirror Write Path v2");
        assert_eq!(v2.card.claims.len(), 1);
        assert_eq!(
            v2.card.claims.first().expect("v2 claim").text,
            "Consolidated clean claim"
        );
        assert!(v2.card.constraints.is_empty());
        assert!(v2.card.rejected_dead_ends.is_empty());
    }

    #[test]
    fn org_scope_save_redacts_secrets_before_persistence() {
        let (mut db, _) = Db::open(None, "memory");
        let conn = db.connection_mut();
        let res = save_topic_card_conn(
            conn,
            &SaveCardRequest {
                store_key: "org:acme:wide".to_owned(),
                org_id: Some("acme".to_owned()),
                topic_key: Some("deploy-keys".to_owned()),
                title: Some("Deploy Notes".to_owned()),
                add_claims: vec![
                    "Never store sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 in cards"
                        .to_owned(),
                ],
                created_by: "agent-1".to_owned(),
                ..Default::default()
            },
            20_000,
        )
        .expect("org save");
        let redacted_claim = res.card.claims.first().expect("org claim");
        assert!(!redacted_claim
            .text
            .contains("sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789"));
        assert!(redacted_claim.text.contains("<redacted>"));
    }

    #[test]
    fn from_file_enforces_allowed_roots_and_rejects_symlinks() {
        let allowed = tempfile::tempdir().expect("allowed");
        let outside = tempfile::tempdir().expect("outside");

        let ok_file = allowed.path().join("draft.md");
        fs::write(&ok_file, "# Draft\n\n## Claims\n\n- Allowed\n").unwrap();
        let body = read_from_file_checked(
            ok_file.to_str().unwrap(),
            &[allowed.path().to_path_buf()],
            None,
        )
        .expect("allowed draft");
        assert!(body.contains("Allowed"));

        let secret_file = outside.path().join("secret.md");
        fs::write(&secret_file, "SECRET").unwrap();
        let err = read_from_file_checked(
            secret_file.to_str().unwrap(),
            &[allowed.path().to_path_buf()],
            None,
        )
        .expect_err("must reject outside path");
        assert!(err.contains("must be inside"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link = allowed.path().join("escape.md");
            symlink(&secret_file, &link).unwrap();
            let err = read_from_file_checked(
                link.to_str().unwrap(),
                &[allowed.path().to_path_buf()],
                None,
            )
            .expect_err("must reject symlink");
            assert!(err.contains("symlink"));
        }
    }

    #[test]
    fn merge_topic_cards_is_commutative_idempotent_and_converges() {
        let (mut db_a, _) = Db::open(None, "memory");
        let (mut db_b, _) = Db::open(None, "memory");
        let store_key = "org:acme";

        let base = save_topic_card_conn(
            db_a.connection_mut(),
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                org_id: Some("acme".to_owned()),
                topic_key: Some("sync-merge".to_owned()),
                title: Some("Sync Merge".to_owned()),
                add_claims: vec!["Base claim".to_owned()],
                triggers: vec!["sync".to_owned()],
                created_by: "host-a".to_owned(),
                op_id: Some("op-1".to_owned()),
                ..Default::default()
            },
            10_000,
        )
        .unwrap()
        .card;
        upsert_merged_topic_card_conn(db_b.connection_mut(), &base).unwrap();

        let a_v2 = save_topic_card_conn(
            db_a.connection_mut(),
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                org_id: Some("acme".to_owned()),
                card_id: Some(base.card_id.clone()),
                add_claims: vec!["Claim from A".to_owned()],
                add_constraints: vec!["Constraint A".to_owned()],
                created_by: "host-a".to_owned(),
                op_id: Some("op-a".to_owned()),
                ..Default::default()
            },
            11_000,
        )
        .unwrap()
        .card;

        let b_v2 = save_topic_card_conn(
            db_b.connection_mut(),
            &SaveCardRequest {
                store_key: store_key.to_owned(),
                org_id: Some("acme".to_owned()),
                card_id: Some(base.card_id.clone()),
                add_claims: vec!["Claim from B".to_owned()],
                add_constraints: vec!["Constraint B".to_owned()],
                created_by: "host-b".to_owned(),
                op_id: Some("op-b".to_owned()),
                ..Default::default()
            },
            12_000,
        )
        .unwrap()
        .card;

        let ab = merge_topic_cards(&a_v2, &b_v2);
        let ba = merge_topic_cards(&b_v2, &a_v2);
        assert_eq!(ab.version, ba.version);
        assert!(ab.version >= 3);
        assert_eq!(ab.claims.len(), 3);
        assert_eq!(ab.claims.len(), ba.claims.len());
        assert_eq!(ab.applied_op_ids, ba.applied_op_ids);
        assert_eq!(ab.constraints, ba.constraints);

        // Idempotent: merging the converged card again does not bump version.
        let ab_again = merge_topic_cards(&ab, &ba);
        assert_eq!(ab_again.version, ab.version);
        assert_eq!(ab_again.claims.len(), ab.claims.len());
    }
}
