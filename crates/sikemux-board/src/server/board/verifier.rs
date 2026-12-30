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
use crate::server::project_move::Span;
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

fn is_false(v: &bool) -> bool {
    !*v
}

/// Computes a deterministic SHA-256 content digest (`sha256:<hex>`) over labeled byte slices so
/// non-code deliverables (Markdown, CSV, JSON, PDF, policy packets) bind cryptographically to
/// [`VerifierReceipt::subject_hash`] without requiring a Git repository or tree OID.
pub fn content_digest(parts: &[(&str, &[u8])]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sikemux-subject-digest-v1\0");
    hasher.update((parts.len() as u64).to_le_bytes());
    for (label, bytes) in parts {
        hasher.update((label.len() as u64).to_le_bytes());
        hasher.update(label.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    format!("sha256:{}", hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn looks_like_git_sha(value: &str) -> bool {
    (7..=40).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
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

/// Core-recorded, unspoofable verification receipt bound to a subject digest (Git tree OID or
/// deliverable content hash), verification provenance, and host key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifierReceipt {
    pub id: u64,
    #[serde(default)]
    pub kind: ProofKind,
    #[serde(default)]
    pub tier: RiskTier,
    /// Human-readable name for the check or verification (e.g. "Balance sheet reconciliation",
    /// "MSA required clauses", "Q4 deck rubric grade", or a workspace build/test check).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional command for command-backed checks; empty for non-command org verifications.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    /// Optional process exit code for command-backed checks; `None` for non-process verifications.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub passed: bool,
    /// Cryptographic digest of the verified subject: a Git tree OID for repo checks or a
    /// `sha256:<hex>` content digest of deliverables for non-code org work.
    #[serde(default, alias = "treeHash", skip_serializing_if = "String::is_empty")]
    pub subject_hash: String,
    /// Deliverable labels, paths, or artifact IDs bound to this verification receipt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_refs: Vec<String>,
    /// True when verification executed in a fresh context isolated from the executor's session.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fresh_context: bool,
    /// Actor or engine that performed the verification (e.g. `"deterministic"`, cross-lab grader
    /// model ID, `"human:counsel"`, `"core"`, `"ci"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier_actor: Option<String>,
    /// Optional link to the signed [`GradeReceipt`] on the goal ledger that produced this receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade_receipt_id: Option<u64>,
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
    /// Builds and signs a receipt from a [`NewReceipt`] specification.
    pub fn signed_from(
        id: u64,
        spec: &NewReceipt,
        agent_id: Option<String>,
        card_id: Option<u64>,
        ran_at: u64,
    ) -> Self {
        let passed = spec
            .exit_code
            .map_or(spec.passed, |code| spec.passed && code == 0);
        let label = spec
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let verifier_actor = spec
            .verifier_actor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut receipt = Self {
            id,
            kind: spec.kind,
            tier: spec.tier,
            label,
            command: spec.command.clone(),
            exit_code: spec.exit_code,
            passed,
            subject_hash: spec.subject_hash.clone(),
            artifact_refs: spec.artifact_refs.clone(),
            fresh_context: spec.fresh_context,
            verifier_actor,
            grade_receipt_id: spec.grade_receipt_id,
            commit: spec.commit.clone(),
            agent_id,
            card_id,
            host_key: spec.host_key.clone(),
            ran_at,
            duration_ms: spec.duration_ms,
            output_excerpt: spec
                .output_excerpt
                .as_deref()
                .map(|text| clipped(text.trim(), MAX_EXCERPT_CHARS)),
            signature: String::new(),
        };
        receipt.signature = receipt_signature(&receipt);
        receipt
    }

    /// Concise human-readable subject for logs, batons, and judge packets (never empty).
    pub fn display_subject(&self) -> &str {
        if let Some(label) = self.label.as_deref().filter(|s| !s.trim().is_empty()) {
            return label;
        }
        if !self.command.trim().is_empty() {
            return self.command.as_str();
        }
        self.kind.default_label()
    }

    /// The same check of the same card, whichever number the receipt has.
    fn same_run(&self, other: &Self) -> bool {
        self.ran_at == other.ran_at
            && self.card_id == other.card_id
            && self.agent_id == other.agent_id
            && self.display_subject() == other.display_subject()
    }

    pub fn verify_signature(&self) -> bool {
        let exit_consistent = self.exit_code.is_none_or(|code| self.passed == (code == 0));
        exit_consistent && self.signature == receipt_signature(self)
    }

    pub fn matches_commit(&self, sha: &str) -> bool {
        if sha.is_empty() {
            return false;
        }
        self.commit.as_deref().is_some_and(|c| commit_eq(c, sha))
            || (!self.subject_hash.starts_with("sha256:") && commit_eq(&self.subject_hash, sha))
    }
}

fn commit_eq(a: &str, b: &str) -> bool {
    a == b || (a.len() >= 7 && b.len() >= 7 && (a.starts_with(b) || b.starts_with(a)))
}

#[derive(Clone, Debug, Default)]
pub struct NewReceipt {
    pub kind: ProofKind,
    pub tier: RiskTier,
    pub label: Option<String>,
    pub command: String,
    pub exit_code: Option<i32>,
    pub passed: bool,
    pub subject_hash: String,
    pub artifact_refs: Vec<String>,
    pub fresh_context: bool,
    pub verifier_actor: Option<String>,
    pub grade_receipt_id: Option<u64>,
    pub commit: Option<String>,
    pub agents: Vec<String>,
    pub card_id: Option<u64>,
    pub host_key: Option<String>,
    pub duration_ms: u64,
    pub output_excerpt: Option<String>,
}

impl NewReceipt {
    /// Builder for command/process-backed software checks.
    pub fn command(
        kind: ProofKind,
        tier: RiskTier,
        command: String,
        exit_code: i32,
        subject_hash: String,
    ) -> Self {
        Self {
            kind,
            tier,
            label: None,
            command,
            exit_code: Some(exit_code),
            passed: exit_code == 0,
            subject_hash,
            artifact_refs: Vec::new(),
            fresh_context: kind.is_fresh_context_default(),
            verifier_actor: Some("core".to_owned()),
            grade_receipt_id: None,
            commit: None,
            agents: Vec::new(),
            card_id: None,
            host_key: None,
            duration_ms: 0,
            output_excerpt: None,
        }
    }

    /// Builder for org-native non-command verification receipts (deterministic artifact checks,
    /// policy checks, cross-lab rubric grades, or human sign-offs).
    pub fn org(
        kind: ProofKind,
        tier: RiskTier,
        label: impl Into<String>,
        passed: bool,
        subject_hash: String,
    ) -> Self {
        Self {
            kind,
            tier,
            label: Some(label.into()),
            command: String::new(),
            exit_code: None,
            passed,
            subject_hash,
            artifact_refs: Vec::new(),
            fresh_context: kind.is_fresh_context_default(),
            verifier_actor: None,
            grade_receipt_id: None,
            commit: None,
            agents: Vec::new(),
            card_id: None,
            host_key: None,
            duration_ms: 0,
            output_excerpt: None,
        }
    }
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
        receipt.signature = receipt_signature(&receipt);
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

    /// The checks that move with a merge, or with the cards numbered in `span` as it is undone.
    /// Copies stay behind a merge, which is how an undo knows those that name no card.
    pub(super) fn leaving(&mut self, span: Option<Span>) -> Vec<VerifierReceipt> {
        let Some(span) = span else {
            return self.receipts.clone();
        };
        let (gone, kept) = std::mem::take(&mut self.receipts)
            .into_iter()
            .partition(|receipt| receipt.card_id.is_some_and(|card| span.took(card)));
        self.receipts = kept;
        gone
    }

    /// Drops the checks naming no card that `other` has too.
    pub(super) fn forget_copies(&mut self, other: &Self) {
        (self.receipts).retain(|receipt| {
            receipt.card_id.is_some() || !other.receipts.iter().any(|own| own.same_run(receipt))
        });
    }

    pub(super) fn take(&mut self, receipts: Vec<VerifierReceipt>, card: impl Fn(u64) -> u64) {
        for mut receipt in receipts {
            receipt.card_id = receipt.card_id.map(&card);
            if self.receipts.iter().any(|own| own.same_run(&receipt)) {
                continue;
            }
            self.next_receipt += 1;
            receipt.id = self.next_receipt;
            receipt.signature = receipt_signature(&receipt);
            self.receipts.push(receipt);
        }
        sikemux_base::sort::by_key(&mut self.receipts, |receipt| receipt.ran_at);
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
        sikemux_base::sort::by_key(&mut self.receipts, |receipt| receipt.ran_at);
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

    pub fn push_verifier_receipt(&mut self, mut receipt: VerifierReceipt) -> VerifierReceipt {
        self.next_receipt += 1;
        receipt.id = self.next_receipt;
        receipt.signature = receipt_signature(&receipt);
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
    sikemux_base::sort::by_key(&mut commits, |c| c.at);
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

/// Appends a signed verifier receipt to both the project-wide ledger and every matched goal card
/// ledger on `board` without releasing the board lock.
pub(super) fn push_to_board(board: &mut Board, new: NewReceipt, now: u64) -> VerifierReceipt {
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
    let draft = VerifierReceipt::signed_from(0, &new, primary_agent, primary_card, now);
    let stored = board.receipts.push(draft.clone());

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
            card.goal.ledger_mut().push_verifier_receipt(draft.clone());
            card.updated_at = now;
        }
    }
    stored
}

/// Core-only entry point for recording a typed verifier receipt into both the project-wide
/// ledger and any matching goal card ledgers.
pub fn record(core: &Core, project: &str, new: NewReceipt) -> VerifierReceipt {
    let now = epoch_ms();
    let mut state = core.boards().state.locked();
    let board = state.made(project);
    let stored = push_to_board(board, new, now);
    core.boards().save(&mut state, project);
    drop(state);
    core.changed(What::View);
    stored
}

/// Core-only entry point for recording a command-backed verifier receipt on a card.
#[allow(clippy::too_many_arguments)]
pub fn record_receipt(
    core: &Core,
    project: &str,
    goal_card: u64,
    command: String,
    exit_code: i32,
    subject_hash: String,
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
    let mut new = NewReceipt::command(
        ProofKind::ProjectCheck,
        RiskTier::Standard,
        command,
        exit_code,
        subject_hash.clone(),
    );
    new.commit = looks_like_git_sha(&subject_hash).then_some(subject_hash);
    new.card_id = Some(goal_card);
    new.host_key = host_key;
    new.duration_ms = duration_ms;
    new.output_excerpt = output_excerpt;
    Ok(record(core, project, new))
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
    sikemux_base::sort::by_key(&mut matched, |receipt| receipt.ran_at);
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
    let custom_label = matches!(
        receipt.kind,
        ProofKind::DeterministicCheck
            | ProofKind::PolicyCheck
            | ProofKind::RubricGrade
            | ProofKind::HumanSignoff
            | ProofKind::ProjectCheck
            | ProofKind::BuildCheck
    )
    .then(|| {
        receipt
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\n') && s.chars().count() <= 32)
    })
    .flatten();
    let short = custom_label.unwrap_or_else(|| receipt.kind.default_label());
    match state {
        ProofState::Verified | ProofState::Unknown => short.to_owned(),
        ProofState::Failed => {
            if short.to_ascii_lowercase().ends_with("failed") {
                short.to_owned()
            } else {
                format!("{short} failed")
            }
        }
        ProofState::Unverified => "unverified".to_owned(),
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

fn receipt_signature(receipt: &VerifierReceipt) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sikemux-verifier-receipt-v2\0");
    hasher.update(receipt.id.to_le_bytes());
    hasher.update(receipt.kind.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(receipt.tier.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(receipt.label.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\0");
    hasher.update(receipt.command.as_bytes());
    hasher.update(b"\0");
    match receipt.exit_code {
        Some(code) => {
            hasher.update([1u8]);
            hasher.update(code.to_le_bytes());
        }
        None => hasher.update([0u8]),
    }
    hasher.update([u8::from(receipt.passed)]);
    hasher.update(receipt.subject_hash.as_bytes());
    hasher.update(b"\0");
    hasher.update((receipt.artifact_refs.len() as u64).to_le_bytes());
    for artifact in &receipt.artifact_refs {
        hasher.update((artifact.len() as u64).to_le_bytes());
        hasher.update(artifact.as_bytes());
    }
    hasher.update([u8::from(receipt.fresh_context)]);
    hasher.update(receipt.verifier_actor.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\0");
    match receipt.grade_receipt_id {
        Some(grade_id) => {
            hasher.update([1u8]);
            hasher.update(grade_id.to_le_bytes());
        }
        None => hasher.update([0u8]),
    }
    hasher.update(receipt.host_key.as_deref().unwrap_or("local").as_bytes());
    hasher.update(b"\0");
    hasher.update(receipt.ran_at.to_le_bytes());
    hex_lower(&hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::work::{WorkLifecycle, WorkTrustTier};

    fn test_card(id: u64, title: &str) -> Card {
        Card {
            id,
            title: title.to_owned(),
            details: String::new(),
            acceptance: String::new(),
            status: CardStatus::Open,
            owner: None,
            parent: None,
            depends_on: Vec::new(),
            created_by: None,
            team: None,
            result: None,
            ticket: None,
            trigger: None,
            fired_on: None,
            about: None,
            ci: Vec::new(),
            thought_dump: None,
            arrivals: Vec::new(),
            recordings: Vec::new(),
            goal: super::super::goal::Goal::default(),
            at: 100,
            updated_at: 100,
            acted_at: 100,
            dropped: None,
            opened_at: None,
            checked: None,
            commits: Vec::new(),
            pulls: Vec::new(),
            asked: None,
            group: None,
            stage: None,
            trust_tier: WorkTrustTier::Internal,
            external_blocker: None,
            external_blockers: Vec::new(),
            wait_barriers: Vec::new(),
            baton_history: Vec::new(),
            active_asks: Vec::new(),
            status_before_ask: None,
            lifecycle: WorkLifecycle::Finite,
            standing: None,
            subject_keys: Vec::new(),
            quiet_noop: false,
        }
    }

    #[test]
    fn org_native_fresh_context_receipts_round_trip_and_reject_tampering() {
        let msa_digest = content_digest(&[(
            "vendor-msa.md",
            b"# MSA\nLimitation of Liability: 12 months.\nConfidentiality: mutual.\n",
        )]);
        assert!(msa_digest.starts_with("sha256:"));
        assert_ne!(
            msa_digest,
            content_digest(&[("vendor-msa.md", b"# MSA\nModified draft.\n")])
        );

        let mut spec = NewReceipt::org(
            ProofKind::RubricGrade,
            RiskTier::High,
            "MSA legal rubric",
            true,
            msa_digest.clone(),
        );
        spec.artifact_refs = vec!["vendor-msa.md".to_owned()];
        spec.verifier_actor = Some("claude-opus-4-6".to_owned());
        spec.grade_receipt_id = Some(7);
        spec.host_key = Some("host-org-1".to_owned());
        spec.output_excerpt = Some("pass (4/4 criteria, 96% confidence)".to_owned());

        let receipt = VerifierReceipt::signed_from(
            1,
            &spec,
            Some("agent-legal".to_owned()),
            Some(42),
            1_700_000_001_000,
        );
        assert!(receipt.verify_signature());
        assert!(receipt.fresh_context);
        assert!(receipt.exit_code.is_none());
        assert!(receipt.command.is_empty());
        assert!(receipt.commit.is_none());
        assert_eq!(receipt.display_subject(), "MSA legal rubric");
        assert!(!receipt.matches_commit("sha256:0000"));

        // Non-code receipt JSON omits command, exitCode, and commit.
        let json = serde_json::to_value(&receipt).unwrap();
        assert!(json.get("command").is_none());
        assert!(json.get("exitCode").is_none());
        assert!(json.get("commit").is_none());
        assert_eq!(json["freshContext"], true);
        assert_eq!(json["verifierActor"], "claude-opus-4-6");
        assert_eq!(json["gradeReceiptId"], 7);
        assert_eq!(json["subjectHash"], msa_digest);
        assert_eq!(json["artifactRefs"], serde_json::json!(["vendor-msa.md"]));

        // Round-trip preserves signature validity.
        let decoded: VerifierReceipt = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, receipt);
        assert!(decoded.verify_signature());

        // Tampering with any org provenance or outcome field breaks signature verification.
        let mut flipped_pass = decoded.clone();
        flipped_pass.passed = false;
        assert!(!flipped_pass.verify_signature());

        let mut flipped_fresh = decoded.clone();
        flipped_fresh.fresh_context = false;
        assert!(!flipped_fresh.verify_signature());

        let mut swapped_actor = decoded.clone();
        swapped_actor.verifier_actor = Some("self-executor".to_owned());
        assert!(!swapped_actor.verify_signature());

        let mut swapped_digest = decoded.clone();
        swapped_digest.subject_hash = "sha256:deadbeef".to_owned();
        assert!(!swapped_digest.verify_signature());

        let mut swapped_artifacts = decoded.clone();
        swapped_artifacts
            .artifact_refs
            .push("unverified.pdf".to_owned());
        assert!(!swapped_artifacts.verify_signature());
    }

    #[test]
    fn software_command_receipts_round_trip_and_use_domain_agnostic_build_label() {
        let mut pass_spec = NewReceipt::command(
            ProofKind::BuildCheck,
            RiskTier::Standard,
            "pnpm check".to_owned(),
            0,
            "abc1234567890".to_owned(),
        );
        pass_spec.commit = Some("abc1234567890".to_owned());
        pass_spec.host_key = Some("host-dev".to_owned());

        let pass = VerifierReceipt::signed_from(
            1,
            &pass_spec,
            Some("agent-eng".to_owned()),
            Some(9),
            1_700_000_002_000,
        );
        assert!(pass.verify_signature());
        assert!(pass.fresh_context);
        assert_eq!(pass.exit_code, Some(0));
        assert!(pass.passed);
        assert!(pass.matches_commit("abc1234"));
        assert!(pass.matches_commit("abc1234567890"));
        assert_eq!(pass.display_subject(), "pnpm check");
        assert_eq!(
            badge_label(&pass, ProofState::Verified, RiskTier::Standard),
            "build check"
        );

        let wire = serde_json::to_string(&pass).unwrap();
        let decoded: VerifierReceipt = serde_json::from_str(&wire).unwrap();
        assert_eq!(decoded, pass);
        assert!(decoded.verify_signature());

        // Claiming passed=true with non-zero exit_code fails verification.
        let mut forged = decoded;
        forged.exit_code = Some(1);
        assert!(!forged.verify_signature());

        // Failing build check never hardcodes "cargo check".
        let fail_spec = NewReceipt::command(
            ProofKind::BuildCheck,
            RiskTier::Standard,
            "go test ./...".to_owned(),
            1,
            "def4567890".to_owned(),
        );
        let fail = VerifierReceipt::signed_from(2, &fail_spec, None, Some(9), 1_700_000_003_000);
        assert!(fail.verify_signature());
        assert!(!fail.passed);
        assert_eq!(
            badge_label(&fail, ProofState::Failed, RiskTier::Standard),
            "build check failed"
        );
    }

    #[test]
    fn non_code_board_card_badge_tracks_org_checks_escalation_and_human_signoff() {
        let mut board = Board::default();
        board
            .cards
            .push(test_card(10, "Q4 Operating Budget Reconciliation"));

        let csv_hash = content_digest(&[("q4-budget.csv", b"dept,total\nOps,55000\n")]);
        let mut fin_check = NewReceipt::org(
            ProofKind::DeterministicCheck,
            RiskTier::Standard,
            "Q4 ledger balance",
            true,
            csv_hash.clone(),
        );
        fin_check.card_id = Some(10);
        fin_check.artifact_refs = vec!["q4-budget.csv".to_owned()];
        fin_check.verifier_actor = Some("deterministic".to_owned());
        push_to_board(&mut board, fin_check, 1_000);

        let badge = badge_for_card(&board, board.card(10).unwrap()).expect("finance badge");
        assert_eq!(badge.state, ProofState::Verified);
        assert_eq!(badge.kind, ProofKind::DeterministicCheck);
        assert_eq!(badge.label, "Q4 ledger balance");
        assert_eq!(badge.passed, 1);
        assert_eq!(badge.failed, 0);
        assert!(badge.commit.is_none());

        // High-risk escalation from cross-lab judge marks card failed until human sign-off.
        let mut escalated = NewReceipt::org(
            ProofKind::RubricGrade,
            RiskTier::High,
            "rubric grade",
            false,
            csv_hash.clone(),
        );
        escalated.card_id = Some(10);
        escalated.verifier_actor = Some("claude-opus-4-6".to_owned());
        push_to_board(&mut board, escalated, 2_000);

        let badge_escalated =
            badge_for_card(&board, board.card(10).unwrap()).expect("escalated badge");
        assert_eq!(badge_escalated.state, ProofState::Failed);
        assert_eq!(badge_escalated.tier, RiskTier::High);
        assert_eq!(badge_escalated.label, "rubric grade failed");
        assert_eq!(badge_escalated.passed, 1);
        assert_eq!(badge_escalated.failed, 1);

        // Human sign-off supersedes escalation cleanly on the non-git card.
        let mut signoff = NewReceipt::org(
            ProofKind::HumanSignoff,
            RiskTier::High,
            "CFO sign-off",
            true,
            csv_hash,
        );
        signoff.card_id = Some(10);
        signoff.verifier_actor = Some("human:cfo".to_owned());
        push_to_board(&mut board, signoff, 3_000);

        let badge_signed = badge_for_card(&board, board.card(10).unwrap()).expect("sign-off badge");
        assert_eq!(badge_signed.state, ProofState::Verified);
        assert_eq!(badge_signed.kind, ProofKind::HumanSignoff);
        assert_eq!(badge_signed.tier, RiskTier::High);
        assert_eq!(badge_signed.label, "CFO sign-off");
        assert_eq!(badge_signed.passed, 2);
        assert_eq!(badge_signed.failed, 1);
        assert!(badge_signed.commit.is_none());
    }
}
