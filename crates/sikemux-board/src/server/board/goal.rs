//! What a project decided, in one list, each decision tagged with the goal it was made on, and
//! the rules a goal keeps on its card for its own agents. A goal is a card at the top of the
//! board, and one that keeps anything stays there. Each is corrected, keeping what it said
//! before, or retired; a full list drops its oldest retired first, then its oldest.
//! What agents settle among themselves goes in the list too, where the person can overrule it.

use crate::server::agent_now::AgentNowCore;
use crate::server::board_above::Overruled;
use crate::server::board_state::BoardParts;
use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::board::{OverruleParams, UndoOverruleParams};
use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::inbox::SwarmDecision;
use sikemux_view::memory::Learned;
use sikemux_view::slice::{Decision, GoalRule};

use super::{goal_of, project_at, project_view, GoalRef, ProjectBoard};
use crate::cli::protocol::HarnessRequest;
use crate::server::connection::blocking;
use crate::server::Core;
use crate::text::{clipped, to_keep};

const MAX_RULES: usize = 64;
const MAX_DECISIONS: usize = 2048;
const MAX_TEXT_CHARS: usize = 1000;

/// Who says something now, and in which chat turn; none for the person.
pub fn learned(core: &Core, agent: Option<&str>) -> Learned {
    let chat = agent.and_then(|agent| core.chats().get(agent));
    Learned {
        agent: agent.map(str::to_owned),
        name: agent.and_then(|agent| core.names().name(agent)),
        feed: chat.as_ref().map(|chat| chat.feed.id().to_owned()),
        turn: chat.as_ref().and_then(|chat| chat.feed.turn_start()),
        at: epoch_ms(),
        with: None,
        person: agent
            .is_none()
            .then(|| (core.board_above().person_name)(core))
            .flatten(),
    }
}

/// The rules and verifier ledger a goal card keeps, with the last id it gave rules.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Goal {
    last: u64,
    #[serde(default)]
    rules: Vec<GoalRule>,
    #[serde(default, skip_serializing_if = "super::verifier::GoalLedger::is_empty")]
    ledger: super::verifier::GoalLedger,
}

impl Goal {
    pub fn is_none(&self) -> bool {
        self.last == 0 && self.ledger.is_empty()
    }

    pub fn ledger(&self) -> &super::verifier::GoalLedger {
        &self.ledger
    }

    pub fn ledger_mut(&mut self) -> &mut super::verifier::GoalLedger {
        &mut self.ledger
    }

    /// Takes in `other`'s rules and verifier ledger as [`Decided::merge`] takes in decisions.
    pub(super) fn merge(&mut self, other: Goal) {
        self.ledger.merge(other.ledger);
        for mut rule in other.rules {
            let said = Said::rule(&rule);
            match (self.rules.iter_mut()).find(|own| said.same(&Said::rule(own))) {
                Some(own) if said.changed > Said::rule(own).changed => {
                    rule.id = own.id;
                    *own = rule;
                }
                Some(_) => {}
                None => {
                    make_room(&mut self.rules, MAX_RULES);
                    self.last += 1;
                    rule.id = self.last;
                    self.rules.push(rule);
                }
            }
        }
    }

    pub fn rules(&self) -> Vec<GoalRule> {
        self.rules.clone()
    }
}

/// Everything a project decided, oldest first, with the last id it gave.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decided {
    last: u64,
    #[serde(default)]
    decisions: Vec<Decision>,
}

impl Decided {
    pub fn is_none(&self) -> bool {
        self.last == 0
    }

    pub fn on_goal(&self, goal: u64) -> Vec<Decision> {
        (self.decisions.iter())
            .filter(|decision| decision.goal == Some(goal))
            .cloned()
            .collect()
    }

    pub fn standing(&self) -> impl Iterator<Item = &Decision> {
        (self.decisions.iter())
            .filter(|decision| decision.retired.is_none() && decision.superseded_by.is_none())
    }

    /// Decision `id`, made on `goal`. Decisions kept before the project had one list may share
    /// an id with another goal's, which the goal tells apart.
    fn find(&mut self, goal: Option<u64>, id: u64) -> Option<&mut Decision> {
        let at = (self.decisions.iter())
            .position(|decision| decision.id == id && decision.goal == goal)
            .or_else(|| {
                let mut same =
                    (self.decisions.iter().enumerate()).filter(|(_, decision)| decision.id == id);
                match (same.next(), same.next()) {
                    (Some((at, _)), None) => Some(at),
                    _ => None,
                }
            })?;
        self.decisions.get_mut(at)
    }

    /// Takes in `other`'s decisions after its own, oldest first, on the goals `card` renumbers.
    pub(super) fn fold(&mut self, other: Decided, card: impl Fn(u64) -> u64) {
        let mut decisions = other.decisions;
        sikemux_base::sort::by_key(&mut decisions, |decision| decision.learned.at);
        for mut decision in decisions {
            decision.goal = decision.goal.map(&card);
            self.add(decision);
        }
    }

    /// Takes in `other`'s decisions: of two that are the same, the one changed last stands, and
    /// one it lacks gets a new id.
    pub(super) fn merge(&mut self, other: Decided, card: impl Fn(u64) -> u64) {
        let mut decisions = other.decisions;
        sikemux_base::sort::by_key(&mut decisions, |decision| decision.learned.at);
        for mut decision in decisions {
            decision.goal = decision.goal.map(&card);
            let said = Said::decision(&decision);
            let same = (self.decisions.iter_mut())
                .find(|own| own.goal == decision.goal && said.same(&Said::decision(own)));
            match same {
                Some(own) if said.changed > Said::decision(own).changed => {
                    decision.id = own.id;
                    *own = decision;
                }
                Some(_) => {}
                None => drop(self.add(decision)),
            }
        }
    }

    pub fn decouple_goals(&mut self, live_cards: &HashSet<u64>) -> usize {
        let mut decoupled = 0;
        for decision in &mut self.decisions {
            if let Some(goal_id) = decision.goal {
                if !live_cards.contains(&goal_id) {
                    decision.goal = None;
                    decoupled += 1;
                }
            }
        }
        decoupled
    }

    pub fn decouple_goal_ids(&mut self, removed_cards: &HashSet<u64>) -> usize {
        if removed_cards.is_empty() {
            return 0;
        }
        let mut decoupled = 0;
        for decision in &mut self.decisions {
            if let Some(goal_id) = decision.goal {
                if removed_cards.contains(&goal_id) {
                    decision.goal = None;
                    decoupled += 1;
                }
            }
        }
        decoupled
    }

    pub(super) fn all(&self) -> &[Decision] {
        &self.decisions
    }

    pub(super) fn last(&self) -> u64 {
        self.last
    }

    pub(super) fn kept(&self) -> usize {
        self.decisions.len()
    }

    pub(super) fn skip_to(&mut self, last: u64) {
        self.last = self.last.max(last);
    }

    pub(super) fn split_off(&mut self, goes: impl Fn(&Decision) -> bool) -> Vec<Decision> {
        let (gone, kept) = std::mem::take(&mut self.decisions)
            .into_iter()
            .partition(goes);
        self.decisions = kept;
        gone
    }

    /// Takes in a decision that already has its number here, among the others by age.
    pub(super) fn take(&mut self, decision: Decision) {
        self.skip_to(decision.id);
        if (self.decisions.iter())
            .any(|own| own.id == decision.id && own.learned.at == decision.learned.at)
        {
            return;
        }
        let at = (self.decisions).partition_point(|own| own.learned.at <= decision.learned.at);
        self.decisions.insert(at, decision);
    }

    fn add(&mut self, mut decision: Decision) -> (Decision, Option<u64>) {
        let dropped = make_room_decisions(&mut self.decisions, MAX_DECISIONS);
        self.last += 1;
        decision.id = self.last;
        self.decisions.push(decision.clone());
        (decision, dropped)
    }
}

/// What tells a decision or a goal's rule kept on two hosts apart.
struct Said<'a> {
    id: u64,
    text: &'a str,
    at: u64,
    was: Option<&'a str>,
    /// When it was last made, corrected, retired or brought back.
    changed: u64,
}

impl<'a> Said<'a> {
    fn decision(decision: &'a Decision) -> Self {
        let retired = decision.retired.as_ref().map_or(0, |by| by.at);
        let restored = decision.restored.unwrap_or(0);
        Said {
            id: decision.id,
            text: &decision.text,
            at: decision.learned.at,
            was: decision.was.as_deref(),
            changed: decision.learned.at.max(retired).max(restored),
        }
    }

    fn rule(rule: &'a GoalRule) -> Self {
        let retired = rule.retired.as_ref().map_or(0, |by| by.at);
        Said {
            id: rule.id,
            text: &rule.text,
            at: rule.learned.at,
            was: rule.was.as_deref(),
            changed: rule.learned.at.max(retired),
        }
    }

    /// The same words, or the same id where one was corrected from the other.
    fn same(&self, other: &Said) -> bool {
        self.text == other.text
            || self.id == other.id
                && (self.at == other.at
                    || self.was == Some(other.text)
                    || other.was == Some(self.text))
    }
}

/// The project's decisions still standing that were made since `since`, newest first, at
/// most `most`. Pinned standing decisions are always included ahead of recent ones.
pub fn standing_since(core: &Core, project: &str, since: u64, most: usize) -> Vec<Decision> {
    let all = standing(core, project);
    let mut pinned: Vec<Decision> = all.iter().filter(|d| d.pinned).cloned().collect();
    pinned.reverse();
    let mut recent: Vec<Decision> = all
        .into_iter()
        .filter(|d| !d.pinned && d.learned.at >= since)
        .collect();
    recent.reverse();
    let mut out = pinned;
    out.extend(recent);
    out.truncate(most);
    out
}

/// The project's pinned standing decisions, oldest first.
pub fn pinned_standing(core: &Core, project: &str) -> Vec<Decision> {
    standing(core, project)
        .into_iter()
        .filter(|decision| decision.pinned)
        .collect()
}

/// The project's decisions that still stand, oldest first.
pub fn standing(core: &Core, project: &str) -> Vec<Decision> {
    let state = core.boards().state.locked();
    (state.of(project))
        .map(|board| board.decided.standing().cloned().collect())
        .unwrap_or_default()
}

/// The project's decisions (standing and overruled, excluding superseded), newest first.
pub fn all_decisions(core: &Core, project: &str) -> Vec<Decision> {
    let state = core.boards().state.locked();
    let mut decisions: Vec<Decision> = (state.of(project))
        .map(|board| {
            board
                .decided
                .decisions
                .iter()
                .filter(|decision| decision.superseded_by.is_none())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    sikemux_base::sort::by_key(&mut decisions, |decision| {
        std::cmp::Reverse(decision.learned.at)
    });
    decisions
}

/// A code-anchored staleness update for a single standing decision.
pub type DecisionAnchorUpdate = (
    u64,
    Vec<String>,
    Option<String>,
    Option<sikemux_view::memory::Stale>,
);

/// Applies code-anchored staleness updates to agent-authored standing decisions.
pub fn update_decision_staleness(core: &Core, project: &str, updates: &[DecisionAnchorUpdate]) {
    if updates.is_empty() {
        return;
    }
    let mut state = core.boards().state.locked();
    let Some(board) = state.of_mut(project) else {
        return;
    };
    let mut changed = false;
    for (id, paths, sha, stale) in updates {
        if let Some(decision) = board
            .decided
            .decisions
            .iter_mut()
            .find(|d| d.id == *id && d.learned.agent.is_some())
        {
            if decision.anchored_paths != *paths
                || decision.anchored_sha != *sha
                || decision.stale != *stale
            {
                decision.anchored_paths = paths.clone();
                decision.anchored_sha = sha.clone();
                decision.stale = stale.clone();
                changed = true;
            }
        }
    }
    let snapshot = if changed {
        let decisions = board.decided.decisions.clone();
        core.boards().save(&mut state, project);
        Some(decisions)
    } else {
        None
    };
    drop(state);
    if let Some(decisions) = snapshot {
        let first_id = updates.first().map_or(0, |(id, _, _, _)| *id);
        (core.board_above().memory_decision_changed)(
            core,
            project,
            decisions,
            first_id,
            false,
            format!("Decision #{first_id} updated: code anchor status refreshed."),
        );
    }
}

fn anchor_decision(project: &str, text: &str, why: Option<&str>) -> (Vec<String>, Option<String>) {
    let dir = std::path::Path::new(project);
    if !dir.is_dir() {
        return (Vec::new(), None);
    }
    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let combined = match why {
        Some(why) => format!("{text} {why}"),
        None => text.to_owned(),
    };
    for token in combined.split_whitespace() {
        let clean = token
            .trim_matches(|c: char| {
                matches!(
                    c,
                    '`' | '\'' | '"' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | ':'
                )
            })
            .trim_end_matches('.')
            .trim_start_matches("./");
        if clean.is_empty()
            || clean.len() > 240
            || clean.contains("://")
            || clean.starts_with('/')
            || clean.starts_with('~')
            || !clean.contains('/')
            || clean.contains("..")
        {
            continue;
        }
        if dir.join(clean).exists() && seen.insert(clean.to_owned()) {
            paths.push(clean.to_owned());
            if paths.len() >= 12 {
                break;
            }
        }
    }
    if paths.is_empty() {
        return (paths, None);
    }
    let sha = decision_head_sha(dir);
    (paths, sha)
}

fn decision_head_sha(project: &std::path::Path) -> Option<String> {
    let mut cur = project.to_path_buf();
    let git_dir = loop {
        let dot_git = cur.join(".git");
        if dot_git.is_dir() {
            break Some(dot_git);
        }
        if dot_git.is_file() {
            let content = std::fs::read_to_string(&dot_git).ok()?;
            let raw = content.trim().strip_prefix("gitdir:")?.trim();
            let p = std::path::Path::new(raw);
            break Some(if p.is_absolute() {
                p.to_path_buf()
            } else {
                cur.join(p)
            });
        }
        if !cur.pop() {
            break None;
        }
    }?;
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    if head.len() >= 40 && head.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(head.to_owned());
    }
    let ref_name = head.strip_prefix("ref:")?.trim();
    let common_dir = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|rel| git_dir.join(rel.trim()))
        .unwrap_or_else(|| git_dir.clone());
    for base in [&git_dir, &common_dir] {
        if let Ok(val) = std::fs::read_to_string(base.join(ref_name)) {
            let val = val.trim();
            if val.len() >= 40 && val.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(val.to_owned());
            }
        }
    }
    None
}

/// The rules goal `goal` keeps that still stand, oldest first.
///
/// When the agent works a Finite child card under a Standing parent, the child automatically
/// inherits the Standing parent's playbook rules while any rule defined on the child takes
/// precedence on conflict.
pub fn rules(core: &Core, goal: &GoalRef) -> Vec<GoalRule> {
    rules_for_card(core, &goal.project, goal.own_card.unwrap_or(goal.card))
}

/// Active rules effective on `card_id`, including inherited rules from ancestor goals (such as a
/// Standing parent work). Child rules take precedence over ancestor rules with the same normalized
/// text.
pub fn rules_for_card(core: &Core, project: &str, card_id: u64) -> Vec<GoalRule> {
    let state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return Vec::new();
    };
    let Ok(start) = board.card(card_id) else {
        return Vec::new();
    };
    let chain: Vec<&super::Card> = board.up_from(start).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut by_level: Vec<Vec<GoalRule>> = Vec::with_capacity(chain.len());
    // Walk child -> parent first so child rules claim precedence on normalized text conflicts.
    for card in &chain {
        let mut kept = Vec::new();
        for rule in card.goal.rules.iter().filter(|rule| rule.retired.is_none()) {
            let norm = rule
                .text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();
            if seen.insert(norm) {
                kept.push(rule.clone());
            }
        }
        by_level.push(kept);
    }
    // Present inherited parent playbook rules first, then child-specific overrides (oldest first).
    let mut out = Vec::new();
    for level in by_level.into_iter().rev() {
        out.extend(level);
    }
    out
}

/// A decision or a goal's rule, as one list of a goal's changes it.
trait Kept {
    const WORD: &'static str;
    fn id(&self) -> u64;
    fn retired(&self) -> bool;
    fn correct(&mut self, text: Option<String>, why: Option<String>, by: Learned);
    fn retire(&mut self, by: Learned);
}

impl Kept for Decision {
    const WORD: &'static str = "decision";

    fn id(&self) -> u64 {
        self.id
    }

    fn retired(&self) -> bool {
        self.retired.is_some()
    }

    fn correct(&mut self, text: Option<String>, why: Option<String>, by: Learned) {
        if let Some(text) = text {
            self.was = Some(std::mem::replace(&mut self.text, text));
        }
        if why.is_some() {
            self.why = why;
        }
        self.learned = by;
    }

    fn retire(&mut self, by: Learned) {
        self.retired = Some(by);
    }
}

impl Kept for GoalRule {
    const WORD: &'static str = "rule";

    fn id(&self) -> u64 {
        self.id
    }

    fn retired(&self) -> bool {
        self.retired.is_some()
    }

    fn correct(&mut self, text: Option<String>, _why: Option<String>, by: Learned) {
        if let Some(text) = text {
            self.was = Some(std::mem::replace(&mut self.text, text));
        }
        self.learned = by;
    }

    fn retire(&mut self, by: Learned) {
        self.retired = Some(by);
    }
}

#[derive(Clone, Copy)]
pub enum List {
    Decisions,
    Rules,
}

pub enum Change {
    New {
        text: String,
        why: Option<String>,
        pinned: bool,
        supersedes: Option<u64>,
    },
    Correct {
        id: u64,
        text: Option<String>,
        why: Option<String>,
        pinned: Option<bool>,
        supersedes: Option<u64>,
    },
    Retire {
        id: u64,
    },
}

impl Change {
    fn id(&self) -> Option<u64> {
        match self {
            Change::Correct { id, .. } | Change::Retire { id } => Some(*id),
            Change::New { .. } => None,
        }
    }

    /// Reads what is asked of a goal's decisions or rules; only a decision
    /// has a `why`, `pinned`, or `supersedes`.
    pub fn of(
        list: List,
        id: Option<u64>,
        text: Option<&str>,
        why: Option<&str>,
        retire: bool,
    ) -> Result<Self, String> {
        Self::of_with(list, id, text, why, retire, None, None)
    }

    pub fn of_with(
        list: List,
        id: Option<u64>,
        text: Option<&str>,
        why: Option<&str>,
        retire: bool,
        pinned: Option<bool>,
        supersedes: Option<u64>,
    ) -> Result<Self, String> {
        if !matches!(list, List::Decisions) && why.is_some() {
            return Err("Only a decision has a why".into());
        }
        let text = text
            .map(|text| to_keep(text, "text", MAX_TEXT_CHARS))
            .transpose()?;
        let why = why
            .map(|why| to_keep(why, "why", MAX_TEXT_CHARS))
            .transpose()?;
        match (id, text, why, retire, pinned, supersedes) {
            (None, _, _, true, _, _) => Err("Say which one to retire".into()),
            (None, Some(text), why, false, pinned, supersedes) => Ok(Change::New {
                text,
                why,
                pinned: pinned.unwrap_or(false),
                supersedes,
            }),
            (None, None, _, false, _, _) => Err("Say it, as text".into()),
            (Some(id), None, None, true, None, None) => Ok(Change::Retire { id }),
            (Some(_), _, _, true, _, _) => Err("Retire it, or correct it, not both".into()),
            (Some(_), None, None, false, None, None) => {
                Err("Say what changes: its text, pinned, supersedes or retire".into())
            }
            (Some(id), text, why, false, pinned, supersedes) => Ok(Change::Correct {
                id,
                text,
                why,
                pinned,
                supersedes,
            }),
        }
    }
}

/// Applies a change other than a new one to `kept`, found as `whose` {word} #`id`; answers
/// what happened.
fn apply<T: Kept>(
    kept: Option<&mut T>,
    whose: &str,
    change: Change,
    by: Learned,
) -> Result<String, String> {
    let word = T::WORD;
    let (Change::Correct { id, .. } | Change::Retire { id }) = &change else {
        return Err(format!("A new {word} is added, not changed"));
    };
    let id = *id;
    let owner = whose.strip_suffix("'s").unwrap_or(whose);
    let kept = kept.ok_or_else(|| format!("{owner} has no {word} #{id}"))?;
    if kept.retired() {
        return Err(format!(
            "{whose} {word} #{id} was retired; add it again instead"
        ));
    }
    match change {
        Change::Correct { text, why, .. } => {
            kept.correct(text, why, by);
            Ok(format!("{whose} {word} #{id} is corrected."))
        }
        _ => {
            kept.retire(by);
            Ok(format!("{whose} {word} #{id} is retired."))
        }
    }
}

/// Makes room for one more in `list` of at most `most`, dropping its oldest retired, else its
/// oldest; answers the id dropped.
fn make_room<T: Kept>(list: &mut Vec<T>, most: usize) -> Option<u64> {
    if list.len() < most {
        return None;
    }
    let oldest = list.iter().position(Kept::retired).unwrap_or(0);
    Some(list.remove(oldest).id())
}

/// Makes room for one more decision, evicting superseded non-pinned first, then retired
/// non-pinned, then oldest non-pinned, preserving pinned decisions ahead of unpinned ones.
fn make_room_decisions(list: &mut Vec<Decision>, most: usize) -> Option<u64> {
    if list.len() < most {
        return None;
    }
    let victim = list
        .iter()
        .position(|d| !d.pinned && d.superseded_by.is_some())
        .or_else(|| list.iter().position(|d| !d.pinned && d.retired.is_some()))
        .or_else(|| list.iter().position(|d| !d.pinned))
        .unwrap_or(0);
    Some(list.remove(victim).id())
}

/// Live card IDs currently on `project`'s board, or `None` when no board exists for `project`.
pub fn live_card_ids(core: &Core, project: &str) -> Option<HashSet<u64>> {
    let state = core.boards().state.locked();
    state
        .of(project)
        .map(|board| board.cards.iter().map(|card| card.id).collect())
}

/// Decouples decisions referencing archived or missing cards across every loaded board, preserving
/// pinned and standing decisions intact.
pub fn decouple_dangling_goals_all(core: &Core) -> usize {
    let mut total = 0;
    let mut state = core.boards().state.locked();
    let projects: Vec<String> = state
        .boards
        .values()
        .map(|board| board.folder.clone())
        .collect();
    for project in projects {
        let changed = match state.of_mut(&project) {
            Some(board) => {
                let live: HashSet<u64> = board.cards.iter().map(|card| card.id).collect();
                board.decided.decouple_goals(&live)
            }
            None => 0,
        };
        if changed > 0 {
            total += changed;
            core.boards().save(&mut state, &project);
        }
    }
    total
}

fn dropped_note<T: Kept>(dropped: Option<u64>, whose: &str, most: usize) -> String {
    dropped.map_or_else(String::new, |id| {
        format!(" {whose} keeps {most}, so {} #{id} was dropped.", T::WORD)
    })
}

/// Changes a decision of `project`, made on goal card `goal` when given, or a rule of that goal;
/// answers what happened, in words.
pub fn change(
    core: &Core,
    project: &str,
    goal: Option<u64>,
    list: List,
    change: Change,
    by: Learned,
) -> Result<String, String> {
    let mut state = core.boards().state.locked();
    let board = state.made(project);
    if let Some(goal) = goal {
        let card = board.card(goal)?;
        let child_of_standing = card
            .parent
            .and_then(|parent_id| board.card(parent_id).ok())
            .is_some_and(super::Card::is_standing);
        if card.parent.is_some() && !(matches!(list, List::Rules) && child_of_standing) {
            return Err(format!(
                "Card #{goal} sits under another card; a goal is a card at the top"
            ));
        }
    }
    let mut decided = None;
    let mut delta_note: Option<(u64, bool, String)> = None;
    let by_person = by.agent.is_none();
    let said = match (list, goal) {
        (List::Decisions, _) => {
            let whose = goal.map_or("The project's".to_owned(), |goal| format!("Goal #{goal}'s"));
            match change {
                Change::New {
                    text,
                    why,
                    pinned,
                    supersedes,
                } => {
                    if let Some(old_id) = supersedes {
                        if board.decided.find(None, old_id).is_none()
                            && !board.decided.decisions.iter().any(|d| d.id == old_id)
                        {
                            return Err(format!(
                                "Cannot supersede decision #{old_id}: no such decision exists"
                            ));
                        }
                    }
                    let (anchored_paths, anchored_sha) = if by.agent.is_some() {
                        anchor_decision(project, &text, why.as_deref())
                    } else {
                        (Vec::new(), None)
                    };
                    let (decision, dropped) = board.decided.add(Decision {
                        id: 0,
                        goal,
                        text,
                        why,
                        holder: by.agent.clone(),
                        learned: by,
                        was: None,
                        retired: None,
                        restored: None,
                        asked: None,
                        pinned,
                        supersedes,
                        superseded_by: None,
                        anchored_paths,
                        anchored_sha,
                        stale: None,
                    });
                    let id = decision.id;
                    if let Some(old_id) = supersedes.filter(|old| *old != id) {
                        for old in &mut board.decided.decisions {
                            if old.id == old_id {
                                old.superseded_by = Some(id);
                            }
                        }
                    }
                    let pin_tag = if pinned { " [pinned]" } else { "" };
                    let sup_tag = supersedes
                        .map(|old| format!(" (supersedes #{old})"))
                        .unwrap_or_default();
                    delta_note = Some((
                        id,
                        by_person,
                        format!(
                            "Decision #{id}{pin_tag}: {}{sup_tag}",
                            crate::text::one_line(&decision.text)
                        ),
                    ));
                    decided = decision.holder.is_some().then_some(decision);
                    let on = goal.map_or("for the project".to_owned(), |goal| {
                        format!("on goal #{goal}")
                    });
                    let dropped = dropped_note::<Decision>(dropped, "The project", MAX_DECISIONS);
                    format!("Decision #{id} is kept {on}.{dropped}")
                }
                Change::Correct {
                    id,
                    text,
                    why,
                    pinned,
                    supersedes,
                } => {
                    if let Some(old_id) = supersedes {
                        if old_id == id {
                            return Err(format!("Decision #{id} cannot supersede itself"));
                        }
                        if !board.decided.decisions.iter().any(|d| d.id == old_id) {
                            return Err(format!(
                                "Cannot supersede decision #{old_id}: no such decision exists"
                            ));
                        }
                    }
                    let decision = board.decided.find(goal, id).ok_or_else(|| {
                        let owner = whose.strip_suffix("'s").unwrap_or(&whose);
                        format!("{owner} has no decision #{id}")
                    })?;
                    if decision.retired.is_some() {
                        return Err(format!(
                            "{whose} decision #{id} was retired; add it again instead"
                        ));
                    }
                    if text.is_some() || why.is_some() {
                        decision.correct(text, why, by);
                        if decision.learned.agent.is_some() {
                            let (paths, sha) =
                                anchor_decision(project, &decision.text, decision.why.as_deref());
                            decision.anchored_paths = paths;
                            decision.anchored_sha = sha;
                            decision.stale = None;
                        }
                    }
                    if let Some(pin) = pinned {
                        decision.pinned = pin;
                    }
                    if let Some(old_id) = supersedes {
                        decision.supersedes = Some(old_id);
                    }
                    let updated_text = crate::text::one_line(&decision.text);
                    let pin_tag = if decision.pinned { " [pinned]" } else { "" };
                    if let Some(old_id) = supersedes {
                        for old in &mut board.decided.decisions {
                            if old.id == old_id {
                                old.superseded_by = Some(id);
                            }
                        }
                    }
                    delta_note = Some((
                        id,
                        by_person,
                        format!("Decision #{id} updated{pin_tag}: {updated_text}"),
                    ));
                    format!("{whose} decision #{id} is corrected.")
                }
                change @ Change::Retire { .. } => {
                    let id = change.id().unwrap_or(0);
                    let decision = board.decided.find(goal, id);
                    let res = apply(decision, &whose, change, by)?;
                    delta_note = Some((id, by_person, format!("Decision #{id} retired.")));
                    res
                }
            }
        }
        (List::Rules, None) => return Err("A rule is kept on a goal".into()),
        (List::Rules, Some(goal)) => {
            let card = board.card_mut(goal)?;
            card.updated_at = epoch_ms();
            let kept = &mut card.goal;
            let whose = format!("Goal #{goal}'s");
            match change {
                Change::New { text, .. } => {
                    let dropped = make_room(&mut kept.rules, MAX_RULES);
                    kept.last += 1;
                    let id = kept.last;
                    kept.rules.push(GoalRule {
                        id,
                        text,
                        learned: by,
                        was: None,
                        retired: None,
                    });
                    let dropped =
                        dropped_note::<GoalRule>(dropped, &format!("Goal #{goal}"), MAX_RULES);
                    format!("Rule #{id} is kept on goal #{goal}.{dropped}")
                }
                change => {
                    let id = change.id();
                    let rule = kept.rules.iter_mut().find(|rule| Some(rule.id) == id);
                    apply(rule, &whose, change, by)?
                }
            }
        }
    };
    let decisions_snapshot = delta_note.as_ref().map(|_| board.decided.decisions.clone());
    core.boards().save(&mut state, project);
    drop(state);
    if let (Some((id, by_person, note)), Some(decisions)) = (delta_note, decisions_snapshot) {
        (core.board_above().memory_decision_changed)(core, project, decisions, id, by_person, note);
    }
    if let Some(decision) = decided {
        (core.board_above().chief_decided)(core, project, goal, &decision);
    }
    Ok(said)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ToolDecide {
    decision: Option<u64>,
    text: Option<String>,
    why: Option<String>,
    #[serde(default)]
    retire: bool,
    /// The person chose it, in their answer to the agent's question that started this turn.
    #[serde(default)]
    person: bool,
    /// Keep this decision pinned in Tier 1 briefs regardless of recency.
    #[serde(default)]
    pinned: Option<bool>,
    /// Earlier decision id this decision replaces and retires from active briefs.
    #[serde(default)]
    supersedes: Option<u64>,
    /// Opt-in: scope this decision to the agent's active goal card instead of project-wide.
    #[serde(default)]
    goal: bool,
}

/// `decide`: records, corrects or retires a decision of the project. Decisions default to
/// project scope (`goal: None`) unless `goal: true` opts into the agent's active goal card.
pub async fn tool(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "decide")?;
    let given: ToolDecide =
        serde_json::from_value(request.params.clone()).map_err(|error| error.to_string())?;
    let core = core.clone();
    let project = crate::server::caller::project_of(&core, request);
    blocking(move || {
        let deciding = Change::of_with(
            List::Decisions,
            given.decision,
            given.text.as_deref(),
            given.why.as_deref(),
            given.retire,
            given.pinned,
            given.supersedes,
        )?;
        let (project, goal) = if given.goal {
            let goal_ref = goal_of(&core, &agent).ok_or_else(|| {
                "You are not working on an active goal card; omit goal to record a project decision"
                    .to_owned()
            })?;
            let active = {
                let mut state = core.boards().state.locked();
                state
                    .of_mut(&goal_ref.project)
                    .and_then(|board| board.active_goal_log(goal_ref.card).map(|card| card.id))
            };
            let goal_id = active.ok_or_else(|| {
                format!(
                    "Goal card #{} is closed or archived; omit goal to record a project decision",
                    goal_ref.card
                )
            })?;
            (goal_ref.project, Some(goal_id))
        } else {
            (project, None)
        };
        let answers = (core.chats().get(&agent))
            .and_then(|chat| chat.feed.turn_prompt())
            .map(|prompt| answers_in(&prompt))
            .unwrap_or_default();
        let decided = [given.text.as_deref(), given.why.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        let mut by = learned(&core, Some(&agent));
        if (given.person && !answers.is_empty())
            || (answers.iter()).any(|(question, answer)| records_answer(&decided, question, answer))
        {
            by.agent = None;
            by.name = None;
        }
        let said = change(&core, &project, goal, List::Decisions, deciding, by)?;
        Ok(json!({ "goal": goal, "note": said }))
    })
    .await
    .map_err(|error| error.to_string())
}

/// The answers in `prompt`, the message that started an agent's turn, that the person gave to
/// that agent's questions, each with the question it answers.
fn answers_in(prompt: &str) -> Vec<(String, String)> {
    (prompt.split("<question-answer ").skip(1))
        .filter_map(|block| {
            let (tag, rest) = block.split_once('>')?;
            let question = (tag.split_once("question=\""))
                .and_then(|(_, rest)| rest.split_once('"'))
                .map_or("", |(question, _)| question);
            let answer = rest.split("</question-answer>").next()?.trim();
            Some((unescaped(question), answer.to_owned()))
        })
        .collect()
}

fn unescaped(attribute: &str) -> String {
    attribute
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Whether a decision saying `decided` records what the person answered to `question`: it holds
/// most of the longer words of their answer, or of the question for a bare "Yes" or "No".
fn records_answer(decided: &str, question: &str, answer: &str) -> bool {
    let decided = longer_words(decided);
    let mut said = longer_words(answer);
    said.remove("recommended");
    if said.is_empty() {
        said = longer_words(question);
    }
    let held = said.iter().filter(|word| decided.contains(*word)).count();
    !said.is_empty() && held * 2 >= said.len()
}

fn longer_words(text: &str) -> HashSet<String> {
    (text.split(|c: char| !c.is_alphanumeric()))
        .filter(|word| word.chars().count() >= 4)
        .map(str::to_lowercase)
        .collect()
}

/// Something agents settled without the person.
pub struct Settled {
    pub project: String,
    /// The agent that decided.
    pub by: String,
    /// The agent that goes by it.
    pub holder: String,
    /// The question it settles, when one did and the record may name it.
    pub asked: Option<String>,
    pub text: String,
    pub why: Option<String>,
}

/// Keeps what agents settled, tagged with the goal its holder works on.
pub fn keep_settled(core: &Core, settled: Settled) -> Option<(Option<u64>, u64)> {
    let goal = goal_of(core, &settled.holder);
    let learned = learned(core, Some(&settled.by));
    let project = goal
        .as_ref()
        .map_or(settled.project, |goal| goal.project.clone());
    let mut state = core.boards().state.locked();
    let board = state.made(&project);
    let goal = goal.and_then(|goal| board.active_goal_log(goal.card).map(|card| card.id));
    let (anchored_paths, anchored_sha) =
        anchor_decision(&project, &settled.text, settled.why.as_deref());
    let (decision, _) = board.decided.add(Decision {
        id: 0,
        goal,
        text: clipped(&settled.text, MAX_TEXT_CHARS),
        why: settled.why.map(|why| clipped(&why, MAX_TEXT_CHARS)),
        learned,
        was: None,
        retired: None,
        restored: None,
        asked: (settled.asked).map(|asked| clipped(&asked, MAX_TEXT_CHARS)),
        holder: Some(settled.holder),
        pinned: false,
        supersedes: None,
        superseded_by: None,
        anchored_paths,
        anchored_sha,
        stale: None,
    });
    let decisions_snapshot = board.decided.decisions.clone();
    core.boards().save(&mut state, &project);
    drop(state);
    (core.board_above().memory_decision_changed)(
        core,
        &project,
        decisions_snapshot,
        decision.id,
        false,
        format!(
            "Decision #{}: {}",
            decision.id,
            crate::text::one_line(&decision.text)
        ),
    );
    (core.board_above().chief_decided)(core, &project, goal, &decision);
    Some((goal, decision.id))
}

/// What agents decided that nobody overruled, oldest first, in `project` or in every project: on a
/// goal since `since`, as the goal's page lists the rest, and on a project's own log whenever, as
/// nowhere else lists it.
pub fn decided_since(core: &Core, since: Option<u64>, project: Option<&str>) -> Vec<SwarmDecision> {
    let state = core.boards().state.locked();
    let mut decided = Vec::new();
    for board in state.boards.values() {
        if project.is_some_and(|project| project != board.folder) {
            continue;
        }
        let recent = board.decided.standing().filter(|decision| {
            let from = decision.goal.and(since).unwrap_or(0);
            decision.holder.is_some() && decision.learned.at >= from
        });
        decided.extend(recent.map(|decision| SwarmDecision {
            project: board.folder.clone(),
            goal: decision.goal,
            decision: decision.clone(),
        }));
    }
    sikemux_base::sort::by_key(&mut decided, |swarm| swarm.decision.learned.at);
    decided
}

/// The person overrules what agents decided: it is retired, and the agent that goes by it hears,
/// as does the one that decided it. Asked again for a decision they already overruled, as a
/// second click sent before the first is answered, it changes nothing and answers the board.
pub async fn overrule(core: &Arc<Core>, params: OverruleParams) -> Result<ProjectBoard, String> {
    let (project, overruled, view) = {
        let core = core.clone();
        blocking(move || {
            let project = project_at(&core, &params.project)?;
            let by = learned(&core, None);
            let mut state = core.boards().state.locked();
            let board = (state.of_mut(&project))
                .ok_or_else(|| "This project keeps no decisions".to_owned())?;
            let decision = (board.decided.find(params.goal, params.decision))
                .ok_or("That decision is not kept here")?;
            let already = (decision.retired.as_ref()).is_some_and(|by| by.agent.is_none());
            if decision.retired.is_some() && !already {
                return Err("That decision has been retired already".into());
            }
            let overruled = (!already).then(|| {
                decision.retired = Some(by);
                decision.clone()
            });
            let snapshot = overruled.as_ref().map(|_| board.decided.decisions.clone());
            if overruled.is_some() {
                core.boards().save(&mut state, &project);
            }
            drop(state);
            let view = project_view(&core, &project);
            let overruled = overruled.map(|decision| (decision, params.instead, snapshot));
            Ok((project, overruled, view))
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let Some((decision, instead, snapshot)) = overruled else {
        return Ok(view);
    };
    let goal = decision.goal;
    let told: Vec<String> = (decision.holder.iter())
        .chain(
            decision
                .learned
                .agent
                .iter()
                .filter(|by| Some(*by) != decision.holder.as_ref()),
        )
        .cloned()
        .collect();
    for agent in &told {
        let name = core.names().name_or_id(agent);
        let text = instead
            .clone()
            .unwrap_or_else(|| "The person overruled this.".to_owned());
        let note = "The person overruled this decision of the team's. Stop going by it and undo what rests on it; if they have not said what they want instead, hold that work until they do.".to_owned();
        let overruled = Overruled {
            question: decision.says(),
            asker: name,
            asker_id: agent.clone(),
            cli: core
                .agent_now(agent)
                .cli()
                .unwrap_or_else(|| "agent".to_owned()),
            text,
            note,
        };
        if let Err(error) = (core.board_above().messages_overruled)(core, overruled).await {
            eprintln!(
                "sikemux core: an overruled decision in {project} did not reach its agent: {error}"
            );
        }
    }
    if let Some(decisions) = snapshot {
        (core.board_above().memory_decision_changed)(
            core,
            &project,
            decisions,
            decision.id,
            true,
            format!("Decision #{} overruled by the person.", decision.id),
        );
    }
    (core.board_above().chief_overruled)(core, &project, goal, (decision.id, &decision.text), told);
    Ok(view)
}

/// Undoes the person's Overrule: the decision stands again, the rule that brought its kind to
/// them is retired, and the agents the Overrule told and the chief hear it stands. Only a
/// decision the person retired by Overrule comes back.
/// Asked again for a decision that already stands, it changes nothing and answers the board.
pub async fn undo_overrule(
    core: &Arc<Core>,
    params: UndoOverruleParams,
) -> Result<ProjectBoard, String> {
    let id = params.decision;
    let (project, undone, view) = {
        let core = core.clone();
        blocking(move || {
            let project = project_at(&core, &params.project)?;
            let mut state = core.boards().state.locked();
            let board = (state.of_mut(&project))
                .ok_or_else(|| "This project keeps no decisions".to_owned())?;
            let decision = (board.decided.find(params.goal, params.decision))
                .ok_or("That decision is not kept here")?;
            let stands = decision.retired.is_none();
            if !stands && !(decision.retired.as_ref()).is_some_and(|by| by.agent.is_none()) {
                return Err("That decision is not overruled".into());
            }
            let effective_goal = decision.goal;
            let undone = match stands {
                true => None,
                false => {
                    let (used_goal, overrule) = match (core.board_above().chief_undoable)(
                        &core,
                        &project,
                        effective_goal,
                        params.decision,
                    ) {
                        Ok(overrule) => (effective_goal, overrule),
                        Err(_) if params.goal != effective_goal => (
                            params.goal,
                            (core.board_above().chief_undoable)(
                                &core,
                                &project,
                                params.goal,
                                params.decision,
                            )?,
                        ),
                        Err(error) => return Err(error.into()),
                    };
                    decision.retired = None;
                    decision.restored = Some(epoch_ms());
                    Some((used_goal, overrule, decision.text.clone()))
                }
            };
            let snapshot = undone.as_ref().map(|_| board.decided.decisions.clone());
            if undone.is_some() {
                core.boards().save(&mut state, &project);
            }
            drop(state);
            let view = project_view(&core, &project);
            Ok((project, undone.map(|(g, o, t)| (g, o, t, snapshot)), view))
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let Some((goal, overrule, text, snapshot)) = undone else {
        return Ok(view);
    };
    if let Some(decisions) = snapshot {
        (core.board_above().memory_decision_changed)(
            core,
            &project,
            decisions,
            id,
            true,
            format!("Decision #{id} restored: {}", crate::text::one_line(&text)),
        );
    }
    (core.board_above().chief_overrule_undone)(core, &project, goal, (id, &text), overrule).await;
    Ok(view)
}

/// How many decisions agents made in `project` from `from` to `to`, and how many of all its
/// decisions the person overruled then.
pub fn counted_since(core: &Core, project: &str, from: u64, to: u64) -> (usize, usize) {
    let state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return (0, 0);
    };
    let decisions = board.decided.decisions.iter();
    let (mut decided, mut overruled) = (0, 0);
    for decision in decisions {
        let within = |at: u64| (from..to).contains(&at);
        if decision.learned.agent.is_some() && within(decision.learned.at) {
            decided += 1;
        }
        if (decision.retired.as_ref()).is_some_and(|by| by.agent.is_none() && within(by.at)) {
            overruled += 1;
        }
    }
    (decided, overruled)
}

/// An Overrule: the rule it kept and the agents it told.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Overrule {
    pub rule: Option<u64>,
    /// The kept rule's words on one line, so undoing the Overrule retires only that rule.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub words: String,
    pub told: Vec<String>,
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn sample_decision(id: u64, goal: Option<u64>, pinned: bool) -> Decision {
        Decision {
            id,
            text: format!("Decision text #{id}"),
            why: None,
            goal,
            learned: Learned {
                agent: Some("agent-1".to_owned()),
                name: Some("Worker".to_owned()),
                feed: None,
                turn: None,
                at: id * 10,
                with: None,
                person: None,
            },
            was: None,
            retired: None,
            restored: None,
            asked: None,
            holder: None,
            pinned,
            supersedes: None,
            superseded_by: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        }
    }

    #[test]
    fn make_room_decisions_evicts_superseded_and_retired_before_pinned() {
        let mut list = vec![
            sample_decision(1, None, true),
            sample_decision(2, None, false),
            sample_decision(3, None, false),
            sample_decision(4, None, false),
        ];
        list[2].retired = Some(list[2].learned.clone());
        list[3].superseded_by = Some(1);

        assert_eq!(make_room_decisions(&mut list, 4), Some(4));
        assert_eq!(make_room_decisions(&mut list, 3), Some(3));
        assert_eq!(make_room_decisions(&mut list, 2), Some(2));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, 1, "pinned decision must survive eviction");
    }

    #[test]
    fn decouple_goals_clears_archived_refs_preserving_pinned_and_find_by_id() {
        let mut decided = Decided::default();
        let (d1, _) = decided.add(sample_decision(0, Some(296), true));
        let (d2, _) = decided.add(sample_decision(0, Some(42), false));
        let (d3, _) = decided.add(sample_decision(0, Some(77), false));

        // Archiving card #296 decouples d1 while keeping it pinned and intact
        let archived: HashSet<u64> = [296].into_iter().collect();
        assert_eq!(decided.decouple_goal_ids(&archived), 1);
        assert!(decided.on_goal(296).is_empty());

        // Hygiene decouple against live board cards clears missing card #77, keeps live #42
        let live: HashSet<u64> = [42].into_iter().collect();
        assert_eq!(decided.decouple_goals(&live), 1);

        // Callers passing legacy goal Some(296) still resolve d1 uniquely by id
        let found = decided
            .find(Some(296), d1.id)
            .expect("legacy goal caller resolves decoupled decision by id");
        assert!(found.pinned);
        assert_eq!(found.goal, None);
        assert_eq!(decided.find(Some(42), d2.id).and_then(|d| d.goal), Some(42));
        assert_eq!(decided.find(None, d3.id).and_then(|d| d.goal), None);
    }
}
