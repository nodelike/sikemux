use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_calls::board::{CardCommit, CardPull, CardStatus};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::proof::{
    GradeReceipt, GradeVerdict, ProofBadge, ProofKind, ProofState, RiskTier,
};

use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, What};
use crate::server::Core;
use crate::text::clipped;

use super::{Board, Card};

const MAX_RECEIPTS: usize = 64;
const MAX_GRADE_RECEIPTS: usize = 32;
const MAX_PROJECT_RECEIPTS: usize = 256;
const MAX_STEPPING_STONES: usize = 64;
const MAX_EXCERPT_CHARS: usize = 800;

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalBudget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_wall_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<u32>,
    #[serde(default)]
    pub spent_usd: f64,
    #[serde(default)]
    pub attempts_used: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_advisor_uses: Option<u32>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub advisor_uses: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisor_budget_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub advisor_spent_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_advisor_turn: Option<u64>,
}

impl GoalBudget {
    pub fn is_exceeded(&self, now_ms: u64, started_at: u64) -> Option<String> {
        if let Some(max_usd) = self.max_usd.filter(|cap| *cap > 0.0) {
            if self.spent_usd >= max_usd {
                return Some(format!(
                    "Goal spend budget exhausted (${:.2} / ${:.2})",
                    self.spent_usd, max_usd
                ));
            }
        }
        if let Some(max_wall_ms) = self.max_wall_ms.filter(|cap| *cap > 0) {
            let elapsed = now_ms.saturating_sub(started_at);
            if elapsed >= max_wall_ms {
                return Some(format!(
                    "Goal wall-clock budget exhausted ({}s / {}s)",
                    elapsed / 1000,
                    max_wall_ms / 1000
                ));
            }
        }
        if let Some(max_attempts) = self.max_attempts.filter(|cap| *cap > 0) {
            if self.attempts_used >= max_attempts {
                return Some(format!(
                    "Goal attempt budget exhausted ({} / {})",
                    self.attempts_used, max_attempts
                ));
            }
        }
        None
    }
}

/// Core-executed, unspoofable verification receipt bound to a command, exit code, tree hash,
/// and host key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifierReceipt {
    pub id: u64,
    #[serde(default)]
    pub kind: ProofKind,
    #[serde(default)]
    pub tier: RiskTier,
    pub command: String,
    pub exit_code: i32,
    pub passed: bool,
    pub tree_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
    pub ran_at: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_excerpt: Option<String>,
    pub signature: String,
}

impl VerifierReceipt {
    #[allow(clippy::too_many_arguments)]
    pub fn signed(
        id: u64,
        command: String,
        exit_code: i32,
        tree_hash: String,
        host_key: Option<String>,
        ran_at: u64,
        duration_ms: u64,
        output_excerpt: Option<String>,
    ) -> Self {
        Self::signed_typed(
            id,
            ProofKind::ProjectCheck,
            RiskTier::Standard,
            command,
            exit_code,
            tree_hash,
            None,
            None,
            None,
            host_key,
            ran_at,
            duration_ms,
            output_excerpt,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn signed_typed(
        id: u64,
        kind: ProofKind,
        tier: RiskTier,
        command: String,
        exit_code: i32,
        tree_hash: String,
        commit: Option<String>,
        agent_id: Option<String>,
        card_id: Option<u64>,
        host_key: Option<String>,
        ran_at: u64,
        duration_ms: u64,
        output_excerpt: Option<String>,
    ) -> Self {
        let passed = exit_code == 0;
        let signature = receipt_signature(
            id,
            kind,
            tier,
            &command,
            exit_code,
            &tree_hash,
            host_key.as_deref(),
            ran_at,
        );
        Self {
            id,
            kind,
            tier,
            command,
            exit_code,
            passed,
            tree_hash,
            commit,
            agent_id,
            card_id,
            host_key,
            ran_at,
            duration_ms,
            output_excerpt: output_excerpt.map(|text| clipped(text.trim(), MAX_EXCERPT_CHARS)),
            signature,
        }
    }

    pub fn verify_signature(&self) -> bool {
        let expected = receipt_signature(
            self.id,
            self.kind,
            self.tier,
            &self.command,
            self.exit_code,
            &self.tree_hash,
            self.host_key.as_deref(),
            self.ran_at,
        );
        self.signature == expected && self.passed == (self.exit_code == 0)
    }

    pub fn matches_commit(&self, sha: &str) -> bool {
        if sha.is_empty() {
            return false;
        }
        self.commit.as_deref().is_some_and(|c| commit_eq(c, sha)) || commit_eq(&self.tree_hash, sha)
    }
}

fn commit_eq(a: &str, b: &str) -> bool {
    a == b || (a.len() >= 7 && b.len() >= 7 && (a.starts_with(b) || b.starts_with(a)))
}

#[derive(Clone, Debug)]
pub struct NewReceipt {
    pub kind: ProofKind,
    pub tier: RiskTier,
    pub command: String,
    pub exit_code: i32,
    pub tree_hash: String,
    pub commit: Option<String>,
    pub agents: Vec<String>,
    pub card_id: Option<u64>,
    pub host_key: Option<String>,
    pub duration_ms: u64,
    pub output_excerpt: Option<String>,
}

/// Project-wide bounded receipt ledger kept on the project's board so every check is
/// queryable by card, commit, or agent even when work runs without a goal card.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectReceipts {
    #[serde(default)]
    next_receipt: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<VerifierReceipt>,
}

impl ProjectReceipts {
    pub fn is_empty(&self) -> bool {
        self.receipts.is_empty()
    }

    pub fn push(&mut self, mut receipt: VerifierReceipt) -> VerifierReceipt {
        self.next_receipt += 1;
        receipt.id = self.next_receipt;
        receipt.signature = receipt_signature(
            receipt.id,
            receipt.kind,
            receipt.tier,
            &receipt.command,
            receipt.exit_code,
            &receipt.tree_hash,
            receipt.host_key.as_deref(),
            receipt.ran_at,
        );
        self.receipts.push(receipt.clone());
        let over = self.receipts.len().saturating_sub(MAX_PROJECT_RECEIPTS);
        if over > 0 {
            self.receipts.drain(..over);
        }
        receipt
    }

    pub(super) fn fold(&mut self, other: ProjectReceipts, card: impl Fn(u64) -> u64) {
        for mut receipt in other.receipts {
            receipt.card_id = receipt.card_id.map(&card);
            if !self
                .receipts
                .iter()
                .any(|own| own.signature == receipt.signature)
            {
                self.push(receipt);
            }
        }
    }

    pub(super) fn merge(&mut self, other: ProjectReceipts, card: impl Fn(u64) -> u64) {
        for mut receipt in other.receipts {
            receipt.card_id = receipt.card_id.map(&card);
            if !self
                .receipts
                .iter()
                .any(|own| own.signature == receipt.signature)
            {
                self.next_receipt = self.next_receipt.max(receipt.id);
                self.receipts.push(receipt);
            }
        }
        self.receipts.sort_by_key(|receipt| receipt.ran_at);
        let over = self.receipts.len().saturating_sub(MAX_PROJECT_RECEIPTS);
        if over > 0 {
            self.receipts.drain(..over);
        }
    }
}

/// Structured record of an attempt on a goal so later turns do not repeat failed dead ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteppingStone {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub hypothesis: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_delta: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalLedger {
    #[serde(default)]
    next_receipt: u64,
    #[serde(default)]
    next_stone: u64,
    #[serde(default)]
    next_grade: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<GoalBudget>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<VerifierReceipt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stepping_stones: Vec<SteppingStone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grade_receipts: Vec<GradeReceipt>,
}

impl GoalLedger {
    pub fn is_empty(&self) -> bool {
        self.budget.is_none()
            && self.receipts.is_empty()
            && self.stepping_stones.is_empty()
            && self.grade_receipts.is_empty()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_receipt(
        &mut self,
        command: String,
        exit_code: i32,
        tree_hash: String,
        host_key: Option<String>,
        duration_ms: u64,
        output_excerpt: Option<String>,
    ) -> VerifierReceipt {
        self.push_typed_receipt(
            ProofKind::ProjectCheck,
            RiskTier::Standard,
            command,
            exit_code,
            tree_hash,
            None,
            None,
            None,
            host_key,
            duration_ms,
            output_excerpt,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_typed_receipt(
        &mut self,
        kind: ProofKind,
        tier: RiskTier,
        command: String,
        exit_code: i32,
        tree_hash: String,
        commit: Option<String>,
        agent_id: Option<String>,
        card_id: Option<u64>,
        host_key: Option<String>,
        duration_ms: u64,
        output_excerpt: Option<String>,
    ) -> VerifierReceipt {
        self.next_receipt += 1;
        let receipt = VerifierReceipt::signed_typed(
            self.next_receipt,
            kind,
            tier,
            command,
            exit_code,
            tree_hash,
            commit,
            agent_id,
            card_id,
            host_key,
            epoch_ms(),
            duration_ms,
            output_excerpt,
        );
        self.receipts.push(receipt.clone());
        while self.receipts.len() > MAX_RECEIPTS {
            self.receipts.remove(0);
        }
        receipt
    }

    pub fn push_stepping_stone(
        &mut self,
        agent: Option<String>,
        hypothesis: String,
        outcome: String,
        metric_delta: Option<String>,
        commit: Option<String>,
    ) -> SteppingStone {
        self.next_stone += 1;
        let stone = SteppingStone {
            id: self.next_stone,
            agent,
            hypothesis,
            outcome,
            metric_delta,
            commit,
            at: epoch_ms(),
        };
        if let Some(budget) = &mut self.budget {
            budget.attempts_used = budget.attempts_used.saturating_add(1);
        }
        self.stepping_stones.push(stone.clone());
        while self.stepping_stones.len() > MAX_STEPPING_STONES {
            self.stepping_stones.remove(0);
        }
        stone
    }

    pub fn push_grade_receipt(&mut self, mut receipt: GradeReceipt) -> GradeReceipt {
        self.next_grade = self.next_grade.saturating_add(1);
        receipt.id = self.next_grade;
        receipt.signature = super::grader::sign_grade_receipt(
            receipt.id,
            receipt.work_id,
            &receipt.grader_model,
            receipt.verdict,
            receipt.confidence,
            &receipt.criteria,
            &receipt.layer1_receipt_ids,
            receipt.ran_at,
        );
        self.grade_receipts.push(receipt.clone());
        let over = self.grade_receipts.len().saturating_sub(MAX_GRADE_RECEIPTS);
        if over > 0 {
            self.grade_receipts.drain(..over);
        }
        receipt
    }

    pub fn latest_grade_for_work(&self, work_id: u64) -> Option<&GradeReceipt> {
        self.grade_receipts
            .iter()
            .rev()
            .find(|receipt| receipt.work_id == work_id)
    }

    pub fn revision_count_for_work(&self, work_id: u64) -> u32 {
        self.grade_receipts
            .iter()
            .filter(|receipt| receipt.work_id == work_id && receipt.verdict == GradeVerdict::Revise)
            .count() as u32
    }

    pub fn merge(&mut self, other: GoalLedger) {
        if self.budget.is_none() {
            self.budget = other.budget;
        }
        for receipt in other.receipts {
            if !self
                .receipts
                .iter()
                .any(|own| own.signature == receipt.signature)
            {
                self.next_receipt = self.next_receipt.max(receipt.id);
                self.receipts.push(receipt);
            }
        }
        while self.receipts.len() > MAX_RECEIPTS {
            self.receipts.remove(0);
        }
        for stone in other.stepping_stones {
            if !self
                .stepping_stones
                .iter()
                .any(|own| own.at == stone.at && own.hypothesis == stone.hypothesis)
            {
                self.next_stone = self.next_stone.max(stone.id);
                self.stepping_stones.push(stone);
            }
        }
        while self.stepping_stones.len() > MAX_STEPPING_STONES {
            self.stepping_stones.remove(0);
        }
        for grade in other.grade_receipts {
            if !self
                .grade_receipts
                .iter()
                .any(|own| own.signature == grade.signature)
            {
                self.next_grade = self.next_grade.max(grade.id);
                self.grade_receipts.push(grade);
            }
        }
        let over = self.grade_receipts.len().saturating_sub(MAX_GRADE_RECEIPTS);
        if over > 0 {
            self.grade_receipts.drain(..over);
        }
    }
}

/// Verified board facts for a goal card, used to render a deterministic zero-LLM GoalSummary.
#[derive(Clone, Debug)]
pub struct GoalFacts {
    pub card_id: u64,
    pub title: String,
    pub status: CardStatus,
    pub created_at: u64,
    pub updated_at: u64,
    pub slices: Vec<SliceFact>,
    pub commits: Vec<CardCommit>,
    pub pulls: Vec<CardPull>,
    pub ledger: GoalLedger,
}

#[derive(Clone, Debug)]
pub struct SliceFact {
    pub id: u64,
    pub title: String,
    pub status: CardStatus,
    pub owner: Option<String>,
    pub checked: Option<String>,
    pub result: Option<String>,
    pub updated_at: u64,
}

pub fn facts(core: &Core, project: &str, goal_card: u64) -> Option<GoalFacts> {
    let state = core.boards().state.locked();
    let board = state.of(project)?;
    let root = board.card(goal_card).ok()?;
    let mut commits = root.commits.clone();
    let mut pulls = root.pulls.clone();
    let mut updated_at = root.updated_at;
    let mut slices = Vec::new();
    for card in board.under(goal_card) {
        updated_at = updated_at.max(card.updated_at);
        commits.extend(card.commits.iter().cloned());
        pulls.extend(card.pulls.iter().cloned());
        slices.push(SliceFact {
            id: card.id,
            title: card.title.clone(),
            status: card.status,
            owner: card.owner_name(core),
            checked: card.checked.clone(),
            result: card.result.clone(),
            updated_at: card.updated_at,
        });
    }
    commits.sort_by_key(|c| c.at);
    commits.dedup_by(|a, b| a.sha == b.sha);
    pulls.dedup_by(|a, b| a.number == b.number);
    Some(GoalFacts {
        card_id: root.id,
        title: root.title.clone(),
        status: root.status,
        created_at: root.at,
        updated_at,
        slices,
        commits,
        pulls,
        ledger: root.goal.ledger().clone(),
    })
}

/// Core-only entry point for recording a typed verifier receipt into both the project-wide
/// ledger and any matching goal card ledgers.
pub fn record(core: &Core, project: &str, new: NewReceipt) -> VerifierReceipt {
    let now = epoch_ms();
    let mut state = core.boards().state.locked();
    let board = state.made(project);
    let mut matched_cards: Vec<u64> = Vec::new();
    if let Some(id) = new.card_id {
        if board.card(id).is_ok() {
            matched_cards.push(id);
        }
    }
    for agent in &new.agents {
        let card = board
            .open_working_card(agent)
            .or_else(|| {
                board
                    .cards
                    .iter()
                    .filter(|card| {
                        card.owner_id() == Some(agent.as_str())
                            || card.asked.as_ref().is_some_and(|asked| {
                                asked.owners.iter().any(|owner| owner.agent == *agent)
                                    || asked.landed_by.as_deref() == Some(agent.as_str())
                            })
                    })
                    .max_by_key(|card| card.updated_at)
            })
            .map(|card| card.id);
        if let Some(id) = card.filter(|id| !matched_cards.contains(id)) {
            matched_cards.push(id);
        }
    }
    if let Some(sha) = new.commit.as_deref() {
        for card in &board.cards {
            let has_sha = card.commits.iter().any(|c| commit_eq(&c.sha, sha))
                || card
                    .asked
                    .as_ref()
                    .and_then(|asked| asked.commit.as_deref())
                    .is_some_and(|c| commit_eq(c, sha));
            if has_sha && !matched_cards.contains(&card.id) {
                matched_cards.push(card.id);
            }
        }
    }
    let primary_card = matched_cards.first().copied();
    let primary_agent = new.agents.first().cloned();
    let draft = VerifierReceipt::signed_typed(
        0,
        new.kind,
        new.tier,
        new.command.clone(),
        new.exit_code,
        new.tree_hash.clone(),
        new.commit.clone(),
        primary_agent.clone(),
        primary_card,
        new.host_key.clone(),
        now,
        new.duration_ms,
        new.output_excerpt.clone(),
    );
    let stored = board.receipts.push(draft);

    let mut goal_roots: Vec<u64> = Vec::new();
    for id in &matched_cards {
        if let Ok(card) = board.card(*id) {
            let root_id = board.goal_above(card).id;
            if !goal_roots.contains(&root_id) {
                goal_roots.push(root_id);
            }
        }
    }
    for root_id in goal_roots {
        if let Ok(card) = board.card_mut(root_id) {
            card.goal.ledger_mut().push_typed_receipt(
                new.kind,
                new.tier,
                new.command.clone(),
                new.exit_code,
                new.tree_hash.clone(),
                new.commit.clone(),
                primary_agent.clone(),
                primary_card,
                new.host_key.clone(),
                new.duration_ms,
                new.output_excerpt.clone(),
            );
            card.updated_at = now;
        }
    }
    core.boards().save(&mut state, project);
    drop(state);
    core.changed(What::View);
    stored
}

/// Core-only entry point for recording an unspoofable verifier receipt on a goal card.
#[allow(clippy::too_many_arguments)]
pub fn record_receipt(
    core: &Core,
    project: &str,
    goal_card: u64,
    command: String,
    exit_code: i32,
    tree_hash: String,
    host_key: Option<String>,
    duration_ms: u64,
    output_excerpt: Option<String>,
) -> Result<VerifierReceipt, String> {
    {
        let state = core.boards().state.locked();
        let board = state
            .of(project)
            .ok_or_else(|| "Project has no board".to_owned())?;
        let _ = board.card(goal_card)?;
    }
    Ok(record(
        core,
        project,
        NewReceipt {
            kind: ProofKind::ProjectCheck,
            tier: RiskTier::Standard,
            command,
            exit_code,
            tree_hash: tree_hash.clone(),
            commit: (!tree_hash.is_empty()).then_some(tree_hash),
            agents: Vec::new(),
            card_id: Some(goal_card),
            host_key,
            duration_ms,
            output_excerpt,
        },
    ))
}

/// Query receipts for a specific board card (by card id or commits on that card), newest first.
pub fn by_card(core: &Core, project: &str, card_id: u64) -> Vec<VerifierReceipt> {
    let state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return Vec::new();
    };
    let Ok(card) = board.card(card_id) else {
        return Vec::new();
    };
    receipts_for_card(board, card)
        .into_iter()
        .rev()
        .cloned()
        .collect()
}

/// Query receipts covering a commit SHA, newest first.
pub fn by_commit(core: &Core, project: &str, sha: &str) -> Vec<VerifierReceipt> {
    let state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return Vec::new();
    };
    board
        .receipts
        .receipts
        .iter()
        .rev()
        .filter(|receipt| receipt.verify_signature() && receipt.matches_commit(sha))
        .cloned()
        .collect()
}

/// Query receipts produced for an agent in `project`, newest first.
pub fn by_agent(core: &Core, project: &str, agent_id: &str) -> Vec<VerifierReceipt> {
    let state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return Vec::new();
    };
    board
        .receipts
        .receipts
        .iter()
        .rev()
        .filter(|receipt| {
            receipt.verify_signature() && receipt.agent_id.as_deref() == Some(agent_id)
        })
        .cloned()
        .collect()
}

/// Recent verified receipts on a project's board, newest first.
pub fn recent(core: &Core, project: &str, limit: usize) -> Vec<VerifierReceipt> {
    let state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return Vec::new();
    };
    board
        .receipts
        .receipts
        .iter()
        .rev()
        .filter(|receipt| receipt.verify_signature())
        .take(limit)
        .cloned()
        .collect()
}

/// Core-computed proof badge for a board card.
pub fn badge_for_card(board: &Board, card: &Card) -> Option<ProofBadge> {
    let landed = card
        .commits
        .iter()
        .rev()
        .find(|commit| commit.landed)
        .map(|commit| commit.sha.as_str())
        .or_else(|| {
            card.asked
                .as_ref()
                .and_then(|asked| asked.commit.as_deref())
        });
    let receipts = receipts_for_card(board, card);
    summarize_badge(
        &receipts,
        card.checked.as_deref(),
        !card.ci.is_empty(),
        landed,
    )
}

/// Core-computed proof badge for an agent (and optional commit head).
pub fn badge_for_agent(
    core: &Core,
    project: &str,
    agent_id: &str,
    commit: Option<&str>,
) -> Option<ProofBadge> {
    let state = core.boards().state.locked();
    let board = state.of(project)?;
    let matching: Vec<&VerifierReceipt> = board
        .receipts
        .receipts
        .iter()
        .filter(|receipt| {
            receipt.verify_signature()
                && (receipt.agent_id.as_deref() == Some(agent_id)
                    || commit.is_some_and(|sha| receipt.matches_commit(sha)))
        })
        .collect();
    if let Some(badge) = summarize_badge(&matching, None, false, commit) {
        return Some(badge);
    }
    let card = board.open_working_card(agent_id).or_else(|| {
        board
            .cards
            .iter()
            .filter(|card| card.owner_id() == Some(agent_id))
            .max_by_key(|card| card.updated_at)
    })?;
    badge_for_card(board, card)
}

/// Core-computed proof badge for a commit SHA.
pub fn badge_for_commit(core: &Core, project: &str, sha: &str) -> Option<ProofBadge> {
    let state = core.boards().state.locked();
    let board = state.of(project)?;
    let matching: Vec<&VerifierReceipt> = board
        .receipts
        .receipts
        .iter()
        .filter(|receipt| receipt.verify_signature() && receipt.matches_commit(sha))
        .collect();
    summarize_badge(&matching, None, false, Some(sha))
}

fn receipts_for_card<'a>(board: &'a Board, card: &'a Card) -> Vec<&'a VerifierReceipt> {
    let owner = card.owner_id();
    let commit_shas: Vec<&str> = card
        .commits
        .iter()
        .map(|c| c.sha.as_str())
        .chain(
            card.asked
                .as_ref()
                .and_then(|asked| asked.commit.as_deref()),
        )
        .collect();
    let mut matched: Vec<&VerifierReceipt> = board
        .receipts
        .receipts
        .iter()
        .filter(|receipt| {
            if !receipt.verify_signature() {
                return false;
            }
            if receipt.card_id == Some(card.id) {
                return true;
            }
            if commit_shas.iter().any(|sha| receipt.matches_commit(sha)) {
                return true;
            }
            if let Some(owner) = owner {
                if receipt.agent_id.as_deref() == Some(owner) && receipt.ran_at >= card.at {
                    return true;
                }
            }
            false
        })
        .collect();
    let root = board.goal_above(card);
    for receipt in &root.goal.ledger().receipts {
        if !receipt.verify_signature() {
            continue;
        }
        let matches = receipt.card_id == Some(card.id)
            || commit_shas.iter().any(|sha| receipt.matches_commit(sha));
        if matches
            && !matched
                .iter()
                .any(|known| known.signature == receipt.signature)
        {
            matched.push(receipt);
        }
    }
    matched.sort_by_key(|receipt| receipt.ran_at);
    matched
}

fn summarize_badge(
    receipts: &[&VerifierReceipt],
    fallback_checked: Option<&str>,
    ci_failing: bool,
    landed_commit: Option<&str>,
) -> Option<ProofBadge> {
    let scoped: Vec<&VerifierReceipt> = match landed_commit {
        Some(sha) => {
            let on_sha: Vec<&VerifierReceipt> = receipts
                .iter()
                .copied()
                .filter(|receipt| receipt.matches_commit(sha))
                .collect();
            if on_sha.is_empty() {
                receipts.to_vec()
            } else {
                on_sha
            }
        }
        None => match receipts.last().copied() {
            Some(latest) if latest.commit.is_some() => {
                let sha = latest.commit.as_deref().unwrap_or_default();
                receipts
                    .iter()
                    .copied()
                    .filter(|receipt| receipt.matches_commit(sha))
                    .collect()
            }
            Some(latest) if latest.card_id.is_some() => receipts
                .iter()
                .copied()
                .filter(|receipt| receipt.card_id == latest.card_id)
                .collect(),
            Some(latest) => vec![latest],
            None => Vec::new(),
        },
    };

    if let Some(latest) = scoped.last().copied() {
        let passed = scoped.iter().filter(|r| r.passed).count() as u32;
        let failed = scoped.iter().filter(|r| !r.passed).count() as u32;
        let highest_tier = scoped.iter().map(|r| r.tier).max().unwrap_or(latest.tier);
        let has_strong_pass = scoped.iter().any(|r| r.passed && r.kind.is_strong());

        let state = if ci_failing || !latest.passed {
            ProofState::Failed
        } else if highest_tier == RiskTier::High && !has_strong_pass {
            ProofState::Unverified
        } else {
            ProofState::Verified
        };
        let label = badge_label(latest, state, highest_tier);
        return Some(ProofBadge {
            state,
            tier: highest_tier,
            kind: latest.kind,
            label,
            passed,
            failed,
            ran_at: latest.ran_at,
            commit: latest
                .commit
                .clone()
                .or_else(|| landed_commit.map(str::to_owned)),
            receipt_id: Some(latest.id),
        });
    }

    if ci_failing {
        return Some(ProofBadge {
            state: ProofState::Failed,
            tier: RiskTier::Standard,
            kind: ProofKind::Ci,
            label: "CI failed".to_owned(),
            passed: 0,
            failed: 1,
            ran_at: epoch_ms(),
            commit: landed_commit.map(str::to_owned),
            receipt_id: None,
        });
    }

    if let Some(sha) = fallback_checked {
        return Some(ProofBadge {
            state: ProofState::Verified,
            tier: RiskTier::Standard,
            kind: ProofKind::ProjectCheck,
            label: "project check".to_owned(),
            passed: 1,
            failed: 0,
            ran_at: epoch_ms(),
            commit: Some(sha.to_owned()),
            receipt_id: None,
        });
    }

    landed_commit.map(|sha| ProofBadge {
        state: ProofState::Unverified,
        tier: RiskTier::Standard,
        kind: ProofKind::ProjectCheck,
        label: "unverified".to_owned(),
        passed: 0,
        failed: 0,
        ran_at: 0,
        commit: Some(sha.to_owned()),
        receipt_id: None,
    })
}

fn badge_label(receipt: &VerifierReceipt, state: ProofState, highest_tier: RiskTier) -> String {
    if state == ProofState::Unverified && highest_tier == RiskTier::High {
        return "high-risk unverified".to_owned();
    }
    let short = match receipt.kind {
        ProofKind::LandCheck => "land check",
        ProofKind::RustCheck => "cargo check",
        ProofKind::ProjectCheck => "project check",
        ProofKind::Ci => "CI",
        ProofKind::ProcessCheck => "check",
        ProofKind::VisualCheck => "visual check",
        ProofKind::FastPath => "fast-path",
        ProofKind::DeterministicCheck => "check",
        ProofKind::RubricGrade => "rubric grade",
        ProofKind::PolicyCheck => "policy check",
        ProofKind::HumanSignoff => "sign-off",
        ProofKind::Unknown => "check",
    };
    match state {
        ProofState::Verified => short.to_owned(),
        ProofState::Failed => format!("{short} failed"),
        ProofState::Unverified => "unverified".to_owned(),
        ProofState::Unknown => short.to_owned(),
    }
}

pub struct NewSteppingStone {
    pub agent: Option<String>,
    pub hypothesis: String,
    pub outcome: String,
    pub metric_delta: Option<String>,
    pub commit: Option<String>,
}

/// Records a structured stepping-stone attempt on a goal card.
pub fn record_stepping_stone(
    core: &Core,
    project: &str,
    goal_card: u64,
    attempt: NewSteppingStone,
) -> Result<SteppingStone, String> {
    let mut state = core.boards().state.locked();
    let board = state
        .of_mut(project)
        .ok_or_else(|| "Project has no board".to_owned())?;
    let root_id = board.goal_above(board.card(goal_card)?).id;
    let card = board.card_mut(root_id)?;
    let stone = card.goal.ledger_mut().push_stepping_stone(
        attempt.agent,
        attempt.hypothesis,
        attempt.outcome,
        attempt.metric_delta,
        attempt.commit,
    );
    card.updated_at = epoch_ms();
    core.boards().save(&mut state, project);
    Ok(stone)
}

pub fn work_budget_target(core: &Core, project: &str, card_id: u64) -> Option<(u64, Option<f64>)> {
    let state = core.boards().state.locked();
    let board = state.of(project)?;
    let card = board.card(card_id).ok()?;
    let root = board.goal_above(card);
    let max_usd = root.goal.ledger().budget.as_ref().and_then(|b| b.max_usd);
    Some((root.id, max_usd))
}

pub fn set_budget(
    core: &Core,
    project: &str,
    goal_card: u64,
    budget: GoalBudget,
) -> Result<(), String> {
    let max_usd = budget.max_usd;
    let root_id = {
        let mut state = core.boards().state.locked();
        let board = state
            .of_mut(project)
            .ok_or_else(|| "Project has no board".to_owned())?;
        let root_id = board.goal_above(board.card(goal_card)?).id;
        let card = board.card_mut(root_id)?;
        card.goal.ledger_mut().budget = Some(budget);
        card.updated_at = epoch_ms();
        core.boards().save(&mut state, project);
        root_id
    };
    (core.board_above().swarm_set_work_budget)(core, project, root_id, max_usd);
    Ok(())
}

pub fn check_budget(core: &Core, project: &str, goal_card: u64) -> Result<(), String> {
    let state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return Ok(());
    };
    let Ok(card) = board.card(goal_card) else {
        return Ok(());
    };
    let root = board.goal_above(card);
    if let Some(budget) = root.goal.ledger().budget.as_ref() {
        if let Some(reason) = budget.is_exceeded(epoch_ms(), root.at) {
            return Err(reason);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn receipt_signature(
    id: u64,
    kind: ProofKind,
    tier: RiskTier,
    command: &str,
    exit_code: i32,
    tree_hash: &str,
    host_key: Option<&str>,
    ran_at: u64,
) -> String {
    let material = format!(
        "verifier|{id}|{}|{}|{command}|{exit_code}|{tree_hash}|{}|{ran_at}",
        kind.as_str(),
        tier.as_str(),
        host_key.unwrap_or("local")
    );
    let digest = Sha256::digest(material.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}
