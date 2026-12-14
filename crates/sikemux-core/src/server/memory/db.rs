//! Where what Sikemux keeps is stored: `memory.sqlite3` in the data folder, one row per store and
//! one per rule, note, decision and ledger receipt, with a full-text index over the ones agents
//! may be told. A save writes only the rows that changed since the last one.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, params_from_iter, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sikemux_view::memory::CheckOutcome;

use super::index::{build_fts_query, EntryKind, SearchHit};
use super::Held;
use crate::server::kept;

const DATABASE: &str = "memory.sqlite3";
const SCHEMA_VERSION: i64 = 1;
const WAL_SIZE_LIMIT: i64 = 8 * 1024 * 1024;
const RECEIPT: &str = "receipt";

/// A row's kind, its entry's number, and how many entries of that kind and number came before it
/// in the store, as one store can hold two entries under one number.
type RowId = (&'static str, u64, i64);

/// One row of a store as last written, to tell which rows a save must touch.
#[derive(PartialEq)]
struct Row {
    pos: i64,
    body: String,
}

#[derive(Default)]
struct Written {
    meta: String,
    rows: HashMap<RowId, Row>,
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

pub(super) struct Db {
    connection: Connection,
    written: HashMap<String, Written>,
}

impl Db {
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

    fn load(&mut self) -> rusqlite::Result<Vec<Held>> {
        let mut stores: BTreeMap<String, Held> = BTreeMap::new();
        {
            let mut metas = self.connection.prepare("SELECT key, meta FROM stores")?;
            let rows = metas.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (key, meta) = row?;
                match serde_json::from_str::<Held>(&meta) {
                    Ok(held) => {
                        self.written.insert(
                            key.clone(),
                            Written {
                                meta,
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
        let mut entries = self
            .connection
            .prepare("SELECT key, kind, id, nth, pos, body FROM entries ORDER BY key, kind, pos")?;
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
            written
                .rows
                .insert((kind, id as u64, nth), Row { pos, body });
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
                drop_entries(&tx, &held.key)?;
            }
            write_store(&tx, kept, held, leaving)?;
            tx.commit()
        })();
        done.map_err(|error| {
            written.remove(&held.key);
            format!("{DATABASE} was not saved: {error}")
        })
    }

    /// Drops a store that moved to another key.
    pub(super) fn forget(&mut self, key: &str) {
        self.written.remove(key);
        let dropped = (|| -> rusqlite::Result<()> {
            let tx = self.connection.transaction()?;
            drop_entries(&tx, key)?;
            tx.execute("DELETE FROM stores WHERE key = ?1", [key])?;
            tx.commit()
        })();
        if let Err(error) = dropped {
            eprintln!("sikemux core: memory store {key} was not removed: {error}");
        }
    }

    /// Ranks active rules, fresh knowledge, and standing decisions strictly within `applying` by
    /// BM25 relevance weighted by veracity/authority (`pinned > verified_check > person > inferred`).
    pub(super) fn search(
        &self,
        applying: &[String],
        kind: Option<EntryKind>,
        query: &str,
        limit: usize,
    ) -> Vec<SearchHit> {
        let Some(fts) = build_fts_query(query) else {
            return Vec::new();
        };
        let found = run_search(&self.connection, applying, kind, &fts, limit);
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
    let places = vec!["?"; keys.len()].join(", ");
    let sql = format!(
        "SELECT e.kind, e.id, -bm25(entries_fts, 1.0, 2.0, 0.6) AS score, e.body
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
            row.get::<_, i64>(1)?,
            row.get::<_, f64>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut ranked: Vec<(SearchHit, u64)> = Vec::new();
    for row in rows {
        let (tag, id, raw_score, body) = row?;
        let Some(kind) = EntryKind::from_tag(&tag) else {
            continue;
        };
        let meta: RankMeta = serde_json::from_str(&body).unwrap_or_default();
        if meta.is_excluded(kind) {
            continue;
        }
        let weighted = raw_score.max(1e-6) * meta.authority_weight();
        ranked.push((
            SearchHit {
                kind,
                id: id.max(0) as u64,
                score: weighted,
            },
            meta.recency(),
        ));
    }
    ranked.sort_by(|(a, a_rec), (b, b_rec)| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b_rec.cmp(a_rec))
            .then_with(|| b.id.cmp(&a.id))
    });
    ranked.truncate(wanted);
    Ok(ranked.into_iter().map(|(hit, _)| hit).collect())
}

fn drop_entries(tx: &rusqlite::Transaction<'_>, key: &str) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM entries_fts WHERE rowid IN (SELECT rowid FROM entries WHERE key = ?1)",
        [key],
    )?;
    tx.execute("DELETE FROM entries WHERE key = ?1", [key])?;
    Ok(())
}

fn write_store(
    tx: &rusqlite::Transaction<'_>,
    written: &mut Written,
    held: &mut Held,
    leaving: Option<u64>,
) -> rusqlite::Result<()> {
    let meta =
        meta_of(held).map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
    if written.meta != meta {
        tx.execute(
            "INSERT INTO stores (key, meta) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET meta = excluded.meta",
            params![held.key, meta],
        )?;
        written.meta = meta;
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
        match written.rows.get(&id) {
            Some(old) if old.body == row.body && old.pos == pos => {}
            Some(old) if old.body == row.body => {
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
        seen.insert(
            id,
            Row {
                pos,
                body: row.body,
            },
        );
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
        body: serde_json::to_string(value)?,
        text: text.to_owned(),
        about: about.to_owned(),
        why: why.to_owned(),
        live,
    })
}

fn put_back(held: &mut Held, kind: &str, body: &str) -> Option<&'static str> {
    match kind {
        "rule" => held.rules.push(serde_json::from_str(body).ok()?),
        "knowledge" => held.knowledge.push(serde_json::from_str(body).ok()?),
        "decision" => held.decisions.push(serde_json::from_str(body).ok()?),
        RECEIPT => held.spec.receipts.push(serde_json::from_str(body).ok()?),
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

#[expect(
    clippy::panic,
    reason = "an in-memory sqlite fails only when the process is broken"
)]
fn in_memory() -> Connection {
    let connection = Connection::open_in_memory().and_then(|connection| {
        create_schema(&connection)?;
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
    Ok(connection)
}

fn create_schema(connection: &Connection) -> rusqlite::Result<()> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    connection.execute_batch(&format!(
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
         PRAGMA user_version = {SCHEMA_VERSION};
         COMMIT;"
    ))
}
