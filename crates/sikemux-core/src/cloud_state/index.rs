//! A device's own full-text index over the manifest.

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::manifest::{Delta, Manifest, Record, RecordKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub kind: RecordKind,
    pub id: String,
    pub title: String,
    pub snippet: String,
    pub project: String,
    pub at: i64,
}

pub struct SearchIndex {
    db: Connection,
}

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS meta (version INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS docs (
        rowid INTEGER PRIMARY KEY, kind TEXT NOT NULL, id TEXT NOT NULL,
        title TEXT NOT NULL, text TEXT NOT NULL, project TEXT NOT NULL, at INTEGER NOT NULL,
        UNIQUE (kind, id));
    CREATE VIRTUAL TABLE IF NOT EXISTS docs_fts USING fts5(
        title, text, content = 'docs', content_rowid = 'rowid',
        tokenize = 'porter unicode61', prefix = '2 3');
    CREATE TRIGGER IF NOT EXISTS docs_in AFTER INSERT ON docs BEGIN
        INSERT INTO docs_fts (rowid, title, text) VALUES (new.rowid, new.title, new.text);
    END;
    CREATE TRIGGER IF NOT EXISTS docs_out AFTER DELETE ON docs BEGIN
        INSERT INTO docs_fts (docs_fts, rowid, title, text)
        VALUES ('delete', old.rowid, old.title, old.text);
    END;";

fn kind_name(kind: RecordKind) -> &'static str {
    match kind {
        RecordKind::Session => "session",
        RecordKind::Artifact => "artifact",
        RecordKind::Memory => "memory",
        RecordKind::Space => "space",
        RecordKind::Prompt => "prompt",
    }
}

fn kind_named(name: &str) -> RecordKind {
    match name {
        "session" => RecordKind::Session,
        "artifact" => RecordKind::Artifact,
        "memory" => RecordKind::Memory,
        "space" => RecordKind::Space,
        _ => RecordKind::Prompt,
    }
}

fn remove(tx: &Transaction, kind: RecordKind, id: &str) -> rusqlite::Result<()> {
    tx.prepare_cached("DELETE FROM docs WHERE kind = ?1 AND id = ?2")?
        .execute(params![kind_name(kind), id])?;
    Ok(())
}

fn put(tx: &Transaction, record: &Record) -> rusqlite::Result<()> {
    // Deleting first keeps the triggers in step, which a replacing insert would not.
    remove(tx, record.kind, &record.id)?;
    tx.prepare_cached(
        "INSERT INTO docs (kind, id, title, text, project, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        kind_name(record.kind),
        record.id,
        record.title,
        record.text,
        record.project,
        record.at
    ])?;
    Ok(())
}

fn set_version(tx: &Transaction, version: u64) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM meta", [])?;
    tx.execute("INSERT INTO meta VALUES (?1)", [version as i64])?;
    Ok(())
}

/// Every word must be found, the last one as it is still being typed.
fn matching(query: &str) -> Option<String> {
    let words: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| format!("\"{word}\""))
        .collect();
    // A lone letter matches nearly everything, so ranking it is all cost.
    let lone_letter = matches!(words.as_slice(), [word] if word.chars().count() == 3); // the letter and its quotes
    (!words.is_empty() && !lone_letter).then(|| format!("{}*", words.join(" ")))
}

impl SearchIndex {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        Self::with(Connection::open(path)?)
    }

    pub fn in_memory() -> rusqlite::Result<Self> {
        Self::with(Connection::open_in_memory()?)
    }

    fn with(db: Connection) -> rusqlite::Result<Self> {
        db.execute_batch(SCHEMA)?;
        Ok(Self { db })
    }

    pub fn version(&self) -> rusqlite::Result<Option<u64>> {
        self.db
            .query_row("SELECT version FROM meta", [], |row| row.get::<_, i64>(0))
            .optional()
            .map(|version| version.map(|version| version as u64))
    }

    /// Starts over from a whole manifest.
    pub fn load(&mut self, manifest: &Manifest) -> rusqlite::Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM docs", [])?;
        for record in manifest.records() {
            put(&tx, record)?;
        }
        set_version(&tx, manifest.version())?;
        tx.commit()
    }

    /// Answers false, changing nothing, when the delta does not follow what is indexed.
    pub fn apply(&mut self, delta: &Delta) -> rusqlite::Result<bool> {
        if self.version()? != Some(delta.from) {
            return Ok(false);
        }
        let tx = self.db.transaction()?;
        for (kind, id) in &delta.remove {
            remove(&tx, *kind, id)?;
        }
        for record in &delta.upsert {
            put(&tx, record)?;
        }
        set_version(&tx, delta.version)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn search(&self, query: &str, limit: usize) -> rusqlite::Result<Vec<Hit>> {
        let Some(matching) = matching(query) else {
            return Ok(Vec::new());
        };
        // Snippets are cut only for the rows kept, not for every match ranked.
        let mut statement = self.db.prepare_cached(
            "WITH best AS (
                SELECT rowid, rank FROM docs_fts
                WHERE docs_fts MATCH ?1 AND rank MATCH 'bm25(5.0, 1.0)'
                ORDER BY rank LIMIT ?2)
             SELECT d.kind, d.id, d.title, substr(d.text, 1, 160), d.project, d.at
             FROM best JOIN docs d ON d.rowid = best.rowid ORDER BY best.rank",
        )?;
        let hits = statement.query_map(params![matching, limit as i64], |row| {
            Ok(Hit {
                kind: kind_named(&row.get::<_, String>(0)?),
                id: row.get(1)?,
                title: row.get(2)?,
                snippet: row.get(3)?,
                project: row.get(4)?,
                at: row.get(5)?,
            })
        })?;
        hits.collect()
    }
}
