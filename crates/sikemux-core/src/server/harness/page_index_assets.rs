//! Unified AssetRef indexing/projection and AnchorThread/AnchorNote CRUD on `pages.sqlite3`.

use std::collections::HashMap;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use sikemux_process::clock::epoch_ms;
use sikemux_view::assets::{
    AnchorNote, AnchorTarget, AnchorThread, AnchorThreadStatus, AssetKind, AssetRef,
};
use uuid::Uuid;

use super::{canonical_version_group, group_scope, page_scope_sql, PageIndex, LIBRARY_HOLDS};

#[derive(Clone, Debug, Default)]
pub struct GeneratedAssetInput {
    pub id: Option<String>,
    pub title: String,
    pub project: String,
    pub agent: String,
    pub agent_name: String,
    pub ask: Option<u64>,
    pub work_id: Option<i64>,
    pub asset_kind: AssetKind,
    pub source_path: Option<String>,
    pub media_meta_json: Option<String>,
    pub version_group: Option<String>,
    pub starred: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AssetQuery {
    pub project: Option<String>,
    pub work_id: Option<i64>,
    pub asset_kinds: Vec<AssetKind>,
    pub starred_only: bool,
    pub words: Vec<String>,
    pub limit: i64,
}

#[derive(Clone, Debug)]
pub struct NewAnchorThread {
    pub id: Option<String>,
    pub asset_id: String,
    pub work_id: Option<i64>,
    pub asset_version: Option<u64>,
    pub target: AnchorTarget,
    pub created_by: String,
    pub created_by_name: String,
    pub author_kind: String,
    pub initial_note: Option<String>,
}

#[derive(Clone, Debug)]
pub struct NewAnchorNote {
    pub id: Option<String>,
    pub thread_id: String,
    pub author_id: String,
    pub author_name: String,
    pub author_kind: String,
    pub body: String,
}

impl PageIndex {
    /// Stars or unstars every version in `id`'s version group (kept in sync with legacy `pinned`).
    pub fn star(&self, id: &str, starred: bool) -> Result<(), String> {
        let star_flag = i64::from(starred);
        let fallback_sql = format!(
            "UPDATE pages SET starred = ?2, pinned = ?2
             WHERE ({}, title) = (SELECT {}, p.title FROM pages AS p WHERE p.id = ?1)",
            page_scope_sql(""),
            page_scope_sql("p")
        );
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let group: Option<String> = tx
                .query_row(
                    "SELECT version_group FROM pages WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .flatten();
            let changed = match group.filter(|value| !value.is_empty()) {
                Some(version_group) => tx
                    .execute(
                        "UPDATE pages SET starred = ?2, pinned = ?2 WHERE version_group = ?1",
                        params![version_group, star_flag],
                    )
                    .map_err(|error| error.to_string())?,
                None => tx
                    .execute(&fallback_sql, params![id, star_flag])
                    .map_err(|error| error.to_string())?,
            };
            if changed == 0 {
                return Err("that artifact could not be found".into());
            }
            tx.commit().map_err(|error| error.to_string())
        })
    }

    /// Associates or clears `work_id` on every version in `id`'s version group.
    pub fn link_work(&self, id: &str, work_id: Option<i64>) -> Result<(), String> {
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let group: Option<String> = tx
                .query_row(
                    "SELECT version_group FROM pages WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .flatten();
            let changed = match group.filter(|value| !value.is_empty()) {
                Some(version_group) => tx
                    .execute(
                        "UPDATE pages SET work_id = ?2 WHERE version_group = ?1",
                        params![version_group, work_id],
                    )
                    .map_err(|error| error.to_string())?,
                None => tx
                    .execute(
                        "UPDATE pages SET work_id = ?2 WHERE id = ?1",
                        params![id, work_id],
                    )
                    .map_err(|error| error.to_string())?,
            };
            if changed == 0 {
                return Err("that asset is gone".into());
            }
            tx.commit().map_err(|error| error.to_string())
        })
    }

    /// Records a promoted agent-generated asset (`page_show`, generated image, browser/simulator
    /// screenshot, recording, PDF, or document) with deduplication and `version_group` revision
    /// bumping, returning the projected `AssetRef`.
    pub fn index_generated_asset(&self, input: &GeneratedAssetInput) -> Result<AssetRef, String> {
        let title = input.title.trim();
        if title.is_empty() {
            return Err("asset title must not be empty".into());
        }
        let now = epoch_ms() as i64;
        let kind_str = input.asset_kind.as_str();
        let source_path = input
            .source_path
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let media_meta_json = input
            .media_meta_json
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let explicit_id = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let candidate_id = explicit_id
            .clone()
            .unwrap_or_else(|| Uuid::now_v7().simple().to_string());
        let version_group = input
            .version_group
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                canonical_version_group(&candidate_id, &input.project, &input.agent, title, false)
            });
        let scope = group_scope(&candidate_id, &input.project, &input.agent, false);
        let ask_i64 = input.ask.map(|ask| ask as i64);
        let starred_flag = i64::from(input.starred);

        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;

            let existing_by_id: Option<String> = match &explicit_id {
                Some(id) => tx
                    .query_row("SELECT id FROM pages WHERE id = ?1", [id], |row| row.get(0))
                    .optional()
                    .map_err(|error| error.to_string())?,
                None => None,
            };

            let target_id = if let Some(existing_id) = existing_by_id {
                tx.execute(
                    "UPDATE pages
                     SET title = ?2,
                         project = CASE WHEN ?3 != '' THEN ?3 ELSE project END,
                         agent = CASE WHEN ?4 != '' THEN ?4 ELSE agent END,
                         name = CASE WHEN ?5 != '' THEN ?5 ELSE name END,
                         at = ?6,
                         seen = ?6,
                         ask = COALESCE(?7, ask),
                         work_id = COALESCE(?8, work_id),
                         version_group = COALESCE(NULLIF(?9, ''), version_group),
                         asset_kind = ?10,
                         source_path = COALESCE(?11, source_path),
                         media_meta_json = COALESCE(?12, media_meta_json),
                         starred = MAX(starred, ?13),
                         pinned = MAX(pinned, ?13)
                     WHERE id = ?1",
                    params![
                        existing_id,
                        title,
                        input.project,
                        input.agent,
                        input.agent_name,
                        now,
                        ask_i64,
                        input.work_id,
                        version_group,
                        kind_str,
                        source_path,
                        media_meta_json,
                        starred_flag,
                    ],
                )
                .map_err(|error| error.to_string())?;
                existing_id
            } else if explicit_id.is_none() && source_path.is_some() {
                let dedup_id: Option<String> = tx
                    .query_row(
                        "SELECT id FROM pages
                         WHERE version_group = ?1
                           AND asset_kind = ?2
                           AND source_path = ?3
                         ORDER BY version DESC, at DESC, rowid DESC
                         LIMIT 1",
                        params![version_group, kind_str, source_path],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|error| error.to_string())?;
                if let Some(dedup_id) = dedup_id {
                    tx.execute(
                        "UPDATE pages
                         SET at = ?2,
                             seen = ?2,
                             ask = COALESCE(?3, ask),
                             work_id = COALESCE(?4, work_id),
                             media_meta_json = COALESCE(?5, media_meta_json),
                             starred = MAX(starred, ?6),
                             pinned = MAX(pinned, ?6)
                         WHERE id = ?1",
                        params![
                            dedup_id,
                            now,
                            ask_i64,
                            input.work_id,
                            media_meta_json,
                            starred_flag,
                        ],
                    )
                    .map_err(|error| error.to_string())?;
                    dedup_id
                } else {
                    insert_new_revision(
                        &tx,
                        &candidate_id,
                        title,
                        input,
                        now,
                        ask_i64,
                        &version_group,
                        &scope,
                        kind_str,
                        source_path.as_deref(),
                        media_meta_json.as_deref(),
                        starred_flag,
                    )?;
                    candidate_id
                }
            } else {
                insert_new_revision(
                    &tx,
                    &candidate_id,
                    title,
                    input,
                    now,
                    ask_i64,
                    &version_group,
                    &scope,
                    kind_str,
                    source_path.as_deref(),
                    media_meta_json.as_deref(),
                    starred_flag,
                )?;
                candidate_id
            };

            let asset = query_asset_ref(&tx, &target_id)?
                .ok_or_else(|| "indexed asset could not be loaded".to_owned())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(asset)
        })
    }

    pub fn get_asset_ref(&self, id: &str) -> Result<Option<AssetRef>, String> {
        self.with(|connection| query_asset_ref(connection, id))
    }

    /// Lists latest revision per `version_group` across all indexed asset kinds.
    pub fn list_asset_refs(&self, query: &AssetQuery) -> Result<Vec<AssetRef>, String> {
        let limit = if query.limit > 0 {
            query.limit
        } else {
            LIBRARY_HOLDS
        };
        let scope_bare = page_scope_sql("");
        self.with(|connection| {
            let mut sql = format!(
                "SELECT p.id, p.title, p.project, p.name, p.agent, p.at,
                    p.version, p.versions, p.id, p.effective_group,
                    p.group_starred, p.work_id, p.asset_kind, p.source_path, p.media_meta_json,
                    (SELECT COUNT(*) FROM anchor_threads AS t
                     WHERE t.resolved = 0
                       AND t.asset_id IN (
                           SELECT v.id FROM pages AS v
                           WHERE COALESCE(NULLIF(v.version_group, ''), {scope_v} || '::' || v.title) = p.effective_group
                       )),
                    (SELECT COUNT(*) FROM anchor_threads AS t
                     WHERE t.asset_id IN (
                           SELECT v.id FROM pages AS v
                           WHERE COALESCE(NULLIF(v.version_group, ''), {scope_v} || '::' || v.title) = p.effective_group
                       ))
                 FROM (
                    SELECT *,
                        rowid AS row_ord,
                        COALESCE(NULLIF(version_group, ''), {scope_bare} || '::' || title) AS effective_group,
                        COUNT(*) OVER grp AS versions,
                        MAX(MAX(pinned, starred)) OVER grp AS group_starred,
                        ROW_NUMBER() OVER (grp ORDER BY version DESC, at DESC, rowid DESC) AS newest
                    FROM pages
                    WINDOW grp AS (PARTITION BY COALESCE(NULLIF(version_group, ''), {scope_bare} || '::' || title))
                 ) AS p
                 WHERE p.newest = 1",
                scope_v = page_scope_sql("v"),
            );
            let mut values: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(project) = query.project.as_deref().filter(|p| !p.is_empty()) {
                values.push(project.to_owned().into());
                sql.push_str(&format!(" AND p.project = ?{}", values.len()));
            }
            if let Some(work_id) = query.work_id {
                values.push(work_id.into());
                sql.push_str(&format!(" AND p.work_id = ?{}", values.len()));
            }
            if query.starred_only {
                sql.push_str(" AND p.group_starred != 0");
            }
            if !query.asset_kinds.is_empty() {
                let start = values.len() + 1;
                let placeholders: Vec<String> = (0..query.asset_kinds.len())
                    .map(|offset| format!("?{}", start + offset))
                    .collect();
                for kind in &query.asset_kinds {
                    values.push(kind.as_str().to_owned().into());
                }
                sql.push_str(&format!(
                    " AND p.asset_kind IN ({})",
                    placeholders.join(", ")
                ));
            }
            for word in &query.words {
                let escaped = word
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                values.push(format!("%{escaped}%").into());
                let idx = values.len();
                sql.push_str(&format!(" AND p.title LIKE ?{idx} ESCAPE '\\'"));
            }
            sql.push_str(&format!(
                " ORDER BY p.group_starred DESC, p.at DESC, p.row_ord DESC LIMIT {limit}"
            ));
            let mut stmt = connection
                .prepare(&sql)
                .map_err(|error| error.to_string())?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(values), asset_ref_row)
                .map_err(|error| error.to_string())?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|error| error.to_string())
        })
    }

    pub fn create_anchor_thread(&self, input: &NewAnchorThread) -> Result<AnchorThread, String> {
        let asset_id = input.asset_id.trim();
        if asset_id.is_empty() {
            return Err("asset_id must not be empty".into());
        }
        let thread_id = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::now_v7().simple().to_string());
        let anchor_json =
            serde_json::to_string(&input.target).map_err(|error| error.to_string())?;
        let now = epoch_ms() as i64;
        let author_kind = if input.author_kind.trim().is_empty() {
            "person"
        } else {
            input.author_kind.trim()
        };

        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let asset_meta: Option<(Option<i64>, i64)> = tx
                .query_row(
                    "SELECT work_id, version FROM pages WHERE id = ?1",
                    [asset_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            let work_id = input
                .work_id
                .or_else(|| asset_meta.as_ref().and_then(|(wid, _)| *wid));
            let asset_version = input
                .asset_version
                .map(|v| v.max(1) as i64)
                .or_else(|| asset_meta.map(|(_, v)| v.max(1)))
                .unwrap_or(1);

            tx.execute(
                "INSERT INTO anchor_threads
                    (id, asset_id, work_id, asset_version, anchor_json, resolved,
                     created_by, created_by_name, created_at, updated_at, resolved_at, resolved_by)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?8, NULL, NULL)",
                params![
                    thread_id,
                    asset_id,
                    work_id,
                    asset_version,
                    anchor_json,
                    input.created_by,
                    input.created_by_name,
                    now,
                ],
            )
            .map_err(|error| error.to_string())?;

            if let Some(body) = input
                .initial_note
                .as_deref()
                .map(str::trim)
                .filter(|body| !body.is_empty())
            {
                let note_id = Uuid::now_v7().simple().to_string();
                tx.execute(
                    "INSERT INTO anchor_notes
                        (id, thread_id, author_id, author_name, author_kind, body, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        note_id,
                        thread_id,
                        input.created_by,
                        input.created_by_name,
                        author_kind,
                        body,
                        now,
                    ],
                )
                .map_err(|error| error.to_string())?;
            }

            let thread = query_anchor_thread(&tx, &thread_id)?
                .ok_or_else(|| "created anchor thread could not be loaded".to_owned())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(thread)
        })
    }

    pub fn get_anchor_thread(&self, thread_id: &str) -> Result<Option<AnchorThread>, String> {
        self.with(|connection| query_anchor_thread(connection, thread_id))
    }

    pub fn list_anchor_threads(
        &self,
        asset_id: Option<&str>,
        work_id: Option<i64>,
        resolved: Option<bool>,
    ) -> Result<Vec<AnchorThread>, String> {
        self.with(|connection| {
            let mut sql = String::from(
                "SELECT id, asset_id, work_id, asset_version, anchor_json, resolved,
                        created_by, created_by_name, created_at, updated_at,
                        resolved_at, resolved_by
                 FROM anchor_threads
                 WHERE 1 = 1",
            );
            let mut values: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(asset_id) = asset_id.map(str::trim).filter(|id| !id.is_empty()) {
                values.push(asset_id.to_owned().into());
                sql.push_str(&format!(" AND asset_id = ?{}", values.len()));
            }
            if let Some(work_id) = work_id {
                values.push(work_id.into());
                sql.push_str(&format!(" AND work_id = ?{}", values.len()));
            }
            if let Some(resolved) = resolved {
                values.push(i64::from(resolved).into());
                sql.push_str(&format!(" AND resolved = ?{}", values.len()));
            }
            sql.push_str(" ORDER BY resolved ASC, updated_at DESC, rowid DESC");
            let mut stmt = connection
                .prepare(&sql)
                .map_err(|error| error.to_string())?;
            let mut threads: Vec<AnchorThread> = stmt
                .query_map(rusqlite::params_from_iter(values), anchor_thread_row)
                .map_err(|error| error.to_string())?
                .collect::<rusqlite::Result<_>>()
                .map_err(|error| error.to_string())?;
            if threads.is_empty() {
                return Ok(threads);
            }
            let thread_ids: Vec<String> = threads.iter().map(|t| t.id.clone()).collect();
            let mut notes_by_thread = load_notes_for_threads(connection, &thread_ids)?;
            for thread in &mut threads {
                if let Some(notes) = notes_by_thread.remove(&thread.id) {
                    thread.notes = notes;
                }
            }
            Ok(threads)
        })
    }

    pub fn add_anchor_note(&self, input: &NewAnchorNote) -> Result<AnchorNote, String> {
        let body = input.body.trim();
        if body.is_empty() {
            return Err("anchor note body must not be empty".into());
        }
        let note_id = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::now_v7().simple().to_string());
        let author_kind = if input.author_kind.trim().is_empty() {
            "person"
        } else {
            input.author_kind.trim()
        };
        let now = epoch_ms() as i64;

        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM anchor_threads WHERE id = ?1",
                    [&input.thread_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            if exists.is_none() {
                return Err("that anchor thread is gone".into());
            }
            tx.execute(
                "INSERT INTO anchor_notes
                    (id, thread_id, author_id, author_name, author_kind, body, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    note_id,
                    input.thread_id,
                    input.author_id,
                    input.author_name,
                    author_kind,
                    body,
                    now,
                ],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE anchor_threads SET updated_at = ?2 WHERE id = ?1",
                params![input.thread_id, now],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(AnchorNote {
                id: note_id,
                thread_id: input.thread_id.clone(),
                author_id: input.author_id.clone(),
                author_name: input.author_name.clone(),
                author_kind: author_kind.to_owned(),
                body: body.to_owned(),
                created_at: now as u64,
            })
        })
    }

    pub fn set_anchor_thread_resolved(
        &self,
        thread_id: &str,
        resolved: bool,
        by: Option<&str>,
    ) -> Result<Option<AnchorThread>, String> {
        let now = epoch_ms() as i64;
        let resolved_flag = i64::from(resolved);
        let resolved_at = resolved.then_some(now);
        let resolved_by = resolved
            .then(|| {
                by.map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            })
            .flatten();

        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let changed = tx
                .execute(
                    "UPDATE anchor_threads
                     SET resolved = ?2,
                         updated_at = ?3,
                         resolved_at = ?4,
                         resolved_by = ?5
                     WHERE id = ?1",
                    params![thread_id, resolved_flag, now, resolved_at, resolved_by],
                )
                .map_err(|error| error.to_string())?;
            if changed == 0 {
                return Ok(None);
            }
            let thread = query_anchor_thread(&tx, thread_id)?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(thread)
        })
    }

    pub fn delete_anchor_thread(&self, thread_id: &str) -> Result<bool, String> {
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            tx.execute("DELETE FROM anchor_notes WHERE thread_id = ?1", [thread_id])
                .map_err(|error| error.to_string())?;
            let deleted = tx
                .execute("DELETE FROM anchor_threads WHERE id = ?1", [thread_id])
                .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(deleted > 0)
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn insert_new_revision(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    title: &str,
    input: &GeneratedAssetInput,
    now: i64,
    ask: Option<i64>,
    version_group: &str,
    scope: &str,
    kind_str: &str,
    source_path: Option<&str>,
    media_meta_json: Option<&str>,
    starred_flag: i64,
) -> Result<(), String> {
    let (max_version, group_starred, group_work_id): (i64, i64, Option<i64>) = tx
        .query_row(
            "SELECT
                COALESCE(MAX(version), 0),
                COALESCE(MAX(MAX(pinned, starred)), 0),
                (SELECT work_id FROM pages
                 WHERE version_group = ?1 AND work_id IS NOT NULL
                 ORDER BY version DESC, at DESC, rowid DESC
                 LIMIT 1)
             FROM pages
             WHERE version_group = ?1",
            [version_group],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|error| error.to_string())?;
    let next_version = max_version + 1;
    let effective_starred = group_starred.max(starred_flag);
    let effective_work_id = input.work_id.or(group_work_id);

    tx.execute(
        "INSERT INTO pages
            (id, title, project, agent, name, at, ask, seen, pinned, starred,
             work_id, version_group, version, asset_kind, source_path, media_meta_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6, ?8, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            id,
            title,
            input.project,
            input.agent,
            input.agent_name,
            now,
            ask,
            effective_starred,
            effective_work_id,
            version_group,
            next_version,
            kind_str,
            source_path,
            media_meta_json,
        ],
    )
    .map_err(|error| error.to_string())?;

    if effective_starred != 0 && group_starred == 0 {
        tx.execute(
            "UPDATE pages SET starred = 1, pinned = 1 WHERE version_group = ?1",
            [version_group],
        )
        .map_err(|error| error.to_string())?;
    }
    if input.work_id.is_some() && group_work_id != input.work_id {
        tx.execute(
            "UPDATE pages SET work_id = ?2 WHERE version_group = ?1",
            params![version_group, effective_work_id],
        )
        .map_err(|error| error.to_string())?;
    }
    if input.asset_kind.is_stored_page() {
        tx.execute(
            "UPDATE page_shares
             SET behind = behind + 1, problem = NULL
             WHERE scope = ?1 AND title = ?2",
            params![scope, title],
        )
        .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn query_asset_ref(connection: &Connection, id: &str) -> Result<Option<AssetRef>, String> {
    let scope_p = page_scope_sql("p");
    let scope_v = page_scope_sql("v");
    let scope_l = page_scope_sql("l");
    let group_p = format!("COALESCE(NULLIF(p.version_group, ''), {scope_p} || '::' || p.title)");
    let group_v = format!("COALESCE(NULLIF(v.version_group, ''), {scope_v} || '::' || v.title)");
    let group_l = format!("COALESCE(NULLIF(l.version_group, ''), {scope_l} || '::' || l.title)");
    let sql = format!(
        "SELECT p.id, p.title, p.project, p.name, p.agent, p.at,
            p.version,
            (SELECT COUNT(*) FROM pages AS v WHERE {group_v} = {group_p}),
            (SELECT l.id FROM pages AS l
             WHERE {group_l} = {group_p}
             ORDER BY l.version DESC, l.at DESC, l.rowid DESC
             LIMIT 1),
            {group_p},
            (SELECT COALESCE(MAX(MAX(v.pinned, v.starred)), 0) FROM pages AS v WHERE {group_v} = {group_p}),
            p.work_id,
            p.asset_kind,
            p.source_path,
            p.media_meta_json,
            (SELECT COUNT(*) FROM anchor_threads AS t
             WHERE t.resolved = 0
               AND t.asset_id IN (SELECT v.id FROM pages AS v WHERE {group_v} = {group_p})),
            (SELECT COUNT(*) FROM anchor_threads AS t
             WHERE t.asset_id IN (SELECT v.id FROM pages AS v WHERE {group_v} = {group_p}))
         FROM pages AS p
         WHERE p.id = ?1"
    );
    connection
        .query_row(&sql, [id], asset_ref_row)
        .optional()
        .map_err(|error| error.to_string())
}

fn asset_ref_row(row: &rusqlite::Row) -> rusqlite::Result<AssetRef> {
    let starred = row.get::<_, i64>(10)? != 0;
    let kind_raw: String = row.get(12)?;
    Ok(AssetRef {
        id: row.get(0)?,
        title: row.get(1)?,
        project: row.get(2)?,
        agent: row.get(3)?,
        agent_id: row.get(4)?,
        shown_at: row.get::<_, i64>(5)? as u64,
        version: row.get::<_, i64>(6)?.max(1) as u64,
        versions: row.get::<_, i64>(7)?.max(1) as u64,
        latest_id: row.get(8)?,
        version_group: row.get(9)?,
        starred,
        pinned: starred,
        work_id: row.get(11)?,
        asset_kind: AssetKind::from_str_lossy(&kind_raw),
        source_path: row.get(13)?,
        media_meta_json: row.get(14)?,
        open_thread_count: row.get::<_, i64>(15)?.max(0) as u64,
        total_thread_count: row.get::<_, i64>(16)?.max(0) as u64,
    })
}

fn query_anchor_thread(
    connection: &Connection,
    thread_id: &str,
) -> Result<Option<AnchorThread>, String> {
    let thread = connection
        .query_row(
            "SELECT id, asset_id, work_id, asset_version, anchor_json, resolved,
                    created_by, created_by_name, created_at, updated_at,
                    resolved_at, resolved_by
             FROM anchor_threads
             WHERE id = ?1",
            [thread_id],
            anchor_thread_row,
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let Some(mut thread) = thread else {
        return Ok(None);
    };
    let mut notes = load_notes_for_threads(connection, &[thread.id.clone()])?;
    thread.notes = notes.remove(&thread.id).unwrap_or_default();
    Ok(Some(thread))
}

fn load_notes_for_threads(
    connection: &Connection,
    thread_ids: &[String],
) -> Result<HashMap<String, Vec<AnchorNote>>, String> {
    if thread_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let placeholders: Vec<String> = (1..=thread_ids.len())
        .map(|idx| format!("?{idx}"))
        .collect();
    let sql = format!(
        "SELECT id, thread_id, author_id, author_name, author_kind, body, created_at
         FROM anchor_notes
         WHERE thread_id IN ({})
         ORDER BY created_at ASC, rowid ASC",
        placeholders.join(", ")
    );
    let mut stmt = connection
        .prepare(&sql)
        .map_err(|error| error.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(thread_ids), |row| {
            Ok(AnchorNote {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                author_id: row.get(2)?,
                author_name: row.get(3)?,
                author_kind: row.get(4)?,
                body: row.get(5)?,
                created_at: row.get::<_, i64>(6)? as u64,
            })
        })
        .map_err(|error| error.to_string())?;
    let mut by_thread: HashMap<String, Vec<AnchorNote>> = HashMap::new();
    for row in rows {
        let note = row.map_err(|error| error.to_string())?;
        by_thread
            .entry(note.thread_id.clone())
            .or_default()
            .push(note);
    }
    Ok(by_thread)
}

fn anchor_thread_row(row: &rusqlite::Row) -> rusqlite::Result<AnchorThread> {
    let anchor_json: String = row.get(4)?;
    let target =
        sikemux_base::json::from_str::<AnchorTarget>(&anchor_json).unwrap_or(AnchorTarget::Unknown);
    let resolved = row.get::<_, i64>(5)? != 0;
    let status = if resolved {
        AnchorThreadStatus::Resolved
    } else {
        AnchorThreadStatus::Open
    };
    Ok(AnchorThread {
        id: row.get(0)?,
        asset_id: row.get(1)?,
        work_id: row.get(2)?,
        asset_version: row.get::<_, i64>(3)?.max(1) as u64,
        target,
        status,
        resolved,
        created_by: row.get(6)?,
        created_by_name: row.get(7)?,
        created_at: row.get::<_, i64>(8)? as u64,
        updated_at: row.get::<_, i64>(9)? as u64,
        resolved_at: row.get::<_, Option<i64>>(10)?.map(|at| at as u64),
        resolved_by: row.get(11)?,
        notes: Vec::new(),
    })
}

/// Additive v7 -> v8 migration: adds unified asset columns (`starred`, `work_id`, `version_group`,
/// `version`, `asset_kind`, `source_path`, `media_meta_json`) to `pages` and creates
/// `anchor_threads` + `anchor_notes` tables and indices.
pub(super) fn migrate_asset_ref_anchors(connection: &mut Connection) -> rusqlite::Result<()> {
    let has_col = |tx: &Connection, name: &str| -> rusqlite::Result<bool> {
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('pages') WHERE name = ?1",
            [name],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    };
    let scope_bare = page_scope_sql("");
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !has_col(&tx, "starred")? {
        tx.execute_batch("ALTER TABLE pages ADD COLUMN starred INTEGER NOT NULL DEFAULT 0;")?;
    }
    if !has_col(&tx, "work_id")? {
        tx.execute_batch("ALTER TABLE pages ADD COLUMN work_id INTEGER;")?;
    }
    if !has_col(&tx, "version_group")? {
        tx.execute_batch("ALTER TABLE pages ADD COLUMN version_group TEXT;")?;
    }
    if !has_col(&tx, "version")? {
        tx.execute_batch("ALTER TABLE pages ADD COLUMN version INTEGER NOT NULL DEFAULT 1;")?;
    }
    if !has_col(&tx, "asset_kind")? {
        tx.execute_batch(
            "ALTER TABLE pages ADD COLUMN asset_kind TEXT NOT NULL DEFAULT 'artifact';",
        )?;
    }
    if !has_col(&tx, "source_path")? {
        tx.execute_batch("ALTER TABLE pages ADD COLUMN source_path TEXT;")?;
    }
    if !has_col(&tx, "media_meta_json")? {
        tx.execute_batch("ALTER TABLE pages ADD COLUMN media_meta_json TEXT;")?;
    }

    tx.execute_batch(
        "UPDATE pages SET starred = 1 WHERE pinned != 0 AND starred = 0;
         UPDATE pages SET pinned = 1 WHERE starred != 0 AND pinned = 0;",
    )?;

    let backfill_group_sql = format!(
        "UPDATE pages
         SET version_group = {scope_bare} || '::' || title
         WHERE version_group IS NULL OR version_group = '';"
    );
    tx.execute(&backfill_group_sql, [])?;

    tx.execute_batch(
        "UPDATE pages
         SET version = (
             SELECT COUNT(*)
             FROM pages AS older
             WHERE older.version_group = pages.version_group
               AND (older.at < pages.at OR (older.at = pages.at AND older.rowid <= pages.rowid))
         )
         WHERE version_group IS NOT NULL
           AND EXISTS (
               SELECT 1 FROM pages AS sibling
               WHERE sibling.version_group = pages.version_group
                 AND sibling.rowid != pages.rowid
           );
         UPDATE pages
         SET starred = 1, pinned = 1
         WHERE version_group IS NOT NULL
           AND (starred = 0 OR pinned = 0)
           AND EXISTS (
               SELECT 1 FROM pages AS other
               WHERE other.version_group = pages.version_group
                 AND (other.starred != 0 OR other.pinned != 0)
           );
         CREATE INDEX IF NOT EXISTS pages_work_id ON pages(work_id);
         CREATE INDEX IF NOT EXISTS pages_version_group ON pages(version_group, version);
         CREATE INDEX IF NOT EXISTS pages_asset_kind ON pages(asset_kind);
         CREATE INDEX IF NOT EXISTS pages_source_path ON pages(source_path);
         CREATE TABLE IF NOT EXISTS anchor_threads (
             id TEXT PRIMARY KEY,
             asset_id TEXT NOT NULL,
             work_id INTEGER,
             asset_version INTEGER NOT NULL DEFAULT 1,
             anchor_json TEXT NOT NULL,
             resolved INTEGER NOT NULL DEFAULT 0,
             created_by TEXT NOT NULL DEFAULT '',
             created_by_name TEXT NOT NULL DEFAULT '',
             created_at INTEGER NOT NULL,
             updated_at INTEGER NOT NULL,
             resolved_at INTEGER,
             resolved_by TEXT
         );
         CREATE INDEX IF NOT EXISTS anchor_threads_asset_resolved
             ON anchor_threads(asset_id, resolved);
         CREATE INDEX IF NOT EXISTS anchor_threads_work_id
             ON anchor_threads(work_id);
         CREATE TABLE IF NOT EXISTS anchor_notes (
             id TEXT PRIMARY KEY,
             thread_id TEXT NOT NULL,
             author_id TEXT NOT NULL DEFAULT '',
             author_name TEXT NOT NULL DEFAULT '',
             author_kind TEXT NOT NULL DEFAULT 'person',
             body TEXT NOT NULL,
             created_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS anchor_notes_thread_created
             ON anchor_notes(thread_id, created_at);",
    )?;
    tx.commit()
}
