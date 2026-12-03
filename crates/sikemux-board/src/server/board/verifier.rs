use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_calls::board::{CardCommit, CardPull, CardStatus};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::server::board_state::BoardParts;
use crate::server::Core;

const MAX_RECEIPTS: usize = 64;
const MAX_STEPPING_STONES: usize = 64;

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
    pub command: String,
    pub exit_code: i32,
    pub passed: bool,
    pub tree_hash: String,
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
        let passed = exit_code == 0;
        let signature = receipt_signature(
            id,
            &command,
            exit_code,
            &tree_hash,
            host_key.as_deref(),
            ran_at,
        );
        Self {
            id,
            command,
            exit_code,
            passed,
            tree_hash,
            host_key,
            ran_at,
            duration_ms,
            output_excerpt,
            signature,
        }
    }

    pub fn verify_signature(&self) -> bool {
        let expected = receipt_signature(
            self.id,
            &self.command,
            self.exit_code,
            &self.tree_hash,
            self.host_key.as_deref(),
            self.ran_at,
        );
        self.signature == expected && self.passed == (self.exit_code == 0)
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<GoalBudget>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<VerifierReceipt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stepping_stones: Vec<SteppingStone>,
}

impl GoalLedger {
    pub fn is_empty(&self) -> bool {
        self.budget.is_none() && self.receipts.is_empty() && self.stepping_stones.is_empty()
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
        self.next_receipt += 1;
        let receipt = VerifierReceipt::signed(
            self.next_receipt,
            command,
            exit_code,
            tree_hash,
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
    let mut state = core.boards().state.locked();
    let board = state
        .of_mut(project)
        .ok_or_else(|| "Project has no board".to_owned())?;
    let root_id = board.goal_above(board.card(goal_card)?).id;
    let card = board.card_mut(root_id)?;
    let receipt = card.goal.ledger_mut().push_receipt(
        command,
        exit_code,
        tree_hash,
        host_key,
        duration_ms,
        output_excerpt,
    );
    card.updated_at = epoch_ms();
    core.boards().save(&mut state, project);
    Ok(receipt)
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

pub fn set_budget(
    core: &Core,
    project: &str,
    goal_card: u64,
    budget: GoalBudget,
) -> Result<(), String> {
    let mut state = core.boards().state.locked();
    let board = state
        .of_mut(project)
        .ok_or_else(|| "Project has no board".to_owned())?;
    let root_id = board.goal_above(board.card(goal_card)?).id;
    let card = board.card_mut(root_id)?;
    card.goal.ledger_mut().budget = Some(budget);
    card.updated_at = epoch_ms();
    core.boards().save(&mut state, project);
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

fn receipt_signature(
    id: u64,
    command: &str,
    exit_code: i32,
    tree_hash: &str,
    host_key: Option<&str>,
    ran_at: u64,
) -> String {
    let material = format!(
        "verifier|{id}|{command}|{exit_code}|{tree_hash}|{}|{ran_at}",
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
