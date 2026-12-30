//! What a new agent or chat is handed in Tier 1 (pinned invariants + active rules) and Tier 3
//! (scoped FTS5/BM25 knowledge and decisions). Stale and superseded entries stay out.

use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::HashSet;
use std::path::Path;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::memory::{Learned, Stale, Store};
use sikemux_view::org_catalog::{GitPermission, GitProvider, OrgProjectLink, ProjectRole};
use sikemux_view::slice::Decision;
use sikemux_view::workspace::ProjectInfo;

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
const MAX_STATIC_PREFIX_CHARS: usize = 9_200;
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
const MAX_PINNED_KNOWLEDGE: usize = 6;
const MAX_PINNED_KNOWLEDGE_CHARS: usize = 1_600;
const MAX_ACTIVE_THESIS: usize = 5;
const MAX_ACTIVE_THESIS_CHARS: usize = 1_200;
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
const MAX_JIT_CHARS: usize = 2_000;
const MAX_DYNAMIC_TAIL_CHARS_WORKER: usize = 3_600;
const MAX_DYNAMIC_TAIL_CHARS_CHIEF: usize = 4_800;
/// The non-pinned decisions a brief carries that its task names; memory_list shows the rest.
const MAX_DECISIONS: usize = 5;
/// The newest non-pinned decisions a brief carries when its task names none.
const NEWEST_DECISIONS: usize = 3;
const MAX_DECISION_CHARS: usize = 180;
const MAX_DECISIONS_SECTION_CHARS: usize = 900;
const MAX_PINNED_DECISIONS: usize = 8;
const MAX_PINNED_DECISIONS_CHARS: usize = 2_400;
const MAX_ORG_CONTEXT_REPOS: usize = 12;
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
    sikemux_base::sort::by(&mut rule_candidates, |a, b| {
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
    sikemux_base::sort::by(&mut fact_candidates, |a, b| {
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
    sikemux_base::sort::by(&mut rule_candidates, |a, b| {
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
    sikemux_base::sort::by(&mut fact_candidates, |a, b| {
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
            out.push((name, other_id.clone(), lines));
        }
    }
    sikemux_base::sort::by(&mut out, |a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    out.into_iter()
        .map(|(name, _, lines)| (name, lines))
        .collect()
}

fn collect_overlap_lines(held: &super::Held) -> Vec<String> {
    let mut lines = Vec::new();
    let mut used_chars = 0usize;
    let mut pinned: Vec<_> = held.knowledge.iter().filter(|k| k.pinned).collect();
    sikemux_base::sort::by_key(&mut pinned, |k| k.id);
    let mut unpinned: Vec<_> = held.knowledge.iter().filter(|k| !k.pinned).collect();
    sikemux_base::sort::by_key(&mut unpinned, |k| k.id);
    for known in pinned.into_iter().chain(unpinned) {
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
    let mut overlap_targets: Vec<(String, String)> = if space.org_id.is_some() {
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
    sikemux_base::sort::by(&mut overlap_targets, |a, b| {
        a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0))
    });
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

/// The org's own rules, then its knowledge, in at most `MAX_ORG_CHARS` with a static pointer
/// when overflow is omitted.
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

// Static count-free hints keep the pinned system-prompt prefix byte-stable when background counts churn.
fn more_org_hint(_omitted: usize) -> String {
    "- (more of the org's in memory_list scope org)".to_owned()
}

fn more_notes_hint(_omitted: usize) -> String {
    "- Additional notes omitted; see more in memory_list (pass query to search).".to_owned()
}

fn older_rules_hint(omitted: usize) -> String {
    let noun = if omitted == 1 {
        "rule remains"
    } else {
        "rules remain"
    };
    format!("- {omitted} older {noun} in memory_list (pass query to search).")
}

fn more_personal_hint(_omitted: usize) -> String {
    "- Older personal entries omitted; see more in memory_list (pass query to search).".to_owned()
}

fn more_space_hint(_omitted: usize) -> String {
    "- Older space entries omitted; see more in memory_list (pass query to search).".to_owned()
}

fn more_pinned_knowledge_hint(_omitted: usize) -> String {
    "- Additional pinned knowledge omitted; see more knowledge in memory_list (pass query to search).".to_owned()
}

fn more_knowledge_hint(omitted: usize) -> String {
    let noun = if omitted == 1 { "entry" } else { "entries" };
    format!("- {omitted} more knowledge {noun} in memory_list (pass query to search).")
}

fn more_decisions_hint(_omitted: usize) -> String {
    "- Additional decisions omitted; see more in memory_list (pass query for decisions & rationales).".to_owned()
}

struct StaticSection {
    header: String,
    lines: Vec<String>,
    /// Lower priority sections trim first when the combined Turn-1 static prefix exceeds
    /// `MAX_STATIC_PREFIX_CHARS`.
    priority: u8,
}

impl StaticSection {
    fn rendered_chars(&self) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let body: usize = self
            .lines
            .iter()
            .enumerate()
            .map(|(i, line)| line.chars().count() + usize::from(i > 0))
            .sum();
        self.header.chars().count() + 1 + body
    }

    fn render(self) -> String {
        format!("{}\n{}", self.header, self.lines.join("\n"))
    }
}

/// Trims lines from the end of `section` so its rendered length fits within `max_chars`,
/// appending a compact overflow hint when at least one line remains.
fn trim_section_to_budget(section: &mut StaticSection, max_chars: usize) -> usize {
    let mut trimmed = 0usize;
    while section.rendered_chars() > max_chars {
        if section.lines.pop().is_none() {
            break;
        }
        trimmed += 1;
    }
    if trimmed > 0 && !section.lines.is_empty() {
        section.lines.push("- (more in memory_list)".to_owned());
        while section.rendered_chars() > max_chars && section.lines.len() > 1 {
            let remove_at = section.lines.len() - 2;
            section.lines.remove(remove_at);
            trimmed += 1;
        }
        if section.rendered_chars() > max_chars {
            trimmed += section.lines.len().saturating_sub(1);
            section.lines.clear();
        }
    }
    trimmed
}

/// Bounds a group of sections to `max_chars` without dropping higher-priority sections ahead of
/// lower-priority overflow.
fn cap_sections_to_budget(
    mut sections: Vec<StaticSection>,
    max_chars: usize,
) -> (Vec<String>, usize) {
    sections.retain(|section| !section.lines.is_empty());
    let mut non_empty = sections.len();
    let mut total: usize = sections
        .iter()
        .enumerate()
        .map(|(i, s)| s.rendered_chars() + if i > 0 { 2 } else { 0 })
        .sum();
    if total <= max_chars {
        let rendered = sections.into_iter().map(StaticSection::render).collect();
        return (rendered, 0);
    }

    let mut dropped = 0usize;
    for prio in 0..=7u8 {
        if total <= max_chars {
            break;
        }
        for section in sections.iter_mut().rev() {
            if section.priority != prio || section.lines.is_empty() {
                continue;
            }
            let overage = total.saturating_sub(max_chars);
            if overage == 0 {
                break;
            }
            let before = section.rendered_chars();
            let target = before.saturating_sub(overage);
            dropped += trim_section_to_budget(section, target);
            let after = section.rendered_chars();
            let saved = before.saturating_sub(after);
            total = total.saturating_sub(saved);
            if after == 0 {
                if non_empty > 1 {
                    total = total.saturating_sub(2);
                }
                non_empty = non_empty.saturating_sub(1);
            }
            if total <= max_chars {
                break;
            }
        }
    }

    let rendered = sections
        .into_iter()
        .filter(|section| !section.lines.is_empty())
        .map(StaticSection::render)
        .collect();
    (rendered, dropped)
}

/// Bounds the Turn-1 static prefix to `MAX_STATIC_PREFIX_CHARS` without dropping higher-priority
/// invariants (`Rules`, `Pinned decisions`, `Pinned knowledge`) ahead of lower-priority overflow.
fn cap_static_prefix(sections: Vec<StaticSection>) -> (Vec<String>, usize) {
    cap_sections_to_budget(sections, MAX_STATIC_PREFIX_CHARS)
}

struct PinnedKnowledgeBlock {
    lines: Vec<String>,
    all_pinned_ids: HashSet<u64>,
    testing: Vec<u64>,
    dropped: usize,
}

/// Collects pinned knowledge across non-Space, non-wide applying stores for the Turn-1 static
/// prefix, capped at `MAX_PINNED_KNOWLEDGE` items and `MAX_PINNED_KNOWLEDGE_CHARS` chars.
fn collect_pinned_knowledge(
    state: &State,
    project: &str,
    included_personal_knowledge: &HashSet<u64>,
    fresh_since: Option<u64>,
) -> PinnedKnowledgeBlock {
    let mut candidates: Vec<(usize, u64, u64, String, bool)> = Vec::new();
    let mut all_pinned_ids = HashSet::new();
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
            if !known.pinned
                || known.superseded_by.is_some()
                || known.stale.is_some()
                || included_personal_knowledge.contains(&known.id)
            {
                continue;
            }
            all_pinned_ids.insert(known.id);
            let scope = repo.map(|name| format!(" [{name}]")).unwrap_or_default();
            let line = format!(
                "- #{}{scope} [pinned] {}",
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
            candidates.push((
                store_rank,
                known.updated_at.unwrap_or(known.learned.at),
                known.id,
                line,
                needs_testing,
            ));
        }
    }
    sikemux_base::sort::by(&mut candidates, |a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
    });

    let mut lines = Vec::new();
    let mut testing = Vec::new();
    let mut used_chars = 0usize;
    let mut omitted = 0usize;
    for (_, _, id, line, needs_testing) in candidates {
        if lines.len() >= MAX_PINNED_KNOWLEDGE {
            omitted += 1;
            continue;
        }
        let add = line.chars().count() + usize::from(!lines.is_empty());
        if !lines.is_empty() && used_chars + add > MAX_PINNED_KNOWLEDGE_CHARS {
            omitted += 1;
            continue;
        }
        used_chars += add;
        lines.push(line);
        if needs_testing {
            testing.push(id);
        }
    }
    if omitted > 0 {
        lines.push(more_pinned_knowledge_hint(omitted));
    }
    PinnedKnowledgeBlock {
        lines,
        all_pinned_ids,
        testing,
        dropped: omitted,
    }
}

/// Frozen 2-line static mirror pointer (deterministic per scope -> zero KV cache invalidation).
fn collect_research_mirror_pointer(core: &Core, project: &str) -> Option<StaticSection> {
    let dirs = super::mirror::permitted_scope_dirs_for_project(core, project);
    if dirs.is_empty() {
        return None;
    }
    let paths: Vec<String> = dirs.iter().map(|p| p.display().to_string()).collect();
    Some(StaticSection {
        header: format!(
            "Research mirror (read-only): {} ($SIKEMUX_RESEARCH_DIR)",
            paths.join(", ")
        ),
        lines: vec![
            "Check INDEX.md & rg first, read topics/ & sources/trusted/, and cite frontmatter card-<uuid>@v<N> or src-<uuid>@<anchor> in page(show, derivedFrom).".to_owned(),
        ],
        priority: 5,
    })
}

fn lookup_project_info(core: &Core, project: &str) -> Option<ProjectInfo> {
    let trimmed = project.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(found) = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|info| info.id == trimmed || info.path.to_string_lossy() == trimmed)
    {
        return Some(found);
    }
    core.workspaces().project_by_path_or_id(trimmed)
}

fn git_provider_label(provider: GitProvider) -> &'static str {
    match provider {
        GitProvider::Github => "github",
        GitProvider::BitbucketCloud => "bitbucket_cloud",
        GitProvider::BitbucketDc => "bitbucket_dc",
        GitProvider::Gitlab => "gitlab",
        GitProvider::Generic => "generic",
    }
}

fn org_role_label(link: &OrgProjectLink, has_repos: bool) -> String {
    let base = match link.role {
        ProjectRole::Lead => "lead",
        ProjectRole::Contributor => "contributor",
        ProjectRole::Viewer => "viewer",
    };
    if link.role == ProjectRole::Viewer || !link.can_write {
        format!("{base} (read-only)")
    } else if has_repos && link.git_permission == GitPermission::Read {
        format!("{base} (git: read-only)")
    } else {
        base.to_owned()
    }
}

fn repo_display_alias(name: &str, slug: Option<&str>, fallback_id: &str) -> String {
    let trimmed_name = name.trim();
    if !trimmed_name.is_empty() {
        return crate::text::one_line(trimmed_name);
    }
    if let Some(slug) = slug.map(str::trim).filter(|s| !s.is_empty()) {
        let leaf = slug.rsplit('/').next().unwrap_or(slug).trim();
        if !leaf.is_empty() {
            return crate::text::one_line(leaf);
        }
    }
    crate::text::one_line(fallback_id.trim())
}

fn format_repo_list(items: &[String]) -> String {
    let shown = items.len().min(MAX_ORG_CONTEXT_REPOS);
    let mut out = items
        .get(..shown)
        .map(|slice| slice.join(", "))
        .unwrap_or_default();
    let extra = items.len().saturating_sub(shown);
    if extra > 0 {
        out.push_str(&format!(", +{extra} more"));
    }
    out
}

/// Compact, deterministic Turn-1 context for active org projects when repo availability or access
/// role needs clarity (missing local repos, multi-root org projects, or viewer/read-only role).
/// Uses only in-memory workspace + org catalog state and returns `None` for normal local projects.
fn collect_org_project_context(core: &Core, project: &str) -> Option<StaticSection> {
    let info = lookup_project_info(core, project)?;
    let link = info.org_project.as_ref()?;
    if !link.is_active() {
        return None;
    }

    let cached_project = core
        .org_catalog_sync()
        .cached_projects(&link.org_id)
        .into_iter()
        .find(|cproj| cproj.id == link.org_project_id);

    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut seen_aliases: HashSet<String> = HashSet::new();
    let mut local_repos: Vec<(bool, String, String)> = Vec::new();
    let mut missing_repos: Vec<(bool, String, Option<GitProvider>)> = Vec::new();

    for repo in &info.repos {
        let alias = repo_display_alias(&repo.name, repo.repo_slug.as_deref(), &repo.id);
        let alias_key = alias.to_ascii_lowercase();
        if let Some(org_repo_id) = repo.org_repo_id.as_deref() {
            seen_ids.insert(org_repo_id.to_owned());
        }
        seen_aliases.insert(alias_key.clone());

        let provider = repo.provider.or_else(|| {
            cached_project.as_ref().and_then(|cproj| {
                cproj
                    .repos
                    .iter()
                    .find(|crepo| {
                        repo.org_repo_id.as_deref() == Some(crepo.id.as_str())
                            || repo_display_alias(&crepo.alias, Some(&crepo.repo_slug), &crepo.id)
                                .to_ascii_lowercase()
                                == alias_key
                    })
                    .map(|crepo| crepo.provider)
            })
        });

        if let Some(path) = repo.path.as_deref().filter(|p| !p.as_os_str().is_empty()) {
            local_repos.push((
                repo.primary,
                alias,
                crate::text::one_line(&path.to_string_lossy()),
            ));
        } else {
            missing_repos.push((repo.primary, alias, provider));
        }
    }

    if let Some(cproj) = cached_project.as_ref() {
        for crepo in &cproj.repos {
            let alias = repo_display_alias(&crepo.alias, Some(&crepo.repo_slug), &crepo.id);
            let alias_key = alias.to_ascii_lowercase();
            if seen_ids.contains(&crepo.id) || seen_aliases.contains(&alias_key) {
                continue;
            }
            seen_ids.insert(crepo.id.clone());
            seen_aliases.insert(alias_key);
            missing_repos.push((crepo.is_primary, alias, Some(crepo.provider)));
        }
    }

    sikemux_base::sort::by(&mut local_repos, |a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
            .then_with(|| a.2.cmp(&b.2))
    });
    sikemux_base::sort::by(&mut missing_repos, |a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
    });

    let has_missing = !missing_repos.is_empty();
    let is_multi_root = local_repos.len() + missing_repos.len() > 1;
    let is_viewer = link.is_viewer();
    if !(has_missing || is_multi_root || is_viewer) {
        return None;
    }

    let org_label = link
        .org_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            crate::server::shares::org_name(core, &link.org_id)
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_else(|| link.org_id.clone());
    let org_label = crate::text::one_line(&org_label);

    let project_name = if !info.name.trim().is_empty() {
        crate::text::one_line(info.name.trim())
    } else if !link.slug.trim().is_empty() {
        crate::text::one_line(link.slug.trim())
    } else {
        crate::text::one_line(&info.id)
    };
    let slug = crate::text::one_line(link.slug.trim());
    let has_any_repo = !local_repos.is_empty() || has_missing;
    let role = org_role_label(link, has_any_repo);

    let mut lines = Vec::with_capacity(4);
    if !slug.is_empty() {
        lines.push(format!(
            "- Project: {project_name} (org: {org_label}, slug: {slug}) | role: {role}"
        ));
    } else {
        lines.push(format!(
            "- Project: {project_name} (org: {org_label}) | role: {role}"
        ));
    }

    if !local_repos.is_empty() {
        let formatted: Vec<String> = local_repos
            .iter()
            .map(|(_, alias, path)| format!("{alias} ({path})"))
            .collect();
        lines.push(format!(
            "- Local repos on this host: {}",
            format_repo_list(&formatted)
        ));
    } else if has_missing {
        lines.push("- Local repos on this host: none (empty workspace stub)".to_owned());
    }

    if has_missing {
        let formatted: Vec<String> = missing_repos
            .iter()
            .map(|(_, alias, provider)| match provider {
                Some(p) => format!("{alias} ({})", git_provider_label(*p)),
                None => alias.clone(),
            })
            .collect();
        lines.push(format!(
            "- Not cloned on this host: {}",
            format_repo_list(&formatted)
        ));
    }

    let guidance = match (has_missing, is_viewer, has_any_repo) {
        (true, true, _) => "- Guidance: Do not search the empty stub folder or run blind git clone for missing repos. Your role is read-only — work from shared project memory, Library, and read-only connectors, check whether another online host/shed has the repo, and route repo/write requests to an authorized project teammate as a typed Story Deck work request via `call(name: \"agent_teammate\", arguments: { to, kind: \"work_request\", title, text, pages?, files? })` instead of plain `agent_send` chat pings.",
        (true, false, _) => "- Guidance: Do not search the empty stub folder or run blind git clone for missing repos. Check whether another online host/shed has the repo, guide the user to click Clone or Link folder… if they have access, or if they lack repo/write access work from shared project memory, Library, and connectors and hand off to an authorized project teammate via `call(name: \"agent_teammate\", arguments: { to, kind: \"work_request\", title, text, pages?, files? })` instead of trying to bypass permissions.",
        (false, true, true) => "- Guidance: Your project role is read-only. Work from local read-only files, shared project memory, Library, and read-only connectors. Route write, commit, PR, or code-change requests to an authorized project teammate as a typed Story Deck work request via `call(name: \"agent_teammate\", arguments: { to, kind: \"work_request\", title, text, pages?, files? })` instead of plain `agent_send` chat pings.",
        (false, true, false) => "- Guidance: Your project role is read-only. Work from shared project memory, Library, and read-only connectors. Route write requests to an authorized project teammate as a typed Story Deck work request via `call(name: \"agent_teammate\", arguments: { to, kind: \"work_request\", title, text, pages?, files? })` instead of plain `agent_send` chat pings.",
        (false, false, _) => "- Guidance: Multiple catalog repos are attached locally; target the matching local repo path above for each change.",
    };
    lines.push(guidance.to_owned());

    Some(StaticSection {
        header: "Org project context:".to_owned(),
        lines,
        priority: 7,
    })
}

fn collect_pinned_decisions(
    standing: &[Decision],
    live_goals: Option<&HashSet<u64>>,
) -> (Vec<String>, HashSet<u64>, usize) {
    let mut pinned: Vec<&Decision> = standing.iter().filter(|d| d.pinned).collect();
    sikemux_base::sort::by(&mut pinned, |a, b| {
        b.learned
            .at
            .cmp(&a.learned.at)
            .then_with(|| b.id.cmp(&a.id))
    });
    let total = pinned.len();
    let mut lines = Vec::new();
    let mut seen = HashSet::new();
    let mut used_chars = 0usize;
    for decision in pinned {
        if lines.len() >= MAX_PINNED_DECISIONS {
            break;
        }
        let line = format_decision_live(decision, None, live_goals);
        let add = line.chars().count() + usize::from(!lines.is_empty());
        if !lines.is_empty() && used_chars + add > MAX_PINNED_DECISIONS_CHARS {
            break;
        }
        used_chars += add;
        seen.insert(decision.id);
        lines.push(line);
    }
    let omitted = total.saturating_sub(lines.len());
    if omitted > 0 {
        lines.push(more_decisions_hint(omitted));
    }
    (lines, seen, omitted)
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
    sikemux_base::sort::by(&mut candidates, |a, b| {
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
    sikemux_base::sort::by(&mut candidates, |a, b| {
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

#[cfg(test)]
fn format_decision(decision: &Decision, goal: Option<u64>) -> String {
    format_decision_live(decision, goal, None)
}

fn format_decision_live(
    decision: &Decision,
    goal: Option<u64>,
    live_goals: Option<&HashSet<u64>>,
) -> String {
    let on = match decision.goal {
        Some(other)
            if decision.goal != goal && live_goals.is_none_or(|live| live.contains(&other)) =>
        {
            format!(" [goal #{other}]")
        }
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
    let (active_thesis_lines, active_thesis_ids) = collect_active_thesis(core, &project);
    let (personal_lines, space_section, rules, pinned_knowledge_lines) = {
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
        let mut skip_pinned = personal.included_knowledge.clone();
        skip_pinned.extend(active_thesis_ids.iter().copied());
        let pinned_knowledge = collect_pinned_knowledge(&state, &project, &skip_pinned, None);
        dropped_items += pinned_knowledge.dropped;
        (
            personal.lines,
            space_section,
            binding.lines,
            pinned_knowledge.lines,
        )
    };
    let pinned_decisions = super::spec::pinned_decisions(core, &project);
    let live_goals = board::goal::live_card_ids(core, &project);
    let (pinned_decision_lines, _, omitted_pinned_decisions) =
        collect_pinned_decisions(&pinned_decisions, live_goals.as_ref());
    dropped_items += omitted_pinned_decisions;

    let mut static_sections = Vec::new();
    if let Some(org_context) = collect_org_project_context(core, &project) {
        static_sections.push(org_context);
    }
    if !personal_lines.is_empty() {
        static_sections.push(StaticSection {
            header: format!("{PERSONAL_HEADING}:"),
            lines: personal_lines,
            priority: 4,
        });
    }
    if let Some((space_name, space_lines)) = space_section {
        if !space_lines.is_empty() {
            static_sections.push(StaticSection {
                header: format!("Space ({}):", crate::text::one_line(&space_name)),
                lines: space_lines,
                priority: 3,
            });
        }
    }
    if !rules.is_empty() {
        static_sections.push(StaticSection {
            header: "Rules:".to_owned(),
            lines: rules,
            priority: 7,
        });
    }
    if !active_thesis_lines.is_empty() {
        static_sections.push(StaticSection {
            header: "Active Thesis:".to_owned(),
            lines: active_thesis_lines,
            priority: 6,
        });
    }
    if !pinned_decision_lines.is_empty() {
        static_sections.push(StaticSection {
            header: "Pinned decisions:".to_owned(),
            lines: pinned_decision_lines,
            priority: 6,
        });
    }
    if !pinned_knowledge_lines.is_empty() {
        static_sections.push(StaticSection {
            header: "Pinned knowledge:".to_owned(),
            lines: pinned_knowledge_lines,
            priority: 5,
        });
    }
    let has_brief_content = !static_sections.is_empty()
        || !notes.is_empty()
        || board::briefing::goal_for(core, agent_id).is_some()
        || super::mirror::project_has_research(core, &project);
    if has_brief_content {
        if let Some(mirror_pointer) = collect_research_mirror_pointer(core, &project) {
            static_sections.push(mirror_pointer);
        }
    }
    let (mut sections, prefix_dropped) = cap_static_prefix(static_sections);
    dropped_items += prefix_dropped;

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

fn target_prefix_index(targets: &[String]) -> (HashSet<String>, Vec<&str>) {
    let mut prefixes = HashSet::new();
    let mut dir_targets = Vec::new();
    for target in targets {
        let clean = target.trim_matches('/');
        if clean.is_empty() {
            continue;
        }
        prefixes.insert(clean.to_owned());
        let mut cursor = clean;
        while let Some((parent, _)) = cursor.rsplit_once('/') {
            if parent.contains('/') {
                prefixes.insert(parent.to_owned());
            }
            cursor = parent;
        }
        if !super::anchor::has_known_extension(clean) {
            dir_targets.push(clean);
        }
    }
    (prefixes, dir_targets)
}

fn glob_match_path(pattern: &str, target: &str) -> bool {
    if let Some((prefix, suffix)) = pattern.split_once("/**") {
        let prefix = prefix.trim_matches('/');
        if prefix.split('/').count() < 2 {
            return false;
        }
        let rest = match target.strip_prefix(prefix) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => rest,
            _ => return false,
        };
        let tail = suffix.trim_start_matches('/');
        if tail.is_empty() {
            return true;
        }
        if let Some(ext) = tail.strip_prefix("*.") {
            return rest.ends_with(&format!(".{ext}"));
        }
        return rest.ends_with(tail);
    }
    if let Some((prefix, ext_part)) = pattern.rsplit_once("/*.") {
        let prefix = prefix.trim_matches('/');
        if prefix.split('/').count() < 2 || ext_part.contains('/') {
            return false;
        }
        let Some(rest) = target
            .strip_prefix(prefix)
            .and_then(|r| r.strip_prefix('/'))
        else {
            return false;
        };
        return !rest.contains('/') && rest.ends_with(&format!(".{ext_part}"));
    }
    if let Some(prefix) = pattern.strip_suffix("/*") {
        let prefix = prefix.trim_matches('/');
        if prefix.split('/').count() < 2 {
            return false;
        }
        let Some(rest) = target
            .strip_prefix(prefix)
            .and_then(|r| r.strip_prefix('/'))
        else {
            return false;
        };
        return !rest.is_empty() && !rest.contains('/');
    }
    false
}

fn scope_matches_targets(
    scope: &str,
    prefixes: &HashSet<String>,
    dir_targets: &[&str],
    targets: &[String],
) -> bool {
    let clean = scope.trim_matches('/');
    if clean.split('/').count() < 2 {
        return false;
    }
    if clean.contains('*') {
        return targets.iter().any(|target| glob_match_path(clean, target));
    }
    if prefixes.contains(clean) {
        return true;
    }
    dir_targets.iter().any(|dir| {
        clean
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
    })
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

struct JitCandidate {
    store_rank: usize,
    recency: u64,
    id: u64,
    line: String,
}

/// KV-cache-safe JIT sideband for path-scoped context and flagged stale facts matching `paths`.
/// Never mutates the Turn-1 static prefix, enforces a strict `MAX_JIT_CHARS` budget, ranks matches
/// by scope specificity and recency, and delivers each entry at most once per agent.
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
    let (target_prefixes, dir_targets) = target_prefix_index(&targets);
    let standing = super::spec::standing_decisions(core, project);
    let live_goals = board::goal::live_card_ids(core, project);
    let mut state = core.memory().state.locked();
    let mut active_candidates: Vec<JitCandidate> = Vec::new();
    let mut stale_candidates: Vec<JitCandidate> = Vec::new();
    {
        let delivered = state.jit_delivered.get(agent_id);
        let already = |id: u64| delivered.is_some_and(|set| set.contains(&id));
        for (store_rank, held) in state.applying(project).enumerate() {
            for rule in &held.rules {
                if rule.superseded_by.is_some()
                    || rule.pinned
                    || rule.learned.agent.is_none()
                    || rule.anchored_paths.is_empty()
                    || already(rule.id)
                {
                    continue;
                }
                let matched = rule.anchored_paths.iter().any(|anchor| {
                    scope_matches_targets(anchor, &target_prefixes, &dir_targets, &targets)
                });
                if !matched {
                    continue;
                }
                let recency = rule.updated_at.unwrap_or(rule.learned.at);
                if matches!(rule.stale, Some(Stale::CodeChanged { .. })) {
                    stale_candidates.push(JitCandidate {
                        store_rank,
                        recency,
                        id: rule.id,
                        line: format!(
                            "- #{} [stale: code changed, verify before relying on it] {}{}",
                            rule.id,
                            crate::text::clipped(
                                &crate::text::one_line(&rule.text),
                                MAX_NOTE_CHARS
                            ),
                            written_by(&rule.learned)
                        ),
                    });
                } else if rule.stale.is_none() {
                    active_candidates.push(JitCandidate {
                        store_rank,
                        recency,
                        id: rule.id,
                        line: agent_note(rule.id, &rule.text, &rule.learned),
                    });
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
                        scope_matches_targets(scope, &target_prefixes, &dir_targets, &targets)
                    });
                if !matched {
                    continue;
                }
                let recency = known.updated_at.unwrap_or(known.learned.at);
                if matches!(known.stale, Some(Stale::CodeChanged { .. })) {
                    stale_candidates.push(JitCandidate {
                        store_rank,
                        recency,
                        id: known.id,
                        line: format!(
                            "- #{} [stale: code changed, verify before relying on it] {}{}",
                            known.id,
                            crate::text::clipped(
                                &crate::text::one_line(&known.text),
                                MAX_NOTE_CHARS
                            ),
                            written_by(&known.learned)
                        ),
                    });
                } else if known.stale.is_none() {
                    active_candidates.push(JitCandidate {
                        store_rank,
                        recency,
                        id: known.id,
                        line: format!(
                            "- #{} {}{}",
                            known.id,
                            crate::text::clipped(
                                &crate::text::one_line(&known.text),
                                MAX_NOTE_CHARS
                            ),
                            written_by(&known.learned)
                        ),
                    });
                }
            }
        }
        for decision in &standing {
            if decision.pinned || decision.anchored_paths.is_empty() || already(decision.id) {
                continue;
            }
            let matched = decision.anchored_paths.iter().any(|anchor| {
                scope_matches_targets(anchor, &target_prefixes, &dir_targets, &targets)
            });
            if matched {
                active_candidates.push(JitCandidate {
                    store_rank: 0,
                    recency: decision.learned.at,
                    id: decision.id,
                    line: format_decision_live(decision, None, live_goals.as_ref()),
                });
            }
        }
    }
    if active_candidates.is_empty() && stale_candidates.is_empty() {
        return None;
    }
    let sort_candidates = |items: &mut Vec<JitCandidate>| {
        items.sort_by(|a, b| {
            a.store_rank
                .cmp(&b.store_rank)
                .then_with(|| b.recency.cmp(&a.recency))
                .then_with(|| b.id.cmp(&a.id))
        });
    };
    sort_candidates(&mut active_candidates);
    sort_candidates(&mut stale_candidates);

    let header = "Path-scoped context:";
    let mut used_chars = header.len();
    let mut out = Vec::new();
    let mut emitted_active = 0usize;
    let mut emitted_stale = 0usize;
    let delivered = state.jit_delivered.entry(agent_id.to_owned()).or_default();
    for item in active_candidates {
        if emitted_active >= MAX_JIT_ITEMS {
            break;
        }
        if delivered.contains(&item.id) {
            continue;
        }
        let add = 1 + item.line.chars().count();
        if !out.is_empty() && used_chars + add > MAX_JIT_CHARS {
            break;
        }
        delivered.insert(item.id);
        used_chars += add;
        emitted_active += 1;
        out.push(item.line);
    }
    for item in stale_candidates {
        if emitted_stale >= MAX_JIT_STALE {
            break;
        }
        if delivered.contains(&item.id) {
            continue;
        }
        let add = 1 + item.line.chars().count();
        if !out.is_empty() && used_chars + add > MAX_JIT_CHARS {
            break;
        }
        delivered.insert(item.id);
        used_chars += add;
        emitted_stale += 1;
        out.push(item.line);
    }
    (!out.is_empty()).then(|| format!("{header}\n{}", out.join("\n")))
}

fn collect_active_thesis(core: &Core, project: &str) -> (Vec<String>, HashSet<u64>) {
    let theses = super::sources::list_active_theses(core, project);
    let mut lines = Vec::new();
    let mut ids = HashSet::new();
    let mut used_chars = 0usize;
    for thesis in theses.into_iter().filter(|t| t.pinned) {
        if lines.len() >= MAX_ACTIVE_THESIS {
            break;
        }
        let body = crate::text::clipped(&crate::text::one_line(&thesis.text), 220);
        let refs = if thesis.source_refs.is_empty() {
            String::new()
        } else {
            let joined = thesis
                .source_refs
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            format!(" [{joined}]")
        };
        let line = format!("- #{} [thesis] {body}{refs}", thesis.id);
        let add = if lines.is_empty() {
            line.chars().count()
        } else {
            1 + line.chars().count()
        };
        if used_chars + add > MAX_ACTIVE_THESIS_CHARS {
            break;
        }
        used_chars += add;
        ids.insert(thesis.id);
        lines.push(line);
    }
    (lines, ids)
}

pub(crate) fn jit_for_text(
    core: &Core,
    agent_id: &str,
    project: &str,
    text: &str,
) -> Option<String> {
    let paths = extract_text_paths(text);
    (!paths.is_empty())
        .then(|| jit_for_paths(core, agent_id, project, &paths))
        .flatten()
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
    let standing = super::spec::standing_decisions(core, &project);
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
    let (active_thesis_lines, active_thesis_ids) = collect_active_thesis(core, &project);
    let mut org_sections = Vec::new();
    let mut dynamic_org_knowledge = Vec::new();
    let (
        personal_lines,
        space_section,
        overlap_sections,
        rules,
        pinned_knowledge_lines,
        mut knowledge,
        prev_knowledge_dropped,
    ) = {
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
        let mut org_non_pinned_knowledge = 0usize;
        for held in state.applying(&project) {
            let Some(shared) = (state.wide.values()).find(|shared| shared.key() == held.key) else {
                continue;
            };
            let (mut org_rules, mut org_facts) = (Vec::new(), Vec::new());
            let mut ordered_rules: Vec<_> = held.rules.iter().collect();
            ordered_rules.sort_by(|a, b| {
                b.pinned
                    .cmp(&a.pinned)
                    .then_with(|| {
                        b.updated_at
                            .unwrap_or(b.learned.at)
                            .cmp(&a.updated_at.unwrap_or(a.learned.at))
                    })
                    .then_with(|| b.id.cmp(&a.id))
            });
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
            let mut ordered_knowledge: Vec<_> = held.knowledge.iter().collect();
            ordered_knowledge.sort_by(|a, b| {
                b.pinned
                    .cmp(&a.pinned)
                    .then_with(|| {
                        b.updated_at
                            .unwrap_or(b.learned.at)
                            .cmp(&a.updated_at.unwrap_or(a.learned.at))
                    })
                    .then_with(|| b.id.cmp(&a.id))
            });
            for known in ordered_knowledge {
                if known.superseded_by.is_some()
                    || known.stale.is_some()
                    || personal.included_knowledge.contains(&known.id)
                    || active_thesis_ids.contains(&known.id)
                {
                    continue;
                }
                let is_agent_note = known.learned.agent.is_some() && !known.pinned;
                let about_match = has_read
                    && known
                        .about
                        .iter()
                        .any(|about| names(&read, &about.to_lowercase()));
                let fts_match = has_read && fts_knowledge.contains(&known.id);
                let fresh = known
                    .checked
                    .as_ref()
                    .is_some_and(|checked| checked.at >= fresh_since);
                let needs_testing = known.check.is_some() && !fresh;
                if is_agent_note {
                    if about_match || fts_match {
                        priority_notes.push(agent_note(known.id, &known.text, &known.learned));
                        if needs_testing {
                            testing.push(known.id);
                        }
                    }
                    continue;
                }
                // Static org facts (pinned or general untagged) stay in the immutable Turn-1 Org
                // section; task-matched tagged org facts ride the dynamic Knowledge tail.
                if known.pinned || known.about.is_empty() {
                    if !known.pinned {
                        if org_non_pinned_knowledge >= MAX_KNOWLEDGE {
                            dropped_items += 1;
                            continue;
                        }
                        org_non_pinned_knowledge += 1;
                    }
                    let pin = if known.pinned { " [pinned]" } else { "" };
                    org_facts.push(format!(
                        "- #{}{pin} {}",
                        known.id,
                        crate::text::one_line(&known.text)
                    ));
                    if needs_testing {
                        testing.push(known.id);
                    }
                } else if about_match || fts_match {
                    if org_non_pinned_knowledge >= MAX_KNOWLEDGE {
                        dropped_items += 1;
                        continue;
                    }
                    org_non_pinned_knowledge += 1;
                    dynamic_org_knowledge.push(format!(
                        "- #{} [{}] {}",
                        known.id,
                        crate::text::one_line(&shared.name),
                        crate::text::one_line(&known.text)
                    ));
                    if needs_testing {
                        testing.push(known.id);
                    }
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
        let mut skip_pinned_knowledge = personal.included_knowledge.clone();
        skip_pinned_knowledge.extend(active_thesis_ids.iter().copied());
        let pinned_knowledge =
            collect_pinned_knowledge(&state, &project, &skip_pinned_knowledge, Some(fresh_since));
        dropped_items += pinned_knowledge.dropped;
        testing.extend(pinned_knowledge.testing);

        let mut skip_knowledge = skip_pinned_knowledge;
        skip_knowledge.extend(pinned_knowledge.all_pinned_ids);
        let knowledge_block = collect_knowledge(
            &state,
            &project,
            &skip_knowledge,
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
            pinned_knowledge.lines,
            knowledge_block.lines,
            knowledge_block.dropped,
        )
    };
    want(core, testing);

    let live_goals = board::goal::live_card_ids(core, &project);
    let (pinned_decision_lines, pinned_decision_ids, dropped_pinned_decisions) =
        collect_pinned_decisions(&standing, live_goals.as_ref());
    dropped_items += dropped_pinned_decisions;

    // 1. KV-cache-immutable Turn-1 static prefix (strictly ordered & capped <= MAX_STATIC_PREFIX_CHARS).
    let mut static_sections = Vec::new();
    if let Some(org_context) = collect_org_project_context(core, &project) {
        static_sections.push(org_context);
    }
    if !personal_lines.is_empty() {
        static_sections.push(StaticSection {
            header: format!("{PERSONAL_HEADING}:"),
            lines: personal_lines,
            priority: 4,
        });
    }
    if let Some((space_name, space_lines)) = space_section {
        if !space_lines.is_empty() {
            static_sections.push(StaticSection {
                header: format!("Space ({}):", crate::text::one_line(&space_name)),
                lines: space_lines,
                priority: 3,
            });
        }
    }
    for (other_name, overlap_lines) in overlap_sections {
        if !overlap_lines.is_empty() {
            static_sections.push(StaticSection {
                header: format!(
                    "Shared from {} space (read-only):",
                    crate::text::one_line(&other_name)
                ),
                lines: overlap_lines,
                priority: 1,
            });
        }
    }
    for (org_name, org_lines) in org_sections {
        static_sections.push(StaticSection {
            header: format!("Org ({}):", crate::text::one_line(&org_name)),
            lines: org_lines,
            priority: 2,
        });
    }
    if !rules.is_empty() {
        static_sections.push(StaticSection {
            header: "Rules:".to_owned(),
            lines: rules,
            priority: 7,
        });
    }
    if !active_thesis_lines.is_empty() {
        static_sections.push(StaticSection {
            header: "Active Thesis:".to_owned(),
            lines: active_thesis_lines,
            priority: 6,
        });
    }
    if !pinned_decision_lines.is_empty() {
        static_sections.push(StaticSection {
            header: "Pinned decisions:".to_owned(),
            lines: pinned_decision_lines,
            priority: 6,
        });
    }
    if !pinned_knowledge_lines.is_empty() {
        static_sections.push(StaticSection {
            header: "Pinned knowledge:".to_owned(),
            lines: pinned_knowledge_lines,
            priority: 5,
        });
    }
    let has_brief_content = !static_sections.is_empty()
        || !on_board.is_empty()
        || !knowledge.is_empty()
        || !dynamic_org_knowledge.is_empty()
        || !priority_notes.is_empty()
        || !general_notes.is_empty()
        || goal.is_some()
        || !standing.is_empty()
        || super::mirror::project_has_research(core, &project);
    if has_brief_content {
        if let Some(mirror_pointer) = collect_research_mirror_pointer(core, &project) {
            static_sections.push(mirror_pointer);
        }
    }
    let (mut sections, prefix_dropped) = cap_static_prefix(static_sections);
    dropped_items += prefix_dropped;

    // 2. Dynamic per-work / per-task tail (placed after the static prefix so card/goal/task
    //    changes never invalidate the cached Turn-1 prefix, bounded by an aggregate char ceiling).
    sections.extend(on_board);
    let mut dynamic_sections = Vec::new();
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
            dynamic_sections.push(StaticSection {
                header: format!("Rules of goal card #{}:", goal.card),
                lines: goal_rules,
                priority: 4,
            });
        }
    }
    if !dynamic_org_knowledge.is_empty() {
        let had_hint = knowledge
            .last()
            .is_some_and(|line| line.contains("more in memory_list"));
        if had_hint {
            knowledge.pop();
        }
        knowledge.extend(dynamic_org_knowledge);
        let (mut capped, omitted_org) = cap_lines(
            knowledge,
            MAX_KNOWLEDGE,
            MAX_KNOWLEDGE_CHARS,
            more_knowledge_hint,
        );
        if prev_knowledge_dropped > 0 {
            if omitted_org > 0 {
                if let Some(last) = capped.last_mut() {
                    *last = more_knowledge_hint(prev_knowledge_dropped + omitted_org);
                }
            } else {
                capped.push(more_knowledge_hint(prev_knowledge_dropped));
            }
        }
        knowledge = capped;
        dropped_items += omitted_org;
    }
    if !knowledge.is_empty() {
        dynamic_sections.push(StaticSection {
            header: "Knowledge:".to_owned(),
            lines: knowledge,
            priority: 2,
        });
    }
    let goal = goal.as_ref().map(|goal| goal.card);
    let (decisions, dropped_decisions) = decided_dynamic(
        core,
        &project,
        &standing,
        &pinned_decision_ids,
        goal,
        live_goals.as_ref(),
        &task,
    );
    dropped_items += dropped_decisions;
    if !decisions.is_empty() {
        dynamic_sections.push(StaticSection {
            header: "Decided:".to_owned(),
            lines: decisions,
            priority: 3,
        });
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
        dynamic_sections.push(StaticSection {
            header: AGENT_NOTES.to_owned(),
            lines: notes,
            priority: 1,
        });
    }
    let dynamic_budget = if is_chief {
        MAX_DYNAMIC_TAIL_CHARS_CHIEF
    } else {
        MAX_DYNAMIC_TAIL_CHARS_WORKER
    };
    let (dynamic_rendered, dynamic_dropped) =
        cap_sections_to_budget(dynamic_sections, dynamic_budget);
    dropped_items += dynamic_dropped;
    sections.extend(dynamic_rendered);
    if dropped_items > 0 {
        core.activity_log()
            .core_used_count("brief.dropped_items", dropped_items as i64);
    }
    if let Some(profiles) = crate::server::browser_profiles::brief_line(core, &project) {
        sections.push(profiles);
    }
    (!sections.is_empty()).then(|| sections.join("\n\n"))
}

/// Dynamic non-pinned decisions matched by FTS5/BM25 for `task` (or newest goal/project decisions
/// when `task` is empty or matches nothing), excluding pinned decisions already in the static prefix.
fn decided_dynamic(
    core: &Core,
    project: &str,
    standing: &[Decision],
    pinned_seen: &HashSet<u64>,
    goal: Option<u64>,
    live_goals: Option<&HashSet<u64>>,
    task: &str,
) -> (Vec<String>, usize) {
    let mut seen: HashSet<u64> = standing
        .iter()
        .filter(|d| d.pinned || pinned_seen.contains(&d.id))
        .map(|d| d.id)
        .collect();

    let picked: Vec<&Decision> = if !task.trim().is_empty() {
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
            fallback_decisions(standing, goal, &seen)
        } else {
            by_rank
        }
    } else {
        fallback_decisions(standing, goal, &seen)
    };

    let total_picked = picked.len();
    let mut kept = Vec::new();
    let mut non_pinned_chars = 0usize;
    for decision in picked {
        if kept.len() >= MAX_DECISIONS {
            break;
        }
        let line = format_decision_live(decision, goal, live_goals);
        let add = line.chars().count() + usize::from(!kept.is_empty());
        if !kept.is_empty() && non_pinned_chars + add > MAX_DECISIONS_SECTION_CHARS {
            break;
        }
        non_pinned_chars += add;
        kept.push(line);
    }
    let dropped_from_picked = total_picked.saturating_sub(kept.len());
    let total_non_pinned = standing.iter().filter(|d| !d.pinned).count();
    let left = total_non_pinned.saturating_sub(kept.len());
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
    let mut pool: Vec<&Decision> = if !on_goal.is_empty() {
        on_goal
    } else {
        standing.iter().filter(|d| !seen.contains(&d.id)).collect()
    };
    pool.sort_by_key(|d| d.id);
    pool.get(pool.len().saturating_sub(NEWEST_DECISIONS)..)
        .unwrap_or_default()
        .to_vec()
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
#[path = "brief_tests.rs"]
mod tests;
