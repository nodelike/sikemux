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
const MAX_SPACE_RULES: usize = 12;
const MAX_SPACE_FACTS: usize = 8;
const MAX_SPACE_CHARS: usize = 1_400;
const MAX_OVERLAP_FACTS: usize = 4;
const MAX_OVERLAP_CHARS: usize = 600;
const MAX_KNOWLEDGE: usize = 12;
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

/// Cache-stable personal rules and pinned/general personal facts kept across every project.
/// Global person rules and pinned entries are never silently dropped.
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
    let ordered_rules = personal
        .rules
        .iter()
        .filter(|rule| rule.pinned)
        .chain(personal.rules.iter().filter(|rule| !rule.pinned));
    for rule in ordered_rules {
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
            block.lines.push(format_binding_rule(
                rule.id,
                &rule.text,
                rule.pinned,
                &rule.learned,
                None,
            ));
        }
    }
    let ordered_facts = personal
        .knowledge
        .iter()
        .filter(|known| known.pinned)
        .chain(personal.knowledge.iter().filter(|known| {
            !known.pinned && known.learned.agent.is_none() && known.about.is_empty()
        }));
    let mut non_pinned_facts = 0usize;
    for known in ordered_facts {
        if known.superseded_by.is_some()
            || known.stale.is_some()
            || (!include_vault && is_personal_vault_card(&known.text))
        {
            continue;
        }
        if !known.pinned {
            if non_pinned_facts >= MAX_PERSONAL_FACTS {
                block.dropped_non_pinned += 1;
                continue;
            }
            non_pinned_facts += 1;
        }
        block.included_knowledge.insert(known.id);
        let pin = if known.pinned { " [pinned]" } else { "" };
        block.lines.push(format!(
            "- #{}{pin} {}",
            known.id,
            crate::text::one_line(&known.text)
        ));
        if let Some(fresh_since) = fresh_since {
            let fresh = known
                .checked
                .as_ref()
                .is_some_and(|checked| checked.at >= fresh_since);
            if known.check.is_some() && !fresh {
                block.testing.push(known.id);
            }
        }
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
    let mut used_chars = 0usize;
    let mut non_pinned_rules = 0usize;

    let ordered_rules = held
        .rules
        .iter()
        .filter(|rule| rule.pinned)
        .chain(held.rules.iter().filter(|rule| !rule.pinned));
    for rule in ordered_rules {
        if rule.superseded_by.is_some()
            || (rule.learned.agent.is_some() && !rule.pinned && rule.stale.is_some())
            || (!include_vault && is_personal_vault_card(&rule.text))
        {
            continue;
        }
        if rule.learned.agent.is_some() && !rule.pinned {
            if agent_notes.len() < MAX_AGENT_NOTES {
                agent_notes.push(agent_note(rule.id, &rule.text, &rule.learned));
            } else {
                dropped_non_pinned += 1;
            }
            continue;
        }
        let formatted = format_binding_rule(rule.id, &rule.text, rule.pinned, &rule.learned, None);
        if !rule.pinned {
            let add = formatted.chars().count() + usize::from(!lines.is_empty());
            if non_pinned_rules >= MAX_SPACE_RULES
                || (!lines.is_empty() && used_chars + add > MAX_SPACE_CHARS)
            {
                dropped_non_pinned += 1;
                continue;
            }
            non_pinned_rules += 1;
            used_chars += add;
        } else {
            used_chars += formatted.chars().count() + usize::from(!lines.is_empty());
        }
        lines.push(formatted);
    }

    let ordered_facts =
        held.knowledge
            .iter()
            .filter(|known| known.pinned)
            .chain(held.knowledge.iter().filter(|known| {
                !known.pinned && known.learned.agent.is_none() && known.about.is_empty()
            }));
    let mut non_pinned_facts = 0usize;
    for known in ordered_facts {
        if known.superseded_by.is_some()
            || known.stale.is_some()
            || (!include_vault && is_personal_vault_card(&known.text))
        {
            continue;
        }
        let pin = if known.pinned { " [pinned]" } else { "" };
        let formatted = format!(
            "- #{}{pin} {}",
            known.id,
            crate::text::one_line(&known.text)
        );
        if !known.pinned {
            let add = formatted.chars().count() + usize::from(!lines.is_empty());
            if non_pinned_facts >= MAX_SPACE_FACTS
                || (!lines.is_empty() && used_chars + add > MAX_SPACE_CHARS)
            {
                dropped_non_pinned += 1;
                continue;
            }
            non_pinned_facts += 1;
            used_chars += add;
        } else {
            used_chars += formatted.chars().count() + usize::from(!lines.is_empty());
        }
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

fn more_notes_hint(omitted: usize) -> String {
    format!("- {omitted} more in memory_list (pass query to search).")
}

fn more_decisions_hint(omitted: usize) -> String {
    format!("- {omitted} more in memory_list (pass query for decisions & rationales).")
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
    let mut rules = Vec::new();
    let mut notes = Vec::new();
    let mut dropped_items = 0usize;
    let (personal_lines, space_section) = {
        let state = core.memory().state.locked();
        let personal = collect_personal(&state, None, is_chief);
        dropped_items += personal.dropped_non_pinned;
        notes.extend(personal.agent_notes);
        let space_section = collect_space(&state, &project, None, is_chief).map(|space| {
            dropped_items += space.dropped_non_pinned;
            notes.extend(space.agent_notes);
            (space.name, space.lines)
        });
        for held in state.applying(&project) {
            if matches!(held.store, Store::Personal | Store::Space) {
                continue;
            }
            let repo = (held.store == Store::Org)
                .then(|| {
                    state
                        .org_shared_for_key(&project, &held.key)
                        .and_then(|shared| shared.child_name.as_deref())
                })
                .flatten();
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
                    if notes.len() < MAX_AGENT_NOTES {
                        notes.push(agent_note(rule.id, &rule.text, &rule.learned));
                    } else {
                        dropped_items += 1;
                    }
                } else {
                    rules.push(format_binding_rule(
                        rule.id,
                        &rule.text,
                        rule.pinned,
                        &rule.learned,
                        repo,
                    ));
                }
            }
        }
        (personal.lines, space_section)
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
    let pinned_decisions: Vec<String> = super::spec::pinned_decisions(core, &project)
        .into_iter()
        .map(|decision| format_decision(&decision, None))
        .collect();
    if !pinned_decisions.is_empty() {
        sections.push(format!(
            "Pinned decisions:\n{}",
            pinned_decisions.join("\n")
        ));
    }
    if let Some(goal) = board::briefing::goal_for(core, agent_id) {
        let (agent_rules, binding_rules): (Vec<_>, Vec<_>) = board::goal::rules(core, &goal)
            .into_iter()
            .partition(|rule| rule.learned.agent.is_some());
        for rule in agent_rules {
            if notes.len() < MAX_AGENT_NOTES {
                notes.push(agent_note(rule.id, &rule.text, &rule.learned));
            } else {
                dropped_items += 1;
            }
        }
        let goal_rules: Vec<String> = binding_rules
            .into_iter()
            .map(|rule| format_binding_rule(rule.id, &rule.text, false, &rule.learned, None))
            .collect();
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
    let (mut rules, mut knowledge, mut testing) = (Vec::new(), Vec::new(), Vec::new());
    let mut priority_notes = Vec::new();
    let mut general_notes = Vec::new();
    let mut dropped_items = 0usize;
    let include_vault = is_chief || task_mentions_vault(&read);
    let (personal_lines, space_section, overlap_sections) = {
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
        let included_personal_knowledge = personal.included_knowledge;
        for held in state.applying(&project) {
            if held.store == Store::Space {
                continue;
            }
            let repo = (held.store == Store::Org)
                .then(|| {
                    state
                        .org_shared_for_key(&project, &held.key)
                        .and_then(|shared| shared.child_name.as_deref())
                })
                .flatten();
            let ordered_rules = held
                .rules
                .iter()
                .filter(|rule| rule.pinned)
                .chain(held.rules.iter().filter(|rule| !rule.pinned));
            for rule in ordered_rules {
                if held.store == Store::Personal
                    || rule.superseded_by.is_some()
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
                    rules.push(format_binding_rule(
                        rule.id,
                        &rule.text,
                        rule.pinned,
                        &rule.learned,
                        repo,
                    ));
                }
            }
            // Pinned knowledge first, then general / matched knowledge.
            let ordered = held
                .knowledge
                .iter()
                .filter(|known| known.pinned)
                .chain(held.knowledge.iter().filter(|known| !known.pinned));
            let mut non_pinned_knowledge = 0usize;
            for known in ordered {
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
                    let scope = repo.map(|name| format!(" [{name}]")).unwrap_or_default();
                    knowledge.push(format!(
                        "- #{}{scope}{pin} {}",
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
        }
        (personal.lines, space_section, overlap_sections)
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
    sections.extend(on_board);
    if !rules.is_empty() {
        sections.push(format!("Rules:\n{}", rules.join("\n")));
    }
    if !knowledge.is_empty() {
        sections.push(format!("Knowledge:\n{}", knowledge.join("\n")));
    }
    if let Some(goal) = &goal {
        let (agents_rules, binding_rules): (Vec<_>, Vec<_>) = (board::goal::rules(core, goal)
            .into_iter())
        .partition(|rule| rule.learned.agent.is_some());
        for rule in agents_rules {
            priority_notes.push(agent_note(rule.id, &rule.text, &rule.learned));
        }
        let goal_rules: Vec<String> = binding_rules
            .into_iter()
            .map(|rule| format_binding_rule(rule.id, &rule.text, false, &rule.learned, None))
            .collect();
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
    let mut non_pinned_kept = 0usize;
    let mut non_pinned_chars = 0usize;
    for decision in picked {
        let line = format_decision(decision, goal);
        if decision.pinned {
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
mod tests {
    use super::*;
    use crate::server::memory::Held;
    use sikemux_view::memory::{Knowledge, MemoryRule};

    fn person_learned(at: u64) -> Learned {
        Learned {
            agent: None,
            name: None,
            feed: None,
            turn: None,
            at,
            with: None,
            person: Some("Kishore".to_owned()),
        }
    }

    fn agent_learned(at: u64) -> Learned {
        Learned {
            agent: Some("agent-1".to_owned()),
            name: Some("Otter".to_owned()),
            feed: None,
            turn: None,
            at,
            with: None,
            person: None,
        }
    }

    #[test]
    fn personal_slot_enforces_caps_pins_first_and_isolates_agent_notes() {
        let mut state = State::default();
        let mut personal = Held::new(PERSONAL, Store::Personal);
        for i in 1..=20u64 {
            personal.rules.push(MemoryRule {
                id: i,
                text: format!("Personal rule {i}"),
                sensitive: false,
                learned: person_learned(i),
                was: None,
                moved: None,
                pinned: i == 19,
                supersedes: None,
                superseded_by: None,
                sync_id: None,
                updated_at: None,
                anchored_paths: Vec::new(),
                anchored_sha: None,
                stale: None,
            });
        }
        personal.rules.push(MemoryRule {
            id: 99,
            text: "Agent-noted personal preference".to_owned(),
            sensitive: false,
            learned: agent_learned(99),
            was: None,
            moved: None,
            pinned: false,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        });
        for i in 1..=12u64 {
            personal.knowledge.push(Knowledge {
                id: 100 + i,
                text: format!("Personal fact {i}"),
                about: Vec::new(),
                sensitive: false,
                check: None,
                learned: person_learned(100 + i),
                was: None,
                checked: None,
                stale: None,
                moved: None,
                pinned: i == 11,
                supersedes: None,
                superseded_by: None,
                sync_id: None,
                updated_at: None,
                anchored_paths: Vec::new(),
                anchored_sha: None,
            });
        }
        state.held.insert(PERSONAL.to_owned(), personal);

        let block = collect_personal(&state, None, true);
        assert_eq!(
            block.lines.len(),
            20 + 1 + MAX_PERSONAL_FACTS,
            "personal block must keep all global personal rules and pinned facts, capping only non-pinned facts"
        );
        assert_eq!(block.lines[0], "- #19 Personal rule 19");
        assert_eq!(block.lines[20], "- #111 [pinned] Personal fact 11");
        assert_eq!(block.agent_notes.len(), 1);
        assert!(block.agent_notes[0].contains("Agent-noted personal preference"));
        assert!(!block
            .lines
            .iter()
            .any(|line| line.contains("Agent-noted personal preference")));
    }

    #[test]
    fn format_decision_omits_why_rationale_and_clips_long_text() {
        let decision = Decision {
            id: 388,
            text: "Ship the 4 Sikemux product token/quota cuts surfaced by @Hakari's audit. "
                .repeat(4),
            why: Some("Long multi-paragraph rationale explaining every single measurement and alternative considered over 72 hours.".repeat(4)),
            goal: None,
            learned: agent_learned(10),
            was: None,
            retired: None,
            restored: None,
            asked: None,
            holder: None,
            pinned: true,
            supersedes: None,
            superseded_by: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        };
        let line = format_decision(&decision, None);
        assert!(line.starts_with("- #388 [pinned] "), "{line}");
        assert!(line.ends_with(" (@Otter)"), "{line}");
        assert!(
            !line.contains("multi-paragraph rationale"),
            "brief must omit decision why paragraphs: {line}"
        );
        assert!(
            line.chars().count() <= MAX_DECISION_CHARS + 32,
            "decision line must stay compact: {} chars",
            line.chars().count()
        );
    }

    #[test]
    fn cap_lines_enforces_worker_and_chief_char_and_count_budgets() {
        let long_notes: Vec<String> = (1..=30u64)
            .map(|id| {
                agent_note(
                    id,
                    &format!("Detailed note #{id} about unrelated GST/Udyam/DUNS/Vault business metadata that repeats across steps. {}", "x".repeat(250)),
                    &agent_learned(id),
                )
            })
            .collect();
        for note in &long_notes {
            assert!(
                note.chars().count() <= MAX_NOTE_CHARS + 24,
                "single note exceeded clip: {}",
                note.chars().count()
            );
        }

        let (worker, worker_omitted) = cap_lines(
            long_notes.clone(),
            MAX_WORKER_AGENT_NOTES,
            MAX_WORKER_AGENT_NOTES_CHARS,
            more_notes_hint,
        );
        assert!(worker_omitted > 0);
        assert!(worker.len() <= MAX_WORKER_AGENT_NOTES + 1);
        assert!(worker.last().unwrap().contains("more in memory_list"));
        let worker_body_chars: usize = worker[..worker.len() - 1]
            .iter()
            .map(|line| line.chars().count() + 1)
            .sum();
        assert!(
            worker_body_chars <= MAX_WORKER_AGENT_NOTES_CHARS + 1,
            "worker agent notes exceeded char budget: {worker_body_chars}"
        );

        let (chief, chief_omitted) = cap_lines(
            long_notes,
            MAX_CHIEF_AGENT_NOTES,
            MAX_CHIEF_AGENT_NOTES_CHARS,
            more_notes_hint,
        );
        assert!(chief_omitted > 0);
        assert!(chief.len() > worker.len());
        assert!(chief.len() <= MAX_CHIEF_AGENT_NOTES + 1);
        assert!(chief.last().unwrap().contains("more in memory_list"));
    }
}
