//! Pure-Rust, zero-dependency in-memory BM25 + exact-name/prefix boost index for deferred
//! external MCP tool discovery.
//!
//! Keeps upfront prompt tool overhead flat even when 10+ third-party MCP servers are connected:
//! external server catalogs are indexed incrementally by server ID, unchanged servers skip
//! re-indexing in O(1), and disconnected servers are evicted incrementally without rebuilding
//! the full corpus.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const BM25_K1: f64 = 1.5;
const BM25_B: f64 = 0.75;
const EXACT_NAME_BOOST: f64 = 100.0;
const PREFIX_NAME_BOOST: f64 = 25.0;
const EXACT_SERVER_BOOST: f64 = 12.0;
const TOKEN_PREFIX_BOOST: f64 = 4.0;
const DEFAULT_LIMIT: usize = 10;

/// Metadata for one external MCP tool stored in the discovery index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalMcpToolDoc {
    pub server_id: String,
    pub server_name: String,
    pub server_slug: String,
    pub tool_name: String,
    pub raw_tool_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub parameter_names: Vec<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub schema_hash: String,
}

/// Ranked discovery match returned by [`ExternalMcpSearchIndex::search`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalMcpToolHit {
    pub server_id: String,
    pub server_name: String,
    pub server_slug: String,
    pub tool_name: String,
    pub raw_tool_name: String,
    pub description: String,
    pub parameter_names: Vec<String>,
    pub read_only: bool,
    pub score: f64,
}

/// Snapshot counters for the in-memory external MCP discovery index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalMcpIndexStats {
    pub server_count: usize,
    pub tool_count: usize,
    pub version: u64,
}

struct IndexedDoc {
    doc: ExternalMcpToolDoc,
    tool_name_lower: String,
    raw_tool_name_lower: String,
    server_slug_lower: String,
    server_name_lower: String,
    qualified_underscore_lower: String,
    qualified_dot_lower: String,
    name_tokens: Vec<String>,
    term_freqs: HashMap<String, usize>,
    length: usize,
}

struct IndexedServer {
    fingerprint: String,
    docs: Vec<IndexedDoc>,
}

/// In-memory incremental BM25 + exact-name/prefix boost index over external MCP tool catalogs.
#[derive(Default)]
pub struct ExternalMcpSearchIndex {
    servers: HashMap<String, IndexedServer>,
    doc_freqs: HashMap<String, usize>,
    total_docs: usize,
    total_doc_len: usize,
    version: u64,
}

impl ExternalMcpSearchIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> ExternalMcpIndexStats {
        ExternalMcpIndexStats {
            server_count: self.servers.len(),
            tool_count: self.total_docs,
            version: self.version,
        }
    }

    /// Incrementally upserts one external MCP server's tools.
    ///
    /// Returns `false` (no-op) when the server's catalog fingerprint is unchanged.
    pub fn upsert_server(&mut self, server_id: String, tools: Vec<ExternalMcpToolDoc>) -> bool {
        if tools.is_empty() {
            return self.remove_server(&server_id);
        }
        let fingerprint = server_catalog_fingerprint(&tools);
        if self
            .servers
            .get(&server_id)
            .is_some_and(|existing| existing.fingerprint == fingerprint)
        {
            return false;
        }
        self.remove_server_inner(&server_id);

        let mut indexed = Vec::with_capacity(tools.len());
        for doc in tools {
            let entry = build_indexed_doc(doc);
            self.total_docs += 1;
            self.total_doc_len += entry.length;
            for term in entry.term_freqs.keys() {
                *self.doc_freqs.entry(term.clone()).or_insert(0) += 1;
            }
            indexed.push(entry);
        }

        self.servers.insert(
            server_id,
            IndexedServer {
                fingerprint,
                docs: indexed,
            },
        );
        self.version = self.version.saturating_add(1);
        true
    }

    /// Incrementally removes a disconnected external MCP server from the index.
    pub fn remove_server(&mut self, server_id: &str) -> bool {
        if self.remove_server_inner(server_id) {
            self.version = self.version.saturating_add(1);
            true
        } else {
            false
        }
    }

    /// Synchronizes the index to match `servers`, evicting disconnected servers and
    /// incrementally re-indexing only servers whose tool catalog changed.
    pub fn sync_servers(&mut self, servers: HashMap<String, Vec<ExternalMcpToolDoc>>) -> bool {
        let mut changed = false;
        let stale: Vec<String> = self
            .servers
            .keys()
            .filter(|id| !servers.contains_key(*id))
            .cloned()
            .collect();
        for id in stale {
            if self.remove_server_inner(&id) {
                changed = true;
            }
        }
        for (server_id, tools) in servers {
            if tools.is_empty() {
                if self.remove_server_inner(&server_id) {
                    changed = true;
                }
                continue;
            }
            let fingerprint = server_catalog_fingerprint(&tools);
            if self
                .servers
                .get(&server_id)
                .is_some_and(|existing| existing.fingerprint == fingerprint)
            {
                continue;
            }
            self.remove_server_inner(&server_id);
            let mut indexed = Vec::with_capacity(tools.len());
            for doc in tools {
                let entry = build_indexed_doc(doc);
                self.total_docs += 1;
                self.total_doc_len += entry.length;
                for term in entry.term_freqs.keys() {
                    *self.doc_freqs.entry(term.clone()).or_insert(0) += 1;
                }
                indexed.push(entry);
            }
            self.servers.insert(
                server_id,
                IndexedServer {
                    fingerprint,
                    docs: indexed,
                },
            );
            changed = true;
        }
        if changed {
            self.version = self.version.saturating_add(1);
        }
        changed
    }

    /// Searches indexed external MCP tools using Okapi BM25 combined with exact-name and
    /// prefix boosts.
    pub fn search(&self, query: &str, limit: usize) -> Vec<ExternalMcpToolHit> {
        let trimmed = query.trim();
        if trimmed.is_empty() || self.total_docs == 0 {
            return Vec::new();
        }
        let max_hits = if limit == 0 { DEFAULT_LIMIT } else { limit };
        let query_terms = unique_query_terms(trimmed);
        if query_terms.is_empty() {
            return Vec::new();
        }

        let q_lower = trimmed.to_ascii_lowercase();
        let q_snake = normalize_identifier(&q_lower);
        let total_docs = self.total_docs as f64;
        let avg_len = (self.total_doc_len as f64 / total_docs).max(1.0);

        let mut hits = Vec::new();
        for server in self.servers.values() {
            for doc in &server.docs {
                let mut score = 0.0f64;
                let dl = doc.length as f64;

                for term in &query_terms {
                    let tf = doc.term_freqs.get(term.as_str()).copied().unwrap_or(0) as f64;
                    if tf > 0.0 {
                        let df = self.doc_freqs.get(term.as_str()).copied().unwrap_or(0) as f64;
                        let idf = ((total_docs - df + 0.5) / (df + 0.5) + 1.0).ln();
                        let norm = tf * (BM25_K1 + 1.0)
                            / (tf + BM25_K1 * (1.0 - BM25_B + BM25_B * (dl / avg_len)));
                        score += idf * norm;
                    } else if term.len() >= 2
                        && doc
                            .name_tokens
                            .iter()
                            .any(|token| token.starts_with(term.as_str()))
                    {
                        score += TOKEN_PREFIX_BOOST;
                    }
                }

                let exact_name = doc.tool_name_lower == q_lower
                    || doc.tool_name_lower == q_snake
                    || doc.raw_tool_name_lower == q_lower
                    || doc.raw_tool_name_lower == q_snake
                    || doc.qualified_underscore_lower == q_snake
                    || doc.qualified_dot_lower == q_lower;
                if exact_name {
                    score += EXACT_NAME_BOOST;
                } else if !q_snake.is_empty()
                    && (doc.tool_name_lower.starts_with(&q_snake)
                        || doc.raw_tool_name_lower.starts_with(&q_snake)
                        || doc.qualified_underscore_lower.starts_with(&q_snake))
                {
                    score += PREFIX_NAME_BOOST;
                }

                if doc.server_slug_lower == q_lower
                    || doc.server_slug_lower == q_snake
                    || doc.server_name_lower == q_lower
                {
                    score += EXACT_SERVER_BOOST;
                }

                if score > 0.0 {
                    hits.push(ExternalMcpToolHit {
                        server_id: doc.doc.server_id.clone(),
                        server_name: doc.doc.server_name.clone(),
                        server_slug: doc.doc.server_slug.clone(),
                        tool_name: doc.doc.tool_name.clone(),
                        raw_tool_name: doc.doc.raw_tool_name.clone(),
                        description: doc.doc.description.clone(),
                        parameter_names: doc.doc.parameter_names.clone(),
                        read_only: doc.doc.read_only,
                        score,
                    });
                }
            }
        }

        sikemux_base::sort::by(&mut hits, |a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.tool_name.cmp(&b.tool_name))
                .then_with(|| a.server_id.cmp(&b.server_id))
        });
        hits.truncate(max_hits);
        hits
    }

    fn remove_server_inner(&mut self, server_id: &str) -> bool {
        let Some(removed) = self.servers.remove(server_id) else {
            return false;
        };
        for doc in removed.docs {
            self.total_docs = self.total_docs.saturating_sub(1);
            self.total_doc_len = self.total_doc_len.saturating_sub(doc.length);
            for term in doc.term_freqs.keys() {
                if let Some(count) = self.doc_freqs.get_mut(term) {
                    if *count <= 1 {
                        self.doc_freqs.remove(term);
                    } else {
                        *count -= 1;
                    }
                }
            }
        }
        true
    }
}

/// Thread-safe handle owned by `Core` for incremental external MCP tool discovery.
#[derive(Default)]
pub struct McpDiscoveryIndex {
    inner: Mutex<ExternalMcpSearchIndex>,
}

impl McpDiscoveryIndex {
    pub fn upsert_server(&self, server_id: String, tools: Vec<ExternalMcpToolDoc>) -> bool {
        self.lock().upsert_server(server_id, tools)
    }

    pub fn remove_server(&self, server_id: &str) -> bool {
        self.lock().remove_server(server_id)
    }

    pub fn sync_servers(&self, servers: HashMap<String, Vec<ExternalMcpToolDoc>>) -> bool {
        self.lock().sync_servers(servers)
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<ExternalMcpToolHit> {
        self.lock().search(query, limit)
    }

    pub fn stats(&self) -> ExternalMcpIndexStats {
        self.lock().stats()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ExternalMcpSearchIndex> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn build_indexed_doc(doc: ExternalMcpToolDoc) -> IndexedDoc {
    let mut term_freqs: HashMap<String, usize> = HashMap::new();
    let mut length = 0usize;
    let mut name_tokens = Vec::new();
    let mut seen_name_tokens = HashSet::new();

    for token in tokenize(&doc.tool_name)
        .into_iter()
        .chain(tokenize(&doc.raw_tool_name))
    {
        if seen_name_tokens.insert(token.clone()) {
            name_tokens.push(token.clone());
        }
        *term_freqs.entry(token).or_insert(0) += 3;
        length += 3;
    }
    for token in tokenize(&doc.server_name)
        .into_iter()
        .chain(tokenize(&doc.server_slug))
    {
        *term_freqs.entry(token).or_insert(0) += 2;
        length += 2;
    }
    for token in tokenize(&doc.description) {
        *term_freqs.entry(token).or_insert(0) += 1;
        length += 1;
    }
    for param in &doc.parameter_names {
        for token in tokenize(param) {
            *term_freqs.entry(token).or_insert(0) += 1;
            length += 1;
        }
    }

    let tool_name_lower = doc.tool_name.to_ascii_lowercase();
    let raw_tool_name_lower = doc.raw_tool_name.to_ascii_lowercase();
    let server_slug_lower = doc.server_slug.to_ascii_lowercase();
    let server_name_lower = doc.server_name.to_ascii_lowercase();
    let qualified_underscore_lower = format!("{server_slug_lower}_{raw_tool_name_lower}");
    let qualified_dot_lower = format!("{server_slug_lower}.{raw_tool_name_lower}");

    IndexedDoc {
        doc,
        tool_name_lower,
        raw_tool_name_lower,
        server_slug_lower,
        server_name_lower,
        qualified_underscore_lower,
        qualified_dot_lower,
        name_tokens,
        term_freqs,
        length,
    }
}

fn server_catalog_fingerprint(tools: &[ExternalMcpToolDoc]) -> String {
    let mut hasher = Sha256::new();
    for tool in tools {
        hasher.update(tool.server_id.as_bytes());
        hasher.update(b"\0");
        hasher.update(tool.server_name.as_bytes());
        hasher.update(b"\0");
        hasher.update(tool.server_slug.as_bytes());
        hasher.update(b"\0");
        hasher.update(tool.tool_name.as_bytes());
        hasher.update(b"\0");
        hasher.update(tool.raw_tool_name.as_bytes());
        hasher.update(b"\0");
        hasher.update(tool.description.as_bytes());
        hasher.update(b"\0");
        hasher.update(tool.schema_hash.as_bytes());
        hasher.update(b"\0");
        hasher.update([u8::from(tool.read_only)]);
        for param in &tool.parameter_names {
            hasher.update(param.as_bytes());
            hasher.update(b",");
        }
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

fn normalize_identifier(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_sep = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    out.trim_end_matches('_').to_owned()
}

/// Splits an identifier or prose phrase into lowercase alphanumeric tokens, respecting
/// underscores, hyphens, punctuation, and camelCase boundaries.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();

    for (idx, &ch) in chars.iter().enumerate() {
        if ch.is_ascii_alphanumeric() {
            let prev = idx.checked_sub(1).and_then(|i| chars.get(i)).copied();
            let next = chars.get(idx + 1).copied();
            let camel_split = ch.is_ascii_uppercase()
                && !current.is_empty()
                && (prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
                    || (prev.is_some_and(|p| p.is_ascii_uppercase())
                        && next.is_some_and(|n| n.is_ascii_lowercase())));
            if camel_split {
                flush_token(&mut current, &mut tokens, 2);
            }
            current.push(ch.to_ascii_lowercase());
        } else if !current.is_empty() {
            flush_token(&mut current, &mut tokens, 2);
        }
    }
    if !current.is_empty() {
        flush_token(&mut current, &mut tokens, 2);
    }
    tokens
}

fn unique_query_terms(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut terms = Vec::new();
    for term in tokenize(query) {
        if seen.insert(term.clone()) {
            terms.push(term);
        }
    }
    terms
}

fn flush_token(current: &mut String, tokens: &mut Vec<String>, min_len: usize) {
    if current.len() >= min_len {
        tokens.push(std::mem::take(current));
    } else {
        current.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(server: &str, tool: &str, raw: &str, desc: &str, params: &[&str]) -> ExternalMcpToolDoc {
        ExternalMcpToolDoc {
            server_id: format!("mcp.{server}"),
            server_name: server.to_owned(),
            server_slug: server.to_owned(),
            tool_name: tool.to_owned(),
            raw_tool_name: raw.to_owned(),
            description: desc.to_owned(),
            parameter_names: params.iter().map(|s| (*s).to_owned()).collect(),
            read_only: false,
            schema_hash: format!("hash-{tool}"),
        }
    }

    #[test]
    fn exact_tool_name_and_prefix_boost_outrank_description_only_matches() {
        let mut index = ExternalMcpSearchIndex::new();
        index.upsert_server(
            "mcp.notion".into(),
            vec![
                doc(
                    "notion",
                    "notion_search_pages",
                    "search_pages",
                    "Find workspace documents",
                    &["query", "pageSize"],
                ),
                doc(
                    "notion",
                    "notion_append_blocks",
                    "append_blocks",
                    "Append blocks to pages after calling search_pages or notion_search_pages",
                    &["pageId", "children"],
                ),
            ],
        );

        let exact = index.search("notion_search_pages", 5);
        assert_eq!(
            exact.first().map(|h| h.tool_name.as_str()),
            Some("notion_search_pages")
        );
        assert!(exact.first().is_some_and(|h| h.score >= EXACT_NAME_BOOST));

        let raw_exact = index.search("search_pages", 5);
        assert_eq!(
            raw_exact.first().map(|h| h.tool_name.as_str()),
            Some("notion_search_pages")
        );

        let prefix = index.search("notion_search", 5);
        assert_eq!(
            prefix.first().map(|h| h.tool_name.as_str()),
            Some("notion_search_pages")
        );
        assert!(prefix.first().is_some_and(|h| h.score >= PREFIX_NAME_BOOST));
    }

    #[test]
    fn bm25_recalls_multi_term_descriptions_and_camel_case_parameters() {
        let mut index = ExternalMcpSearchIndex::new();
        index.upsert_server(
            "mcp.stripe".into(),
            vec![
                doc(
                    "stripe",
                    "stripe_create_refund",
                    "create_refund",
                    "Issue a partial or full customer refund for a settled payment charge",
                    &["paymentIntentId", "amountCents", "reason"],
                ),
                doc(
                    "stripe",
                    "stripe_list_customers",
                    "list_customers",
                    "List billing customers in the account",
                    &["email", "limit"],
                ),
            ],
        );
        index.upsert_server(
            "mcp.sentry".into(),
            vec![doc(
                "sentry",
                "sentry_list_issues",
                "list_issues",
                "List crash stack traces and unresolved exceptions",
                &["projectSlug", "environment"],
            )],
        );

        let hits = index.search("customer refund payment intent", 5);
        assert_eq!(
            hits.first().map(|h| h.tool_name.as_str()),
            Some("stripe_create_refund")
        );

        let sentry_hits = index.search("stack traces exceptions", 5);
        assert_eq!(
            sentry_hits.first().map(|h| h.tool_name.as_str()),
            Some("sentry_list_issues")
        );

        assert!(index.search("", 5).is_empty());
        assert!(index.search("   ", 5).is_empty());
        assert!(index.search("nonexistent_quantum_flux_tool", 5).is_empty());
    }

    #[test]
    fn incremental_upsert_remove_and_sync_scales_cleanly_across_many_servers() {
        let mut index = ExternalMcpSearchIndex::new();
        let mut batch = HashMap::new();
        for s in 0..15 {
            let server = format!("srv{s}");
            let mut tools = Vec::new();
            for t in 0..12 {
                tools.push(doc(
                    &server,
                    &format!("{server}_action_{t}"),
                    &format!("action_{t}"),
                    &format!("Perform workflow operation {t} on connector {server}"),
                    &["targetId", "payload"],
                ));
            }
            batch.insert(format!("mcp.{server}"), tools);
        }

        assert!(index.sync_servers(batch.clone()));
        assert_eq!(index.stats().server_count, 15);
        assert_eq!(index.stats().tool_count, 180);
        let v1 = index.stats().version;

        // Identical sync is an O(1) fingerprint no-op that does not bump version.
        assert!(!index.sync_servers(batch));
        assert_eq!(index.stats().version, v1);

        // Updating one server changes only that server's entries.
        assert!(index.upsert_server(
            "mcp.srv7".into(),
            vec![doc(
                "srv7",
                "srv7_deploy_release",
                "deploy_release",
                "Roll out canary deployment to edge cluster",
                &["releaseTag"],
            )],
        ));
        assert_eq!(index.stats().version, v1 + 1);
        assert_eq!(index.stats().tool_count, 169);

        let hits = index.search("canary deployment edge cluster", 5);
        assert_eq!(
            hits.first().map(|h| h.tool_name.as_str()),
            Some("srv7_deploy_release")
        );

        // Removing a server evicts its tools cleanly from search results and DF table.
        assert!(index.remove_server("mcp.srv7"));
        assert!(index.search("canary deployment edge cluster", 5).is_empty());
        assert_eq!(index.stats().server_count, 14);
        assert_eq!(index.stats().tool_count, 168);
    }
}
