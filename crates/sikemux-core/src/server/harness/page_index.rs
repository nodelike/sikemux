//! Every page an agent showed, findable again: one row per page, saying who showed it, in which
//! project, when, and the ask or call it went with. Showing the same title again in the same
//! project (even from another worker or worktree) makes a new version of that page. Promoted pages
//! stay permanently until deleted, and pinned pages surface at the top of lists.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_calls::harness::{
    ListedPage, PageLife, PageSender, PageShare, PageVersion, PageVersions,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::assets::AssetKind;
use uuid::Uuid;

use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::parts::Parts;

#[path = "page_index_assets.rs"]
mod assets;
#[path = "page_index_merging.rs"]
mod merging;
pub use assets::{AssetQuery, GeneratedAssetInput, NewAnchorNote, NewAnchorThread};

const DATABASE: &str = "pages.sqlite3";
const SCHEMA_VERSION: i64 = 2;
const BACKFILLED_VERSION: i64 = 3;
const PINNED_VERSION: i64 = 4;
const FROM_TEAMMATE_VERSION: i64 = 5;
const DELIVERABLE_SHARES_VERSION: i64 = 6;
const PROJECT_GROUPS_VERSION: i64 = 7;
const ASSET_REF_ANCHORS_VERSION: i64 = 8;
const DERIVED_FROM_VERSION: i64 = 9;
const PAGE_SHARE_ACCESS_VERSION: i64 = 10;
const PAGE_SHARE_SERVER_VERSION: i64 = 11;
const WAL_SIZE_LIMIT: i64 = 8 * 1024 * 1024;
const SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);
/// How many pages an agent's page_list gives.
pub(crate) const MOST_LISTED: i64 = 50;
/// How many pages a project's library holds.
pub(crate) const LIBRARY_HOLDS: i64 = 1000;

#[derive(Clone, Debug, Default)]
pub(crate) struct Shown {
    pub id: String,
    pub title: String,
    pub project: String,
    pub agent: String,
    pub name: String,
    pub ask: Option<u64>,
}

pub(crate) struct RevisionUpdate<'a> {
    pub id: &'a str,
    pub archived_id: &'a str,
    pub ask: Option<u64>,
    pub new_title: Option<&'a str>,
    pub fallback_project: &'a str,
    pub fallback_agent: &'a str,
    pub fallback_name: &'a str,
    pub fallback_old_title: &'a str,
    pub asset_kind: Option<AssetKind>,
    pub source_path: Option<&'a str>,
    pub media_meta_json: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PageVersionInfo {
    pub id: String,
    pub title: String,
    pub version: u64,
    pub versions: u64,
    pub latest_id: String,
}

/// Cloud-ready artifact projection provenance reference stored in `pages.derived_from_json`.
/// Always identifies Living Topic Cards by `(cardId UUID, version/updatedAtMs)` or immutable
/// primary sources by `(sourceId UUID, anchor)` — never local file paths or SQLite integer rowids.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ProvenanceRef {
    Card {
        #[serde(rename = "cardId")]
        card_id: String,
        version: u64,
        #[serde(
            rename = "updatedAtMs",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        updated_at_ms: Option<u64>,
    },
    Source {
        #[serde(rename = "sourceId")]
        source_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor: Option<String>,
    },
}

fn looks_like_local_path(raw: &str) -> bool {
    let s = raw.trim();
    if s.starts_with('/')
        || s.starts_with("./")
        || s.starts_with("../")
        || s.starts_with("~/")
        || s.starts_with("file://")
        || s.starts_with('\\')
    {
        return true;
    }
    let bytes = s.as_bytes();
    matches!(
        (bytes.first(), bytes.get(1), bytes.get(2)),
        (Some(b'A'..=b'Z' | b'a'..=b'z'), Some(b':'), Some(b'\\' | b'/'))
    )
}

fn looks_like_integer_rowid(raw: &str) -> bool {
    let s = raw.trim().trim_start_matches('#');
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if let Some((_, rest)) = s.split_once(':') {
        let rest = rest.trim().trim_start_matches('#');
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
    }
    false
}

fn normalize_uuid_prefixed_id(raw: &str, prefix: &str, scheme: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{scheme} id cannot be empty"));
    }
    if looks_like_local_path(trimmed) || trimmed.contains('/') || trimmed.contains('\\') {
        return Err(format!(
            "derivedFrom cannot reference local file paths (`{trimmed}`)"
        ));
    }
    if looks_like_integer_rowid(trimmed) {
        return Err(format!(
            "derivedFrom cannot reference integer rowids (`{trimmed}`); use UUID `{prefix}<uuid>`"
        ));
    }
    let without_scheme = trimmed.strip_prefix(scheme).unwrap_or(trimmed);
    let uuid_part = without_scheme
        .strip_prefix(prefix)
        .unwrap_or(without_scheme);
    if Uuid::parse_str(uuid_part).is_err() {
        return Err(format!(
            "derivedFrom id `{trimmed}` must be a valid UUID (`{prefix}<uuid>`)"
        ));
    }
    Ok(format!("{prefix}{uuid_part}"))
}

impl ProvenanceRef {
    pub(crate) fn canonical_string(&self) -> String {
        match self {
            Self::Card {
                card_id, version, ..
            } => format!("card:{card_id}@v{version}"),
            Self::Source { source_id, anchor } => match anchor.as_deref() {
                Some(anchor) if !anchor.is_empty() => format!("src:{source_id}@{anchor}"),
                _ => format!("src:{source_id}"),
            },
        }
    }

    pub(crate) fn parse_str(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("derivedFrom entry cannot be empty".to_owned());
        }
        if looks_like_local_path(trimmed) {
            return Err(format!(
                "derivedFrom cannot reference local file paths (`{trimmed}`)"
            ));
        }
        if looks_like_integer_rowid(trimmed) {
            return Err(format!(
                "derivedFrom cannot reference integer rowids (`{trimmed}`); use UUID cardId or sourceId"
            ));
        }
        if trimmed.starts_with("card:") || trimmed.starts_with("card-") {
            let (id_part, version) = match trimmed.split_once('@') {
                Some((id, ver)) => {
                    let ver_str = ver.trim().trim_start_matches('v').trim_start_matches('V');
                    let parsed = ver_str.parse::<u64>().map_err(|_| {
                        format!(
                            "derivedFrom card ref `{trimmed}` has invalid version `{ver}` (expected @v<number>)"
                        )
                    })?;
                    (id, parsed)
                }
                None => (trimmed, 0),
            };
            let card_id = normalize_uuid_prefixed_id(id_part, "card-", "card:")?;
            return Ok(Self::Card {
                card_id,
                version,
                updated_at_ms: None,
            });
        }
        if trimmed.starts_with("src:") || trimmed.starts_with("src-") {
            let (id_part, anchor) = match trimmed.split_once('@') {
                Some((id, anc)) => {
                    let anc = anc.trim();
                    (
                        id,
                        (!anc.is_empty()).then(|| anc.chars().take(120).collect()),
                    )
                }
                None => (trimmed, None),
            };
            let source_id = normalize_uuid_prefixed_id(id_part, "src-", "src:")?;
            return Ok(Self::Source { source_id, anchor });
        }
        Err(format!(
            "derivedFrom ref `{trimmed}` must reference a Living Topic Card (`card-<uuid>@v<N>`) or primary source (`src-<uuid>[@<anchor>]`)"
        ))
    }

    pub(crate) fn parse_value(val: &Value) -> Result<Self, String> {
        if let Some(raw) = val.as_str() {
            return Self::parse_str(raw);
        }
        let Some(obj) = val.as_object() else {
            return Err("derivedFrom items must be objects ({cardId, version} / {sourceId, anchor}) or canonical strings".to_owned());
        };
        let raw_card = obj
            .get("cardId")
            .or_else(|| obj.get("card_id"))
            .and_then(Value::as_str);
        let raw_source = obj
            .get("sourceId")
            .or_else(|| obj.get("source_id"))
            .or_else(|| obj.get("sourceRef"))
            .or_else(|| obj.get("source_ref"))
            .and_then(Value::as_str);
        if let Some(card_raw) = raw_card {
            let card_id = normalize_uuid_prefixed_id(card_raw, "card-", "card:")?;
            let version = match obj.get("version") {
                Some(v) => v.as_u64().ok_or_else(|| {
                    format!("derivedFrom card `{card_id}` version must be a non-negative integer")
                })?,
                None => 0,
            };
            let updated_at_ms = obj
                .get("updatedAtMs")
                .or_else(|| obj.get("updated_at_ms"))
                .or_else(|| obj.get("hlc"))
                .and_then(Value::as_u64);
            return Ok(Self::Card {
                card_id,
                version,
                updated_at_ms,
            });
        }
        if let Some(src_raw) = raw_source {
            let (id_part, embedded_anchor) = match src_raw.trim().split_once('@') {
                Some((id, anc)) => {
                    let anc = anc.trim();
                    (id, (!anc.is_empty()).then(|| anc.to_owned()))
                }
                None => (src_raw.trim(), None),
            };
            let source_id = normalize_uuid_prefixed_id(id_part, "src-", "src:")?;
            let explicit_anchor = obj
                .get("anchor")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(120).collect::<String>());
            let anchor =
                explicit_anchor.or_else(|| embedded_anchor.map(|s| s.chars().take(120).collect()));
            return Ok(Self::Source { source_id, anchor });
        }
        Err("derivedFrom object must provide `cardId` (with optional `version`) or `sourceId` (with optional `anchor`)".to_owned())
    }
}

fn decode_provenance_json(raw: &str) -> Vec<ProvenanceRef> {
    if let Ok(structured) = sikemux_base::json::from_str::<Vec<ProvenanceRef>>(raw) {
        return structured;
    }
    if let Ok(legacy) = sikemux_base::json::from_str::<Vec<String>>(raw) {
        return legacy
            .iter()
            .filter_map(|item| ProvenanceRef::parse_str(item).ok())
            .collect();
    }
    Vec::new()
}

fn dedupe_provenance(refs: &[ProvenanceRef]) -> Vec<ProvenanceRef> {
    let mut clean: Vec<ProvenanceRef> = Vec::new();
    for item in refs {
        let duplicate = clean.iter().any(|existing| match (existing, item) {
            (ProvenanceRef::Card { card_id: a, .. }, ProvenanceRef::Card { card_id: b, .. }) => {
                a == b
            }
            (
                ProvenanceRef::Source {
                    source_id: a_id,
                    anchor: a_anc,
                },
                ProvenanceRef::Source {
                    source_id: b_id,
                    anchor: b_anc,
                },
            ) => a_id == b_id && a_anc == b_anc,
            _ => false,
        });
        if !duplicate {
            clean.push(item.clone());
        }
    }
    clean
}

/// The link page `id` is shared through, while it works.
#[derive(Clone, Debug)]
pub(crate) struct Link {
    pub id: String,
    pub key: String,
    /// The `:root` rule of the theme the page was shared in, which each new version is sealed in.
    pub theme: String,
    /// Whether the page's title and the sharer's name go with it unsealed, for the link's preview.
    pub told: bool,
    pub access_level: Option<String>,
    pub org_id: Option<String>,
    pub project_id: Option<String>,
    pub server_id: Option<String>,
    pub app_origin: Option<String>,
}

/// Recorded `(server_id, app_origin)` for a share link, keyed by share ID.
pub(crate) type ShareServerMap = HashMap<String, (Option<String>, Option<String>)>;

/// Validates and normalizes an untrusted or persisted share `app_origin` (rejecting non-HTTPS
/// non-loopback schemes, embedded credentials, paths, queries, and fragments).
pub(crate) fn validated_app_origin(raw: Option<&str>) -> Option<String> {
    raw.and_then(|origin| sikemux_client::accounts::config::canonical_origin(origin).ok())
}

/// A shared deliverable file or multi-item bundle recorded in the local pages index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredDeliverableShare {
    pub target_key: String,
    pub share_id: String,
    pub key: String,
    pub title: String,
    pub kind: String,
    pub item_count: u32,
    pub items_json: String,
    pub told: bool,
    pub created_at: u64,
    pub updated_at: u64,
    pub problem: Option<String>,
    pub access_level: Option<String>,
    pub org_id: Option<String>,
    pub project_id: Option<String>,
    pub server_id: Option<String>,
    pub app_origin: Option<String>,
}

/// A shared page whose stored copy on the server is behind its latest version.
#[derive(Clone, Debug)]
pub(crate) struct PendingShare {
    pub link: Link,
    pub behind: i64,
    pub page_id: Option<String>,
    pub title: String,
}

/// Canonical SQL expression for a `pages` row's version-group scope:
/// received teammate items stay distinct by id, project-scoped pages group by canonical project
/// across all workers, and legacy unscoped pages fall back to their agent.
fn page_scope_sql(alias: &str) -> String {
    let prefix = if alias.is_empty() {
        String::new()
    } else {
        format!("{alias}.")
    };
    format!(
        "(CASE \
            WHEN {prefix}from_teammate IS NOT NULL THEN 'received:' || {prefix}id \
            WHEN {prefix}project != '' THEN 'project:' || {prefix}project \
            ELSE 'agent:' || {prefix}agent \
         END)"
    )
}

pub(crate) fn group_scope(id: &str, project: &str, agent: &str, from_teammate: bool) -> String {
    if from_teammate {
        format!("received:{id}")
    } else if !project.is_empty() {
        format!("project:{project}")
    } else {
        format!("agent:{agent}")
    }
}

pub(crate) fn canonical_version_group(
    id: &str,
    project: &str,
    agent: &str,
    title: &str,
    from_teammate: bool,
) -> String {
    let scope = group_scope(id, project, agent, from_teammate);
    format!("{scope}::{title}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecentArtifact {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) agent_id: String,
    pub(crate) agent_name: String,
    pub(crate) at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentArtifact {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReceivedInsert {
    Inserted,
    AlreadyReceived,
    BlockedByLocal,
}

pub struct PageIndex {
    path: Option<PathBuf>,
    connection: Mutex<Option<Connection>>,
}

impl PageIndex {
    pub fn new(data_dir: Option<&Path>) -> Self {
        Self {
            path: data_dir.map(|dir| dir.join(DATABASE)),
            connection: Mutex::new(None),
        }
    }

    fn with<T>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let path = self
            .path
            .as_deref()
            .ok_or_else(|| "this core keeps no pages index".to_owned())?;
        let mut guard = self.connection.locked();
        if guard.is_none() {
            *guard = Some(open(path)?);
        }
        let Some(connection) = guard.as_mut() else {
            return Err("the pages index could not be opened".into());
        };
        work(connection)
    }

    /// Indexes a page just shown. A new version of a pinned/starred page stays pinned/starred.
    pub(crate) fn add(&self, shown: &Shown) -> Result<(), String> {
        let now = epoch_ms() as i64;
        let scope = group_scope(&shown.id, &shown.project, &shown.agent, false);
        let version_group =
            canonical_version_group(&shown.id, &shown.project, &shown.agent, &shown.title, false);
        let scope_expr = page_scope_sql("");
        let group_meta_sql = format!(
            "SELECT
                COALESCE(MAX(MAX(pinned, starred)), 0),
                COALESCE(MAX(version), 0),
                (SELECT work_id FROM pages
                 WHERE (({scope_expr} = ?1 AND title = ?2) OR version_group = ?3)
                   AND work_id IS NOT NULL
                 ORDER BY version DESC, at DESC, rowid DESC
                 LIMIT 1)
             FROM pages
             WHERE ({scope_expr} = ?1 AND title = ?2) OR version_group = ?3"
        );
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let existing_version: Option<i64> = tx
                .query_row(
                    "SELECT version FROM pages WHERE id = ?1",
                    [&shown.id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            let (group_starred, max_version, group_work_id): (i64, i64, Option<i64>) = tx
                .query_row(
                    &group_meta_sql,
                    params![scope, shown.title, version_group],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .map_err(|error| error.to_string())?;
            let version = existing_version.unwrap_or(max_version + 1).max(1);
            tx.execute(
                "INSERT OR REPLACE INTO pages
                    (id, title, project, agent, name, at, ask, seen, pinned, starred,
                     work_id, version_group, version, asset_kind)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6, ?8, ?8, ?9, ?10, ?11, 'artifact')",
                params![
                    shown.id,
                    shown.title,
                    shown.project,
                    shown.agent,
                    shown.name,
                    now,
                    shown.ask.map(|ask| ask as i64),
                    group_starred,
                    group_work_id,
                    version_group,
                    version,
                ],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE page_shares
                 SET behind = behind + 1, problem = NULL
                 WHERE scope = ?1 AND title = ?2",
                params![scope, shown.title],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())
        })
    }

    /// Returns `Ok(None)` if `id` is not indexed, `Ok(Some(true))` if it is already indexed as a
    /// received teammate page (`from_teammate IS NOT NULL`), or `Ok(Some(false))` if it belongs to
    /// a local page (`from_teammate IS NULL`).
    pub(crate) fn page_ownership(&self, id: &str) -> Result<Option<bool>, String> {
        self.with(|connection| {
            let row: Option<Option<String>> = connection
                .query_row(
                    "SELECT from_teammate FROM pages WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            Ok(row.map(|from_teammate| from_teammate.is_some()))
        })
    }

    /// Indexes a page received from a teammate. Uses an isolated `received:{id}` scope and version
    /// group, refuses to overwrite local rows (`from_teammate IS NULL`), skips already-indexed
    /// received rows, and never touches `page_shares`.
    pub(crate) fn add_received(
        &self,
        shown: &Shown,
        sender: &PageSender,
    ) -> Result<ReceivedInsert, String> {
        let now = epoch_ms() as i64;
        let version_group =
            canonical_version_group(&shown.id, &shown.project, &shown.agent, &shown.title, true);
        let sender_json = serde_json::to_string(sender).map_err(|error| error.to_string())?;
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let existing: Option<Option<String>> = tx
                .query_row(
                    "SELECT from_teammate FROM pages WHERE id = ?1",
                    [&shown.id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            match existing {
                Some(None) => return Ok(ReceivedInsert::BlockedByLocal),
                Some(Some(_)) => return Ok(ReceivedInsert::AlreadyReceived),
                None => {}
            }
            tx.execute(
                "INSERT INTO pages
                    (id, title, project, agent, name, at, ask, seen, pinned, starred,
                     work_id, version_group, version, asset_kind, from_teammate)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6, 0, 0, NULL, ?8, 1, 'artifact', ?9)",
                params![
                    shown.id,
                    shown.title,
                    shown.project,
                    shown.agent,
                    shown.name,
                    now,
                    shown.ask.map(|ask| ask as i64),
                    version_group,
                    sender_json,
                ],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(ReceivedInsert::Inserted)
        })
    }

    /// Backfills `project` on a previously unscoped page row once its canonical project is known,
    /// migrating any legacy agent-scoped share and inheriting group pin/star state.
    pub(crate) fn backfill_project(&self, id: &str, project: &str) -> Result<bool, String> {
        if project.is_empty() {
            return Ok(false);
        }
        let new_scope = format!("project:{project}");
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let existing: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT project, agent, title FROM pages WHERE id = ?1 AND from_teammate IS NULL",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            let Some((current_project, agent, title)) = existing else {
                return Ok(false);
            };
            if !current_project.is_empty() {
                return Ok(false);
            }
            let old_scope = format!("agent:{agent}");
            let new_group = format!("{new_scope}::{title}");
            let group_starred: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(MAX(pinned, starred)), 0) FROM pages
                     WHERE from_teammate IS NULL AND project = ?1 AND title = ?2",
                    params![project, title],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            tx.execute(
                "UPDATE pages
                 SET project = ?2,
                     pinned = MAX(pinned, starred, ?3),
                     starred = MAX(pinned, starred, ?3),
                     version_group = ?4
                 WHERE id = ?1",
                params![id, project, group_starred, new_group],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE pages
                 SET version = (
                     SELECT COUNT(*) FROM pages AS older
                     WHERE older.version_group = pages.version_group
                       AND (older.at < pages.at OR (older.at = pages.at AND older.rowid <= pages.rowid))
                 )
                 WHERE version_group = ?1",
                [&new_group],
            )
            .map_err(|error| error.to_string())?;
            let _ = tx.execute(
                "UPDATE OR IGNORE page_shares SET scope = ?1 WHERE scope = ?2 AND title = ?3",
                params![new_scope, old_scope, title],
            );
            let _ = tx.execute(
                "DELETE FROM page_shares WHERE scope = ?1 AND title = ?2",
                params![old_scope, title],
            );
            tx.commit().map_err(|error| error.to_string())?;
            Ok(true)
        })
    }

    /// Every non-empty project path currently stored in the index.
    pub(crate) fn distinct_projects(&self) -> Result<Vec<String>, String> {
        self.with(|connection| {
            let mut stmt = connection
                .prepare_cached("SELECT DISTINCT project FROM pages WHERE project != ''")
                .map_err(|error| error.to_string())?;
            let rows = stmt
                .query_map([], |row| row.get(0))
                .map_err(|error| error.to_string())?;
            rows.collect::<rusqlite::Result<Vec<String>>>()
                .map_err(|error| error.to_string())
        })
    }

    pub(crate) fn rename_project(
        &self,
        old_root: &Path,
        new_root: &Path,
        old_worktrees: &Path,
        new_worktrees: &Path,
    ) {
        if self.path.is_none() {
            return;
        }
        let old_str = old_root.to_string_lossy().into_owned();
        let new_str = new_root.to_string_lossy().into_owned();
        let old_prefix = format!("{old_str}/");
        let new_prefix = format!("{new_str}/");
        let old_wt_prefix = format!("{}/", old_worktrees.to_string_lossy());
        let new_wt_prefix = format!("{}/", new_worktrees.to_string_lossy());
        let old_scope = format!("project:{old_str}");
        let new_scope = format!("project:{new_str}");
        let old_scope_prefix = format!("project:{old_prefix}");
        let new_scope_prefix = format!("project:{new_prefix}");
        let old_wt_scope_prefix = format!("project:{old_wt_prefix}");
        let new_wt_scope_prefix = format!("project:{new_wt_prefix}");
        let _ = self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE pages SET project = ?2 WHERE project = ?1",
                params![old_str, new_str],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE pages SET project = ?2 || substr(project, length(?1) + 1)
                 WHERE substr(project, 1, length(?1)) = ?1",
                params![old_prefix, new_prefix],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE pages SET project = ?2 || substr(project, length(?1) + 1)
                 WHERE substr(project, 1, length(?1)) = ?1",
                params![old_wt_prefix, new_wt_prefix],
            )
            .map_err(|error| error.to_string())?;
            let old_group_exact = format!("{old_scope}::");
            let new_group_exact = format!("{new_scope}::");
            tx.execute(
                "UPDATE pages SET version_group = ?2 || substr(version_group, length(?1) + 1)
                 WHERE substr(version_group, 1, length(?1)) = ?1",
                params![old_group_exact, new_group_exact],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE pages SET version_group = ?2 || substr(version_group, length(?1) + 1)
                 WHERE substr(version_group, 1, length(?1)) = ?1",
                params![old_scope_prefix, new_scope_prefix],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE pages SET version_group = ?2 || substr(version_group, length(?1) + 1)
                 WHERE substr(version_group, 1, length(?1)) = ?1",
                params![old_wt_scope_prefix, new_wt_scope_prefix],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE OR IGNORE page_shares SET scope = ?2 WHERE scope = ?1",
                params![old_scope, new_scope],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "DELETE FROM page_shares WHERE scope = ?1",
                params![old_scope],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE OR IGNORE page_shares SET scope = ?2 || substr(scope, length(?1) + 1)
                 WHERE substr(scope, 1, length(?1)) = ?1",
                params![old_scope_prefix, new_scope_prefix],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "DELETE FROM page_shares WHERE substr(scope, 1, length(?1)) = ?1",
                params![old_scope_prefix],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE OR IGNORE page_shares SET scope = ?2 || substr(scope, length(?1) + 1)
                 WHERE substr(scope, 1, length(?1)) = ?1",
                params![old_wt_scope_prefix, new_wt_scope_prefix],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "DELETE FROM page_shares WHERE substr(scope, 1, length(?1)) = ?1",
                params![old_wt_scope_prefix],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())
        });
    }

    /// Marks a received item as read (clears the unread dot) when opened.
    pub(crate) fn mark_received_read(&self, id: &str) -> Result<bool, String> {
        self.with(|connection| {
            let raw: Option<String> = connection
                .query_row(
                    "SELECT from_teammate FROM pages WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .flatten();
            let Some(raw) = raw else {
                return Ok(false);
            };
            let Ok(mut sender) = sikemux_base::json::from_str::<PageSender>(&raw) else {
                return Ok(false);
            };
            if !sender.unread {
                return Ok(false);
            }
            sender.unread = false;
            let updated = serde_json::to_string(&sender).map_err(|error| error.to_string())?;
            connection
                .execute(
                    "UPDATE pages SET from_teammate = ?2 WHERE id = ?1",
                    params![id, updated],
                )
                .map_err(|error| error.to_string())?;
            Ok(true)
        })
    }

    /// Page `id` was shown again: updates `seen`, and attaches `ask` when it went with none. Its
    /// `at` (and optional `new_title`) moves on only when it is the latest version and what it
    /// holds `changed`.
    pub(crate) fn shown_again(
        &self,
        id: &str,
        ask: Option<u64>,
        changed: bool,
        new_title: Option<&str>,
    ) -> Result<Option<String>, String> {
        let now = epoch_ms() as i64;
        let scope_bare = page_scope_sql("");
        let latest_sql = format!(
            "SELECT latest.id
             FROM pages AS target
             JOIN pages AS latest
                 ON {} = {} AND latest.title = target.title
             WHERE target.id = ?1
             ORDER BY latest.at DESC, latest.rowid DESC
             LIMIT 1",
            page_scope_sql("latest"),
            page_scope_sql("target")
        );
        let current_sql =
            format!("SELECT {scope_bare}, title, at, from_teammate FROM pages WHERE id = ?1");
        let max_at_sql = format!(
            "SELECT COALESCE(MAX(at), 0) FROM pages WHERE {scope_bare} = ?1 AND title = ?2"
        );
        let rename_group_sql = format!(
            "UPDATE pages
             SET title = ?3,
                 version_group = ?4
             WHERE {scope_bare} = ?1 AND title = ?2 AND from_teammate IS NULL"
        );
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let current: Option<(String, String, i64, Option<String>)> = tx
                .query_row(&current_sql, [id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .optional()
                .map_err(|error| error.to_string())?;
            let latest_id: Option<String> = tx
                .query_row(&latest_sql, [id], |row| row.get(0))
                .optional()
                .map_err(|error| error.to_string())?;
            let effective_changed =
                changed && latest_id.as_deref().is_none_or(|latest| latest == id);
            let Some((scope, old_title, old_at, from_teammate)) = current else {
                tx.commit().map_err(|error| error.to_string())?;
                return Ok(None);
            };
            let updated_title = if effective_changed {
                new_title
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .filter(|title| *title != old_title)
            } else {
                None
            };
            let effective_title = updated_title.unwrap_or(&old_title);
            let new_at = if effective_changed {
                let old_max_at: i64 = tx
                    .query_row(&max_at_sql, params![&scope, &old_title], |row| row.get(0))
                    .unwrap_or(old_at);
                let target_max_at = if updated_title.is_some() {
                    tx.query_row(&max_at_sql, params![&scope, effective_title], |row| {
                        row.get(0)
                    })
                    .unwrap_or(0)
                } else {
                    0
                };
                now.max(old_max_at.max(target_max_at).max(old_at) + 1)
            } else {
                old_at
            };
            if let Some(title) = updated_title {
                let effective_group = format!("{scope}::{title}");
                if from_teammate.is_none() {
                    tx.execute(
                        &rename_group_sql,
                        params![&scope, &old_title, title, &effective_group],
                    )
                    .map_err(|error| error.to_string())?;
                    let _ = tx.execute(
                        "UPDATE OR IGNORE page_shares SET title = ?3
                         WHERE scope = ?1 AND title = ?2",
                        params![&scope, &old_title, title],
                    );
                }
                tx.execute(
                    "UPDATE pages
                     SET title = ?2,
                         version_group = ?3,
                         ask = COALESCE(ask, ?4),
                         seen = ?5,
                         at = ?6
                     WHERE id = ?1",
                    params![
                        id,
                        title,
                        &effective_group,
                        ask.map(|ask| ask as i64),
                        now,
                        new_at,
                    ],
                )
                .map_err(|error| error.to_string())?;
            } else {
                tx.execute(
                    "UPDATE pages SET ask = COALESCE(ask, ?2), seen = ?3, at = ?4
                     WHERE id = ?1",
                    params![id, ask.map(|ask| ask as i64), now, new_at],
                )
                .map_err(|error| error.to_string())?;
            }
            if effective_changed {
                tx.execute(
                    "UPDATE page_shares
                     SET behind = behind + 1, problem = NULL
                     WHERE scope = ?1 AND title = ?2",
                    params![&scope, effective_title],
                )
                .map_err(|error| error.to_string())?;
            }
            tx.commit().map_err(|error| error.to_string())?;
            Ok(Some(effective_title.to_owned()))
        })
    }

    /// Archives the prior snapshot of `update.id` under `update.archived_id` and advances
    /// `update.id` to the next version in the same group (keeping `page_shares` and version
    /// history unified even if the title changes).
    pub(crate) fn archive_and_update(
        &self,
        update: &RevisionUpdate<'_>,
    ) -> Result<Option<String>, String> {
        let now = epoch_ms() as i64;
        let scope_bare = page_scope_sql("");
        let latest_sql = format!(
            "SELECT latest.id
             FROM pages AS target
             JOIN pages AS latest
                 ON {} = {} AND latest.title = target.title
             WHERE target.id = ?1
             ORDER BY latest.at DESC, latest.rowid DESC
             LIMIT 1",
            page_scope_sql("latest"),
            page_scope_sql("target")
        );
        let current_sql = format!(
            "SELECT {scope_bare}, title, at, version, from_teammate FROM pages WHERE id = ?1"
        );
        let group_bounds_sql = format!(
            "SELECT COALESCE(MAX(at), 0), COALESCE(MAX(version), 0)
             FROM pages
             WHERE {scope_bare} = ?1 AND title = ?2"
        );
        let rename_group_sql = format!(
            "UPDATE pages
             SET title = ?3,
                 version_group = ?4
             WHERE {scope_bare} = ?1 AND title = ?2 AND from_teammate IS NULL"
        );
        let asset_kind_str = update.asset_kind.map(|kind| kind.as_str());
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let current: Option<(String, String, i64, i64, Option<String>)> = tx
                .query_row(&current_sql, [update.id], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })
                .optional()
                .map_err(|error| error.to_string())?;

            let Some((scope, old_title, old_at, old_version, from_teammate)) = current else {
                let effective_title = update
                    .new_title
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .unwrap_or(update.fallback_old_title);
                let version_group = canonical_version_group(
                    update.id,
                    update.fallback_project,
                    update.fallback_agent,
                    effective_title,
                    false,
                );
                let kind_str = asset_kind_str.unwrap_or("artifact");
                let archived_at = now.saturating_sub(1);
                tx.execute(
                    "INSERT INTO pages
                        (id, title, project, agent, name, at, ask, seen, pinned, starred,
                         version_group, version, asset_kind, source_path, media_meta_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?6, 0, 0, ?7, 1, ?8, NULL, NULL)",
                    params![
                        update.archived_id,
                        effective_title,
                        update.fallback_project,
                        update.fallback_agent,
                        update.fallback_name,
                        archived_at,
                        &version_group,
                        kind_str,
                    ],
                )
                .map_err(|error| error.to_string())?;
                tx.execute(
                    "INSERT INTO pages
                        (id, title, project, agent, name, at, ask, seen, pinned, starred,
                         version_group, version, asset_kind, source_path, media_meta_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6, 0, 0, ?8, 2, ?9, ?10, ?11)",
                    params![
                        update.id,
                        effective_title,
                        update.fallback_project,
                        update.fallback_agent,
                        update.fallback_name,
                        now,
                        update.ask.map(|ask| ask as i64),
                        &version_group,
                        kind_str,
                        update.source_path,
                        update.media_meta_json,
                    ],
                )
                .map_err(|error| error.to_string())?;
                tx.commit().map_err(|error| error.to_string())?;
                return Ok(Some(effective_title.to_owned()));
            };

            let latest_id: Option<String> = tx
                .query_row(&latest_sql, [update.id], |row| row.get(0))
                .optional()
                .map_err(|error| error.to_string())?;
            if latest_id
                .as_deref()
                .is_some_and(|latest| latest != update.id)
            {
                tx.commit().map_err(|error| error.to_string())?;
                return Ok(Some(old_title));
            }

            let updated_title = update
                .new_title
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .filter(|title| *title != old_title);
            let effective_title = updated_title.unwrap_or(&old_title);
            let effective_group = format!("{scope}::{effective_title}");

            let (old_max_at, old_max_version): (i64, i64) = tx
                .query_row(&group_bounds_sql, params![&scope, &old_title], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap_or((old_at, old_version));
            let (target_max_at, target_max_version): (i64, i64) = if updated_title.is_some() {
                tx.query_row(&group_bounds_sql, params![&scope, effective_title], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap_or((0, 0))
            } else {
                (0, 0)
            };
            let new_at = now.max(old_max_at.max(target_max_at).max(old_at) + 1);
            let next_version = old_max_version.max(target_max_version).max(old_version) + 1;

            tx.execute(
                "INSERT INTO pages
                    (id, title, project, agent, name, at, ask, call, kept, pinned, settled, seen,
                     from_teammate, starred, work_id, version_group, version, asset_kind,
                     source_path, media_meta_json, derived_from_json)
                 SELECT
                    ?2, ?3, project, agent, name, at, ask, call, kept, pinned, settled, seen,
                    from_teammate, starred, work_id, ?4, version, asset_kind,
                    source_path, media_meta_json, derived_from_json
                 FROM pages
                 WHERE id = ?1",
                params![
                    update.id,
                    update.archived_id,
                    effective_title,
                    &effective_group,
                ],
            )
            .map_err(|error| error.to_string())?;

            if let Some(title) = updated_title {
                if from_teammate.is_none() {
                    tx.execute(
                        &rename_group_sql,
                        params![&scope, &old_title, title, &effective_group],
                    )
                    .map_err(|error| error.to_string())?;
                    let _ = tx.execute(
                        "UPDATE OR IGNORE page_shares SET title = ?3
                         WHERE scope = ?1 AND title = ?2",
                        params![&scope, &old_title, title],
                    );
                }
            }

            tx.execute(
                "UPDATE pages
                 SET title = ?2,
                     version_group = ?3,
                     version = ?4,
                     at = ?5,
                     seen = ?6,
                     ask = COALESCE(ask, ?7),
                     asset_kind = COALESCE(?8, asset_kind),
                     source_path = COALESCE(?9, source_path),
                     media_meta_json = COALESCE(?10, media_meta_json)
                 WHERE id = ?1",
                params![
                    update.id,
                    effective_title,
                    &effective_group,
                    next_version,
                    new_at,
                    now,
                    update.ask.map(|ask| ask as i64),
                    asset_kind_str,
                    update.source_path,
                    update.media_meta_json,
                ],
            )
            .map_err(|error| error.to_string())?;

            tx.execute(
                "UPDATE page_shares
                 SET behind = behind + 1, problem = NULL
                 WHERE scope = ?1 AND title = ?2",
                params![&scope, effective_title],
            )
            .map_err(|error| error.to_string())?;

            tx.commit().map_err(|error| error.to_string())?;
            Ok(Some(effective_title.to_owned()))
        })
    }

    /// Indexes a historical archived snapshot synced from a linked host right before `latest_id`
    /// in its version group so cross-host version history stays ordered regardless of clock skew.
    pub(crate) fn add_archived_synced(
        &self,
        shown: &Shown,
        latest_id: &str,
    ) -> Result<bool, String> {
        let now = epoch_ms() as i64;
        let scope_bare = page_scope_sql("");
        let scope_older = page_scope_sql("older");
        let latest_sql = format!(
            "SELECT {scope_bare}, title, project, agent, name, at, pinned, starred, work_id, version_group
             FROM pages
             WHERE id = ?1"
        );
        let max_older_sql = format!(
            "SELECT MAX(at) FROM pages WHERE {scope_bare} = ?1 AND title = ?2 AND id != ?3"
        );
        let renumber_sql = format!(
            "UPDATE pages
             SET version = (
                 SELECT COUNT(*) FROM pages AS older
                 WHERE {scope_older} = ?1 AND older.title = ?2
                   AND (older.at < pages.at OR (older.at = pages.at AND older.rowid <= pages.rowid))
             )
             WHERE {scope_bare} = ?1 AND title = ?2"
        );
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM pages WHERE id = ?1 LIMIT 1",
                    [&shown.id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            if exists.is_some() {
                tx.commit().map_err(|error| error.to_string())?;
                return Ok(false);
            }
            struct LatestRow {
                scope: String,
                title: String,
                project: String,
                agent: String,
                name: String,
                at: i64,
                pinned: i64,
                starred: i64,
                work_id: Option<i64>,
                version_group: Option<String>,
            }
            let latest: Option<LatestRow> = tx
                .query_row(&latest_sql, [latest_id], |row| {
                    Ok(LatestRow {
                        scope: row.get(0)?,
                        title: row.get(1)?,
                        project: row.get(2)?,
                        agent: row.get(3)?,
                        name: row.get(4)?,
                        at: row.get(5)?,
                        pinned: row.get(6)?,
                        starred: row.get(7)?,
                        work_id: row.get(8)?,
                        version_group: row.get(9)?,
                    })
                })
                .optional()
                .map_err(|error| error.to_string())?;

            let Some(LatestRow {
                scope,
                title,
                project,
                agent: latest_agent,
                name: latest_name,
                at: latest_at,
                pinned,
                starred,
                work_id,
                version_group,
            }) = latest
            else {
                let vg = canonical_version_group(
                    &shown.id,
                    &shown.project,
                    &shown.agent,
                    &shown.title,
                    false,
                );
                tx.execute(
                    "INSERT INTO pages
                        (id, title, project, agent, name, at, ask, seen, pinned, starred,
                         version_group, version, asset_kind)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6, 0, 0, ?8, 1, 'artifact')",
                    params![
                        shown.id,
                        shown.title,
                        shown.project,
                        shown.agent,
                        shown.name,
                        now,
                        shown.ask.map(|ask| ask as i64),
                        vg,
                    ],
                )
                .map_err(|error| error.to_string())?;
                tx.commit().map_err(|error| error.to_string())?;
                return Ok(true);
            };

            let max_older_at: Option<i64> = tx
                .query_row(&max_older_sql, params![&scope, &title, latest_id], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(|error| error.to_string())?
                .flatten();
            let archived_at = match max_older_at {
                Some(prev) => prev + 1,
                None => latest_at.saturating_sub(1),
            };
            if archived_at >= latest_at {
                tx.execute(
                    "UPDATE pages SET at = ?2 WHERE id = ?1",
                    params![latest_id, archived_at + 1],
                )
                .map_err(|error| error.to_string())?;
            }
            let agent = if shown.agent.is_empty() {
                latest_agent
            } else {
                shown.agent.clone()
            };
            let name = if shown.name.is_empty() {
                latest_name
            } else {
                shown.name.clone()
            };
            let vg = version_group
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| format!("{scope}::{title}"));
            let group_starred = pinned.max(starred);
            tx.execute(
                "INSERT INTO pages
                    (id, title, project, agent, name, at, ask, seen, pinned, starred,
                     work_id, version_group, version, asset_kind)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6, ?8, ?8, ?9, ?10, 1, 'artifact')",
                params![
                    shown.id,
                    title,
                    project,
                    agent,
                    name,
                    archived_at,
                    shown.ask.map(|ask| ask as i64),
                    group_starred,
                    work_id,
                    vg,
                ],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(&renumber_sql, params![&scope, &title])
                .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(true)
        })
    }

    /// Whether `id` is the newest snapshot in its version group (or unindexed).
    pub(crate) fn is_latest(&self, id: &str) -> Result<bool, String> {
        let latest_sql = format!(
            "SELECT latest.id
             FROM pages AS target
             JOIN pages AS latest
                 ON {} = {} AND latest.title = target.title
             WHERE target.id = ?1
             ORDER BY latest.at DESC, latest.rowid DESC
             LIMIT 1",
            page_scope_sql("latest"),
            page_scope_sql("target")
        );
        self.with(|connection| {
            let latest_id: Option<String> = connection
                .query_row(&latest_sql, [id], |row| row.get(0))
                .optional()
                .map_err(|error| error.to_string())?;
            Ok(latest_id.as_deref().is_none_or(|latest| latest == id))
        })
    }

    /// Pins or unpins every version of page `id` so it surfaces at the top of lists.
    /// Synchronized with `starred` per Decision #970.
    pub(crate) fn pin(&self, id: &str, pinned: bool) -> Result<(), String> {
        self.star(id, pinned)
    }

    pub(crate) fn link_calls(&self, ids: &[String], call: &str) {
        let _ = self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            {
                let mut stmt = tx
                    .prepare_cached("UPDATE pages SET call = ?2 WHERE id = ?1")
                    .map_err(|error| error.to_string())?;
                for id in ids {
                    let _ = stmt.execute(params![id, call]);
                }
            }
            tx.commit().map_err(|error| error.to_string())
        });
    }

    #[cfg(test)]
    pub(crate) fn set_at_for_test(&self, id: &str, at: u64) {
        let _ = self.with(|connection| {
            connection
                .execute(
                    "UPDATE pages SET at = ?2 WHERE id = ?1",
                    params![id, at as i64],
                )
                .map_err(|error| error.to_string())?;
            Ok(())
        });
    }

    /// Stores structured cloud-ready provenance references (`(cardId UUID, version)` and
    /// `(sourceId UUID, anchor)`) in `pages.derived_from_json`. Passing an empty slice clears it.
    pub(crate) fn set_provenance(&self, id: &str, refs: &[ProvenanceRef]) -> Result<(), String> {
        let clean = dedupe_provenance(refs);
        let encoded = if clean.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&clean).map_err(|error| error.to_string())?)
        };
        self.with(|connection| {
            connection
                .execute(
                    "UPDATE pages SET derived_from_json = ?2 WHERE id = ?1",
                    params![id, encoded],
                )
                .map_err(|error| error.to_string())?;
            Ok(())
        })
    }

    /// Reads structured provenance references attached to page `id`.
    pub(crate) fn provenance(&self, id: &str) -> Result<Vec<ProvenanceRef>, String> {
        self.with(|connection| {
            let raw: Option<String> = connection
                .query_row(
                    "SELECT derived_from_json FROM pages WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .flatten();
            Ok(raw
                .as_deref()
                .map(decode_provenance_json)
                .unwrap_or_default())
        })
    }

    /// Batch-reads structured provenance references for a set of page IDs in one SQL query.
    pub(crate) fn provenance_map(
        &self,
        ids: &[String],
    ) -> Result<HashMap<String, Vec<ProvenanceRef>>, String> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut unique: Vec<&str> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for id in ids {
            let trimmed = id.trim();
            if !trimmed.is_empty() && seen.insert(trimmed) {
                unique.push(trimmed);
            }
        }
        if unique.is_empty() {
            return Ok(HashMap::new());
        }
        let places = vec!["?"; unique.len()].join(", ");
        let sql = format!(
            "SELECT id, derived_from_json FROM pages
             WHERE id IN ({places}) AND derived_from_json IS NOT NULL"
        );
        self.with(|connection| {
            let mut stmt = connection
                .prepare(&sql)
                .map_err(|error| error.to_string())?;
            let rows = stmt
                .query_map(params_from_iter(unique.iter().copied()), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|error| error.to_string())?;
            let mut map = HashMap::new();
            for row in rows {
                let (page_id, raw) = row.map_err(|error| error.to_string())?;
                let parsed = decode_provenance_json(&raw);
                if !parsed.is_empty() {
                    map.insert(page_id, parsed);
                }
            }
            Ok(map)
        })
    }

    /// Stores optional Layer 3 provenance references (`src:<id>@<anchor>`, signal IDs, etc.)
    /// on page `id`. Passing an empty slice clears the stored provenance list.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn set_derived_from(&self, id: &str, derived_from: &[String]) -> Result<(), String> {
        let mut clean = Vec::new();
        for raw in derived_from {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !clean.iter().any(|item| item == trimmed) {
                clean.push(trimmed.to_owned());
            }
        }
        let encoded = if clean.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&clean).map_err(|error| error.to_string())?)
        };
        self.with(|connection| {
            connection
                .execute(
                    "UPDATE pages SET derived_from_json = ?2 WHERE id = ?1",
                    params![id, encoded],
                )
                .map_err(|error| error.to_string())?;
            Ok(())
        })
    }

    /// Reads optional Layer 3 provenance references attached to page `id` as strings.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn derived_from(&self, id: &str) -> Result<Vec<String>, String> {
        self.with(|connection| {
            let raw: Option<String> = connection
                .query_row(
                    "SELECT derived_from_json FROM pages WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .flatten();
            let Some(json) = raw else {
                return Ok(Vec::new());
            };
            if let Ok(structured) = sikemux_base::json::from_str::<Vec<ProvenanceRef>>(&json) {
                return Ok(structured
                    .iter()
                    .map(ProvenanceRef::canonical_string)
                    .collect());
            }
            Ok(sikemux_base::json::from_str::<Vec<String>>(&json).unwrap_or_default())
        })
    }

    pub(crate) fn has_page(&self, id: &str) -> bool {
        self.with(|connection| {
            connection
                .query_row("SELECT 1 FROM pages WHERE id = ?1 LIMIT 1", [id], |row| {
                    row.get::<_, i64>(0)
                })
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
        .is_some()
    }

    pub(crate) fn title_of(&self, id: &str) -> Option<String> {
        self.with(|connection| {
            connection
                .query_row("SELECT title FROM pages WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
    }

    /// Returns the page's title when `id` was created within `max_age_ms` and has not been
    /// linked to any open or closed ask call yet.
    pub(crate) fn recent_unlinked_title(&self, id: &str, max_age_ms: u64) -> Option<String> {
        let now = epoch_ms();
        let (title, at, call): (String, i64, Option<String>) = self
            .with(|connection| {
                connection
                    .query_row(
                        "SELECT title, at, call FROM pages WHERE id = ?1",
                        [id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()
                    .map_err(|error| error.to_string())
            })
            .ok()
            .flatten()?;
        let unlinked = call.as_deref().is_none_or(|c| c.trim().is_empty());
        let recent = u64::try_from(at)
            .ok()
            .is_some_and(|at| now.saturating_sub(at) <= max_age_ms);
        (unlinked && recent).then_some(title)
    }

    /// Top `limit` newest kept artifacts in `project` created at or after `min_at` (latest
    /// version per `(scope, title)`) that are not referenced by any open `ask`.
    pub(crate) fn recent_unasked_project_artifacts(
        &self,
        project: &str,
        min_at: u64,
        open_call_ids: &HashSet<String>,
        open_page_ids: &HashSet<String>,
        limit: usize,
    ) -> Result<Vec<RecentArtifact>, String> {
        if limit == 0 || project.is_empty() {
            return Ok(Vec::new());
        }
        let scope_bare = page_scope_sql("");
        let min_at = i64::try_from(min_at).unwrap_or(i64::MAX);
        self.with(|connection| {
            let mut open_groups: HashSet<(String, String)> = HashSet::new();
            if !open_call_ids.is_empty() || !open_page_ids.is_empty() {
                let group_sql = format!(
                    "SELECT id, call, {scope_bare}, title
                     FROM pages
                     WHERE project = ?1
                       AND from_teammate IS NULL
                       AND asset_kind IN ('artifact', 'markdown', 'html')"
                );
                let mut stmt = connection
                    .prepare_cached(&group_sql)
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map(params![project], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                for row in rows {
                    let (id, call, scope, title) = row.map_err(|error| error.to_string())?;
                    let linked_open = open_page_ids.contains(&id)
                        || call
                            .as_deref()
                            .is_some_and(|call| open_call_ids.contains(call));
                    if linked_open {
                        open_groups.insert((scope, title));
                    }
                }
            }
            let sql = format!(
                "SELECT p.id, p.title, p.agent, p.name, p.at, p.call, p.group_scope
                 FROM (
                     SELECT id, title, agent, name, at, call, rowid,
                         {scope_bare} AS group_scope,
                         ROW_NUMBER() OVER (PARTITION BY {scope_bare}, title ORDER BY at DESC, rowid DESC) AS newest
                     FROM pages
                     WHERE project = ?1
                       AND from_teammate IS NULL
                       AND asset_kind IN ('artifact', 'markdown', 'html')
                 ) AS p
                 WHERE p.newest = 1 AND p.at >= ?2
                 ORDER BY p.at DESC, p.rowid DESC"
            );
            let mut stmt = connection
                .prepare_cached(&sql)
                .map_err(|error| error.to_string())?;
            let rows = stmt
                .query_map(params![project, min_at], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, String>(6)?,
                    ))
                })
                .map_err(|error| error.to_string())?;
            let mut out = Vec::with_capacity(limit);
            for row in rows {
                let (id, title, agent_id, agent_name, at, call, group_scope) =
                    row.map_err(|error| error.to_string())?;
                if open_page_ids.contains(&id)
                    || call
                        .as_deref()
                        .is_some_and(|call| open_call_ids.contains(call))
                    || open_groups.contains(&(group_scope, title.clone()))
                {
                    continue;
                }
                out.push(RecentArtifact {
                    id,
                    title,
                    agent_id,
                    agent_name,
                    at: u64::try_from(at).unwrap_or(0),
                });
                if out.len() >= limit {
                    break;
                }
            }
            Ok(out)
        })
    }

    /// The agent that showed page `id`, and the folder of its project.
    pub(crate) fn shown_by(&self, id: &str) -> Option<(String, String)> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT agent, project FROM pages WHERE id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
    }

    /// Latest kept artifacts created or shown by `agent`, newest first, optionally filtered to
    /// items created or re-shown at or after `since_ms`.
    pub(crate) fn agent_artifacts(
        &self,
        agent: &str,
        since_ms: Option<u64>,
        limit: usize,
    ) -> Result<Vec<AgentArtifact>, String> {
        if limit == 0 || agent.is_empty() {
            return Ok(Vec::new());
        }
        let scope_bare = page_scope_sql("");
        let min_at = since_ms.map(|at| i64::try_from(at).unwrap_or(i64::MAX));
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        self.with(|connection| {
            let sql = format!(
                "SELECT p.id, p.title, p.touched_at
                 FROM (
                     SELECT id, title, MAX(at, seen) AS touched_at, rowid,
                         ROW_NUMBER() OVER (PARTITION BY {scope_bare}, title ORDER BY at DESC, rowid DESC) AS newest
                     FROM pages
                     WHERE agent = ?1
                       AND from_teammate IS NULL
                       AND asset_kind IN ('artifact', 'markdown', 'html')
                 ) AS p
                 WHERE p.newest = 1
                   AND (?2 IS NULL OR p.touched_at >= ?2)
                 ORDER BY p.touched_at DESC, p.rowid DESC
                 LIMIT ?3"
            );
            let mut stmt = connection
                .prepare_cached(&sql)
                .map_err(|error| error.to_string())?;
            let rows = stmt
                .query_map(params![agent, min_at, limit_i64], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })
                .map_err(|error| error.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                let (id, title, touched_at) = row.map_err(|error| error.to_string())?;
                if !crate::pages::is_page_id(&id) {
                    continue;
                }
                out.push(AgentArtifact {
                    id,
                    title,
                    at: u64::try_from(touched_at).unwrap_or(0),
                });
            }
            Ok(out)
        })
    }

    /// The latest version of at most `most` pages whose title holds every one of `words`, newest
    /// first, from `project` alone when one is named. `open` names the calls still open.
    pub(crate) fn list(
        &self,
        words: &[String],
        project: Option<&str>,
        open_calls: &HashSet<String>,
        most: i64,
    ) -> Result<Vec<ListedPage>, String> {
        let projects = project.map(|p| vec![p.to_owned()]);
        self.list_filtered(words, projects.as_deref(), None, open_calls, most)
    }

    /// The latest version of at most `most` pages from any of `projects`, newest first.
    pub(crate) fn list_for_projects(
        &self,
        projects: &[String],
        words: &[String],
        open_calls: &HashSet<String>,
        most: i64,
    ) -> Result<Vec<ListedPage>, String> {
        if projects.is_empty() {
            return Ok(Vec::new());
        }
        self.list_filtered(words, Some(projects), None, open_calls, most)
    }

    /// The latest version of at most `most` pages whose group has at least one version shown by
    /// any agent in `agents`, newest first.
    pub(crate) fn list_for_agents(
        &self,
        agents: &[String],
        words: &[String],
        open_calls: &HashSet<String>,
        most: i64,
    ) -> Result<Vec<ListedPage>, String> {
        if agents.is_empty() {
            return Ok(Vec::new());
        }
        self.list_filtered(words, None, Some(agents), open_calls, most)
    }

    fn list_filtered(
        &self,
        words: &[String],
        projects: Option<&[String]>,
        agents: Option<&[String]>,
        open_calls: &HashSet<String>,
        most: i64,
    ) -> Result<Vec<ListedPage>, String> {
        let scope_bare = page_scope_sql("");
        let scope_v = page_scope_sql("v");
        self.with(|connection| {
            settle(connection, open_calls).map_err(|error| error.to_string())?;
            let matched_groups: Option<HashSet<(String, String)>> = if let Some(agents) = agents {
                let wanted: HashSet<&str> = agents.iter().map(String::as_str).collect();
                let mut groups = HashSet::new();
                let group_sql = format!(
                    "SELECT DISTINCT {scope_bare}, title, agent
                     FROM pages
                     WHERE asset_kind IN ('artifact', 'markdown', 'html')"
                );
                let mut stmt = connection
                    .prepare_cached(&group_sql)
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                for row in rows {
                    let (scope, title, agent) = row.map_err(|error| error.to_string())?;
                    if wanted.contains(agent.as_str()) {
                        groups.insert((scope, title));
                    }
                }
                if groups.is_empty() {
                    return Ok(Vec::new());
                }
                Some(groups)
            } else {
                None
            };
            let mut sql = format!(
                "SELECT p.id, p.title, p.project, p.name, p.at, p.versions, p.group_pinned, p.call, p.settled,
                    p.seen, s.id, s.key, s.problem, p.agent, p.from_teammate, p.versions, p.id, p.group_scope, p.asset_kind,
                    s.access_level, s.org_id, s.project_id, s.app_origin FROM (
                    SELECT *,
                        {scope_bare} AS group_scope,
                        COUNT(*) OVER version AS versions,
                        MAX(MAX(pinned, starred)) OVER version AS group_pinned,
                        ROW_NUMBER() OVER (version ORDER BY at DESC, rowid DESC) AS newest
                    FROM pages
                    WHERE asset_kind IN ('artifact', 'markdown', 'html')
                    WINDOW version AS (PARTITION BY {scope_bare}, title)
                ) AS p LEFT JOIN page_shares AS s
                    ON (s.scope, s.title) = (p.group_scope, p.title)
                WHERE p.newest = 1"
            );
            let mut values: Vec<String> = Vec::new();
            if let Some(projects) = projects {
                let start = values.len() + 1;
                let placeholders: Vec<String> = (0..projects.len())
                    .map(|offset| format!("?{}", start + offset))
                    .collect();
                values.extend(projects.iter().cloned());
                sql.push_str(&format!(
                    " AND (p.project IN ({}) OR (p.from_teammate IS NOT NULL AND p.project = ''))",
                    placeholders.join(", ")
                ));
            }
            for word in words {
                let escaped = word
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                values.push(format!("%{escaped}%"));
                let like_param = values.len();
                if crate::pages::is_page_id(word) {
                    values.push(word.to_owned());
                    let id_param = values.len();
                    sql.push_str(&format!(
                        " AND (p.id = ?{id_param} OR p.title LIKE ?{like_param} ESCAPE '\\' OR EXISTS (SELECT 1 FROM pages AS v WHERE v.id = ?{id_param} AND {scope_v} = p.group_scope AND v.title = p.title))"
                    ));
                } else {
                    sql.push_str(&format!(" AND p.title LIKE ?{like_param} ESCAPE '\\'"));
                }
            }
            sql.push_str(" ORDER BY p.group_pinned DESC, p.at DESC");
            if matched_groups.is_none() {
                sql.push_str(&format!(" LIMIT {most}"));
            }
            let mut statement = connection
                .prepare(&sql)
                .map_err(|error| error.to_string())?;
            let rows = statement
                .query_map(rusqlite::params_from_iter(values), |row| {
                    Ok((listed_row(row)?, row.get::<_, String>(17)?))
                })
                .map_err(|error| error.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                let (page, scope) = row.map_err(|error| error.to_string())?;
                if let Some(groups) = &matched_groups {
                    if !groups.contains(&(scope, page.title.clone())) {
                        continue;
                    }
                }
                out.push(page);
                if out.len() >= most.max(0) as usize {
                    break;
                }
            }
            Ok(out)
        })
    }

    pub(crate) fn get(
        &self,
        id: &str,
        open_calls: &HashSet<String>,
    ) -> Result<Option<ListedPage>, String> {
        let scope_p = page_scope_sql("p");
        let scope_v = page_scope_sql("v");
        let scope_l = page_scope_sql("l");
        let sql = format!(
            "SELECT p.id, p.title, p.project, p.name, p.at,
                (SELECT COUNT(*) FROM pages AS v WHERE {scope_v} = {scope_p} AND v.title = p.title),
                (SELECT MAX(MAX(v.pinned, v.starred)) FROM pages AS v WHERE {scope_v} = {scope_p} AND v.title = p.title),
                p.call, p.settled, p.seen,
                s.id, s.key, s.problem, p.agent, p.from_teammate,
                (SELECT COUNT(*) FROM pages AS v
                 WHERE {scope_v} = {scope_p} AND v.title = p.title
                   AND (v.at < p.at OR (v.at = p.at AND v.rowid <= p.rowid))),
                (SELECT l.id FROM pages AS l
                 WHERE {scope_l} = {scope_p} AND l.title = p.title
                 ORDER BY l.at DESC, l.rowid DESC LIMIT 1),
                NULL, p.asset_kind, s.access_level, s.org_id, s.project_id, s.app_origin
             FROM pages AS p
             LEFT JOIN page_shares AS s
                 ON (s.scope, s.title) = ({scope_p}, p.title)
             WHERE p.id = ?1"
        );
        self.with(|connection| {
            settle(connection, open_calls).map_err(|error| error.to_string())?;
            connection
                .query_row(&sql, params![id], listed_row)
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    /// All versions in `id`'s version group, ordered newest-first.
    pub(crate) fn versions(
        &self,
        id: &str,
        open_calls: &HashSet<String>,
    ) -> Result<Option<PageVersions>, String> {
        let sql = format!(
            "SELECT v.id, v.title, v.at, v.name, v.agent,
                MAX(MAX(v.pinned, v.starred)) OVER (),
                v.call, v.settled, v.seen,
                ROW_NUMBER() OVER (ORDER BY v.at ASC, v.rowid ASC) AS ordinal
             FROM pages AS target
             JOIN pages AS v
                 ON {} = {} AND v.title = target.title
             WHERE target.id = ?1
             ORDER BY v.at DESC, v.rowid DESC",
            page_scope_sql("v"),
            page_scope_sql("target")
        );
        self.with(|connection| {
            settle(connection, open_calls).map_err(|error| error.to_string())?;
            let mut statement = connection
                .prepare(&sql)
                .map_err(|error| error.to_string())?;
            let mut versions: Vec<PageVersion> = statement
                .query_map(params![id], |row| {
                    Ok(PageVersion {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        created_at: row.get::<_, i64>(2)? as u64,
                        agent: row.get(3)?,
                        agent_id: row.get(4)?,
                        pinned: row.get(5)?,
                        life: PageLife::Kept,
                        version: row.get::<_, i64>(9)? as u64,
                        is_latest: false,
                    })
                })
                .map_err(|error| error.to_string())?
                .collect::<rusqlite::Result<_>>()
                .map_err(|error| error.to_string())?;
            let Some(first) = versions.first_mut() else {
                return Ok(None);
            };
            first.is_latest = true;
            let latest_id = first.id.clone();
            Ok(Some(PageVersions {
                latest_id,
                versions,
            }))
        })
    }

    /// All non-received versions matching `title` in any of `projects`, ordered newest-first.
    pub(crate) fn versions_by_title(
        &self,
        projects: &[String],
        title: &str,
        open_calls: &HashSet<String>,
    ) -> Result<Vec<PageVersion>, String> {
        if projects.is_empty() || title.is_empty() {
            return Ok(Vec::new());
        }
        self.with(|connection| {
            settle(connection, open_calls).map_err(|error| error.to_string())?;
            let placeholders: Vec<String> = (0..projects.len())
                .map(|offset| format!("?{}", offset + 2))
                .collect();
            let sql = format!(
                "SELECT v.id, v.title, v.at, v.name, v.agent,
                    MAX(v.pinned) OVER (),
                    v.call, v.settled, v.seen,
                    ROW_NUMBER() OVER (ORDER BY v.at ASC, v.rowid ASC) AS ordinal
                 FROM pages AS v
                 WHERE v.from_teammate IS NULL
                   AND v.title = ?1
                   AND v.project IN ({})
                 ORDER BY v.at DESC, v.rowid DESC",
                placeholders.join(", ")
            );
            let mut values = Vec::with_capacity(projects.len() + 1);
            values.push(title.to_owned());
            values.extend(projects.iter().cloned());
            let mut statement = connection
                .prepare(&sql)
                .map_err(|error| error.to_string())?;
            let mut versions: Vec<PageVersion> = statement
                .query_map(rusqlite::params_from_iter(values), |row| {
                    Ok(PageVersion {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        created_at: row.get::<_, i64>(2)? as u64,
                        agent: row.get(3)?,
                        agent_id: row.get(4)?,
                        pinned: row.get(5)?,
                        life: PageLife::Kept,
                        version: row.get::<_, i64>(9)? as u64,
                        is_latest: false,
                    })
                })
                .map_err(|error| error.to_string())?
                .collect::<rusqlite::Result<_>>()
                .map_err(|error| error.to_string())?;
            if let Some(first) = versions.first_mut() {
                first.is_latest = true;
            }
            Ok(versions)
        })
    }

    /// Snapshot ordinal, group total, and latest id for `id`.
    pub(crate) fn version_info(&self, id: &str) -> Option<PageVersionInfo> {
        let scope_p = page_scope_sql("p");
        let scope_v = page_scope_sql("v");
        let scope_l = page_scope_sql("l");
        let sql = format!(
            "SELECT p.id, p.title,
                (SELECT COUNT(*) FROM pages AS v
                 WHERE {scope_v} = {scope_p} AND v.title = p.title
                   AND (v.at < p.at OR (v.at = p.at AND v.rowid <= p.rowid))),
                (SELECT COUNT(*) FROM pages AS v
                 WHERE {scope_v} = {scope_p} AND v.title = p.title),
                (SELECT l.id FROM pages AS l
                 WHERE {scope_l} = {scope_p} AND l.title = p.title
                 ORDER BY l.at DESC, l.rowid DESC LIMIT 1)
             FROM pages AS p
             WHERE p.id = ?1"
        );
        self.with(|connection| {
            connection
                .query_row(&sql, params![id], |row| {
                    Ok(PageVersionInfo {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        version: row.get::<_, i64>(2)? as u64,
                        versions: row.get::<_, i64>(3)? as u64,
                        latest_id: row.get(4)?,
                    })
                })
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
    }

    pub(crate) fn share_of(&self, id: &str) -> Result<Option<Link>, String> {
        self.with(|connection| share_of_with(connection, id))
    }

    pub(crate) fn share_status(&self, id: &str) -> Result<Option<(Link, Option<String>)>, String> {
        let sql = format!(
            "SELECT s.id, s.key, s.theme, s.told, s.problem, s.access_level, s.org_id, s.project_id,
                    s.server_id, s.app_origin FROM page_shares AS s
             JOIN pages AS p ON (s.scope, s.title) = ({}, p.title)
             WHERE p.id = ?1",
            page_scope_sql("p")
        );
        self.with(|connection| {
            connection
                .query_row(&sql, params![id], |row| {
                    Ok((
                        Link {
                            id: row.get(0)?,
                            key: row.get(1)?,
                            theme: row.get(2)?,
                            told: row.get(3)?,
                            access_level: row.get(5)?,
                            org_id: row.get(6)?,
                            project_id: row.get(7)?,
                            server_id: row.get(8)?,
                            app_origin: row.get(9)?,
                        },
                        row.get(4)?,
                    ))
                })
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    pub(crate) fn share_by_id(&self, share_id: &str) -> Result<Option<Link>, String> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT id, key, theme, told, access_level, org_id, project_id, server_id, app_origin FROM page_shares WHERE id = ?1 LIMIT 1",
                    [share_id],
                    |row| {
                        Ok(Link {
                            id: row.get(0)?,
                            key: row.get(1)?,
                            theme: row.get(2)?,
                            told: row.get(3)?,
                            access_level: row.get(4)?,
                            org_id: row.get(5)?,
                            project_id: row.get(6)?,
                            server_id: row.get(7)?,
                            app_origin: row.get(8)?,
                        })
                    },
                )
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    /// Batch-reads recorded `(server_id, app_origin)` for a set of share link IDs in chunked queries.
    pub(crate) fn share_servers_by_ids(
        &self,
        share_ids: &[String],
    ) -> Result<ShareServerMap, String> {
        const CHUNK_SIZE: usize = 500;
        if share_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut unique: Vec<&str> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for id in share_ids {
            let trimmed = id.trim();
            if !trimmed.is_empty() && seen.insert(trimmed) {
                unique.push(trimmed);
            }
        }
        if unique.is_empty() {
            return Ok(HashMap::new());
        }
        self.with(|connection| {
            let mut map = HashMap::new();
            for chunk in unique.chunks(CHUNK_SIZE) {
                let places = vec!["?"; chunk.len()].join(", ");
                let sql = format!(
                    "SELECT id, server_id, app_origin FROM page_shares WHERE id IN ({places})"
                );
                let mut stmt = connection
                    .prepare(&sql)
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map(params_from_iter(chunk.iter().copied()), |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                for row in rows {
                    let (id, server_id, app_origin) = row.map_err(|error| error.to_string())?;
                    map.insert(id, (server_id, app_origin));
                }
            }
            Ok(map)
        })
    }

    pub(crate) fn share_by_group(&self, agent: &str, title: &str) -> Result<Option<Link>, String> {
        let sql = format!(
            "SELECT s.id, s.key, s.theme, s.told, s.access_level, s.org_id, s.project_id, s.server_id, s.app_origin
             FROM page_shares AS s
             JOIN pages AS p ON (s.scope, s.title) = ({}, p.title)
             WHERE p.agent = ?1 AND p.title = ?2
             ORDER BY p.at DESC, p.rowid DESC
             LIMIT 1",
            page_scope_sql("p")
        );
        self.with(|connection| {
            let via_page = connection
                .query_row(&sql, params![agent, title], |row| {
                    Ok(Link {
                        id: row.get(0)?,
                        key: row.get(1)?,
                        theme: row.get(2)?,
                        told: row.get(3)?,
                        access_level: row.get(4)?,
                        org_id: row.get(5)?,
                        project_id: row.get(6)?,
                        server_id: row.get(7)?,
                        app_origin: row.get(8)?,
                    })
                })
                .optional()
                .map_err(|error| error.to_string())?;
            if via_page.is_some() {
                return Ok(via_page);
            }
            let agent_scope = format!("agent:{agent}");
            connection
                .query_row(
                    "SELECT id, key, theme, told, access_level, org_id, project_id, server_id, app_origin FROM page_shares WHERE scope = ?1 AND title = ?2",
                    params![agent_scope, title],
                    |row| {
                        Ok(Link {
                            id: row.get(0)?,
                            key: row.get(1)?,
                            theme: row.get(2)?,
                            told: row.get(3)?,
                            access_level: row.get(4)?,
                            org_id: row.get(5)?,
                            project_id: row.get(6)?,
                            server_id: row.get(7)?,
                            app_origin: row.get(8)?,
                        })
                    },
                )
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    pub(crate) fn group_of(&self, id: &str) -> Option<(String, String)> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT agent, title FROM pages WHERE id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
    }

    pub(crate) fn project_and_agent_of(&self, id: &str) -> Option<(String, String)> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT project, agent FROM pages WHERE id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
    }

    #[allow(dead_code)]
    pub(crate) fn share_for_scope_title(
        &self,
        project: &str,
        agent: &str,
        title: &str,
    ) -> Result<Option<Link>, String> {
        let scope = group_scope("", project, agent, false);
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT id, key, theme, told, access_level, org_id, project_id, server_id, app_origin FROM page_shares WHERE scope = ?1 AND title = ?2 LIMIT 1",
                    params![scope, title],
                    |row| {
                        Ok(Link {
                            id: row.get(0)?,
                            key: row.get(1)?,
                            theme: row.get(2)?,
                            told: row.get(3)?,
                            access_level: row.get(4)?,
                            org_id: row.get(5)?,
                            project_id: row.get(6)?,
                            server_id: row.get(7)?,
                            app_origin: row.get(8)?,
                        })
                    },
                )
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    pub(crate) fn group_of_share(&self, share_id: &str) -> Option<(String, String)> {
        let sql = format!(
            "SELECT p.agent, s.title
             FROM page_shares AS s
             LEFT JOIN pages AS p ON ({}, p.title) = (s.scope, s.title)
             WHERE s.id = ?1
             ORDER BY p.at DESC, p.rowid DESC
             LIMIT 1",
            page_scope_sql("p")
        );
        self.with(|connection| {
            connection
                .query_row(&sql, [share_id], |row| {
                    let agent: Option<String> = row.get(0)?;
                    let title: String = row.get(1)?;
                    Ok((agent.unwrap_or_default(), title))
                })
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
    }

    pub(crate) fn shown_by_share(&self, share_id: &str) -> Option<(String, String)> {
        let sql = format!(
            "SELECT p.agent, p.project
             FROM page_shares AS s
             LEFT JOIN pages AS p ON ({}, p.title) = (s.scope, s.title)
             WHERE s.id = ?1
             ORDER BY p.at DESC, p.rowid DESC
             LIMIT 1",
            page_scope_sql("p")
        );
        self.with(|connection| {
            connection
                .query_row(&sql, [share_id], |row| {
                    let agent: Option<String> = row.get(0)?;
                    let project: Option<String> = row.get(1)?;
                    Ok((agent.unwrap_or_default(), project.unwrap_or_default()))
                })
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
    }

    pub(crate) fn shared_latest_pages(&self) -> Result<Vec<(String, Link)>, String> {
        let sql = format!(
            "SELECT (SELECT p.id FROM pages AS p
                     WHERE {} = s.scope AND p.title = s.title
                     ORDER BY p.at DESC, p.rowid DESC LIMIT 1) AS latest_id,
                    s.id, s.key, s.theme, s.told, s.access_level, s.org_id, s.project_id, s.server_id, s.app_origin
             FROM page_shares AS s",
            page_scope_sql("p")
        );
        self.with(|connection| {
            let mut stmt = connection
                .prepare(&sql)
                .map_err(|error| error.to_string())?;
            let rows = stmt
                .query_map([], |row| {
                    let latest_id: Option<String> = row.get(0)?;
                    let link = Link {
                        id: row.get(1)?,
                        key: row.get(2)?,
                        theme: row.get(3)?,
                        told: row.get(4)?,
                        access_level: row.get(5)?,
                        org_id: row.get(6)?,
                        project_id: row.get(7)?,
                        server_id: row.get(8)?,
                        app_origin: row.get(9)?,
                    };
                    Ok(latest_id.map(|id| (id, link)))
                })
                .map_err(|error| error.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                if let Some(item) = row.map_err(|error| error.to_string())? {
                    out.push(item);
                }
            }
            Ok(out)
        })
    }

    pub(crate) fn adopt_deliverable_share(
        &self,
        page_id: &str,
        link: &Link,
        behind: i64,
    ) -> Result<bool, String> {
        let lookup_sql = format!(
            "SELECT {}, title FROM pages WHERE id = ?1",
            page_scope_sql("")
        );
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let Some((scope, title)): Option<(String, String)> = tx
                .query_row(&lookup_sql, [page_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()
                .map_err(|error| error.to_string())?
            else {
                return Ok(false);
            };
            let existing: Option<String> = tx
                .query_row(
                    "SELECT id FROM page_shares WHERE scope = ?1 AND title = ?2",
                    params![scope, title],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            if existing.is_some() {
                return Ok(false);
            }
            tx.execute(
                "DELETE FROM page_shares WHERE id = ?1 AND NOT (scope = ?2 AND title = ?3)",
                params![link.id, scope, title],
            )
            .map_err(|error| error.to_string())?;
            let anyone = link.access_level.as_deref().unwrap_or("public") == "public";
            tx.execute(
                "INSERT INTO page_shares (scope, title, id, key, anyone, expires, theme, behind, problem, told, access_level, org_id, project_id, server_id, app_origin)
                 VALUES (?1, ?2, ?3, ?4, ?8, 0, ?5, ?6, NULL, ?7, ?9, ?10, ?11, ?12, ?13)",
                params![
                    scope,
                    title,
                    link.id,
                    link.key,
                    link.theme,
                    behind,
                    link.told,
                    anyone,
                    link.access_level,
                    link.org_id,
                    link.project_id,
                    link.server_id,
                    link.app_origin,
                ],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "DELETE FROM deliverable_shares WHERE share_id = ?1",
                [&link.id],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(true)
        })
    }

    pub(crate) fn record_synced_share(
        &self,
        page_id: &str,
        agent: &str,
        title: &str,
        link: &Link,
    ) -> Result<bool, String> {
        let by_id_sql = format!(
            "SELECT {}, title FROM pages WHERE id = ?1",
            page_scope_sql("")
        );
        let by_agent_sql = format!(
            "SELECT {}, title FROM pages WHERE agent = ?1 AND title = ?2
             ORDER BY at DESC, rowid DESC LIMIT 1",
            page_scope_sql("")
        );
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let target: Option<(String, String)> = tx
                .query_row(&by_id_sql, [page_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()
                .map_err(|error| error.to_string())?
                .or_else(|| {
                    if title.is_empty() {
                        return None;
                    }
                    tx.query_row(&by_agent_sql, params![agent, title], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()
                    .ok()
                    .flatten()
                });
            let Some((group_scope, group_title)) = target else {
                return Ok(false);
            };
            tx.execute(
                "DELETE FROM page_shares WHERE id = ?1 AND NOT (scope = ?2 AND title = ?3)",
                params![link.id, group_scope, group_title],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "DELETE FROM deliverable_shares WHERE share_id = ?1",
                [&link.id],
            )
            .map_err(|error| error.to_string())?;
            let anyone = link.access_level.as_deref().unwrap_or("public") == "public";
            let app_origin = validated_app_origin(link.app_origin.as_deref());
            tx.execute(
                "INSERT INTO page_shares (scope, title, id, key, anyone, expires, theme, behind, problem, told, access_level, org_id, project_id, server_id, app_origin)
                 VALUES (?1, ?2, ?3, ?4, ?7, 0, ?5, 0, NULL, ?6, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(scope, title) DO UPDATE SET
                     id = excluded.id,
                     key = excluded.key,
                     anyone = excluded.anyone,
                     expires = excluded.expires,
                     theme = excluded.theme,
                     told = excluded.told,
                     access_level = excluded.access_level,
                     org_id = excluded.org_id,
                     project_id = excluded.project_id,
                     server_id = CASE WHEN page_shares.id = excluded.id
                         THEN COALESCE(excluded.server_id, page_shares.server_id)
                         ELSE excluded.server_id END,
                     app_origin = CASE WHEN page_shares.id = excluded.id
                         THEN COALESCE(excluded.app_origin, page_shares.app_origin)
                         ELSE excluded.app_origin END,
                     behind = 0,
                     problem = NULL",
                params![
                    group_scope,
                    group_title,
                    link.id,
                    link.key,
                    link.theme,
                    link.told,
                    anyone,
                    link.access_level,
                    link.org_id,
                    link.project_id,
                    link.server_id,
                    app_origin,
                ],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(true)
        })
    }

    pub(crate) fn drop_synced_share(
        &self,
        page_id: &str,
        agent: &str,
        title: &str,
    ) -> Result<Option<String>, String> {
        let by_id_sql = format!(
            "SELECT {}, title FROM pages WHERE id = ?1",
            page_scope_sql("")
        );
        let by_agent_sql = format!(
            "SELECT {}, title FROM pages WHERE agent = ?1 AND title = ?2
             ORDER BY at DESC, rowid DESC LIMIT 1",
            page_scope_sql("")
        );
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let target: Option<(String, String)> = tx
                .query_row(&by_id_sql, [page_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()
                .map_err(|error| error.to_string())?
                .or_else(|| {
                    if title.is_empty() {
                        return None;
                    }
                    tx.query_row(&by_agent_sql, params![agent, title], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()
                    .ok()
                    .flatten()
                    .or_else(|| Some((format!("agent:{agent}"), title.to_owned())))
                });
            let Some((group_scope, group_title)) = target else {
                return Ok(None);
            };
            let removed: Option<String> = tx
                .query_row(
                    "SELECT id FROM page_shares WHERE scope = ?1 AND title = ?2",
                    params![group_scope, group_title],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            if removed.is_some() {
                tx.execute(
                    "DELETE FROM page_shares WHERE scope = ?1 AND title = ?2",
                    params![group_scope, group_title],
                )
                .map_err(|error| error.to_string())?;
            }
            tx.commit().map_err(|error| error.to_string())?;
            Ok(removed)
        })
    }

    /// The latest version of page `id`, with its live share's `behind` counter if shared.
    pub(crate) fn latest_for_page(
        &self,
        id: &str,
    ) -> Result<Option<(String, String, Option<i64>)>, String> {
        let scope_target = page_scope_sql("target");
        let scope_latest = page_scope_sql("latest");
        let sql = format!(
            "SELECT latest.id, latest.title, s.behind
             FROM pages AS target
             JOIN pages AS latest
                 ON {scope_latest} = {scope_target} AND latest.title = target.title
             LEFT JOIN page_shares AS s
                 ON s.scope = {scope_target} AND s.title = target.title
             WHERE target.id = ?1
             ORDER BY latest.at DESC, latest.rowid DESC
             LIMIT 1"
        );
        self.with(|connection| {
            connection
                .query_row(&sql, params![id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    /// Page `id` is shared through `link` now, which keeps it. Answers whether a newer version
    /// arrived while this upload was in flight and still needs to upload.
    pub(crate) fn shared(
        &self,
        id: &str,
        link: &Link,
        expected_behind: Option<i64>,
    ) -> Result<bool, String> {
        let update_sql = format!(
            "UPDATE pages SET seen = ?2,
                settled = CASE WHEN settled IS NULL THEN NULL ELSE ?2 END
             WHERE ({}, title) = (SELECT {}, p.title FROM pages AS p WHERE p.id = ?1)",
            page_scope_sql(""),
            page_scope_sql("p")
        );
        let upsert_sql = format!(
            "INSERT INTO page_shares (scope, title, id, key, anyone, expires, theme, behind, problem, told, access_level, org_id, project_id, server_id, app_origin)
             SELECT {}, p.title, ?2, ?3, ?4, ?5, ?6, 0, NULL, ?8, ?9, ?10, ?11, ?12, ?13 FROM pages AS p WHERE p.id = ?1
             ON CONFLICT(scope, title) DO UPDATE SET
                 id = excluded.id,
                 key = excluded.key,
                 anyone = excluded.anyone,
                 expires = excluded.expires,
                 theme = excluded.theme,
                 told = excluded.told,
                 access_level = excluded.access_level,
                 org_id = excluded.org_id,
                 project_id = excluded.project_id,
                 server_id = excluded.server_id,
                 app_origin = excluded.app_origin,
                 behind = CASE
                     WHEN page_shares.id = excluded.id AND page_shares.behind = ?7 THEN 0
                     WHEN page_shares.id != excluded.id THEN 0
                     ELSE page_shares.behind
                 END,
                 problem = NULL",
            page_scope_sql("p")
        );
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let changed = tx
                .execute(&update_sql, params![id, epoch_ms() as i64])
                .map_err(|error| error.to_string())?;
            if changed == 0 {
                return Err("that artifact could not be found".into());
            }
            let clear_other_sql = format!(
                "DELETE FROM page_shares
                 WHERE id = ?2
                   AND NOT ((scope, title) = (SELECT {}, p.title FROM pages AS p WHERE p.id = ?1))",
                page_scope_sql("p")
            );
            tx.execute(&clear_other_sql, params![id, link.id])
                .map_err(|error| error.to_string())?;
            tx.execute(
                "DELETE FROM deliverable_shares WHERE share_id = ?1",
                [&link.id],
            )
            .map_err(|error| error.to_string())?;
            let anyone = link.access_level.as_deref().unwrap_or("public") == "public";
            tx.execute(
                &upsert_sql,
                params![
                    id,
                    link.id,
                    link.key,
                    anyone,
                    0_i64,
                    link.theme,
                    expected_behind.unwrap_or(0),
                    link.told,
                    link.access_level,
                    link.org_id,
                    link.project_id,
                    link.server_id,
                    link.app_origin,
                ],
            )
            .map_err(|error| error.to_string())?;
            let behind: i64 = tx
                .query_row(
                    "SELECT behind FROM page_shares WHERE id = ?1",
                    [&link.id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .unwrap_or(0);
            tx.commit().map_err(|error| error.to_string())?;
            Ok(behind > 0)
        })
    }

    /// Lists the link ids of live shares waiting to upload.
    pub(crate) fn pending_shares(&self) -> Result<Vec<String>, String> {
        self.with(|connection| {
            let mut statement = connection
                .prepare_cached("SELECT id FROM page_shares WHERE behind > 0 AND problem IS NULL")
                .map_err(|error| error.to_string())?;
            let ids = statement
                .query_map([], |row| row.get(0))
                .map_err(|error| error.to_string())?
                .collect::<rusqlite::Result<Vec<String>>>()
                .map_err(|error| error.to_string())?;
            Ok(ids)
        })
    }

    /// The share `link_id` if it is still behind and not refused, with its newest page version.
    pub(crate) fn pending_for(&self, link_id: &str) -> Result<Option<PendingShare>, String> {
        let sql = format!(
            "SELECT s.id, s.key, s.theme, s.behind, s.title, p.id, p.title, s.told,
                    s.access_level, s.org_id, s.project_id, s.server_id, s.app_origin
             FROM page_shares AS s
             LEFT JOIN pages AS p
                 ON {} = s.scope AND p.title = s.title
             WHERE s.id = ?1 AND s.behind > 0 AND s.problem IS NULL
             ORDER BY p.at DESC, p.rowid DESC
             LIMIT 1",
            page_scope_sql("p")
        );
        self.with(|connection| {
            connection
                .query_row(&sql, [link_id], |row| {
                    let page_title: Option<String> = row.get(6)?;
                    Ok(PendingShare {
                        link: Link {
                            id: row.get(0)?,
                            key: row.get(1)?,
                            theme: row.get(2)?,
                            told: row.get(7)?,
                            access_level: row.get(8)?,
                            org_id: row.get(9)?,
                            project_id: row.get(10)?,
                            server_id: row.get(11)?,
                            app_origin: row.get(12)?,
                        },
                        behind: row.get(3)?,
                        title: page_title.unwrap_or(row.get(4)?),
                        page_id: row.get(5)?,
                    })
                })
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    /// Marks `link_id` caught up when no newer version arrived since `seen_behind`, backfilling
    /// `server_id` / `app_origin` on legacy rows when still unset.
    /// Answers whether a newer version is still waiting.
    pub(crate) fn mark_synced(
        &self,
        link_id: &str,
        seen_behind: i64,
        server_id: Option<&str>,
        app_origin: Option<&str>,
    ) -> Result<bool, String> {
        self.with(|connection| {
            connection
                .execute(
                    "UPDATE page_shares
                     SET behind = 0,
                         problem = NULL,
                         server_id = COALESCE(server_id, ?3),
                         app_origin = COALESCE(app_origin, ?4)
                     WHERE id = ?1 AND behind = ?2",
                    params![link_id, seen_behind, server_id, app_origin],
                )
                .map_err(|error| error.to_string())?;
            let behind: i64 = connection
                .query_row(
                    "SELECT behind FROM page_shares WHERE id = ?1",
                    [link_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .unwrap_or(0);
            Ok(behind > 0)
        })
    }

    /// Records why `link_id` stopped retrying, if no newer version arrived since `seen_behind`.
    pub(crate) fn set_problem(
        &self,
        link_id: &str,
        seen_behind: i64,
        problem: &str,
    ) -> Result<bool, String> {
        self.with(|connection| {
            let changed = connection
                .execute(
                    "UPDATE page_shares SET problem = ?3 WHERE id = ?1 AND behind = ?2",
                    params![link_id, seen_behind, problem],
                )
                .map_err(|error| error.to_string())?;
            Ok(changed > 0)
        })
    }

    /// Clears `problem` on shares still behind so they retry again, such as after signing back in.
    pub(crate) fn clear_problem(&self, problem: &str) -> Result<usize, String> {
        self.with(|connection| {
            connection
                .execute(
                    "UPDATE page_shares SET problem = NULL WHERE problem = ?1 AND behind > 0",
                    [problem],
                )
                .map_err(|error| error.to_string())
        })
    }

    /// Drops a share by its link id, such as once it expired or ended on the server.
    pub(crate) fn drop_share(&self, link_id: &str) -> Result<bool, String> {
        self.with(|connection| {
            let dropped = connection
                .execute("DELETE FROM page_shares WHERE id = ?1", [link_id])
                .map_err(|error| error.to_string())?;
            Ok(dropped > 0)
        })
    }

    /// Page `id` is no longer shared. The link it was shared through, if it was.
    pub(crate) fn unshared(&self, id: &str) -> Result<Option<String>, String> {
        let delete_sql = format!(
            "DELETE FROM page_shares
             WHERE (scope, title) = (SELECT {}, p.title FROM pages AS p WHERE p.id = ?1)",
            page_scope_sql("p")
        );
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let link = share_of_with(&tx, id)?;
            tx.execute(&delete_sql, [id])
                .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(link.map(|link| link.id))
        })
    }

    pub(crate) fn deliverable_share_by_key(
        &self,
        target_key: &str,
    ) -> Result<Option<StoredDeliverableShare>, String> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT target_key, share_id, key, title, kind, item_count, items_json,
                            told, created_at, updated_at, problem,
                            access_level, org_id, project_id, server_id, app_origin
                     FROM deliverable_shares
                     WHERE target_key = ?1",
                    [target_key],
                    deliverable_share_row,
                )
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    pub(crate) fn deliverable_share_by_id(
        &self,
        share_id: &str,
    ) -> Result<Option<StoredDeliverableShare>, String> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT target_key, share_id, key, title, kind, item_count, items_json,
                            told, created_at, updated_at, problem,
                            access_level, org_id, project_id, server_id, app_origin
                     FROM deliverable_shares
                     WHERE share_id = ?1",
                    [share_id],
                    deliverable_share_row,
                )
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    pub(crate) fn upsert_deliverable_share(
        &self,
        record: &StoredDeliverableShare,
    ) -> Result<(), String> {
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            tx.execute(
                "DELETE FROM deliverable_shares WHERE share_id = ?1 AND target_key != ?2",
                params![record.share_id, record.target_key],
            )
            .map_err(|error| error.to_string())?;
            tx.execute("DELETE FROM page_shares WHERE id = ?1", [&record.share_id])
                .map_err(|error| error.to_string())?;
            tx.execute(
                "INSERT INTO deliverable_shares
                    (target_key, share_id, key, title, kind, item_count, items_json,
                     told, created_at, updated_at, problem,
                     access_level, org_id, project_id, server_id, app_origin)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT(target_key) DO UPDATE SET
                    share_id = excluded.share_id,
                    key = excluded.key,
                    title = excluded.title,
                    kind = excluded.kind,
                    item_count = excluded.item_count,
                    items_json = excluded.items_json,
                    told = excluded.told,
                    updated_at = excluded.updated_at,
                    problem = excluded.problem,
                    access_level = excluded.access_level,
                    org_id = excluded.org_id,
                    project_id = excluded.project_id,
                    server_id = excluded.server_id,
                    app_origin = excluded.app_origin",
                params![
                    record.target_key,
                    record.share_id,
                    record.key,
                    record.title,
                    record.kind,
                    record.item_count as i64,
                    record.items_json,
                    record.told,
                    record.created_at as i64,
                    record.updated_at as i64,
                    record.problem,
                    record.access_level,
                    record.org_id,
                    record.project_id,
                    record.server_id,
                    record.app_origin,
                ],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())
        })
    }

    pub(crate) fn delete_deliverable_share_by_id(&self, share_id: &str) -> Result<bool, String> {
        self.with(|connection| {
            let deleted = connection
                .execute(
                    "DELETE FROM deliverable_shares WHERE share_id = ?1",
                    [share_id],
                )
                .map_err(|error| error.to_string())?;
            Ok(deleted > 0)
        })
    }

    pub(crate) fn list_deliverable_shares(&self) -> Result<Vec<StoredDeliverableShare>, String> {
        self.with(|connection| {
            let mut stmt = connection
                .prepare(
                    "SELECT target_key, share_id, key, title, kind, item_count, items_json,
                            told, created_at, updated_at, problem,
                            access_level, org_id, project_id, server_id, app_origin
                     FROM deliverable_shares
                     ORDER BY updated_at DESC",
                )
                .map_err(|error| error.to_string())?;
            let rows = stmt
                .query_map([], deliverable_share_row)
                .map_err(|error| error.to_string())?;
            rows.collect::<rusqlite::Result<_>>()
                .map_err(|error| error.to_string())
        })
    }

    /// Indexes the pages kept before there was an index, by their title and when they were written.
    fn backfill(&self, pages: &Path) -> Result<(), String> {
        self.with(|connection| {
            let filled: i64 = connection
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .map_err(|error| error.to_string())?;
            if filled >= BACKFILLED_VERSION {
                return Ok(());
            }
            let now = epoch_ms() as i64;
            let entries: Vec<(String, String, i64)> = std::fs::read_dir(pages)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let path = entry.path();
                    let name = path.file_name()?.to_str()?;
                    let id = name
                        .strip_suffix(".html.zst")
                        .or_else(|| name.strip_suffix(".html"))
                        .filter(|id| crate::pages::is_page_id(id))?
                        .to_owned();
                    let title = crate::pages::title(pages, &id)?;
                    let at = (entry.metadata().ok())
                        .and_then(|metadata| metadata.modified().ok())
                        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |since| since.as_millis() as i64);
                    Some((id, title, at))
                })
                .collect();
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            {
                let mut insert = tx
                    .prepare(
                        "INSERT OR IGNORE INTO pages (id, title, at, seen, version_group, version, asset_kind)
                         VALUES (?1, ?2, ?3, ?4, 'agent:::' || ?2, 1, 'artifact')",
                    )
                    .map_err(|error| error.to_string())?;
                for (id, title, at) in entries {
                    let _ = insert.execute(params![id, title, at, now]);
                }
            }
            tx.execute_batch(&format!(
                "PRAGMA user_version = {PAGE_SHARE_SERVER_VERSION};"
            ))
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())
        })
    }

    fn settle_and_sweep(
        &self,
        open_calls: &HashSet<String>,
        pages: &Path,
    ) -> Result<(bool, bool), String> {
        self.with(|connection| {
            let _ = settle(connection, open_calls).map_err(|error| error.to_string())?;
            let (swept, removed_files) = sweep(connection, pages)?;
            let _ = connection.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            Ok((swept > 0, removed_files))
        })
    }
}

fn open(path: &Path) -> Result<Connection, String> {
    let failed = |error: rusqlite::Error| format!("the pages index could not be read: {error}");
    let _ = sikemux_process::files::private_database(path);
    let mut connection = Connection::open(path).map_err(failed)?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(failed)?;
    connection
        .execute_batch(&format!(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA journal_size_limit = {WAL_SIZE_LIMIT};"
        ))
        .map_err(failed)?;
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(failed)?;
    if version < SCHEMA_VERSION {
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS pages (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    project TEXT NOT NULL DEFAULT '',
                    agent TEXT NOT NULL DEFAULT '',
                    name TEXT NOT NULL DEFAULT '',
                    at INTEGER NOT NULL,
                    ask INTEGER,
                    call TEXT,
                    kept INTEGER NOT NULL DEFAULT 0,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    settled INTEGER,
                    seen INTEGER NOT NULL DEFAULT 0,
                    from_teammate TEXT
                );
                CREATE INDEX IF NOT EXISTS pages_version ON pages(agent, title, at);
                CREATE INDEX IF NOT EXISTS pages_project_title ON pages(project, title, at);
                CREATE TABLE IF NOT EXISTS page_shares (
                    scope TEXT NOT NULL,
                    title TEXT NOT NULL,
                    id TEXT NOT NULL,
                    key TEXT NOT NULL,
                    anyone INTEGER NOT NULL,
                    expires INTEGER NOT NULL,
                    theme TEXT NOT NULL,
                    behind INTEGER NOT NULL DEFAULT 0,
                    problem TEXT,
                    told INTEGER NOT NULL DEFAULT 0,
                    access_level TEXT,
                    org_id TEXT,
                    project_id TEXT,
                    server_id TEXT,
                    app_origin TEXT,
                    PRIMARY KEY (scope, title)
                );
                CREATE INDEX IF NOT EXISTS page_shares_by_id ON page_shares(id);",
            )
            .map_err(failed)?;
        add_lifetimes(&mut connection).map_err(failed)?;
        add_share_sync(&mut connection).map_err(failed)?;
        add_told(&mut connection).map_err(failed)?;
        add_pinned(&mut connection).map_err(failed)?;
        add_from_teammate(&mut connection).map_err(failed)?;
        add_deliverable_shares(&mut connection).map_err(failed)?;
        migrate_project_groups(&mut connection).map_err(failed)?;
        assets::migrate_asset_ref_anchors(&mut connection).map_err(failed)?;
        add_derived_from(&mut connection).map_err(failed)?;
        add_page_share_access(&mut connection).map_err(failed)?;
        add_page_share_server(&mut connection).map_err(failed)?;
        let next = if version == 1 {
            PAGE_SHARE_SERVER_VERSION
        } else {
            SCHEMA_VERSION
        };
        connection
            .execute_batch(&format!("PRAGMA user_version = {next};"))
            .map_err(failed)?;
    } else if version < PAGE_SHARE_SERVER_VERSION {
        if version < PINNED_VERSION {
            add_pinned(&mut connection).map_err(failed)?;
        }
        if version < FROM_TEAMMATE_VERSION {
            add_from_teammate(&mut connection).map_err(failed)?;
        }
        if version < DELIVERABLE_SHARES_VERSION {
            add_deliverable_shares(&mut connection).map_err(failed)?;
        }
        if version < PROJECT_GROUPS_VERSION {
            migrate_project_groups(&mut connection).map_err(failed)?;
        }
        if version < ASSET_REF_ANCHORS_VERSION {
            assets::migrate_asset_ref_anchors(&mut connection).map_err(failed)?;
        }
        if version < DERIVED_FROM_VERSION {
            add_derived_from(&mut connection).map_err(failed)?;
        }
        if version < PAGE_SHARE_ACCESS_VERSION {
            add_page_share_access(&mut connection).map_err(failed)?;
        }
        add_page_share_server(&mut connection).map_err(failed)?;
        if version >= BACKFILLED_VERSION {
            connection
                .execute_batch(&format!(
                    "PRAGMA user_version = {PAGE_SHARE_SERVER_VERSION};"
                ))
                .map_err(failed)?;
        }
    }
    Ok(connection)
}

fn add_page_share_server(connection: &mut Connection) -> rusqlite::Result<()> {
    add_page_share_access(connection)?;
    let has_column = |connection: &Connection, table: &str| {
        connection.query_row(
            &format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = 'server_id'"),
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    let need_page_shares = has_column(connection, "page_shares")? == 0;
    let need_deliverable_shares = has_column(connection, "deliverable_shares")? == 0;
    if !need_page_shares && !need_deliverable_shares {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has_column(&adding, "page_shares")? == 0 {
        adding.execute_batch(
            "ALTER TABLE page_shares ADD COLUMN server_id TEXT;
             ALTER TABLE page_shares ADD COLUMN app_origin TEXT;",
        )?;
    }
    if has_column(&adding, "deliverable_shares")? == 0 {
        adding.execute_batch(
            "ALTER TABLE deliverable_shares ADD COLUMN server_id TEXT;
             ALTER TABLE deliverable_shares ADD COLUMN app_origin TEXT;",
        )?;
    }
    adding.commit()
}

fn add_page_share_access(connection: &mut Connection) -> rusqlite::Result<()> {
    add_deliverable_shares(connection)?;
    let has_column = |connection: &Connection, table: &str| {
        connection.query_row(
            &format!(
                "SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = 'access_level'"
            ),
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    let need_page_shares = has_column(connection, "page_shares")? == 0;
    let need_deliverable_shares = has_column(connection, "deliverable_shares")? == 0;
    if !need_page_shares && !need_deliverable_shares {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has_column(&adding, "page_shares")? == 0 {
        adding.execute_batch(
            "ALTER TABLE page_shares ADD COLUMN access_level TEXT;
             ALTER TABLE page_shares ADD COLUMN org_id TEXT;
             ALTER TABLE page_shares ADD COLUMN project_id TEXT;",
        )?;
    }
    if has_column(&adding, "deliverable_shares")? == 0 {
        adding.execute_batch(
            "ALTER TABLE deliverable_shares ADD COLUMN access_level TEXT;
             ALTER TABLE deliverable_shares ADD COLUMN org_id TEXT;
             ALTER TABLE deliverable_shares ADD COLUMN project_id TEXT;",
        )?;
    }
    adding.commit()
}

fn add_derived_from(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('pages') WHERE name = 'derived_from_json'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding.execute_batch("ALTER TABLE pages ADD COLUMN derived_from_json TEXT;")?;
    }
    adding.commit()
}

/// Migrates `page_shares` from `(agent, title)` to canonical `(scope, title)` project-scoped
/// groups (keeping the newest share when duplicate titles existed across workers) and unifies
/// `pinned` across newly merged groups.
fn migrate_project_groups(connection: &mut Connection) -> rusqlite::Result<()> {
    let has_scope = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('page_shares') WHERE name = 'scope'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has_scope(&tx)? == 0 {
        let scope_p = page_scope_sql("p");
        tx.execute_batch(
            "CREATE TABLE page_shares_v7 (
                scope TEXT NOT NULL,
                title TEXT NOT NULL,
                id TEXT NOT NULL,
                key TEXT NOT NULL,
                anyone INTEGER NOT NULL,
                expires INTEGER NOT NULL,
                theme TEXT NOT NULL,
                behind INTEGER NOT NULL DEFAULT 0,
                problem TEXT,
                told INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (scope, title)
            );",
        )?;
        let copy_sql = format!(
            "INSERT OR IGNORE INTO page_shares_v7
                (scope, title, id, key, anyone, expires, theme, behind, problem, told)
             SELECT
                COALESCE(
                    (SELECT {scope_p} FROM pages AS p
                     WHERE p.agent = s.agent AND p.title = s.title
                     ORDER BY p.at DESC, p.rowid DESC LIMIT 1),
                    'agent:' || s.agent
                ) AS resolved_scope,
                s.title, s.id, s.key, s.anyone, s.expires, s.theme, s.behind, s.problem, s.told
             FROM page_shares AS s
             ORDER BY COALESCE(
                (SELECT MAX(p.at) FROM pages AS p WHERE p.agent = s.agent AND p.title = s.title),
                0
             ) DESC, s.rowid DESC"
        );
        tx.execute(&copy_sql, [])?;
        tx.execute_batch(
            "DROP TABLE page_shares;
             ALTER TABLE page_shares_v7 RENAME TO page_shares;
             CREATE INDEX IF NOT EXISTS page_shares_by_id ON page_shares(id);",
        )?;
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS pages_project_title ON pages(project, title, at);
         UPDATE pages
         SET pinned = 1
         WHERE from_teammate IS NULL
           AND project != ''
           AND pinned = 0
           AND EXISTS (
               SELECT 1 FROM pages AS other
               WHERE other.from_teammate IS NULL
                 AND other.project = pages.project
                 AND other.title = pages.title
                 AND other.pinned = 1
           );",
    )?;
    tx.commit()
}

fn add_deliverable_shares(connection: &mut Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS deliverable_shares (
            target_key TEXT PRIMARY KEY,
            share_id TEXT NOT NULL UNIQUE,
            key TEXT NOT NULL,
            title TEXT NOT NULL,
            kind TEXT NOT NULL,
            item_count INTEGER NOT NULL,
            items_json TEXT NOT NULL,
            told INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            problem TEXT
        );
        CREATE INDEX IF NOT EXISTS deliverable_shares_by_id ON deliverable_shares(share_id);",
    )
}

fn deliverable_share_row(row: &rusqlite::Row) -> rusqlite::Result<StoredDeliverableShare> {
    Ok(StoredDeliverableShare {
        target_key: row.get(0)?,
        share_id: row.get(1)?,
        key: row.get(2)?,
        title: row.get(3)?,
        kind: row.get(4)?,
        item_count: row.get::<_, i64>(5)? as u32,
        items_json: row.get(6)?,
        told: row.get(7)?,
        created_at: row.get::<_, i64>(8)? as u64,
        updated_at: row.get::<_, i64>(9)? as u64,
        problem: row.get(10)?,
        access_level: row.get(11)?,
        org_id: row.get(12)?,
        project_id: row.get(13)?,
        server_id: row.get(14)?,
        app_origin: row.get(15)?,
    })
}

fn add_from_teammate(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('pages') WHERE name = 'from_teammate'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding.execute_batch("ALTER TABLE pages ADD COLUMN from_teammate TEXT;")?;
    }
    adding.commit()
}

fn add_pinned(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('pages') WHERE name = 'pinned'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding.execute_batch("ALTER TABLE pages ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;")?;
    }
    adding.commit()
}

fn add_share_sync(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('page_shares') WHERE name = 'behind'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding.execute_batch(
            "ALTER TABLE page_shares ADD COLUMN behind INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE page_shares ADD COLUMN problem TEXT;",
        )?;
    }
    adding.commit()
}

/// Gives an index made before links sent a title what says which may.
fn add_told(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('page_shares') WHERE name = 'told'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding
            .execute_batch("ALTER TABLE page_shares ADD COLUMN told INTEGER NOT NULL DEFAULT 0;")?;
    }
    adding.commit()
}

/// Gives an index made before pages were thrown away what says how long each stays, starting
/// every page's week now.
fn add_lifetimes(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('pages') WHERE name = 'seen'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding.execute_batch(
            "ALTER TABLE pages ADD COLUMN kept INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE pages ADD COLUMN settled INTEGER;
             ALTER TABLE pages ADD COLUMN seen INTEGER NOT NULL DEFAULT 0;",
        )?;
        adding.execute("UPDATE pages SET seen = ?1", [epoch_ms() as i64])?;
    }
    adding.commit()
}

fn share_of_with(connection: &Connection, id: &str) -> Result<Option<Link>, String> {
    let sql = format!(
        "SELECT s.id, s.key, s.theme, s.told, s.access_level, s.org_id, s.project_id, s.server_id, s.app_origin FROM page_shares AS s
         JOIN pages AS p ON (s.scope, s.title) = ({}, p.title)
         WHERE p.id = ?1",
        page_scope_sql("p")
    );
    connection
        .query_row(&sql, params![id], |row| {
            Ok(Link {
                id: row.get(0)?,
                key: row.get(1)?,
                theme: row.get(2)?,
                told: row.get(3)?,
                access_level: row.get(4)?,
                org_id: row.get(5)?,
                project_id: row.get(6)?,
                server_id: row.get(7)?,
                app_origin: row.get(8)?,
            })
        })
        .optional()
        .map_err(|error| error.to_string())
}

fn listed_row(row: &rusqlite::Row) -> rusqlite::Result<ListedPage> {
    let from_teammate = row
        .get::<_, Option<String>>(14)?
        .and_then(|json| sikemux_base::json::from_str::<PageSender>(&json).ok());
    Ok(ListedPage {
        id: row.get(0)?,
        title: row.get(1)?,
        project: row.get(2)?,
        agent: row.get(3)?,
        agent_id: row.get(13)?,
        shown_at: row.get::<_, i64>(4)? as u64,
        version: row.get::<_, i64>(15)? as u64,
        versions: row.get::<_, i64>(5)? as u64,
        latest_id: row.get(16)?,
        pinned: row.get(6)?,
        life: PageLife::Kept,
        shared: match row.get::<_, Option<String>>(10)? {
            Some(link) => {
                let key: String = row.get(11)?;
                let access_level: Option<String> = row.get(19)?;
                let org_id: Option<String> = row.get(20)?;
                let project_id: Option<String> = row.get(21)?;
                let app_origin: Option<String> = row.get(22)?;
                let anyone = access_level.as_deref().unwrap_or("public") == "public";
                let url = match validated_app_origin(app_origin.as_deref()) {
                    Some(origin) => format!("{origin}/p/{link}#{key}"),
                    None => crate::server::share::page::url(&link, &key),
                };
                Some(PageShare {
                    url,
                    anyone,
                    expires_at: 0,
                    problem: row.get(12)?,
                    access_level,
                    org_id,
                    project_id,
                })
            }
            None => None,
        },
        from_teammate,
        kind: row.get::<_, Option<String>>(18)?.unwrap_or_default(),
        is_stale: false,
        derived_from: Vec::new(),
    })
}

/// Marks settled now the pages whose call is no longer among `open_calls`. How many it marked.
fn settle(connection: &mut Connection, open_calls: &HashSet<String>) -> rusqlite::Result<usize> {
    let to_mark: Vec<String> = connection
        .prepare_cached("SELECT id, call FROM pages WHERE call IS NOT NULL AND settled IS NULL")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|(id, call)| (!open_calls.contains(&call)).then_some(id))
        .collect();
    if to_mark.is_empty() {
        return Ok(0);
    }
    let now = epoch_ms() as i64;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut marked = 0;
    {
        let mut update = tx.prepare_cached("UPDATE pages SET settled = ?2 WHERE id = ?1")?;
        for id in &to_mark {
            marked += update.execute(params![id, now])?;
        }
    }
    tx.commit()?;
    Ok(marked)
}

/// Drops index rows whose underlying page file or unlinked source file is already gone on disk.
/// Promoted pages and assets never auto-expire on age and stay until explicitly deleted.
fn sweep(connection: &mut Connection, pages: &Path) -> Result<(usize, bool), String> {
    let rows: Vec<(String, Option<i64>, AssetKind, Option<String>)> = connection
        .prepare_cached("SELECT id, work_id, asset_kind, source_path FROM pages")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| {
                    let kind_raw: String = row.get(2)?;
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get(1)?,
                        AssetKind::from_str_lossy(&kind_raw),
                        row.get(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(|error| error.to_string())?;
    let mut gone = Vec::new();
    let mut removed_stored = false;
    for (id, work_id, asset_kind, source_path) in rows {
        if asset_kind.is_stored_page() {
            if crate::pages::page_file(pages, &id).is_none() {
                removed_stored = true;
                gone.push(id);
            }
        } else if work_id.is_none() {
            if let Some(source_path) = source_path.as_deref() {
                if !Path::new(source_path).exists() {
                    gone.push(id);
                }
            }
        }
    }
    if gone.is_empty() {
        return Ok((0, false));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| error.to_string())?;
    {
        let mut remove_notes = tx
            .prepare_cached(
                "DELETE FROM anchor_notes
                 WHERE thread_id IN (
                     SELECT id FROM anchor_threads WHERE asset_id = ?1 AND work_id IS NULL
                 )",
            )
            .map_err(|error| error.to_string())?;
        let mut remove_threads = tx
            .prepare_cached("DELETE FROM anchor_threads WHERE asset_id = ?1 AND work_id IS NULL")
            .map_err(|error| error.to_string())?;
        let mut remove = tx
            .prepare_cached("DELETE FROM pages WHERE id = ?1")
            .map_err(|error| error.to_string())?;
        for id in &gone {
            let _ = remove_notes.execute([id]);
            let _ = remove_threads.execute([id]);
            let _ = remove.execute([id]);
        }
    }
    tx.commit().map_err(|error| error.to_string())?;
    Ok((gone.len(), removed_stored))
}

/// Indexes the pages kept before the index, then each hour cleans up dangling rows for deleted
/// page files and reclaims unreferenced deduplicated assets.
pub(crate) async fn serve(core: std::sync::Arc<super::Core>, data_dir: PathBuf) {
    let pages = data_dir.join(crate::pages::FOLDER);
    let mut ticker = tokio::time::interval(SWEEP_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut filled = false;
    loop {
        ticker.tick().await;
        let open_calls = core.harness().questions.open_ids();
        let index = core.harness().page_index.clone();
        let pages_dir = pages.clone();
        let swept = super::blocking(move || {
            let pass = || -> Result<(bool, bool), String> {
                if !filled {
                    index.backfill(&pages_dir)?;
                }
                let (changed, removed_files) = index.settle_and_sweep(&open_calls, &pages_dir)?;
                if removed_files {
                    crate::pages::gc_blobs(&pages_dir);
                }
                Ok((changed, removed_files))
            };
            Ok(pass())
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|swept| swept);
        filled = true;
        match swept {
            Ok((true, _)) => core.changed(What::Read(Topic::Pages)),
            Ok((false, _)) => {}
            Err(error) => eprintln!("sikemux core: the pages were not swept: {error}"),
        }
    }
}

#[cfg(test)]
#[path = "page_index_tests.rs"]
mod tests;
