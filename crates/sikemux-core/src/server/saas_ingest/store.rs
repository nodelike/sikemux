//! SQLite persistence for passive SaaS ingestion:
//! - Cursor/watermark + exponential backoff persistence (`saas_sync_cursors`).
//! - Stable `(connector, account_id, external_id)` deduplication and in-place update
//!   (`saas_ingested_items`).
//! - Hard-enforced `trust_class = external_untrusted` primary source ingestion.
//! - Fail-closed ACL -> store boundary validation (`research_acls`).
//! - ACL-partitioned automatic citation linking onto Living Topic Cards.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::types::{
    AclPolicy, AclScope, NormalizedSaasRecord, SaasConnectorKind, SyncBatch, SyncCursorState,
    SyncRunReport,
};
use crate::server::memory::dream::store::verify_org_partition;
use crate::server::memory::research::{
    load_topic_card_by_topic_key_conn, normalize_topic_key, save_topic_card_conn, SaveCardRequest,
    TopicCard, TOPIC_CARD_KIND,
};
use crate::server::memory::sources::{
    ingest_source_conn, strip_prompt_smuggling_unicode, update_source_in_place_conn,
    IngestSourceRequest, TrustClass,
};
use crate::server::space::taint::canonical_org_key;

const PERSONAL_STORE: &str = "personal";
const MAX_BACKOFF_MS: u64 = 60 * 60 * 1_000;
const BASE_BACKOFF_MS: u64 = 30_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResourceAcl {
    pub(crate) resource_kind: String,
    pub(crate) resource_id: String,
    pub(crate) store_key: String,
    pub(crate) org_id: Option<String>,
    pub(crate) policy: AclPolicy,
}

#[derive(Clone, Debug)]
struct ExistingIngestedItem {
    source_id: String,
    store_key: String,
    org_id: Option<String>,
    content_sha256: String,
    canonical_url: Option<String>,
    acl_scope: String,
    acl_principals_json: String,
}

pub(crate) fn load_cursor_conn(
    conn: &Connection,
    connector: SaasConnectorKind,
    account_id: &str,
    scope_key: &str,
) -> Result<Option<SyncCursorState>, String> {
    conn.query_row(
        "SELECT connector, account_id, scope_key, org_id, cursor, last_sync_at, last_success_at,
                next_allowed_at, consecutive_errors, last_error, items_ingested
         FROM saas_sync_cursors
         WHERE connector = ?1 AND account_id = ?2 AND scope_key = ?3",
        params![connector.as_str(), account_id, scope_key],
        row_to_cursor_state,
    )
    .optional()
    .map_err(|e| format!("failed to load saas sync cursor: {e}"))
}

pub(crate) fn list_cursors_conn(conn: &Connection) -> Result<Vec<SyncCursorState>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT connector, account_id, scope_key, org_id, cursor, last_sync_at, last_success_at,
                    next_allowed_at, consecutive_errors, last_error, items_ingested
             FROM saas_sync_cursors
             ORDER BY connector, account_id, scope_key",
        )
        .map_err(|e| format!("failed to prepare saas cursor list: {e}"))?;
    let rows = stmt
        .query_map([], row_to_cursor_state)
        .map_err(|e| format!("failed to query saas cursors: {e}"))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| format!("failed to read saas cursor row: {e}"))?);
    }
    Ok(out)
}

fn row_to_cursor_state(row: &rusqlite::Row<'_>) -> rusqlite::Result<SyncCursorState> {
    let conn_str: String = row.get(0)?;
    let connector = SaasConnectorKind::parse(&conn_str).unwrap_or(SaasConnectorKind::Slack);
    Ok(SyncCursorState {
        connector,
        account_id: row.get(1)?,
        scope_key: row.get(2)?,
        org_id: row.get(3)?,
        cursor: row.get(4)?,
        last_sync_at: row
            .get::<_, Option<i64>>(5)?
            .and_then(|v| u64::try_from(v).ok()),
        last_success_at: row
            .get::<_, Option<i64>>(6)?
            .and_then(|v| u64::try_from(v).ok()),
        next_allowed_at: row.get::<_, i64>(7)?.max(0) as u64,
        consecutive_errors: row.get::<_, i64>(8)?.max(0) as u32,
        last_error: row.get(9)?,
        items_ingested: row.get::<_, i64>(10)?.max(0) as u64,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_cursor_success_conn(
    conn: &Connection,
    connector: SaasConnectorKind,
    account_id: &str,
    scope_key: &str,
    org_id: Option<&str>,
    next_cursor: Option<&str>,
    added_items: usize,
    now_ms: u64,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO saas_sync_cursors (
            connector, account_id, scope_key, org_id, cursor,
            last_sync_at, last_success_at, next_allowed_at,
            consecutive_errors, last_error, items_ingested
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, 0, 0, NULL, ?7)
         ON CONFLICT(connector, account_id, scope_key) DO UPDATE SET
            org_id = COALESCE(excluded.org_id, saas_sync_cursors.org_id),
            cursor = COALESCE(excluded.cursor, saas_sync_cursors.cursor),
            last_sync_at = excluded.last_sync_at,
            last_success_at = excluded.last_success_at,
            next_allowed_at = 0,
            consecutive_errors = 0,
            last_error = NULL,
            items_ingested = saas_sync_cursors.items_ingested + excluded.items_ingested",
        params![
            connector.as_str(),
            account_id,
            scope_key,
            org_id,
            next_cursor,
            now_ms as i64,
            added_items as i64,
        ],
    )
    .map_err(|e| format!("failed to persist saas sync cursor success: {e}"))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_cursor_failure_conn(
    conn: &Connection,
    connector: SaasConnectorKind,
    account_id: &str,
    scope_key: &str,
    org_id: Option<&str>,
    retry_after_ms: Option<u64>,
    error_msg: &str,
    now_ms: u64,
) -> Result<u64, String> {
    let prev_errors: u32 = conn
        .query_row(
            "SELECT consecutive_errors FROM saas_sync_cursors
             WHERE connector = ?1 AND account_id = ?2 AND scope_key = ?3",
            params![connector.as_str(), account_id, scope_key],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(|e| format!("failed to query cursor errors: {e}"))?
        .unwrap_or(0)
        .max(0) as u32;
    let next_errors = prev_errors.saturating_add(1);
    let exp_backoff = BASE_BACKOFF_MS
        .saturating_mul(1u64 << next_errors.min(8))
        .min(MAX_BACKOFF_MS);
    let wait_ms = retry_after_ms.unwrap_or(exp_backoff).min(MAX_BACKOFF_MS);
    let next_allowed_at = now_ms.saturating_add(wait_ms);
    let clipped_error: String = error_msg.chars().take(400).collect();

    conn.execute(
        "INSERT INTO saas_sync_cursors (
            connector, account_id, scope_key, org_id, cursor,
            last_sync_at, last_success_at, next_allowed_at,
            consecutive_errors, last_error, items_ingested
         ) VALUES (?1, ?2, ?3, ?4, NULL, ?5, NULL, ?6, ?7, ?8, 0)
         ON CONFLICT(connector, account_id, scope_key) DO UPDATE SET
            last_sync_at = excluded.last_sync_at,
            next_allowed_at = excluded.next_allowed_at,
            consecutive_errors = excluded.consecutive_errors,
            last_error = excluded.last_error",
        params![
            connector.as_str(),
            account_id,
            scope_key,
            org_id,
            now_ms as i64,
            next_allowed_at as i64,
            next_errors as i64,
            clipped_error,
        ],
    )
    .map_err(|e| format!("failed to persist saas sync backoff: {e}"))?;
    Ok(next_allowed_at)
}

pub(crate) fn upsert_resource_acl_conn(
    conn: &Connection,
    resource_kind: &str,
    resource_id: &str,
    store_key: &str,
    org_id: Option<&str>,
    policy: &AclPolicy,
    now_ms: u64,
) -> Result<(), String> {
    let principals_json = serde_json::to_string(&policy.principals)
        .map_err(|e| format!("failed to encode acl principals: {e}"))?;
    conn.execute(
        "INSERT INTO research_acls (
            resource_kind, resource_id, store_key, org_id, scope, principals_json, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(resource_kind, resource_id) DO UPDATE SET
            store_key = excluded.store_key,
            org_id = excluded.org_id,
            scope = excluded.scope,
            principals_json = excluded.principals_json,
            updated_at = excluded.updated_at",
        params![
            resource_kind,
            resource_id,
            store_key,
            org_id,
            policy.scope.as_str(),
            principals_json,
            now_ms as i64,
        ],
    )
    .map_err(|e| format!("failed to persist research ACL: {e}"))?;
    Ok(())
}

pub(crate) fn load_resource_acl_conn(
    conn: &Connection,
    resource_kind: &str,
    resource_id: &str,
) -> Result<Option<ResourceAcl>, String> {
    conn.query_row(
        "SELECT resource_kind, resource_id, store_key, org_id, scope, principals_json
         FROM research_acls
         WHERE resource_kind = ?1 AND resource_id = ?2",
        params![resource_kind, resource_id],
        |row| {
            let scope_raw: String = row.get(4)?;
            let principals_raw: String = row.get(5)?;
            let principals: Vec<String> =
                sikemux_base::json::from_str(&principals_raw).unwrap_or_default();
            let scope = AclScope::parse(&scope_raw).unwrap_or(AclScope::Personal);
            Ok(ResourceAcl {
                resource_kind: row.get(0)?,
                resource_id: row.get(1)?,
                store_key: row.get(2)?,
                org_id: row.get(3)?,
                policy: AclPolicy::new(scope, principals),
            })
        },
    )
    .optional()
    .map_err(|e| format!("failed to read research ACL for `{resource_id}`: {e}"))
}

/// Validates and resolves the `(store_key, org_id)` for a normalized SaaS record.
///
/// Fail-closed invariant:
/// - `AclScope::Personal` ALWAYS lands in `personal` with `org_id = None` (NEVER in `org:*`).
/// - `AclScope::Org` ALWAYS requires a non-empty `org_id` and `org:<canonical>:...` store key.
/// - `AclScope::Project` requires a non-personal, non-empty project store key.
/// - Every record MUST carry at least one ACL principal.
pub(crate) fn resolve_record_destination(
    record: &NormalizedSaasRecord,
) -> Result<(String, Option<String>), String> {
    if record.acl.principals.is_empty() {
        return Err(format!(
            "refusing to ingest `{}` without explicit ACL principals (fail-closed)",
            record.citation.external_id
        ));
    }
    match record.acl.scope {
        AclScope::Personal => {
            if record
                .target_store_key
                .as_deref()
                .is_some_and(|k| k.starts_with("org:"))
            {
                return Err(format!(
                    "ACL boundary violation: personal SaaS item `{}` cannot target org store",
                    record.citation.external_id
                ));
            }
            Ok((PERSONAL_STORE.to_owned(), None))
        }
        AclScope::Project => {
            let sk = record
                .target_store_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != PERSONAL_STORE && !s.starts_with("org:"))
                .ok_or_else(|| {
                    format!(
                        "project-scoped SaaS item `{}` requires a valid project store_key",
                        record.citation.external_id
                    )
                })?;
            let org_id = record
                .org_id
                .as_deref()
                .map(canonical_org_key)
                .filter(|s| !s.is_empty());
            Ok((sk.to_owned(), org_id))
        }
        AclScope::Org => {
            let raw_org = record
                .org_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    format!(
                        "org-scoped SaaS item `{}` requires org_id",
                        record.citation.external_id
                    )
                })?;
            let canonical = canonical_org_key(raw_org);
            let store_key = if record.citation.connector == SaasConnectorKind::Stripe {
                // Hard isolation invariant: Stripe billing data ALWAYS resides in the dedicated
                // `org:<canonical>:billing` store so general org-wide mirrors and spawn delta
                // catchups can never expose billing records.
                format!("org:{canonical}:billing")
            } else {
                record
                    .target_store_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| s.starts_with("org:"))
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("org:{canonical}:wide"))
            };
            verify_org_partition(&store_key, Some(&canonical))?;
            Ok((store_key, Some(canonical)))
        }
    }
}

fn sha256_hex(text: &str) -> String {
    let normalized = if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_owned()
    };
    hex::encode(Sha256::digest(normalized.as_bytes()))
}

fn load_existing_item_conn(
    conn: &Connection,
    connector: SaasConnectorKind,
    account_id: &str,
    external_id: &str,
) -> Result<Option<ExistingIngestedItem>, String> {
    conn.query_row(
        "SELECT source_id, store_key, org_id, content_sha256, canonical_url, acl_scope, acl_principals_json
         FROM saas_ingested_items
         WHERE connector = ?1 AND account_id = ?2 AND external_id = ?3",
        params![connector.as_str(), account_id, external_id],
        |row| {
            Ok(ExistingIngestedItem {
                source_id: row.get(0)?,
                store_key: row.get(1)?,
                org_id: row.get(2)?,
                content_sha256: row.get(3)?,
                canonical_url: row.get(4)?,
                acl_scope: row.get(5)?,
                acl_principals_json: row.get(6)?,
            })
        },
    )
    .optional()
    .map_err(|e| format!("failed to check existing saas ingested item: {e}"))
}

fn build_source_metadata(record: &NormalizedSaasRecord, acl: &AclPolicy) -> Value {
    let mut map = serde_json::Map::new();
    map.insert(
        "saas".to_owned(),
        json!({
            "connector": record.citation.connector.as_str(),
            "accountId": record.citation.account_id,
            "externalId": record.citation.external_id,
            "canonicalUrl": record.citation.canonical_url,
            "title": record.citation.title,
            "updatedAtMs": record.citation.updated_at_ms,
        }),
    );
    map.insert(
        "acl".to_owned(),
        json!({
            "scope": acl.scope.as_str(),
            "principals": acl.principals,
        }),
    );
    if !record.extra_metadata.is_null() {
        map.insert("connectorMeta".to_owned(), record.extra_metadata.clone());
    }
    Value::Object(map)
}

fn saas_source_acl_fingerprint(
    acl: &AclPolicy,
    connector: SaasConnectorKind,
    account_id: &str,
    external_id: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(acl.boundary_fingerprint().as_bytes());
    hasher.update(b"\0");
    hasher.update(connector.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(account_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(external_id.as_bytes());
    format!("saas:{}", hex::encode(hasher.finalize()))
}

fn source_row_is_live(conn: &Connection, source_id: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sources WHERE source_id = ?1 AND archived_at IS NULL)",
        [source_id],
        |row| row.get(0),
    )
    .map_err(|e| format!("failed to check source liveness for `{source_id}`: {e}"))
}

fn ref_matches_source_id(raw_ref: &str, source_id: &str) -> bool {
    let trimmed = raw_ref.trim();
    let body = trimmed.strip_prefix("src:").unwrap_or(trimmed);
    body == source_id
        || body
            .strip_prefix(source_id)
            .is_some_and(|rest| rest.starts_with('@'))
}

/// Removes references and claims citing `source_id` from all active Living Topic Cards in
/// `store_key` when a SaaS item's ACL narrows or its destination scope moves.
/// Retires auto-created `saas:*` cards that have no remaining claims or sources, and refreshes
/// `entries_fts` so stale snippets disappear immediately.
fn prune_source_ref_from_store_cards_conn(
    conn: &Connection,
    store_key: &str,
    source_id: &str,
    now_ms: u64,
) -> Result<bool, String> {
    let rows: Vec<(i64, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT rowid, body FROM entries
                 WHERE key = ?1 AND kind = ?2 AND deleted_at_ms IS NULL",
            )
            .map_err(|e| format!("failed to query cards for ACL prune: {e}"))?;
        let mapped = stmt
            .query_map(params![store_key, TOPIC_CARD_KIND], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| format!("failed to read cards for ACL prune: {e}"))?;
        mapped
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| format!("failed to collect cards for ACL prune: {e}"))?
    };

    let mut pruned_any = false;
    for (rowid, body) in rows {
        let Ok(mut card) = sikemux_base::json::from_str::<TopicCard>(&body) else {
            continue;
        };
        let had_ref = card
            .source_refs
            .iter()
            .any(|r| ref_matches_source_id(r, source_id))
            || card.claims.iter().any(|c| {
                c.evidence
                    .iter()
                    .any(|r| ref_matches_source_id(r, source_id))
            })
            || card.rejected_dead_ends.iter().any(|d| {
                d.evidence
                    .iter()
                    .any(|r| ref_matches_source_id(r, source_id))
            });
        if !had_ref {
            continue;
        }

        card.source_refs
            .retain(|r| !ref_matches_source_id(r, source_id));
        card.claims.retain_mut(|c| {
            let cited = c
                .evidence
                .iter()
                .any(|r| ref_matches_source_id(r, source_id));
            if !cited {
                return true;
            }
            c.evidence.retain(|r| !ref_matches_source_id(r, source_id));
            // Drop any claim that relied solely on the revoked/narrowed source.
            !c.evidence.is_empty()
        });
        card.rejected_dead_ends.retain_mut(|d| {
            let cited = d
                .evidence
                .iter()
                .any(|r| ref_matches_source_id(r, source_id));
            if !cited {
                return true;
            }
            d.evidence.retain(|r| !ref_matches_source_id(r, source_id));
            !d.evidence.is_empty()
        });

        let is_saas_card = card
            .actor_id
            .as_deref()
            .is_some_and(|actor| actor.starts_with("saas:"));
        if is_saas_card && card.source_refs.is_empty() && card.claims.is_empty() {
            card.deleted_at_ms = Some(now_ms);
        }
        card.version = card.version.saturating_add(1);
        card.updated_at_ms = now_ms;

        let updated_body = serde_json::to_string(&card)
            .map_err(|e| format!("failed to encode pruned topic card: {e}"))?;
        let source_refs_json = serde_json::to_string(&card.source_refs)
            .map_err(|e| format!("failed to encode pruned source_refs: {e}"))?;
        let topics_json = serde_json::to_string(&card.plain_triggers)
            .map_err(|e| format!("failed to encode pruned triggers: {e}"))?;

        conn.execute(
            "UPDATE entries
             SET body = ?2,
                 updated_at_ms = ?3,
                 deleted_at_ms = ?4,
                 source_refs_json = ?5,
                 topics_json = ?6
             WHERE rowid = ?1",
            params![
                rowid,
                updated_body,
                card.updated_at_ms as i64,
                card.deleted_at_ms.map(|v| v as i64),
                source_refs_json,
                topics_json,
            ],
        )
        .map_err(|e| format!("failed to update pruned topic card: {e}"))?;

        conn.execute("DELETE FROM entries_fts WHERE rowid = ?1", [rowid])
            .map_err(|e| format!("failed to clear pruned topic card fts: {e}"))?;
        if card.deleted_at_ms.is_some() {
            conn.execute(
                "DELETE FROM research_acls WHERE resource_kind = 'topic_card' AND resource_id = ?1",
                [&card.card_id],
            )
            .map_err(|e| format!("failed to clear retired topic card acl: {e}"))?;
        } else {
            let claims_text: String = card
                .claims
                .iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let fts_text = format!("{} {} {}", card.title, card.topic_key, claims_text);
            let fts_about = card.plain_triggers.join(" ");
            let fts_why = card.constraints.join("\n");
            conn.execute(
                "INSERT INTO entries_fts (rowid, text, about, why) VALUES (?1, ?2, ?3, ?4)",
                params![rowid, fts_text, fts_about, fts_why],
            )
            .map_err(|e| format!("failed to re-index pruned topic card fts: {e}"))?;
        }
        pruned_any = true;
    }
    Ok(pruned_any)
}

/// Persists a batch of normalized SaaS records atomically into `memory.sqlite3`:
/// - Single transaction across all records, ACLs, card links, and cursor advancement.
/// - Always sets `TrustClass::ExternalUntrusted`.
/// - Partitions `sources` uniqueness by `(acl, connector, account_id, external_id)` so distinct
///   principals or items NEVER alias or overwrite each other's ACLs.
/// - Prunes stale broader-ACL topic cards when an item's ACL narrows or scope changes.
/// - Persists the incremental cursor watermark atomically on commit.
pub(crate) type TouchedScopes = Vec<(String, Option<String>)>;

pub(crate) fn persist_sync_batch_conn(
    conn: &mut Connection,
    connector: SaasConnectorKind,
    account_id: &str,
    cursor_scope_key: &str,
    cursor_org_id: Option<&str>,
    batch: &SyncBatch,
    now_ms: u64,
) -> Result<(SyncRunReport, TouchedScopes), String> {
    let started_tx = conn.is_autocommit();
    if started_tx {
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|e| format!("failed to open saas sync batch tx: {e}"))?;
    } else {
        conn.execute_batch("SAVEPOINT saas_sync_batch")
            .map_err(|e| format!("failed to open saas sync batch savepoint: {e}"))?;
    }

    let result = persist_sync_batch_inner(
        conn,
        connector,
        account_id,
        cursor_scope_key,
        cursor_org_id,
        batch,
        now_ms,
    );

    match result {
        Ok(ok) => {
            if started_tx {
                conn.execute_batch("COMMIT")
                    .map_err(|e| format!("failed to commit saas sync batch tx: {e}"))?;
            } else {
                conn.execute_batch("RELEASE SAVEPOINT saas_sync_batch")
                    .map_err(|e| format!("failed to release saas sync batch savepoint: {e}"))?;
            }
            Ok(ok)
        }
        Err(err) => {
            if started_tx {
                let _ = conn.execute_batch("ROLLBACK");
            } else {
                let _ = conn.execute_batch(
                    "ROLLBACK TO SAVEPOINT saas_sync_batch; RELEASE SAVEPOINT saas_sync_batch",
                );
            }
            Err(err)
        }
    }
}

fn persist_sync_batch_inner(
    conn: &mut Connection,
    connector: SaasConnectorKind,
    account_id: &str,
    cursor_scope_key: &str,
    cursor_org_id: Option<&str>,
    batch: &SyncBatch,
    now_ms: u64,
) -> Result<(SyncRunReport, TouchedScopes), String> {
    let mut report = SyncRunReport {
        connector: connector.as_str().to_owned(),
        account_id: account_id.to_owned(),
        has_more: batch.has_more,
        next_cursor: batch.next_cursor.clone(),
        ..SyncRunReport::default()
    };
    let mut touched_scopes: Vec<(String, Option<String>)> = Vec::new();

    for record in &batch.records {
        let normalized_acl = AclPolicy::new(record.acl.scope, record.acl.principals.clone());
        let mut checked_record = record.clone();
        checked_record.acl = normalized_acl.clone();

        let (store_key, org_id) = resolve_record_destination(&checked_record)?;
        let clean_title = strip_prompt_smuggling_unicode(record.citation.title.trim());
        let clean_body = strip_prompt_smuggling_unicode(record.body_text.trim());
        if clean_title.is_empty() || clean_body.is_empty() {
            continue;
        }
        let content_sha256 = sha256_hex(&clean_body);
        let principals_json = serde_json::to_string(&normalized_acl.principals)
            .map_err(|e| format!("failed to serialize acl principals: {e}"))?;
        let acl_fingerprint = saas_source_acl_fingerprint(
            &normalized_acl,
            connector,
            account_id,
            &record.citation.external_id,
        );

        let existing =
            load_existing_item_conn(conn, connector, account_id, &record.citation.external_id)?;

        let metadata = build_source_metadata(record, &normalized_acl);
        let ingest_req = IngestSourceRequest {
            store_key: store_key.clone(),
            org_id: org_id.clone(),
            kind: record.kind.clone(),
            title: clean_title.clone(),
            author: record.citation.author.clone(),
            canonical_url: Some(record.citation.canonical_url.clone()),
            published_at: Some(record.citation.updated_at_ms),
            raw_text: clean_body,
            // Hard invariant: SaaS data is ALWAYS external_untrusted (full taint enforcement).
            trust_class: Some(TrustClass::ExternalUntrusted),
            topics: record.triggers.clone(),
            metadata,
            acl_fingerprint: Some(acl_fingerprint),
            agent_id: None,
            caller_space_id: None,
            caller_org_id: None,
        };

        let (source_id, changed) = match existing {
            Some(prev)
                if prev.store_key == store_key
                    && prev.org_id == org_id
                    && prev.content_sha256 == content_sha256
                    && prev.canonical_url.as_deref()
                        == Some(record.citation.canonical_url.as_str())
                    && prev.acl_scope == normalized_acl.scope.as_str()
                    && prev.acl_principals_json == principals_json
                    && source_row_is_live(conn, &prev.source_id)? =>
            {
                report.deduplicated += 1;
                (prev.source_id, false)
            }
            Some(prev) => {
                let acl_or_scope_changed = prev.store_key != store_key
                    || prev.org_id != org_id
                    || prev.acl_scope != normalized_acl.scope.as_str()
                    || prev.acl_principals_json != principals_json;

                if acl_or_scope_changed {
                    // Scrub/retire stale broader-ACL card citations before linking under the new ACL.
                    if prune_source_ref_from_store_cards_conn(
                        conn,
                        &prev.store_key,
                        &prev.source_id,
                        now_ms,
                    )? {
                        let old_scope = (prev.store_key.clone(), prev.org_id.clone());
                        if !touched_scopes.contains(&old_scope) {
                            touched_scopes.push(old_scope);
                        }
                    }
                }

                // If `prev.source_id` was externally deleted/purged, fall back to fresh ingest
                // instead of wedging the sync batch.
                let (sid, is_dedup) = if source_row_is_live(conn, &prev.source_id)? {
                    let updated =
                        update_source_in_place_conn(conn, &prev.source_id, &ingest_req, now_ms)?;
                    (updated.source.source_id, updated.deduplicated)
                } else {
                    let inserted = ingest_source_conn(conn, &ingest_req, now_ms)?;
                    (inserted.source.source_id, inserted.deduplicated)
                };

                conn.execute(
                    "UPDATE saas_ingested_items
                     SET source_id = ?4,
                         store_key = ?5,
                         org_id = ?6,
                         content_sha256 = ?7,
                         external_updated_at = ?8,
                         canonical_url = ?9,
                         acl_scope = ?10,
                         acl_principals_json = ?11,
                         updated_at = ?12
                     WHERE connector = ?1 AND account_id = ?2 AND external_id = ?3",
                    params![
                        connector.as_str(),
                        account_id,
                        record.citation.external_id,
                        sid,
                        store_key,
                        org_id,
                        content_sha256,
                        record.citation.updated_at_ms as i64,
                        record.citation.canonical_url,
                        normalized_acl.scope.as_str(),
                        principals_json,
                        now_ms as i64,
                    ],
                )
                .map_err(|e| format!("failed to update saas_ingested_items: {e}"))?;
                if !is_dedup {
                    upsert_resource_acl_conn(
                        conn,
                        "source",
                        &sid,
                        &store_key,
                        org_id.as_deref(),
                        &normalized_acl,
                        now_ms,
                    )?;
                }
                report.updated += 1;
                (sid, true)
            }
            None => {
                let inserted = ingest_source_conn(conn, &ingest_req, now_ms)?;
                let sid = inserted.source.source_id;
                conn.execute(
                    "INSERT INTO saas_ingested_items (
                        connector, account_id, external_id, source_id, store_key, org_id,
                        content_sha256, external_updated_at, canonical_url,
                        acl_scope, acl_principals_json, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                     ON CONFLICT(connector, account_id, external_id) DO UPDATE SET
                        source_id = excluded.source_id,
                        store_key = excluded.store_key,
                        org_id = excluded.org_id,
                        content_sha256 = excluded.content_sha256,
                        external_updated_at = excluded.external_updated_at,
                        canonical_url = excluded.canonical_url,
                        acl_scope = excluded.acl_scope,
                        acl_principals_json = excluded.acl_principals_json,
                        updated_at = excluded.updated_at",
                    params![
                        connector.as_str(),
                        account_id,
                        record.citation.external_id,
                        sid,
                        store_key,
                        org_id,
                        content_sha256,
                        record.citation.updated_at_ms as i64,
                        record.citation.canonical_url,
                        normalized_acl.scope.as_str(),
                        principals_json,
                        now_ms as i64,
                    ],
                )
                .map_err(|e| format!("failed to insert saas_ingested_items: {e}"))?;
                // Defense-in-depth: NEVER overwrite an existing source's ACL on deduplication.
                if !inserted.deduplicated {
                    upsert_resource_acl_conn(
                        conn,
                        "source",
                        &sid,
                        &store_key,
                        org_id.as_deref(),
                        &normalized_acl,
                        now_ms,
                    )?;
                }
                if inserted.deduplicated {
                    report.deduplicated += 1;
                } else {
                    report.ingested += 1;
                }
                (sid, !inserted.deduplicated)
            }
        };

        if changed {
            let linked = link_source_to_scoped_topic_card_conn(
                conn,
                record,
                &normalized_acl,
                &store_key,
                org_id.as_deref(),
                &source_id,
                &content_sha256,
                now_ms,
            )?;
            if linked {
                report.cards_linked += 1;
            }
            let scope_pair = (store_key, org_id);
            if !touched_scopes.contains(&scope_pair) {
                touched_scopes.push(scope_pair);
            }
        }
    }

    let added = report.ingested + report.updated;
    record_cursor_success_conn(
        conn,
        connector,
        account_id,
        cursor_scope_key,
        cursor_org_id,
        batch.next_cursor.as_deref(),
        added,
        now_ms,
    )?;

    Ok((report, touched_scopes))
}

/// Automatically links a newly ingested/updated cited SaaS source onto a matching Living Topic Card
/// strictly within the same `(store_key, org_id)` AND exact ACL boundary.
///
/// If an existing card under `base_topic_key` carries a DIFFERENT ACL policy (e.g., broader org
/// visibility vs a restricted private channel or billing principal), this function NEVER links
/// the source onto that card; instead it partitions the topic key with the ACL boundary fingerprint
/// so restricted citations cannot leak onto broader cards.
#[allow(clippy::too_many_arguments)]
fn link_source_to_scoped_topic_card_conn(
    conn: &mut Connection,
    record: &NormalizedSaasRecord,
    acl: &AclPolicy,
    store_key: &str,
    org_id: Option<&str>,
    source_id: &str,
    content_sha256: &str,
    now_ms: u64,
) -> Result<bool, String> {
    let base_key = normalize_topic_key(&record.topic_key);
    if base_key.is_empty() {
        return Ok(false);
    }

    // Partition non-org-wide or personal cards by ACL boundary fingerprint so principals never
    // collide on the same card in the shared `personal` store or restricted project/billing scopes.
    let desired_key = if acl.scope == AclScope::Personal {
        normalize_topic_key(&format!("{base_key}-{}", acl.boundary_fingerprint()))
    } else {
        match load_topic_card_by_topic_key_conn(conn, store_key, &base_key)? {
            Some(existing_card) => {
                let existing_acl =
                    load_resource_acl_conn(conn, "topic_card", &existing_card.card_id)?;
                match existing_acl {
                    Some(found) if found.policy == *acl => base_key,
                    _ => normalize_topic_key(&format!("{base_key}-{}", acl.boundary_fingerprint())),
                }
            }
            None => base_key,
        }
    };

    let source_ref = format!("src:{source_id}");
    let sha_prefix = content_sha256.get(..12).unwrap_or(content_sha256);
    let op_id = format!(
        "saas:{}:{}:{}:{}:{}",
        record.citation.connector.as_str(),
        record.citation.account_id,
        record.citation.external_id,
        acl.boundary_fingerprint(),
        sha_prefix
    );

    let mut claims = Vec::new();
    if let Some(raw_claim) = record
        .summary_claim
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let clean_claim = strip_prompt_smuggling_unicode(raw_claim);
        if !clean_claim.trim().is_empty() {
            claims.push(format!("{} [{source_ref}]", clean_claim.trim()));
        }
    }

    let mut triggers: Vec<String> = record
        .triggers
        .iter()
        .map(|t| strip_prompt_smuggling_unicode(t.trim()))
        .filter(|t| !t.is_empty())
        .collect();
    triggers.push(record.citation.connector.as_str().to_owned());

    let clean_topic_title = strip_prompt_smuggling_unicode(record.topic_title.trim());

    let project_key = (acl.scope == AclScope::Project).then(|| store_key.to_owned());
    let saved = save_topic_card_conn(
        conn,
        &SaveCardRequest {
            store_key: store_key.to_owned(),
            project_key,
            org_id: org_id.map(str::to_owned),
            card_id: None,
            topic_key: Some(desired_key),
            title: Some(clean_topic_title),
            triggers,
            add_claims: claims,
            add_constraints: Vec::new(),
            add_dead_ends: Vec::new(),
            sources: vec![source_ref],
            markdown: None,
            base_version: None,
            retire: false,
            op_id: Some(op_id),
            origin_host_id: None,
            created_by: format!("saas:{}", record.citation.connector.as_str()),
        },
        now_ms,
    )?;

    upsert_resource_acl_conn(
        conn,
        "topic_card",
        &saved.card.card_id,
        store_key,
        org_id,
        acl,
        now_ms,
    )?;

    Ok(!saved.idempotent_replay)
}
