use std::sync::Arc;

use rusqlite::params;
use sikemux_process::clock::epoch_ms;

use super::{in_background, ActivityLog, DAY_MS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskOutcome {
    PickedFirst,
    PickedOther,
    CustomReply,
    Withdrawn,
    Snoozed,
}

impl AskOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PickedFirst => "picked_first",
            Self::PickedOther => "picked_other",
            Self::CustomReply => "custom_reply",
            Self::Withdrawn => "withdrawn",
            Self::Snoozed => "snoozed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttentionMetric {
    AutoFolded,
    Batched,
    QuietHoursHeld,
    BudgetThrottled,
    PushActionTapped,
}

impl AttentionMetric {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AutoFolded => "auto_folded",
            Self::Batched => "batched",
            Self::QuietHoursHeld => "quiet_hours_held",
            Self::BudgetThrottled => "budget_throttled",
            Self::PushActionTapped => "push_action_tapped",
        }
    }
}

impl ActivityLog {
    pub fn ask_outcome(self: &Arc<Self>, kind: &str, outcome: AskOutcome) {
        let day = (epoch_ms() as i64).div_euclid(DAY_MS);
        let kind = kind.to_owned();
        let outcome = outcome.as_str();
        let log = self.clone();
        in_background(move || {
            log.with_database_write(|db| {
                db.prepare_cached(
                    "INSERT INTO ask_outcomes (day, kind, outcome, count) VALUES (?1, ?2, ?3, 1)
                     ON CONFLICT(day, kind, outcome) DO UPDATE SET count = count + 1",
                )?
                .execute(params![day, kind, outcome])
            });
        });
    }

    pub fn attention_event(self: &Arc<Self>, metric: AttentionMetric) {
        let day = (epoch_ms() as i64).div_euclid(DAY_MS);
        let metric = metric.as_str();
        let log = self.clone();
        in_background(move || {
            log.with_database_write(|db| {
                db.prepare_cached(
                    "INSERT INTO attention_events (day, metric, count) VALUES (?1, ?2, 1)
                     ON CONFLICT(day, metric) DO UPDATE SET count = count + 1",
                )?
                .execute(params![day, metric])
            });
        });
    }
}
