//! Structural prefix fingerprinting and cache-cliff diagnostics for cached ACP harnesses.
//! Stores only static section labels, byte offsets, lengths, and truncated SHA-256 digests so
//! diagnostics never retain or emit prompt text or secrets.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Minimum input context size (tokens) for a non-first turn to count as cache-cliff eligible.
pub(crate) const CACHE_CLIFF_MIN_CONTEXT: u64 = 10_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrefixSection {
    pub(crate) name: String,
    pub(crate) byte_offset: usize,
    pub(crate) byte_len: usize,
    pub(crate) hash: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrefixFingerprint {
    pub(crate) total_bytes: usize,
    pub(crate) full_hash: String,
    pub(crate) sections: Vec<PrefixSection>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PrefixDiff {
    pub(crate) identical: bool,
    pub(crate) reason: &'static str,
    pub(crate) first_diverging_section: Option<String>,
    pub(crate) byte_offset: Option<usize>,
    pub(crate) prev_len: usize,
    pub(crate) curr_len: usize,
    pub(crate) prev_hash: String,
    pub(crate) curr_hash: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CacheCliffUsage {
    pub(crate) input_tokens: u64,
    pub(crate) cache_read: u64,
    pub(crate) cache_write: u64,
    pub(crate) total_context: u64,
}

impl CacheCliffUsage {
    pub(crate) fn from_response(response: &Value) -> Option<Self> {
        let usage = response.get("usage")?.as_object()?;
        let field = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        let input_tokens = field("inputTokens");
        let cache_read = field("cachedReadTokens");
        let cache_write = field("cachedWriteTokens");
        let total_context = input_tokens
            .saturating_add(cache_read)
            .saturating_add(cache_write);
        (total_context > 0).then_some(Self {
            input_tokens,
            cache_read,
            cache_write,
            total_context,
        })
    }

    pub(crate) fn cache_read_pct(&self) -> f64 {
        if self.total_context == 0 {
            0.0
        } else {
            (self.cache_read as f64 / self.total_context as f64) * 100.0
        }
    }
}

/// True when a non-first turn with >10K total input tokens reads <50% from the prompt cache.
pub(crate) fn is_cache_cliff(completed_turns: u64, usage: &CacheCliffUsage) -> bool {
    completed_turns >= 2
        && usage.total_context > CACHE_CLIFF_MIN_CONTEXT
        && usage.cache_read.saturating_mul(2) < usage.total_context
}

impl PrefixFingerprint {
    /// Fingerprints the exact `\n\n`-joined `systemPrompt.append` payload built for Antigravity.
    pub(crate) fn from_antigravity_parts(
        tools: Option<&str>,
        extras: &[(&str, &str)],
        brief: Option<&str>,
    ) -> Option<Self> {
        let mut sections = Vec::new();
        let mut full = Sha256::new();
        let mut offset = 0usize;

        let mut push_part = |name: String, text: &str| {
            if offset > 0 {
                full.update(b"\n\n");
                offset += 2;
            }
            sections.push(PrefixSection {
                name,
                byte_offset: offset,
                byte_len: text.len(),
                hash: short_hash(text.as_bytes()),
            });
            full.update(text.as_bytes());
            offset += text.len();
        };

        if let Some(tools) = tools.filter(|text| !text.trim().is_empty()) {
            push_part("tools_instructions".to_owned(), tools);
        }
        for (label, extra) in extras {
            if !extra.trim().is_empty() {
                push_part((*label).to_owned(), extra);
            }
        }
        if let Some(brief) = brief.filter(|text| !text.trim().is_empty()) {
            for (index, block) in brief.split("\n\n").enumerate() {
                let label = classify_brief_block(block, index);
                push_part(label, block);
            }
        }

        if sections.is_empty() {
            return None;
        }
        Some(Self {
            total_bytes: offset,
            full_hash: hex_prefix(&full.finalize()),
            sections,
        })
    }
}

impl PrefixDiff {
    pub(crate) fn compare(prev: &PrefixFingerprint, curr: &PrefixFingerprint) -> Self {
        if prev.full_hash == curr.full_hash && prev.total_bytes == curr.total_bytes {
            return Self {
                identical: true,
                reason: "prefix_stable_upstream_eviction",
                first_diverging_section: None,
                byte_offset: None,
                prev_len: prev.total_bytes,
                curr_len: curr.total_bytes,
                prev_hash: prev.full_hash.clone(),
                curr_hash: curr.full_hash.clone(),
            };
        }

        let shared = prev.sections.len().min(curr.sections.len());
        for (a, b) in prev.sections.iter().zip(&curr.sections) {
            if a.name != b.name || a.hash != b.hash || a.byte_len != b.byte_len {
                let section = if a.name == b.name {
                    a.name.clone()
                } else {
                    format!("{}->{}", a.name, b.name)
                };
                return Self {
                    identical: false,
                    reason: "section_changed",
                    first_diverging_section: Some(section),
                    byte_offset: Some(b.byte_offset),
                    prev_len: a.byte_len,
                    curr_len: b.byte_len,
                    prev_hash: a.hash.clone(),
                    curr_hash: b.hash.clone(),
                };
            }
        }

        if let Some(added) = curr.sections.get(shared) {
            Self {
                identical: false,
                reason: "section_added",
                first_diverging_section: Some(added.name.clone()),
                byte_offset: Some(added.byte_offset),
                prev_len: prev.total_bytes,
                curr_len: curr.total_bytes,
                prev_hash: prev.full_hash.clone(),
                curr_hash: added.hash.clone(),
            }
        } else if let Some(removed) = prev.sections.get(shared) {
            Self {
                identical: false,
                reason: "section_removed",
                first_diverging_section: Some(removed.name.clone()),
                byte_offset: Some(removed.byte_offset),
                prev_len: removed.byte_len,
                curr_len: curr.total_bytes,
                prev_hash: removed.hash.clone(),
                curr_hash: curr.full_hash.clone(),
            }
        } else {
            Self {
                identical: false,
                reason: "section_changed",
                first_diverging_section: None,
                byte_offset: Some(0),
                prev_len: prev.total_bytes,
                curr_len: curr.total_bytes,
                prev_hash: prev.full_hash.clone(),
                curr_hash: curr.full_hash.clone(),
            }
        }
    }
}

pub(crate) fn format_diagnostic(
    session_id: &str,
    turn_number: u64,
    usage: &CacheCliffUsage,
    diff: Option<&PrefixDiff>,
) -> String {
    let session_tag: String = session_id.chars().take(12).collect();
    match diff {
        Some(diff) => {
            let section = diff.first_diverging_section.as_deref().unwrap_or("none");
            let offset = diff
                .byte_offset
                .map_or_else(|| "none".to_owned(), |n| n.to_string());
            format!(
                "sikemux core: antigravity cache cliff session={session_tag} turn={turn_number} \
                 cache_read_pct={:.1} context_tokens={} cache_read={} cache_write={} \
                 reason={} section={section} byte_offset={offset} \
                 prev_len={} curr_len={} prev_hash={} curr_hash={}",
                usage.cache_read_pct(),
                usage.total_context,
                usage.cache_read,
                usage.cache_write,
                diff.reason,
                diff.prev_len,
                diff.curr_len,
                diff.prev_hash,
                diff.curr_hash,
            )
        }
        None => format!(
            "sikemux core: antigravity cache cliff session={session_tag} turn={turn_number} \
             cache_read_pct={:.1} context_tokens={} cache_read={} cache_write={} \
             reason=no_prefix_fingerprint",
            usage.cache_read_pct(),
            usage.total_context,
            usage.cache_read,
            usage.cache_write,
        ),
    }
}

fn classify_brief_block(block: &str, index: usize) -> String {
    let first_line = block.lines().next().unwrap_or("").trim();
    if first_line.starts_with("You are @") {
        "brief:seat".to_owned()
    } else if first_line.starts_with("Projects in this space:") {
        "brief:space_projects".to_owned()
    } else if first_line.starts_with("What Sikemux keeps")
        || first_line.starts_with("**What Sikemux keeps")
    {
        "brief:heading".to_owned()
    } else if first_line.starts_with("Follow these.") {
        "brief:note".to_owned()
    } else if first_line.starts_with("About you (all projects):") {
        "brief:personal".to_owned()
    } else if first_line.starts_with("Space (") {
        "brief:space".to_owned()
    } else if first_line.starts_with("Shared from ") {
        "brief:space_overlap".to_owned()
    } else if first_line.starts_with("Rules:") {
        "brief:rules".to_owned()
    } else if first_line.starts_with("Knowledge:") {
        "brief:knowledge".to_owned()
    } else if first_line.starts_with("Rules of goal card") {
        "brief:goal_rules".to_owned()
    } else if first_line.starts_with("Decided:") {
        "brief:decided".to_owned()
    } else if first_line.starts_with("Agent context notes:") {
        "brief:agent_notes".to_owned()
    } else if first_line.starts_with("Browser profiles:") {
        "brief:browser_profiles".to_owned()
    } else {
        format!("brief:section_{index}")
    }
}

fn short_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex_prefix(&digest)
}

fn hex_prefix(digest: &[u8]) -> String {
    let mut out = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}
