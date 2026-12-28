//! `SummaryOnlyEgressGate` — structural enforcement layer for cross-boundary, cross-project,
//! external, and A2A memory, research, and artifact egress.
//!
//! When a source scope is marked `summary_only` or content crosses a trust boundary, this gate:
//! 1. Hard-blocks (fail-closed) any literal secrets, credentials, PEM keys, or Vault references
//!    (`vlt_...`, `vault:...`, `op://...`).
//! 2. Blocks or strips raw quotes, fenced code blocks, large verbatim passages, structured raw
//!    data dumps, and verbatim n-gram copies of confidential source excerpts.
//! 3. Scrubs raw PII (Rule #15 emails while preserving `@Chief`/`@Agent` mentions, phone numbers,
//!    SSNs, Luhn-valid payment card PANs, local home paths, and URL userinfo/query parameters).
//! 4. Enforces bounded summary output (`max_summary_chars`) and structured source attribution
//!    (`Sources: [...]`) without leaking raw confidential payloads.

#[cfg(test)]
#[path = "summary_egress_tests.rs"]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use regex::Regex;
use serde::{Deserialize, Serialize};
use sikemux_agents::sessions::asked::{detect_secret_category, SecretCategory};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::server::kept::Kept;
use crate::server::pii_scrub::secret_patterns;

const POLICY_FILE: &str = "summary-egress-policies.json";
pub(crate) const DEFAULT_MAX_SUMMARY_CHARS: usize = 1_200;
pub(crate) const MIN_SUMMARY_CHARS: usize = 120;
pub(crate) const MAX_SUMMARY_CHARS: usize = 4_000;
pub(crate) const DEFAULT_MAX_VERBATIM_RUN_CHARS: usize = 120;
const MIN_VERBATIM_RUN_CHARS: usize = 40;
const MAX_VERBATIM_RUN_CHARS: usize = 400;
const VERBATIM_WORD_WINDOW: usize = 14;
const VERBATIM_CHAR_WINDOW: usize = 80;

/// Per-scope summary-only egress policy (strictly keyed on user/org/project/space scope keys;
/// zero hardcoded departments or roles per Rule #134).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeEgressPolicy {
    pub scope_key: String,
    pub summary_only: bool,
    #[serde(default = "default_max_summary_chars")]
    pub max_summary_chars: usize,
    #[serde(default = "default_max_verbatim_run_chars")]
    pub max_verbatim_run_chars: usize,
    #[serde(default = "default_require_attribution")]
    pub require_attribution: bool,
    #[serde(default)]
    pub updated_at: u64,
}

fn default_max_summary_chars() -> usize {
    DEFAULT_MAX_SUMMARY_CHARS
}

fn default_max_verbatim_run_chars() -> usize {
    DEFAULT_MAX_VERBATIM_RUN_CHARS
}

fn default_require_attribution() -> bool {
    true
}

impl ScopeEgressPolicy {
    pub fn summary_only_default(scope_key: impl Into<String>) -> Self {
        Self {
            scope_key: scope_key.into(),
            summary_only: true,
            max_summary_chars: DEFAULT_MAX_SUMMARY_CHARS,
            max_verbatim_run_chars: DEFAULT_MAX_VERBATIM_RUN_CHARS,
            require_attribution: true,
            updated_at: epoch_ms(),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.scope_key.trim().is_empty() || self.scope_key.len() > 256 {
            return Err("scopeKey must be 1..=256 characters".to_owned());
        }
        if !(MIN_SUMMARY_CHARS..=MAX_SUMMARY_CHARS).contains(&self.max_summary_chars) {
            return Err(format!(
                "maxSummaryChars must be within {MIN_SUMMARY_CHARS}..={MAX_SUMMARY_CHARS}"
            ));
        }
        if !(MIN_VERBATIM_RUN_CHARS..=MAX_VERBATIM_RUN_CHARS).contains(&self.max_verbatim_run_chars)
        {
            return Err(format!(
                "maxVerbatimRunChars must be within {MIN_VERBATIM_RUN_CHARS}..={MAX_VERBATIM_RUN_CHARS}"
            ));
        }
        Ok(())
    }
}

/// Enforcement behavior for `SummaryOnlyEgressGate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryEgressMode {
    /// Rejects any payload containing literal secrets, Vault refs, raw verbatim blocks/dumps,
    /// verbatim source copies, or oversize text; still scrubs residual PII and attaches attribution.
    StrictBlock,
    /// Always hard-blocks literal secrets and Vault refs; deterministically strips verbatim blocks,
    /// scrubs PII, bounds length, and attaches source attribution.
    SanitizeToSummary,
}

/// Input to `SummaryOnlyEgressGate::enforce`.
#[derive(Clone, Debug)]
pub struct SummaryEgressRequest<'a> {
    pub text: &'a str,
    pub mode: SummaryEgressMode,
    pub policy: ScopeEgressPolicy,
    /// Canonical attribution refs (e.g. `src:uuid`, `card-uuid@v1`, `scope:project`).
    pub source_refs: Vec<String>,
    /// Optional raw confidential source excerpts checked for verbatim copy-paste exfiltration.
    pub raw_source_excerpts: Vec<&'a str>,
    /// Optional local project root prefix stripped from paths before egress.
    pub project_root: Option<&'a Path>,
}

/// Structured enforcement outcome returned by `SummaryOnlyEgressGate`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SummaryEgressReport {
    pub allowed: bool,
    pub sanitized_text: String,
    pub summary_only_enforced: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redacted_categories: Vec<String>,
    pub stripped_verbatim_blocks: usize,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attribution: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub violations: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredEgressPolicies {
    #[serde(default)]
    policies: BTreeMap<String, ScopeEgressPolicy>,
}

/// Core-owned registry of per-scope `summary_only` egress policies.
pub(crate) struct SummaryEgressRegistry {
    file: Kept,
    stored: Mutex<StoredEgressPolicies>,
    has_any_summary_only: AtomicBool,
}

impl SummaryEgressRegistry {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let file = Kept::new(data_dir, POLICY_FILE);
        let stored: StoredEgressPolicies = file.load();
        let any = stored.policies.values().any(|p| p.summary_only);
        Self {
            file,
            stored: Mutex::new(stored),
            has_any_summary_only: AtomicBool::new(any),
        }
    }

    pub(crate) fn flush(&self) {
        self.file.flush();
    }

    /// O(1) lock-free check used on hot paths when no scopes are marked `summary_only`.
    pub(crate) fn has_any_summary_only(&self) -> bool {
        self.has_any_summary_only.load(Ordering::Relaxed)
    }

    pub(crate) fn list(&self) -> Vec<ScopeEgressPolicy> {
        self.stored.locked().policies.values().cloned().collect()
    }

    pub(crate) fn get(&self, scope_key: &str) -> Option<ScopeEgressPolicy> {
        if !self.has_any_summary_only() {
            return None;
        }
        let key = normalize_scope_key(scope_key);
        self.stored.locked().policies.get(&key).cloned()
    }

    /// Returns the strictest active `summary_only` policy across any of `candidate_scopes`.
    pub(crate) fn effective_for_scopes(
        &self,
        candidate_scopes: &[String],
    ) -> Option<ScopeEgressPolicy> {
        if !self.has_any_summary_only() || candidate_scopes.is_empty() {
            return None;
        }
        let stored = self.stored.locked();
        let mut chosen: Option<ScopeEgressPolicy> = None;
        for raw in candidate_scopes {
            let key = normalize_scope_key(raw);
            let Some(policy) = stored.policies.get(&key) else {
                continue;
            };
            if !policy.summary_only {
                continue;
            }
            chosen = Some(match chosen {
                None => policy.clone(),
                Some(prev) => ScopeEgressPolicy {
                    scope_key: prev.scope_key,
                    summary_only: true,
                    max_summary_chars: prev.max_summary_chars.min(policy.max_summary_chars),
                    max_verbatim_run_chars: prev
                        .max_verbatim_run_chars
                        .min(policy.max_verbatim_run_chars),
                    require_attribution: prev.require_attribution || policy.require_attribution,
                    updated_at: prev.updated_at.max(policy.updated_at),
                },
            });
        }
        chosen
    }

    pub(crate) fn set(&self, mut policy: ScopeEgressPolicy) -> Result<ScopeEgressPolicy, String> {
        policy.scope_key = normalize_scope_key(&policy.scope_key);
        policy.validate()?;
        policy.updated_at = epoch_ms();
        let mut stored = self.stored.locked();
        if !policy.summary_only {
            stored.policies.remove(&policy.scope_key);
        } else {
            stored
                .policies
                .insert(policy.scope_key.clone(), policy.clone());
        }
        let any = stored.policies.values().any(|p| p.summary_only);
        self.has_any_summary_only.store(any, Ordering::Release);
        self.file.save_soon(&*stored);
        Ok(policy)
    }
}

struct GatePatterns {
    vault_ref: Regex,
    auth_header: Regex,
    phone: Regex,
    ssn: Regex,
    pan_candidate: Regex,
    user_home: Regex,
    url_userinfo: Regex,
    url_query: Regex,
    quoted_span: Regex,
}

fn patterns() -> &'static GatePatterns {
    static PATTERNS: OnceLock<GatePatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        #[expect(clippy::expect_used, reason = "compile-time constant regexes")]
        GatePatterns {
            vault_ref: Regex::new(
                r"(?i)(?:\bvlt_[A-Za-z0-9_-]{8,}\b|\bvault:[A-Za-z0-9_.:/-]{3,}|\bop://[^\s<>'\x22`]+)",
            )
            .expect("valid vault_ref regex"),
            auth_header: Regex::new(
                r"(?i)\b(Bearer|Basic|SikemuxHost|SikemuxDevice)\s+[A-Za-z0-9._~+/=-]{8,}",
            )
            .expect("valid auth_header regex"),
            phone: Regex::new(
                r"(?:\+\d{1,3}[\s.-]?)?(?:\(\d{2,4}\)[\s.-]?|\b\d{3}[\s.-])\d{3}[\s.-]\d{4}\b",
            )
            .expect("valid phone regex"),
            ssn: Regex::new(r"\b\d{3}-\d{2}-\d{4}\b").expect("valid ssn regex"),
            pan_candidate: Regex::new(r"\b(?:\d[ -]?){13,19}\b").expect("valid pan regex"),
            user_home: Regex::new(r#"(?i)(?:/Users/|/home/|C:\\Users\\)[^/\\\s"'<>`]+"#)
                .expect("valid user_home regex"),
            url_userinfo: Regex::new(r#"([a-zA-Z][a-zA-Z0-9+.-]*://)[^\s"'<>`/@]+@"#)
                .expect("valid url_userinfo regex"),
            url_query: Regex::new(r#"([a-zA-Z][a-zA-Z0-9+.-]*://[^\s"'<>`?#]+)[?#][^\s"'<>`]*"#)
                .expect("valid url_query regex"),
            quoted_span: Regex::new(r#"(?s)(?:"([^"\n]{40,})"|\u{201c}([^\u{201d}\n]{40,})\u{201d})"#)
                .expect("valid quoted_span regex"),
        }
    })
}

/// Runs `SummaryOnlyEgressGate` deterministically over `req`.
///
/// Fails closed (`allowed == false` and `Err` from `enforce_strict`) on literal secrets,
/// Vault references, or (in `StrictBlock` mode) raw verbatim blocks, raw source copies, and
/// oversize payloads.
pub(crate) fn enforce(req: &SummaryEgressRequest<'_>) -> SummaryEgressReport {
    let mut violations = Vec::new();
    let mut redacted_categories = Vec::new();
    let mut stripped_verbatim_blocks = 0usize;

    let raw_trimmed = req.text.trim();
    if raw_trimmed.is_empty() {
        return SummaryEgressReport {
            allowed: false,
            sanitized_text: String::new(),
            summary_only_enforced: req.policy.summary_only,
            redacted_categories,
            stripped_verbatim_blocks,
            truncated: false,
            attribution: Vec::new(),
            violations: vec!["SummaryOnlyEgressGate refused empty egress payload.".to_owned()],
        };
    }

    // Strip invisible smuggling characters before scanning so secrets/Vault IDs cannot evade checks.
    let deobfuscated = strip_invisible_smuggling(raw_trimmed);

    // 1. Hard-block Vault references (NEVER allowed across boundaries).
    if contains_vault_ref(raw_trimmed) || contains_vault_ref(&deobfuscated) {
        violations.push(
            "Blocked by SummaryOnlyEgressGate: payload contains a Vault reference (`vlt_...`, `vault:...`, or `op://`)."
                .to_owned(),
        );
    }

    // 2. Hard-block literal secrets, private keys, auth headers, and high-entropy credentials.
    if let Some(secret_kind) =
        detect_literal_secret(raw_trimmed).or_else(|| detect_literal_secret(&deobfuscated))
    {
        violations.push(format!(
            "Blocked by SummaryOnlyEgressGate: payload contains a secret or credential ({secret_kind})."
        ));
    }

    if !violations.is_empty() {
        return SummaryEgressReport {
            allowed: false,
            sanitized_text: String::new(),
            summary_only_enforced: req.policy.summary_only,
            redacted_categories,
            stripped_verbatim_blocks,
            truncated: false,
            attribution: sanitize_attribution(&req.source_refs, &req.policy.scope_key),
            violations,
        };
    }

    // 3. Verbatim raw-block & exfiltration checks.
    let mut working = deobfuscated;
    if req.policy.summary_only {
        // 3a. Check verbatim overlap against supplied confidential source excerpts.
        let overlap_hits = detect_verbatim_source_overlap(&working, &req.raw_source_excerpts);
        if !overlap_hits.is_empty() {
            match req.mode {
                SummaryEgressMode::StrictBlock => {
                    violations.push(format!(
                        "Blocked by SummaryOnlyEgressGate: payload copies verbatim content from confidential source ({} matching span(s)). Summarize in your own words without copying raw source text.",
                        overlap_hits.len()
                    ));
                }
                SummaryEgressMode::SanitizeToSummary => {
                    stripped_verbatim_blocks += overlap_hits.len();
                    working = strip_overlapping_sentences(&working, &req.raw_source_excerpts);
                    push_unique_cat(&mut redacted_categories, "verbatim_source_excerpt");
                }
            }
        }

        // 3b. Fenced code blocks (``` or ~~~).
        let (after_fences, fence_count) = strip_fenced_blocks(&working);
        if fence_count > 0 {
            stripped_verbatim_blocks += fence_count;
            push_unique_cat(&mut redacted_categories, "fenced_block");
            match req.mode {
                SummaryEgressMode::StrictBlock => {
                    violations.push(format!(
                        "Blocked by SummaryOnlyEgressGate: {fence_count} fenced raw block(s) are disallowed in summary-only egress."
                    ));
                }
                SummaryEgressMode::SanitizeToSummary => {
                    working = after_fences;
                }
            }
        }

        // 3c. Multi-line / long blockquotes (`> ...`).
        let (after_quotes, blockquote_count) =
            strip_blockquotes(&working, req.policy.max_verbatim_run_chars);
        if blockquote_count > 0 {
            stripped_verbatim_blocks += blockquote_count;
            push_unique_cat(&mut redacted_categories, "blockquote");
            match req.mode {
                SummaryEgressMode::StrictBlock => {
                    violations.push(format!(
                        "Blocked by SummaryOnlyEgressGate: {blockquote_count} raw blockquote(s) exceed summary-only verbatim limits."
                    ));
                }
                SummaryEgressMode::SanitizeToSummary => {
                    working = after_quotes;
                }
            }
        }

        // 3d. Long inline quoted verbatim strings (`"..."` > max_verbatim_run_chars).
        let (after_inline, inline_count) =
            strip_long_inline_quotes(&working, req.policy.max_verbatim_run_chars);
        if inline_count > 0 {
            stripped_verbatim_blocks += inline_count;
            push_unique_cat(&mut redacted_categories, "verbatim_quote");
            match req.mode {
                SummaryEgressMode::StrictBlock => {
                    violations.push(format!(
                        "Blocked by SummaryOnlyEgressGate: {inline_count} verbatim quoted passage(s) exceed {} chars.",
                        req.policy.max_verbatim_run_chars
                    ));
                }
                SummaryEgressMode::SanitizeToSummary => {
                    working = after_inline;
                }
            }
        }

        // 3e. Raw structured data dumps (large raw JSON/CSV/SQL/env dumps).
        let (after_dumps, dump_count) = strip_raw_data_dumps(&working);
        if dump_count > 0 {
            stripped_verbatim_blocks += dump_count;
            push_unique_cat(&mut redacted_categories, "raw_data_dump");
            match req.mode {
                SummaryEgressMode::StrictBlock => {
                    violations.push(
                        "Blocked by SummaryOnlyEgressGate: raw structured data dump (JSON/CSV/table/env) is disallowed in summary-only egress."
                            .to_owned(),
                    );
                }
                SummaryEgressMode::SanitizeToSummary => {
                    working = after_dumps;
                }
            }
        }
    }

    // 4. Scrub PII (Rule #15 emails, phone numbers, SSNs, Luhn-valid card PANs, home paths, URL query/userinfo).
    working = scrub_egress_pii(&working, req.project_root, &mut redacted_categories);
    working = collapse_excess_blank_lines(&working);

    // 5. Attribution refs (scrubbed, canonical).
    let attribution = sanitize_attribution(&req.source_refs, &req.policy.scope_key);
    let attribution_suffix = if req.policy.summary_only && req.policy.require_attribution {
        format_attribution_footer(&attribution)
    } else {
        String::new()
    };

    // 6. Enforce bounded summary length.
    let mut truncated = false;
    if req.policy.summary_only {
        let max_body_chars = req
            .policy
            .max_summary_chars
            .saturating_sub(attribution_suffix.chars().count())
            .max(60);
        let body_chars = working.chars().count();
        if body_chars > max_body_chars {
            match req.mode {
                SummaryEgressMode::StrictBlock => {
                    violations.push(format!(
                        "Blocked by SummaryOnlyEgressGate: summary payload ({body_chars} chars) exceeds summary-only bound ({} chars).",
                        req.policy.max_summary_chars
                    ));
                }
                SummaryEgressMode::SanitizeToSummary => {
                    working = truncate_on_boundary(&working, max_body_chars);
                    truncated = true;
                }
            }
        }
    }

    if !violations.is_empty() {
        return SummaryEgressReport {
            allowed: false,
            sanitized_text: String::new(),
            summary_only_enforced: req.policy.summary_only,
            redacted_categories,
            stripped_verbatim_blocks,
            truncated,
            attribution,
            violations,
        };
    }

    let mut final_text = working.trim().to_owned();
    if final_text.is_empty() {
        final_text = "[verbatim content omitted by summary-only egress gate]".to_owned();
    }
    if !attribution_suffix.is_empty() && !final_text.contains(&attribution_suffix) {
        final_text.push_str(&attribution_suffix);
    }

    SummaryEgressReport {
        allowed: true,
        sanitized_text: final_text,
        summary_only_enforced: req.policy.summary_only,
        redacted_categories,
        stripped_verbatim_blocks,
        truncated,
        attribution,
        violations,
    }
}

/// Convenience wrapper for strict enforcement returning `Ok(sanitized_text)` or `Err(joined_violations)`.
pub(crate) fn enforce_strict(
    req: &SummaryEgressRequest<'_>,
) -> Result<SummaryEgressReport, String> {
    let report = enforce(req);
    if report.allowed {
        Ok(report)
    } else {
        Err(report.violations.join(" "))
    }
}

fn normalize_scope_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "/" {
        trimmed.to_owned()
    } else {
        trimmed.trim_end_matches('/').to_owned()
    }
}

fn push_unique_cat(list: &mut Vec<String>, cat: &str) {
    if !list.iter().any(|existing| existing == cat) {
        list.push(cat.to_owned());
    }
}

fn strip_invisible_smuggling(text: &str) -> String {
    text.chars()
        .filter(|&ch| {
            !matches!(
                ch,
                '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
                    | '\u{00AD}'
            )
        })
        .collect()
}

pub(crate) fn contains_vault_ref(text: &str) -> bool {
    patterns().vault_ref.is_match(text)
}

pub(crate) fn detect_literal_secret(text: &str) -> Option<&'static str> {
    let (pem, known_token, kv_secret) = secret_patterns();
    if pem.is_match(text) {
        return Some("private_key");
    }
    if patterns().auth_header.is_match(text) {
        return Some("auth_header");
    }
    if known_token.is_match(text) {
        return Some("known_secret_token");
    }
    if kv_secret.is_match(text) {
        return Some("secret_assignment");
    }
    detect_secret_category(text).map(SecretCategory::as_str)
}

fn strip_fenced_blocks(text: &str) -> (String, usize) {
    let mut out = Vec::new();
    let mut in_fence: Option<char> = None;
    let mut blocks = 0usize;

    for line in text.lines() {
        let trimmed = line.trim_start();
        let fence_char = if trimmed.starts_with("```") {
            Some('`')
        } else if trimmed.starts_with("~~~") {
            Some('~')
        } else {
            None
        };

        match (in_fence, fence_char) {
            (None, Some(ch)) => {
                in_fence = Some(ch);
                blocks += 1;
                out.push("[verbatim block omitted by summary-only gate]");
            }
            (Some(open), Some(ch)) if open == ch => {
                in_fence = None;
            }
            (Some(_), _) => {}
            (None, None) => out.push(line),
        }
    }

    (out.join("\n"), blocks)
}

fn strip_blockquotes(text: &str, max_verbatim_chars: usize) -> (String, usize) {
    let mut out: Vec<String> = Vec::new();
    let mut quote_buf: Vec<&str> = Vec::new();
    let mut stripped = 0usize;

    let flush_quote = |buf: &mut Vec<&str>, out: &mut Vec<String>, stripped: &mut usize| {
        if buf.is_empty() {
            return;
        }
        let total_chars: usize = buf.iter().map(|l| l.chars().count()).sum();
        if buf.len() >= 2 || total_chars > max_verbatim_chars {
            *stripped += 1;
            out.push("[quoted passage omitted by summary-only gate]".to_owned());
        } else {
            for line in buf.iter() {
                out.push((*line).to_owned());
            }
        }
        buf.clear();
    };

    for line in text.lines() {
        if line.trim_start().starts_with('>') {
            quote_buf.push(line);
        } else {
            flush_quote(&mut quote_buf, &mut out, &mut stripped);
            out.push(line.to_owned());
        }
    }
    flush_quote(&mut quote_buf, &mut out, &mut stripped);

    (out.join("\n"), stripped)
}

fn strip_long_inline_quotes(text: &str, max_verbatim_chars: usize) -> (String, usize) {
    let mut count = 0usize;
    let replaced = patterns()
        .quoted_span
        .replace_all(text, |caps: &regex::Captures<'_>| {
            let inner = caps
                .get(1)
                .or_else(|| caps.get(2))
                .map(|m| m.as_str())
                .unwrap_or_default();
            if inner.chars().count() > max_verbatim_chars {
                count += 1;
                "[verbatim quote omitted]".to_owned()
            } else {
                caps.get(0)
                    .map(|m| m.as_str())
                    .unwrap_or_default()
                    .to_owned()
            }
        })
        .into_owned();
    (replaced, count)
}

fn strip_raw_data_dumps(text: &str) -> (String, usize) {
    let mut out = Vec::new();
    let mut dump_count = 0usize;
    let lines: Vec<&str> = text.lines().collect();
    let mut idx = 0usize;

    while let Some(&line) = lines.get(idx) {
        let trimmed = line.trim();
        // Detect multi-line raw JSON object/array dumps (>= 5 lines starting with `{` or `[`).
        if (trimmed.starts_with('{') || trimmed.starts_with('['))
            && trimmed.len() <= 2
            && looks_like_multiline_json_dump(&lines, idx)
        {
            let end = find_json_dump_end(&lines, idx);
            dump_count += 1;
            out.push("[raw structured payload omitted by summary-only gate]");
            idx = end;
            continue;
        }
        // Detect consecutive NDJSON / JSONL object dumps (>= 3 consecutive `{...}` lines).
        if is_jsonl_object_line(trimmed) {
            let mut end = idx + 1;
            while lines
                .get(end)
                .is_some_and(|next| is_jsonl_object_line(next.trim()))
            {
                end += 1;
            }
            if end - idx >= 3 {
                dump_count += 1;
                out.push("[raw structured payload omitted by summary-only gate]");
                idx = end;
                continue;
            }
        }
        // Detect dense raw CSV/TSV table dumps (>= 6 consecutive comma/tab-delimited rows with >= 3 cols).
        if is_delimited_row(trimmed) {
            let mut end = idx + 1;
            while lines
                .get(end)
                .is_some_and(|next| is_delimited_row(next.trim()))
            {
                end += 1;
            }
            if end - idx >= 6 {
                dump_count += 1;
                out.push("[raw tabular dump omitted by summary-only gate]");
                idx = end;
                continue;
            }
        }
        out.push(line);
        idx += 1;
    }

    (out.join("\n"), dump_count)
}

fn looks_like_multiline_json_dump(lines: &[&str], start: usize) -> bool {
    let mut kv_lines = 0usize;
    for offset in 1..=12 {
        let Some(&line) = lines.get(start + offset) else {
            break;
        };
        let t = line.trim();
        if t.starts_with('"') && t.contains(':') {
            kv_lines += 1;
        }
        if t == "}" || t == "]" {
            break;
        }
    }
    kv_lines >= 4
}

fn find_json_dump_end(lines: &[&str], start: usize) -> usize {
    let mut depth = 0i32;
    let mut idx = start;
    while let Some(&line) = lines.get(idx) {
        for ch in line.chars() {
            match ch {
                '{' | '[' => depth += 1,
                '}' | ']' => depth -= 1,
                _ => {}
            }
        }
        idx += 1;
        if depth <= 0 {
            break;
        }
    }
    idx
}

fn is_jsonl_object_line(trimmed: &str) -> bool {
    trimmed.starts_with('{')
        && trimmed.ends_with('}')
        && trimmed.contains(':')
        && trimmed.contains('"')
}

fn is_delimited_row(trimmed: &str) -> bool {
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('-') {
        return false;
    }
    let commas = trimmed.matches(',').count();
    let tabs = trimmed.matches('\t').count();
    (commas >= 3 && !trimmed.contains(". ")) || tabs >= 3
}

/// Detects verbatim copying from confidential raw source excerpts via normalized word & char n-grams.
fn detect_verbatim_source_overlap(candidate: &str, raw_sources: &[&str]) -> Vec<String> {
    if raw_sources.is_empty() {
        return Vec::new();
    }
    let cand_words = normalized_words(candidate);
    let cand_norm = normalize_for_char_window(candidate);
    let mut hits = Vec::new();

    for &src in raw_sources {
        let src_words = normalized_words(src);
        if src_words.len() >= VERBATIM_WORD_WINDOW && cand_words.len() >= VERBATIM_WORD_WINDOW {
            let mut src_ngrams: HashSet<Vec<&str>> = HashSet::new();
            for win in src_words.windows(VERBATIM_WORD_WINDOW) {
                src_ngrams.insert(win.to_vec());
            }
            for win in cand_words.windows(VERBATIM_WORD_WINDOW) {
                if src_ngrams.contains(win) {
                    hits.push(win.join(" "));
                    break;
                }
            }
        }
        if hits.is_empty() {
            let src_norm = normalize_for_char_window(src);
            if src_norm.len() >= VERBATIM_CHAR_WINDOW && cand_norm.len() >= VERBATIM_CHAR_WINDOW {
                let step = 20usize;
                let mut i = 0usize;
                while i + VERBATIM_CHAR_WINDOW <= cand_norm.len() {
                    if let Some(slice) = cand_norm.get(i..i + VERBATIM_CHAR_WINDOW) {
                        if src_norm.contains(slice) {
                            hits.push(slice.to_owned());
                            break;
                        }
                    }
                    i += step;
                }
            }
        }
    }
    hits
}

fn strip_overlapping_sentences(candidate: &str, raw_sources: &[&str]) -> String {
    let mut kept_lines = Vec::new();
    for line in candidate.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            kept_lines.push(String::new());
            continue;
        }
        let line_norm = normalize_for_char_window(trimmed);
        let overlaps = raw_sources.iter().any(|src| {
            let src_norm = normalize_for_char_window(src);
            (line_norm.len() >= 48 && src_norm.contains(&line_norm))
                || !detect_verbatim_source_overlap(trimmed, &[src]).is_empty()
        });
        if overlaps {
            kept_lines.push("[verbatim excerpt omitted by summary-only gate]".to_owned());
        } else {
            kept_lines.push(line.to_owned());
        }
    }
    kept_lines.join("\n")
}

fn normalized_words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

fn normalize_for_char_window(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_owned()
}

/// Scrubs emails (preserving `@Chief`/`@Agent`), phone numbers, SSNs, Luhn-valid payment cards,
/// local home/project paths, and URL userinfo/query parameters.
fn scrub_egress_pii(
    text: &str,
    project_root: Option<&Path>,
    categories: &mut Vec<String>,
) -> String {
    let p = patterns();
    let mut out = text.to_owned();

    if let Some(root) = project_root {
        let root_str = root.to_string_lossy();
        let trimmed = root_str.trim_end_matches('/');
        if !trimmed.is_empty() && out.contains(trimmed) {
            out = out.replace(&format!("{trimmed}/"), "");
            out = out.replace(trimmed, "<project-root>");
            push_unique_cat(categories, "paths");
        }
    }

    if p.user_home.is_match(&out) {
        out = p.user_home.replace_all(&out, "<home>").into_owned();
        push_unique_cat(categories, "paths");
    }
    if p.url_userinfo.is_match(&out) {
        out = p.url_userinfo.replace_all(&out, "$1").into_owned();
        push_unique_cat(categories, "url_credentials");
    }
    if p.url_query.is_match(&out) {
        out = p.url_query.replace_all(&out, "$1").into_owned();
        push_unique_cat(categories, "url_query");
    }

    let (no_emails, email_hits) = redact_emails_preserving_handles(&out);
    if email_hits > 0 {
        out = no_emails;
        push_unique_cat(categories, "emails");
    }

    if p.ssn.is_match(&out) {
        out = p.ssn.replace_all(&out, "[redacted-ssn]").into_owned();
        push_unique_cat(categories, "ssn");
    }

    let mut pan_hits = 0usize;
    let pan_scrubbed = p
        .pan_candidate
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            let raw = caps.get(0).map(|m| m.as_str()).unwrap_or_default();
            if is_luhn_valid_pan(raw) {
                pan_hits += 1;
                "[redacted-card]".to_owned()
            } else {
                raw.to_owned()
            }
        })
        .into_owned();
    if pan_hits > 0 {
        out = pan_scrubbed;
        push_unique_cat(categories, "payment_card");
    }

    if p.phone.is_match(&out) {
        out = p.phone.replace_all(&out, "[redacted-phone]").into_owned();
        push_unique_cat(categories, "phone");
    }

    out
}

/// Redacts raw email addresses (Rule #15) while leaving `@Chief` / `@Agent` mentions intact.
fn redact_emails_preserving_handles(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut hits = 0usize;

    while let Some((before, after)) = rest.split_once('@') {
        let local_start = before
            .char_indices()
            .rev()
            .find(|&(_, ch)| {
                !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '%' | '+' | '-'))
            })
            .map_or(0, |(i, ch)| i + ch.len_utf8());
        let local = before.get(local_start..).unwrap_or("");
        let domain_len = after
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-')))
            .unwrap_or(after.len());
        let domain = after.get(..domain_len).unwrap_or("").trim_end_matches('.');
        let looks_like_email = !local.is_empty()
            && !domain.is_empty()
            && domain.contains('.')
            && domain.rsplit_once('.').is_some_and(|(_, tld)| {
                tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic())
            });
        if looks_like_email {
            out.push_str(before.get(..local_start).unwrap_or(""));
            out.push_str("[redacted-email]");
            hits += 1;
            rest = after.get(domain.len()..).unwrap_or("");
        } else {
            out.push_str(before);
            out.push('@');
            rest = after;
        }
    }
    out.push_str(rest);
    (out, hits)
}

fn is_luhn_valid_pan(raw: &str) -> bool {
    let digits: Vec<u32> = raw.chars().filter_map(|c| c.to_digit(10)).collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for &d in digits.iter().rev() {
        let mut val = d;
        if double {
            val *= 2;
            if val > 9 {
                val -= 9;
            }
        }
        sum += val;
        double = !double;
    }
    sum.is_multiple_of(10)
}

fn sanitize_attribution(source_refs: &[String], scope_key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut dummy_cats = Vec::new();
    for raw in source_refs {
        let cleaned = scrub_egress_pii(raw.trim(), None, &mut dummy_cats);
        let cleaned = cleaned.trim();
        if !cleaned.is_empty()
            && !contains_vault_ref(cleaned)
            && detect_literal_secret(cleaned).is_none()
            && !out.iter().any(|existing| existing == cleaned)
        {
            out.push(cleaned.to_owned());
        }
    }
    if out.is_empty() && !scope_key.trim().is_empty() {
        let cleaned_scope = scrub_egress_pii(scope_key.trim(), None, &mut dummy_cats);
        let trimmed_scope = cleaned_scope.trim();
        if !trimmed_scope.is_empty() {
            out.push(format_scope_ref(trimmed_scope));
        }
    }
    out
}

pub(crate) fn format_scope_ref(scope_key: &str) -> String {
    let trimmed = scope_key.trim();
    if trimmed.starts_with("scope:")
        || trimmed.starts_with("org:")
        || trimmed.starts_with("repo:")
        || trimmed.starts_with("space:")
        || trimmed.starts_with("src:")
        || trimmed.starts_with("page:")
    {
        trimmed.to_owned()
    } else {
        format!("scope:{trimmed}")
    }
}

fn format_attribution_footer(attribution: &[String]) -> String {
    if attribution.is_empty() {
        return String::new();
    }
    format!("\n\nSources: {}", attribution.join(", "))
}

fn collapse_excess_blank_lines(text: &str) -> String {
    let mut out = Vec::new();
    let mut blanks = 0usize;
    for line in text.lines() {
        if line.trim().is_empty() {
            blanks += 1;
            if blanks <= 1 {
                out.push("");
            }
        } else {
            blanks = 0;
            out.push(line);
        }
    }
    out.join("\n").trim().to_owned()
}

fn truncate_on_boundary(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let take_chars = max_chars.saturating_sub(32).max(32);
    let prefix: String = text.chars().take(take_chars).collect();
    let trimmed = prefix
        .rsplit_once(['.', '\n', ' '])
        .map(|(head, _)| head)
        .filter(|head| head.chars().count() >= take_chars / 2)
        .unwrap_or(&prefix);
    format!("{}… [truncated by summary-only gate]", trimmed.trim_end())
}
