//! A whole UTC day of this host's activity in totals, for the usage
//! report. Never which projects, prompts or commits: only how much.

use crate::server::activity_log::pricing::ModelRateExt;
use std::collections::{BTreeMap, HashMap};

use rusqlite::{params, Connection};

use crate::launch::model_feed::Feed;

use super::calibration::{self, ReportedCalibration};
use super::context::{self, ReportedModelUse};
use super::pricing::Prices;
use super::{ActivityLog, DAY_MS};

#[derive(Default, Debug, PartialEq)]
pub struct ReportedDay {
    /// UTC days counted from the Unix epoch.
    pub day: i64,
    pub sessions: i64,
    pub resumed: i64,
    pub chat_sessions: i64,
    pub terminal_sessions: i64,
    pub turns: i64,
    pub agent_ms: i64,
    /// The most agents at work at once, from the turns that began that day.
    pub peak_agents: i64,
    pub commits: i64,
    pub agent_commits: i64,
    pub tokens: Vec<ReportedTokens>,
    /// Sessions, turns and time at work by agent, such as `claude` or `opencode`.
    pub agents: BTreeMap<String, ReportedAgent>,
    /// How often each feature was used, by name and who asked for it.
    pub features: Vec<(String, String, i64)>,
    /// Calls the person answered, by kind and client: how many, and the time they waited in all.
    pub answers: Vec<ReportedAnswers>,
    /// Time agents stood waiting on the person, added up over every agent.
    pub waited_ms: i64,
    /// Chats' calls to the model, cold rewrites of their cache and compactions.
    pub model_use: ReportedModelUse,
    pub ask_outcomes: BTreeMap<String, ReportedAskOutcomes>,
    pub attention: ReportedAttention,
    pub calibration: BTreeMap<String, ReportedCalibration>,
}

#[derive(Default, Debug, PartialEq)]
pub struct ReportedAskOutcomes {
    pub picked_first: i64,
    pub picked_other: i64,
    pub custom_reply: i64,
    pub withdrawn: i64,
    pub snoozed: i64,
}

#[derive(Default, Debug, PartialEq)]
pub struct ReportedAttention {
    pub auto_folded: i64,
    pub batched: i64,
    pub quiet_hours_held: i64,
    pub budget_throttled: i64,
    pub push_action_tapped: i64,
}

#[derive(Default, Debug, PartialEq)]
pub struct ReportedAgent {
    pub chats: i64,
    pub terminals: i64,
    pub turns: i64,
    pub agent_ms: i64,
}

#[derive(Default, Debug, PartialEq)]
pub struct ReportedAnswers {
    pub kind: String,
    pub via: String,
    pub count: i64,
    pub ms: i64,
}

#[derive(Default, Debug, PartialEq)]
pub struct ReportedTokens {
    pub agent: String,
    pub model: String,
    pub speed: String,
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    /// What the tokens would cost at API prices, when the model has a known price.
    pub cost_usd: Option<f64>,
}

impl ActivityLog {
    /// Each UTC day from `first` up to but not including `end` that had any activity.
    pub fn reported_days(&self, first: i64, end: i64) -> Vec<ReportedDay> {
        let feed = self.feed.as_ref().map(Feed::current).unwrap_or_default();
        let prices = Prices::new(&feed, &self.price_overrides());
        self.write_uses();
        self.with_database(|db| {
            context::roll_up(db)?;
            days_between(db, first, end, &prices)
        })
        .unwrap_or_default()
    }
}

fn days_between(
    db: &Connection,
    first: i64,
    end: i64,
    prices: &Prices,
) -> rusqlite::Result<Vec<ReportedDay>> {
    let (from_ms, to_ms) = (first * DAY_MS, end * DAY_MS);
    let mut days: HashMap<i64, ReportedDay> = HashMap::new();

    let mut launches = db.prepare(
        "SELECT at_ms, transport, resumed, agent FROM launches WHERE at_ms >= ?1 AND at_ms < ?2",
    )?;
    let mut rows = launches.query(params![from_ms, to_ms])?;
    while let Some(row) = rows.next()? {
        let day = day_at(&mut days, row.get(0)?);
        day.sessions += 1;
        day.resumed += row.get::<_, i64>(2)?;
        let agent = day.agents.entry(row.get(3)?).or_default();
        match row.get::<_, String>(1)?.as_str() {
            "chat" => {
                day.chat_sessions += 1;
                agent.chats += 1;
            }
            _ => {
                day.terminal_sessions += 1;
                agent.terminals += 1;
            }
        }
    }

    let mut turns: HashMap<i64, Vec<(i64, i64)>> = HashMap::new();
    let mut statement = db.prepare(
        "SELECT started_ms, ended_ms, agent FROM turns WHERE started_ms >= ?1 AND started_ms < ?2",
    )?;
    let mut rows = statement.query(params![from_ms, to_ms])?;
    while let Some(row) = rows.next()? {
        let (started, ended): (i64, i64) = (row.get(0)?, row.get(1)?);
        let day = day_at(&mut days, started);
        let worked = (ended - started).max(0);
        day.turns += 1;
        day.agent_ms += worked;
        let agent = day.agents.entry(row.get(2)?).or_default();
        agent.turns += 1;
        agent.agent_ms += worked;
        turns.entry(day.day).or_default().push((started, ended));
    }

    let mut statement = db
        .prepare("SELECT at_ms, agent IS NOT NULL FROM commits WHERE at_ms >= ?1 AND at_ms < ?2")?;
    let mut rows = statement.query(params![from_ms, to_ms])?;
    while let Some(row) = rows.next()? {
        let day = day_at(&mut days, row.get(0)?);
        day.commits += 1;
        day.agent_commits += row.get::<_, i64>(1)?;
    }

    let mut statement = db.prepare(
        "SELECT at_ms, agent, model, speed, input, output, cache_read, cache_write FROM tokens
         WHERE at_ms >= ?1 AND at_ms < ?2",
    )?;
    let mut rows = statement.query(params![from_ms, to_ms])?;
    while let Some(row) = rows.next()? {
        let day = day_at(&mut days, row.get(0)?);
        let (agent, model, speed): (String, String, String) =
            (row.get(1)?, row.get(2)?, row.get(3)?);
        let held = (day.tokens.iter())
            .position(|entry| entry.agent == agent && entry.model == model && entry.speed == speed);
        let index = match held {
            Some(index) => index,
            None => {
                day.tokens.push(ReportedTokens {
                    agent,
                    model,
                    speed,
                    ..ReportedTokens::default()
                });
                day.tokens.len() - 1
            }
        };
        let Some(entry) = day.tokens.get_mut(index) else {
            continue;
        };
        let [input, output, cache_read, cache_write]: [i64; 4] =
            [row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?];
        entry.input += input;
        entry.output += output;
        entry.cache_read += cache_read;
        entry.cache_write += cache_write;
    }

    let mut statement =
        db.prepare("SELECT day, feature, via, count FROM features WHERE day >= ?1 AND day < ?2")?;
    let mut rows = statement.query(params![first, end])?;
    while let Some(row) = rows.next()? {
        let day = day_at(&mut days, row.get::<_, i64>(0)? * DAY_MS);
        day.features.push((row.get(1)?, row.get(2)?, row.get(3)?));
    }

    let mut statement =
        db.prepare("SELECT day, kind, via, count, ms FROM answers WHERE day >= ?1 AND day < ?2")?;
    let mut rows = statement.query(params![first, end])?;
    while let Some(row) = rows.next()? {
        let day = day_at(&mut days, row.get::<_, i64>(0)? * DAY_MS);
        day.answers.push(ReportedAnswers {
            kind: row.get(1)?,
            via: row.get(2)?,
            count: row.get(3)?,
            ms: row.get(4)?,
        });
    }

    let mut statement = db.prepare("SELECT day, ms FROM waited WHERE day >= ?1 AND day < ?2")?;
    let mut rows = statement.query(params![first, end])?;
    while let Some(row) = rows.next()? {
        day_at(&mut days, row.get::<_, i64>(0)? * DAY_MS).waited_ms += row.get::<_, i64>(1)?;
    }

    for (day, model_use) in context::reported(db, first, end)? {
        day_at(&mut days, day * DAY_MS).model_use = model_use;
    }

    for (day, calibration) in calibration::reported(db, first, end)? {
        day_at(&mut days, day * DAY_MS).calibration = calibration;
    }

    let mut statement = db.prepare(
        "SELECT day, kind, outcome, count FROM ask_outcomes WHERE day >= ?1 AND day < ?2",
    )?;
    let mut rows = statement.query(params![first, end])?;
    while let Some(row) = rows.next()? {
        let day = day_at(&mut days, row.get::<_, i64>(0)? * DAY_MS);
        let kind: String = row.get(1)?;
        let outcome: String = row.get(2)?;
        let count: i64 = row.get(3)?;
        let bucket = day.ask_outcomes.entry(kind).or_default();
        match outcome.as_str() {
            "picked_first" => bucket.picked_first += count,
            "picked_other" => bucket.picked_other += count,
            "custom_reply" => bucket.custom_reply += count,
            "withdrawn" => bucket.withdrawn += count,
            "snoozed" => bucket.snoozed += count,
            _ => {}
        }
    }

    let mut statement =
        db.prepare("SELECT day, metric, count FROM attention_events WHERE day >= ?1 AND day < ?2")?;
    let mut rows = statement.query(params![first, end])?;
    while let Some(row) = rows.next()? {
        let day = day_at(&mut days, row.get::<_, i64>(0)? * DAY_MS);
        let metric: String = row.get(1)?;
        let count: i64 = row.get(2)?;
        match metric.as_str() {
            "auto_folded" => day.attention.auto_folded += count,
            "batched" => day.attention.batched += count,
            "quiet_hours_held" => day.attention.quiet_hours_held += count,
            "budget_throttled" => day.attention.budget_throttled += count,
            "push_action_tapped" => day.attention.push_action_tapped += count,
            _ => {}
        }
    }

    let mut days: Vec<ReportedDay> = days.into_values().collect();
    for day in &mut days {
        day.peak_agents = turns.get(&day.day).map_or(0, |turns| most_at_once(turns));
        day.tokens
            .sort_by(|a, b| (&a.agent, &a.model, &a.speed).cmp(&(&b.agent, &b.model, &b.speed)));
        for entry in &mut day.tokens {
            entry.cost_usd = prices.lookup(&entry.model).map(|rate| {
                let rates = rate.at(&entry.speed);
                entry.input as f64 * rates.input
                    + entry.output as f64 * rates.output
                    + entry.cache_read as f64 * rates.cache_read
                    + entry.cache_write as f64 * rates.cache_write
            });
        }
    }
    sikemux_base::sort::by_key(&mut days, |day| day.day);
    Ok(days)
}

fn day_at(days: &mut HashMap<i64, ReportedDay>, at_ms: i64) -> &mut ReportedDay {
    let day = at_ms.div_euclid(DAY_MS);
    days.entry(day).or_insert_with(|| ReportedDay {
        day,
        ..ReportedDay::default()
    })
}

/// The most spans open at one moment. One that ends as another starts does not overlap it.
fn most_at_once(spans: &[(i64, i64)]) -> i64 {
    let mut edges: Vec<(i64, i64)> = spans
        .iter()
        .flat_map(|&(start, end)| [(start, 1), (end.max(start), -1)])
        .collect();
    edges.sort_unstable();
    let (mut open, mut most) = (0, 0);
    for (_, change) in edges {
        open += change;
        most = most.max(open);
    }
    most
}
