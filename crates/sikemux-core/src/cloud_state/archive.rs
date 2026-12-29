//! A chat's history folded for the cloud: the same [`ChatEvent`]s, with streamed pieces joined,
//! repeats and noise gone, long output cut and media moved out. The history on disk is only read.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;

use aws_lc_rs::hmac;
use base64::Engine as _;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sikemux_fold::{ChatEvent, ChatEventKind};

use super::diff::unified;
use super::redact::Redactor;

pub const TOOL_OUTPUT_CAP: usize = 32 * 1024;
pub const EPHEMERAL_TTL_DAYS: u32 = 14;
const ZSTD_LEVEL: i32 = 9;
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
const ARGS: &str = "args";
const RAW_INPUT: &str = "rawInput";
const RAW_OUTPUT: &str = "rawOutput";
/// A later update of a call that says one of these again adds nothing.
const REPEATABLE: [&str; 8] = [
    "title",
    "name",
    "kind",
    "locations",
    "content",
    RAW_INPUT,
    RAW_OUTPUT,
    ARGS,
];

/// Media taken out of the archive, named so that the server learns nothing from the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveBlob {
    pub id: String,
    pub sha256: String,
    pub mime: String,
    pub len: usize,
    /// A screenshot a tool took: it stays on the host and never reaches the permanent archive.
    pub local_only: bool,
    /// The bytes to upload; empty when `local_only`.
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArchiveStats {
    pub input_bytes: u64,
    pub input_events: u64,
    /// Lines that hold no event, such as one torn by a crash.
    pub skipped_lines: u64,
    pub output_events: u64,
    pub output_bytes: u64,
    pub truncated: u64,
}

pub struct Archive {
    /// zstd-compressed JSONL, one [`ChatEvent`] a line.
    pub bytes: Vec<u8>,
    pub blobs: Vec<ArchiveBlob>,
    pub stats: ArchiveStats,
}

#[derive(Default)]
struct Call {
    name: String,
    kind: String,
    has_content: bool,
    said: HashMap<&'static str, [u8; 32]>,
}

struct Folder<'a> {
    naming: hmac::Key,
    redactor: &'a Redactor,
    calls: HashMap<String, Call>,
    blobs: BTreeMap<String, ArchiveBlob>,
    /// The newest event, held while more streamed text may join it.
    pending: Option<ChatEvent>,
    out: zstd::stream::write::Encoder<'static, Vec<u8>>,
    stats: ArchiveStats,
}

/// Folds a `.jsonl` or `.jsonl.zst` history log.
pub fn fold_log(path: &Path, naming_key: &[u8], redactor: &Redactor) -> io::Result<Archive> {
    fold_reader(open(path)?, naming_key, redactor)
}

pub(super) fn open(path: &Path) -> io::Result<Box<dyn BufRead>> {
    let mut file = BufReader::new(File::open(path)?);
    Ok(if file.fill_buf()?.starts_with(&ZSTD_MAGIC) {
        Box::new(BufReader::new(zstd::stream::read::Decoder::with_buffer(
            file,
        )?))
    } else {
        Box::new(file)
    })
}

/// A history line, or a bare event.
pub(super) fn parse_line(line: &[u8]) -> Option<ChatEvent> {
    let mut value: Value = serde_json::from_slice(line).ok()?;
    if let Some(event) = value.get_mut("event") {
        value = event.take();
    }
    serde_json::from_value(value).ok()
}

pub fn fold_reader(
    mut reader: impl BufRead,
    naming_key: &[u8],
    redactor: &Redactor,
) -> io::Result<Archive> {
    let mut folder = Folder {
        naming: hmac::Key::new(hmac::HMAC_SHA256, naming_key),
        redactor,
        calls: HashMap::new(),
        blobs: BTreeMap::new(),
        pending: None,
        out: zstd::stream::write::Encoder::new(Vec::new(), ZSTD_LEVEL)?,
        stats: ArchiveStats::default(),
    };
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        folder.stats.input_bytes += read as u64;
        match parse_line(&line) {
            Some(event) => folder.take(event)?,
            None => folder.stats.skipped_lines += 1,
        }
    }
    folder.flush()?;
    Ok(Archive {
        bytes: folder.out.finish()?,
        blobs: folder.blobs.into_values().collect(),
        stats: folder.stats,
    })
}

pub fn read_archive(bytes: &[u8]) -> io::Result<Vec<ChatEvent>> {
    let mut text = String::new();
    zstd::stream::read::Decoder::new(bytes)?.read_to_string(&mut text)?;
    text.lines()
        .map(|line| sikemux_base::json::from_str(line).map_err(io::Error::from))
        .collect()
}

fn update_kind(event: &ChatEvent) -> Option<&str> {
    (event.kind == ChatEventKind::SessionUpdate)
        .then(|| event.payload.pointer("/update/sessionUpdate")?.as_str())
        .flatten()
}

/// Whether `next` is more of the text `held` streams.
fn continues(held: &ChatEvent, next: &ChatEvent) -> bool {
    let Some(kind @ ("agent_message_chunk" | "agent_thought_chunk")) = update_kind(held) else {
        return false;
    };
    update_kind(next) == Some(kind)
        && [
            "/sessionId",
            "/update/messageId",
            "/update/subagentSessionId",
            "/update/_meta",
        ]
        .iter()
        .all(|at| held.payload.pointer(at) == next.payload.pointer(at))
        && [held, next]
            .iter()
            .all(|event| event.payload.pointer("/update/content/type") == Some(&json!("text")))
}

impl Folder<'_> {
    fn take(&mut self, mut event: ChatEvent) -> io::Result<()> {
        self.stats.input_events += 1;
        match update_kind(&event) {
            Some("usage_update" | "available_commands_update") => return Ok(()),
            Some("tool_call" | "tool_call_update") => self.note_call(&event),
            _ => {}
        }
        self.externalize(&mut event);
        if let Some(held) = self.pending.as_mut().filter(|held| continues(held, &event)) {
            let more = event.payload.pointer("/update/content/text");
            if let (Some(Value::String(text)), Some(more)) = (
                held.payload.pointer_mut("/update/content/text"),
                more.and_then(Value::as_str),
            ) {
                text.push_str(more);
            }
            let until = event
                .payload
                .get("until")
                .or_else(|| event.payload.get("at"));
            if let (Some(payload), Some(until)) = (held.payload.as_object_mut(), until) {
                payload.insert("until".into(), until.clone());
            }
            return Ok(());
        }
        self.flush()?;
        self.pending = Some(event);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        let Some(mut event) = self.pending.take() else {
            return Ok(());
        };
        if matches!(update_kind(&event), Some("tool_call" | "tool_call_update")) {
            self.compact(&mut event.payload);
        }
        self.redactor.value(&mut event.payload);
        if matches!(update_kind(&event), Some("tool_call" | "tool_call_update")) {
            self.shorten(&mut event.payload);
        }
        let mut line = serde_json::to_vec(&event)?;
        line.push(b'\n');
        self.stats.output_events += 1;
        self.stats.output_bytes += line.len() as u64;
        self.out.write_all(&line)
    }

    fn note_call(&mut self, event: &ChatEvent) {
        let Some(update) = event.payload.get("update") else {
            return;
        };
        let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
            return;
        };
        let call = self.calls.entry(id.to_owned()).or_default();
        for (field, into) in [("name", &mut call.name), ("kind", &mut call.kind)] {
            if let Some(said) = update.get(field).and_then(Value::as_str) {
                said.clone_into(into);
            }
        }
    }

    /// Moves inline media out to blobs, leaving a reference where it was.
    fn externalize(&mut self, event: &mut ChatEvent) {
        let screenshot = (event.payload.pointer("/update/toolCallId"))
            .and_then(Value::as_str)
            .and_then(|id| self.calls.get(id))
            .is_some_and(takes_screenshots);
        let Some(content) = event.payload.pointer_mut("/update/content") else {
            return;
        };
        let blocks = match content {
            Value::Array(blocks) => blocks.iter_mut().collect(),
            block => vec![block],
        };
        for block in blocks {
            let inner = match block.get("content") {
                Some(_) => block.get_mut("content"),
                None => Some(block),
            };
            let Some(inner) = inner.and_then(Value::as_object_mut) else {
                continue;
            };
            let Some(Ok(bytes)) = (inner.get("data").and_then(Value::as_str))
                .map(|data| base64::engine::general_purpose::STANDARD.decode(data))
            else {
                continue;
            };
            let mime = (inner.get("mimeType").and_then(Value::as_str))
                .unwrap_or("application/octet-stream")
                .to_owned();
            let digest = Sha256::digest(&bytes);
            let sha256 = hex::encode(digest);
            let id = hex::encode(hmac::sign(&self.naming, digest.as_slice()).as_ref());
            let local_only = screenshot && mime.starts_with("image/");
            inner.remove("data");
            inner.insert("blob".into(), json!(id));
            inner.insert("bytes".into(), json!(bytes.len()));
            if local_only {
                inner.insert("localOnly".into(), json!(true));
                inner.insert("ttlDays".into(), json!(EPHEMERAL_TTL_DAYS));
                inner.insert("sha256".into(), json!(sha256));
            }
            let blob = self.blobs.entry(id.clone()).or_insert_with(|| ArchiveBlob {
                id,
                sha256,
                mime,
                len: bytes.len(),
                local_only: true,
                data: Vec::new(),
            });
            // The same bytes attached by the person are kept, however else they were seen.
            if !local_only && blob.local_only {
                blob.local_only = false;
                blob.data = bytes;
            }
        }
    }

    fn compact(&mut self, payload: &mut Value) {
        let Some(update) = payload.get_mut("update").and_then(Value::as_object_mut) else {
            return;
        };
        let Some(id) = (update.get("toolCallId").and_then(Value::as_str)).map(str::to_owned) else {
            return;
        };
        let call = self.calls.entry(id).or_default();

        if let Some(Value::Array(blocks)) = update.get("content") {
            call.has_content |= !blocks.is_empty();
        }
        if update
            .get(ARGS)
            .is_some_and(|args| update.get(RAW_INPUT) == Some(args))
        {
            update.remove(ARGS);
        }

        if call.has_content {
            let exit_code = (update.get(RAW_OUTPUT)).and_then(|raw| raw.get("exit_code").cloned());
            match exit_code {
                Some(code) => {
                    update.insert(RAW_OUTPUT.into(), json!({ "exit_code": code }));
                }
                None => {
                    update.shift_remove(RAW_OUTPUT);
                }
            }
        }

        for field in REPEATABLE {
            let Some(value) = update.get(field) else {
                continue;
            };
            let digest: [u8; 32] = Sha256::digest(value.to_string().as_bytes()).into();
            if call.said.insert(field, digest) == Some(digest) {
                update.shift_remove(field);
            }
        }
    }

    /// Turns diffs compact and cuts long text, after scrubbing so that no secret is split.
    fn shorten(&mut self, payload: &mut Value) {
        let Some(update) = payload.get_mut("update").and_then(Value::as_object_mut) else {
            return;
        };
        let mut replaced = Vec::new();
        if let Some(Value::Array(blocks)) = update.get_mut("content") {
            for block in blocks.iter_mut().filter_map(Value::as_object_mut) {
                compact_diff(block, &mut replaced);
            }
        }
        for field in [RAW_INPUT, ARGS] {
            if let Some(Value::Object(input)) = update.get_mut(field) {
                input.retain(|_, value| {
                    !value.as_str().is_some_and(|text| {
                        !text.is_empty() && replaced.iter().any(|old| old == text)
                    })
                });
            }
        }
        cap_fields(update, &mut self.stats.truncated);
    }
}

/// Tools whose pictures are a look at the screen or a file, which the host can show again.
fn takes_screenshots(call: &Call) -> bool {
    let name = call.name.rsplit("__").next().unwrap_or_default();
    let name = name.to_ascii_lowercase();
    call.kind == "read"
        || [
            "read",
            "view",
            "screenshot",
            "preview",
            "browser",
            "page",
            "sim",
            "desktop",
            "computer",
        ]
        .iter()
        .any(|word| name.split(['_', '-', ' ']).any(|part| part == *word))
}

/// Swaps a diff block's two whole texts for their unified diff, noting the texts taken.
fn compact_diff(block: &mut Map<String, Value>, taken: &mut Vec<String>) {
    if block.get("type").and_then(Value::as_str) != Some("diff")
        || !block.get("newText").is_some_and(Value::is_string)
    {
        return;
    }
    let mut take = |field| match block.shift_remove(field) {
        Some(Value::String(text)) => text,
        _ => String::new(),
    };
    let old = take("oldText");
    let new = take("newText");
    block.insert("unifiedDiff".into(), Value::String(unified(&old, &new)));
    taken.extend([old, new]);
}

struct Cut {
    bytes: usize,
    sha256: String,
}

/// Keeps the start and the end of an over-long text, where errors usually are.
fn cut(text: &mut String) -> Option<Cut> {
    if text.len() <= TOOL_OUTPUT_CAP {
        return None;
    }
    let whole = Cut {
        bytes: text.len(),
        sha256: hex::encode(Sha256::digest(text.as_bytes())),
    };
    const GAP: &str = "\n…\n";
    let half = (TOOL_OUTPUT_CAP - GAP.len()) / 2;
    let head = text.floor_char_boundary(half);
    let tail = text.ceil_char_boundary(text.len() - half);
    text.replace_range(head..tail, GAP);
    Some(whole)
}

/// Cuts every long text under `fields`, marking the object that held it.
fn cap_fields(fields: &mut Map<String, Value>, truncated: &mut u64) {
    let mut cuts = Vec::new();
    for (key, value) in fields.iter_mut() {
        if let Some(cut) = cap(value, truncated) {
            cuts.push((key.clone(), cut));
        }
    }
    for (key, cut) in cuts {
        *truncated += 1;
        let suffix = if fields.contains_key("truncated") {
            format!("_{key}")
        } else {
            String::new()
        };
        fields.insert("truncated".into(), json!(true));
        fields.insert(format!("original_bytes{suffix}"), json!(cut.bytes));
        fields.insert(format!("sha256{suffix}"), json!(cut.sha256));
    }
}

/// Answers the cut of a bare text, for the object around it to record.
fn cap(value: &mut Value, truncated: &mut u64) -> Option<Cut> {
    match value {
        Value::String(text) => cut(text),
        Value::Array(items) => items
            .iter_mut()
            .filter_map(|item| cap(item, truncated))
            .reduce(|first, _| first),
        Value::Object(fields) => {
            cap_fields(fields, truncated);
            None
        }
        _ => None,
    }
}
