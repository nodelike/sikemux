//! Each mod's own documents, which its page reads and writes through `sikemux.data` with no
//! declaration and no approval, since a mod reaches only its own. They live in `mods.sqlite3` in
//! the core's data folder, apart from the mod's folder, so a write never reloads its page.
//!
//! Every top-level field of a document carries a stamp saying when, on which host and by whom it
//! was written, and a removed document keeps a stamped marker. Two copies of a document merge
//! field by field, the newest stamp winning, so hosts that wrote apart agree once they meet.

use std::collections::{btree_map, BTreeMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::super::remote_state::RemoteParts;
use super::super::{Core, CoreError, CoreResult};

/// What the host keeps while no account is signed in; what goes in it moves into the next
/// account that signs in.
const DATABASE: &str = "mods.sqlite3";
const MAX_DOCUMENT_BYTES: usize = 60 * 1024;
const MAX_MOD_BYTES: i64 = 16 * 1024 * 1024;
const MAX_DOCUMENTS: i64 = 10_000;
const MAX_NAME: usize = 64;
const HISTORY_VERSIONS: i64 = 200;
const HISTORY_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const HISTORY_BYTES: i64 = 4 * 1024 * 1024;

/// When, where and by whom a field was written. Stamps order by time, then by host, so every
/// host picks the same one; `by` only records who it was.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Stamp {
    /// Milliseconds since 1970 on the writing host's clock, never going backwards there.
    pub ms: u64,
    /// Counts the writes made within one millisecond.
    pub n: u32,
    /// The writing host's key.
    pub host: String,
    /// "person", or the id of the agent that wrote it.
    pub by: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Field {
    /// None once the field was taken out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    pub stamp: Stamp,
}

/// A document as it is kept and merged: its fields, each stamped, and when it was last removed
/// or replaced whole. A field older than that removal no longer counts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Document {
    #[serde(default)]
    pub fields: BTreeMap<String, Field>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<Stamp>,
}

/// Merges two copies of a document: each field takes the newer of its two stamps, and the later
/// removal stands. The answer is the same whichever copy comes first.
pub fn merge(mut ours: Document, theirs: Document) -> Document {
    for (name, field) in theirs.fields {
        match ours.fields.get(&name) {
            Some(kept) if kept.stamp >= field.stamp => {}
            _ => {
                ours.fields.insert(name, field);
            }
        }
    }
    ours.removed = ours.removed.max(theirs.removed);
    if let Some(removed) = &ours.removed {
        ours.fields.retain(|_, field| field.stamp >= *removed);
    }
    ours
}

/// What a document reads as: its fields that hold a value, or none when it has none.
pub fn shown(document: &Document) -> Option<Map<String, Value>> {
    let fields: Map<String, Value> = document
        .fields
        .iter()
        .filter_map(|(name, field)| Some((name.clone(), field.value.clone()?)))
        .collect();
    (!fields.is_empty()).then_some(fields)
}

/// Applies a JSON Merge Patch (RFC 7386) to `target`.
fn merge_patch(target: Option<Value>, patch: &Value) -> Option<Value> {
    let Value::Object(patch) = patch else {
        return (!patch.is_null()).then(|| patch.clone());
    };
    let mut target = match target {
        Some(Value::Object(target)) => target,
        _ => Map::new(),
    };
    for (name, value) in patch {
        if let Some(merged) = merge_patch(target.remove(name), value) {
            target.insert(name.clone(), merged);
        }
    }
    Some(Value::Object(target))
}

pub(crate) enum Change {
    Set(Map<String, Value>),
    Patch(Map<String, Value>),
    Remove,
}

impl Change {
    /// The fields this change writes, stamped `stamp`, onto `stored`.
    fn stamped(self, stored: &Document, stamp: &Stamp) -> Document {
        let field = |value: Option<Value>| Field {
            value: value.filter(|value| !value.is_null()),
            stamp: stamp.clone(),
        };
        match self {
            Change::Set(fields) => Document {
                fields: fields
                    .into_iter()
                    .filter(|(_, value)| !value.is_null())
                    .map(|(name, value)| (name, field(Some(value))))
                    .collect(),
                removed: Some(stamp.clone()),
            },
            Change::Patch(patch) => Document {
                fields: patch
                    .into_iter()
                    .map(|(name, patch)| {
                        let now = stored.fields.get(&name).and_then(|kept| kept.value.clone());
                        let merged = field(merge_patch(now, &patch));
                        (name, merged)
                    })
                    .collect(),
                removed: None,
            },
            Change::Remove => Document {
                fields: BTreeMap::new(),
                removed: Some(stamp.clone()),
            },
        }
    }

    /// The names of the top-level fields it may change in a document that reads as `shown`.
    fn touches(&self, shown: Option<&Map<String, Value>>) -> Vec<String> {
        let old = shown.into_iter().flat_map(Map::keys).cloned();
        let mut names: Vec<String> = match self {
            Change::Set(fields) => old.chain(fields.keys().cloned()).collect(),
            Change::Patch(fields) => fields.keys().cloned().collect(),
            Change::Remove => old.collect(),
        };
        names.sort();
        names.dedup();
        names
    }
}

/// One write of a list the store makes all or none of.
pub(crate) struct Write {
    pub collection: String,
    pub id: String,
    pub change: Change,
}

/// A document as a list or an agent reads it, with who changed it last and when.
#[derive(Serialize)]
pub(crate) struct Listed {
    pub id: String,
    pub doc: Value,
    pub by: String,
    /// The agent's name when an agent changed it last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub at: u64,
}

/// What an agent's id is called now, or none for the person.
pub(super) type Names<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The time and count of the last stamp this host gave.
#[derive(Clone, Copy, Default)]
pub(super) struct Clock {
    ms: u64,
    n: u32,
}

impl Clock {
    /// Moves past `stamp`, so the next stamp given here is newer than it.
    pub(super) fn pass(&mut self, stamp: &Stamp) {
        if (stamp.ms, stamp.n) > (self.ms, self.n) {
            *self = Clock {
                ms: stamp.ms,
                n: stamp.n,
            };
        }
    }

    fn tick(&mut self, now: u64) -> Clock {
        *self = match now > self.ms {
            true => Clock { ms: now, n: 0 },
            false => Clock {
                ms: self.ms,
                n: self.n + 1,
            },
        };
        *self
    }
}

pub(super) struct Open {
    pub(super) connection: Connection,
    pub(super) clock: Clock,
    /// The account whose copy this is, or none for what the host keeps signed out.
    pub(super) account: Option<String>,
}

/// Each account's documents are kept in a file of their own, so what synced with one account
/// is never shown under, or sent to, another; it comes back when that account signs in again.
pub(crate) struct Store {
    dir: Option<PathBuf>,
    core: OnceLock<Weak<Core>>,
    open: Mutex<Option<Open>>,
}

fn path_of(dir: &Path, account: Option<&str>) -> PathBuf {
    match account {
        None => dir.join(DATABASE),
        Some(account) => {
            let safe: String = (account.chars())
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                .collect();
            dir.join(format!("mods-{safe}.sqlite3"))
        }
    }
}

/// Moves what the host kept signed out into `target`, merged field by field into what the
/// account holds, to be sent to it. The history of those changes stays behind.
fn take_loose(target: &mut Open, loose: &Path) -> CoreResult<()> {
    if !loose.exists() {
        return Ok(());
    }
    let mut loose = open(loose, None).map_err(failed)?;
    let kept: Vec<(String, String, String, String, String, i64)> = {
        let mut statement = loose
            .connection
            .prepare("SELECT mod, collection, id, stamped, who, ms FROM documents")
            .map_err(failed)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })
            .map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)?
    };
    if kept.is_empty() {
        return Ok(());
    }
    let transaction = target.connection.transaction().map_err(failed)?;
    let mut counts: BTreeMap<String, Counts> = BTreeMap::new();
    for (module, collection, id, stamped, who, ms) in kept {
        let stored: Option<String> = transaction
            .query_row(
                "SELECT stamped FROM documents WHERE mod = ?1 AND collection = ?2 AND id = ?3",
                params![module, collection, id],
                |row| row.get(0),
            )
            .optional()
            .map_err(failed)?;
        let ours: Document = match &stored {
            Some(stamped) => sikemux_base::json::from_str(stamped)?,
            None => Document::default(),
        };
        let merged = merge(ours.clone(), sikemux_base::json::from_str(&stamped)?);
        let merged_text = serde_json::to_string(&merged)?;
        let value = shown(&merged).map(|fields| Value::Object(fields).to_string());
        let mod_counts = match counts.entry(module.clone()) {
            btree_map::Entry::Occupied(counted) => counted.into_mut(),
            btree_map::Entry::Vacant(uncounted) => {
                uncounted.insert(counts_of(&transaction, &module)?)
            }
        };
        mod_counts.documents += i64::from(value.is_some()) - i64::from(shown(&ours).is_some());
        mod_counts.bytes += merged_text.len() as i64 - stored.map_or(0, |s| s.len()) as i64;
        mod_counts.changes += 1;
        transaction
            .execute(
                "INSERT INTO documents (mod, collection, id, stamped, value, changed, who, ms, dirty)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1)
                 ON CONFLICT (mod, collection, id) DO UPDATE
                 SET stamped = excluded.stamped, value = excluded.value,
                     changed = excluded.changed, who = excluded.who, ms = excluded.ms, dirty = 1",
                params![
                    module,
                    collection,
                    id,
                    merged_text,
                    value,
                    mod_counts.changes,
                    who,
                    ms
                ],
            )
            .map_err(failed)?;
    }
    for (module, mod_counts) in &counts {
        save_counts(&transaction, module, mod_counts)?;
    }
    let (ms, n) = (loose.clock.ms, loose.clock.n);
    if (ms, n) > (target.clock.ms, target.clock.n) {
        target.clock = Clock { ms, n };
    }
    save_clock(&transaction, target.clock)?;
    transaction.commit().map_err(failed)?;
    let cleared = loose.connection.transaction().map_err(failed)?;
    cleared
        .execute_batch(
            "DELETE FROM documents; DELETE FROM mods; DELETE FROM history; DELETE FROM purging;
             DELETE FROM namings; DELETE FROM unopened;",
        )
        .map_err(failed)?;
    cleared.commit().map_err(failed)
}

pub(super) fn failed(error: rusqlite::Error) -> CoreError {
    CoreError::from(format!("the mods' data could not be reached: {error}"))
}

fn open(path: &Path, account: Option<String>) -> rusqlite::Result<Open> {
    let _ = sikemux_process::files::private_database(path);
    let connection = Connection::open(path)?;
    connection.busy_timeout(Duration::from_secs(3))?;
    connection.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA journal_size_limit = 16777216;
         CREATE TABLE IF NOT EXISTS documents (
             mod TEXT NOT NULL,
             collection TEXT NOT NULL,
             id TEXT NOT NULL,
             stamped TEXT NOT NULL,
             value TEXT,
             changed INTEGER NOT NULL,
             who TEXT NOT NULL,
             ms INTEGER NOT NULL,
             revision INTEGER NOT NULL DEFAULT 0,
             generation INTEGER NOT NULL DEFAULT 0,
             dirty INTEGER NOT NULL DEFAULT 0,
             sid TEXT,
             PRIMARY KEY (mod, collection, id)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS documents_by_sid ON documents (mod, sid);
         CREATE INDEX IF NOT EXISTS documents_to_push ON documents (dirty) WHERE dirty = 1;
         CREATE INDEX IF NOT EXISTS documents_to_reseal ON documents (generation)
             WHERE dirty = 0 AND revision > 0;
         CREATE INDEX IF NOT EXISTS documents_badges ON documents (collection, id)
             WHERE collection = '.mod' AND id = 'badge' AND value IS NOT NULL;
         CREATE TABLE IF NOT EXISTS mods (
             mod TEXT PRIMARY KEY,
             changes INTEGER NOT NULL,
             documents INTEGER NOT NULL,
             bytes INTEGER NOT NULL
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS history (
             mod TEXT NOT NULL,
             version INTEGER NOT NULL,
             collection TEXT NOT NULL,
             id TEXT NOT NULL,
             who TEXT NOT NULL,
             ms INTEGER NOT NULL,
             was TEXT NOT NULL,
             existed INTEGER NOT NULL,
             batch INTEGER NOT NULL,
             PRIMARY KEY (mod, version)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS history_of_document ON history (mod, collection, id);
         CREATE INDEX IF NOT EXISTS history_of_batch ON history (mod, batch);
         CREATE TABLE IF NOT EXISTS clock (
             one INTEGER PRIMARY KEY CHECK (one = 0),
             ms INTEGER NOT NULL,
             n INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS synced (
             one INTEGER PRIMARY KEY CHECK (one = 0),
             seq INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS namings (
             mod TEXT PRIMARY KEY,
             key TEXT NOT NULL,
             revision INTEGER NOT NULL,
             generation INTEGER NOT NULL
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS unopened (
             mod TEXT NOT NULL,
             sid TEXT NOT NULL,
             generation INTEGER NOT NULL,
             revision INTEGER NOT NULL,
             sealed TEXT NOT NULL,
             PRIMARY KEY (mod, sid)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS purging (mod TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS folders (
             mod TEXT PRIMARY KEY,
             matched TEXT,
             own INTEGER NOT NULL DEFAULT 0,
             note TEXT,
             seen TEXT
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS file_uploads (
             mod TEXT NOT NULL,
             hash TEXT NOT NULL,
             path TEXT NOT NULL,
             PRIMARY KEY (mod, hash)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS file_drops (
             mod TEXT NOT NULL,
             hash TEXT NOT NULL,
             text INTEGER NOT NULL,
             after INTEGER NOT NULL,
             PRIMARY KEY (mod, hash)
         ) WITHOUT ROWID;",
    )?;
    let clock = connection
        .query_row("SELECT ms, n FROM clock", [], |row| {
            Ok(Clock {
                ms: row.get::<_, i64>(0)? as u64,
                n: row.get(1)?,
            })
        })
        .optional()?
        .unwrap_or_default();
    Ok(Open {
        connection,
        clock,
        account,
    })
}

/// What the mod's counts were before a list of writes, and what they come to.
#[derive(Default)]
pub(super) struct Counts {
    pub(super) changes: i64,
    pub(super) documents: i64,
    pub(super) bytes: i64,
}

pub(super) fn counts_of(transaction: &Connection, id: &str) -> CoreResult<Counts> {
    Ok(transaction
        .query_row(
            "SELECT changes, documents, bytes FROM mods WHERE mod = ?1",
            params![id],
            |row| {
                Ok(Counts {
                    changes: row.get(0)?,
                    documents: row.get(1)?,
                    bytes: row.get(2)?,
                })
            },
        )
        .optional()
        .map_err(failed)?
        .unwrap_or_default())
}

/// Keeps `counts` for the mod `id` and trims its history to what it keeps.
pub(super) fn save_counts(transaction: &Connection, id: &str, counts: &Counts) -> CoreResult<()> {
    transaction
        .execute(
            "INSERT INTO mods (mod, changes, documents, bytes) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (mod) DO UPDATE
             SET changes = excluded.changes, documents = excluded.documents, bytes = excluded.bytes",
            params![id, counts.changes, counts.documents, counts.bytes],
        )
        .map_err(failed)?;
    transaction
        .execute(
            "DELETE FROM history WHERE mod = ?1 AND (ms < ?2 OR version IN (
                 SELECT version FROM (
                     SELECT version,
                         ROW_NUMBER() OVER (ORDER BY version DESC) AS place,
                         SUM(LENGTH(was)) OVER (ORDER BY version DESC) AS bytes
                     FROM history WHERE mod = ?1
                 ) WHERE place > ?3 OR bytes > ?4
             ))",
            params![
                id,
                epoch_ms().saturating_sub(HISTORY_MS) as i64,
                HISTORY_VERSIONS,
                HISTORY_BYTES
            ],
        )
        .map_err(failed)?;
    Ok(())
}

pub(super) fn save_clock(transaction: &Connection, clock: Clock) -> CoreResult<()> {
    transaction
        .execute(
            "INSERT INTO clock (one, ms, n) VALUES (0, ?1, ?2)
             ON CONFLICT (one) DO UPDATE SET ms = excluded.ms, n = excluded.n",
            params![clock.ms as i64, clock.n],
        )
        .map_err(failed)?;
    Ok(())
}

/// Keeps one change to a document in the mod's history: the fields it changed as they were.
pub(super) fn keep_version(
    transaction: &Connection,
    (id, version, batch): (&str, i64, i64),
    (collection, document): (&str, &str),
    (by, ms): (&str, u64),
    was: Map<String, Value>,
    existed: bool,
) -> CoreResult<()> {
    transaction
        .execute(
            "INSERT INTO history (mod, version, collection, id, who, ms, was, existed, batch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                version,
                collection,
                document,
                by,
                ms as i64,
                Value::Object(was).to_string(),
                existed,
                batch
            ],
        )
        .map_err(failed)?;
    Ok(())
}

impl Store {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            dir: data_dir.map(Path::to_path_buf),
            core: OnceLock::new(),
            open: Mutex::new(None),
        }
    }

    /// Follows the account `core` is signed in to from now on.
    pub(super) fn attach(&self, core: &Arc<Core>) {
        let _ = self.core.set(Arc::downgrade(core));
    }

    /// The account whose copy is read and written now.
    pub(super) fn account(&self) -> Option<String> {
        self.core
            .get()?
            .upgrade()?
            .servers()
            .primary_for_cloud_only("personal_mods_data")
            .remote
            .owner()
    }

    pub(super) fn with<T>(&self, work: impl FnOnce(&mut Open) -> CoreResult<T>) -> CoreResult<T> {
        let dir = (self.dir.as_ref())
            .ok_or_else(|| CoreError::from("this host keeps no data for mods"))?;
        let account = self.account();
        let mut cache = self.open.locked();
        if cache.as_ref().map(|open| &open.account) != Some(&account) {
            *cache = None;
            let mut opened =
                open(&path_of(dir, account.as_deref()), account.clone()).map_err(failed)?;
            if account.is_some() {
                take_loose(&mut opened, &path_of(dir, None))?;
            }
            *cache = Some(opened);
        }
        match cache.as_mut() {
            Some(open) => work(open),
            None => Err("the mods' data could not be opened".into()),
        }
    }

    /// The document `document`, with who changed it last, when it holds anything.
    pub(crate) fn one(
        &self,
        id: &str,
        collection: &str,
        document: &str,
        names: Names<'_>,
    ) -> CoreResult<Option<Listed>> {
        self.with(|open| {
            let found: Option<(String, String, i64)> = open
                .connection
                .query_row(
                    "SELECT value, who, ms FROM documents
                     WHERE mod = ?1 AND collection = ?2 AND id = ?3 AND value IS NOT NULL",
                    params![id, collection, document],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(failed)?;
            let Some((text, by, ms)) = found else {
                return Ok(None);
            };
            Ok(Some(Listed {
                id: document.to_owned(),
                doc: sikemux_base::json::from_str(&text)?,
                name: names(&by),
                by,
                at: ms as u64,
            }))
        })
    }

    /// The documents of `collection` in the order of their ids, after the id `after`, at most
    /// `limit` of them.
    pub(crate) fn list(
        &self,
        id: &str,
        collection: &str,
        after: Option<&str>,
        limit: Option<usize>,
        names: Names<'_>,
    ) -> CoreResult<Vec<Listed>> {
        self.with(|open| {
            let mut statement = open
                .connection
                .prepare_cached(
                    "SELECT id, value, who, ms FROM documents
                     WHERE mod = ?1 AND collection = ?2 AND value IS NOT NULL AND id > ?3
                     ORDER BY id LIMIT ?4",
                )
                .map_err(failed)?;
            let limit = limit.map_or(-1, |limit| limit as i64);
            let rows = statement
                .query_map(params![id, collection, after.unwrap_or(""), limit], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                })
                .map_err(failed)?;
            let mut known: BTreeMap<String, Option<String>> = BTreeMap::new();
            let mut listed = Vec::new();
            for row in rows {
                let (document, text, by, ms) = row.map_err(failed)?;
                let name = known
                    .entry(by.clone())
                    .or_insert_with(|| names(&by))
                    .clone();
                listed.push(Listed {
                    id: document,
                    doc: sikemux_base::json::from_str(&text)?,
                    by,
                    name,
                    at: ms as u64,
                });
            }
            Ok(listed)
        })
    }

    /// How many documents each collection of the mod `id` holds.
    pub(crate) fn counts(&self, id: &str) -> CoreResult<BTreeMap<String, u64>> {
        self.with(|open| {
            let mut statement = open
                .connection
                .prepare_cached(
                    "SELECT collection, COUNT(*) FROM documents
                     WHERE mod = ?1 AND value IS NOT NULL AND collection NOT LIKE '.%'
                     GROUP BY collection",
                )
                .map_err(failed)?;
            let rows = statement
                .query_map(params![id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
                })
                .map_err(failed)?;
            rows.collect::<rusqlite::Result<_>>().map_err(failed)
        })
    }

    /// Makes every write of `writes` to the mod `id` in one transaction, or none when one fails,
    /// and answers what each document reads as after it, or None where nothing was there to
    /// remove.
    pub(crate) fn write(
        &self,
        id: &str,
        writes: Vec<Write>,
        _schemas: &BTreeMap<String, Value>,
        (host, by): (&str, &str),
    ) -> CoreResult<Vec<Option<Value>>> {
        self.with(|open| {
            let transaction = open
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(failed)?;
            let mut counts = counts_of(&transaction, id)?;
            let mut done = Vec::with_capacity(writes.len());
            let batch = counts.changes + 1;
            for write in writes {
                let stamp = {
                    let clock = open.clock.tick(epoch_ms());
                    Stamp {
                        ms: clock.ms,
                        n: clock.n,
                        host: host.to_owned(),
                        by: by.to_owned(),
                    }
                };
                done.push(write_one(
                    &transaction,
                    (id, batch),
                    write,
                    &stamp,
                    &mut counts,
                )?);
            }
            save_counts(&transaction, id, &counts)?;
            save_clock(&transaction, open.clock)?;
            transaction.commit().map_err(failed)?;
            Ok(done)
        })
    }
}

/// Forgets every document of the mod `id`, their history and what this host knows of the
/// account's copy of them.
pub(super) fn forget(transaction: &Connection, id: &str) -> CoreResult<()> {
    for table in [
        "documents",
        "mods",
        "history",
        "namings",
        "unopened",
        "folders",
        "file_uploads",
        "file_drops",
    ] {
        transaction
            .execute(&format!("DELETE FROM {table} WHERE mod = ?1"), params![id])
            .map_err(failed)?;
    }
    Ok(())
}

/// Writes one document within `transaction`, keeping `counts` and a version in the history.
fn write_one(
    transaction: &rusqlite::Transaction<'_>,
    (id, batch): (&str, i64),
    Write {
        collection,
        id: document,
        change,
    }: Write,
    stamp: &Stamp,
    counts: &mut Counts,
) -> CoreResult<Option<Value>> {
    let stored: Option<(String, Option<String>)> = transaction
        .query_row(
            "SELECT stamped, value FROM documents
             WHERE mod = ?1 AND collection = ?2 AND id = ?3",
            params![id, collection, document],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(failed)?;
    if stored.is_none() && matches!(change, Change::Remove) {
        return Ok(None);
    }
    let (stored, old_size) = match &stored {
        Some((stamped, _)) => (sikemux_base::json::from_str(stamped)?, stamped.len()),
        None => (Document::default(), 0),
    };
    let before = shown(&stored);
    let was: Map<String, Value> = change
        .touches(before.as_ref())
        .into_iter()
        .map(|name| {
            let old = before
                .as_ref()
                .and_then(|fields| fields.get(&name))
                .cloned();
            (name, old.unwrap_or(Value::Null))
        })
        .collect();
    let merged = merge(stored.clone(), change.stamped(&stored, stamp));
    let value = shown(&merged).map(Value::Object);
    let text = value.as_ref().map(Value::to_string);
    let stamped = serde_json::to_string(&merged)?;
    let size = stamped.len();
    if size > MAX_DOCUMENT_BYTES && size > old_size {
        return Err(format!(
            "{collection}/{document}: a mod's document, with the record of its changes, holds at most 60 KiB and this one would be {} KiB; split it into more documents, or set it whole to drop the record of fields taken out",
            size.div_ceil(1024)
        )
        .into());
    }
    let was_shown = before.is_some();
    counts.documents += i64::from(text.is_some()) - i64::from(was_shown);
    counts.bytes += size as i64 - old_size as i64;
    if text.is_some() && !was_shown && counts.documents > MAX_DOCUMENTS {
        return Err("a mod keeps at most 10,000 documents; remove some before adding more".into());
    }
    if size > old_size && counts.bytes > MAX_MOD_BYTES {
        return Err("a mod keeps at most 16 MiB of data, with the record of its changes; remove some before adding more".into());
    }
    counts.changes += 1;
    transaction
        .execute(
            "INSERT INTO documents (mod, collection, id, stamped, value, changed, who, ms, dirty)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1)
             ON CONFLICT (mod, collection, id) DO UPDATE
             SET stamped = excluded.stamped, value = excluded.value, changed = excluded.changed,
                 who = excluded.who, ms = excluded.ms, dirty = 1",
            params![
                id,
                collection,
                document,
                stamped,
                text,
                counts.changes,
                stamp.by,
                stamp.ms as i64
            ],
        )
        .map_err(failed)?;
    keep_version(
        transaction,
        (id, counts.changes, batch),
        (&collection, &document),
        (&stamp.by, stamp.ms),
        was,
        was_shown,
    )?;
    Ok(Some(value.unwrap_or(Value::Null)))
}

/// Whether `name` can name a collection or a document: 1 to 64 letters, digits, dashes,
/// underscores or dots, not starting with a dot.
pub(crate) fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(crate) fn host_key(core: &Core) -> CoreResult<String> {
    core.servers()
        .primary_for_cloud_only("personal_mods_sync")
        .remote
        .core_id()
        .ok_or_else(|| CoreError::from("this host's key has not loaded yet; try again"))
}
