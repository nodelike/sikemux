//! Fail-closed ACL enforcement for External MCP Export.
//!
//! Every query, listing, count, snippet, and direct-ID read MUST pass through these checks.
//! Missing, malformed, or non-matching ACLs always fail closed (`false`), and unauthorized
//! resources are omitted before counting or returning identical "not found" errors.

use std::collections::BTreeSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::server::memory::research::{TopicCard, TOPIC_CARD_KIND};
use crate::server::memory::sources::{format_untrusted_excerpt, SourceSummary, TrustClass};
use crate::server::saas_ingest::store::load_resource_acl_conn;
use crate::server::saas_ingest::types::{AclPolicy, AclScope};

use super::tokens::AuthenticatedExportCaller;

/// Computes the strict candidate `(store_key, org_id)` pairs that `caller` is even permitted to
/// scan in SQLite. Individual resources inside those stores are still checked against their exact
/// row-level `research_acls` policy before any data or count is returned.
pub(crate) fn candidate_scopes_for_caller(
    conn: &Connection,
    caller: &AuthenticatedExportCaller,
) -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let mut seen: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    let mut push = |sk: String, org: Option<String>| {
        if sk.trim().is_empty() {
            return;
        }
        if seen.insert((sk.clone(), org.clone())) {
            out.push((sk, org));
        }
    };

    if caller.allows_scope(AclScope::Personal) {
        push("personal".to_owned(), None);
    }

    if caller.allows_scope(AclScope::Project) {
        for pk in &caller.allowed_project_keys {
            if let Some(org_from_key) = org_from_store_key(pk) {
                if caller.allows_org(org_from_key) {
                    push(pk.clone(), Some(org_from_key.to_owned()));
                }
            } else {
                push(pk.clone(), None);
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT DISTINCT org_id FROM sources WHERE store_key = ?1 AND org_id IS NOT NULL",
                ) {
                    if let Ok(rows) = stmt.query_map([pk], |row| row.get::<_, String>(0)) {
                        for org in rows.flatten() {
                            if caller.allows_org(&org) {
                                push(pk.clone(), Some(org));
                            }
                        }
                    }
                }
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT DISTINCT json_extract(body, '$.orgId')
                     FROM entries
                     WHERE key = ?1 AND kind = ?2 AND deleted_at_ms IS NULL
                       AND json_extract(body, '$.orgId') IS NOT NULL",
                ) {
                    if let Ok(rows) =
                        stmt.query_map(params![pk, TOPIC_CARD_KIND], |row| row.get::<_, String>(0))
                    {
                        for org in rows.flatten() {
                            if caller.allows_org(&org) {
                                push(pk.clone(), Some(org));
                            }
                        }
                    }
                }
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT DISTINCT org_id FROM research_acls WHERE store_key = ?1 AND org_id IS NOT NULL",
                ) {
                    if let Ok(rows) = stmt.query_map([pk], |row| row.get::<_, String>(0)) {
                        for org in rows.flatten() {
                            if caller.allows_org(&org) {
                                push(pk.clone(), Some(org));
                            }
                        }
                    }
                }
            }
        }
    }

    if caller.allows_scope(AclScope::Org) {
        for canon_org in &caller.allowed_org_ids {
            push(format!("org:{canon_org}:wide"), Some(canon_org.clone()));
            push(format!("org:{canon_org}:billing"), Some(canon_org.clone()));
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT store_key, org_id FROM sources WHERE org_id IS NOT NULL AND archived_at IS NULL",
        ) {
            if let Ok(rows) =
                stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
            {
                for (sk, org) in rows.flatten() {
                    if sk.starts_with("org:") && caller.allows_org(&org) {
                        push(sk, Some(org));
                    }
                }
            }
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT store_key, org_id FROM research_acls WHERE org_id IS NOT NULL AND store_key LIKE 'org:%'",
        ) {
            if let Ok(rows) =
                stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
            {
                for (sk, org) in rows.flatten() {
                    if caller.allows_org(&org) {
                        push(sk, Some(org));
                    }
                }
            }
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT key FROM entries WHERE kind = ?1 AND deleted_at_ms IS NULL AND key LIKE 'org:%'",
        ) {
            if let Ok(rows) = stmt.query_map([TOPIC_CARD_KIND], |row| row.get::<_, String>(0)) {
                for sk in rows.flatten() {
                    if let Some(org) = org_from_store_key(&sk) {
                        if caller.allows_org(org) {
                            push(sk.clone(), Some(org.to_owned()));
                        }
                    }
                }
            }
        }
    }

    out
}

/// Builds a fail-closed SQLite ACL predicate over column expressions (`scope`, `store_key`,
/// `org_id`, `principals_json`) so FTS5 and `ORDER BY ... LIMIT` queries filter unauthorized rows
/// inside SQLite before `LIMIT` is applied.
pub(crate) fn build_acl_sql_predicate(
    caller: &AuthenticatedExportCaller,
    allowed_raw_org_ids: &BTreeSet<String>,
    scope_filter: Option<AclScope>,
    scope_expr: &str,
    store_key_expr: &str,
    org_id_expr: &str,
    principals_expr: &str,
) -> Option<(String, Vec<rusqlite::types::Value>)> {
    if caller.principals.is_empty() {
        return None;
    }

    let personal_principals: Vec<&str> = caller
        .principals
        .iter()
        .map(String::as_str)
        .filter(|p| !p.starts_with("org:"))
        .collect();
    let all_principals: Vec<&str> = caller.principals.iter().map(String::as_str).collect();

    let mut org_candidates: BTreeSet<&str> =
        caller.allowed_org_ids.iter().map(String::as_str).collect();
    for raw in allowed_raw_org_ids {
        org_candidates.insert(raw.as_str());
    }
    let org_list: Vec<&str> = org_candidates.into_iter().collect();

    let mut branches: Vec<String> = Vec::new();
    let mut values: Vec<rusqlite::types::Value> = Vec::new();

    if caller.allows_scope(AclScope::Personal)
        && scope_filter.is_none_or(|s| s == AclScope::Personal)
        && !personal_principals.is_empty()
    {
        let p_places = vec!["?"; personal_principals.len()].join(", ");
        branches.push(format!(
            "({scope_expr} = 'personal' AND {store_key_expr} = 'personal' AND {org_id_expr} IS NULL \
             AND EXISTS (SELECT 1 FROM json_each({principals_expr}) je WHERE lower(trim(je.value)) IN ({p_places})))"
        ));
        for p in &personal_principals {
            values.push((*p).to_owned().into());
        }
    }

    if caller.allows_scope(AclScope::Project)
        && scope_filter.is_none_or(|s| s == AclScope::Project)
        && !caller.allowed_project_keys.is_empty()
    {
        let pk_list: Vec<&str> = caller
            .allowed_project_keys
            .iter()
            .map(String::as_str)
            .collect();
        let pk_places = vec!["?"; pk_list.len()].join(", ");
        let p_places = vec!["?"; all_principals.len()].join(", ");
        let org_clause = if org_list.is_empty() {
            format!("{org_id_expr} IS NULL")
        } else {
            let o_places = vec!["?"; org_list.len()].join(", ");
            format!("({org_id_expr} IS NULL OR {org_id_expr} IN ({o_places}))")
        };
        branches.push(format!(
            "({scope_expr} = 'project' AND {store_key_expr} IN ({pk_places}) AND {org_clause} \
             AND EXISTS (SELECT 1 FROM json_each({principals_expr}) je WHERE lower(trim(je.value)) IN ({p_places})))"
        ));
        for pk in &pk_list {
            values.push((*pk).to_owned().into());
        }
        for org in &org_list {
            values.push((*org).to_owned().into());
        }
        for p in &all_principals {
            values.push((*p).to_owned().into());
        }
    }

    if caller.allows_scope(AclScope::Org)
        && scope_filter.is_none_or(|s| s == AclScope::Org)
        && !org_list.is_empty()
    {
        let o_places = vec!["?"; org_list.len()].join(", ");
        let p_places = vec!["?"; all_principals.len()].join(", ");
        branches.push(format!(
            "({scope_expr} = 'org' AND {org_id_expr} IS NOT NULL AND {org_id_expr} IN ({o_places}) \
             AND EXISTS (SELECT 1 FROM json_each({principals_expr}) je WHERE lower(trim(je.value)) IN ({p_places})))"
        ));
        for org in &org_list {
            values.push((*org).to_owned().into());
        }
        for p in &all_principals {
            values.push((*p).to_owned().into());
        }
    }

    if branches.is_empty() {
        return None;
    }
    Some((format!("({})", branches.join(" OR ")), values))
}

/// Core fail-closed authorization check for an `AclPolicy` on a resource in `(store_key, org_id)`.
pub(crate) fn authorize_acl_policy(
    caller: &AuthenticatedExportCaller,
    store_key: &str,
    org_id: Option<&str>,
    acl: &AclPolicy,
) -> bool {
    if !caller.allows_scope(acl.scope) {
        return false;
    }
    if acl.principals.is_empty() || caller.principals.is_empty() {
        return false;
    }

    match acl.scope {
        AclScope::Personal => {
            if store_key != "personal" || org_id.is_some() || store_key.starts_with("org:") {
                return false;
            }
            // Personal resources NEVER match org-wide wildcard principals.
            acl.principals
                .iter()
                .any(|p| !p.starts_with("org:") && caller.principals.contains(p))
        }
        AclScope::Project => {
            if !caller.allowed_project_keys.contains(store_key) {
                return false;
            }
            if let Some(oid) = org_id {
                if !caller.allows_org(oid) {
                    return false;
                }
            } else if let Some(oid) = org_from_store_key(store_key) {
                if !caller.allows_org(oid) {
                    return false;
                }
            }
            acl.principals.iter().any(|p| caller.principals.contains(p))
        }
        AclScope::Org => {
            let Some(oid) = org_id else {
                return false;
            };
            if !caller.allows_org(oid) {
                return false;
            }
            // Enforce exact principal intersection (e.g. `org:<org>:billing` stays invisible to
            // callers who only carry `org:<org>:member`).
            acl.principals.iter().any(|p| caller.principals.contains(p))
        }
    }
}

/// Loads the effective ACL for a source (fail-closed: returns `None` if missing, invalid, or on DB error).
pub(crate) fn effective_source_acl_conn(
    conn: &Connection,
    source: &SourceSummary,
) -> Option<AclPolicy> {
    match load_resource_acl_conn(conn, "source", &source.source_id) {
        Ok(Some(rec)) => {
            if rec.store_key != source.store_key || rec.org_id != source.org_id {
                return None;
            }
            return Some(rec.policy);
        }
        Ok(None) => {}
        Err(_) => return None,
    }
    source
        .metadata
        .get("acl")
        .and_then(|v| serde_json::from_value::<AclPolicy>(v.clone()).ok())
        .map(|raw| AclPolicy::new(raw.scope, raw.principals))
}

/// Fail-closed check whether `caller` may see or read `source`.
pub(crate) fn authorize_source_conn(
    conn: &Connection,
    caller: &AuthenticatedExportCaller,
    source: &SourceSummary,
) -> bool {
    if source.archived_at.is_some() {
        return false;
    }
    let Some(acl) = effective_source_acl_conn(conn, source) else {
        return false;
    };
    authorize_acl_policy(caller, &source.store_key, source.org_id.as_deref(), &acl)
}

/// Loads a `SourceSummary` by ID (regardless of store) and returns it ONLY if `caller` is
/// authorized to view it.
pub(crate) fn load_authorized_source_summary_conn(
    conn: &Connection,
    caller: &AuthenticatedExportCaller,
    source_id: &str,
) -> Option<SourceSummary> {
    let row = conn
        .query_row(
            "SELECT source_id, store_key, org_id, kind, title, author, canonical_url,
                    published_at, ingested_at, content_sha256, trust_class, raw_chars, raw_bytes,
                    metadata_json, topics_json, distill_status, last_mined_at, archived_at
             FROM sources
             WHERE source_id = ?1 AND archived_at IS NULL
             LIMIT 1",
            params![source_id],
            |row| {
                let trust_raw: String = row.get(10)?;
                let metadata_raw: String = row.get(13)?;
                let topics_raw: String = row.get(14)?;
                let distill_raw: String = row.get(15)?;
                Ok(SourceSummary {
                    source_id: row.get(0)?,
                    store_key: row.get(1)?,
                    org_id: row.get(2)?,
                    kind: row.get(3)?,
                    title: row.get(4)?,
                    author: row.get(5)?,
                    canonical_url: row.get(6)?,
                    published_at: row.get::<_, Option<i64>>(7)?.map(|v| v.max(0) as u64),
                    ingested_at: row.get::<_, i64>(8)?.max(0) as u64,
                    content_sha256: row.get(9)?,
                    trust_class: TrustClass::from_str(&trust_raw)
                        .unwrap_or(TrustClass::ExternalUntrusted),
                    raw_chars: row.get::<_, i64>(11)?.max(0) as usize,
                    raw_bytes: row.get::<_, i64>(12)?.max(0) as usize,
                    metadata: sikemux_base::json::from_str(&metadata_raw)
                        .unwrap_or_else(|_| json!({})),
                    topics: sikemux_base::json::from_str(&topics_raw).unwrap_or_default(),
                    distill_status: crate::server::memory::sources::DistillStatus::from_str(
                        &distill_raw,
                    )
                    .unwrap_or_default(),
                    last_mined_at: row.get::<_, Option<i64>>(16)?.map(|v| v.max(0) as u64),
                    archived_at: row.get::<_, Option<i64>>(17)?.map(|v| v.max(0) as u64),
                })
            },
        )
        .optional()
        .ok()
        .flatten()?;

    authorize_source_conn(conn, caller, &row).then_some(row)
}

/// Fail-closed check whether `caller` may see or read `card`.
pub(crate) fn authorize_card_conn(
    conn: &Connection,
    caller: &AuthenticatedExportCaller,
    card: &TopicCard,
) -> bool {
    if card.deleted_at_ms.is_some() {
        return false;
    }
    let Ok(Some(rec)) = load_resource_acl_conn(conn, "topic_card", &card.card_id) else {
        return false;
    };
    if rec.store_key != card.store_key || rec.org_id != card.org_id {
        return false;
    }
    authorize_acl_policy(caller, &card.store_key, card.org_id.as_deref(), &rec.policy)
}

/// Parses `src:<source_id>[@anchor]` or raw `src-<uuid>[@anchor]` into `(source_id, anchor)`.
pub(crate) fn parse_source_ref(raw: &str) -> Option<(&str, Option<&str>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let body = trimmed.strip_prefix("src:").unwrap_or(trimmed);
    let (id, anchor) = match body.split_once('@') {
        Some((id, anc)) => (id.trim(), (!anc.trim().is_empty()).then_some(anc.trim())),
        None => (body.trim(), None),
    };
    (!id.is_empty()).then_some((id, anchor))
}

/// Renders a source title, wrapping untrusted titles with randomized taint delimiters.
pub(crate) fn render_source_title(source: &SourceSummary) -> String {
    if source.trust_class.is_untrusted() {
        format_untrusted_excerpt(&format!("src:{}:title", source.source_id), &source.title)
    } else {
        source.title.clone()
    }
}

/// Builds a standardized citation JSON object from a `SourceSummary`.
pub(crate) fn source_citation_json(source: &SourceSummary) -> Value {
    let saas = source.metadata.get("saas");
    let connector = saas
        .and_then(|s| s.get("connector"))
        .and_then(Value::as_str);
    let external_id = saas
        .and_then(|s| s.get("externalId"))
        .and_then(Value::as_str);
    let updated_at_ms = saas
        .and_then(|s| s.get("updatedAtMs"))
        .and_then(Value::as_u64)
        .or(source.published_at)
        .unwrap_or(source.ingested_at);
    json!({
        "sourceId": source.source_id,
        "title": render_source_title(source),
        "kind": source.kind,
        "connector": connector,
        "externalId": external_id,
        "canonicalUrl": source.canonical_url,
        "updatedAtMs": updated_at_ms,
        "trustClass": source.trust_class.as_str(),
        "untrusted": source.trust_class.is_untrusted(),
    })
}

fn org_from_store_key(store_key: &str) -> Option<&str> {
    store_key
        .strip_prefix("org:")
        .and_then(|rest| rest.split(':').next())
        .filter(|s| !s.is_empty())
}
