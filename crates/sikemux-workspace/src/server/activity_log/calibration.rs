//! Daily empirical harness calibration KPIs stored in `harness_calibration_daily`.
//! Tracks only aggregate per-day, per-harness counters (never prompts, project paths, or PII).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use rusqlite::{params, Connection};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::{in_background, ActivityLog, DAY_MS};

pub const CACHE_CLIFF_MIN_CONTEXT: u64 = 10_000;
pub const COLD_REWRITE_MIN_CONTEXT: u64 = 100_000;
const MAX_TRACKED_TOOL_AGENTS: usize = 256;
const MAX_TRACKED_FAILED_TOOLS: usize = 16;

pub(super) const COORDINATION_COLUMNS: &[(&str, &str)] = &[
    ("chief_wakes", "INTEGER NOT NULL DEFAULT 0"),
    ("workers_done", "INTEGER NOT NULL DEFAULT 0"),
];

pub(super) const TABLE: &str = "
CREATE TABLE IF NOT EXISTS harness_calibration_daily (
    day INTEGER NOT NULL,
    harness TEXT NOT NULL,
    asks_opened INTEGER NOT NULL DEFAULT 0,
    asks_withdrawn INTEGER NOT NULL DEFAULT 0,
    asks_taste_answered INTEGER NOT NULL DEFAULT 0,
    asks_taste_picked_first INTEGER NOT NULL DEFAULT 0,
    completed_works INTEGER NOT NULL DEFAULT 0,
    work_reopened INTEGER NOT NULL DEFAULT 0,
    grader_revisions INTEGER NOT NULL DEFAULT 0,
    tool_calls INTEGER NOT NULL DEFAULT 0,
    tool_failures INTEGER NOT NULL DEFAULT 0,
    tool_retries_after_error INTEGER NOT NULL DEFAULT 0,
    fresh_input_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cache_eligible_turns INTEGER NOT NULL DEFAULT 0,
    cache_cliff_turns INTEGER NOT NULL DEFAULT 0,
    cold_rewrites INTEGER NOT NULL DEFAULT 0,
    guard_blocks INTEGER NOT NULL DEFAULT 0,
    guard_false_blocks INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (day, harness)
);
";

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct CalibrationDelta {
    pub asks_opened: i64,
    pub asks_withdrawn: i64,
    pub asks_taste_answered: i64,
    pub asks_taste_picked_first: i64,
    pub completed_works: i64,
    pub work_reopened: i64,
    pub grader_revisions: i64,
    pub tool_calls: i64,
    pub tool_failures: i64,
    pub tool_retries_after_error: i64,
    pub fresh_input_tokens: i64,
    pub cache_read_tokens: i64,
    pub output_tokens: i64,
    pub cache_eligible_turns: i64,
    pub cache_cliff_turns: i64,
    pub cold_rewrites: i64,
    pub guard_blocks: i64,
    pub guard_false_blocks: i64,
    pub chief_wakes: i64,
    pub workers_done: i64,
}

impl CalibrationDelta {
    pub fn is_empty(&self) -> bool {
        self.asks_opened == 0
            && self.asks_withdrawn == 0
            && self.asks_taste_answered == 0
            && self.asks_taste_picked_first == 0
            && self.completed_works == 0
            && self.work_reopened == 0
            && self.grader_revisions == 0
            && self.tool_calls == 0
            && self.tool_failures == 0
            && self.tool_retries_after_error == 0
            && self.fresh_input_tokens == 0
            && self.cache_read_tokens == 0
            && self.output_tokens == 0
            && self.cache_eligible_turns == 0
            && self.cache_cliff_turns == 0
            && self.cold_rewrites == 0
            && self.guard_blocks == 0
            && self.guard_false_blocks == 0
            && self.chief_wakes == 0
            && self.workers_done == 0
    }

    pub fn add_turn_tokens(
        &mut self,
        turn_number: u64,
        input: u64,
        cache_read: u64,
        cache_write: u64,
        output: u64,
    ) {
        let fresh = input.saturating_add(cache_write);
        let context = fresh.saturating_add(cache_read);
        self.fresh_input_tokens += fresh as i64;
        self.cache_read_tokens += cache_read as i64;
        self.output_tokens += output as i64;
        if turn_number >= 2 && context > CACHE_CLIFF_MIN_CONTEXT {
            self.cache_eligible_turns += 1;
            if cache_read.saturating_mul(2) < context {
                self.cache_cliff_turns += 1;
                if context > COLD_REWRITE_MIN_CONTEXT {
                    self.cold_rewrites += 1;
                }
            }
        }
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct ReportedCalibration {
    pub asks_opened: i64,
    pub asks_withdrawn: i64,
    pub asks_taste_answered: i64,
    pub asks_taste_picked_first: i64,
    pub completed_works: i64,
    pub work_reopened: i64,
    pub grader_revisions: i64,
    pub tool_calls: i64,
    pub tool_failures: i64,
    pub tool_retries_after_error: i64,
    pub fresh_input_tokens: i64,
    pub cache_read_tokens: i64,
    pub output_tokens: i64,
    pub cache_eligible_turns: i64,
    pub cache_cliff_turns: i64,
    pub cold_rewrites: i64,
    pub guard_blocks: i64,
    pub guard_false_blocks: i64,
    pub chief_wakes: i64,
    pub workers_done: i64,
}

#[derive(Default, Clone, Debug, PartialEq)]
pub struct CalibrationKpis {
    /// 1. Ask interruption rate (`asks_opened / completed_works`).
    pub ask_interruption_rate: Option<f64>,
    /// 2a. Taste rubber-stamp rate (`asks_taste_picked_first / asks_taste_answered`).
    pub ask_rubber_stamp_rate: Option<f64>,
    /// 2b. Withdrawn Ask rate (`asks_withdrawn / asks_opened`).
    pub ask_withdrawn_rate: Option<f64>,
    /// 3a. Tool failure rate (`tool_failures / tool_calls`).
    pub tool_failure_rate: Option<f64>,
    /// 3b. Same-tool retry-after-error rate (`tool_retries_after_error / tool_failures`).
    pub tool_retry_after_error_rate: Option<f64>,
    /// 4. Rework rate (`(work_reopened + grader_revisions) / completed_works`).
    pub rework_rate: Option<f64>,
    /// 5. Effective token-to-completion ratio (`(fresh_in + 0.1*cache_read + 5*out) / completed_works`).
    pub effective_tokens_per_work: Option<f64>,
    /// 6. Cache-cliff `<50%` rate (`cache_cliff_turns / cache_eligible_turns`).
    pub cache_cliff_rate: Option<f64>,
    /// 7. Guard false-block rate (`guard_false_blocks / guard_blocks`).
    pub guard_false_block_rate: Option<f64>,
    /// 8. Chief wakes per completed worker (`chief_wakes / workers_done`).
    pub chief_wakes_per_worker_done: Option<f64>,
    /// 9. Aggregate prompt cache hit ratio (`cache_read_tokens / (fresh_input_tokens + cache_read_tokens)`).
    pub cache_hit_ratio: Option<f64>,
}

impl ReportedCalibration {
    pub fn merge(&mut self, other: &Self) {
        self.asks_opened += other.asks_opened;
        self.asks_withdrawn += other.asks_withdrawn;
        self.asks_taste_answered += other.asks_taste_answered;
        self.asks_taste_picked_first += other.asks_taste_picked_first;
        self.completed_works += other.completed_works;
        self.work_reopened += other.work_reopened;
        self.grader_revisions += other.grader_revisions;
        self.tool_calls += other.tool_calls;
        self.tool_failures += other.tool_failures;
        self.tool_retries_after_error += other.tool_retries_after_error;
        self.fresh_input_tokens += other.fresh_input_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_eligible_turns += other.cache_eligible_turns;
        self.cache_cliff_turns += other.cache_cliff_turns;
        self.cold_rewrites += other.cold_rewrites;
        self.guard_blocks += other.guard_blocks;
        self.guard_false_blocks += other.guard_false_blocks;
        self.chief_wakes += other.chief_wakes;
        self.workers_done += other.workers_done;
    }

    pub fn effective_tokens(&self) -> f64 {
        self.fresh_input_tokens as f64
            + 0.1 * self.cache_read_tokens as f64
            + 5.0 * self.output_tokens as f64
    }

    pub fn kpis(&self) -> CalibrationKpis {
        let ratio = |num: f64, den: i64| (den > 0).then(|| num / den as f64);
        CalibrationKpis {
            ask_interruption_rate: ratio(self.asks_opened as f64, self.completed_works),
            ask_rubber_stamp_rate: ratio(
                self.asks_taste_picked_first as f64,
                self.asks_taste_answered,
            ),
            ask_withdrawn_rate: ratio(self.asks_withdrawn as f64, self.asks_opened),
            tool_failure_rate: ratio(self.tool_failures as f64, self.tool_calls),
            tool_retry_after_error_rate: ratio(
                self.tool_retries_after_error as f64,
                self.tool_failures,
            ),
            rework_rate: ratio(
                (self.work_reopened + self.grader_revisions) as f64,
                self.completed_works,
            ),
            effective_tokens_per_work: ratio(self.effective_tokens(), self.completed_works),
            cache_cliff_rate: ratio(self.cache_cliff_turns as f64, self.cache_eligible_turns),
            guard_false_block_rate: ratio(self.guard_false_blocks as f64, self.guard_blocks),
            chief_wakes_per_worker_done: ratio(self.chief_wakes as f64, self.workers_done),
            cache_hit_ratio: ratio(
                self.cache_read_tokens as f64,
                self.fresh_input_tokens
                    .saturating_add(self.cache_read_tokens),
            ),
        }
    }
}

#[derive(Default)]
pub(super) struct ToolCallTracker {
    agents: HashMap<String, AgentToolWindow>,
}

#[derive(Default)]
struct AgentToolWindow {
    seq: u64,
    last_failed: HashMap<String, u64>,
}

impl ToolCallTracker {
    /// Records one tool call for `agent_id` and returns whether it retried a failed call to the
    /// same tool within the last 2 calls.
    pub(super) fn observe(&mut self, agent_id: &str, tool: &str, succeeded: bool) -> bool {
        if !self.agents.contains_key(agent_id) && self.agents.len() >= MAX_TRACKED_TOOL_AGENTS {
            self.agents.clear();
        }
        let window = self.agents.entry(agent_id.to_owned()).or_default();
        window.seq = window.seq.saturating_add(1);
        let seq = window.seq;
        let retried = window
            .last_failed
            .get(tool)
            .is_some_and(|failed_seq| seq.saturating_sub(*failed_seq) <= 2);
        if retried {
            window.last_failed.remove(tool);
        }
        if !succeeded {
            if !window.last_failed.contains_key(tool)
                && window.last_failed.len() >= MAX_TRACKED_FAILED_TOOLS
            {
                window
                    .last_failed
                    .retain(|_, failed_seq| seq.saturating_sub(*failed_seq) <= 2);
            }
            window.last_failed.insert(tool.to_owned(), seq);
        }
        retried
    }
}

pub(super) fn upsert(
    db: &Connection,
    day: i64,
    harness: &str,
    delta: &CalibrationDelta,
) -> rusqlite::Result<()> {
    if delta.is_empty() {
        return Ok(());
    }
    let harness = normalize_harness(harness);
    db.prepare_cached(
        "INSERT INTO harness_calibration_daily (
             day, harness,
             asks_opened, asks_withdrawn, asks_taste_answered, asks_taste_picked_first,
             completed_works, work_reopened, grader_revisions,
             tool_calls, tool_failures, tool_retries_after_error,
             fresh_input_tokens, cache_read_tokens, output_tokens,
             cache_eligible_turns, cache_cliff_turns, cold_rewrites,
             guard_blocks, guard_false_blocks,
             chief_wakes, workers_done
         ) VALUES (
             ?1, ?2,
             ?3, ?4, ?5, ?6,
             ?7, ?8, ?9,
             ?10, ?11, ?12,
             ?13, ?14, ?15,
             ?16, ?17, ?18,
             ?19, ?20,
             ?21, ?22
         )
         ON CONFLICT(day, harness) DO UPDATE SET
             asks_opened = asks_opened + excluded.asks_opened,
             asks_withdrawn = asks_withdrawn + excluded.asks_withdrawn,
             asks_taste_answered = asks_taste_answered + excluded.asks_taste_answered,
             asks_taste_picked_first = asks_taste_picked_first + excluded.asks_taste_picked_first,
             completed_works = completed_works + excluded.completed_works,
             work_reopened = work_reopened + excluded.work_reopened,
             grader_revisions = grader_revisions + excluded.grader_revisions,
             tool_calls = tool_calls + excluded.tool_calls,
             tool_failures = tool_failures + excluded.tool_failures,
             tool_retries_after_error = tool_retries_after_error + excluded.tool_retries_after_error,
             fresh_input_tokens = fresh_input_tokens + excluded.fresh_input_tokens,
             cache_read_tokens = cache_read_tokens + excluded.cache_read_tokens,
             output_tokens = output_tokens + excluded.output_tokens,
             cache_eligible_turns = cache_eligible_turns + excluded.cache_eligible_turns,
             cache_cliff_turns = cache_cliff_turns + excluded.cache_cliff_turns,
             cold_rewrites = cold_rewrites + excluded.cold_rewrites,
             guard_blocks = guard_blocks + excluded.guard_blocks,
             guard_false_blocks = guard_false_blocks + excluded.guard_false_blocks,
             chief_wakes = chief_wakes + excluded.chief_wakes,
             workers_done = workers_done + excluded.workers_done",
    )?
    .execute(params![
        day,
        harness,
        delta.asks_opened,
        delta.asks_withdrawn,
        delta.asks_taste_answered,
        delta.asks_taste_picked_first,
        delta.completed_works,
        delta.work_reopened,
        delta.grader_revisions,
        delta.tool_calls,
        delta.tool_failures,
        delta.tool_retries_after_error,
        delta.fresh_input_tokens,
        delta.cache_read_tokens,
        delta.output_tokens,
        delta.cache_eligible_turns,
        delta.cache_cliff_turns,
        delta.cold_rewrites,
        delta.guard_blocks,
        delta.guard_false_blocks,
        delta.chief_wakes,
        delta.workers_done,
    ])?;
    Ok(())
}

pub(super) fn reported(
    db: &Connection,
    first: i64,
    end: i64,
) -> rusqlite::Result<BTreeMap<i64, BTreeMap<String, ReportedCalibration>>> {
    let mut statement = db.prepare(
        "SELECT day, harness,
                asks_opened, asks_withdrawn, asks_taste_answered, asks_taste_picked_first,
                completed_works, work_reopened, grader_revisions,
                tool_calls, tool_failures, tool_retries_after_error,
                fresh_input_tokens, cache_read_tokens, output_tokens,
                cache_eligible_turns, cache_cliff_turns, cold_rewrites,
                guard_blocks, guard_false_blocks,
                chief_wakes, workers_done
         FROM harness_calibration_daily
         WHERE day >= ?1 AND day < ?2",
    )?;
    let mut rows = statement.query(params![first, end])?;
    let mut by_day: BTreeMap<i64, BTreeMap<String, ReportedCalibration>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let day: i64 = row.get(0)?;
        let harness: String = row.get(1)?;
        by_day.entry(day).or_default().insert(
            harness,
            ReportedCalibration {
                asks_opened: row.get(2)?,
                asks_withdrawn: row.get(3)?,
                asks_taste_answered: row.get(4)?,
                asks_taste_picked_first: row.get(5)?,
                completed_works: row.get(6)?,
                work_reopened: row.get(7)?,
                grader_revisions: row.get(8)?,
                tool_calls: row.get(9)?,
                tool_failures: row.get(10)?,
                tool_retries_after_error: row.get(11)?,
                fresh_input_tokens: row.get(12)?,
                cache_read_tokens: row.get(13)?,
                output_tokens: row.get(14)?,
                cache_eligible_turns: row.get(15)?,
                cache_cliff_turns: row.get(16)?,
                cold_rewrites: row.get(17)?,
                guard_blocks: row.get(18)?,
                guard_false_blocks: row.get(19)?,
                chief_wakes: row.get(20)?,
                workers_done: row.get(21)?,
            },
        );
    }
    Ok(by_day)
}

fn normalize_harness(harness: &str) -> &str {
    let trimmed = harness.trim();
    if trimmed.is_empty() {
        "all"
    } else {
        trimmed
    }
}

fn today_utc() -> i64 {
    (epoch_ms() as i64).div_euclid(DAY_MS)
}

impl ActivityLog {
    pub fn record_calibration(self: &Arc<Self>, harness: &str, delta: CalibrationDelta) {
        if delta.is_empty() {
            return;
        }
        let day = today_utc();
        let harness = normalize_harness(harness).to_owned();
        let log = self.clone();
        in_background(move || {
            log.with_database_write(|db| upsert(db, day, &harness, &delta));
        });
    }

    pub fn record_ask_opened(self: &Arc<Self>, harness: &str) {
        self.record_calibration(
            harness,
            CalibrationDelta {
                asks_opened: 1,
                ..CalibrationDelta::default()
            },
        );
    }

    pub fn record_ask_withdrawn(self: &Arc<Self>, harness: &str) {
        self.record_calibration(
            harness,
            CalibrationDelta {
                asks_withdrawn: 1,
                ..CalibrationDelta::default()
            },
        );
    }

    pub fn record_ask_taste(self: &Arc<Self>, harness: &str, picked_first: bool) {
        self.record_calibration(
            harness,
            CalibrationDelta {
                asks_taste_answered: 1,
                asks_taste_picked_first: i64::from(picked_first),
                ..CalibrationDelta::default()
            },
        );
    }

    pub fn record_work_completed(self: &Arc<Self>, harness: &str) {
        self.record_calibration(
            harness,
            CalibrationDelta {
                completed_works: 1,
                ..CalibrationDelta::default()
            },
        );
    }

    pub fn record_work_reopened(self: &Arc<Self>, harness: &str) {
        self.record_calibration(
            harness,
            CalibrationDelta {
                work_reopened: 1,
                ..CalibrationDelta::default()
            },
        );
    }

    pub fn record_grader_revision(self: &Arc<Self>, harness: &str) {
        self.record_calibration(
            harness,
            CalibrationDelta {
                grader_revisions: 1,
                ..CalibrationDelta::default()
            },
        );
    }

    pub fn record_guard_block(self: &Arc<Self>, harness: &str) {
        self.record_calibration(
            harness,
            CalibrationDelta {
                guard_blocks: 1,
                ..CalibrationDelta::default()
            },
        );
    }

    pub fn record_guard_false_block(self: &Arc<Self>, harness: &str) {
        self.record_calibration(
            harness,
            CalibrationDelta {
                guard_false_blocks: 1,
                ..CalibrationDelta::default()
            },
        );
    }

    pub fn record_chief_wake(self: &Arc<Self>, harness: &str) {
        self.record_calibration(
            harness,
            CalibrationDelta {
                chief_wakes: 1,
                ..CalibrationDelta::default()
            },
        );
    }

    pub fn record_worker_done(self: &Arc<Self>, harness: &str) {
        self.record_calibration(
            harness,
            CalibrationDelta {
                workers_done: 1,
                ..CalibrationDelta::default()
            },
        );
    }

    pub fn record_tool_call(
        self: &Arc<Self>,
        harness: &str,
        agent_id: Option<&str>,
        tool: &str,
        succeeded: bool,
    ) {
        let retried = agent_id
            .filter(|id| !id.is_empty())
            .is_some_and(|id| self.tool_tracker.locked().observe(id, tool, succeeded));
        self.record_calibration(
            harness,
            CalibrationDelta {
                tool_calls: 1,
                tool_failures: i64::from(!succeeded),
                tool_retries_after_error: i64::from(retried),
                ..CalibrationDelta::default()
            },
        );
    }

    /// Reads raw daily calibration counters for `[first, end)` UTC days.
    pub fn calibration_days(
        &self,
        first: i64,
        end: i64,
    ) -> BTreeMap<i64, BTreeMap<String, ReportedCalibration>> {
        self.with_database(|db| reported(db, first, end))
            .unwrap_or_default()
    }

    /// Rolls up all 7 empirical calibration KPIs per harness across `[first, end)` UTC days.
    pub fn calibration_kpis(&self, first: i64, end: i64) -> BTreeMap<String, CalibrationKpis> {
        let mut totals: BTreeMap<String, ReportedCalibration> = BTreeMap::new();
        for harnesses in self.calibration_days(first, end).into_values() {
            for (harness, row) in harnesses {
                totals.entry(harness).or_default().merge(&row);
            }
        }
        totals
            .into_iter()
            .map(|(harness, total)| (harness, total.kpis()))
            .collect()
    }

    pub(super) fn next_chat_turn(&self, chat: &str) -> u64 {
        if chat.is_empty() {
            return 1;
        }
        let mut turns = self.chat_turns.locked();
        if !turns.contains_key(chat) && turns.len() >= 1024 {
            turns.clear();
        }
        let entry = turns.entry(chat.to_owned()).or_insert(0);
        *entry = entry.saturating_add(1);
        *entry
    }
}
