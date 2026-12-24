//! What each model call of a chat's session carried, and each compaction of it, kept call by
//! call for the day they happen in and then added up into one row per chat and UTC day: how big
//! its calls were, how often the cache was rewritten cold and how often it compacted.

pub use sikemux_calls::activity_log::{Compaction, ModelCall};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use rusqlite::{params, Connection};
use sikemux_process::clock::epoch_ms;
use sikemux_view::chat::RotationReason;

use super::calibration::{self, CalibrationDelta};
use super::{in_background, ActivityLog, DAY_MS};

pub const TRIGGER_ROTATION_EXPIRED: &str = "rotation_expired";
pub const TRIGGER_ROTATION_FULL: &str = "rotation_full";
pub const TRIGGER_ROTATION_MODEL: &str = "rotation_model";
pub const TRIGGER_ROTATION_ACCOUNT: &str = "rotation_account";
pub const TRIGGER_ROTATION_OTHER: &str = "rotation_other";

pub fn rotation_trigger(reason: RotationReason) -> &'static str {
    match reason {
        RotationReason::Away => TRIGGER_ROTATION_EXPIRED,
        RotationReason::Full => TRIGGER_ROTATION_FULL,
        RotationReason::Model => TRIGGER_ROTATION_MODEL,
        RotationReason::Account => TRIGGER_ROTATION_ACCOUNT,
        RotationReason::Unknown => TRIGGER_ROTATION_OTHER,
    }
}

pub const ROTATION_COLUMNS: &[(&str, &str)] = &[
    ("rotated_expired", "INTEGER NOT NULL DEFAULT 0"),
    ("rotated_full", "INTEGER NOT NULL DEFAULT 0"),
    ("rotated_other", "INTEGER NOT NULL DEFAULT 0"),
    ("rotated_tokens", "INTEGER NOT NULL DEFAULT 0"),
];

pub const TABLES: &str = "CREATE TABLE model_calls (
         at_ms INTEGER NOT NULL,
         chat TEXT NOT NULL,
         project TEXT NOT NULL,
         input INTEGER NOT NULL,
         cache_read INTEGER NOT NULL,
         cache_write INTEGER NOT NULL,
         output INTEGER NOT NULL
     );
     CREATE INDEX model_calls_by_time ON model_calls (at_ms);
     CREATE TABLE compactions (
         at_ms INTEGER NOT NULL,
         chat TEXT NOT NULL,
         project TEXT NOT NULL,
         trigger TEXT NOT NULL,
         before INTEGER NOT NULL,
         after INTEGER NOT NULL,
         ms INTEGER NOT NULL,
         input INTEGER,
         cache_read INTEGER,
         cache_write INTEGER,
         output INTEGER
     );
     CREATE INDEX compactions_by_time ON compactions (at_ms);
     CREATE TABLE session_days (
         day INTEGER NOT NULL,
         chat TEXT NOT NULL,
         project TEXT NOT NULL,
         calls INTEGER NOT NULL,
         context_median INTEGER NOT NULL,
         context_p90 INTEGER NOT NULL,
         context_max INTEGER NOT NULL,
         cold_rewrites INTEGER NOT NULL,
         cold_tokens INTEGER NOT NULL,
         compacted_by_agent INTEGER NOT NULL,
         compacted_by_person INTEGER NOT NULL,
         compacted_idle INTEGER NOT NULL,
         compacted_tokens INTEGER NOT NULL,
         PRIMARY KEY (day, chat)
     );";

/// One chat's model calls, compactions, and rotations over a UTC day.
#[derive(Default)]
struct Day {
    project: String,
    contexts: Vec<u64>,
    cold_rewrites: u64,
    cold_tokens: u64,
    by_agent: u64,
    by_person: u64,
    idle: u64,
    rotated_expired: u64,
    rotated_full: u64,
    rotated_other: u64,
    compacted_tokens: u64,
    rotated_tokens: u64,
}

/// A day's model calls, compactions, and rotations over every chat, for the usage report.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct ReportedModelUse {
    pub calls: i64,
    pub cold_rewrites: i64,
    pub compacted_by_agent: i64,
    pub compacted_by_person: i64,
    pub compacted_idle: i64,
    pub rotated_expired: i64,
    pub rotated_full: i64,
    pub rotated_other: i64,
}

impl ActivityLog {
    /// Keeps the calls and compactions a chat's session made since it was last asked to.
    pub fn session_used(
        self: &Arc<Self>,
        chat: &str,
        project: &str,
        calls: Vec<ModelCall>,
        compactions: Vec<Compaction>,
    ) {
        if calls.is_empty() && compactions.is_empty() {
            return;
        }
        let (log, chat, project) = (self.clone(), chat.to_owned(), project.to_owned());
        let today = epoch_ms() as i64 / DAY_MS;
        let rolls = self.rolled_day.swap(today, Ordering::AcqRel) < today;
        in_background(move || {
            log.record_session_used(&chat, &project, &calls, &compactions, rolls);
        });
    }

    /// Records a session rotation under its distinct `rotation_*` trigger (`rotation_expired`,
    /// `rotation_full`, etc.) so rotations stay separate from vendor `/compact` events.
    #[allow(clippy::too_many_arguments)]
    pub fn session_rotated(
        self: &Arc<Self>,
        chat: &str,
        project: &str,
        reason: RotationReason,
        at_ms: u64,
        before: u64,
        after: u64,
        ms: u64,
    ) {
        self.session_used(
            chat,
            project,
            Vec::new(),
            vec![Compaction {
                at_ms,
                trigger: rotation_trigger(reason).to_owned(),
                before,
                after,
                ms,
                cost: None,
            }],
        );
    }

    pub(super) fn record_session_used(
        &self,
        chat: &str,
        project: &str,
        calls: &[ModelCall],
        compactions: &[Compaction],
        rolls: bool,
    ) {
        let mut per_day: BTreeMap<i64, CalibrationDelta> = BTreeMap::new();
        for call in calls {
            let turn_number = self.next_chat_turn(chat);
            let day = (call.at_ms as i64).div_euclid(DAY_MS);
            per_day.entry(day).or_default().add_turn_tokens(
                turn_number,
                call.input,
                call.cache_read,
                call.cache_write,
                call.output,
            );
        }
        self.with_database_write(|db| {
            let saving = db.unchecked_transaction()?;
            for call in calls {
                saving.execute(
                    "INSERT INTO model_calls (at_ms, chat, project, input, cache_read, cache_write, output)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        call.at_ms as i64,
                        chat,
                        project,
                        call.input as i64,
                        call.cache_read as i64,
                        call.cache_write as i64,
                        call.output as i64
                    ],
                )?;
            }
            for (day, delta) in &per_day {
                calibration::upsert(&saving, *day, "claude", delta)?;
            }
            for compaction in compactions {
                let cost = compaction.cost.as_ref();
                let part = |part: fn(&ModelCall) -> u64| cost.map(|cost| part(cost) as i64);
                saving.execute(
                    "INSERT INTO compactions (at_ms, chat, project, trigger, before, after, ms, input, cache_read, cache_write, output)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        compaction.at_ms as i64,
                        chat,
                        project,
                        compaction.trigger,
                        compaction.before as i64,
                        compaction.after as i64,
                        compaction.ms as i64,
                        part(|cost| cost.input),
                        part(|cost| cost.cache_read),
                        part(|cost| cost.cache_write),
                        part(|cost| cost.output)
                    ],
                )?;
            }
            if rolls {
                roll_up(&saving)?;
            }
            saving.commit()
        });
    }
}

/// Adds up every whole UTC day still kept call by call into its chats' day rows, and lets go of
/// the calls and compactions it added up.
pub fn roll_up(db: &Connection) -> rusqlite::Result<()> {
    let today = epoch_ms() as i64 / DAY_MS * DAY_MS;
    let oldest = |table: &str| -> rusqlite::Result<Option<i64>> {
        db.query_row(&format!("SELECT MIN(at_ms) FROM {table}"), [], |row| {
            row.get(0)
        })
    };
    let before_today = |oldest: Option<i64>| oldest.is_some_and(|oldest| oldest < today);
    if !before_today(oldest("model_calls")?) && !before_today(oldest("compactions")?) {
        return Ok(());
    }
    let mut days: BTreeMap<(i64, String), Day> = BTreeMap::new();
    let mut statement = db.prepare(
        "SELECT at_ms, chat, project, input, cache_read, cache_write FROM model_calls WHERE at_ms < ?1",
    )?;
    let mut rows = statement.query(params![today])?;
    while let Some(row) = rows.next()? {
        let call = ModelCall {
            at_ms: row.get::<_, i64>(0)? as u64,
            input: row.get::<_, i64>(3)? as u64,
            cache_read: row.get::<_, i64>(4)? as u64,
            cache_write: row.get::<_, i64>(5)? as u64,
            output: 0,
        };
        let day = days
            .entry((call.at_ms as i64 / DAY_MS, row.get(1)?))
            .or_default();
        day.project = row.get(2)?;
        day.contexts.push(call.context());
        if call.cold() {
            day.cold_rewrites += 1;
            day.cold_tokens += call.context();
        }
    }
    let mut statement = db.prepare(
        "SELECT at_ms, chat, project, trigger, before, after FROM compactions WHERE at_ms < ?1",
    )?;
    let mut rows = statement.query(params![today])?;
    while let Some(row) = rows.next()? {
        let day = days
            .entry((row.get::<_, i64>(0)? / DAY_MS, row.get(1)?))
            .or_default();
        day.project = row.get(2)?;
        let reclaimed = (row.get::<_, i64>(4)? - row.get::<_, i64>(5)?).max(0) as u64;
        match row.get::<_, String>(3)?.as_str() {
            "idle" => {
                day.idle += 1;
                day.compacted_tokens += reclaimed;
            }
            "manual" => {
                day.by_person += 1;
                day.compacted_tokens += reclaimed;
            }
            TRIGGER_ROTATION_EXPIRED => {
                day.rotated_expired += 1;
                day.rotated_tokens += reclaimed;
            }
            TRIGGER_ROTATION_FULL => {
                day.rotated_full += 1;
                day.rotated_tokens += reclaimed;
            }
            TRIGGER_ROTATION_MODEL | TRIGGER_ROTATION_ACCOUNT | TRIGGER_ROTATION_OTHER => {
                day.rotated_other += 1;
                day.rotated_tokens += reclaimed;
            }
            _ => {
                day.by_agent += 1;
                day.compacted_tokens += reclaimed;
            }
        }
    }
    for ((day, chat), mut counted) in days {
        counted.contexts.sort_unstable();
        let at = |share: usize| {
            let last = counted.contexts.len().saturating_sub(1);
            counted
                .contexts
                .get(last * share / 100)
                .copied()
                .unwrap_or(0) as i64
        };
        db.execute(
            "INSERT INTO session_days (day, chat, project, calls, context_median, context_p90, context_max,
                 cold_rewrites, cold_tokens, compacted_by_agent, compacted_by_person, compacted_idle, compacted_tokens,
                 rotated_expired, rotated_full, rotated_other, rotated_tokens)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT(day, chat) DO UPDATE SET
                 context_median = CASE WHEN excluded.calls > calls THEN excluded.context_median ELSE context_median END,
                 context_p90 = CASE WHEN excluded.calls > calls THEN excluded.context_p90 ELSE context_p90 END,
                 calls = calls + excluded.calls,
                 context_max = MAX(context_max, excluded.context_max),
                 cold_rewrites = cold_rewrites + excluded.cold_rewrites,
                 cold_tokens = cold_tokens + excluded.cold_tokens,
                 compacted_by_agent = compacted_by_agent + excluded.compacted_by_agent,
                 compacted_by_person = compacted_by_person + excluded.compacted_by_person,
                 compacted_idle = compacted_idle + excluded.compacted_idle,
                 compacted_tokens = compacted_tokens + excluded.compacted_tokens,
                 rotated_expired = rotated_expired + excluded.rotated_expired,
                 rotated_full = rotated_full + excluded.rotated_full,
                 rotated_other = rotated_other + excluded.rotated_other,
                 rotated_tokens = rotated_tokens + excluded.rotated_tokens",
            params![
                day,
                chat,
                counted.project,
                counted.contexts.len() as i64,
                at(50),
                at(90),
                at(100),
                counted.cold_rewrites as i64,
                counted.cold_tokens as i64,
                counted.by_agent as i64,
                counted.by_person as i64,
                counted.idle as i64,
                counted.compacted_tokens as i64,
                counted.rotated_expired as i64,
                counted.rotated_full as i64,
                counted.rotated_other as i64,
                counted.rotated_tokens as i64
            ],
        )?;
    }
    db.execute("DELETE FROM model_calls WHERE at_ms < ?1", params![today])?;
    db.execute("DELETE FROM compactions WHERE at_ms < ?1", params![today])?;
    Ok(())
}

/// Each day's calls, compactions, and rotations over every chat, by UTC day.
pub fn reported(
    db: &Connection,
    first: i64,
    end: i64,
) -> rusqlite::Result<Vec<(i64, ReportedModelUse)>> {
    let mut statement = db.prepare(
        "SELECT day, SUM(calls), SUM(cold_rewrites), SUM(compacted_by_agent), SUM(compacted_by_person),
             SUM(compacted_idle), SUM(rotated_expired), SUM(rotated_full), SUM(rotated_other)
         FROM session_days WHERE day >= ?1 AND day < ?2 GROUP BY day",
    )?;
    let rows = statement.query_map(params![first, end], |row| {
        Ok((
            row.get(0)?,
            ReportedModelUse {
                calls: row.get(1)?,
                cold_rewrites: row.get(2)?,
                compacted_by_agent: row.get(3)?,
                compacted_by_person: row.get(4)?,
                compacted_idle: row.get(5)?,
                rotated_expired: row.get(6)?,
                rotated_full: row.get(7)?,
                rotated_other: row.get(8)?,
            },
        ))
    })?;
    rows.collect()
}
