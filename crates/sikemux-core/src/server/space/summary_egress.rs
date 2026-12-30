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

#[derive(Default)]
struct RegistryState {
    stored: StoredEgressPolicies,
    fail_closed_reason: Option<String>,
}

/// Core-owned registry of per-scope `summary_only` egress policies.
pub(crate) struct SummaryEgressRegistry {
    file: Kept,
    state: Mutex<RegistryState>,
    has_any_summary_only: AtomicBool,
}

impl SummaryEgressRegistry {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let file = Kept::new(data_dir, POLICY_FILE);
        let (stored, fail_closed_reason) = load_strict_egress_policies(data_dir);
        let any = fail_closed_reason.is_some() || stored.policies.values().any(|p| p.summary_only);
        Self {
            file,
            state: Mutex::new(RegistryState {
                stored,
                fail_closed_reason,
            }),
            has_any_summary_only: AtomicBool::new(any),
        }
    }

    pub(crate) fn fail_closed_reason(&self) -> Option<String> {
        self.state.locked().fail_closed_reason.clone()
    }

    pub(crate) fn flush(&self) {
        self.file.flush();
    }

    /// O(1) lock-free check used on hot paths when no scopes are marked `summary_only`.
    pub(crate) fn has_any_summary_only(&self) -> bool {
        self.has_any_summary_only.load(Ordering::Acquire)
    }

    pub(crate) fn list(&self) -> Vec<ScopeEgressPolicy> {
        self.state
            .locked()
            .stored
            .policies
            .values()
            .cloned()
            .collect()
    }

    pub(crate) fn get(&self, scope_key: &str) -> Option<ScopeEgressPolicy> {
        if !self.has_any_summary_only() {
            return None;
        }
        let key = normalize_scope_key(scope_key);
        let state = self.state.locked();
        if state.fail_closed_reason.is_some() {
            return Some(ScopeEgressPolicy::summary_only_default(key));
        }
        if let Some(exact) = state.stored.policies.get(&key) {
            return Some(exact.clone());
        }
        if key.starts_with('/') {
            let target_canon = canonical_scope_path(&key);
            for policy in state.stored.policies.values() {
                if policy.scope_key.starts_with('/')
                    && canonical_scope_path(&policy.scope_key) == target_canon
                {
                    return Some(policy.clone());
                }
            }
        }
        None
    }

    /// Returns the strictest active `summary_only` policy across any of `candidate_scopes`.
    pub(crate) fn effective_for_scopes(
        &self,
        candidate_scopes: &[String],
    ) -> Option<ScopeEgressPolicy> {
        if !self.has_any_summary_only() || candidate_scopes.is_empty() {
            return None;
        }
        let state = self.state.locked();
        if state.fail_closed_reason.is_some() {
            let key = candidate_scopes
                .first()
                .map(|s| normalize_scope_key(s))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "corrupt-policy-fail-closed".to_owned());
            return Some(ScopeEgressPolicy::summary_only_default(key));
        }
        let mut candidate_keys: HashSet<String> =
            HashSet::with_capacity(candidate_scopes.len() * 2);
        let mut has_path_candidate = false;
        for raw in candidate_scopes {
            let key = normalize_scope_key(raw);
            if key.is_empty() {
                continue;
            }
            if key.starts_with('/') {
                has_path_candidate = true;
                candidate_keys.insert(canonical_scope_path(&key));
            }
            candidate_keys.insert(key);
        }
        let mut chosen: Option<ScopeEgressPolicy> = None;
        for policy in state.stored.policies.values() {
            if !policy.summary_only {
                continue;
            }
            let matched = candidate_keys.contains(&policy.scope_key)
                || (has_path_candidate
                    && policy.scope_key.starts_with('/')
                    && candidate_keys.contains(&canonical_scope_path(&policy.scope_key)));
            if !matched {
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
        let mut state = self.state.locked();
        if !policy.summary_only {
            state.stored.policies.remove(&policy.scope_key);
        } else {
            state
                .stored
                .policies
                .insert(policy.scope_key.clone(), policy.clone());
        }
        state.fail_closed_reason = None;
        let any = state.stored.policies.values().any(|p| p.summary_only);
        self.has_any_summary_only.store(any, Ordering::Release);
        self.file.save_soon(&state.stored);
        Ok(policy)
    }
}

fn load_strict_egress_policies(data_dir: Option<&Path>) -> (StoredEgressPolicies, Option<String>) {
    let Some(dir) = data_dir else {
        return (StoredEgressPolicies::default(), None);
    };
    let path = dir.join(POLICY_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => match sikemux_base::json::from_slice::<StoredEgressPolicies>(&bytes) {
            Ok(stored) => {
                for policy in stored.policies.values() {
                    if let Err(err) = policy.validate() {
                        return (
                            StoredEgressPolicies::default(),
                            Some(format!(
                                "Fail-closed: invalid SummaryOnlyEgressGate policy in `{POLICY_FILE}` ({err})."
                            )),
                        );
                    }
                }
                (stored, None)
            }
            Err(err) => (
                StoredEgressPolicies::default(),
                Some(format!(
                    "Fail-closed: corrupted SummaryOnlyEgressGate policy file `{POLICY_FILE}` could not be parsed ({err})."
                )),
            ),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            (StoredEgressPolicies::default(), None)
        }
        Err(err) => (
            StoredEgressPolicies::default(),
            Some(format!(
                "Fail-closed: SummaryOnlyEgressGate policy file `{POLICY_FILE}` could not be read ({err})."
            )),
        ),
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

    // 6. Enforce bounded summary length without overflowing `max_summary_chars`.
    let mut truncated = false;
    if req.policy.summary_only {
        let attr_chars = attribution_suffix.chars().count();
        let max_body_chars = req.policy.max_summary_chars.saturating_sub(attr_chars);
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

fn canonical_scope_path(path: &str) -> String {
    let normalized = normalize_scope_key(path);
    sikemux_process::files::real_path(Path::new(&normalized))
        .map(|p| normalize_scope_key(&p.to_string_lossy()))
        .unwrap_or(normalized)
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
                '\x00'..='\x08'
                    | '\x0B'
                    | '\x0C'
                    | '\x0E'..='\x1F'
                    | '\x7F'
                    | '\u{0080}'..='\u{009F}'
                    | '\u{00AD}'
                    | '\u{061C}'
                    | '\u{180E}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FE00}'..='\u{FE0F}'
                    | '\u{FEFF}'
                    | '\u{E0000}'..='\u{E007F}'
                    | '\u{E0100}'..='\u{E01EF}'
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
        // Detect single-line raw JSON dumps (`{...}` or `[...]` with >= 3 key/value pairs or >= 4 items).
        if looks_like_single_line_json_dump(trimmed) {
            dump_count += 1;
            out.push("[raw structured payload omitted by summary-only gate]");
            idx += 1;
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
        // Detect Markdown tables (`| header | ... |` followed by `|---|---|` separator).
        if is_markdown_table_row(trimmed)
            && lines
                .get(idx + 1)
                .is_some_and(|next| is_markdown_table_separator(next.trim()))
        {
            let mut end = idx + 2;
            while lines
                .get(end)
                .is_some_and(|next| is_markdown_table_row(next.trim()))
            {
                end += 1;
            }
            dump_count += 1;
            out.push("[raw tabular dump omitted by summary-only gate]");
            idx = end;
            continue;
        }
        // Detect dense raw CSV/TSV table dumps (>= 3 consecutive comma/tab-delimited rows with >= 3 cols).
        if is_delimited_row(trimmed) {
            let mut end = idx + 1;
            while lines
                .get(end)
                .is_some_and(|next| is_delimited_row(next.trim()))
            {
                end += 1;
            }
            if end - idx >= 3 {
                dump_count += 1;
                out.push("[raw tabular dump omitted by summary-only gate]");
                idx = end;
                continue;
            }
        }
        // Detect indented raw code blocks (>= 4 consecutive non-empty lines indented by >= 4 spaces or tab).
        if is_indented_code_line(line) {
            let mut end = idx + 1;
            let mut non_empty = 1usize;
            while let Some(&next) = lines.get(end) {
                if next.trim().is_empty() {
                    end += 1;
                } else if is_indented_code_line(next) {
                    non_empty += 1;
                    end += 1;
                } else {
                    break;
                }
            }
            if non_empty >= 4 {
                dump_count += 1;
                out.push("[verbatim indented block omitted by summary-only gate]");
                idx = end;
                continue;
            }
        }
        // Detect covert high-entropy base64/hex payload smuggling lines.
        if contains_high_entropy_encoded_blob(trimmed) {
            dump_count += 1;
            out.push("[encoded payload omitted by summary-only gate]");
            idx += 1;
            continue;
        }
        out.push(line);
        idx += 1;
    }

    (out.join("\n"), dump_count)
}

fn looks_like_single_line_json_dump(trimmed: &str) -> bool {
    if trimmed.len() < 48 {
        return false;
    }
    let candidates = [('{', '}'), ('[', ']')];
    for (open, close) in candidates {
        let Some(start) = trimmed.find(open) else {
            continue;
        };
        let Some(end) = trimmed.rfind(close) else {
            continue;
        };
        if end <= start || end + 1 - start < 48 {
            continue;
        }
        let Some(slice) = trimmed.get(start..=end) else {
            continue;
        };
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(slice) {
            let dense = match val {
                serde_json::Value::Object(map) => map.len() >= 3,
                serde_json::Value::Array(arr) => arr.len() >= 3,
                _ => false,
            };
            if dense {
                return true;
            }
        }
        if slice.matches("\":").count() >= 3 {
            return true;
        }
    }
    false
}

fn is_markdown_table_row(trimmed: &str) -> bool {
    trimmed.matches('|').count() >= 2 && trimmed.contains('|')
}

fn is_markdown_table_separator(trimmed: &str) -> bool {
    if !trimmed.contains('|') || !trimmed.contains('-') {
        return false;
    }
    trimmed
        .chars()
        .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

fn is_indented_code_line(line: &str) -> bool {
    !line.trim().is_empty() && (line.starts_with("    ") || line.starts_with('\t'))
}

fn contains_high_entropy_encoded_blob(trimmed: &str) -> bool {
    for token in trimmed.split_whitespace() {
        let clean = token.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ')' | '('));
        if clean.len() < 64
            || clean.contains("://")
            || clean.starts_with('/')
            || clean.contains("src:")
        {
            continue;
        }
        let is_hex = clean.bytes().all(|b| b.is_ascii_hexdigit());
        if is_hex && shannon_entropy(clean.as_bytes()) >= 3.2 {
            return true;
        }
        let is_b64 = clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_'));
        if is_b64 && !clean.bytes().all(|b| b.is_ascii_alphabetic()) {
            let has_digit = clean.bytes().any(|b| b.is_ascii_digit());
            let has_upper = clean.bytes().any(|b| b.is_ascii_uppercase());
            let has_lower = clean.bytes().any(|b| b.is_ascii_lowercase());
            if has_digit && (has_upper || has_lower) && shannon_entropy(clean.as_bytes()) >= 4.0 {
                return true;
            }
        }
    }
    false
}

fn shannon_entropy(bytes: &[u8]) -> f64 {
    if bytes.is_empty() {
        return 0.0;
    }
    let mut counts = [0usize; 256];
    for &b in bytes {
        if let Some(slot) = counts.get_mut(b as usize) {
            *slot += 1;
        }
    }
    let len = bytes.len() as f64;
    let mut entropy = 0.0f64;
    for &c in &counts {
        if c > 0 {
            let p = (c as f64) / len;
            entropy -= p * p.log2();
        }
    }
    entropy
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
    let csv_like =
        commas >= 2 && !trimmed.contains(". ") && (!trimmed.contains(", ") || commas >= 3);
    csv_like || tabs >= 2
}

/// Detects verbatim copying from confidential raw source excerpts via case-insensitive
/// Unicode word & char n-grams.
fn detect_verbatim_source_overlap(candidate: &str, raw_sources: &[&str]) -> Vec<String> {
    if raw_sources.is_empty() {
        return Vec::new();
    }
    let cand_words = normalized_words(candidate);
    let cand_norm = normalize_for_char_window(candidate);
    let cand_chars: Vec<char> = cand_norm.chars().collect();
    let mut hits = Vec::new();

    for &src in raw_sources {
        let src_words = normalized_words(src);
        if src_words.len() >= VERBATIM_WORD_WINDOW && cand_words.len() >= VERBATIM_WORD_WINDOW {
            let mut src_ngrams: HashSet<&[String]> = HashSet::new();
            for win in src_words.windows(VERBATIM_WORD_WINDOW) {
                src_ngrams.insert(win);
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
            let has_cjk = cand_chars.iter().filter(|&&c| c >= '\u{2E80}').count() >= 12;
            let char_window = if has_cjk { 32 } else { VERBATIM_CHAR_WINDOW };
            if src_norm.chars().count() >= char_window && cand_chars.len() >= char_window {
                let step = (char_window / 4).max(8);
                let mut i = 0usize;
                while i + char_window <= cand_chars.len() {
                    let Some(window_slice) = cand_chars.get(i..i + char_window) else {
                        break;
                    };
                    let slice: String = window_slice.iter().collect();
                    if src_norm.contains(&slice) {
                        hits.push(slice);
                        break;
                    }
                    i += step;
                }
            }
        }
    }
    hits
}

fn strip_overlapping_sentences(candidate: &str, raw_sources: &[&str]) -> String {
    // Hoist normalized source representations & n-gram sets once outside the per-line loop.
    let precomputed: Vec<(String, Vec<String>)> = raw_sources
        .iter()
        .map(|src| (normalize_for_char_window(src), normalized_words(src)))
        .collect();
    let mut all_ngrams: HashSet<Vec<String>> = HashSet::new();
    for (_, words) in &precomputed {
        if words.len() >= VERBATIM_WORD_WINDOW {
            for win in words.windows(VERBATIM_WORD_WINDOW) {
                all_ngrams.insert(win.to_vec());
            }
        }
    }

    let mut kept_lines = Vec::new();
    for line in candidate.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            kept_lines.push(String::new());
            continue;
        }
        let line_norm = normalize_for_char_window(trimmed);
        let line_words = normalized_words(trimmed);
        let ngram_hit = line_words.len() >= VERBATIM_WORD_WINDOW
            && line_words
                .windows(VERBATIM_WORD_WINDOW)
                .any(|win| all_ngrams.contains(win));
        let char_hit = line_norm.chars().count() >= 48
            && precomputed
                .iter()
                .any(|(src_norm, _)| src_norm.contains(&line_norm));
        if ngram_hit || char_hit {
            kept_lines.push("[verbatim excerpt omitted by summary-only gate]".to_owned());
        } else {
            kept_lines.push(line.to_owned());
        }
    }
    kept_lines.join("\n")
}

fn normalized_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

fn normalize_for_char_window(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for low in ch.to_lowercase() {
                out.push(low);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_owned()
}

/// Public PII & local-path scrubber reusing `SummaryOnlyEgressGate` patterns (Rule #15).
pub(crate) fn scrub_egress_pii_text(text: &str) -> String {
    let mut dummy = Vec::new();
    scrub_egress_pii(text, None, &mut dummy)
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

const TRUNC_SUFFIX: &str = "… [truncated by summary-only gate]";

fn truncate_on_boundary(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let suffix_chars = TRUNC_SUFFIX.chars().count();
    if max_chars <= suffix_chars {
        return text.chars().take(max_chars).collect();
    }
    let take_chars = max_chars - suffix_chars;
    let prefix: String = text.chars().take(take_chars).collect();
    let trimmed = prefix
        .rsplit_once(['.', '\n', ' '])
        .map(|(head, _)| head)
        .filter(|head| head.chars().count() >= take_chars / 2)
        .unwrap_or(&prefix);
    format!("{}{TRUNC_SUFFIX}", trimmed.trim_end())
}

/// Checks whether an unmodified outbound payload (e.g., external page share, mail, connector, or
/// browser form/script) is clean under `SummaryOnlyEgressGate`. Unlike rewriting surfaces (such as
/// A2A chat messages), unmodified pass-through surfaces MUST reject when raw PII, invisible
/// smuggling, secrets, verbatim dumps/copies, or missing attribution are present.
pub(crate) fn enforce_unmodified_strict(
    req: &SummaryEgressRequest<'_>,
    require_existing_attribution: bool,
) -> Result<SummaryEgressReport, String> {
    let report = enforce_strict(req)?;
    if strip_invisible_smuggling(req.text.trim()) != req.text.trim() {
        return Err(
            "Blocked by SummaryOnlyEgressGate: invisible Unicode smuggling characters are disallowed in unmodified external egress."
                .to_owned(),
        );
    }
    if !report.redacted_categories.is_empty() {
        return Err(format!(
            "Blocked by SummaryOnlyEgressGate: payload contains raw PII or sensitive data ({}) that cannot be published unmodified.",
            report.redacted_categories.join(", ")
        ));
    }
    if require_existing_attribution
        && req.policy.summary_only
        && req.policy.require_attribution
        && !req.text.contains("Sources:")
    {
        return Err(
            "Blocked by SummaryOnlyEgressGate: unmodified external document is missing required `Sources:` attribution."
                .to_owned(),
        );
    }
    Ok(report)
}

/// Enforces `SummaryOnlyEgressGate` on an HTML artifact before external publishing or teammate
/// transfer. Rejects `<script>` blocks, HTML comments, arbitrary `data:`/`file:`/`javascript:`
/// URIs, unchecked local asset paths, literal secrets, Vault refs, invisible smuggling, raw PII,
/// verbatim dumps/copies (in both visible text and attributes/styles), and missing `Sources:`
/// attribution.
pub(crate) fn enforce_html_unmodified_strict(
    html: &str,
    policy: ScopeEgressPolicy,
    source_refs: Vec<String>,
    raw_source_excerpts: Vec<&str>,
    project_root: Option<&Path>,
) -> Result<SummaryEgressReport, String> {
    enforce_html_unmodified_strict_inner(
        html,
        policy,
        source_refs,
        raw_source_excerpts,
        project_root,
        true,
    )
}

fn enforce_html_unmodified_strict_inner(
    html: &str,
    policy: ScopeEgressPolicy,
    source_refs: Vec<String>,
    raw_source_excerpts: Vec<&str>,
    project_root: Option<&Path>,
    require_existing_attribution: bool,
) -> Result<SummaryEgressReport, String> {
    // Reject `<script>` blocks and HTML comments outright: both are invisible smuggling channels.
    if contains_html_tag_open(html, "script") {
        return Err(
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains a `<script>` block, which is disallowed in summary-only external output."
                .to_owned(),
        );
    }
    if html.contains("<!--") || html.contains("-->") {
        return Err(
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains HTML comments (`<!--`), which are disallowed in summary-only external output."
                .to_owned(),
        );
    }
    if let Some(reason) = detect_forbidden_html_uri(html) {
        return Err(format!("Blocked by SummaryOnlyEgressGate: {reason}"));
    }
    // Check raw HTML for secrets, Vault refs, and invisible Unicode smuggling before tag parsing.
    if contains_vault_ref(html) || detect_literal_secret(html).is_some() {
        return Err(
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains a literal secret or Vault reference."
                .to_owned(),
        );
    }
    if strip_invisible_smuggling(html) != html {
        return Err(
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains invisible Unicode smuggling characters."
                .to_owned(),
        );
    }

    let parts = extract_html_parts_for_gate(html)?;
    for (attr_name, attr_val) in &parts.attr_values_all {
        if let Some(reason) = detect_forbidden_attr_uri_for_attr(attr_name, attr_val) {
            return Err(format!("Blocked by SummaryOnlyEgressGate: {reason}"));
        }
    }

    // 1. Scan non-structural attribute values (data-*, title, alt, href, content, aria-*, etc.)
    //    with full summary bounds, PII, secret, dump, and verbatim overlap enforcement.
    if !parts.attr_values_bounded.is_empty() {
        let bounded_attrs = parts.attr_values_bounded.join("\n");
        enforce_unmodified_strict(
            &SummaryEgressRequest {
                text: &bounded_attrs,
                mode: SummaryEgressMode::StrictBlock,
                policy: policy.clone(),
                source_refs: source_refs.clone(),
                raw_source_excerpts: raw_source_excerpts.clone(),
                project_root,
            },
            false,
        )
        .map_err(|reason| format!("HTML attribute smuggling detected: {reason}"))?;
    }

    // 2. Scan structural styling attributes (class/style) and <style> bodies for PII, secrets,
    //    dumps, high-entropy blobs, long CSS string literals, and verbatim source overlap
    //    without false-positiving on legitimate 4-space CSS indentation or `>` child selectors.
    if !parts.style_and_class_texts.is_empty() {
        let style_text = parts.style_and_class_texts.join("\n");
        enforce_html_style_no_smuggling(&style_text, &policy, &raw_source_excerpts, project_root)
            .map_err(|reason| format!("HTML style/class smuggling detected: {reason}"))?;
    }

    // 3. Enforce full summary-only policy + visible `Sources:` attribution on entity-decoded visible text.
    let decoded_visible = decode_html_entities_strict(&parts.visible)?;
    let text_to_check = if decoded_visible.trim().is_empty() {
        html
    } else {
        decoded_visible.as_str()
    };
    enforce_unmodified_strict(
        &SummaryEgressRequest {
            text: text_to_check,
            mode: SummaryEgressMode::StrictBlock,
            policy,
            source_refs,
            raw_source_excerpts,
            project_root,
        },
        require_existing_attribution,
    )
}

struct HtmlGateParts {
    visible: String,
    attr_values_bounded: Vec<String>,
    attr_values_all: Vec<(String, String)>,
    style_and_class_texts: Vec<String>,
}

fn enforce_html_style_no_smuggling(
    style_text: &str,
    policy: &ScopeEgressPolicy,
    raw_source_excerpts: &[&str],
    project_root: Option<&Path>,
) -> Result<(), String> {
    if style_text.contains('\\') {
        return Err(
            "style/class contains a CSS backslash escape, which is disallowed in summary-only external output."
                .to_owned(),
        );
    }
    if style_text.contains("/*") || style_text.contains("*/") {
        return Err(
            "style/class contains a CSS comment, which is disallowed in summary-only external output."
                .to_owned(),
        );
    }
    if style_text.to_ascii_lowercase().contains("@import") {
        return Err(
            "style/class contains a CSS `@import` rule, which is disallowed in summary-only external output."
                .to_owned(),
        );
    }
    if contains_vault_ref(style_text) || detect_literal_secret(style_text).is_some() {
        return Err("style/class contains a literal secret or Vault reference.".to_owned());
    }
    if strip_invisible_smuggling(style_text) != style_text {
        return Err("style/class contains invisible Unicode smuggling characters.".to_owned());
    }
    let mut pii_categories = Vec::new();
    let _ = scrub_egress_pii(style_text, project_root, &mut pii_categories);
    if !pii_categories.is_empty() {
        return Err(format!(
            "style/class contains raw PII ({}).",
            pii_categories.join(", ")
        ));
    }
    if !raw_source_excerpts.is_empty()
        && !detect_verbatim_source_overlap(style_text, raw_source_excerpts).is_empty()
    {
        return Err("style/class contains verbatim confidential source text.".to_owned());
    }
    for line in style_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if contains_high_entropy_encoded_blob(trimmed) || looks_like_single_line_json_dump(trimmed)
        {
            return Err(
                "style/class contains an encoded payload or serialized data dump.".to_owned(),
            );
        }
    }
    if let Some(reason) = detect_css_smuggling_literals(style_text, policy.max_verbatim_run_chars) {
        return Err(reason);
    }
    Ok(())
}

/// Properly lexes CSS comments (`/* ... */`) and quoted string literals (`"..."` / `'...'`)
/// so legitimate minified CSS selectors (e.g. `[data-a="x"]...[data-b="y"]`) do not falsely
/// pair across quotes while long smuggled strings (`content: "..."`) and comments are blocked.
fn detect_css_smuggling_literals(css: &str, max_verbatim_chars: usize) -> Option<String> {
    let bytes = css.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*') {
            let body_start = i + 2;
            let Some(rel_end) = css.get(body_start..).and_then(|s| s.find("*/")) else {
                return Some("style/class contains an unclosed CSS comment.".to_owned());
            };
            let comment_body = css.get(body_start..body_start + rel_end).unwrap_or("");
            if comment_body.chars().count() > max_verbatim_chars {
                return Some(format!(
                    "style/class contains a CSS comment exceeding {max_verbatim_chars} chars."
                ));
            }
            i = body_start + rel_end + 2;
            continue;
        }
        if let Some(q @ (b'"' | b'\'')) = bytes.get(i).copied() {
            i += 1;
            let lit_start = i;
            let mut closed = false;
            while i < bytes.len() {
                match bytes.get(i).copied() {
                    Some(b'\\') => {
                        let next_len = css
                            .get(i + 1..)
                            .and_then(|s| s.chars().next())
                            .map_or(0, char::len_utf8);
                        i = (i + 1 + next_len).min(bytes.len());
                    }
                    Some(b) if b == q => {
                        closed = true;
                        break;
                    }
                    Some(b'\n') => break,
                    _ => i += 1,
                }
            }
            if !closed {
                return Some("style/class contains an unclosed quoted literal.".to_owned());
            }
            let literal = css.get(lit_start..i).unwrap_or("");
            if literal.chars().count() > max_verbatim_chars {
                return Some(format!(
                    "style/class contains a quoted literal exceeding {max_verbatim_chars} chars."
                ));
            }
            i += 1;
            continue;
        }
        i += 1;
    }
    None
}

fn contains_html_tag_open(html: &str, tag_name: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let needle = format!("<{tag_name}");
    let bytes = lower.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = lower.get(pos..).and_then(|s| s.find(&needle)) {
        let after = pos + rel + needle.len();
        let next = bytes.get(after).copied();
        if next.is_none() || next.is_some_and(|b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
        {
            return true;
        }
        pos = after;
    }
    false
}

fn detect_forbidden_html_uri(html: &str) -> Option<&'static str> {
    let lower = html.to_ascii_lowercase();
    // Catch `data:` URIs with any media type, `;base64`, or bare `data:,` (quoted or unquoted).
    let mut pos = 0usize;
    while let Some(rel) = lower.get(pos..).and_then(|s| s.find("data:")) {
        let start = pos + rel;
        let prev = if start == 0 {
            None
        } else {
            lower.as_bytes().get(start - 1).copied()
        };
        let boundary_ok = prev.is_none_or(|b| !b.is_ascii_alphanumeric() && b != b'-' && b != b'_');
        let after = lower.get(start + 5..).unwrap_or("");
        let rest_trimmed =
            after.trim_start_matches(|c: char| c.is_ascii_whitespace() || c.is_control());
        if boundary_ok && looks_like_data_uri_body(rest_trimmed) {
            return Some(
                "HTML artifact embeds a `data:` URI that cannot be verified as summary-only.",
            );
        }
        pos = start + 5;
    }
    // Catch `file:` and `javascript:` URIs (single-quoted, double-quoted, unquoted, or CSS url()).
    for (scheme, msg) in [
        (
            "file:",
            "HTML artifact references a `file:` URI that cannot be verified as summary-only.",
        ),
        (
            "javascript:",
            "HTML artifact contains a `javascript:` URI, which is disallowed in summary-only external output.",
        ),
    ] {
        let mut p = 0usize;
        while let Some(rel) = lower.get(p..).and_then(|s| s.find(scheme)) {
            let start = p + rel;
            let prev = if start == 0 {
                None
            } else {
                lower.as_bytes().get(start - 1).copied()
            };
            let boundary_ok = prev.is_none_or(|b| {
                matches!(
                    b,
                    b'=' | b'"' | b'\'' | b'(' | b',' | b' ' | b'\t' | b'\n' | b'\r'
                )
            });
            if boundary_ok {
                return Some(msg);
            }
            p = start + scheme.len();
        }
    }
    None
}

fn looks_like_data_uri_body(rest: &str) -> bool {
    if rest.starts_with(',') || rest.starts_with(';') {
        return true;
    }
    // Check `<type>/<subtype>...` (e.g. `image/png`, `audio/mpeg`, `text/html`, `application/pdf`).
    let prefix = rest
        .split([',', ';', '"', '\'', ')', '>', ' ', '\t', '\n', '\r'])
        .next()
        .unwrap_or("");
    if let Some((ty, sub)) = prefix.split_once('/') {
        let valid_part = |s: &str| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
        };
        if valid_part(ty) && valid_part(sub) {
            return true;
        }
    }
    false
}

fn contains_css_url_prefix(collapsed: &str, prefix: &str) -> bool {
    let mut pos = 0usize;
    while let Some(rel) = collapsed.get(pos..).and_then(|s| s.find("url(")) {
        let after = pos + rel + 4;
        let rest = collapsed.get(after..).unwrap_or("");
        let unquoted = rest.trim_start_matches(['\'', '"']);
        if unquoted.starts_with(prefix) {
            return true;
        }
        pos = after;
    }
    false
}

fn contains_meta_url_prefix(collapsed: &str, prefix: &str) -> bool {
    let mut pos = 0usize;
    while let Some(rel) = collapsed.get(pos..).and_then(|s| s.find("url=")) {
        let start = pos + rel;
        let prev = if start == 0 {
            None
        } else {
            collapsed.as_bytes().get(start - 1).copied()
        };
        if prev.is_none_or(|b| matches!(b, b';' | b',' | b'\'' | b'"')) {
            let rest = collapsed.get(start + 4..).unwrap_or("");
            let unquoted = rest.trim_start_matches(['\'', '"']);
            if unquoted.starts_with(prefix) {
                return true;
            }
        }
        pos = start + 4;
    }
    false
}

fn detect_forbidden_attr_uri(attr_value: &str) -> Option<&'static str> {
    // Strip ASCII control chars and whitespace to defeat `da\tta:...` / `fi\nle:...` obfuscation.
    let collapsed: String = attr_value
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if collapsed.starts_with("data:")
        || contains_css_url_prefix(&collapsed, "data:")
        || contains_meta_url_prefix(&collapsed, "data:")
    {
        return Some(
            "HTML artifact attribute embeds a `data:` URI that cannot be verified as summary-only.",
        );
    }
    if collapsed.starts_with("file:")
        || contains_css_url_prefix(&collapsed, "file:")
        || contains_meta_url_prefix(&collapsed, "file:")
    {
        return Some("HTML artifact attribute references a `file:` URI that cannot be verified as summary-only.");
    }
    if collapsed.starts_with("javascript:")
        || contains_css_url_prefix(&collapsed, "javascript:")
        || contains_meta_url_prefix(&collapsed, "javascript:")
    {
        return Some("HTML artifact attribute contains a `javascript:` URI, which is disallowed in summary-only external output.");
    }
    if collapsed.starts_with("vbscript:")
        || contains_css_url_prefix(&collapsed, "vbscript:")
        || contains_meta_url_prefix(&collapsed, "vbscript:")
    {
        return Some("HTML artifact attribute contains a `vbscript:` URI, which is disallowed in summary-only external output.");
    }
    if contains_css_url_prefix(&collapsed, "/") || contains_meta_url_prefix(&collapsed, "/") {
        return Some("HTML artifact references a local filesystem asset path that cannot be verified as summary-only.");
    }
    detect_forbidden_html_uri(attr_value)
}

fn detect_forbidden_attr_uri_for_attr(attr_name: &str, attr_value: &str) -> Option<&'static str> {
    if let Some(reason) = detect_forbidden_attr_uri(attr_value) {
        return Some(reason);
    }
    if matches!(attr_name, "srcset" | "imagesrcset") {
        for entry in attr_value.split(',') {
            let collapsed: String = entry
                .chars()
                .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            if collapsed.starts_with("data:") {
                return Some(
                    "HTML `srcset`/`imagesrcset` embeds a `data:` URI that cannot be verified as summary-only.",
                );
            }
            if collapsed.starts_with("file:") {
                return Some("HTML `srcset`/`imagesrcset` references a `file:` URI that cannot be verified as summary-only.");
            }
            if collapsed.starts_with("javascript:") || collapsed.starts_with("vbscript:") {
                return Some("HTML `srcset`/`imagesrcset` contains a script URI, which is disallowed in summary-only external output.");
            }
        }
    } else if attr_name == "ping" {
        for entry in attr_value.split_ascii_whitespace() {
            if let Some(reason) = detect_forbidden_attr_uri(entry) {
                return Some(reason);
            }
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HtmlTagScanState {
    TagName,
    BeforeAttrName,
    AttrName,
    AfterAttrName,
    AfterEq,
    QuotedVal(u8),
    AfterQuotedVal,
    UnquotedVal,
}

/// Scans an HTML tag starting at `tag_start` (which points to `<`) and returns the byte index of
/// its closing `>`. Fails closed on quote-desync inside unquoted attribute values, stray quotes,
/// or nested `<` outside quoted values so our scanner cannot diverge from HTML5 tokenization.
fn scan_html_tag_end(bytes: &[u8], tag_start: usize) -> Result<usize, String> {
    let first = bytes.get(tag_start + 1).copied().ok_or_else(|| {
        "Blocked by SummaryOnlyEgressGate: HTML artifact contains an unclosed tag.".to_owned()
    })?;
    if first == b'!' || first == b'?' || first == b'/' {
        let mut j = tag_start + 2;
        while j < bytes.len() {
            if bytes.get(j) == Some(&b'>') {
                return Ok(j);
            }
            j += 1;
        }
        return Err(
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains an unclosed tag.".to_owned(),
        );
    }

    let mut state = HtmlTagScanState::TagName;
    let mut j = tag_start + 1;
    while j < bytes.len() {
        let b = bytes.get(j).copied().unwrap_or(0);
        match state {
            HtmlTagScanState::TagName => match b {
                b'>' => return Ok(j),
                b'/' => state = HtmlTagScanState::BeforeAttrName,
                b if b.is_ascii_whitespace() => state = HtmlTagScanState::BeforeAttrName,
                b'"' | b'\'' | b'<' | b'`' | b'=' => {
                    return Err(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains a malformed tag syntax."
                            .to_owned(),
                    );
                }
                _ => {}
            },
            HtmlTagScanState::BeforeAttrName => match b {
                b'>' => return Ok(j),
                b'/' => {}
                b if b.is_ascii_whitespace() => {}
                b'"' | b'\'' | b'<' | b'`' | b'=' => {
                    return Err(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains a malformed attribute delimiter."
                            .to_owned(),
                    );
                }
                _ => state = HtmlTagScanState::AttrName,
            },
            HtmlTagScanState::AttrName => match b {
                b'>' => return Ok(j),
                b'/' => state = HtmlTagScanState::BeforeAttrName,
                b'=' => state = HtmlTagScanState::AfterEq,
                b if b.is_ascii_whitespace() => state = HtmlTagScanState::AfterAttrName,
                b'"' | b'\'' | b'<' | b'`' => {
                    return Err(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains a forbidden character in an attribute name."
                            .to_owned(),
                    );
                }
                _ => {}
            },
            HtmlTagScanState::AfterAttrName => match b {
                b'>' => return Ok(j),
                b'/' => state = HtmlTagScanState::BeforeAttrName,
                b'=' => state = HtmlTagScanState::AfterEq,
                b if b.is_ascii_whitespace() => {}
                b'"' | b'\'' | b'<' | b'`' => {
                    return Err(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains a stray quote or delimiter inside a tag."
                            .to_owned(),
                    );
                }
                _ => state = HtmlTagScanState::AttrName,
            },
            HtmlTagScanState::AfterEq => match b {
                b if b.is_ascii_whitespace() => {}
                b'"' | b'\'' => state = HtmlTagScanState::QuotedVal(b),
                b'>' | b'<' | b'`' | b'=' => {
                    return Err(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains a missing or malformed attribute value."
                            .to_owned(),
                    );
                }
                _ => state = HtmlTagScanState::UnquotedVal,
            },
            HtmlTagScanState::QuotedVal(q) => {
                if b == q {
                    state = HtmlTagScanState::AfterQuotedVal;
                }
            }
            HtmlTagScanState::AfterQuotedVal => match b {
                b'>' => return Ok(j),
                b'/' => state = HtmlTagScanState::BeforeAttrName,
                b if b.is_ascii_whitespace() => state = HtmlTagScanState::BeforeAttrName,
                b if b.is_ascii_alphabetic() => state = HtmlTagScanState::AttrName,
                _ => {
                    return Err(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains malformed syntax after a quoted attribute."
                            .to_owned(),
                    );
                }
            },
            HtmlTagScanState::UnquotedVal => match b {
                b'>' => return Ok(j),
                b if b.is_ascii_whitespace() => state = HtmlTagScanState::BeforeAttrName,
                b'"' | b'\'' | b'<' | b'`' | b'=' => {
                    return Err(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains a forbidden character inside an unquoted attribute value."
                            .to_owned(),
                    );
                }
                _ => {}
            },
        }
        j += 1;
    }
    Err("Blocked by SummaryOnlyEgressGate: HTML artifact contains an unclosed tag.".to_owned())
}

fn extract_html_parts_for_gate(html: &str) -> Result<HtmlGateParts, String> {
    let mut visible = String::with_capacity(html.len());
    let mut attr_values_bounded = Vec::new();
    let mut attr_values_all = Vec::new();
    let mut style_and_class_texts = Vec::new();

    let bytes = html.as_bytes();
    let lower = html.to_ascii_lowercase();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'<') {
            let tag_start = i;
            let j = scan_html_tag_end(bytes, tag_start)?;
            let tag_inner = html.get(tag_start + 1..j).unwrap_or("");
            let tag_lower = lower.get(tag_start + 1..j).unwrap_or("").trim();
            let tag_name = tag_lower
                .split(|c: char| c.is_ascii_whitespace() || c == '/')
                .next()
                .unwrap_or("");
            if matches!(
                tag_name,
                "script"
                    | "iframe"
                    | "xmp"
                    | "noembed"
                    | "noframes"
                    | "noscript"
                    | "plaintext"
                    | "svg"
                    | "math"
            ) {
                return Err(format!(
                    "Blocked by SummaryOnlyEgressGate: HTML artifact contains a disallowed `<{tag_name}>` element."
                ));
            }
            parse_tag_attributes(
                tag_inner,
                &mut attr_values_bounded,
                &mut attr_values_all,
                &mut style_and_class_texts,
            )?;
            visible.push(' ');
            i = j + 1;

            if tag_name == "style" {
                if tag_lower.ends_with('/') {
                    return Err(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains a malformed self-closing `<style/>` tag."
                            .to_owned(),
                    );
                }
                let style_start = i;
                let (close_start, close_end) = find_closing_tag_ci_strict(&lower, i, "style")?;
                if let Some(body) = html.get(style_start..close_start) {
                    let trimmed = body.trim();
                    if !trimmed.is_empty() {
                        if let Some(reason) = detect_forbidden_attr_uri(trimmed) {
                            return Err(format!("Blocked by SummaryOnlyEgressGate: {reason}"));
                        }
                        style_and_class_texts.push(trimmed.to_owned());
                    }
                }
                i = close_end;
            } else if matches!(tag_name, "title" | "textarea") {
                if tag_lower.ends_with('/') {
                    return Err(format!(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains a malformed self-closing `<{tag_name}/>` tag."
                    ));
                }
                let rcdata_start = i;
                let (close_start, close_end) = find_closing_tag_ci_strict(&lower, i, tag_name)?;
                if let Some(body) = html.get(rcdata_start..close_start) {
                    visible.push_str(body);
                    visible.push(' ');
                }
                i = close_end;
            }
        } else {
            let Some(ch) = html.get(i..).and_then(|s| s.chars().next()) else {
                break;
            };
            visible.push(ch);
            i += ch.len_utf8();
        }
    }

    Ok(HtmlGateParts {
        visible,
        attr_values_bounded,
        attr_values_all,
        style_and_class_texts,
    })
}

/// Strictly locates the first HTML5 RAWTEXT/RCDATA end-tag candidate `</{tag_name}` (followed by
/// whitespace, `/`, `>`, or EOF) and requires it to be a clean `</{tag_name}\s*>` close tag.
/// Fails closed on parser-desync close tags like `</style x>` or `</style/>`.
fn find_closing_tag_ci_strict(
    lower: &str,
    from: usize,
    tag_name: &str,
) -> Result<(usize, usize), String> {
    let prefix = format!("</{tag_name}");
    let bytes = lower.as_bytes();
    let mut pos = from;
    while let Some(rel) = lower.get(pos..).and_then(|s| s.find(&prefix)) {
        let start = pos + rel;
        let after = start + prefix.len();
        let next = bytes.get(after).copied();
        // Per WHATWG HTML5 RAWTEXT/RCDATA end-tag rules, `</tag` followed by whitespace, `/`,
        // `>`, or EOF terminates the RAWTEXT/RCDATA element.
        if next.is_none_or(|b| b.is_ascii_whitespace() || b == b'>' || b == b'/') {
            let mut cur = after;
            while cur < bytes.len() && bytes.get(cur).is_some_and(u8::is_ascii_whitespace) {
                cur += 1;
            }
            if bytes.get(cur) == Some(&b'>') {
                return Ok((start, cur + 1));
            }
            return Err(format!(
                "Blocked by SummaryOnlyEgressGate: HTML artifact contains a malformed `</{tag_name}>` closing tag."
            ));
        }
        pos = after;
    }
    Err(format!(
        "Blocked by SummaryOnlyEgressGate: HTML artifact contains an unclosed `<{tag_name}>` block."
    ))
}

fn parse_tag_attributes(
    tag_inner: &str,
    attr_values_bounded: &mut Vec<String>,
    attr_values_all: &mut Vec<(String, String)>,
    style_and_class_texts: &mut Vec<String>,
) -> Result<(), String> {
    let trimmed = tag_inner.trim();
    if trimmed.is_empty() {
        return Err(
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains a malformed empty tag."
                .to_owned(),
        );
    }
    if let Some(close_rest) = trimmed.strip_prefix('/') {
        if !is_valid_html_tag_name(close_rest) {
            return Err(
                "Blocked by SummaryOnlyEgressGate: HTML closing tag contains unexpected trailing content."
                    .to_owned(),
            );
        }
        return Ok(());
    }
    if trimmed.starts_with('!') || trimmed.starts_with('?') {
        if is_exact_html5_doctype(trimmed) {
            return Ok(());
        }
        return Err(
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains a disallowed declaration or processing instruction."
                .to_owned(),
        );
    }

    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    // Validate opening tag name.
    while i < bytes.len()
        && bytes
            .get(i)
            .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'/')
    {
        i += 1;
    }
    let open_tag_name = trimmed.get(..i).unwrap_or("");
    if !is_valid_html_tag_name(open_tag_name) {
        return Err(
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains a malformed tag name."
                .to_owned(),
        );
    }
    let is_meta_tag = open_tag_name.eq_ignore_ascii_case("meta");

    let mut valueless_attrs: Vec<String> = Vec::new();
    let mut custom_attr_names: Vec<String> = Vec::new();

    while i < bytes.len() {
        while i < bytes.len()
            && bytes
                .get(i)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/')
        {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && bytes
                .get(i)
                .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'=' && *b != b'/')
        {
            i += 1;
        }
        let raw_attr_name = trimmed.get(name_start..i).unwrap_or("");
        if !is_valid_html_attr_name(raw_attr_name) {
            return Err(
                "Blocked by SummaryOnlyEgressGate: HTML artifact contains a malformed or oversized attribute name."
                    .to_owned(),
            );
        }
        let attr_name = raw_attr_name.to_ascii_lowercase();
        while i < bytes.len() && bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            valueless_attrs.push(raw_attr_name.to_owned());
            continue;
        }
        if !is_standard_html_attr_name(&attr_name) {
            custom_attr_names.push(raw_attr_name.to_owned());
        }
        i += 1;
        while i < bytes.len() && bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(
                "Blocked by SummaryOnlyEgressGate: HTML artifact contains an empty attribute assignment."
                    .to_owned(),
            );
        }
        let value = match bytes.get(i).copied() {
            Some(q @ (b'"' | b'\'')) => {
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes.get(i) != Some(&q) {
                    i += 1;
                }
                if i >= bytes.len() {
                    return Err(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains an unclosed quoted attribute."
                            .to_owned(),
                    );
                }
                let val = trimmed.get(val_start..i).unwrap_or("");
                i += 1;
                val
            }
            _ => {
                let val_start = i;
                while i < bytes.len() && bytes.get(i).is_some_and(|b| !b.is_ascii_whitespace()) {
                    i += 1;
                }
                let val = trimmed.get(val_start..i).unwrap_or("");
                if val
                    .bytes()
                    .any(|b| matches!(b, b'"' | b'\'' | b'<' | b'>' | b'`' | b'='))
                {
                    return Err(
                        "Blocked by SummaryOnlyEgressGate: HTML artifact contains a forbidden character inside an unquoted attribute value."
                            .to_owned(),
                    );
                }
                val
            }
        };
        let decoded_val = decode_html_entities_strict(value)?;
        let clean_val = decoded_val.trim();
        if clean_val.is_empty() {
            continue;
        }
        if is_meta_tag && attr_name == "http-equiv" {
            let normalized_equiv: String = clean_val
                .chars()
                .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            if normalized_equiv == "refresh" || normalized_equiv.contains("refresh") {
                return Err(
                    "Blocked by SummaryOnlyEgressGate: HTML `<meta http-equiv=\"refresh\">` redirect is disallowed in summary-only external output."
                        .to_owned(),
                );
            }
        }
        // Reject local absolute paths on resource/link attributes after HTML entity decoding and
        // whitespace/control-char normalization.
        if matches!(
            attr_name.as_str(),
            "src"
                | "href"
                | "xlink:href"
                | "poster"
                | "data"
                | "action"
                | "formaction"
                | "background"
                | "srcset"
                | "imagesrcset"
                | "ping"
        ) && attr_references_local_path(&attr_name, clean_val)
        {
            return Err(
                "Blocked by SummaryOnlyEgressGate: HTML artifact references a local filesystem asset path that cannot be verified as summary-only."
                    .to_owned(),
            );
        }
        attr_values_all.push((attr_name.clone(), clean_val.to_owned()));
        if matches!(attr_name.as_str(), "class" | "style") {
            style_and_class_texts.push(clean_val.to_owned());
        } else {
            attr_values_bounded.push(clean_val.to_owned());
        }
    }
    if !valueless_attrs.is_empty() {
        attr_values_bounded.push(valueless_attrs.join(" "));
    }
    if !custom_attr_names.is_empty() {
        attr_values_bounded.push(custom_attr_names.join(" "));
    }
    Ok(())
}

fn is_exact_html5_doctype(trimmed: &str) -> bool {
    let mut parts = trimmed.split_ascii_whitespace();
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(decl), Some(root), None)
            if decl.eq_ignore_ascii_case("!doctype") && root.eq_ignore_ascii_case("html")
    )
}

fn is_valid_html_tag_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.len() <= 64
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b':' | b'_'))
}

fn is_valid_html_attr_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.len() <= 48
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
}

fn is_standard_html_attr_name(lower: &str) -> bool {
    matches!(
        lower,
        "id" | "class"
            | "style"
            | "href"
            | "src"
            | "srcset"
            | "alt"
            | "title"
            | "type"
            | "name"
            | "value"
            | "lang"
            | "dir"
            | "charset"
            | "content"
            | "rel"
            | "target"
            | "role"
            | "width"
            | "height"
            | "colspan"
            | "rowspan"
            | "scope"
            | "start"
            | "align"
            | "valign"
            | "viewbox"
            | "xmlns"
            | "d"
            | "fill"
            | "stroke"
            | "stroke-width"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "cx"
            | "cy"
            | "r"
            | "x"
            | "y"
            | "x1"
            | "y1"
            | "x2"
            | "y2"
            | "rx"
            | "ry"
            | "points"
            | "transform"
            | "opacity"
            | "http-equiv"
            | "media"
            | "tabindex"
            | "datetime"
            | "for"
            | "placeholder"
            | "rows"
            | "cols"
            | "min"
            | "max"
            | "step"
            | "loading"
            | "decoding"
            | "poster"
            | "action"
            | "data"
            | "aria-label"
            | "aria-hidden"
            | "aria-labelledby"
            | "aria-describedby"
            | "aria-current"
            | "aria-expanded"
            | "aria-controls"
            | "aria-live"
            | "data-theme"
            | "data-kind"
            | "data-lang"
            | "data-language"
            | "data-code"
            | "data-callout"
            | "data-callout-type"
            | "data-footnote-ref"
            | "data-footnote-backref"
    )
}

fn attr_references_local_path(attr_name: &str, decoded_val: &str) -> bool {
    let check_candidate = |raw: &str| {
        let cleaned =
            raw.trim_start_matches(|c: char| c.is_ascii_control() || c.is_ascii_whitespace());
        cleaned.starts_with('/') && !cleaned.starts_with("//")
    };
    if matches!(attr_name, "srcset" | "imagesrcset") {
        decoded_val.split(',').any(|entry| {
            let url_part = entry.split_ascii_whitespace().next().unwrap_or("");
            check_candidate(url_part)
        })
    } else if attr_name == "ping" {
        decoded_val.split_ascii_whitespace().any(check_candidate)
    } else {
        check_candidate(decoded_val)
    }
}

/// Strictly decodes HTML character references (named, decimal `&#...;`, and hex `&#x...;`) in a
/// single $O(N)$ pass, consuming ALL leading zeros before bounding significant digits and failing
/// closed on excessive leading zeros, out-of-range/surrogate codepoints, or non-whitespace C0/C1/DEL
/// control characters.
fn decode_html_entities_strict(input: &str) -> Result<String, String> {
    if !input.contains('&') {
        return Ok(input.to_owned());
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'&') {
            if let Some((decoded, consumed)) = try_decode_html_entity_strict(input, i)? {
                out.push(decoded);
                i += consumed;
                continue;
            }
        }
        let Some(ch) = input.get(i..).and_then(|s| s.chars().next()) else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

fn try_decode_html_entity_strict(
    input: &str,
    amp_idx: usize,
) -> Result<Option<(char, usize)>, String> {
    let Some(rest) = input.get(amp_idx + 1..) else {
        return Ok(None);
    };
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.first() == Some(&b'#') {
        // Numeric character reference: `&#[xX]<hex>[;]` or `&#<dec>[;]`.
        let (is_hex, digits_start) = match bytes.get(1).copied() {
            Some(b'x' | b'X') => (true, 2usize),
            _ => (false, 1usize),
        };
        let is_digit = |b: u8| {
            if is_hex {
                b.is_ascii_hexdigit()
            } else {
                b.is_ascii_digit()
            }
        };
        // Consume ALL leading zeros before bounding significant digits so zero-padded entities
        // like `&#00000000000000064;` (`@`) cannot truncate past the scan window.
        let mut cur = digits_start;
        while bytes.get(cur) == Some(&b'0') {
            cur += 1;
        }
        let leading_zeros = cur - digits_start;
        let sig_start = cur;
        while bytes.get(cur).is_some_and(|b| is_digit(*b)) {
            cur += 1;
        }
        let digits_end = cur;
        if digits_end == digits_start {
            return Ok(None);
        }
        if leading_zeros > 4 {
            return Err(
                "Blocked by SummaryOnlyEgressGate: HTML artifact contains a numeric entity with excessive leading zeros."
                    .to_owned(),
            );
        }
        let sig_digits = rest.get(sig_start..digits_end).unwrap_or("");
        let has_semi = bytes.get(digits_end) == Some(&b';');
        let consumed = 1 + digits_end + usize::from(has_semi);
        if sig_digits.is_empty() {
            return Err(
                "Blocked by SummaryOnlyEgressGate: HTML artifact contains a NUL numeric character reference."
                    .to_owned(),
            );
        }
        if sig_digits.len() > 8 {
            return Err(
                "Blocked by SummaryOnlyEgressGate: HTML artifact contains an out-of-range numeric character reference."
                    .to_owned(),
            );
        }
        let code = u32::from_str_radix(sig_digits, if is_hex { 16 } else { 10 }).map_err(|_| {
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains an invalid numeric character reference."
                .to_owned()
        })?;
        if code > 0x10_FFFF || (0xD800..=0xDFFF).contains(&code) {
            return Err(
                "Blocked by SummaryOnlyEgressGate: HTML artifact contains an out-of-range or surrogate numeric character reference."
                    .to_owned(),
            );
        }
        if code <= 0x08
            || code == 0x0B
            || code == 0x0C
            || (0x0E..=0x1F).contains(&code)
            || code == 0x7F
            || (0x80..=0x9F).contains(&code)
        {
            return Err(
                "Blocked by SummaryOnlyEgressGate: HTML artifact contains a control-character numeric reference."
                    .to_owned(),
            );
        }
        let ch = char::from_u32(code).ok_or_else(|| {
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains an invalid Unicode character reference."
                .to_owned()
        })?;
        return Ok(Some((ch, consumed)));
    }

    // Reject HTML5 legacy semicolon-less `&shy` (even as a prefix in text like `al&shyice`)
    // because WHATWG DATA-state decoding expands `&shy` to soft hyphen U+00AD without a semicolon.
    if rest.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("shy")) {
        return Err(
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains a legacy `&shy` invisible character reference."
                .to_owned(),
        );
    }

    // Named character reference: `&<ascii-alnum>{1,64};` — fail closed on any unrecognized entity
    // so invisible/control named entities (`&zwnj;`, `&zwj;`, `&ZeroWidthSpace;`, `&NoBreak;`,
    // `&lrm;`, `&rlm;`, `&NegativeThinSpace;`, `&InvisibleComma;`, etc.) cannot bypass the gate.
    let max_name = 64usize;
    let mut end = 0usize;
    while end < max_name && bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
        end += 1;
    }
    if end == 0 {
        return Ok(None);
    }
    let Some(name) = rest.get(..end) else {
        return Ok(None);
    };
    if bytes.get(end) == Some(&b';') {
        let ch = decode_named_html_entity(name).ok_or_else(|| {
            "Blocked by SummaryOnlyEgressGate: HTML artifact contains an unrecognized named HTML character reference."
                .to_owned()
        })?;
        return Ok(Some((ch, 1 + end + 1)));
    }
    if bytes.get(end) != Some(&b'=')
        && matches!(
            name,
            "amp" | "AMP" | "lt" | "LT" | "gt" | "GT" | "quot" | "QUOT" | "nbsp"
        )
    {
        if let Some(ch) = decode_named_html_entity(name) {
            return Ok(Some((ch, 1 + end)));
        }
    }
    Ok(None)
}

fn decode_named_html_entity(name: &str) -> Option<char> {
    // Match exact common HTML5 entities (plus case-insensitive fallback for ASCII punctuation/controls).
    match name {
        "amp" | "AMP" => Some('&'),
        "lt" | "LT" => Some('<'),
        "gt" | "GT" => Some('>'),
        "quot" | "QUOT" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        "colon" => Some(':'),
        "sol" => Some('/'),
        "bsol" => Some('\\'),
        "commat" => Some('@'),
        "tab" | "Tab" => Some('\t'),
        "newline" | "NewLine" => Some('\n'),
        "lpar" => Some('('),
        "rpar" => Some(')'),
        "lsqb" => Some('['),
        "rsqb" => Some(']'),
        "lcub" => Some('{'),
        "rcub" => Some('}'),
        "period" => Some('.'),
        "comma" => Some(','),
        "semi" => Some(';'),
        "num" => Some('#'),
        "dollar" => Some('$'),
        "percnt" => Some('%'),
        "ast" => Some('*'),
        "plus" => Some('+'),
        "hyphen" | "dash" => Some('-'),
        "lowbar" => Some('_'),
        "equals" => Some('='),
        "quest" => Some('?'),
        "excl" => Some('!'),
        "grave" => Some('`'),
        "verbar" => Some('|'),
        "tilde" => Some('~'),
        "mdash" => Some('\u{2014}'),
        "ndash" => Some('\u{2013}'),
        "hellip" => Some('\u{2026}'),
        "lsquo" => Some('\u{2018}'),
        "rsquo" => Some('\u{2019}'),
        "ldquo" => Some('\u{201C}'),
        "rdquo" => Some('\u{201D}'),
        "bull" => Some('\u{2022}'),
        "middot" => Some('\u{00B7}'),
        "copy" | "COPY" => Some('\u{00A9}'),
        "reg" | "REG" => Some('\u{00AE}'),
        "trade" | "TRADE" => Some('\u{2122}'),
        _ => None,
    }
}

/// Resolves the effective `SummaryOnlyEgressGate` policy and recent confidential source excerpts
/// for an agent/project/org. Fails closed (`Err`) if the persisted policy file is corrupted.
pub(crate) fn resolve_active_egress_policy(
    core: &crate::server::Core,
    agent_id: Option<&str>,
    project: &str,
    org_id: Option<&str>,
) -> Result<Option<(ScopeEgressPolicy, Vec<String>)>, String> {
    use crate::server::parts::Parts;
    if let Some(reason) = core.space().summary_egress().fail_closed_reason() {
        return Err(reason);
    }
    let taint = agent_id
        .map(|id| core.space().taint().state(id))
        .unwrap_or_default();
    if !core.space().summary_egress().has_any_summary_only()
        && taint.read_summary_only_scopes.is_empty()
    {
        return Ok(None);
    }

    let mut scopes = taint.read_summary_only_scopes.clone();
    if !project.trim().is_empty() {
        if !scopes.iter().any(|s| s == project) {
            scopes.push(project.to_owned());
        }
        if let Ok(canon) = sikemux_process::files::real_path(Path::new(project)) {
            let canon_str = canon.to_string_lossy().into_owned();
            if !canon_str.is_empty() && !scopes.iter().any(|s| s == &canon_str) {
                scopes.push(canon_str);
            }
        }
        let repo_key = crate::server::space::repo_key_for_project(core, project);
        if !repo_key.is_empty() && !scopes.iter().any(|s| s == &repo_key) {
            scopes.push(repo_key);
        }
    }
    let project_org = (!project.trim().is_empty())
        .then(|| crate::server::shares::project_org(core, Path::new(project)))
        .flatten();
    for org in org_id.into_iter().chain(project_org.as_deref()) {
        if !org.trim().is_empty() {
            let canonical = crate::server::space::taint::canonical_org_key(org);
            let org_scope = format!("org:{canonical}");
            if !scopes.iter().any(|s| s == &org_scope) {
                scopes.push(org_scope);
            }
        }
    }

    let policy = match core.space().summary_egress().effective_for_scopes(&scopes) {
        Some(policy) => policy,
        None if !taint.read_summary_only_scopes.is_empty() => {
            ScopeEgressPolicy::summary_only_default(
                taint
                    .read_summary_only_scopes
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "tainted".to_owned()),
            )
        }
        None => return Ok(None),
    };
    Ok(Some((policy, taint.summary_only_excerpts)))
}

/// Returns `Ok(true)` when a `summary_only` policy applies to `agent_id`, `project`, its repo, or
/// its org; fails closed (`Err`) if the persisted policy file is corrupted.
pub(crate) fn is_summary_only_active(
    core: &crate::server::Core,
    agent_id: Option<&str>,
    project: &str,
    org_id: Option<&str>,
) -> Result<bool, String> {
    Ok(resolve_active_egress_policy(core, agent_id, project, org_id)?.is_some())
}

/// Checks external outbound payloads (mail, connectors/plugins, browser form/script/URL,
/// external magic approval requests) whenever a `summary_only` policy applies to the caller,
/// active project/repo/org, or the policy store is fail-closed.
pub(crate) fn check_tainted_external_egress(
    core: &crate::server::Core,
    agent_id: &str,
    project: &str,
    surface_label: &str,
    texts: &[&str],
) -> Result<(), String> {
    check_tainted_external_egress_with_org(core, agent_id, project, None, surface_label, texts)
}

pub(crate) fn check_tainted_external_egress_with_org(
    core: &crate::server::Core,
    agent_id: &str,
    project: &str,
    org_id: Option<&str>,
    surface_label: &str,
    texts: &[&str],
) -> Result<(), String> {
    let opt_agent = (!agent_id.trim().is_empty()).then_some(agent_id);
    let Some((policy, excerpts)) = resolve_active_egress_policy(core, opt_agent, project, org_id)
        .map_err(|reason| {
        format!("{surface_label} blocked by SummaryOnlyEgressGate: {reason}")
    })?
    else {
        return Ok(());
    };
    let excerpt_refs: Vec<&str> = excerpts.iter().map(String::as_str).collect();
    let project_root = (!project.trim().is_empty()).then_some(Path::new(project));
    let combined: String = texts
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if combined.is_empty() {
        return Ok(());
    }
    let source_ref = format_scope_ref(&policy.scope_key);
    enforce_unmodified_strict(
        &SummaryEgressRequest {
            text: &combined,
            mode: SummaryEgressMode::StrictBlock,
            policy,
            source_refs: vec![source_ref],
            raw_source_excerpts: excerpt_refs,
            project_root,
        },
        false,
    )
    .map(|_| ())
    .map_err(|reason| format!("{surface_label} blocked by SummaryOnlyEgressGate: {reason}"))
}

/// Checks external outbound HTML payloads (such as HTML mail drafts/sends) whenever a
/// `summary_only` policy applies to the caller or active project/repo/org.
pub(crate) fn check_html_external_egress_with_org(
    core: &crate::server::Core,
    agent_id: &str,
    project: &str,
    org_id: Option<&str>,
    surface_label: &str,
    html: &str,
) -> Result<(), String> {
    let opt_agent = (!agent_id.trim().is_empty()).then_some(agent_id);
    let Some((policy, excerpts)) = resolve_active_egress_policy(core, opt_agent, project, org_id)
        .map_err(|reason| {
        format!("{surface_label} blocked by SummaryOnlyEgressGate: {reason}")
    })?
    else {
        return Ok(());
    };
    let excerpt_refs: Vec<&str> = excerpts.iter().map(String::as_str).collect();
    let project_root = (!project.trim().is_empty()).then_some(Path::new(project));
    let source_ref = format_scope_ref(&policy.scope_key);
    enforce_html_unmodified_strict_inner(
        html,
        policy,
        vec![source_ref],
        excerpt_refs,
        project_root,
        false,
    )
    .map(|_| ())
    .map_err(|reason| format!("{surface_label} blocked by SummaryOnlyEgressGate: {reason}"))
}
