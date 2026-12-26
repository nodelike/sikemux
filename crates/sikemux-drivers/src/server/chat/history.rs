//! Everything a chat said, on disk, one event a line. The replay in memory
//! keeps only the newest part of a long chat; a phone that scrolls back past
//! it reads the rest from here, a page of whole turns at a time.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use sikemux_fold::{ChatEvent, ChatEventKind, UpdateKind};
use sikemux_process::files::{create_private, private_folder, private_options};

/// Past this the oldest half of the file goes, so a chat that never ends
/// cannot fill the disk. Its earliest turns are then out of reach.
pub const MAX_HISTORY_BYTES: u64 = 512 * 1024 * 1024;
const ZST_LEVEL: i32 = 3;

const GENESIS_HASH: &str = "genesis";

/// One line of the file: an event and where it stands, so a core that
/// starts after this one can read the file back.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line<E> {
    index: u64,
    /// The number of the last change the event made in the chat; 0 when written without one.
    #[serde(default)]
    seq: u64,
    starts_turn: bool,
    point: bool,
    event: E,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prev_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entry_hash: Option<String>,
}

/// One event yielded by [`History::recover_replay`]: either fully parsed, a pre-tail
/// non-standing content/tool event skipped without constructing a `serde_json::Value` DOM, or
/// a reset signal if mid-file truncation forces a full re-scan.
pub enum RecoveredStep {
    Event(Recovered),
    Skipped { index: u64, seq: u64 },
    Reset,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LineMetaOnly<'a> {
    index: u64,
    starts_turn: bool,
    point: bool,
    #[serde(default, borrow)]
    entry_hash: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreTailLine<'a> {
    index: u64,
    #[serde(default)]
    seq: u64,
    starts_turn: bool,
    point: bool,
    event: PreTailEvent,
    #[serde(default, borrow)]
    entry_hash: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct PreTailEvent {
    kind: ChatEventKind,
    #[serde(default)]
    payload: PayloadUpdateKind,
}

/// Extracts `payload.update.sessionUpdate` in one streaming pass without allocating a DOM
/// or failing when `payload` is a non-object JSON value on other event kinds.
#[derive(Default)]
struct PayloadUpdateKind(Option<UpdateKind>);

impl<'de> Deserialize<'de> for PayloadUpdateKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PayloadVisitor;
        impl<'de> serde::de::Visitor<'de> for PayloadVisitor {
            type Value = PayloadUpdateKind;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("any JSON payload")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut found = None;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    if key == "update" {
                        found = map.next_value::<UpdateFieldKind>()?.0;
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(PayloadUpdateKind(found))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(PayloadUpdateKind(None))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(PayloadUpdateKind(None))
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(PayloadUpdateKind(None))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(PayloadUpdateKind(None))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(PayloadUpdateKind(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(PayloadUpdateKind(None))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(PayloadUpdateKind(None))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(PayloadUpdateKind(None))
            }
        }
        deserializer.deserialize_any(PayloadVisitor)
    }
}

struct UpdateFieldKind(Option<UpdateKind>);

impl<'de> Deserialize<'de> for UpdateFieldKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UpdateVisitor;
        impl<'de> serde::de::Visitor<'de> for UpdateVisitor {
            type Value = UpdateFieldKind;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("update object or any JSON value")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut found = None;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    if key == "sessionUpdate" {
                        if let Some(name) = map.next_value::<Option<Cow<'de, str>>>()? {
                            found = UpdateKind::parse(&name);
                        }
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(UpdateFieldKind(found))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(UpdateFieldKind(None))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(UpdateFieldKind(None))
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(UpdateFieldKind(None))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(UpdateFieldKind(None))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(UpdateFieldKind(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(UpdateFieldKind(None))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(UpdateFieldKind(None))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(UpdateFieldKind(None))
            }
        }
        deserializer.deserialize_any(UpdateVisitor)
    }
}

/// Returns true only for pre-tail session updates that never affect standing state, subagent
/// tracking, background task tracking, turn state, or `last_from_user`.
fn can_skip_pre_tail_event(event: &PreTailEvent) -> bool {
    if event.kind != ChatEventKind::SessionUpdate {
        return false;
    }
    matches!(
        event.payload.0,
        Some(
            UpdateKind::AgentMessageChunk
                | UpdateKind::AgentThoughtChunk
                | UpdateKind::ToolCall
                | UpdateKind::ToolCallUpdate
        )
    )
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainReport {
    pub legacy_lines: u64,
    pub chained_lines: u64,
    pub head_hash: Option<String>,
}

fn compute_entry_hash<E: Serialize>(
    index: u64,
    seq: u64,
    starts_turn: bool,
    point: bool,
    event: &E,
    prev_hash: &str,
) -> Option<String> {
    let event_bytes = serde_json::to_vec(event).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(b"sikemux-chat-log/v1\n");
    hasher.update(index.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update([u8::from(starts_turn), u8::from(point)]);
    hasher.update(prev_hash.as_bytes());
    hasher.update(b"\n");
    hasher.update(&event_bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Some(out)
}

/// Verifies the SHA-256 hash chain of a chat history log (plain or zstd-compressed).
/// Unchained legacy lines written before hash chaining began are tolerated until the first
/// chained entry; every subsequent entry must link strictly by `prev_hash` and `entry_hash`.
pub fn verify_chain(dir: &Path, name: &str) -> Result<ChainReport, String> {
    let plain = plain_path(dir, name);
    let zst = compressed_path(dir, name);
    if plain.is_file() {
        let file = File::open(&plain).map_err(|error| error.to_string())?;
        verify_chain_reader(BufReader::new(file))
    } else if zst.is_file() {
        let file = File::open(&zst).map_err(|error| error.to_string())?;
        let decoder = zstd::stream::read::Decoder::new(file).map_err(|error| error.to_string())?;
        verify_chain_reader(BufReader::new(decoder))
    } else {
        Ok(ChainReport {
            legacy_lines: 0,
            chained_lines: 0,
            head_hash: None,
        })
    }
}

fn verify_chain_reader(mut reader: impl BufRead) -> Result<ChainReport, String> {
    let mut legacy_lines = 0u64;
    let mut chained_lines = 0u64;
    let mut expected_prev: Option<String> = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            break;
        }
        let kept: Line<ChatEvent> = serde_json::from_slice(&line)
            .map_err(|error| format!("corrupt transcript entry: {error}"))?;
        match (&kept.prev_hash, &kept.entry_hash) {
            (None, None) if chained_lines == 0 => {
                legacy_lines += 1;
            }
            (Some(prev), Some(entry)) => {
                if let Some(expected) = &expected_prev {
                    if prev != expected {
                        return Err(format!(
                            "hash chain broken at index {}: expected prevHash {expected}, got {prev}",
                            kept.index
                        ));
                    }
                }
                let recomputed = compute_entry_hash(
                    kept.index,
                    kept.seq,
                    kept.starts_turn,
                    kept.point,
                    &kept.event,
                    prev,
                )
                .ok_or_else(|| format!("failed to serialize event at index {}", kept.index))?;
                if entry != &recomputed {
                    return Err(format!(
                        "entryHash mismatch at index {}: log entry was tampered with",
                        kept.index
                    ));
                }
                chained_lines += 1;
                expected_prev = Some(entry.clone());
            }
            _ => {
                return Err(format!(
                    "incomplete or unchained entry at index {} after chained entries began",
                    kept.index
                ));
            }
        }
    }
    Ok(ChainReport {
        legacy_lines,
        chained_lines,
        head_hash: expected_prev,
    })
}

/// An event read back from a file an earlier core left.
pub struct Recovered {
    pub index: u64,
    pub seq: u64,
    pub starts_turn: bool,
    pub point: bool,
    pub bytes: usize,
    pub event: ChatEvent,
}

/// An event a page can start from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Point {
    index: u64,
    offset: u64,
    starts_turn: bool,
}

enum Backing {
    None,
    Plain(File),
    Compressed { path: PathBuf, disk_bytes: u64 },
}

pub struct History {
    path: PathBuf,
    backing: Backing,
    bytes: u64,
    max_bytes: u64,
    /// The index of the first event still in the file.
    first: u64,
    /// One past the index of the last event written.
    next: u64,
    points: Vec<Point>,
    /// Counts the times the file was rewritten, cut back or given up, so a page read outside
    /// the chat's lock can tell its file changed under it.
    rewrites: Arc<AtomicU64>,
    /// The chat is closed or asleep and can be opened again, so the file stays when it is let go.
    outlives_chat: bool,
    /// SHA-256 hash of the last chained entry written or scanned in this log.
    last_hash: Option<String>,
}

enum ReaderSource {
    Plain(File),
    Compressed {
        file: File,
        cached: OnceLock<Vec<u8>>,
    },
}

/// What a page needs of a history file, taken under the chat's lock so the reading itself can
/// happen outside it while the chat goes on streaming.
pub struct Reader {
    source: ReaderSource,
    first: u64,
    next: u64,
    bytes: u64,
    points: Vec<Point>,
    rewrites: Arc<AtomicU64>,
    taken_at: u64,
}

/// A history file let go of whole, for a core that takes the chat over to
/// go on writing.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryState {
    path: PathBuf,
    bytes: u64,
    max_bytes: u64,
    first: u64,
    next: u64,
    points: Vec<Point>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_hash: Option<String>,
}

/// Events from before some index, and where the page before them starts.
#[derive(Debug, Default, PartialEq)]
pub struct Page {
    /// Each with its index.
    pub events: Vec<(u64, ChatEvent)>,
    pub older_before: Option<u64>,
    /// The index of the page's first event.
    pub first: u64,
}

/// A prompt the person sent, as the history keeps it.
pub struct PersonSaid {
    pub index: u64,
    /// When it was sent, in Unix milliseconds, where the history says.
    pub at: Option<u64>,
    pub text: String,
    /// Each agent the person named with `@`, as the mention read and the agent it links to.
    pub mentions: Vec<(String, String)>,
}

fn mentions(payload: &serde_json::Value) -> Vec<(String, String)> {
    (payload
        .get("context")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten())
    .filter_map(|item| {
        let agent = item
            .get("uri")?
            .as_str()?
            .strip_prefix(sikemux_view::chat::AGENT_URI)?;
        let title = item.get("title")?.as_str()?;
        Some((title.to_owned(), agent.to_owned()))
    })
    .collect()
}

/// The prompts the person sent in the history file `name` in `dir`, newest first, from its last
/// `max_bytes`: only those the core marked as the person's, as they typed them.
pub fn persons_prompts(dir: &Path, name: &str, max_bytes: u64) -> Vec<PersonSaid> {
    let mut said: Vec<PersonSaid> = (tail(dir, name, max_bytes).into_iter())
        .filter_map(|(index, event)| {
            let payload = &event.payload;
            let person = payload.get("person").and_then(serde_json::Value::as_bool) == Some(true);
            let text = payload.get("text").and_then(serde_json::Value::as_str)?;
            (event.kind == ChatEventKind::Prompt && person).then(|| PersonSaid {
                index,
                at: payload.get("at").and_then(serde_json::Value::as_u64),
                text: text.to_owned(),
                mentions: mentions(payload),
            })
        })
        .collect();
    said.reverse();
    said
}

/// The prompt the person sent that started the latest turn of the history file `name` in `dir`,
/// read from its last `max_bytes`: the first of theirs since the turn before ended, by its own
/// end or by a failure. None when the person's words did not start it, as when an agent or
/// Sikemux did.
pub fn turn_prompt(dir: &Path, name: &str, max_bytes: u64) -> Option<PersonSaid> {
    let events = tail(dir, name, max_bytes);
    let since = (events.iter())
        .rposition(|(_, event)| sikemux_fold::update::ends_turn(event.kind, &event.payload))
        .map_or(0, |ended| ended + 1);
    let (index, event) = (events.get(since..)?.iter()).find(|(_, event)| {
        event.kind == ChatEventKind::Prompt
            && event
                .payload
                .get("person")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
    })?;
    let payload = &event.payload;
    Some(PersonSaid {
        index: *index,
        at: payload.get("at").and_then(serde_json::Value::as_u64),
        text: payload.get("text")?.as_str()?.to_owned(),
        mentions: mentions(payload),
    })
}

fn plain_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.jsonl"))
}

fn compressed_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.jsonl.zst"))
}

fn zst_of(plain: &Path) -> PathBuf {
    let mut path = plain.as_os_str().to_os_string();
    path.push(".zst");
    PathBuf::from(path)
}

fn feed_stem(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    name.strip_suffix(".jsonl.zst")
        .or_else(|| name.strip_suffix(".jsonl"))
        .or_else(|| path.file_stem()?.to_str())
}

pub fn exists(dir: &Path, name: &str) -> bool {
    plain_path(dir, name).is_file() || compressed_path(dir, name).is_file()
}

pub fn plain_exists(dir: &Path, name: &str) -> bool {
    plain_path(dir, name).is_file()
}

pub fn rename(dir: &Path, from: &str, to: &str) -> io::Result<()> {
    match fs::rename(plain_path(dir, from), plain_path(dir, to)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::rename(compressed_path(dir, from), compressed_path(dir, to))
        }
        Err(error) => Err(error),
    }
}

pub fn remove(dir: &Path, name: &str) {
    let _ = fs::remove_file(plain_path(dir, name));
    let _ = fs::remove_file(compressed_path(dir, name));
}

pub fn compress_file(dir: &Path, name: &str) -> io::Result<Option<u64>> {
    let plain = plain_path(dir, name);
    let zst = compressed_path(dir, name);
    if let Ok(meta) = fs::metadata(&plain) {
        if meta.is_file() && meta.len() > 0 {
            let disk_bytes = encode_zst(&plain, &zst)?;
            let _ = fs::remove_file(&plain);
            return Ok(Some(disk_bytes));
        }
    }
    if let Ok(meta) = fs::metadata(&zst) {
        if meta.is_file() {
            return Ok(Some(meta.len()));
        }
    }
    Ok(None)
}

fn encode_zst(plain: &Path, zst: &Path) -> io::Result<u64> {
    let tmp = zst.with_extension("zst.tmp");
    let encoded = (|| -> io::Result<u64> {
        let mut from = File::open(plain)?;
        let mut to = create_private(&tmp)?;
        zstd::stream::copy_encode(&mut from, &mut to, ZST_LEVEL)?;
        to.flush()?;
        drop(to);
        fs::rename(&tmp, zst)?;
        Ok(fs::metadata(zst)?.len())
    })();
    if encoded.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    encoded
}

fn decode_zst(zst: &Path, plain: &Path) -> io::Result<()> {
    let tmp = plain.with_extension("jsonl.tmp");
    let decoded = (|| -> io::Result<()> {
        let mut from = File::open(zst)?;
        let mut to = create_private(&tmp)?;
        zstd::stream::copy_decode(&mut from, &mut to)?;
        to.flush()?;
        drop(to);
        fs::rename(&tmp, plain)
    })();
    if decoded.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    decoded
}

fn restore_unlinked(path: &Path, file: &mut File, bytes: u64) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        private_folder(parent)?;
    }
    let tmp = path.with_extension("jsonl.restored");
    let restored = (|| -> io::Result<()> {
        file.seek(SeekFrom::Start(0))?;
        let mut to = create_private(&tmp)?;
        io::copy(&mut Read::by_ref(file).take(bytes), &mut to)?;
        to.flush()?;
        drop(to);
        fs::rename(&tmp, path)
    })();
    if restored.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    restored
}

/// The events of the history file `name` in `dir` in its last `max_bytes`, oldest first, by
/// index. Reads the file alone, never the chat's lock, so a chat streaming meanwhile is not held
/// up; an event still being written is not there yet.
pub fn tail(dir: &Path, name: &str, max_bytes: u64) -> Vec<(u64, ChatEvent)> {
    let path = plain_path(dir, name);
    if let Ok(mut file) = File::open(&path) {
        let len = file.metadata().map_or(0, |meta| meta.len());
        let start = len.saturating_sub(max_bytes);
        if file.seek(SeekFrom::Start(start)).is_err() {
            return Vec::new();
        }
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        if start > 0 && reader.read_until(b'\n', &mut line).is_err() {
            return Vec::new();
        }
        let mut events = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(read) if read > 0 && line.last() == Some(&b'\n') => {}
                _ => break,
            }
            if let Ok(kept) = serde_json::from_slice::<Line<ChatEvent>>(&line) {
                events.push((kept.index, kept.event));
            }
        }
        return events;
    }
    let zst = compressed_path(dir, name);
    let Ok(file) = File::open(&zst) else {
        return Vec::new();
    };
    let Ok(decoder) = zstd::stream::read::Decoder::new(file) else {
        return Vec::new();
    };
    let mut reader = BufReader::new(decoder);
    let mut line = Vec::new();
    let mut kept: VecDeque<(usize, u64, ChatEvent)> = VecDeque::new();
    let mut total: u64 = 0;
    loop {
        line.clear();
        let read = match reader.read_until(b'\n', &mut line) {
            Ok(read) if read > 0 && line.last() == Some(&b'\n') => read,
            _ => break,
        };
        if let Ok(parsed) = serde_json::from_slice::<Line<ChatEvent>>(&line) {
            total += read as u64;
            kept.push_back((read, parsed.index, parsed.event));
            while total > max_bytes && kept.len() > 1 {
                if let Some((old, ..)) = kept.pop_front() {
                    total = total.saturating_sub(old as u64);
                }
            }
        }
    }
    kept.into_iter()
        .map(|(_, index, event)| (index, event))
        .collect()
}

/// Removes what an earlier core left, but for the files of chats `keep`
/// names, which this core took over.
pub fn clear(dir: &Path, keep: &[String]) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let kept = feed_stem(&path).is_some_and(|stem| keep.iter().any(|name| name == stem));
        if !kept {
            let _ = fs::remove_file(path);
        }
    }
}

impl History {
    pub fn open(dir: &Path, name: &str, max_bytes: u64) -> Self {
        let path = plain_path(dir, name);
        let file = private_folder(dir)
            .and_then(|()| {
                private_options()
                    .create(true)
                    .truncate(true)
                    .read(true)
                    .write(true)
                    .open(&path)
            })
            .inspect_err(|error| {
                eprintln!(
                    "sikemux core: a chat's history is not kept on disk at {}: {error}",
                    path.display()
                )
            })
            .ok();
        Self {
            path,
            backing: match file {
                Some(file) => Backing::Plain(file),
                None => Backing::None,
            },
            bytes: 0,
            max_bytes,
            first: 0,
            next: 0,
            points: Vec::new(),
            rewrites: Arc::default(),
            outlives_chat: false,
            last_hash: None,
        }
    }

    /// Goes on writing the file an earlier core left when it stopped, telling
    /// `each` every event in it, oldest first. A line that core was cut off
    /// writing is dropped.
    pub fn recover(
        dir: &Path,
        name: &str,
        max_bytes: u64,
        mut each: impl FnMut(Recovered),
    ) -> Self {
        Self::recover_replay(dir, name, max_bytes, u64::MAX, |step| {
            if let RecoveredStep::Event(recovered) = step {
                each(recovered);
            }
        })
    }

    /// Like [`Self::recover`], but on large plain `.jsonl` files avoids building full
    /// `serde_json::Value` DOMs for pre-tail message/tool chunks that will be trimmed from the
    /// in-memory replay buffer anyway. If a mid-file truncation invalidates the tail margin,
    /// [`RecoveredStep::Reset`] is emitted before re-scanning completely.
    pub fn recover_replay(
        dir: &Path,
        name: &str,
        max_bytes: u64,
        tail_bytes: u64,
        mut each: impl FnMut(RecoveredStep),
    ) -> Self {
        let path = plain_path(dir, name);
        let zst = compressed_path(dir, name);
        let plain_len = fs::metadata(&path).ok().map(|meta| meta.len());
        let zst_non_empty = fs::metadata(&zst).ok().is_some_and(|meta| meta.len() > 0);
        if plain_len == Some(0) && zst_non_empty {
            let _ = fs::remove_file(&path);
        }
        match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(mut file) => {
                let file_len = plain_len.unwrap_or(0);
                let tail_start = if tail_bytes == u64::MAX {
                    0
                } else {
                    file_len.saturating_sub(tail_bytes.saturating_add(256 * 1024))
                };
                let mut history = Self {
                    path,
                    backing: Backing::None,
                    bytes: 0,
                    max_bytes,
                    first: 0,
                    next: 0,
                    points: Vec::new(),
                    rewrites: Arc::default(),
                    outlives_chat: false,
                    last_hash: None,
                };
                let highest_skipped_end =
                    history.scan_lines_with_tail(BufReader::new(&file), tail_start, &mut each);
                // If a mid-file corrupt/truncated line stopped the scan early such that a skipped
                // line would actually survive in the final `tail_bytes` window, fall back to a
                // full parse of the valid prefix.
                if let Some(skipped_end) = highest_skipped_end {
                    if history.bytes.saturating_sub(skipped_end) < tail_bytes {
                        each(RecoveredStep::Reset);
                        history.bytes = 0;
                        history.first = 0;
                        history.next = 0;
                        history.points.clear();
                        history.last_hash = None;
                        if file.seek(SeekFrom::Start(0)).is_ok() {
                            history.scan_lines_with_tail(BufReader::new(&file), 0, &mut each);
                        }
                    }
                }
                let cut = file
                    .set_len(history.bytes)
                    .and_then(|()| file.seek(SeekFrom::Start(history.bytes)).map(drop));
                history.backing = Backing::Plain(file);
                if history.bytes > 0 {
                    let _ = fs::remove_file(&zst);
                }
                if let Err(error) = cut {
                    history.fail(&error);
                }
                history
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Ok(file) = File::open(&zst) else {
                    return Self::open(dir, name, max_bytes);
                };
                let disk_bytes = file.metadata().map_or(0, |meta| meta.len());
                let Ok(decoder) = zstd::stream::read::Decoder::new(file) else {
                    return Self::open(dir, name, max_bytes);
                };
                let mut history = Self {
                    path,
                    backing: Backing::Compressed {
                        path: zst,
                        disk_bytes,
                    },
                    bytes: 0,
                    max_bytes,
                    first: 0,
                    next: 0,
                    points: Vec::new(),
                    rewrites: Arc::default(),
                    outlives_chat: false,
                    last_hash: None,
                };
                history.scan_lines_with_tail(BufReader::new(decoder), 0, &mut each);
                history
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: a chat's history at {} could not be read again: {error}",
                    path.display()
                );
                Self::open(dir, name, max_bytes)
            }
        }
    }

    fn scan_lines_with_tail(
        &mut self,
        mut reader: impl BufRead,
        tail_start: u64,
        each: &mut impl FnMut(RecoveredStep),
    ) -> Option<u64> {
        let mut line = Vec::new();
        let mut highest_skipped_end: Option<u64> = None;
        loop {
            line.clear();
            let read = match reader.read_until(b'\n', &mut line) {
                Ok(read) if line.last() == Some(&b'\n') => read,
                _ => break,
            };
            let offset = self.bytes;
            let end_offset = offset.saturating_add(read as u64);
            if end_offset <= tail_start {
                let Ok(meta) = serde_json::from_slice::<PreTailLine<'_>>(&line) else {
                    break;
                };
                let step = if can_skip_pre_tail_event(&meta.event) {
                    highest_skipped_end = Some(end_offset);
                    RecoveredStep::Skipped {
                        index: meta.index,
                        seq: meta.seq,
                    }
                } else {
                    let Ok(kept) = serde_json::from_slice::<Line<ChatEvent>>(&line) else {
                        break;
                    };
                    RecoveredStep::Event(Recovered {
                        index: kept.index,
                        seq: kept.seq,
                        starts_turn: kept.starts_turn,
                        point: kept.point,
                        bytes: read,
                        event: kept.event,
                    })
                };
                if offset == 0 {
                    self.first = meta.index;
                }
                if meta.point || offset == 0 {
                    self.points.push(Point {
                        index: meta.index,
                        offset,
                        starts_turn: meta.starts_turn || offset == 0,
                    });
                }
                self.bytes = end_offset;
                self.next = meta.index + 1;
                if let Some(hash) = meta.entry_hash {
                    self.last_hash = Some(hash.into_owned());
                }
                each(step);
            } else {
                let Ok(kept) = serde_json::from_slice::<Line<ChatEvent>>(&line) else {
                    break;
                };
                if offset == 0 {
                    self.first = kept.index;
                }
                if kept.point || offset == 0 {
                    self.points.push(Point {
                        index: kept.index,
                        offset,
                        starts_turn: kept.starts_turn || offset == 0,
                    });
                }
                self.bytes = end_offset;
                self.next = kept.index + 1;
                if kept.entry_hash.is_some() {
                    self.last_hash = kept.entry_hash;
                }
                each(RecoveredStep::Event(Recovered {
                    index: kept.index,
                    seq: kept.seq,
                    starts_turn: kept.starts_turn,
                    point: kept.point,
                    bytes: read,
                    event: kept.event,
                }));
            }
        }
        highest_skipped_end
    }

    fn scan_lines_meta(&mut self, mut reader: impl BufRead) {
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = match reader.read_until(b'\n', &mut line) {
                Ok(read) if line.last() == Some(&b'\n') => read,
                _ => break,
            };
            let Ok(meta) = serde_json::from_slice::<LineMetaOnly<'_>>(&line) else {
                break;
            };
            let offset = self.bytes;
            if offset == 0 {
                self.first = meta.index;
            }
            if meta.point || offset == 0 {
                self.points.push(Point {
                    index: meta.index,
                    offset,
                    starts_turn: meta.starts_turn || offset == 0,
                });
            }
            self.bytes += read as u64;
            self.next = meta.index + 1;
            if let Some(hash) = meta.entry_hash {
                self.last_hash = Some(hash.into_owned());
            }
        }
    }

    /// Compresses a resting history file with zstd and answers how many bytes it holds on disk.
    pub fn compress(&mut self) -> u64 {
        if self.bytes == 0 {
            return self.size();
        }
        let Backing::Plain(_) = self.backing else {
            return self.size();
        };
        let zst = zst_of(&self.path);
        self.backing = Backing::None;
        match encode_zst(&self.path, &zst) {
            Ok(disk_bytes) => {
                let _ = fs::remove_file(&self.path);
                self.backing = Backing::Compressed {
                    path: zst,
                    disk_bytes,
                };
                self.rewrites.fetch_add(1, Ordering::SeqCst);
                disk_bytes
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: a resting chat's history at {} was left uncompressed: {error}",
                    self.path.display()
                );
                if let Ok(mut file) = OpenOptions::new().read(true).write(true).open(&self.path) {
                    let _ = file.seek(SeekFrom::End(0));
                    self.backing = Backing::Plain(file);
                }
                self.size()
            }
        }
    }

    /// Expands a compressed history file back to plain JSONL so a waking chat can append to it.
    pub fn decompress(&mut self) {
        let _ = self.ensure_plain();
    }

    fn ensure_plain(&mut self) -> bool {
        match &self.backing {
            Backing::Plain(_) => return true,
            Backing::None => return false,
            Backing::Compressed { .. } => {}
        }
        let Backing::Compressed { path: zst, .. } =
            std::mem::replace(&mut self.backing, Backing::None)
        else {
            return false;
        };
        let reopened = (|| -> io::Result<File> {
            decode_zst(&zst, &self.path)?;
            let mut file = OpenOptions::new().read(true).write(true).open(&self.path)?;
            file.seek(SeekFrom::End(0))?;
            Ok(file)
        })();
        match reopened {
            Ok(file) => {
                let _ = fs::remove_file(&zst);
                self.backing = Backing::Plain(file);
                self.rewrites.fetch_add(1, Ordering::SeqCst);
                true
            }
            Err(error) => {
                self.backing = Backing::Compressed {
                    disk_bytes: fs::metadata(&zst).map_or(0, |meta| meta.len()),
                    path: zst,
                };
                self.fail(&error);
                false
            }
        }
    }

    /// Lets go of the file without removing it.
    pub fn release(mut self) -> HistoryState {
        let _ = self.ensure_plain();
        let plain = match std::mem::replace(&mut self.backing, Backing::None) {
            Backing::Plain(mut file) => {
                if self.bytes > 0 && !self.path.is_file() {
                    if let Err(error) = restore_unlinked(&self.path, &mut file, self.bytes) {
                        eprintln!(
                            "sikemux core: an unlinked chat history at {} could not be restored: {error}",
                            self.path.display()
                        );
                    }
                }
                true
            }
            Backing::Compressed { .. } | Backing::None => false,
        };
        HistoryState {
            path: self.path.clone(),
            bytes: if plain { self.bytes } else { 0 },
            max_bytes: self.max_bytes,
            first: self.first,
            next: self.next,
            points: std::mem::take(&mut self.points),
            last_hash: self.last_hash.take(),
        }
    }

    /// Goes on writing a file an earlier core let go of.
    pub fn reopen(state: HistoryState) -> Self {
        if state.bytes == 0 && state.next > 0 {
            return Self::reopen_fallback(state.path, state.max_bytes);
        }
        let exact = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&state.path)
            .and_then(|mut file| {
                let len = file.metadata()?.len();
                if len < state.bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("file is {len} bytes, expected at least {}", state.bytes),
                    ));
                }
                if len > state.bytes {
                    file.set_len(state.bytes)?;
                }
                file.seek(SeekFrom::Start(state.bytes))?;
                Ok(file)
            });
        match exact {
            Ok(file) => Self {
                path: state.path,
                backing: Backing::Plain(file),
                bytes: state.bytes,
                max_bytes: state.max_bytes,
                first: state.first,
                next: state.next,
                points: state.points,
                rewrites: Arc::default(),
                outlives_chat: false,
                last_hash: state.last_hash,
            },
            Err(error) => {
                eprintln!(
                    "sikemux core: a chat's history at {} was not kept through the update: {error}",
                    state.path.display()
                );
                Self::reopen_fallback(state.path, state.max_bytes)
            }
        }
    }

    fn reopen_fallback(path: PathBuf, max_bytes: u64) -> Self {
        let zst = zst_of(&path);
        let plain_empty = fs::metadata(&path).ok().is_none_or(|meta| meta.len() == 0);
        if plain_empty && zst.is_file() && decode_zst(&zst, &path).is_ok() {
            let _ = fs::remove_file(&zst);
        }
        let opened = path.parent().map_or(Ok(()), private_folder).and_then(|()| {
            private_options()
                .create(true)
                .read(true)
                .write(true)
                .open(&path)
        });
        match opened {
            Ok(mut file) => {
                let mut history = Self {
                    path,
                    backing: Backing::None,
                    bytes: 0,
                    max_bytes,
                    first: 0,
                    next: 0,
                    points: Vec::new(),
                    rewrites: Arc::default(),
                    outlives_chat: false,
                    last_hash: None,
                };
                history.scan_lines_meta(BufReader::new(&file));
                let cut = file
                    .set_len(history.bytes)
                    .and_then(|()| file.seek(SeekFrom::Start(history.bytes)).map(drop));
                history.backing = Backing::Plain(file);
                if let Err(error) = cut {
                    history.fail(&error);
                }
                history
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: a chat's history could not be reopened at {}: {error}",
                    path.display()
                );
                Self {
                    path,
                    backing: Backing::None,
                    bytes: 0,
                    max_bytes,
                    first: 0,
                    next: 0,
                    points: Vec::new(),
                    rewrites: Arc::default(),
                    outlives_chat: false,
                    last_hash: None,
                }
            }
        }
    }

    /// Whether the file stays on disk once the chat lets go of it.
    pub fn outlive_chat(&mut self, outlives: bool) {
        self.outlives_chat = outlives;
    }

    /// How many bytes the file holds on disk.
    pub fn size(&self) -> u64 {
        match &self.backing {
            Backing::Plain(_) => self.bytes,
            Backing::Compressed { disk_bytes, .. } => *disk_bytes,
            Backing::None => 0,
        }
    }

    /// The index of the oldest event a page can still return.
    pub fn first(&self) -> Option<u64> {
        (!matches!(self.backing, Backing::None)).then_some(self.first)
    }

    /// One past the index of the last event on disk, or 0 when empty.
    pub fn next(&self) -> u64 {
        self.next
    }

    pub fn append(
        &mut self,
        index: u64,
        seq: u64,
        event: &ChatEvent,
        point: bool,
        starts_turn: bool,
    ) {
        if !self.ensure_plain() {
            return;
        }
        if self.bytes == 0 {
            self.first = index;
        }
        let prev_hash = self
            .last_hash
            .clone()
            .unwrap_or_else(|| GENESIS_HASH.to_owned());
        let entry_hash = compute_entry_hash(index, seq, starts_turn, point, event, &prev_hash);
        let Ok(mut line) = serde_json::to_vec(&Line {
            index,
            seq,
            starts_turn,
            point,
            event,
            prev_hash: Some(prev_hash),
            entry_hash: entry_hash.clone(),
        }) else {
            return;
        };
        line.push(b'\n');
        let offset = self.bytes;
        let written = match &mut self.backing {
            Backing::Plain(file) => file.write_all(&line),
            Backing::Compressed { .. } | Backing::None => Ok(()),
        };
        if let Err(error) = written {
            self.fail(&error);
            return;
        }
        self.last_hash = entry_hash;
        self.bytes += line.len() as u64;
        self.next = index + 1;
        if point || offset == 0 {
            self.points.push(Point {
                index,
                offset,
                starts_turn: starts_turn || offset == 0,
            });
        }
        if self.bytes > self.max_bytes {
            if let Err(error) = self.drop_oldest_half() {
                self.fail(&error);
            }
        }
    }

    fn fail(&mut self, error: &io::Error) {
        eprintln!(
            "sikemux core: a chat's history stopped being kept on disk at {}: {error}",
            self.path.display()
        );
        self.backing = Backing::None;
        self.points.clear();
        self.rewrites.fetch_add(1, Ordering::SeqCst);
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(zst_of(&self.path));
    }

    fn drop_oldest_half(&mut self) -> io::Result<()> {
        self.rewrites.fetch_add(1, Ordering::SeqCst);
        let half = self.bytes / 2;
        let after_half = |point: &&Point| point.offset >= half && point.offset > 0;
        let cut = self
            .points
            .iter()
            .find(|point| point.starts_turn && after_half(point))
            .or_else(|| self.points.iter().find(after_half))
            .copied();
        let Some(cut) = cut else {
            if let Backing::Plain(file) = &mut self.backing {
                file.set_len(0)?;
                file.seek(SeekFrom::Start(0))?;
            }
            self.bytes = 0;
            self.first = self.next;
            self.points.clear();
            return Ok(());
        };
        let kept = self.path.with_extension("jsonl.kept");
        {
            let mut from = File::open(&self.path)?;
            from.seek(SeekFrom::Start(cut.offset))?;
            let mut to = create_private(&kept)?;
            io::copy(&mut from, &mut to)?;
        }
        fs::rename(&kept, &self.path)?;
        let mut file = OpenOptions::new().read(true).write(true).open(&self.path)?;
        file.seek(SeekFrom::End(0))?;
        self.backing = Backing::Plain(file);
        self.bytes -= cut.offset;
        self.first = cut.index;
        self.points.retain(|point| point.index >= cut.index);
        for point in &mut self.points {
            point.offset -= cut.offset;
        }
        if let Some(first) = self.points.first_mut() {
            first.starts_turn = true;
        }
        Ok(())
    }

    /// Puts `events`, each with its index and whether a page or a turn starts there, before
    /// everything the file holds, as a chat reads further back into a session it took up.
    /// Reading them is change `seq` of the chat.
    pub fn prepend(&mut self, events: &[(u64, ChatEvent, bool, bool)], seq: u64) {
        let Some(&(first, ..)) = events.first() else {
            return;
        };
        if !self.ensure_plain() {
            return;
        }
        self.rewrites.fetch_add(1, Ordering::SeqCst);
        let mut text = Vec::new();
        let mut points = Vec::new();
        for (index, event, point, starts_turn) in events {
            let offset = text.len() as u64;
            let Ok(line) = serde_json::to_vec(&Line {
                index: *index,
                seq,
                starts_turn: *starts_turn,
                point: *point,
                event,
                prev_hash: None,
                entry_hash: None,
            }) else {
                continue;
            };
            text.extend(line);
            text.push(b'\n');
            if *point || offset == 0 {
                points.push(Point {
                    index: *index,
                    offset,
                    starts_turn: *starts_turn || offset == 0,
                });
            }
        }
        let added = text.len() as u64;
        let written = self.rewrite_with(&text);
        if let Err(error) = written {
            self.fail(&error);
            return;
        }
        self.bytes += added;
        self.first = first;
        for point in &mut self.points {
            point.offset += added;
        }
        points.append(&mut self.points);
        self.points = points;
    }

    /// The file again with `head` before what it holds, written beside it and moved over it.
    fn rewrite_with(&mut self, head: &[u8]) -> io::Result<()> {
        let fresh = self.path.with_extension("jsonl.earlier");
        {
            let mut to = create_private(&fresh)?;
            to.write_all(head)?;
            io::copy(&mut File::open(&self.path)?, &mut to)?;
        }
        fs::rename(&fresh, &self.path)?;
        let mut file = OpenOptions::new().read(true).write(true).open(&self.path)?;
        file.seek(SeekFrom::End(0))?;
        self.backing = Backing::Plain(file);
        Ok(())
    }

    /// Forgets the event at `index` and everything after it. One that does
    /// not start a page cannot be found in the file, so everything goes.
    pub fn truncate(&mut self, index: u64) {
        if index >= self.next || !self.ensure_plain() {
            return;
        }
        self.rewrites.fetch_add(1, Ordering::SeqCst);
        let offset = match self.points.iter().find(|point| point.index == index) {
            Some(point) if index > self.first => point.offset,
            _ => 0,
        };
        let cut = match &mut self.backing {
            Backing::Plain(file) => file
                .set_len(offset)
                .and_then(|()| file.seek(SeekFrom::Start(offset)).map(drop)),
            Backing::Compressed { .. } | Backing::None => Ok(()),
        };
        if let Err(error) = cut {
            self.fail(&error);
            return;
        }
        self.bytes = offset;
        self.points.retain(|point| point.offset < offset);
        if offset == 0 {
            self.first = index;
            self.last_hash = None;
        } else if let Ok(file) = File::open(&self.path) {
            let mut reader = BufReader::new(file);
            let mut last = None;
            let mut buf = Vec::new();
            while reader.read_until(b'\n', &mut buf).unwrap_or(0) > 0 {
                if let Ok(kept) = serde_json::from_slice::<Line<serde_json::Value>>(&buf) {
                    if kept.entry_hash.is_some() {
                        last = kept.entry_hash;
                    }
                }
                buf.clear();
            }
            self.last_hash = last;
        }
        self.next = index;
    }

    /// The newest event that starts a page and that `picks`, by its index.
    pub fn find(&self, picks: impl Fn(&ChatEvent) -> bool) -> Option<u64> {
        match &self.backing {
            Backing::None => None,
            Backing::Plain(_) => {
                let mut reader = BufReader::new(File::open(&self.path).ok()?);
                let mut line = Vec::new();
                for point in self.points.iter().rev() {
                    reader.seek(SeekFrom::Start(point.offset)).ok()?;
                    line.clear();
                    reader.read_until(b'\n', &mut line).ok()?;
                    if serde_json::from_slice::<Line<ChatEvent>>(&line)
                        .is_ok_and(|line| picks(&line.event))
                    {
                        return Some(point.index);
                    }
                }
                None
            }
            Backing::Compressed { path, .. } => {
                let decoder = zstd::stream::read::Decoder::new(File::open(path).ok()?).ok()?;
                let mut reader = BufReader::new(decoder);
                let mut line = Vec::new();
                let mut offset = 0u64;
                let mut next_point = 0usize;
                let mut found = None;
                while let Some(point) = self.points.get(next_point) {
                    line.clear();
                    let read = reader.read_until(b'\n', &mut line).ok()?;
                    if read == 0 {
                        break;
                    }
                    if offset == point.offset {
                        if serde_json::from_slice::<Line<ChatEvent>>(&line)
                            .is_ok_and(|line| picks(&line.event))
                        {
                            found = Some(point.index);
                        }
                        next_point += 1;
                    } else if offset > point.offset {
                        next_point += 1;
                    }
                    offset += read as u64;
                }
                found
            }
        }
    }

    /// What a page read needs of the file, to read outside the chat's lock; none while no file
    /// is kept.
    pub fn reader(&self) -> io::Result<Option<Reader>> {
        let source = match &self.backing {
            Backing::None => return Ok(None),
            Backing::Plain(_) => ReaderSource::Plain(File::open(&self.path)?),
            Backing::Compressed { path, .. } => ReaderSource::Compressed {
                file: File::open(path)?,
                cached: OnceLock::new(),
            },
        };
        Ok(Some(Reader {
            source,
            first: self.first,
            next: self.next,
            bytes: self.bytes,
            points: self.points.clone(),
            rewrites: self.rewrites.clone(),
            taken_at: self.rewrites.load(Ordering::SeqCst),
        }))
    }
}

impl Reader {
    /// Whether the file is still as it was when the reader was taken: nothing was cut back or
    /// rewritten since, so what was read from it holds.
    pub fn still_current(&self) -> bool {
        self.rewrites.load(Ordering::SeqCst) == self.taken_at
    }

    /// The index of the first event the file still holds, and one past its last.
    pub fn span(&self) -> (u64, u64) {
        (self.first, self.next)
    }

    /// How many bytes the file holds.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Each event a page can start from, oldest first: its index, where it sits in the file,
    /// and whether it starts a turn.
    pub fn points(&self) -> impl Iterator<Item = (u64, u64, bool)> + '_ {
        self.points
            .iter()
            .map(|point| (point.index, point.offset, point.starts_turn))
    }

    /// Decompresses a compressed history file once in memory so repeated range reads during
    /// full-session search run in O(N) instead of decompressing from byte 0 on every batch.
    pub fn preload(&self) -> io::Result<()> {
        let ReaderSource::Compressed { file, cached } = &self.source else {
            return Ok(());
        };
        if cached.get().is_some() {
            return Ok(());
        }
        let mut clone = file.try_clone()?;
        clone.seek(SeekFrom::Start(0))?;
        let mut decoder = zstd::stream::read::Decoder::new(clone)?;
        let mut plain = Vec::with_capacity(self.bytes as usize);
        decoder.read_to_end(&mut plain)?;
        let _ = cached.set(plain);
        Ok(())
    }

    /// The events from `lo` up to `hi`, each with its index, read from the page point at or
    /// before `lo`. Permission requests are left out: they were answered long ago.
    pub fn range(&self, lo: u64, hi: u64) -> io::Result<Vec<(u64, ChatEvent)>> {
        Ok(self
            .lines(lo, hi)?
            .into_iter()
            .map(|line| (line.index, line.event))
            .collect())
    }

    /// [`Reader::range`] with where each event stands, for a replay to hold them again.
    pub fn lines(&self, lo: u64, hi: u64) -> io::Result<Vec<Recovered>> {
        let lo = lo.max(self.first);
        let hi = hi.min(self.next);
        if lo >= hi {
            return Ok(Vec::new());
        }
        let from = self
            .points
            .partition_point(|point| point.index <= lo)
            .checked_sub(1)
            .and_then(|last| self.points.get(last))
            .map_or(0, |point| point.offset);
        let to = self
            .points
            .get(self.points.partition_point(|point| point.index < hi))
            .map_or(self.bytes, |point| point.offset);
        let len = to.saturating_sub(from);
        let text: Cow<'_, [u8]> = match &self.source {
            ReaderSource::Plain(file) => {
                let mut text = vec![0; len as usize];
                crate::os::read_exact_at(file, &mut text, from)?;
                Cow::Owned(text)
            }
            ReaderSource::Compressed { file, cached } => {
                if let Some(plain) = cached.get() {
                    let start = (from as usize).min(plain.len());
                    let end = (to as usize).min(plain.len()).max(start);
                    Cow::Borrowed(plain.get(start..end).unwrap_or_default())
                } else {
                    let mut clone = file.try_clone()?;
                    clone.seek(SeekFrom::Start(0))?;
                    let mut decoder = zstd::stream::read::Decoder::new(clone)?;
                    if from > 0 {
                        io::copy(&mut decoder.by_ref().take(from), &mut io::sink())?;
                    }
                    let mut text = Vec::with_capacity(len as usize);
                    decoder.take(len).read_to_end(&mut text)?;
                    Cow::Owned(text)
                }
            }
        };
        Ok(text
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .filter_map(|text| {
                let line = serde_json::from_slice::<Line<ChatEvent>>(text).ok()?;
                Some(Recovered {
                    index: line.index,
                    seq: line.seq,
                    starts_turn: line.starts_turn,
                    point: line.point,
                    bytes: text.len() + 1,
                    event: line.event,
                })
            })
            .filter(|line| (lo..hi).contains(&line.index))
            .filter(|line| line.event.kind != ChatEventKind::PermissionRequest)
            .collect())
    }
}

impl Drop for History {
    fn drop(&mut self) {
        if !self.outlives_chat {
            match std::mem::replace(&mut self.backing, Backing::None) {
                Backing::Plain(_) => {
                    let _ = fs::remove_file(&self.path);
                }
                Backing::Compressed { path, .. } => {
                    let _ = fs::remove_file(path);
                }
                Backing::None => {}
            }
        }
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
