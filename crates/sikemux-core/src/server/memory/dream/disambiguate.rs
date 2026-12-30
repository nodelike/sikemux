//! Four-signal one-off vs. standing-rule disambiguator with T0-T4 confidence lifecycle.
//!
//! Signal 1: Hard provenance & taint firewall (untrusted sources, secrets, PII, cross-org taint).
//! Signal 2: Org-agnostic linguistic & structural scope cues (`[-1.0, +1.0]`).
//! Signal 3: Cross-session (`>= 2h` gap or distinct `work_id`) & multi-author recurrence.
//! Signal 4: Reversible dismissal (90-day suppression) and clean-session maturation (`T2 -> T3`).

use std::collections::HashSet;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_agents::sessions::asked::{may_hold_pii, may_hold_secret};
use uuid::Uuid;

use super::store::{
    find_candidate_by_fingerprint, get_candidate, org_id_for_store_key, upsert_candidate,
    verify_org_partition, CandidateEvidence, ProposedKind, RuleCandidate,
};
use crate::server::memory::is_vault_card_text;
use crate::server::space::taint::TaintState;

pub(crate) const RECURRENCE_GAP_MS: u64 = 2 * 60 * 60 * 1000;
pub(crate) const SHADOW_CANDIDATE_TTL_MS: u64 = 14 * 24 * 60 * 60 * 1000;
pub(crate) const STANDING_CANDIDATE_TTL_MS: u64 = 90 * 24 * 60 * 60 * 1000;
pub(crate) const DISMISS_SUPPRESSION_MS: u64 = 90 * 24 * 60 * 60 * 1000;

/// Five-tier confidence lifecycle for candidate rules, lessons, and strategic signals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub(crate) enum ConfidenceTier {
    /// One-off task instruction; never promoted into standing memory.
    T0Ephemeral = 0,
    /// Single-session ambiguous candidate held in shadow staging (14d TTL).
    T1ShadowCandidate = 1,
    /// Multi-session corroborated or explicit standing rule; eligible for Dreaming promotion.
    T2SoftStanding = 2,
    /// Confirmed standing rule after >= 3 clean sessions with zero contradiction/dismissal.
    T3ConfirmedStanding = 3,
    /// Human-pinned invariant; immutable to Dreaming consolidation.
    T4PinnedInvariant = 4,
}

impl ConfidenceTier {
    pub(crate) fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::T0Ephemeral,
            1 => Self::T1ShadowCandidate,
            2 => Self::T2SoftStanding,
            3 => Self::T3ConfirmedStanding,
            _ => Self::T4PinnedInvariant,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CandidateSignalInput {
    pub(crate) store_key: String,
    pub(crate) org_id: Option<String>,
    pub(crate) proposed_text: String,
    pub(crate) proposed_kind: ProposedKind,
    pub(crate) about: Vec<String>,
    pub(crate) session_id: String,
    pub(crate) work_id: Option<String>,
    pub(crate) author_id: Option<String>,
    pub(crate) source_refs: Vec<String>,
    pub(crate) taint: Option<TaintState>,
    pub(crate) sensitive: bool,
    pub(crate) person_authored: bool,
    pub(crate) now_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "outcome")]
pub(crate) enum DisambiguationOutcome {
    /// Blocked by Signal 1 provenance/taint/secret/PII/org firewall.
    BlockedProvenance { reason: String },
    /// Blocked by Signal 2 explicit one-off deictic markers (`T0Ephemeral`).
    IgnoredOneOff { linguistic_score: f64 },
    /// Suppressed because the person previously dismissed this candidate as one-off (90d window).
    SuppressedDismissed {
        candidate_id: String,
        dismissed_until: u64,
    },
    /// Stored or updated in `rule_candidates` with resulting confidence tier (`T1`, `T2`, or `T3`).
    Recorded {
        candidate: Box<RuleCandidate>,
        tier: ConfidenceTier,
        promoted_to_standing: bool,
    },
}

const STANDING_CUES: &[(&str, f64)] = &[
    ("always ", 0.35),
    ("never ", 0.35),
    ("every time", 0.40),
    ("going forward", 0.45),
    ("from now on", 0.45),
    ("as a rule", 0.50),
    ("standing rule", 0.55),
    ("by default", 0.35),
    ("policy", 0.30),
    ("standard operating", 0.45),
    ("standard", 0.20),
    ("convention", 0.30),
    ("mandatory", 0.40),
    ("whenever ", 0.30),
    ("all future", 0.45),
    ("across the org", 0.45),
    ("must ", 0.25),
    ("do not ", 0.20),
    ("don't ", 0.20),
];

const ONE_OFF_CUES: &[(&str, f64)] = &[
    ("just for this", -0.75),
    ("only this once", -0.85),
    ("this one time", -0.80),
    ("for now", -0.50),
    ("temporarily", -0.65),
    ("temporary ", -0.55),
    ("in this ticket", -0.65),
    ("in this doc", -0.65),
    ("in this thread", -0.65),
    ("in this contract", -0.60),
    ("in this draft", -0.60),
    ("for today", -0.60),
    ("skip it this time", -0.85),
    ("skip this once", -0.85),
    ("quick hack", -0.70),
    ("workaround for now", -0.75),
    ("exception for this", -0.80),
    ("only here", -0.65),
    ("one-off", -0.85),
    ("one off", -0.85),
    ("don't make this permanent", -0.95),
    ("do not make this permanent", -0.95),
];

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "from", "into", "your", "our", "are", "was",
    "were", "have", "has", "had", "will", "would", "should", "could", "about", "when", "then",
    "than", "please", "make", "sure",
];

/// Signal 2: org-agnostic linguistic & structural scope cue scorer in `[-1.0, +1.0]`.
/// Returns `(score, is_explicit_one_off)`.
pub(crate) fn score_linguistic_scope(text: &str) -> (f64, bool) {
    let lower = format!(" {} ", text.to_ascii_lowercase());
    let mut standing = 0.0f64;
    let mut one_off = 0.0f64;

    for (cue, weight) in STANDING_CUES {
        if lower.contains(cue) {
            standing += weight;
        }
    }
    for (cue, weight) in ONE_OFF_CUES {
        if lower.contains(cue) {
            one_off += weight;
        }
    }

    let score = (standing + one_off).clamp(-1.0, 1.0);
    // Explicit one-off cues override generic imperatives ("always" + "just for this").
    let is_explicit_one_off = one_off <= -0.50 && score <= 0.15;
    (score, is_explicit_one_off)
}

/// Stable semantic fingerprint grouping minor paraphrases of the same observation.
pub(crate) fn semantic_fingerprint(text: &str) -> String {
    let mut tokens: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .map(|w| w.to_ascii_lowercase())
        .filter(|w| w.len() >= 3 && !STOPWORDS.contains(&w.as_str()))
        .collect();
    tokens.sort();
    tokens.dedup();
    let canonical = if tokens.is_empty() {
        text.trim().to_ascii_lowercase()
    } else {
        tokens.join(" ")
    };
    let digest = Sha256::digest(canonical.as_bytes());
    hex::encode(digest).chars().take(32).collect()
}

/// Signal 1: Hard provenance, taint, secret/PII, and per-org boundary check.
pub(crate) fn check_provenance_gate(input: &CandidateSignalInput) -> Result<(), String> {
    let text = input.proposed_text.trim();
    if text.is_empty() {
        return Err("candidate text is empty".to_owned());
    }
    if input.sensitive || may_hold_secret(text) {
        return Err("candidate contains secret or credential material".to_owned());
    }
    if may_hold_pii(text) {
        return Err("candidate contains personal details (PII)".to_owned());
    }
    if is_vault_card_text(text) {
        return Err("candidate references a Vault card pointer".to_owned());
    }

    let target_org = org_id_for_store_key(&input.store_key);
    verify_org_partition(&input.store_key, input.org_id.as_deref())?;

    if let Some(taint) = &input.taint {
        if taint.read_untrusted && !input.person_authored {
            return Err(format!(
                "taint firewall blocked auto-promotion from untrusted sources ({})",
                taint.untrusted_sources.join(", ")
            ));
        }
        match target_org.as_deref() {
            Some(org) => {
                if taint.read_private || taint.read_personal_vault {
                    return Err(format!(
                        "taint firewall blocked private/vault context from entering org `{org}`"
                    ));
                }
                if let Some(other) = taint.read_orgs.iter().find(|o| o.as_str() != org) {
                    return Err(format!(
                        "org isolation blocked context from org `{other}` entering org `{org}`"
                    ));
                }
            }
            None => {
                if !taint.read_orgs.is_empty() {
                    return Err(format!(
                        "org isolation blocked org context ({}) from entering non-org store `{}`",
                        taint.read_orgs.join(", "),
                        input.store_key
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Evaluates all 4 disambiguation signals and upserts into `rule_candidates` when eligible.
pub(crate) fn observe_candidate(
    conn: &Connection,
    input: CandidateSignalInput,
) -> Result<DisambiguationOutcome, String> {
    verify_org_partition(&input.store_key, input.org_id.as_deref())?;
    if let Err(reason) = check_provenance_gate(&input) {
        return Ok(DisambiguationOutcome::BlockedProvenance { reason });
    }

    let (linguistic_score, is_explicit_one_off) = score_linguistic_scope(&input.proposed_text);
    if is_explicit_one_off {
        return Ok(DisambiguationOutcome::IgnoredOneOff { linguistic_score });
    }

    let fingerprint = semantic_fingerprint(&input.proposed_text);
    let existing = find_candidate_by_fingerprint(conn, &input.store_key, &fingerprint)
        .map_err(|e| format!("failed to query rule_candidates: {e}"))?;

    if let Some(prev) = &existing {
        if let Some(until) = prev.dismissed_until {
            if input.now_ms < until {
                return Ok(DisambiguationOutcome::SuppressedDismissed {
                    candidate_id: prev.candidate_id.clone(),
                    dismissed_until: until,
                });
            }
        }
    }

    let new_evidence = CandidateEvidence {
        session_id: input.session_id.clone(),
        work_id: input.work_id.clone(),
        author_id: input.author_id.clone(),
        observed_at: input.now_ms,
    };

    let mut evidence = existing
        .as_ref()
        .map(|c| c.evidence.clone())
        .unwrap_or_default();
    if !evidence.iter().any(|e| {
        e.session_id == new_evidence.session_id && e.observed_at == new_evidence.observed_at
    }) {
        evidence.push(new_evidence);
        if evidence.len() > 32 {
            let drain = evidence.len() - 32;
            evidence.drain(..drain);
        }
    }

    let (distinct_sessions, distinct_works, distinct_authors) = count_recurrence(&evidence);
    let best_linguistic = existing
        .as_ref()
        .map(|c| c.linguistic_score.max(linguistic_score))
        .unwrap_or(linguistic_score);

    // Signal 2 + Signal 3 confidence synthesis.
    let mut confidence = 0.25 + (best_linguistic.max(0.0) * 0.55);
    if distinct_sessions >= 2 {
        confidence += 0.45;
    }
    if distinct_authors >= 2 {
        confidence += 0.35;
    }
    if input.person_authored && best_linguistic >= 0.45 {
        confidence += 0.25;
    }
    confidence = confidence.clamp(0.0, 1.0);

    let prev_tier = existing
        .as_ref()
        .map(|c| ConfidenceTier::from_u8(c.tier))
        .unwrap_or(ConfidenceTier::T1ShadowCandidate);

    let tier = if distinct_sessions >= 3 && confidence >= 0.80 {
        ConfidenceTier::T3ConfirmedStanding
    } else if distinct_sessions >= 2
        || (input.person_authored && best_linguistic >= 0.55)
        || confidence >= 0.72
    {
        ConfidenceTier::T2SoftStanding.max(prev_tier)
    } else {
        ConfidenceTier::T1ShadowCandidate
    };

    let ttl = if tier >= ConfidenceTier::T2SoftStanding {
        STANDING_CANDIDATE_TTL_MS
    } else {
        SHADOW_CANDIDATE_TTL_MS
    };

    let mut about = existing
        .as_ref()
        .map(|c| c.about.clone())
        .unwrap_or_default();
    for tag in input.about {
        let trimmed = tag.trim();
        if !trimmed.is_empty() && !about.iter().any(|a| a.eq_ignore_ascii_case(trimmed)) {
            about.push(trimmed.to_owned());
        }
    }

    let mut source_refs = existing
        .as_ref()
        .map(|c| c.source_refs.clone())
        .unwrap_or_default();
    for sref in input.source_refs {
        let trimmed = sref.trim();
        if !trimmed.is_empty() && !source_refs.iter().any(|r| r == trimmed) {
            source_refs.push(trimmed.to_owned());
        }
    }

    let candidate = RuleCandidate {
        candidate_id: existing
            .as_ref()
            .map(|c| c.candidate_id.clone())
            .unwrap_or_else(|| format!("cand-{}", Uuid::now_v7())),
        store_key: input.store_key,
        org_id: input.org_id,
        fingerprint,
        proposed_text: input.proposed_text.trim().to_owned(),
        proposed_kind: input.proposed_kind,
        about,
        tier: tier as u8,
        linguistic_score: best_linguistic,
        confidence,
        distinct_sessions,
        distinct_works,
        distinct_authors,
        evidence,
        provenance_clean: true,
        source_refs,
        dismissed_until: None,
        created_at: existing
            .as_ref()
            .map(|c| c.created_at)
            .unwrap_or(input.now_ms),
        updated_at: input.now_ms,
        expires_at: input.now_ms.saturating_add(ttl),
    };

    upsert_candidate(conn, &candidate)
        .map_err(|e| format!("failed to upsert rule_candidate: {e}"))?;

    Ok(DisambiguationOutcome::Recorded {
        promoted_to_standing: tier >= ConfidenceTier::T2SoftStanding,
        candidate: Box::new(candidate),
        tier,
    })
}

/// Signal 4: Reversible one-click dismissal ("just a one-off") with 90-day suppression.
pub(crate) fn dismiss_candidate_as_one_off(
    conn: &Connection,
    store_key: &str,
    candidate_id: &str,
    now_ms: u64,
) -> Result<RuleCandidate, String> {
    let mut candidate = get_candidate(conn, store_key, candidate_id)
        .map_err(|e| format!("failed to load candidate {candidate_id}: {e}"))?
        .ok_or_else(|| format!("candidate `{candidate_id}` not found in store `{store_key}`"))?;

    let suppressed_until = now_ms.saturating_add(DISMISS_SUPPRESSION_MS);
    candidate.tier = ConfidenceTier::T0Ephemeral as u8;
    candidate.confidence = 0.0;
    candidate.dismissed_until = Some(suppressed_until);
    candidate.updated_at = now_ms;
    candidate.expires_at = suppressed_until;

    upsert_candidate(conn, &candidate)
        .map_err(|e| format!("failed to persist dismissal for {candidate_id}: {e}"))?;
    Ok(candidate)
}

/// Counts distinct qualifying sessions (`>= 2h` gap or distinct `work_id`), works, and authors.
fn count_recurrence(evidence: &[CandidateEvidence]) -> (u32, u32, u32) {
    let mut sorted: Vec<&CandidateEvidence> = evidence.iter().collect();
    sikemux_base::sort::by_key(&mut sorted, |e| e.observed_at);

    let mut qualifying_sessions: Vec<(&str, Option<&str>, u64)> = Vec::new();
    let mut works: HashSet<&str> = HashSet::new();
    let mut authors: HashSet<&str> = HashSet::new();

    for ev in sorted {
        if let Some(work) = ev.work_id.as_deref().filter(|w| !w.is_empty()) {
            works.insert(work);
        }
        if let Some(author) = ev.author_id.as_deref().filter(|a| !a.is_empty()) {
            authors.insert(author);
        }
        let qualifies = qualifying_sessions.iter().all(|(sid, wid, ts)| {
            if *sid == ev.session_id.as_str() {
                return false;
            }
            let distinct_work = match (*wid, ev.work_id.as_deref()) {
                (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => a != b,
                _ => false,
            };
            let far_enough = ev.observed_at.saturating_sub(*ts) >= RECURRENCE_GAP_MS;
            distinct_work || far_enough
        });
        if qualifies {
            qualifying_sessions.push((
                ev.session_id.as_str(),
                ev.work_id.as_deref(),
                ev.observed_at,
            ));
        }
    }

    (
        qualifying_sessions.len().max(1) as u32,
        works.len().max(1) as u32,
        authors.len().max(1) as u32,
    )
}
