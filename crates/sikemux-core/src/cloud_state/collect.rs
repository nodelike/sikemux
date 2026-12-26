//! Gathers the search manifest's records from what a core keeps in its data folder.

use std::io::BufRead;
use std::path::Path;
use std::sync::LazyLock;

use regex::bytes::Regex;

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use sikemux_fold::ChatEventKind;

use super::archive::{open, parse_line};
use super::manifest::{Record, RecordKind};
use super::redact::Redactor;

/// Enough of a prompt or memory to find it by, keeping the manifest small.
const MAX_TEXT: usize = 2_000;

static PROMPT: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new("\"prompt\"").expect("prompt pattern")
});

fn record(redactor: &Redactor, kind: RecordKind, id: String, title: &str, text: &str) -> Record {
    let cut = |text: &str| {
        let clean = redactor.text(text);
        let end = clean.floor_char_boundary(MAX_TEXT);
        clean.get(..end).unwrap_or_default().to_owned()
    };
    Record {
        kind,
        id,
        title: cut(title),
        text: cut(text),
        project: String::new(),
        at: 0,
    }
}

/// The person's own prompts in one chat's history, for adding a chat that changed.
pub fn prompt_records(log: &Path, redactor: &Redactor) -> std::io::Result<Vec<Record>> {
    let chat = log
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let chat = chat.strip_suffix(".zst").unwrap_or(chat);
    let chat = chat.strip_suffix(".jsonl").unwrap_or(chat);
    let mut records = Vec::new();
    for line in open(log)?.split(b'\n') {
        let line = line?;
        // Most lines are streamed output, not worth parsing.
        if !PROMPT.is_match(&line) {
            continue;
        }
        let Some(event) = parse_line(&line).filter(|event| event.kind == ChatEventKind::Prompt)
        else {
            continue;
        };
        // Other agents' messages and Sikemux's own notes are prompts too.
        if event.payload.get("person") != Some(&Value::Bool(true)) {
            continue;
        }
        let Some(text) = event.payload.get("text").and_then(Value::as_str) else {
            continue;
        };
        let at = event.payload.get("at").and_then(Value::as_i64).unwrap_or(0);
        // Named by when it was sent, which trimming the log's start leaves alone.
        let id = format!("{chat}:{at}");
        records.push(Record {
            at,
            ..record(redactor, RecordKind::Prompt, id, "", text)
        });
    }
    Ok(records)
}

fn rows(
    file: &Path,
    query: &str,
    mut each: impl FnMut(&rusqlite::Row) -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    if !file.is_file() {
        return Ok(());
    }
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut statement = db.prepare(query)?;
    let mut found = statement.query([])?;
    while let Some(row) = found.next()? {
        each(row)?;
    }
    Ok(())
}

/// Everything findable now. Stores a host does not have are left out.
pub fn collect(data_dir: &Path, redactor: &Redactor) -> Result<Vec<Record>, String> {
    let mut records = Vec::new();
    let failed =
        |what: &str, error: &dyn std::fmt::Display| format!("could not read {what}: {error}");

    rows(
        &data_dir.join("sessions.sqlite3"),
        "SELECT agent || ':' || id, coalesce(title, ''), coalesce(cwd, ''), modified_ns / 1000000
         FROM sessions WHERE id IS NOT NULL ORDER BY modified_ns",
        |row| {
            let title: String = row.get(1)?;
            records.push(Record {
                project: row.get(2)?,
                at: row.get(3)?,
                ..record(redactor, RecordKind::Session, row.get(0)?, &title, "")
            });
            Ok(())
        },
    )
    .map_err(|error| failed("sessions", &error))?;

    rows(
        &data_dir.join("pages.sqlite3"),
        "SELECT id, title, project, at, name FROM pages",
        |row| {
            let (title, name): (String, String) = (row.get(1)?, row.get(4)?);
            records.push(Record {
                project: row.get(2)?,
                at: row.get(3)?,
                ..record(redactor, RecordKind::Artifact, row.get(0)?, &title, &name)
            });
            Ok(())
        },
    )
    .map_err(|error| failed("artifacts", &error))?;

    rows(
        &data_dir.join("memory.sqlite3"),
        "SELECT key, kind, id, nth, body, coalesce(updated_at_ms, 0) FROM entries
         WHERE deleted_at_ms IS NULL",
        |row| {
            let (key, kind): (String, String) = (row.get(0)?, row.get(1)?);
            let (id, nth): (i64, i64) = (row.get(2)?, row.get(3)?);
            let body: String = row.get(4)?;
            let body: Value = serde_json::from_str(&body).unwrap_or_default();
            // Held back from anyone the space is shared with.
            if body.get("sensitive").and_then(Value::as_bool) == Some(true) {
                return Ok(());
            }
            let said: Vec<&str> = ["text", "why", "action", "kind"]
                .iter()
                .filter_map(|field| body.get(field)?.as_str())
                .collect();
            let id = format!("{key}/{kind}/{id}/{nth}");
            records.push(Record {
                project: key,
                at: row.get(5)?,
                ..record(redactor, RecordKind::Memory, id, &kind, &said.join("\n"))
            });
            Ok(())
        },
    )
    .map_err(|error| failed("memory", &error))?;

    if let Ok(bytes) = std::fs::read(data_dir.join("workspace.json")) {
        let workspace: Value =
            serde_json::from_slice(&bytes).map_err(|error| failed("the workspace", &error))?;
        let spaces = workspace.get("spaces").and_then(Value::as_array);
        for space in spaces.into_iter().flatten() {
            let said = |field| space.get(field).and_then(Value::as_str);
            if let (Some(id), Some(name)) = (said("id"), said("name")) {
                records.push(record(redactor, RecordKind::Space, id.to_owned(), name, ""));
            }
        }
    }

    if let Ok(logs) = std::fs::read_dir(data_dir.join("chat-history")) {
        for log in logs.flatten() {
            let path = log.path();
            let name = path.to_string_lossy();
            if name.ends_with(".jsonl") || name.ends_with(".jsonl.zst") {
                records.extend(
                    prompt_records(&path, redactor)
                        .map_err(|error| failed("a chat's history", &error))?,
                );
            }
        }
    }
    Ok(records)
}
