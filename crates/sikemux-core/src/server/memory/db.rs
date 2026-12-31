//! Where what Sikemux keeps is stored: `memory.sqlite3` in the data folder, one row per store and
//! one per rule, note, decision and ledger receipt, with a full-text index over the ones agents
//! may be told. A save writes only the rows that changed since the last one.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, params_from_iter, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_view::memory::CheckOutcome;

use super::index::{build_fts_query, EntryKind, SearchHit};
use super::Held;
use crate::server::kept;

const DATABASE: &str = "memory.sqlite3";
pub(super) const SCHEMA_VERSION: i64 = 6;
const WAL_SIZE_LIMIT: i64 = 8 * 1024 * 1024;
const RECEIPT: &str = "receipt";

/// A row's kind, its entry's number, and how many entries of that kind and number came before it
/// in the store, as one store can hold two entries under one number.
type RowId = (&'static str, u64, i64);

/// One row of a store as last written, fingerprinted by SHA-256 so change detection avoids
/// holding a full second copy of 10,000+ JSON payloads in RAM.
#[derive(PartialEq)]
struct Row {
    pos: i64,
    body_hash: [u8; 32],
}

#[derive(Default)]
struct Written {
    meta_hash: Option<[u8; 32]>,
    rows: HashMap<RowId, Row>,
}

fn fingerprint(text: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher.finalize().into()
}

struct Fresh {
    kind: &'static str,
    id: u64,
    body: String,
    text: String,
    about: String,
    why: String,
    live: bool,
}

pub(crate) struct Db {
    connection: Connection,
    written: HashMap<String, Written>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EntrySignalMeta {
    pub(crate) entry_subtype: Option<String>,
    pub(crate) source_refs: Vec<String>,
    pub(crate) topics: Vec<String>,
    pub(crate) review_after: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct EntrySignalRow {
    pub(crate) store_key: String,
    pub(crate) kind: EntryKind,
    pub(crate) id: u64,
    pub(crate) body: String,
    pub(crate) meta: EntrySignalMeta,
}

impl Db {
    #[cfg(test)]
    pub(crate) fn in_memory_for_test() -> Self {
        Self {
            connection: in_memory(),
            written: HashMap::new(),
        }
    }

    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.connection
    }

    #[allow(dead_code)]
    pub(crate) fn set_entry_signal_meta(
        &self,
        store_key: &str,
        kind: EntryKind,
        id: u64,
        meta: &EntrySignalMeta,
    ) -> Result<(), String> {
        let source_refs_json = if meta.source_refs.is_empty() {
            None
        } else {
            Some(
                serde_json::to_string(&meta.source_refs)
                    .map_err(|error| format!("failed to serialize source_refs: {error}"))?,
            )
        };
        let topics_json = if meta.topics.is_empty() {
            None
        } else {
            Some(
                serde_json::to_string(&meta.topics)
                    .map_err(|error| format!("failed to serialize topics: {error}"))?,
            )
        };
        let review_after_i64 = meta.review_after.map(|ts| ts as i64);
        self.connection
            .execute(
                "UPDATE entries
                 SET entry_subtype = ?4,
                     source_refs_json = ?5,
                     topics_json = ?6,
                     review_after = ?7
                 WHERE key = ?1 AND kind = ?2 AND id = ?3",
                params![
                    store_key,
                    kind.tag(),
                    id as i64,
                    meta.entry_subtype.as_deref(),
                    source_refs_json,
                    topics_json,
                    review_after_i64,
                ],
            )
            .map_err(|error| format!("failed to update entry metadata: {error}"))?;
        Ok(())
    }

    pub(crate) fn entry_signal_meta_map(
        &self,
        store_keys: &[String],
        ids: &[u64],
    ) -> HashMap<(String, u64), EntrySignalMeta> {
        if store_keys.is_empty() || ids.is_empty() {
            return HashMap::new();
        }
        let key_places = vec!["?"; store_keys.len()].join(", ");
        let id_places = vec!["?"; ids.len()].join(", ");
        let sql = format!(
            "SELECT key, id, entry_subtype, source_refs_json, topics_json, review_after
             FROM entries
             WHERE key IN ({key_places})
               AND id IN ({id_places})
               AND (entry_subtype IS NOT NULL
                    OR source_refs_json IS NOT NULL
                    OR topics_json IS NOT NULL
                    OR review_after IS NOT NULL)"
        );
        let mut values: Vec<rusqlite::types::Value> =
            Vec::with_capacity(store_keys.len() + ids.len());
        values.extend(store_keys.iter().map(|k| k.clone().into()));
        values.extend(ids.iter().map(|&id| (id as i64).into()));
        let Ok(mut stmt) = self.connection.prepare(&sql) else {
            return HashMap::new();
        };
        let Ok(rows) = stmt.query_map(params_from_iter(values), |row| {
            let key: String = row.get(0)?;
            let id: i64 = row.get(1)?;
            let entry_subtype: Option<String> = row.get(2)?;
            let source_refs_json: Option<String> = row.get(3)?;
            let topics_json: Option<String> = row.get(4)?;
            let review_after: Option<i64> = row.get(5)?;
            Ok((
                (key, id.max(0) as u64),
                EntrySignalMeta {
                    entry_subtype,
                    source_refs: source_refs_json
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_default(),
                    topics: topics_json
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_default(),
                    review_after: review_after.and_then(|v| u64::try_from(v).ok()),
                },
            ))
        }) else {
            return HashMap::new();
        };
        rows.flatten().collect()
    }

    pub(crate) fn list_entries_by_subtype(
        &self,
        store_keys: &[String],
        subtypes: &[&str],
    ) -> Vec<EntrySignalRow> {
        if store_keys.is_empty() || subtypes.is_empty() {
            return Vec::new();
        }
        let key_places = vec!["?"; store_keys.len()].join(", ");
        let sub_places = vec!["?"; subtypes.len()].join(", ");
        let sql = format!(
            "SELECT key, kind, id, body, entry_subtype, source_refs_json, topics_json, review_after
             FROM entries
             WHERE key IN ({key_places})
               AND entry_subtype IN ({sub_places})
             ORDER BY rowid DESC"
        );
        let mut values: Vec<rusqlite::types::Value> =
            Vec::with_capacity(store_keys.len() + subtypes.len());
        values.extend(store_keys.iter().map(|k| k.clone().into()));
        values.extend(subtypes.iter().map(|s| (*s).to_owned().into()));
        let Ok(mut stmt) = self.connection.prepare(&sql) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params_from_iter(values), |row| {
            let store_key: String = row.get(0)?;
            let kind_tag: String = row.get(1)?;
            let id: i64 = row.get(2)?;
            let body: String = row.get(3)?;
            let entry_subtype: Option<String> = row.get(4)?;
            let source_refs_json: Option<String> = row.get(5)?;
            let topics_json: Option<String> = row.get(6)?;
            let review_after: Option<i64> = row.get(7)?;
            Ok((
                store_key,
                kind_tag,
                id,
                body,
                EntrySignalMeta {
                    entry_subtype,
                    source_refs: source_refs_json
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_default(),
                    topics: topics_json
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_default(),
                    review_after: review_after.and_then(|v| u64::try_from(v).ok()),
                },
            ))
        }) else {
            return Vec::new();
        };
        rows.flatten()
            .filter_map(|(store_key, kind_tag, id, body, meta)| {
                let kind = EntryKind::from_tag(&kind_tag)?;
                Some(EntrySignalRow {
                    store_key,
                    kind,
                    id: id.max(0) as u64,
                    body,
                    meta,
                })
            })
            .collect()
    }

    /// Opens the store, kept in memory alone when the core keeps no data folder, and carries
    /// over the stores an earlier core kept as one JSON file each in `json_folder`.
    pub(super) fn open(data_dir: Option<&Path>, json_folder: &str) -> (Self, Vec<Held>) {
        let connection = match data_dir {
            Some(dir) => open_file(&dir.join(DATABASE)).unwrap_or_else(|error| {
                eprintln!("sikemux core: what Sikemux keeps cannot be saved: {error}");
                in_memory()
            }),
            None => in_memory(),
        };
        let mut db = Self {
            connection,
            written: HashMap::new(),
        };
        if let Some(dir) = data_dir {
            db.carry_over(&dir.join(json_folder));
        }
        let held = db.load().unwrap_or_else(|error| {
            eprintln!("sikemux core: what Sikemux keeps could not be read: {error}");
            Vec::new()
        });
        (db, held)
    }

    fn carry_over(&mut self, folder: &Path) {
        if !folder.is_dir() {
            return;
        }
        let mut by_key: BTreeMap<String, Held> =
            kept::load_all_upgraded::<Held>(Some(folder), super::keyed_by_store)
                .into_iter()
                .map(|held| (held.key.clone(), held))
                .collect();
        let carried = (|| -> rusqlite::Result<()> {
            let tx = self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            for held in by_key.values_mut() {
                let known: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM stores WHERE key = ?1)",
                    [&held.key],
                    |row| row.get(0),
                )?;
                if !known {
                    write_store(&tx, &mut Written::default(), held, None)?;
                }
            }
            tx.commit()
        })();
        if let Err(error) = carried {
            eprintln!(
                "sikemux core: {} was not carried into {DATABASE}: {error}",
                folder.display()
            );
            return;
        }
        let archive = archive_for(folder);
        if let Err(error) = std::fs::rename(folder, &archive) {
            eprintln!(
                "sikemux core: {} was not moved to {}: {error}",
                folder.display(),
                archive.display()
            );
        }
    }

    /// Reloads all non-deleted stores and entries from `memory.sqlite3` after external
    /// hydration (e.g. Cloud State pull), resetting the dirty-write fingerprint cache.
    pub(super) fn reload(&mut self) -> rusqlite::Result<Vec<Held>> {
        self.written.clear();
        self.load()
    }

    fn load(&mut self) -> rusqlite::Result<Vec<Held>> {
        let mut stores: BTreeMap<String, Held> = BTreeMap::new();
        {
            let mut metas = self.connection.prepare("SELECT key, meta FROM stores")?;
            let rows = metas.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (key, meta) = row?;
                if key == super::mirror::MIRROR_HOST_SALT_KEY {
                    continue;
                }
                match serde_json::from_str::<serde_json::Value>(&meta)
                    .and_then(serde_json::from_value::<Held>)
                {
                    Ok(held) => {
                        self.written.insert(
                            key.clone(),
                            Written {
                                meta_hash: Some(fingerprint(&meta)),
                                rows: HashMap::new(),
                            },
                        );
                        stores.insert(key, held);
                    }
                    Err(error) => {
                        eprintln!("sikemux core: memory store {key} is unreadable: {error}")
                    }
                }
            }
        }
        let mut entries = self.connection.prepare(
            "SELECT key, kind, id, nth, pos, body
             FROM entries
             WHERE deleted_at_ms IS NULL
             ORDER BY key, kind, pos",
        )?;
        let rows = entries.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (key, kind, id, nth, pos, body) = row?;
            let (Some(held), Some(written)) = (stores.get_mut(&key), self.written.get_mut(&key))
            else {
                continue;
            };
            let Some(kind) = put_back(held, &kind, &body) else {
                eprintln!("sikemux core: memory {kind} #{id} of {key} is unreadable");
                continue;
            };
            written.rows.insert(
                (kind, id as u64, nth),
                Row {
                    pos,
                    body_hash: fingerprint(&body),
                },
            );
        }
        Ok(stores.into_values().collect())
    }

    /// Writes what changed in `held` since it was last written. `leaving` is a rule kept out of
    /// the saved copy while it is promoted, so a core that stops halfway never brings it back.
    pub(super) fn save(&mut self, held: &mut Held, leaving: Option<u64>) -> Result<(), String> {
        let Self {
            connection,
            written,
        } = self;
        let unknown = !written.contains_key(&held.key);
        let kept = written.entry(held.key.clone()).or_default();
        let done = (|| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if unknown {
                drop_held_entries(&tx, &held.key)?;
            }
            write_store(&tx, kept, held, leaving)?;
            tx.commit()
        })();
        done.map_err(|error| {
            written.remove(&held.key);
            format!("{DATABASE} was not saved: {error}")
        })
    }

    /// Drops a store's `Held`-managed rows that moved to another key, keeping any SQLite-only
    /// research rows (`topic_card`) untouched until explicitly rekeyed or removed.
    pub(super) fn forget(&mut self, key: &str) {
        self.written.remove(key);
        let dropped = (|| -> rusqlite::Result<()> {
            let tx = self.connection.transaction()?;
            drop_held_entries(&tx, key)?;
            let has_topic_cards: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM entries WHERE key = ?1 AND kind = 'topic_card')",
                [key],
                |row| row.get(0),
            )?;
            if !has_topic_cards {
                tx.execute("DELETE FROM stores WHERE key = ?1", [key])?;
            }
            tx.commit()
        })();
        if let Err(error) = dropped {
            eprintln!("sikemux core: memory store {key} was not removed: {error}");
        }
    }

    /// Whether any key in `keys` holds SQLite-only research rows (`topic_card` in `entries` or
    /// primary `sources`).
    pub(super) fn has_research_rows(&self, keys: &[String]) -> bool {
        if keys.is_empty() {
            return false;
        }
        let places = vec!["?"; keys.len()].join(", ");
        let values: Vec<rusqlite::types::Value> =
            keys.iter().map(|key| key.clone().into()).collect();
        let has_cards = self
            .connection
            .prepare(&format!(
                "SELECT EXISTS (
                     SELECT 1 FROM entries
                     WHERE key IN ({places}) AND kind = 'topic_card'
                 )"
            ))
            .and_then(|mut stmt| {
                stmt.query_row(params_from_iter(values.iter().cloned()), |row| {
                    row.get::<_, bool>(0)
                })
            })
            .unwrap_or(false);
        if has_cards {
            return true;
        }
        self.connection
            .prepare(&format!(
                "SELECT EXISTS (SELECT 1 FROM sources WHERE store_key IN ({places}))"
            ))
            .and_then(|mut stmt| {
                stmt.query_row(params_from_iter(values), |row| row.get::<_, bool>(0))
            })
            .unwrap_or(false)
    }

    /// Atomically moves SQLite-backed research rows (`topic_card` entries, `sources`,
    /// `source_chunks`, and auxiliary store-keyed tables) from `old` to `new`, updating
    /// `storeKey`/`orgId` metadata while preserving `rowid`s so FTS5 indexes remain intact.
    pub(crate) fn rekey_store(
        &mut self,
        old: &str,
        new: &str,
        target_org_id: Option<Option<&str>>,
    ) -> Result<bool, String> {
        if old == new || old.is_empty() || new.is_empty() {
            return Ok(false);
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| format!("failed to open rekey transaction: {error}"))?;
        let mut changed = false;

        // 1. Move Living Topic Cards (`entries.kind = 'topic_card'`) preserving rowids for FTS5.
        let card_rows: Vec<(i64, i64, i64, String)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT rowid, id, nth, body
                     FROM entries
                     WHERE key = ?1 AND kind = 'topic_card'",
                )
                .map_err(|error| format!("failed to query topic cards for rekey: {error}"))?;
            let mapped = stmt
                .query_map([old], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                })
                .map_err(|error| format!("failed to map topic cards for rekey: {error}"))?;
            mapped
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|error| format!("failed to collect topic cards for rekey: {error}"))?
        };
        if !card_rows.is_empty() {
            tx.execute(
                "INSERT INTO stores (key, meta) VALUES (?1, '{}') ON CONFLICT(key) DO NOTHING",
                [new],
            )
            .map_err(|error| format!("failed to ensure target store row for rekey: {error}"))?;
            for (rowid, id, nth, body) in card_rows {
                let conflict: bool = tx
                    .query_row(
                        "SELECT EXISTS (
                             SELECT 1 FROM entries
                             WHERE key = ?1 AND kind = 'topic_card' AND id = ?2 AND nth = ?3
                         )",
                        params![new, id, nth],
                        |row| row.get(0),
                    )
                    .map_err(|error| format!("failed to check topic card conflict: {error}"))?;
                if conflict {
                    tx.execute("DELETE FROM entries_fts WHERE rowid = ?1", [rowid])
                        .map_err(|error| format!("failed to drop duplicate card fts: {error}"))?;
                    tx.execute("DELETE FROM entries WHERE rowid = ?1", [rowid])
                        .map_err(|error| format!("failed to drop duplicate card: {error}"))?;
                    changed = true;
                    continue;
                }
                let updated_body =
                    rewrite_topic_card_body(&body, old, new, target_org_id).unwrap_or(body);
                tx.execute(
                    "UPDATE entries SET key = ?2, body = ?3 WHERE rowid = ?1",
                    params![rowid, new, updated_body],
                )
                .map_err(|error| format!("failed to rekey topic card row: {error}"))?;
                changed = true;
            }
        }

        // 2. Move primary `sources` and `source_chunks` (preserving chunk rowids for FTS5).
        let source_rows: Vec<(String, String, String, Option<i64>)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT source_id, content_sha256, acl_fingerprint, archived_at
                     FROM sources WHERE store_key = ?1",
                )
                .map_err(|error| format!("failed to query sources for rekey: {error}"))?;
            let mapped = stmt
                .query_map([old], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                    ))
                })
                .map_err(|error| format!("failed to map sources for rekey: {error}"))?;
            mapped
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|error| format!("failed to collect sources for rekey: {error}"))?
        };
        for (source_id, sha, acl_fp, archived_at) in source_rows {
            let duplicate: bool = if archived_at.is_none() {
                tx.query_row(
                    "SELECT EXISTS (
                         SELECT 1 FROM sources
                         WHERE store_key = ?1
                           AND content_sha256 = ?2
                           AND acl_fingerprint = ?3
                           AND archived_at IS NULL
                     )",
                    params![new, &sha, &acl_fp],
                    |row| row.get(0),
                )
                .map_err(|error| format!("failed to check duplicate source: {error}"))?
            } else {
                false
            };
            if duplicate {
                tx.execute(
                    "DELETE FROM saas_ingested_items WHERE source_id = ?1",
                    [&source_id],
                )
                .map_err(|error| {
                    format!("failed to drop duplicate saas_ingested_items: {error}")
                })?;
                tx.execute(
                    "DELETE FROM research_acls WHERE resource_kind = 'source' AND resource_id = ?1",
                    [&source_id],
                )
                .map_err(|error| format!("failed to drop duplicate research_acls: {error}"))?;
                tx.execute(
                    "DELETE FROM source_chunks_fts
                     WHERE rowid IN (SELECT rowid FROM source_chunks WHERE source_id = ?1)",
                    [&source_id],
                )
                .map_err(|error| format!("failed to drop duplicate source chunk fts: {error}"))?;
                tx.execute(
                    "DELETE FROM source_chunks WHERE source_id = ?1",
                    [&source_id],
                )
                .map_err(|error| format!("failed to drop duplicate source chunks: {error}"))?;
                tx.execute("DELETE FROM sources WHERE source_id = ?1", [&source_id])
                    .map_err(|error| format!("failed to drop duplicate source: {error}"))?;
            } else if let Some(new_org) = target_org_id {
                tx.execute(
                    "UPDATE sources SET store_key = ?2, org_id = ?3 WHERE source_id = ?1",
                    params![&source_id, new, new_org],
                )
                .map_err(|error| format!("failed to rekey source: {error}"))?;
                tx.execute(
                    "UPDATE source_chunks SET store_key = ?2, org_id = ?3 WHERE source_id = ?1",
                    params![&source_id, new, new_org],
                )
                .map_err(|error| format!("failed to rekey source chunks: {error}"))?;
            } else {
                tx.execute(
                    "UPDATE sources SET store_key = ?2 WHERE source_id = ?1",
                    params![&source_id, new],
                )
                .map_err(|error| format!("failed to rekey source: {error}"))?;
                tx.execute(
                    "UPDATE source_chunks SET store_key = ?2 WHERE source_id = ?1",
                    params![&source_id, new],
                )
                .map_err(|error| format!("failed to rekey source chunks: {error}"))?;
            }
            changed = true;
        }

        // 3. Rekey auxiliary store-scoped tables.
        let rule_cand_moved = tx
            .execute(
                "UPDATE OR IGNORE rule_candidates SET store_key = ?2 WHERE store_key = ?1",
                params![old, new],
            )
            .map_err(|error| format!("failed to rekey rule_candidates: {error}"))?;
        let _ = tx.execute("DELETE FROM rule_candidates WHERE store_key = ?1", [old]);
        let edges_moved = tx
            .execute(
                "UPDATE memory_edges SET store_key = ?2 WHERE store_key = ?1",
                params![old, new],
            )
            .map_err(|error| format!("failed to rekey memory_edges: {error}"))?;
        let preimages_moved = tx
            .execute(
                "UPDATE dream_preimages SET store_key = ?2 WHERE store_key = ?1",
                params![old, new],
            )
            .map_err(|error| format!("failed to rekey dream_preimages: {error}"))?;
        let runs_moved = tx
            .execute(
                "UPDATE dream_runs SET store_key = ?2 WHERE store_key = ?1",
                params![old, new],
            )
            .map_err(|error| format!("failed to rekey dream_runs: {error}"))?;
        let detectors_moved = tx
            .execute(
                "UPDATE detector_rules SET scope_key = ?2 WHERE scope_key = ?1",
                params![old, new],
            )
            .map_err(|error| format!("failed to rekey detector_rules: {error}"))?;
        let (cursors_moved, saas_items_moved, acls_moved) = if let Some(new_org) = target_org_id {
            let c = tx
                .execute(
                    "UPDATE OR IGNORE saas_sync_cursors SET scope_key = ?2, org_id = ?3 WHERE scope_key = ?1",
                    params![old, new, new_org],
                )
                .map_err(|error| format!("failed to rekey saas_sync_cursors: {error}"))?;
            let _ = tx.execute("DELETE FROM saas_sync_cursors WHERE scope_key = ?1", [old]);
            let i = tx
                .execute(
                    "UPDATE saas_ingested_items SET store_key = ?2, org_id = ?3 WHERE store_key = ?1",
                    params![old, new, new_org],
                )
                .map_err(|error| format!("failed to rekey saas_ingested_items: {error}"))?;
            let a = tx
                .execute(
                    "UPDATE research_acls SET store_key = ?2, org_id = ?3 WHERE store_key = ?1",
                    params![old, new, new_org],
                )
                .map_err(|error| format!("failed to rekey research_acls: {error}"))?;
            (c, i, a)
        } else {
            let c = tx
                .execute(
                    "UPDATE OR IGNORE saas_sync_cursors SET scope_key = ?2 WHERE scope_key = ?1",
                    params![old, new],
                )
                .map_err(|error| format!("failed to rekey saas_sync_cursors: {error}"))?;
            let _ = tx.execute("DELETE FROM saas_sync_cursors WHERE scope_key = ?1", [old]);
            let i = tx
                .execute(
                    "UPDATE saas_ingested_items SET store_key = ?2 WHERE store_key = ?1",
                    params![old, new],
                )
                .map_err(|error| format!("failed to rekey saas_ingested_items: {error}"))?;
            let a = tx
                .execute(
                    "UPDATE research_acls SET store_key = ?2 WHERE store_key = ?1",
                    params![old, new],
                )
                .map_err(|error| format!("failed to rekey research_acls: {error}"))?;
            (c, i, a)
        };
        if rule_cand_moved
            + edges_moved
            + preimages_moved
            + runs_moved
            + detectors_moved
            + cursors_moved
            + saas_items_moved
            + acls_moved
            > 0
        {
            changed = true;
        }

        tx.commit()
            .map_err(|error| format!("failed to commit rekey transaction: {error}"))?;
        Ok(changed)
    }

    /// Updates `org_id` on SQLite research rows for a Space whose `org_id` rebound across orgs.
    pub(super) fn rekey_space_org(
        &mut self,
        space_key: &str,
        old_org: Option<&str>,
        new_org: Option<&str>,
    ) -> Result<bool, String> {
        if space_key.is_empty() || old_org == new_org {
            return Ok(false);
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| format!("failed to open space org rekey tx: {error}"))?;
        let mut changed = false;

        let src_updated = tx
            .execute(
                "UPDATE sources SET org_id = ?3 WHERE store_key = ?1 AND org_id IS ?2",
                params![space_key, old_org, new_org],
            )
            .map_err(|error| format!("failed to rekey space sources org_id: {error}"))?;
        let chunk_updated = tx
            .execute(
                "UPDATE source_chunks SET org_id = ?3 WHERE store_key = ?1 AND org_id IS ?2",
                params![space_key, old_org, new_org],
            )
            .map_err(|error| format!("failed to rekey space source_chunks org_id: {error}"))?;
        let saas_cursor_updated = tx
            .execute(
                "UPDATE saas_sync_cursors SET org_id = ?3 WHERE scope_key = ?1 AND org_id IS ?2",
                params![space_key, old_org, new_org],
            )
            .map_err(|error| format!("failed to rekey space saas_sync_cursors org_id: {error}"))?;
        let saas_items_updated = tx
            .execute(
                "UPDATE saas_ingested_items SET org_id = ?3 WHERE store_key = ?1 AND org_id IS ?2",
                params![space_key, old_org, new_org],
            )
            .map_err(|error| {
                format!("failed to rekey space saas_ingested_items org_id: {error}")
            })?;
        let acls_updated = tx
            .execute(
                "UPDATE research_acls SET org_id = ?3 WHERE store_key = ?1 AND org_id IS ?2",
                params![space_key, old_org, new_org],
            )
            .map_err(|error| format!("failed to rekey space research_acls org_id: {error}"))?;
        if src_updated + chunk_updated + saas_cursor_updated + saas_items_updated + acls_updated > 0
        {
            changed = true;
        }

        let card_rows: Vec<(i64, String)> = {
            let mut stmt = tx
                .prepare("SELECT rowid, body FROM entries WHERE key = ?1 AND kind = 'topic_card'")
                .map_err(|error| format!("failed to query space topic cards: {error}"))?;
            let mapped = stmt
                .query_map([space_key], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|error| format!("failed to map space topic cards: {error}"))?;
            mapped
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|error| format!("failed to collect space topic cards: {error}"))?
        };
        for (rowid, body) in card_rows {
            if let Some(updated) =
                rewrite_topic_card_body(&body, space_key, space_key, Some(new_org))
            {
                if updated != body {
                    tx.execute(
                        "UPDATE entries SET body = ?2 WHERE rowid = ?1",
                        params![rowid, updated],
                    )
                    .map_err(|error| {
                        format!("failed to update space topic card org_id: {error}")
                    })?;
                    changed = true;
                }
            }
        }

        tx.commit()
            .map_err(|error| format!("failed to commit space org rekey tx: {error}"))?;
        Ok(changed)
    }

    /// Ranks active rules, fresh knowledge, and standing decisions strictly within `applying` by
    /// BM25 relevance weighted by authority (`pinned > verified_check > person > inferred`),
    /// smooth recency decay, and scope specificity (`project > space > org > personal`).
    pub(super) fn search(
        &self,
        applying: &[String],
        kind: Option<EntryKind>,
        query: &str,
        limit: usize,
    ) -> Vec<SearchHit> {
        self.search_at(applying, kind, query, limit, epoch_ms())
    }

    pub(super) fn search_at(
        &self,
        applying: &[String],
        kind: Option<EntryKind>,
        query: &str,
        limit: usize,
        now_ms: u64,
    ) -> Vec<SearchHit> {
        let Some(fts) = build_fts_query(query) else {
            return Vec::new();
        };
        let found = run_search(&self.connection, applying, kind, &fts, limit, now_ms);
        found.unwrap_or_else(|error| {
            eprintln!("sikemux core: memory search failed: {error}");
            Vec::new()
        })
    }
}

const WEIGHT_PINNED: f64 = 2.0;
const WEIGHT_VERIFIED_CHECK: f64 = 1.6;
const WEIGHT_PERSON: f64 = 1.3;
const WEIGHT_INFERRED: f64 = 1.0;

const RECENCY_HALF_LIFE_DAYS: f64 = 60.0;
const SCOPE_PROJECT_WEIGHT: f64 = 1.20;
const SCOPE_SPACE_WEIGHT: f64 = 1.10;
const SCOPE_ORG_CHILD_WEIGHT: f64 = 1.08;
const SCOPE_ORG_WIDE_WEIGHT: f64 = 1.05;
const SCOPE_PERSONAL_WEIGHT: f64 = 1.00;

fn recency_weight(ts_ms: u64, now_ms: u64) -> f64 {
    if ts_ms == 0 || now_ms == 0 {
        return 1.0;
    }
    let age_days = now_ms.saturating_sub(ts_ms) as f64 / 86_400_000.0;
    1.0 + 0.5 / (1.0 + age_days / RECENCY_HALF_LIFE_DAYS)
}

fn scope_weight(key: &str, rank_idx: usize) -> f64 {
    if key == super::PERSONAL {
        SCOPE_PERSONAL_WEIGHT
    } else if key.starts_with(super::SPACE_PREFIX) {
        SCOPE_SPACE_WEIGHT
    } else if super::org::is_wide_key(key) {
        SCOPE_ORG_WIDE_WEIGHT
    } else if rank_idx == 0 {
        SCOPE_PROJECT_WEIGHT
    } else {
        SCOPE_ORG_CHILD_WEIGHT
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RankLearned {
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    at: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RankCheck {
    outcome: CheckOutcome,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RankMeta {
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    learned: RankLearned,
    #[serde(default)]
    updated_at: Option<u64>,
    #[serde(default)]
    checked: Option<RankCheck>,
    #[serde(default)]
    superseded_by: Option<u64>,
    #[serde(default)]
    retired: Option<serde_json::Value>,
    #[serde(default)]
    stale: Option<serde_json::Value>,
}

impl RankMeta {
    fn is_excluded(&self, kind: EntryKind) -> bool {
        if self.superseded_by.is_some() {
            return true;
        }
        match kind {
            EntryKind::Rule => self.learned.agent.is_some() && !self.pinned && self.stale.is_some(),
            EntryKind::Knowledge => self.stale.is_some(),
            EntryKind::Decision => self.retired.is_some(),
        }
    }

    fn authority_weight(&self) -> f64 {
        if self.pinned {
            WEIGHT_PINNED
        } else if self
            .checked
            .as_ref()
            .is_some_and(|check| check.outcome == CheckOutcome::Passed)
        {
            WEIGHT_VERIFIED_CHECK
        } else if self.learned.agent.is_none() {
            WEIGHT_PERSON
        } else {
            WEIGHT_INFERRED
        }
    }

    fn recency(&self) -> u64 {
        self.updated_at.unwrap_or(self.learned.at)
    }
}

fn run_search(
    connection: &Connection,
    applying: &[String],
    kind: Option<EntryKind>,
    fts: &str,
    limit: usize,
    now_ms: u64,
) -> rusqlite::Result<Vec<SearchHit>> {
    let mut keys: Vec<&str> = Vec::with_capacity(applying.len());
    for key in applying {
        if !key.is_empty() && !keys.contains(&key.as_str()) {
            keys.push(key.as_str());
        }
    }
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let key_ranks: HashMap<&str, usize> = keys
        .iter()
        .enumerate()
        .map(|(idx, &key)| (key, idx))
        .collect();
    let places = vec!["?"; keys.len()].join(", ");
    let sql = format!(
        "SELECT e.key, e.kind, e.id, -bm25(entries_fts, 1.0, 2.0, 0.6) AS score, e.body
         FROM entries_fts JOIN entries e ON e.rowid = entries_fts.rowid
         WHERE entries_fts MATCH ?
           AND (? IS NULL OR e.kind = ?)
           AND e.kind IN ('rule', 'knowledge', 'decision')
           AND e.key IN ({places})
         ORDER BY score DESC
         LIMIT ?"
    );
    let wanted = limit.max(1);
    let candidate_limit = wanted.saturating_mul(4).clamp(32, 256);
    let tag = kind.map(EntryKind::tag);
    let mut values: Vec<rusqlite::types::Value> = vec![
        fts.to_owned().into(),
        tag.map(str::to_owned).into(),
        tag.map(str::to_owned).into(),
    ];
    values.extend(keys.iter().map(|key| (*key).to_owned().into()));
    values.push((candidate_limit as i64).into());
    let mut statement = connection.prepare_cached(&sql)?;
    let rows = statement.query_map(params_from_iter(values), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, f64>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    let mut ranked: Vec<(SearchHit, u64)> = Vec::new();
    for row in rows {
        let (store_key, tag, id, raw_score, body) = row?;
        let Some(kind) = EntryKind::from_tag(&tag) else {
            continue;
        };
        let meta: RankMeta = serde_json::from_str(&body).unwrap_or_default();
        if meta.is_excluded(kind) {
            continue;
        }
        let recency = meta.recency();
        let rank_idx = key_ranks
            .get(store_key.as_str())
            .copied()
            .unwrap_or(usize::MAX);
        let weighted = raw_score.max(1e-6)
            * meta.authority_weight()
            * recency_weight(recency, now_ms)
            * scope_weight(&store_key, rank_idx);
        ranked.push((
            SearchHit {
                kind,
                id: id.max(0) as u64,
                score: weighted,
            },
            recency,
        ));
    }
    sikemux_base::sort::by(&mut ranked, |(a, a_rec), (b, b_rec)| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b_rec.cmp(a_rec))
            .then_with(|| b.id.cmp(&a.id))
    });
    ranked.truncate(wanted);
    Ok(ranked.into_iter().map(|(hit, _)| hit).collect())
}

fn drop_held_entries(tx: &rusqlite::Transaction<'_>, key: &str) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM entries_fts
         WHERE rowid IN (SELECT rowid FROM entries WHERE key = ?1 AND kind != 'topic_card')",
        [key],
    )?;
    tx.execute(
        "DELETE FROM entries WHERE key = ?1 AND kind != 'topic_card'",
        [key],
    )?;
    Ok(())
}

fn rewrite_topic_card_body(
    body: &str,
    old_key: &str,
    new_key: &str,
    target_org_id: Option<Option<&str>>,
) -> Option<String> {
    let mut val: serde_json::Value = serde_json::from_str(body).ok()?;
    let obj = val.as_object_mut()?;
    obj.insert(
        "storeKey".to_owned(),
        serde_json::Value::String(new_key.to_owned()),
    );
    if obj
        .get("projectKey")
        .and_then(|v| v.as_str())
        .is_some_and(|pk| pk == old_key)
    {
        obj.insert(
            "projectKey".to_owned(),
            serde_json::Value::String(new_key.to_owned()),
        );
    }
    if let Some(new_org) = target_org_id {
        match new_org {
            Some(org) => {
                obj.insert(
                    "orgId".to_owned(),
                    serde_json::Value::String(org.to_owned()),
                );
            }
            None => {
                obj.remove("orgId");
            }
        }
    }
    serde_json::to_string(&val).ok()
}

fn write_store(
    tx: &rusqlite::Transaction<'_>,
    written: &mut Written,
    held: &mut Held,
    leaving: Option<u64>,
) -> rusqlite::Result<()> {
    let meta =
        meta_of(held).map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
    let meta_hash = fingerprint(&meta);
    if written.meta_hash != Some(meta_hash) {
        tx.execute(
            "INSERT INTO stores (key, meta) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET meta = excluded.meta",
            params![held.key, meta],
        )?;
        written.meta_hash = Some(meta_hash);
    }
    let fresh = rows_of(held, leaving)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
    let mut seen: HashMap<RowId, Row> = HashMap::with_capacity(fresh.len());
    let mut before: HashMap<(&'static str, u64), i64> = HashMap::new();
    for (pos, row) in fresh.into_iter().enumerate() {
        let pos = pos as i64;
        let nth = before.entry((row.kind, row.id)).or_default();
        let id = (row.kind, row.id, *nth);
        *nth += 1;
        let body_hash = fingerprint(&row.body);
        match written.rows.get(&id) {
            Some(old) if old.body_hash == body_hash && old.pos == pos => {}
            Some(old) if old.body_hash == body_hash => {
                tx.prepare_cached("UPDATE entries SET pos = ?5 WHERE key = ?1 AND kind = ?2 AND id = ?3 AND nth = ?4")?
                    .execute(params![held.key, row.kind, row.id as i64, id.2, pos])?;
            }
            _ => {
                let rowid: i64 = tx
                    .prepare_cached(
                        "INSERT INTO entries (key, kind, id, nth, pos, body)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                         ON CONFLICT (key, kind, id, nth) DO UPDATE SET
                            pos = excluded.pos, body = excluded.body
                         RETURNING rowid",
                    )?
                    .query_row(
                        params![held.key, row.kind, row.id as i64, id.2, pos, row.body],
                        |found| found.get(0),
                    )?;
                tx.prepare_cached("DELETE FROM entries_fts WHERE rowid = ?1")?
                    .execute([rowid])?;
                if row.live {
                    tx.prepare_cached(
                        "INSERT INTO entries_fts (rowid, text, about, why) VALUES (?1, ?2, ?3, ?4)",
                    )?
                    .execute(params![rowid, row.text, row.about, row.why])?;
                }
            }
        }
        seen.insert(id, Row { pos, body_hash });
    }
    for (kind, id, nth) in written.rows.keys().filter(|id| !seen.contains_key(*id)) {
        let rowid: i64 = tx
            .prepare_cached(
                "DELETE FROM entries WHERE key = ?1 AND kind = ?2 AND id = ?3 AND nth = ?4
                 RETURNING rowid",
            )?
            .query_row(params![held.key, kind, *id as i64, nth], |found| {
                found.get(0)
            })?;
        tx.prepare_cached("DELETE FROM entries_fts WHERE rowid = ?1")?
            .execute([rowid])?;
    }
    written.rows = seen;
    Ok(())
}

/// The store without its rows, which are kept apart.
fn meta_of(held: &mut Held) -> serde_json::Result<String> {
    let rules = std::mem::take(&mut held.rules);
    let knowledge = std::mem::take(&mut held.knowledge);
    let decisions = std::mem::take(&mut held.decisions);
    let receipts = std::mem::take(&mut held.spec.receipts);
    let meta = serde_json::to_string(&*held);
    held.rules = rules;
    held.knowledge = knowledge;
    held.decisions = decisions;
    held.spec.receipts = receipts;
    meta
}

fn rows_of(held: &Held, leaving: Option<u64>) -> serde_json::Result<Vec<Fresh>> {
    let mut rows = Vec::with_capacity(
        held.rules.len() + held.knowledge.len() + held.decisions.len() + held.spec.receipts.len(),
    );
    for rule in held.rules.iter().filter(|rule| Some(rule.id) != leaving) {
        let hidden = rule.superseded_by.is_some()
            || (rule.learned.agent.is_some() && !rule.pinned && rule.stale.is_some());
        rows.push(fresh(
            EntryKind::Rule.tag(),
            rule.id,
            rule,
            &rule.text,
            "",
            "",
            !hidden,
        )?);
    }
    for known in &held.knowledge {
        let live = known.superseded_by.is_none() && known.stale.is_none();
        let about = known.about.join(" ");
        rows.push(fresh(
            EntryKind::Knowledge.tag(),
            known.id,
            known,
            &known.text,
            &about,
            "",
            live,
        )?);
    }
    for decision in &held.decisions {
        let live = decision.retired.is_none() && decision.superseded_by.is_none();
        let why = decision.why.as_deref().unwrap_or_default();
        let says = decision.says();
        rows.push(fresh(
            EntryKind::Decision.tag(),
            decision.id,
            decision,
            &says,
            "",
            why,
            live,
        )?);
    }
    for receipt in &held.spec.receipts {
        rows.push(fresh(RECEIPT, receipt.seq, receipt, "", "", "", false)?);
    }
    Ok(rows)
}

fn fresh(
    kind: &'static str,
    id: u64,
    value: &impl Serialize,
    text: &str,
    about: &str,
    why: &str,
    live: bool,
) -> serde_json::Result<Fresh> {
    Ok(Fresh {
        kind,
        id,
        body: serde_json::to_value(value).and_then(|v| serde_json::to_string(&v))?,
        text: text.to_owned(),
        about: about.to_owned(),
        why: why.to_owned(),
        live,
    })
}

fn parse_entry<T: serde::de::DeserializeOwned>(body: &str) -> Option<T> {
    serde_json::from_str::<serde_json::Value>(body)
        .and_then(serde_json::from_value)
        .ok()
}

fn put_back(held: &mut Held, kind: &str, body: &str) -> Option<&'static str> {
    match kind {
        "rule" => held.rules.push(parse_entry(body)?),
        "knowledge" => held.knowledge.push(parse_entry(body)?),
        "decision" => held.decisions.push(parse_entry(body)?),
        RECEIPT => held.spec.receipts.push(parse_entry(body)?),
        _ => return None,
    }
    Some(match kind {
        "rule" => EntryKind::Rule.tag(),
        "knowledge" => EntryKind::Knowledge.tag(),
        "decision" => EntryKind::Decision.tag(),
        _ => RECEIPT,
    })
}

/// A name beside `folder` that nothing has yet, to keep the carried-over files under.
fn archive_for(folder: &Path) -> PathBuf {
    let archive = folder.with_extension("migrated");
    if !archive.exists() {
        return archive;
    }
    let at = sikemux_process::clock::epoch_ms();
    folder.with_extension(format!("migrated-{at}"))
}

#[cfg(test)]
pub(super) fn test_connection() -> Connection {
    in_memory()
}

#[expect(
    clippy::panic,
    reason = "an in-memory sqlite fails only when the process is broken"
)]
fn in_memory() -> Connection {
    let connection = Connection::open_in_memory().and_then(|connection| {
        create_schema(&connection)?;
        connection.execute_batch("PRAGMA foreign_keys = ON;")?;
        Ok(connection)
    });
    connection.unwrap_or_else(|error| panic!("sqlite cannot open in memory: {error}"))
}

fn open_file(path: &Path) -> Result<Connection, String> {
    let failed =
        |error: rusqlite::Error| format!("{} could not be opened: {error}", path.display());
    let _ = sikemux_process::files::private_database(path);
    let connection = Connection::open(path).map_err(failed)?;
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
    create_schema(&connection).map_err(failed)?;
    connection
        .execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(failed)?;
    Ok(connection)
}

pub(super) fn create_schema(connection: &Connection) -> rusqlite::Result<()> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    if version < 1 {
        connection.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS stores (
                key TEXT PRIMARY KEY,
                meta TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS entries (
                rowid INTEGER PRIMARY KEY,
                key TEXT NOT NULL,
                kind TEXT NOT NULL,
                id INTEGER NOT NULL,
                nth INTEGER NOT NULL,
                pos INTEGER NOT NULL,
                body TEXT NOT NULL,
                UNIQUE (key, kind, id, nth)
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts USING fts5(
                text, about, why,
                content = '', contentless_delete = 1,
                tokenize = 'porter unicode61'
             );
             PRAGMA user_version = 1;
             COMMIT;",
        )?;
    }
    if version < 2 {
        connection.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS rule_candidates (
                candidate_id TEXT PRIMARY KEY,
                store_key TEXT NOT NULL,
                org_id TEXT,
                fingerprint TEXT NOT NULL,
                proposed_text TEXT NOT NULL,
                proposed_kind TEXT NOT NULL CHECK (proposed_kind IN ('rule','knowledge','lesson','signal')),
                about_json TEXT NOT NULL DEFAULT '[]',
                tier INTEGER NOT NULL CHECK (tier BETWEEN 0 AND 3),
                linguistic_score REAL NOT NULL DEFAULT 0.0,
                confidence REAL NOT NULL DEFAULT 0.0,
                distinct_sessions INTEGER NOT NULL DEFAULT 1,
                distinct_works INTEGER NOT NULL DEFAULT 1,
                distinct_authors INTEGER NOT NULL DEFAULT 1,
                evidence_json TEXT NOT NULL DEFAULT '[]',
                provenance_clean INTEGER NOT NULL DEFAULT 1,
                source_refs_json TEXT NOT NULL DEFAULT '[]',
                dismissed_until INTEGER,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                expires_at INTEGER NOT NULL,
                UNIQUE (store_key, fingerprint)
             );
             CREATE INDEX IF NOT EXISTS idx_rule_candidates_store_tier
                ON rule_candidates(store_key, tier);
             CREATE INDEX IF NOT EXISTS idx_rule_candidates_org
                ON rule_candidates(org_id);

             CREATE TABLE IF NOT EXISTS memory_edges (
                edge_id TEXT PRIMARY KEY,
                store_key TEXT NOT NULL,
                org_id TEXT,
                from_kind TEXT NOT NULL,
                from_id INTEGER NOT NULL,
                to_kind TEXT NOT NULL,
                to_id INTEGER NOT NULL,
                relation TEXT NOT NULL CHECK (relation IN ('supersedes','contradicts','refines','derived_from','supports')),
                valid_at INTEGER NOT NULL,
                invalid_at INTEGER,
                reason TEXT,
                created_by TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_memory_edges_store_from
                ON memory_edges(store_key, from_kind, from_id);
             CREATE INDEX IF NOT EXISTS idx_memory_edges_store_to
                ON memory_edges(store_key, to_kind, to_id);

             CREATE TABLE IF NOT EXISTS dream_preimages (
                dream_run_id TEXT PRIMARY KEY,
                store_key TEXT NOT NULL,
                org_id TEXT,
                created_at INTEGER NOT NULL,
                entries_before BLOB NOT NULL,
                ops_applied_json TEXT NOT NULL,
                rolled_back_at INTEGER
             );
             CREATE INDEX IF NOT EXISTS idx_dream_preimages_store
                ON dream_preimages(store_key, created_at DESC);

             CREATE TABLE IF NOT EXISTS dream_runs (
                dream_run_id TEXT PRIMARY KEY,
                store_key TEXT NOT NULL,
                org_id TEXT,
                trigger_reason TEXT NOT NULL,
                started_at INTEGER NOT NULL,
                finished_at INTEGER,
                status TEXT NOT NULL,
                last_run_cursor TEXT,
                sessions_scanned INTEGER NOT NULL DEFAULT 0,
                input_tokens INTEGER NOT NULL DEFAULT 0,
                cached_tokens INTEGER NOT NULL DEFAULT 0,
                output_tokens INTEGER NOT NULL DEFAULT 0,
                cost_usd REAL NOT NULL DEFAULT 0.0,
                summary_md TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_dream_runs_store_started
                ON dream_runs(store_key, started_at DESC);

             CREATE TABLE IF NOT EXISTS audit_runs (
                audit_id TEXT PRIMARY KEY,
                project_key TEXT NOT NULL,
                org_id TEXT,
                work_id TEXT NOT NULL,
                run_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                stage0_flags_json TEXT NOT NULL,
                stage1_verdict TEXT NOT NULL,
                findings_json TEXT NOT NULL DEFAULT '[]',
                input_tokens INTEGER NOT NULL DEFAULT 0,
                output_tokens INTEGER NOT NULL DEFAULT 0,
                cost_usd REAL NOT NULL DEFAULT 0.0,
                audited_at INTEGER NOT NULL,
                UNIQUE (project_key, work_id, run_id)
             );
             CREATE INDEX IF NOT EXISTS idx_audit_runs_org_audited
                ON audit_runs(org_id, audited_at DESC);
             CREATE INDEX IF NOT EXISTS idx_audit_runs_project_audited
                ON audit_runs(project_key, audited_at DESC);

             CREATE TABLE IF NOT EXISTS detector_rules (
                detector_id TEXT PRIMARY KEY,
                scope_key TEXT NOT NULL,
                org_id TEXT,
                title TEXT NOT NULL,
                domain_tags_json TEXT NOT NULL DEFAULT '[]',
                tier TEXT NOT NULL CHECK (tier IN ('tier_a_deterministic','tier_b_classifier','tier_c_grader')),
                lifecycle TEXT NOT NULL CHECK (lifecycle IN ('shadow','warn','enforce','retired')),
                spec_json TEXT NOT NULL,
                source_incident TEXT,
                fires_total INTEGER NOT NULL DEFAULT 0,
                confirmed_count INTEGER NOT NULL DEFAULT 0,
                dismissed_count INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_detector_rules_scope_lifecycle
                ON detector_rules(scope_key, lifecycle);
             CREATE INDEX IF NOT EXISTS idx_detector_rules_org
                ON detector_rules(org_id);

             PRAGMA user_version = 2;
             COMMIT;",
        )?;
    }
    if version < 3 {
        let mut existing_cols = std::collections::HashSet::new();
        {
            let mut stmt = connection.prepare("PRAGMA table_info(entries)")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
            for name in rows.flatten() {
                existing_cols.insert(name);
            }
        }
        let mut alter_sql = String::new();
        for (col, ty) in [
            ("entry_subtype", "TEXT"),
            ("source_refs_json", "TEXT"),
            ("topics_json", "TEXT"),
            ("review_after", "INTEGER"),
        ] {
            if !existing_cols.contains(col) {
                alter_sql.push_str(&format!("ALTER TABLE entries ADD COLUMN {col} {ty};\n"));
            }
        }
        connection.execute_batch(&format!(
            "BEGIN;
             {alter_sql}
             CREATE TABLE IF NOT EXISTS sources (
                source_id TEXT PRIMARY KEY,
                store_key TEXT NOT NULL,
                org_id TEXT,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                author TEXT,
                canonical_url TEXT,
                published_at INTEGER,
                ingested_at INTEGER NOT NULL,
                content_sha256 TEXT NOT NULL,
                trust_class TEXT NOT NULL DEFAULT 'external_untrusted'
                  CHECK (trust_class IN ('external_untrusted','internal_authored','human_curated')),
                raw_text_zstd BLOB NOT NULL,
                raw_chars INTEGER NOT NULL,
                raw_bytes INTEGER NOT NULL,
                metadata_json TEXT NOT NULL DEFAULT '{{}}',
                topics_json TEXT NOT NULL DEFAULT '[]',
                distill_status TEXT NOT NULL DEFAULT 'pending'
                  CHECK (distill_status IN ('pending','distilled','re_mine_queued')),
                last_mined_at INTEGER,
                archived_at INTEGER,
                UNIQUE (store_key, content_sha256)
             );
             CREATE INDEX IF NOT EXISTS idx_sources_store_ingested
                ON sources(store_key, ingested_at DESC);
             CREATE INDEX IF NOT EXISTS idx_sources_org_ingested
                ON sources(org_id, ingested_at DESC);
             CREATE INDEX IF NOT EXISTS idx_sources_distill
                ON sources(store_key, distill_status);

             CREATE TABLE IF NOT EXISTS source_chunks (
                rowid INTEGER PRIMARY KEY,
                chunk_id TEXT NOT NULL UNIQUE,
                source_id TEXT NOT NULL REFERENCES sources(source_id) ON DELETE CASCADE,
                store_key TEXT NOT NULL,
                org_id TEXT,
                chunk_index INTEGER NOT NULL,
                char_start INTEGER NOT NULL,
                char_end INTEGER NOT NULL,
                anchor_label TEXT,
                context_header TEXT NOT NULL,
                body TEXT NOT NULL,
                UNIQUE (source_id, chunk_index)
             );
             CREATE INDEX IF NOT EXISTS idx_source_chunks_source
                ON source_chunks(source_id, chunk_index);
             CREATE INDEX IF NOT EXISTS idx_source_chunks_store
                ON source_chunks(store_key);
             CREATE INDEX IF NOT EXISTS idx_source_chunks_org
                ON source_chunks(org_id);

             CREATE VIRTUAL TABLE IF NOT EXISTS source_chunks_fts USING fts5(
                context_header, body,
                content = '', contentless_delete = 1,
                tokenize = 'porter unicode61'
             );

             PRAGMA user_version = 3;
             COMMIT;"
        ))?;
    }
    if version < 4 {
        let mut alter_sql = String::new();
        for (table, cols) in [
            (
                "entries",
                &[("deleted_at_ms", "INTEGER"), ("updated_at_ms", "INTEGER")][..],
            ),
            ("sources", &[("deleted_at_ms", "INTEGER")][..]),
        ] {
            let mut existing = std::collections::HashSet::new();
            let mut stmt = connection.prepare(&format!("PRAGMA table_info({table})"))?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
            for name in rows.flatten() {
                existing.insert(name);
            }
            for (col, ty) in cols {
                if !existing.contains(*col) {
                    alter_sql.push_str(&format!("ALTER TABLE {table} ADD COLUMN {col} {ty};\n"));
                }
            }
        }
        connection.execute_batch(&format!(
            "BEGIN;
             {alter_sql}
             PRAGMA user_version = 4;
             COMMIT;"
        ))?;
    }
    if version < 5 {
        connection.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS saas_sync_cursors (
                connector TEXT NOT NULL,
                account_id TEXT NOT NULL,
                scope_key TEXT NOT NULL,
                org_id TEXT,
                cursor TEXT,
                last_sync_at INTEGER,
                last_success_at INTEGER,
                next_allowed_at INTEGER NOT NULL DEFAULT 0,
                consecutive_errors INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                items_ingested INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (connector, account_id, scope_key)
             );
             CREATE INDEX IF NOT EXISTS idx_saas_sync_cursors_next
                ON saas_sync_cursors(next_allowed_at);

             CREATE TABLE IF NOT EXISTS saas_ingested_items (
                connector TEXT NOT NULL,
                account_id TEXT NOT NULL,
                external_id TEXT NOT NULL,
                source_id TEXT NOT NULL REFERENCES sources(source_id) ON DELETE CASCADE,
                store_key TEXT NOT NULL,
                org_id TEXT,
                content_sha256 TEXT NOT NULL,
                external_updated_at INTEGER,
                canonical_url TEXT,
                acl_scope TEXT NOT NULL CHECK (acl_scope IN ('personal','project','org')),
                acl_principals_json TEXT NOT NULL DEFAULT '[]',
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (connector, account_id, external_id)
             );
             CREATE INDEX IF NOT EXISTS idx_saas_ingested_items_source
                ON saas_ingested_items(source_id);
             CREATE INDEX IF NOT EXISTS idx_saas_ingested_items_store
                ON saas_ingested_items(store_key, org_id);

             CREATE TABLE IF NOT EXISTS research_acls (
                resource_kind TEXT NOT NULL CHECK (resource_kind IN ('source','topic_card')),
                resource_id TEXT NOT NULL,
                store_key TEXT NOT NULL,
                org_id TEXT,
                scope TEXT NOT NULL CHECK (scope IN ('personal','project','org')),
                principals_json TEXT NOT NULL DEFAULT '[]',
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (resource_kind, resource_id)
             );
             CREATE INDEX IF NOT EXISTS idx_research_acls_scope
                ON research_acls(store_key, org_id, scope);

             PRAGMA user_version = 5;
             COMMIT;",
        )?;
    }
    if version < 6 {
        // Partition `sources` uniqueness by `acl_fingerprint` and restrict to live
        // (`archived_at IS NULL`) rows so distinct principals or re-ingested archived sources
        // never alias or collide on `(store_key, content_sha256)`.
        connection.execute_batch("PRAGMA foreign_keys = OFF;")?;
        let has_acl_fp: bool;
        {
            let mut stmt = connection.prepare("PRAGMA table_info(sources)")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
            has_acl_fp = rows.flatten().any(|col| col == "acl_fingerprint");
        }
        let copy_acl_expr = if has_acl_fp {
            "COALESCE(acl_fingerprint, '')"
        } else {
            "''"
        };
        connection.execute_batch(&format!(
            "BEGIN;
             CREATE TABLE sources_v6 (
                source_id TEXT PRIMARY KEY,
                store_key TEXT NOT NULL,
                org_id TEXT,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                author TEXT,
                canonical_url TEXT,
                published_at INTEGER,
                ingested_at INTEGER NOT NULL,
                content_sha256 TEXT NOT NULL,
                acl_fingerprint TEXT NOT NULL DEFAULT '',
                trust_class TEXT NOT NULL DEFAULT 'external_untrusted'
                  CHECK (trust_class IN ('external_untrusted','internal_authored','human_curated')),
                raw_text_zstd BLOB NOT NULL,
                raw_chars INTEGER NOT NULL,
                raw_bytes INTEGER NOT NULL,
                metadata_json TEXT NOT NULL DEFAULT '{{}}',
                topics_json TEXT NOT NULL DEFAULT '[]',
                distill_status TEXT NOT NULL DEFAULT 'pending'
                  CHECK (distill_status IN ('pending','distilled','re_mine_queued')),
                last_mined_at INTEGER,
                archived_at INTEGER,
                deleted_at_ms INTEGER
             );
             INSERT INTO sources_v6 (
                source_id, store_key, org_id, kind, title, author, canonical_url, published_at,
                ingested_at, content_sha256, acl_fingerprint, trust_class, raw_text_zstd,
                raw_chars, raw_bytes, metadata_json, topics_json, distill_status, last_mined_at,
                archived_at, deleted_at_ms
             )
             SELECT
                source_id, store_key, org_id, kind, title, author, canonical_url, published_at,
                ingested_at, content_sha256, {copy_acl_expr}, trust_class, raw_text_zstd,
                raw_chars, raw_bytes, metadata_json, topics_json, distill_status, last_mined_at,
                archived_at, deleted_at_ms
             FROM sources;
             DROP TABLE sources;
             ALTER TABLE sources_v6 RENAME TO sources;
             CREATE UNIQUE INDEX IF NOT EXISTS idx_sources_store_hash_acl_live
                ON sources(store_key, content_sha256, acl_fingerprint)
                WHERE archived_at IS NULL;
             CREATE INDEX IF NOT EXISTS idx_sources_store_ingested
                ON sources(store_key, ingested_at DESC);
             CREATE INDEX IF NOT EXISTS idx_sources_org_ingested
                ON sources(org_id, ingested_at DESC);
             CREATE INDEX IF NOT EXISTS idx_sources_distill
                ON sources(store_key, distill_status);
             PRAGMA user_version = {SCHEMA_VERSION};
             COMMIT;"
        ))?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use sikemux_view::memory::{Knowledge, Learned, Store};

    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    fn learned(agent: Option<&str>, at: u64) -> Learned {
        Learned {
            agent: agent.map(str::to_owned),
            name: agent.map(|_| "Worker".to_owned()),
            feed: None,
            turn: None,
            at,
            with: None,
            person: agent.is_none().then(|| "Kishore".to_owned()),
        }
    }

    fn known(id: u64, text: &str, agent: Option<&str>, at: u64, pinned: bool) -> Knowledge {
        Knowledge {
            id,
            text: text.to_owned(),
            about: Vec::new(),
            sensitive: false,
            check: None,
            learned: learned(agent, at),
            was: None,
            checked: None,
            stale: None,
            moved: None,
            pinned,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
        }
    }

    #[test]
    fn scoped_search_ranks_by_bm25_authority_recency_and_scope_specificity() {
        let now = 365 * DAY_MS;
        let (mut db, _) = Db::open(None, "memory");

        let mut project = Held::new("repo-alpha", Store::Project);
        project.knowledge.push(known(
            1,
            "Billing pipeline retry timeout policy",
            Some("agent-1"),
            now - 180 * DAY_MS,
            false,
        ));
        project.knowledge.push(known(
            2,
            "Billing pipeline retry timeout policy",
            Some("agent-1"),
            now - DAY_MS,
            false,
        ));
        project.knowledge.push(known(
            3,
            "Billing pipeline retry timeout policy",
            Some("agent-1"),
            now - 120 * DAY_MS,
            true,
        ));

        let mut personal = Held::new(super::super::PERSONAL, Store::Personal);
        personal.knowledge.push(known(
            4,
            "Billing pipeline retry timeout policy",
            Some("agent-1"),
            now - DAY_MS,
            false,
        ));

        let mut unrelated = Held::new("repo-other", Store::Project);
        unrelated.knowledge.push(known(
            5,
            "Billing pipeline retry timeout policy",
            None,
            now,
            true,
        ));

        db.save(&mut project, None).expect("save project");
        db.save(&mut personal, None).expect("save personal");
        db.save(&mut unrelated, None).expect("save unrelated");

        let applying = vec!["repo-alpha".to_owned(), super::super::PERSONAL.to_owned()];
        let hits = db.search_at(
            &applying,
            Some(EntryKind::Knowledge),
            "billing pipeline retry timeout",
            10,
            now,
        );
        let ids: Vec<u64> = hits.iter().map(|h| h.id).collect();
        assert!(
            !ids.contains(&5),
            "unrelated project store must never leak into scoped search: {ids:?}"
        );
        assert_eq!(
            ids,
            vec![3, 2, 4, 1],
            "expected pinned (#3) > fresh project (#2) > fresh personal (#4) > old project (#1)"
        );

        // Verify shadow-hash incremental update refreshes mutated entry cleanly
        project.knowledge[0].pinned = true;
        project.knowledge[0].text = "Billing pipeline retry timeout updated policy".to_owned();
        db.save(&mut project, None).expect("resave project");
        let after = db.search_at(
            &applying,
            Some(EntryKind::Knowledge),
            "updated policy",
            5,
            now,
        );
        assert_eq!(after.first().map(|h| h.id), Some(1));
    }
}
