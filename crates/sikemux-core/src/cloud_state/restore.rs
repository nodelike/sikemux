//! Wave 2 restore reader for Wave 1C folded chat archives:
//! - Reconstructs `oldText`/`newText` on diff blocks from `unifiedDiff` hunks,
//! - Applies any uncompacted hot-turn deltas in sequence order,
//! - Re-attaches decrypted non-`localOnly` media blobs while preserving `localOnly` markers cleanly.

use std::collections::{BTreeSet, HashMap};
use std::io::{self, Read};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use sikemux_fold::ChatEvent;

use super::archive::read_archive;

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// Before and after texts reconstructed from a Wave 1C `unifiedDiff`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReconstructedDiff {
    pub old_text: String,
    pub new_text: String,
}

/// Restored folded chat events ready for rendering or replay.
#[derive(Clone, Debug)]
pub struct RestoredChat {
    pub events: Vec<ChatEvent>,
    /// Ephemeral `localOnly` screenshot blob IDs that intentionally stayed on the originating host.
    pub local_only_blobs: Vec<String>,
    pub uncompacted_deltas_applied: usize,
}

/// Reconstructs `oldText` and `newText` from Wave 1C's `@@ -old,dels +new,adds @@` unified diff
/// hunks without requiring the original file on disk (e.g. after a fresh reinstall).
pub fn reconstruct_diff(unified_diff: &str) -> ReconstructedDiff {
    let mut old_lines: Vec<&str> = Vec::new();
    let mut new_lines: Vec<&str> = Vec::new();
    let mut hunk_count = 0usize;

    for line in unified_diff.lines() {
        if line.starts_with("@@ ") && line.ends_with(" @@") {
            if hunk_count > 0 {
                old_lines.push("...");
                new_lines.push("...");
            }
            hunk_count += 1;
            continue;
        }
        if hunk_count == 0 {
            continue;
        }
        if let Some(rest) = line.strip_prefix(' ') {
            old_lines.push(rest);
            new_lines.push(rest);
        } else if let Some(rest) = line.strip_prefix('-') {
            old_lines.push(rest);
        } else if let Some(rest) = line.strip_prefix('+') {
            new_lines.push(rest);
        }
    }

    ReconstructedDiff {
        old_text: old_lines.join("\n"),
        new_text: new_lines.join("\n"),
    }
}

/// Applies Wave 1C `unifiedDiff` hunks onto a known `base` text when the original file is available.
pub fn apply_unified_diff(base: &str, unified_diff: &str) -> Option<String> {
    if unified_diff.is_empty() {
        return Some(base.to_owned());
    }
    let base_lines: Vec<&str> = base.lines().collect();
    let mut out: Vec<&str> = Vec::with_capacity(base_lines.len());
    let mut cursor = 0usize;

    let mut lines = unified_diff.lines().peekable();
    while let Some(header) = lines.next() {
        let Some((old_start, _old_count, _new_start, _new_count)) = parse_hunk_header(header)
        else {
            continue;
        };
        let target_idx = old_start.saturating_sub(1);
        if target_idx < cursor || target_idx > base_lines.len() {
            return None;
        }
        out.extend_from_slice(base_lines.get(cursor..target_idx)?);
        cursor = target_idx;

        while let Some(&next) = lines.peek() {
            if next.starts_with("@@ ") && next.ends_with(" @@") {
                break;
            }
            let line = lines.next()?;
            if let Some(same) = line.strip_prefix(' ') {
                if base_lines.get(cursor).copied() != Some(same) {
                    return None;
                }
                out.push(same);
                cursor += 1;
            } else if let Some(del) = line.strip_prefix('-') {
                if base_lines.get(cursor).copied() != Some(del) {
                    return None;
                }
                cursor += 1;
            } else if let Some(add) = line.strip_prefix('+') {
                out.push(add);
            }
        }
    }
    out.extend_from_slice(base_lines.get(cursor..)?);
    Some(out.join("\n"))
}

fn parse_hunk_header(header: &str) -> Option<(usize, usize, usize, usize)> {
    let inner = header.strip_prefix("@@ ")?.strip_suffix(" @@")?;
    let mut parts = inner.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let (old_start, old_count) = parse_range(old_part)?;
    let (new_start, new_count) = parse_range(new_part)?;
    Some((old_start, old_count, new_start, new_count))
}

fn parse_range(raw: &str) -> Option<(usize, usize)> {
    match raw.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((raw.parse().ok()?, 1)),
    }
}

/// Scans restored/folded events for all referenced externalized media blob IDs that are NOT marked
/// `localOnly`, so the caller knows which `tier = media` objects to fetch on demand.
pub fn referenced_media_blob_ids(events: &[ChatEvent]) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for event in events {
        let Some(content) = event.payload.pointer("/update/content") else {
            continue;
        };
        let blocks: Vec<&Value> = match content {
            Value::Array(items) => items.iter().collect(),
            single => vec![single],
        };
        for block in blocks {
            let inner = block.get("content").unwrap_or(block);
            let local_only = inner
                .get("localOnly")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if local_only {
                continue;
            }
            if let Some(blob_id) = inner.get("blob").and_then(Value::as_str) {
                ids.insert(blob_id.to_owned());
            }
        }
    }
    ids.into_iter().collect()
}

/// Reconstructs `oldText` and `newText` from `unifiedDiff` on every diff content block in `event`.
pub fn expand_event_diffs(event: &mut ChatEvent) {
    let Some(content) = event.payload.pointer_mut("/update/content") else {
        return;
    };
    let blocks: Vec<&mut Value> = match content {
        Value::Array(items) => items.iter_mut().collect(),
        single => vec![single],
    };
    for block in blocks {
        let Some(obj) = block.as_object_mut() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("diff") {
            continue;
        }
        if obj.contains_key("oldText") && obj.contains_key("newText") {
            continue;
        }
        let Some(unified) = obj
            .get("unifiedDiff")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        let rebuilt = reconstruct_diff(&unified);
        obj.entry("oldText".to_owned())
            .or_insert_with(|| Value::String(rebuilt.old_text));
        obj.entry("newText".to_owned())
            .or_insert_with(|| Value::String(rebuilt.new_text));
    }
}

/// Re-attaches decrypted non-`localOnly` blobs into inline `data` fields and records any
/// `localOnly` blob IDs that were intentionally excluded from cloud archival.
fn hydrate_event_blobs(
    event: &mut ChatEvent,
    blobs: &HashMap<String, Vec<u8>>,
    local_only_out: &mut BTreeSet<String>,
) {
    let Some(content) = event.payload.pointer_mut("/update/content") else {
        return;
    };
    let blocks: Vec<&mut Value> = match content {
        Value::Array(items) => items.iter_mut().collect(),
        single => vec![single],
    };
    for block in blocks {
        let inner = if block.get("content").is_some() {
            block.get_mut("content")
        } else {
            Some(block)
        };
        let Some(obj) = inner.and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(blob_id) = obj.get("blob").and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };
        if obj
            .get("localOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            local_only_out.insert(blob_id);
            continue;
        }
        if let Some(bytes) = blobs.get(&blob_id) {
            obj.insert("data".into(), json!(STANDARD.encode(bytes)));
        }
    }
}

/// Decodes one hot-turn delta payload (zstd-compressed JSONL or plain JSONL of [`ChatEvent`]s).
pub fn decode_delta_events(bytes: &[u8]) -> io::Result<Vec<ChatEvent>> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let text = if bytes.starts_with(&ZSTD_MAGIC) {
        let mut s = String::new();
        zstd::stream::read::Decoder::new(bytes)?.read_to_string(&mut s)?;
        s
    } else {
        String::from_utf8(bytes.to_vec())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| sikemux_base::json::from_str(line).map_err(io::Error::from))
        .collect()
}

/// Restores a folded chat archive plus any uncompacted hot-turn deltas and decrypted media blobs,
/// reconstructing `oldText`/`newText` from `unifiedDiff` on all tool diff blocks.
pub fn restore_archive(
    archive_bytes: Option<&[u8]>,
    delta_payloads: &[Vec<u8>],
    blobs: &HashMap<String, Vec<u8>>,
) -> io::Result<RestoredChat> {
    let mut events = match archive_bytes {
        Some(bytes) if !bytes.is_empty() => read_archive(bytes)?,
        _ => Vec::new(),
    };
    let mut uncompacted_deltas_applied = 0usize;
    for delta in delta_payloads {
        let more = decode_delta_events(delta)?;
        if !more.is_empty() {
            uncompacted_deltas_applied += 1;
            events.extend(more);
        }
    }
    let mut local_only_blobs = BTreeSet::new();
    for event in &mut events {
        expand_event_diffs(event);
        hydrate_event_blobs(event, blobs, &mut local_only_blobs);
    }
    Ok(RestoredChat {
        events,
        local_only_blobs: local_only_blobs.into_iter().collect(),
        uncompacted_deltas_applied,
    })
}

/// Serializes restored events into a local `.jsonl.zst` history file compatible with Sikemux's
/// local history reader.
pub fn encode_restored_log_zst(events: &[ChatEvent]) -> io::Result<Vec<u8>> {
    use std::io::Write;
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 6)?;
    for event in events {
        let line = serde_json::to_vec(event)?;
        encoder.write_all(&line)?;
        encoder.write_all(b"\n")?;
    }
    encoder.finish()
}
