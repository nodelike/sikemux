//! What a new agent or chat is handed in Tier 1 (pinned invariants + active rules) and Tier 3
//! (scoped FTS5/BM25 knowledge and decisions). Stale and superseded entries stay out.

use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::HashSet;
use std::path::Path;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::memory::{Learned, Stale, Store};
use sikemux_view::slice::Decision;

use super::anchor::{extract_text_paths, normalize_repo_path};
use super::check::{want, FRESH_MS};
use super::index::EntryKind;
use super::{Core, State, PERSONAL};
use crate::server::board::{self, GoalRef};

const HEADING: &str = "What Sikemux keeps for this project";
const PERSONAL_HEADING: &str = "About you (all projects)";
const AFTER_COMPACT_HEADING: &str = "Project rules after compaction";
const AFTER_COMPACT_NOTE: &str = "Follow these; memory_list has knowledge and decisions.";
const NOTE: &str = "Follow these. Fix a wrong one with memory_update (goal: true for a goal's rule) or decide for a decision; memory_list has full notes and decision rationales.";
const MAX_PERSONAL_FACTS: usize = 8;
const MAX_PERSONAL_CHARS: usize = 4_000;
const MAX_RULES_CHARS: usize = 4_000;
const MAX_GOAL_RULES_CHARS: usize = 2_000;
const MAX_SPACE_RULES: usize = 12;
const MAX_SPACE_FACTS: usize = 8;
const MAX_SPACE_CHARS: usize = 1_400;
const MAX_SPACE_PINNED_CHARS: usize = 2_400;
const MAX_OVERLAP_FACTS: usize = 4;
const MAX_ORG_RULES: usize = 8;
const MAX_ORG_FACTS: usize = 6;
const MAX_ORG_CHARS: usize = 1_200;
const MAX_OVERLAP_CHARS: usize = 600;
const MAX_KNOWLEDGE: usize = 12;
const MAX_KNOWLEDGE_CHARS: usize = 4_000;
const MAX_FTS_KNOWLEDGE: usize = 4;
const MAX_AGENT_NOTES: usize = 42;
const MAX_NOTE_CHARS: usize = 180;
const MAX_WORKER_AGENT_NOTES: usize = 6;
const MAX_WORKER_AGENT_NOTES_CHARS: usize = 1_000;
const MAX_CHIEF_AGENT_NOTES: usize = 12;
const MAX_CHIEF_AGENT_NOTES_CHARS: usize = 2_000;
const MAX_AFTER_COMPACT_NOTES: usize = 8;
const MAX_AFTER_COMPACT_NOTES_CHARS: usize = 1_200;
const MAX_JIT_ITEMS: usize = 6;
const MAX_JIT_STALE: usize = 2;
/// The non-pinned decisions a brief carries that its task names; memory_list shows the rest.
const MAX_DECISIONS: usize = 5;
/// The newest non-pinned decisions a brief carries when its task names none.
const NEWEST_DECISIONS: usize = 3;
const MAX_DECISION_CHARS: usize = 180;
const MAX_DECISIONS_SECTION_CHARS: usize = 900;
const MAX_PINNED_DECISIONS_CHARS: usize = 2_000;
const AGENT_NOTES: &str = "Agent context notes:";

struct PersonalBlock {
    lines: Vec<String>,
    agent_notes: Vec<String>,
    included_knowledge: HashSet<u64>,
    testing: Vec<u64>,
    dropped_non_pinned: usize,
}

fn format_binding_rule(
    id: u64,
    text: &str,
    pinned: bool,
    learned: &Learned,
    repo: Option<&str>,
) -> String {
    let one = crate::text::one_line(text);
    let scope = repo.map(|name| format!(" [{name}]")).unwrap_or_default();
    if learned.agent.is_some() {
        let pin = if pinned { " [pinned]" } else { "" };
        format!("- #{id}{scope}{pin} {one}{}", written_by(learned))
    } else {
        format!("- #{id}{scope} {one}")
    }
}

fn is_personal_vault_card(text: &str) -> bool {
    text.contains("vault:vlt_") || text.to_ascii_lowercase().contains("stored in vault as")
}

fn task_mentions_vault(read: &str) -> bool {
    const TERMS: [&str; 12] = [
        "vault", "passport", "address", "delivery", "shipping", "billing", "invoice", "gst", "kyc",
        "identity", "checkout", "personal",
    ];
    TERMS.iter().any(|term| names(read, term))
}

/// Cache-stable personal rules and pinned/general personal facts kept across every project,
/// bounded by a deterministic character budget with an overflow pointer to `memory_list`.
fn collect_personal(state: &State, fresh_since: Option<u64>, include_vault: bool) -> PersonalBlock {
    let mut block = PersonalBlock {
        lines: Vec::new(),
        agent_notes: Vec::new(),
        included_knowledge: HashSet::new(),
        testing: Vec::new(),
        dropped_non_pinned: 0,
    };
    let Some(personal) = state.held.get(PERSONAL) else {
        return block;
    };
    let mut rule_candidates: Vec<(bool, u64, u64, String)> = Vec::new();
    for rule in &personal.rules {
        if rule.superseded_by.is_some() || (!include_vault && is_personal_vault_card(&rule.text)) {
            continue;
        }
        if rule.learned.agent.is_some() && !rule.pinned {
            if block.agent_notes.len() < MAX_AGENT_NOTES {
                block
                    .agent_notes
                    .push(agent_note(rule.id, &rule.text, &rule.learned));
            } else {
                block.dropped_non_pinned += 1;
            }
        } else {
            rule_candidates.push((
                rule.pinned,
                rule.updated_at.unwrap_or(rule.learned.at),
                rule.id,
                format_binding_rule(rule.id, &rule.text, rule.pinned, &rule.learned, None),
            ));
        }
    }
    rule_candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
    });

    let mut used_chars = 0usize;
    let mut overflow_omitted = 0usize;
    for (_, _, _, line) in rule_candidates {
        let add = line.chars().count() + usize::from(!block.lines.is_empty());
        if !block.lines.is_empty() && used_chars + add > MAX_PERSONAL_CHARS {
            overflow_omitted += 1;
            continue;
        }
        used_chars += add;
        block.lines.push(line);
    }

    let mut fact_candidates: Vec<(bool, u64, u64, String, bool)> = Vec::new();
    for known in &personal.knowledge {
        if known.superseded_by.is_some()
            || known.stale.is_some()
            || (!include_vault && is_personal_vault_card(&known.text))
            || (!known.pinned && (known.learned.agent.is_some() || !known.about.is_empty()))
        {
            continue;
        }
        let pin = if known.pinned { " [pinned]" } else { "" };
        let line = format!(
            "- #{}{pin} {}",
            known.id,
            crate::text::one_line(&known.text)
        );
        let needs_testing = fresh_since.is_some_and(|fresh_since| {
            let fresh = known
                .checked
                .as_ref()
                .is_some_and(|checked| checked.at >= fresh_since);
            known.check.is_some() && !fresh
        });
        fact_candidates.push((
            known.pinned,
            known.updated_at.unwrap_or(known.learned.at),
            known.id,
            line,
            needs_testing,
        ));
    }
    fact_candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
    });

    let mut non_pinned_facts = 0usize;
    for (pinned, _, id, line, needs_testing) in fact_candidates {
        if !pinned && non_pinned_facts >= MAX_PERSONAL_FACTS {
            block.dropped_non_pinned += 1;
            continue;
        }
        let add = line.chars().count() + usize::from(!block.lines.is_empty());
        if !block.lines.is_empty() && used_chars + add > MAX_PERSONAL_CHARS {
            overflow_omitted += 1;
            continue;
        }
        if !pinned {
            non_pinned_facts += 1;
        }
        used_chars += add;
        block.included_knowledge.insert(id);
        block.lines.push(line);
        if needs_testing {
            block.testing.push(id);
        }
    }
    if overflow_omitted > 0 {
        block.dropped_non_pinned += overflow_omitted;
        block.lines.push(more_personal_hint(overflow_omitted));
    }
    block
}

struct SpaceBlock {
    name: String,
    lines: Vec<String>,
    agent_notes: Vec<String>,
    testing: Vec<u64>,
    dropped_non_pinned: usize,
}

/// Compact entourage rules and facts for the Space this project belongs to.
fn collect_space(
    state: &State,
    project: &str,
    fresh_since: Option<u64>,
    include_vault: bool,
) -> Option<SpaceBlock> {
    let space_id = state.space_id_of(project)?;
    let fallback_name = state
        .space_names
        .get(space_id)
        .map(String::as_str)
        .unwrap_or(space_id);
    collect_space_for_id(state, space_id, fallback_name, fresh_since, include_vault)
}

fn collect_space_for_id(
    state: &State,
    space_id: &str,
    fallback_name: &str,
    fresh_since: Option<u64>,
    include_vault: bool,
) -> Option<SpaceBlock> {
    let name = state
        .space_names
        .get(space_id)
        .cloned()
        .unwrap_or_else(|| fallback_name.to_owned());
    let held = state.held.get(&super::space_key(space_id))?;
    let mut lines = Vec::new();
    let mut agent_notes = Vec::new();
    let mut testing = Vec::new();
    let mut dropped_non_pinned = 0usize;
    let mut pinned_omitted = 0usize;
    let mut used_chars = 0usize;
    let mut non_pinned_rules = 0usize;

    let mut rule_candidates: Vec<_> = held
        .rules
        .iter()
        .filter(|rule| {
            rule.superseded_by.is_none()
                && !(rule.learned.agent.is_some() && !rule.pinned && rule.stale.is_some())
                && (include_vault || !is_personal_vault_card(&rule.text))
        })
        .collect();
    rule_candidates.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| {
                b.updated_at
                    .unwrap_or(b.learned.at)
                    .cmp(&a.updated_at.unwrap_or(a.learned.at))
            })
            .then_with(|| b.id.cmp(&a.id))
    });
    for rule in rule_candidates {
        if rule.learned.agent.is_some() && !rule.pinned {
            if agent_notes.len() < MAX_AGENT_NOTES {
                agent_notes.push(agent_note(rule.id, &rule.text, &rule.learned));
            } else {
                dropped_non_pinned += 1;
            }
            continue;
        }
        let formatted = format_binding_rule(rule.id, &rule.text, rule.pinned, &rule.learned, None);
        let add = formatted.chars().count() + usize::from(!lines.is_empty());
        if !rule.pinned {
            if non_pinned_rules >= MAX_SPACE_RULES
                || (!lines.is_empty() && used_chars + add > MAX_SPACE_CHARS)
            {
                dropped_non_pinned += 1;
                continue;
            }
            non_pinned_rules += 1;
        } else if !lines.is_empty() && used_chars + add > MAX_SPACE_PINNED_CHARS {
            pinned_omitted += 1;
            continue;
        }
        used_chars += add;
        lines.push(formatted);
    }

    let mut fact_candidates: Vec<_> = held
        .knowledge
        .iter()
        .filter(|known| {
            known.superseded_by.is_none()
                && known.stale.is_none()
                && (include_vault || !is_personal_vault_card(&known.text))
                && (known.pinned || (known.learned.agent.is_none() && known.about.is_empty()))
        })
        .collect();
    fact_candidates.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| {
                b.updated_at
                    .unwrap_or(b.learned.at)
                    .cmp(&a.updated_at.unwrap_or(a.learned.at))
            })
            .then_with(|| b.id.cmp(&a.id))
    });
    let mut non_pinned_facts = 0usize;
    for known in fact_candidates {
        let pin = if known.pinned { " [pinned]" } else { "" };
        let formatted = format!(
            "- #{}{pin} {}",
            known.id,
            crate::text::one_line(&known.text)
        );
        let add = formatted.chars().count() + usize::from(!lines.is_empty());
        if !known.pinned {
            if non_pinned_facts >= MAX_SPACE_FACTS
                || (!lines.is_empty() && used_chars + add > MAX_SPACE_CHARS)
            {
                dropped_non_pinned += 1;
                continue;
            }
            non_pinned_facts += 1;
        } else if !lines.is_empty() && used_chars + add > MAX_SPACE_PINNED_CHARS {
            pinned_omitted += 1;
            continue;
        }
        used_chars += add;
        lines.push(formatted);
        if let Some(fresh_since) = fresh_since {
            let fresh = known
                .checked
                .as_ref()
                .is_some_and(|checked| checked.at >= fresh_since);
            if known.check.is_some() && !fresh {
                testing.push(known.id);
            }
        }
    }
    if pinned_omitted > 0 {
        dropped_non_pinned += pinned_omitted;
        lines.push(more_space_hint(pinned_omitted));
    }

    if lines.is_empty() && agent_notes.is_empty() {
        return None;
    }
    Some(SpaceBlock {
        name,
        lines,
        agent_notes,
        testing,
        dropped_non_pinned,
    })
}

/// Read-only, non-sensitive, non-vault context from opt-in non-org overlap spaces.
/// Never reads from org-bound spaces so work org rules and secrets never leak into personal.
fn collect_space_overlaps(state: &State, project: &str) -> Vec<(String, Vec<String>)> {
    let Some(space_id) = state.space_id_of(project) else {
        return Vec::new();
    };
    if state.space_orgs.get(space_id).is_some_and(Option::is_some) {
        return Vec::new();
    }
    let Some(overlaps) = state.space_overlaps.get(space_id) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for other_id in overlaps {
        if other_id == space_id {
            continue;
        }
        if !state
            .space_orgs
            .get(other_id.as_str())
            .is_some_and(Option::is_none)
        {
            continue;
        }
        let Some(held) = state.held.get(&super::space_key(other_id)) else {
            continue;
        };
        let lines = collect_overlap_lines(held);
        if !lines.is_empty() {
            let name = state
                .space_names
                .get(other_id.as_str())
                .cloned()
                .unwrap_or_else(|| other_id.clone());
            out.push((name, lines));
        }
    }
    out
}

fn collect_overlap_lines(held: &super::Held) -> Vec<String> {
    let mut lines = Vec::new();
    let mut used_chars = 0usize;
    for known in held
        .knowledge
        .iter()
        .filter(|k| k.pinned)
        .chain(held.knowledge.iter().filter(|k| !k.pinned))
    {
        if known.superseded_by.is_some()
            || known.stale.is_some()
            || known.sensitive
            || known.learned.agent.is_some()
            || is_personal_vault_card(&known.text)
        {
            continue;
        }
        if lines.len() >= MAX_OVERLAP_FACTS {
            break;
        }
        let line = format!("- #{} {}", known.id, crate::text::one_line(&known.text));
        let add = line.chars().count() + usize::from(!lines.is_empty());
        if !lines.is_empty() && used_chars + add > MAX_OVERLAP_CHARS {
            break;
        }
        used_chars += add;
        lines.push(line);
    }
    lines
}

/// Exact `Space (<name>):` memory block (plus opt-in non-org overlap blocks) injected into a
/// `@Chief` brief for `space`.
pub(crate) fn space_brief_preview(
    core: &Core,
    space: &sikemux_view::workspace::SpaceInfo,
) -> Option<String> {
    let overlap_targets: Vec<(String, String)> = if space.org_id.is_some() {
        Vec::new()
    } else {
        space
            .overlap_spaces
            .iter()
            .filter(|other_id| *other_id != &space.id)
            .filter_map(|other_id| {
                let other = core.workspaces().space_info(other_id)?;
                other.org_id.is_none().then_some((other.id, other.name))
            })
            .collect()
    };
    let state = core.memory().state.locked();
    let mut sections = Vec::new();
    if let Some(block) = collect_space_for_id(&state, &space.id, &space.name, None, true) {
        if !block.lines.is_empty() {
            sections.push(format!(
                "Space ({}):\n{}",
                crate::text::one_line(&block.name),
                block.lines.join("\n")
            ));
        }
    }
    for (other_id, other_name) in overlap_targets {
        let Some(held) = state.held.get(&super::space_key(&other_id)) else {
            continue;
        };
        let lines = collect_overlap_lines(held);
        if !lines.is_empty() {
            sections.push(format!(
                "Shared from {} space (read-only):\n{}",
                crate::text::one_line(&other_name),
                lines.join("\n")
            ));
        }
    }
    (!sections.is_empty()).then(|| sections.join("\n\n"))
}

/// Who wrote an entry, for one an agent wrote.
fn written_by(learned: &Learned) -> String {
    match (&learned.agent, &learned.name) {
        (Some(_), Some(name)) => format!(" (@{name})"),
        _ => String::new(),
    }
}

fn agent_note(id: u64, text: &str, learned: &Learned) -> String {
    let summary = crate::text::clipped(&crate::text::one_line(text), MAX_NOTE_CHARS);
    format!("- #{id} {summary}{}", written_by(learned))
}

fn cap_lines(
    lines: Vec<String>,
    max_count: usize,
    max_chars: usize,
    hint: fn(usize) -> String,
) -> (Vec<String>, usize) {
    let total = lines.len();
    let mut kept = Vec::new();
    let mut used_chars = 0usize;
    for line in lines {
        if kept.len() >= max_count {
            break;
        }
        let add = line.chars().count() + usize::from(!kept.is_empty());
        if !kept.is_empty() && used_chars + add > max_chars {
            break;
        }
        used_chars += add;
        kept.push(line);
    }
    let omitted = total.saturating_sub(kept.len());
    if omitted > 0 {
        kept.push(hint(omitted));
    }
    (kept, omitted)
}

/// The org's own rules, then its knowledge, in at most `MAX_ORG_CHARS` with the line saying how
/// many more there are.
fn org_lines(rules: Vec<String>, facts: Vec<String>) -> (Vec<String>, usize) {
    const HINT_ROOM: usize = 64;
    let total = rules.len() + facts.len();
    let lines =
        (rules.into_iter().take(MAX_ORG_RULES)).chain(facts.into_iter().take(MAX_ORG_FACTS));
    let (mut kept, mut used) = (Vec::new(), 0);
    for line in lines {
        let add = line.chars().count() + 1;
        if used + add > MAX_ORG_CHARS - HINT_ROOM {
            break;
        }
        used += add;
        kept.push(line);
    }
    let omitted = total - kept.len();
    if omitted > 0 {
        kept.push(more_org_hint(omitted));
    }
    (kept, omitted)
}

fn more_org_hint(omitted: usize) -> String {
    format!("- ({omitted} more of the org's in memory_list scope org)")
}

fn more_notes_hint(omitted: usize) -> String {
    format!("- {omitted} more in memory_list (pass query to search).")
}

fn older_rules_hint(omitted: usize) -> String {
    let noun = if omitted == 1 {
        "rule remains"
    } else {
        "rules remain"
    };
    format!("- {omitted} older {noun} in memory_list (pass query to search).")
}

fn more_personal_hint(omitted: usize) -> String {
    let noun = if omitted == 1 {
        "entry remains"
    } else {
        "entries remain"
    };
    format!("- {omitted} older personal {noun} in memory_list (pass query to search).")
}

fn more_space_hint(omitted: usize) -> String {
    let noun = if omitted == 1 {
        "entry remains"
    } else {
        "entries remain"
    };
    format!("- {omitted} older space {noun} in memory_list (pass query to search).")
}

fn more_knowledge_hint(omitted: usize) -> String {
    let noun = if omitted == 1 { "entry" } else { "entries" };
    format!("- {omitted} more knowledge {noun} in memory_list (pass query to search).")
}

fn more_decisions_hint(omitted: usize) -> String {
    format!("- {omitted} more in memory_list (pass query for decisions & rationales).")
}

struct BindingRulesBlock {
    lines: Vec<String>,
    agent_notes: Vec<(u64, String)>,
    dropped: usize,
}

/// Collects project + org binding rules in deterministic, KV-cache-stable order:
/// pinned first, then most-specific store, then newest (`updated_at`/`learned.at`), then id.
/// Capped by `MAX_RULES_CHARS` with an overflow pointer to `memory_list`.
fn collect_binding_rules(state: &State, project: &str, skip_wide: bool) -> BindingRulesBlock {
    let mut candidates: Vec<(bool, usize, u64, u64, String)> = Vec::new();
    let mut agent_notes: Vec<(u64, String)> = Vec::new();
    for (store_rank, held) in state.applying(project).enumerate() {
        if matches!(held.store, Store::Personal | Store::Space)
            || (skip_wide && state.wide.values().any(|shared| shared.key() == held.key))
        {
            continue;
        }
        let repo = (held.store == Store::Org)
            .then(|| {
                state
                    .org_shared_for_key(project, &held.key)
                    .and_then(|shared| shared.child_name.as_deref())
            })
            .flatten();
        for rule in &held.rules {
            if rule.superseded_by.is_some()
                || (rule.learned.agent.is_some() && !rule.pinned && rule.stale.is_some())
            {
                continue;
            }
            if rule.learned.agent.is_some() && !rule.pinned {
                agent_notes.push((rule.id, agent_note(rule.id, &rule.text, &rule.learned)));
            } else {
                candidates.push((
                    rule.pinned,
                    store_rank,
                    rule.updated_at.unwrap_or(rule.learned.at),
                    rule.id,
                    format_binding_rule(rule.id, &rule.text, rule.pinned, &rule.learned, repo),
                ));
            }
        }
    }
    candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| b.3.cmp(&a.3))
    });
    let ordered: Vec<String> = candidates
        .into_iter()
        .map(|(_, _, _, _, line)| line)
        .collect();
    let (lines, dropped) = cap_lines(ordered, usize::MAX, MAX_RULES_CHARS, older_rules_hint);
    BindingRulesBlock {
        lines,
        agent_notes,
        dropped,
    }
}

struct KnowledgeCandidate {
    pinned: bool,
    matched: bool,
    store_rank: usize,
    at: u64,
    id: u64,
    line: String,
    needs_testing: bool,
}

struct KnowledgeBlock {
    lines: Vec<String>,
    agent_notes: Vec<String>,
    testing: Vec<u64>,
    dropped: usize,
}

/// Collects knowledge across all non-Space stores in `state.applying(project)`, enforcing
/// `MAX_KNOWLEDGE` globally across polyrepo stores (prioritizing matched and most-specific
/// stores first) and bounding total rendered characters by `MAX_KNOWLEDGE_CHARS`.
fn collect_knowledge(
    state: &State,
    project: &str,
    included_personal_knowledge: &HashSet<u64>,
    read: &str,
    has_read: bool,
    fts_knowledge: &HashSet<u64>,
    fresh_since: u64,
) -> KnowledgeBlock {
    let mut candidates: Vec<KnowledgeCandidate> = Vec::new();
    let mut agent_notes: Vec<String> = Vec::new();
    let mut testing: Vec<u64> = Vec::new();
    for (store_rank, held) in state.applying(project).enumerate() {
        if held.store == Store::Space || state.wide.values().any(|shared| shared.key() == held.key)
        {
            continue;
        }
        let repo = (held.store == Store::Org)
            .then(|| {
                state
                    .org_shared_for_key(project, &held.key)
                    .and_then(|shared| shared.child_name.as_deref())
            })
            .flatten();
        for known in &held.knowledge {
            if known.superseded_by.is_some()
                || known.stale.is_some()
                || included_personal_knowledge.contains(&known.id)
            {
                continue;
            }
            let is_agent_note = known.learned.agent.is_some() && !known.pinned;
            let about_match = has_read
                && known
                    .about
                    .iter()
                    .any(|about| names(read, &about.to_lowercase()));
            let fts_match = fts_knowledge.contains(&known.id);
            let matched = about_match || fts_match;
            let named = if is_agent_note {
                has_read && matched
            } else {
                known.pinned || known.about.is_empty() || matched
            };
            if !named {
                continue;
            }
            let fresh = known
                .checked
                .as_ref()
                .is_some_and(|checked| checked.at >= fresh_since);
            let needs_testing = known.check.is_some() && !fresh;
            if is_agent_note {
                agent_notes.push(agent_note(known.id, &known.text, &known.learned));
                if needs_testing {
                    testing.push(known.id);
                }
            } else {
                let pin = if known.pinned { " [pinned]" } else { "" };
                let scope = repo.map(|name| format!(" [{name}]")).unwrap_or_default();
                let line = format!(
                    "- #{}{scope}{pin} {}",
                    known.id,
                    crate::text::one_line(&known.text)
                );
                candidates.push(KnowledgeCandidate {
                    pinned: known.pinned,
                    matched,
                    store_rank,
                    at: known.updated_at.unwrap_or(known.learned.at),
                    id: known.id,
                    line,
                    needs_testing,
                });
            }
        }
    }
    candidates.sort_by(|a, b| {
        b.pinned.cmp(&a.pinned).then_with(|| {
            if a.pinned {
                a.store_rank
                    .cmp(&b.store_rank)
                    .then_with(|| b.at.cmp(&a.at))
                    .then_with(|| b.id.cmp(&a.id))
            } else {
                b.matched
                    .cmp(&a.matched)
                    .then_with(|| a.store_rank.cmp(&b.store_rank))
                    .then_with(|| b.at.cmp(&a.at))
                    .then_with(|| b.id.cmp(&a.id))
            }
        })
    });

    let mut lines = Vec::new();
    let mut non_pinned_kept = 0usize;
    let mut used_chars = 0usize;
    let mut omitted = 0usize;
    for candidate in candidates {
        if !candidate.pinned && non_pinned_kept >= MAX_KNOWLEDGE {
            omitted += 1;
            continue;
        }
        let add = candidate.line.chars().count() + usize::from(!lines.is_empty());
        if !lines.is_empty() && used_chars + add > MAX_KNOWLEDGE_CHARS {
            omitted += 1;
            continue;
        }
        if !candidate.pinned {
            non_pinned_kept += 1;
        }
        used_chars += add;
        lines.push(candidate.line);
        if candidate.needs_testing {
            testing.push(candidate.id);
        }
    }
    if omitted > 0 {
        lines.push(more_knowledge_hint(omitted));
    }
    KnowledgeBlock {
        lines,
        agent_notes,
        testing,
        dropped: omitted,
    }
}

/// Whether `text` names `term` as a whole word or path prefix, such as `ai-service` in
/// "move ai-service to ECS" or `crates/sikemux-core/` in a file path, but not `ai` in "details".
fn names(text: &str, term: &str) -> bool {
    if term.contains('/') && text.contains(term) {
        return true;
    }
    let is_word = |char: char| char.is_alphanumeric() || char == '_';
    text.match_indices(term).any(|(at, _)| {
        let before = text.get(..at).and_then(|head| head.chars().next_back());
        let after = (text.get(at + term.len()..)).and_then(|tail| tail.chars().next());
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

fn format_decision(decision: &Decision, goal: Option<u64>) -> String {
    let on = match decision.goal {
        Some(other) if decision.goal != goal => format!(" [goal #{other}]"),
        _ => String::new(),
    };
    let pin = if decision.pinned { " [pinned]" } else { "" };
    let text = crate::text::clipped(&crate::text::one_line(&decision.text), MAX_DECISION_CHARS);
    format!(
        "- #{}{pin}{on} {text}{}",
        decision.id,
        written_by(&decision.learned)
    )
}

/// What Sikemux keeps for the agent, for after its task in the same letter.
/// Knowledge and decisions are selected using pinned invariants plus SQLite FTS5/BM25 retrieval
/// over `task`, the agent's card, and `about` path/topic tags.
pub(crate) fn brief(core: &Core, agent_id: &str, task: Option<&str>) -> Option<String> {
    let project = core.names().get(agent_id)?.project;
    let goal = board::briefing::goal_for(core, agent_id);
    let on_board = (goal.as_ref())
        .map(|goal| board::briefing::sections(core, agent_id, goal))
        .unwrap_or_default();
    let task_raw = task.unwrap_or_default();
    let task = task_raw.to_lowercase();
    let mut read = task.clone();
    if let Some(goal) = &goal {
        read.push('\n');
        read.push_str(&goal.live.to_lowercase());
    }
    let reader = Reader {
        project: project.clone(),
        goal,
        read,
        task,
        on_board,
        is_chief: crate::server::chief::is_chief(core, agent_id),
    };
    let mut rendered = body(core, reader)?;
    if let Some(jit) = jit_for_text(core, agent_id, &project, task_raw) {
        rendered.push_str("\n\n");
        rendered.push_str(&jit);
    }
    Some(format!("---\n\n**{HEADING}.** {NOTE}\n\n{rendered}"))
}

pub(crate) fn after_compaction(core: &Core, agent_id: &str) -> Option<String> {
    let project = core.names().get(agent_id)?.project;
    let is_chief = crate::server::chief::is_chief(core, agent_id);
    let mut notes = Vec::new();
    let mut dropped_items = 0usize;
    let (personal_lines, space_section, rules) = {
        let state = core.memory().state.locked();
        let personal = collect_personal(&state, None, is_chief);
        dropped_items += personal.dropped_non_pinned;
        notes.extend(personal.agent_notes);
        let space_section = collect_space(&state, &project, None, is_chief).map(|space| {
            dropped_items += space.dropped_non_pinned;
            notes.extend(space.agent_notes);
            (space.name, space.lines)
        });
        let binding = collect_binding_rules(&state, &project, false);
        dropped_items += binding.dropped;
        for (_, note) in binding.agent_notes {
            if notes.len() < MAX_AGENT_NOTES {
                notes.push(note);
            } else {
                dropped_items += 1;
            }
        }
        (personal.lines, space_section, binding.lines)
    };
    let mut sections = Vec::new();
    if !personal_lines.is_empty() {
        sections.push(format!(
            "{PERSONAL_HEADING}:\n{}",
            personal_lines.join("\n")
        ));
    }
    if let Some((space_name, space_lines)) = space_section {
        if !space_lines.is_empty() {
            sections.push(format!(
                "Space ({}):\n{}",
                crate::text::one_line(&space_name),
                space_lines.join("\n")
            ));
        }
    }
    if !rules.is_empty() {
        sections.push(format!("Rules:\n{}", rules.join("\n")));
    }
    let mut pinned_decisions = super::spec::pinned_decisions(core, &project);
    pinned_decisions.sort_by(|a, b| {
        b.learned
            .at
            .cmp(&a.learned.at)
            .then_with(|| b.id.cmp(&a.id))
    });
    let pinned_lines: Vec<String> = pinned_decisions
        .iter()
        .map(|decision| format_decision(decision, None))
        .collect();
    let (pinned_lines, omitted_pinned_decisions) = cap_lines(
        pinned_lines,
        usize::MAX,
        MAX_PINNED_DECISIONS_CHARS,
        more_decisions_hint,
    );
    dropped_items += omitted_pinned_decisions;
    if !pinned_lines.is_empty() {
        sections.push(format!("Pinned decisions:\n{}", pinned_lines.join("\n")));
    }
    if let Some(goal) = board::briefing::goal_for(core, agent_id) {
        let (agent_rules, mut binding_rules): (Vec<_>, Vec<_>) = board::goal::rules(core, &goal)
            .into_iter()
            .partition(|rule| rule.learned.agent.is_some());
        for rule in agent_rules {
            if notes.len() < MAX_AGENT_NOTES {
                notes.push(agent_note(rule.id, &rule.text, &rule.learned));
            } else {
                dropped_items += 1;
            }
        }
        binding_rules.sort_by(|a, b| {
            b.learned
                .at
                .cmp(&a.learned.at)
                .then_with(|| b.id.cmp(&a.id))
        });
        let goal_rules: Vec<String> = binding_rules
            .into_iter()
            .map(|rule| format_binding_rule(rule.id, &rule.text, false, &rule.learned, None))
            .collect();
        let (goal_rules, omitted_goal_rules) = cap_lines(
            goal_rules,
            usize::MAX,
            MAX_GOAL_RULES_CHARS,
            older_rules_hint,
        );
        dropped_items += omitted_goal_rules;
        if !goal_rules.is_empty() {
            sections.push(format!(
                "Rules of goal card #{}:\n{}",
                goal.card,
                goal_rules.join("\n")
            ));
        }
    }
    if !notes.is_empty() {
        let (max_count, max_chars) = if is_chief {
            (MAX_CHIEF_AGENT_NOTES, MAX_CHIEF_AGENT_NOTES_CHARS)
        } else {
            (MAX_AFTER_COMPACT_NOTES, MAX_AFTER_COMPACT_NOTES_CHARS)
        };
        let (notes, omitted) = cap_lines(notes, max_count, max_chars, more_notes_hint);
        dropped_items += omitted;
        sections.push(format!("{AGENT_NOTES}\n{}", notes.join("\n")));
    }
    if dropped_items > 0 {
        core.activity_log()
            .core_used_count("brief.dropped_items", dropped_items as i64);
    }
    (!sections.is_empty()).then(|| {
        format!(
            "**{AFTER_COMPACT_HEADING}.** {AFTER_COMPACT_NOTE}\n\n{}",
            sections.join("\n\n")
        )
    })
}

fn path_matches_scope(target: &str, scope: &str) -> bool {
    let target = target.trim_matches('/');
    let scope = scope.trim_matches('/');
    if target.is_empty() || scope.is_empty() {
        return false;
    }
    target == scope
        || target
            .strip_prefix(scope)
            .is_some_and(|rest| rest.starts_with('/'))
        || scope
            .strip_prefix(target)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn normalize_for_project(project: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rel = if Path::new(trimmed).is_absolute() {
        Path::new(trimmed)
            .strip_prefix(Path::new(project))
            .ok()
            .and_then(Path::to_str)?
    } else {
        trimmed
    };
    normalize_repo_path(rel)
}

/// KV-cache-safe JIT sideband for path-scoped context and flagged stale facts matching `paths`.
/// Never mutates the Turn-1 static prefix and delivers each entry at most once per agent.
pub(crate) fn jit_for_paths(
    core: &Core,
    agent_id: &str,
    project: &str,
    paths: &[String],
) -> Option<String> {
    let targets: Vec<String> = paths
        .iter()
        .filter_map(|raw| normalize_for_project(project, raw))
        .collect();
    if targets.is_empty() {
        return None;
    }
    let standing = super::spec::standing_decisions(core, project);
    let mut state = core.memory().state.locked();
    let mut active_lines: Vec<(u64, String)> = Vec::new();
    let mut stale_lines: Vec<(u64, String)> = Vec::new();
    {
        let delivered = state.jit_delivered.get(agent_id);
        let already = |id: u64| delivered.is_some_and(|set| set.contains(&id));
        for held in state.applying(project) {
            for rule in &held.rules {
                if rule.superseded_by.is_some()
                    || rule.pinned
                    || rule.learned.agent.is_none()
                    || already(rule.id)
                {
                    continue;
                }
                let matched = rule.anchored_paths.iter().any(|anchor| {
                    targets
                        .iter()
                        .any(|target| path_matches_scope(target, anchor))
                });
                if !matched {
                    continue;
                }
                if matches!(rule.stale, Some(Stale::CodeChanged { .. })) {
                    if stale_lines.len() < MAX_JIT_STALE {
                        stale_lines.push((
                            rule.id,
                            format!(
                                "- #{} [stale: code changed, verify before relying on it] {}{}",
                                rule.id,
                                crate::text::clipped(
                                    &crate::text::one_line(&rule.text),
                                    MAX_NOTE_CHARS
                                ),
                                written_by(&rule.learned)
                            ),
                        ));
                    }
                } else if rule.stale.is_none() && active_lines.len() < MAX_JIT_ITEMS {
                    active_lines.push((rule.id, agent_note(rule.id, &rule.text, &rule.learned)));
                }
            }
            for known in &held.knowledge {
                if known.superseded_by.is_some() || known.pinned || already(known.id) {
                    continue;
                }
                let matched = known
                    .anchored_paths
                    .iter()
                    .chain(known.about.iter().filter(|tag| tag.contains('/')))
                    .any(|scope| {
                        targets
                            .iter()
                            .any(|target| path_matches_scope(target, scope))
                    });
                if !matched {
                    continue;
                }
                if matches!(known.stale, Some(Stale::CodeChanged { .. })) {
                    if stale_lines.len() < MAX_JIT_STALE {
                        stale_lines.push((
                            known.id,
                            format!(
                                "- #{} [stale: code changed, verify before relying on it] {}{}",
                                known.id,
                                crate::text::clipped(
                                    &crate::text::one_line(&known.text),
                                    MAX_NOTE_CHARS
                                ),
                                written_by(&known.learned)
                            ),
                        ));
                    }
                } else if known.stale.is_none() && active_lines.len() < MAX_JIT_ITEMS {
                    active_lines.push((
                        known.id,
                        format!(
                            "- #{} {}{}",
                            known.id,
                            crate::text::clipped(
                                &crate::text::one_line(&known.text),
                                MAX_NOTE_CHARS
                            ),
                            written_by(&known.learned)
                        ),
                    ));
                }
            }
        }
        for decision in &standing {
            if decision.pinned || decision.anchored_paths.is_empty() || already(decision.id) {
                continue;
            }
            let matched = decision.anchored_paths.iter().any(|anchor| {
                targets
                    .iter()
                    .any(|target| path_matches_scope(target, anchor))
            });
            if matched && active_lines.len() < MAX_JIT_ITEMS {
                active_lines.push((decision.id, format_decision(decision, None)));
            }
        }
    }
    if active_lines.is_empty() && stale_lines.is_empty() {
        return None;
    }
    let delivered = state.jit_delivered.entry(agent_id.to_owned()).or_default();
    let mut out = Vec::new();
    for (id, line) in active_lines {
        if delivered.insert(id) {
            out.push(line);
        }
    }
    for (id, line) in stale_lines {
        if delivered.insert(id) {
            out.push(line);
        }
    }
    (!out.is_empty()).then(|| format!("Path-scoped context:\n{}", out.join("\n")))
}

pub(crate) fn jit_for_text(
    core: &Core,
    agent_id: &str,
    project: &str,
    text: &str,
) -> Option<String> {
    let paths = extract_text_paths(text);
    if paths.is_empty() {
        return None;
    }
    jit_for_paths(core, agent_id, project, &paths)
}

/// What a chat the person starts in `cwd` is handed as it begins: the
/// project's rules, pinned invariants, its newest decisions and general knowledge.
pub(crate) fn for_chat(core: &Core, cwd: &Path) -> Option<String> {
    let reader = Reader {
        project: core.workspaces().project_of(cwd),
        goal: None,
        read: String::new(),
        task: String::new(),
        on_board: Vec::new(),
        is_chief: true,
    };
    Some(format!("{HEADING}\n\n{NOTE}\n\n{}", body(core, reader)?))
}

/// Who a brief is for.
struct Reader {
    project: String,
    /// The goal its card sits under.
    goal: Option<GoalRef>,
    /// The words knowledge is picked by, lowercase.
    read: String,
    /// The lead's task alone, lowercase, which picks the decisions.
    task: String,
    /// Where its goal and its own card stand, which lead the brief.
    on_board: Vec<String>,
    /// Whether this brief goes to `@Chief` or a top-level chat rather than a task worker.
    is_chief: bool,
}

fn body(core: &Core, reader: Reader) -> Option<String> {
    let Reader {
        project,
        goal,
        read,
        task,
        on_board,
        is_chief,
    } = reader;
    let fresh_since = epoch_ms().saturating_sub(FRESH_MS);
    let has_read = !read.trim().is_empty();
    let fts_knowledge: HashSet<u64> = if !has_read {
        HashSet::new()
    } else {
        super::search_index(
            core,
            &project,
            Some(EntryKind::Knowledge),
            &read,
            MAX_FTS_KNOWLEDGE,
        )
        .into_iter()
        .map(|hit| hit.id)
        .collect()
    };
    let fts_rules: HashSet<u64> = if !has_read {
        HashSet::new()
    } else {
        super::search_index(
            core,
            &project,
            Some(EntryKind::Rule),
            &read,
            MAX_WORKER_AGENT_NOTES,
        )
        .into_iter()
        .map(|hit| hit.id)
        .collect()
    };
    let mut testing = Vec::new();
    let mut priority_notes = Vec::new();
    let mut general_notes = Vec::new();
    let mut dropped_items = 0usize;
    let include_vault = is_chief || task_mentions_vault(&read);
    let mut org_sections = Vec::new();
    let (personal_lines, space_section, overlap_sections, rules, knowledge) = {
        let state = core.memory().state.locked();
        let personal = collect_personal(&state, Some(fresh_since), include_vault);
        dropped_items += personal.dropped_non_pinned;
        priority_notes.extend(personal.agent_notes);
        testing.extend(personal.testing);
        let space_section =
            collect_space(&state, &project, Some(fresh_since), include_vault).map(|space| {
                dropped_items += space.dropped_non_pinned;
                priority_notes.extend(space.agent_notes);
                testing.extend(space.testing);
                (space.name, space.lines)
            });
        let overlap_sections = collect_space_overlaps(&state, &project);
        for held in state.applying(&project) {
            let Some(shared) = (state.wide.values()).find(|shared| shared.key() == held.key) else {
                continue;
            };
            let (mut org_rules, mut org_facts) = (Vec::new(), Vec::new());
            let ordered_rules = held
                .rules
                .iter()
                .filter(|rule| rule.pinned)
                .chain(held.rules.iter().filter(|rule| !rule.pinned));
            for rule in ordered_rules {
                if rule.superseded_by.is_some()
                    || (rule.learned.agent.is_some() && !rule.pinned && rule.stale.is_some())
                {
                    continue;
                }
                if rule.learned.agent.is_some() && !rule.pinned {
                    let line = agent_note(rule.id, &rule.text, &rule.learned);
                    if fts_rules.contains(&rule.id) {
                        priority_notes.push(line);
                    } else {
                        general_notes.push(line);
                    }
                } else {
                    org_rules.push(format_binding_rule(
                        rule.id,
                        &rule.text,
                        rule.pinned,
                        &rule.learned,
                        None,
                    ));
                }
            }
            let ordered = held
                .knowledge
                .iter()
                .filter(|known| known.pinned)
                .chain(held.knowledge.iter().filter(|known| !known.pinned));
            let mut non_pinned_knowledge = 0usize;
            for known in ordered {
                if known.superseded_by.is_some()
                    || known.stale.is_some()
                    || personal.included_knowledge.contains(&known.id)
                {
                    continue;
                }
                let is_agent_note = known.learned.agent.is_some() && !known.pinned;
                let about_match = has_read
                    && known
                        .about
                        .iter()
                        .any(|about| names(&read, &about.to_lowercase()));
                let named = if is_agent_note {
                    has_read && (about_match || fts_knowledge.contains(&known.id))
                } else {
                    known.pinned
                        || known.about.is_empty()
                        || fts_knowledge.contains(&known.id)
                        || about_match
                };
                if !named {
                    continue;
                }
                if is_agent_note {
                    priority_notes.push(agent_note(known.id, &known.text, &known.learned));
                } else {
                    if !known.pinned {
                        if non_pinned_knowledge >= MAX_KNOWLEDGE {
                            dropped_items += 1;
                            continue;
                        }
                        non_pinned_knowledge += 1;
                    }
                    let pin = if known.pinned { " [pinned]" } else { "" };
                    org_facts.push(format!(
                        "- #{}{pin} {}",
                        known.id,
                        crate::text::one_line(&known.text)
                    ));
                }
                let fresh = known
                    .checked
                    .as_ref()
                    .is_some_and(|checked| checked.at >= fresh_since);
                if known.check.is_some() && !fresh {
                    testing.push(known.id);
                }
            }
            let (lines, omitted) = org_lines(org_rules, org_facts);
            dropped_items += omitted;
            if !lines.is_empty() {
                org_sections.push((shared.name.clone(), lines));
            }
        }
        let binding = collect_binding_rules(&state, &project, true);
        dropped_items += binding.dropped;
        for (rule_id, line) in binding.agent_notes {
            if fts_rules.contains(&rule_id) {
                priority_notes.push(line);
            } else {
                general_notes.push(line);
            }
        }
        let knowledge_block = collect_knowledge(
            &state,
            &project,
            &personal.included_knowledge,
            &read,
            has_read,
            &fts_knowledge,
            fresh_since,
        );
        dropped_items += knowledge_block.dropped;
        priority_notes.extend(knowledge_block.agent_notes);
        testing.extend(knowledge_block.testing);
        (
            personal.lines,
            space_section,
            overlap_sections,
            binding.lines,
            knowledge_block.lines,
        )
    };
    want(core, testing);
    let mut sections = Vec::new();
    if !personal_lines.is_empty() {
        sections.push(format!(
            "{PERSONAL_HEADING}:\n{}",
            personal_lines.join("\n")
        ));
    }
    if let Some((space_name, space_lines)) = space_section {
        if !space_lines.is_empty() {
            sections.push(format!(
                "Space ({}):\n{}",
                crate::text::one_line(&space_name),
                space_lines.join("\n")
            ));
        }
    }
    for (other_name, overlap_lines) in overlap_sections {
        if !overlap_lines.is_empty() {
            sections.push(format!(
                "Shared from {} space (read-only):\n{}",
                crate::text::one_line(&other_name),
                overlap_lines.join("\n")
            ));
        }
    }
    for (org_name, org_lines) in org_sections {
        sections.push(format!(
            "Org ({}):\n{}",
            crate::text::one_line(&org_name),
            org_lines.join("\n")
        ));
    }
    sections.extend(on_board);
    if !rules.is_empty() {
        sections.push(format!("Rules:\n{}", rules.join("\n")));
    }
    if !knowledge.is_empty() {
        sections.push(format!("Knowledge:\n{}", knowledge.join("\n")));
    }
    if let Some(goal) = &goal {
        let (agents_rules, mut binding_rules): (Vec<_>, Vec<_>) = (board::goal::rules(core, goal)
            .into_iter())
        .partition(|rule| rule.learned.agent.is_some());
        for rule in agents_rules {
            priority_notes.push(agent_note(rule.id, &rule.text, &rule.learned));
        }
        binding_rules.sort_by(|a, b| {
            b.learned
                .at
                .cmp(&a.learned.at)
                .then_with(|| b.id.cmp(&a.id))
        });
        let goal_rules: Vec<String> = binding_rules
            .into_iter()
            .map(|rule| format_binding_rule(rule.id, &rule.text, false, &rule.learned, None))
            .collect();
        let (goal_rules, omitted_goal_rules) = cap_lines(
            goal_rules,
            usize::MAX,
            MAX_GOAL_RULES_CHARS,
            older_rules_hint,
        );
        dropped_items += omitted_goal_rules;
        if !goal_rules.is_empty() {
            sections.push(format!(
                "Rules of goal card #{}:\n{}",
                goal.card,
                goal_rules.join("\n")
            ));
        }
    }
    let goal = goal.as_ref().map(|goal| goal.card);
    let (decisions, dropped_decisions) = decided(core, &project, goal, &task);
    dropped_items += dropped_decisions;
    if !decisions.is_empty() {
        sections.push(format!("Decided:\n{}", decisions.join("\n")));
    }
    let mut notes = priority_notes;
    notes.extend(general_notes);
    if !notes.is_empty() {
        let (max_count, max_chars) = if is_chief {
            (MAX_CHIEF_AGENT_NOTES, MAX_CHIEF_AGENT_NOTES_CHARS)
        } else {
            (MAX_WORKER_AGENT_NOTES, MAX_WORKER_AGENT_NOTES_CHARS)
        };
        let (notes, omitted) = cap_lines(notes, max_count, max_chars, more_notes_hint);
        dropped_items += omitted;
        sections.push(format!("{AGENT_NOTES}\n{}", notes.join("\n")));
    }
    if dropped_items > 0 {
        core.activity_log()
            .core_used_count("brief.dropped_items", dropped_items as i64);
    }
    if let Some(profiles) = crate::server::browser_profiles::brief_line(core, &project) {
        sections.push(profiles);
    }
    (!sections.is_empty()).then(|| sections.join("\n\n"))
}

/// Pinned standing decisions always lead, followed by FTS5/BM25 matches for `task` (or newest
/// goal/project decisions when `task` is empty or matches nothing).
fn decided(core: &Core, project: &str, goal: Option<u64>, task: &str) -> (Vec<String>, usize) {
    let standing = super::spec::standing_decisions(core, project);
    let mut picked: Vec<&Decision> = standing.iter().filter(|d| d.pinned).collect();
    picked.sort_by(|a, b| {
        b.learned
            .at
            .cmp(&a.learned.at)
            .then_with(|| b.id.cmp(&a.id))
    });
    let mut seen: HashSet<u64> = picked.iter().map(|d| d.id).collect();

    let extra: Vec<&Decision> = if !task.trim().is_empty() {
        let hits = super::search_index(
            core,
            project,
            Some(EntryKind::Decision),
            task,
            MAX_DECISIONS,
        );
        let mut by_rank = Vec::new();
        for hit in hits {
            if seen.contains(&hit.id) {
                continue;
            }
            if let Some(decision) = standing.iter().find(|d| d.id == hit.id) {
                seen.insert(decision.id);
                by_rank.push(decision);
            }
        }
        if by_rank.is_empty() {
            fallback_decisions(&standing, goal, &seen)
        } else {
            by_rank
        }
    } else {
        fallback_decisions(&standing, goal, &seen)
    };
    picked.extend(extra);

    let total_picked = picked.len();
    let mut kept = Vec::new();
    let mut pinned_kept = 0usize;
    let mut pinned_chars = 0usize;
    let mut non_pinned_kept = 0usize;
    let mut non_pinned_chars = 0usize;
    for decision in picked {
        let line = format_decision(decision, goal);
        if decision.pinned {
            let add = line.chars().count() + usize::from(pinned_kept > 0);
            if pinned_kept > 0 && pinned_chars + add > MAX_PINNED_DECISIONS_CHARS {
                continue;
            }
            pinned_kept += 1;
            pinned_chars += add;
            kept.push(line);
            continue;
        }
        if non_pinned_kept >= MAX_DECISIONS {
            break;
        }
        let add = line.chars().count() + usize::from(non_pinned_kept > 0);
        if non_pinned_kept > 0 && non_pinned_chars + add > MAX_DECISIONS_SECTION_CHARS {
            break;
        }
        non_pinned_kept += 1;
        non_pinned_chars += add;
        kept.push(line);
    }
    let dropped_from_picked = total_picked.saturating_sub(kept.len());
    let left = standing.len().saturating_sub(kept.len());
    if left > 0 {
        kept.push(more_decisions_hint(left));
    }
    (kept, dropped_from_picked)
}

fn fallback_decisions<'a>(
    standing: &'a [Decision],
    goal: Option<u64>,
    seen: &HashSet<u64>,
) -> Vec<&'a Decision> {
    let on_goal: Vec<&Decision> = standing
        .iter()
        .filter(|d| !seen.contains(&d.id) && goal.is_some() && d.goal == goal)
        .collect();
    let pool: Vec<&Decision> = if !on_goal.is_empty() {
        on_goal
    } else {
        standing.iter().filter(|d| !seen.contains(&d.id)).collect()
    };
    pool.get(pool.len().saturating_sub(NEWEST_DECISIONS)..)
        .unwrap_or_default()
        .to_vec()
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
#[path = "brief_tests.rs"]
mod tests;
