//! One `app_active` event a day for each install, and once a UTC day
//! is over, how much its agents did that day: tokens by agent and model,
//! turns, sessions and commits, never which projects or what was said. A new
//! install also sends each first-run step once, so its funnel can be followed.
//! Only builds the release workflow publishes send anything; local builds stay silent.

use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::usage::Step;
use sikemux_corekit::usage::{account_hash, account_hash_in, Sharing};
pub use sikemux_corekit::usage::{signed_in_user, Install};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use super::activity_log::{
    ReportedAgent, ReportedAnswers, ReportedAskOutcomes, ReportedCalibration, ReportedDay,
    ReportedTokens,
};
use super::Core;
use sikemux_view::prefs::UpdateChannel;
use sikemux_wire::protocol::BuildChannel;

const CAPTURE_ENDPOINT: &str = "https://eu.i.posthog.com/i/v0/e/";
const BATCH_ENDPOINT: &str = "https://eu.i.posthog.com/batch/";
const PROJECT_TOKEN: &str = "phc_yGaffnPw38wHvQKgusATcKtYmkyDCbNNGpTo3sK9pQoD";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const SECONDS_PER_DAY: u64 = 86_400;
/// How long someone just shown the choice has to turn it off before the first report.
const TIME_TO_REFUSE: Duration = Duration::from_secs(60);
const HOST_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Copy)]
pub struct Active<'a> {
    pub install: Install,
    pub version: &'a str,
    pub channel: BuildChannel,
    /// The account this host is signed in to, so one person on several hosts
    /// counts once. Only a hash of it leaves the machine.
    pub account: Option<&'a str>,
    /// Whether the signed-in account is Sikemux staff, sent as metadata.
    pub staff: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageRecord {
    install_id: String,
    last_reported_day: Option<u64>,
    /// The last day whose activity was reported, or passed over because the person did not
    /// share usage for some of it.
    last_activity_day: Option<u64>,
    #[serde(default)]
    funnel: Vec<Reached>,
}

impl UsageRecord {
    fn fresh() -> Self {
        Self {
            install_id: uuid::Uuid::new_v4().to_string(),
            last_reported_day: None,
            last_activity_day: None,
            funnel: Vec::new(),
        }
    }

    fn reached(&self, event: &str) -> Option<&Reached> {
        self.funnel.iter().find(|reached| reached.event == event)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reached {
    event: String,
    at_ms: u64,
    properties: Value,
    sent: bool,
}

/// The steps this run already took or passed over, so a step heard often costs one load.
static TAKEN: AtomicU8 = AtomicU8::new(0);

struct Platform {
    os: &'static str,
    os_version: Option<String>,
    distro: Option<String>,
    arch: &'static str,
}

/// Reports to the record one at a time, so two reports never both send.
static IN_FLIGHT: Mutex<()> = Mutex::const_new(());

/// Sends today's event unless this install already sent it.
pub async fn report_active(data_dir: &Path, active: Active<'_>) -> Result<(), String> {
    if !active.install.published() {
        return Ok(());
    }
    let _one_at_a_time = IN_FLIGHT.lock().await;

    let path = data_dir.join("usage.json");
    let mut record = load_record(&path)?;
    let today = utc_day(SystemTime::now());
    if record.last_reported_day == Some(today) {
        return Ok(());
    }

    let event = active_event(&record.install_id, &active, &platform(), Some(data_dir));
    client()
        .map_err(|error| error.to_string())?
        .post(CAPTURE_ENDPOINT)
        .json(&event)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|error| format!("usage report: {error}"))?;

    record.last_reported_day = Some(today);
    save_record(&path, &record)
}

/// Sends each whole day's activity since the last one reported. `days` reads
/// the days with activity from the first up to but not including the second.
async fn report_activity(
    data_dir: &Path,
    active: &Active<'_>,
    days: impl FnOnce(u64, u64) -> Vec<ReportedDay> + Send + 'static,
) -> Result<(), String> {
    let _one_at_a_time = IN_FLIGHT.lock().await;
    let path = data_dir.join("usage.json");
    let mut record = load_record(&path)?;
    let today = utc_day(SystemTime::now());
    let first = record.last_activity_day.map_or(today, |day| day + 1);
    if first >= today {
        if record.last_activity_day.is_none() {
            record.last_activity_day = today.checked_sub(1);
            save_record(&path, &record)?;
        }
        return Ok(());
    }
    let days = sikemux_base::runtime::spawn_blocking(move || days(first, today))
        .await
        .map_err(|error| error.to_string())?;
    let platform = platform();
    let batch: Vec<Value> = days
        .iter()
        .flat_map(|day| activity_events(&record.install_id, active, &platform, day, Some(data_dir)))
        .collect();
    if !batch.is_empty() {
        client()
            .map_err(|error| error.to_string())?
            .post(BATCH_ENDPOINT)
            .json(&json!({ "api_key": PROJECT_TOKEN, "batch": batch }))
            .send()
            .await
            .and_then(|response| response.error_for_status())
            .map_err(|error| format!("activity report: {error}"))?;
    }
    record.last_activity_day = Some(today - 1);
    save_record(&path, &record)
}

/// What happens while the person does not share, today included, stays unreported even once
/// they share again.
async fn pass_over(data_dir: &Path) -> Result<(), String> {
    let _one_at_a_time = IN_FLIGHT.lock().await;
    let path = data_dir.join("usage.json");
    let mut record = load_record(&path)?;
    let today = Some(utc_day(SystemTime::now()));
    if record.last_activity_day >= today && record.funnel.iter().all(|reached| reached.sent) {
        return Ok(());
    }
    record.last_activity_day = record.last_activity_day.max(today);
    record.funnel.retain(|reached| reached.sent);
    save_record(&path, &record)
}

/// Notes that this install took `step`, the first time it does, for the next report to send.
pub(crate) fn reach(core: &Arc<Core>, step: Step) {
    let bit = step.bit();
    if TAKEN.fetch_or(bit, Ordering::Relaxed) & bit != 0 {
        return;
    }
    let Some(install) = reporting_install() else {
        return;
    };
    if sharing(core, install) == Sharing::Off {
        return;
    }
    let Some(data_dir) = core.config().data_dir.clone() else {
        return;
    };
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        match note_step(&data_dir, step).await {
            Ok(true) => core.usage_wake().notify_one(),
            Ok(false) => {}
            Err(error) => eprintln!("sikemux core: {error}"),
        }
    });
}

async fn note_step(data_dir: &Path, step: Step) -> Result<bool, String> {
    let _one_at_a_time = IN_FLIGHT.lock().await;
    let path = data_dir.join("usage.json");
    let mut record = load_record(&path)?;
    if record.reached(step.event()).is_some() {
        return Ok(false);
    }
    record.funnel.push(Reached {
        event: step.event().to_owned(),
        at_ms: sikemux_process::clock::epoch_ms_of(SystemTime::now()),
        properties: step.properties(),
        sent: false,
    });
    save_record(&path, &record)?;
    Ok(true)
}

/// Sends the first-run steps not sent yet, taking the second day first when today is one.
async fn report_funnel(data_dir: &Path, active: &Active<'_>) -> Result<(), String> {
    let _one_at_a_time = IN_FLIGHT.lock().await;
    let path = data_dir.join("usage.json");
    let mut record = load_record(&path)?;
    let now = SystemTime::now();
    let today = utc_day(now);
    let started = record
        .reached(Step::SetupStarted.event())
        .map(|reached| reached.at_ms / 1000 / SECONDS_PER_DAY);
    if let Some(started) = started.filter(|started| *started < today) {
        if record.reached(Step::SecondDay.event()).is_none() {
            record.funnel.push(Reached {
                event: Step::SecondDay.event().to_owned(),
                at_ms: sikemux_process::clock::epoch_ms_of(now),
                properties: json!({ "days_since_setup": today - started }),
                sent: false,
            });
        }
    }
    if record.funnel.iter().all(|reached| reached.sent) {
        return Ok(());
    }
    let platform = platform();
    let batch: Vec<Value> = (record.funnel.iter())
        .filter(|reached| !reached.sent)
        .map(|reached| {
            funnel_event(
                &record.install_id,
                active,
                &platform,
                reached,
                Some(data_dir),
            )
        })
        .collect();
    client()
        .map_err(|error| error.to_string())?
        .post(BATCH_ENDPOINT)
        .json(&json!({ "api_key": PROJECT_TOKEN, "batch": batch }))
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|error| format!("first-run report: {error}"))?;
    for reached in &mut record.funnel {
        reached.sent = true;
    }
    save_record(&path, &record)
}

fn funnel_event(
    install_id: &str,
    active: &Active<'_>,
    platform: &Platform,
    reached: &Reached,
    data_dir: Option<&Path>,
) -> Value {
    let mut properties = common_properties(active, platform, data_dir);
    if let (Some(properties), Value::Object(own)) =
        (properties.as_object_mut(), reached.properties.clone())
    {
        properties.extend(own);
    }
    let timestamp =
        time::OffsetDateTime::from_unix_timestamp_nanos((reached.at_ms as i128) * 1_000_000)
            .ok()
            .and_then(|at| {
                at.format(&time::format_description::well_known::Rfc3339)
                    .ok()
            });
    json!({
        "event": reached.event,
        "distinct_id": install_id,
        "timestamp": timestamp,
        "uuid": event_id(install_id, &reached.event, 0, &properties),
        "properties": properties,
    })
}

fn reporting_install() -> Option<Install> {
    [Install::App, Install::Host]
        .into_iter()
        .find(|install| install.published())
}

/// Counts this install active once a UTC day while the person shares usage: an
/// app's core on a day one of its windows is open, a host's core on a day it
/// runs. `DO_NOT_TRACK` or `CI` in the core's environment turns it off as well, and nothing is
/// sent until the person has been shown the choice.
pub(crate) async fn serve(core: Arc<Core>, data_dir: PathBuf) {
    let Some(install) = reporting_install() else {
        return;
    };
    let host = super::host::info();
    let mut every_hour = tokio::time::interval(HOST_CHECK_INTERVAL);
    let mut unasked = false;
    loop {
        tokio::select! {
            _ = every_hour.tick() => {}
            _ = core.usage_wake().notified() => {}
        }
        match sharing(&core, install) {
            Sharing::On if std::mem::take(&mut unasked) => {
                tokio::time::sleep(TIME_TO_REFUSE).await;
                core.usage_wake().notify_one();
                continue;
            }
            Sharing::On => {}
            Sharing::Unasked => {
                unasked = true;
                continue;
            }
            Sharing::Off => {
                if let Err(error) = pass_over(&data_dir).await {
                    eprintln!("sikemux core: {error}");
                }
                continue;
            }
        }
        if install == Install::App && !core.window().is_open() {
            continue;
        }
        let channel = reported_channel(
            install,
            core.preferences().get().update_channel,
            host.channel,
        );
        let primary = core.servers().primary_for_cloud_only("usage_telemetry");
        let account = primary.remote.owner();
        let staff = primary.account.shown().is_some_and(|shown| shown.staff);
        sentry_core::Hub::main().configure_scope(|scope| {
            scope.set_user(account.as_deref().map(|account| sentry_core::User {
                id: Some(account_hash_in(&data_dir, account)),
                ..Default::default()
            }))
        });
        let active = Active {
            install,
            version: &host.version,
            channel,
            account: account.as_deref(),
            staff,
        };
        if let Err(error) = report_active(&data_dir, active).await {
            eprintln!("sikemux core: {error}");
        }
        let log = core.activity_log().clone();
        let days = move |first: u64, end: u64| log.reported_days(first as i64, end as i64);
        if let Err(error) = report_activity(&data_dir, &active, days).await {
            eprintln!("sikemux core: {error}");
        }
        if let Err(error) = report_funnel(&data_dir, &active).await {
            eprintln!("sikemux core: {error}");
        }
    }
}

fn sharing(core: &Core, install: Install) -> Sharing {
    let preferences = core.preferences().get();
    let explicit_shares = match install {
        Install::App => Some(preferences.share_usage_data),
        Install::Host => core.preferences().explicit_share_usage_data(),
    };
    let org_shed = core.host_mode().is_org_shed();
    let org_allows_outbound = super::exec_policy::host_org_insight_sharing(core)
        .map(|level| level.allows_outbound_telemetry());
    Sharing::of_with_policy(
        install,
        explicit_shares,
        preferences.onboarding_complete,
        core.servers().any_signed_in(),
        org_shed,
        org_allows_outbound,
    )
}

/// The channel today's use counts under.
fn reported_channel(
    install: Install,
    chosen: UpdateChannel,
    host_channel: BuildChannel,
) -> BuildChannel {
    match (install, chosen) {
        (Install::Host, _) => host_channel,
        (Install::App, UpdateChannel::Stable) => BuildChannel::Stable,
        (Install::App, UpdateChannel::Nightly | UpdateChannel::Staff) => BuildChannel::Nightly,
    }
}

fn load_record(path: &Path) -> Result<UsageRecord, String> {
    if let Some(record) =
        sikemux_process::files::read_or_set_aside(path, sikemux_base::json::from_slice)
    {
        return Ok(record);
    }
    let record = UsageRecord::fresh();
    save_record(path, &record)?;
    Ok(record)
}

/// Returns the persistent install ID stored in `usage.json`, creating it if absent, or an
/// ephemeral UUID when running without a `data_dir`.
pub(crate) fn install_id(data_dir: Option<&Path>) -> String {
    if let Some(dir) = data_dir {
        let path = dir.join("usage.json");
        if let Ok(record) = load_record(&path) {
            if !record.install_id.trim().is_empty() {
                return record.install_id;
            }
        }
    }
    uuid::Uuid::new_v4().to_string()
}

fn save_record(path: &Path, record: &UsageRecord) -> Result<(), String> {
    let bytes = serde_json::to_vec(record).map_err(|error| error.to_string())?;
    sikemux_process::files::write_atomic(path, &bytes, false).map_err(|error| error.to_string())
}

fn utc_day(now: SystemTime) -> u64 {
    sikemux_process::clock::epoch_ms_of(now) / 1000 / SECONDS_PER_DAY
}

fn active_event(
    install_id: &str,
    active: &Active<'_>,
    platform: &Platform,
    data_dir: Option<&Path>,
) -> Value {
    json!({
        "api_key": PROJECT_TOKEN,
        "event": "app_active",
        "distinct_id": install_id,
        "properties": common_properties(active, platform, data_dir),
    })
}

/// The properties every event carries, beside its own.
fn common_properties(active: &Active<'_>, platform: &Platform, data_dir: Option<&Path>) -> Value {
    let user = active.account.map(|account| match data_dir {
        Some(dir) => account_hash_in(dir, account),
        None => account_hash(account),
    });
    json!({
        "$process_person_profile": false,
        "$lib": "sikemux",
        "source": "app",
        "install": active.install.name(),
        "user": user,
        "staff": active.staff,
        "version": active.version,
        "update_channel": active.channel.name(),
        "os": platform.os,
        "os_version": platform.os_version,
        "distro": platform.distro,
        "arch": platform.arch,
    })
}

/// One `activity_day` event for the day, and one `tokens_day` for each agent,
/// model and speed that used tokens, all dated at the day's middle.
fn activity_events(
    install_id: &str,
    active: &Active<'_>,
    platform: &Platform,
    day: &ReportedDay,
    data_dir: Option<&Path>,
) -> Vec<Value> {
    let midday_ms = day.day * 86_400_000 + 43_200_000;
    let timestamp = time::OffsetDateTime::from_unix_timestamp(midday_ms / 1000)
        .ok()
        .and_then(|at| {
            at.format(&time::format_description::well_known::Rfc3339)
                .ok()
        });
    let date = timestamp
        .as_deref()
        .and_then(|at| at.get(..10))
        .map(str::to_owned);
    let event = |name: &str, own: Value| {
        let mut properties = common_properties(active, platform, data_dir);
        if let Some(properties) = properties.as_object_mut() {
            properties.insert("day".to_owned(), json!(date));
            if let Value::Object(own) = own {
                properties.extend(own);
            }
        }
        json!({
            "event": name,
            "distinct_id": install_id,
            "timestamp": timestamp,
            "uuid": event_id(install_id, name, day.day, &properties),
            "properties": properties,
        })
    };
    let total = |tokens: &ReportedTokens| {
        tokens.input + tokens.output + tokens.cache_read + tokens.cache_write
    };
    let priced: Vec<f64> = day
        .tokens
        .iter()
        .filter_map(|tokens| tokens.cost_usd)
        .collect();
    let mut events = vec![event(
        "activity_day",
        json!({
            "sessions": day.sessions,
            "resumed_sessions": day.resumed,
            "chat_sessions": day.chat_sessions,
            "terminal_sessions": day.terminal_sessions,
            "turns": day.turns,
            "agent_ms": day.agent_ms,
            "peak_agents": day.peak_agents,
            "commits": day.commits,
            "agent_commits": day.agent_commits,
            "tokens": day.tokens.iter().map(total).sum::<i64>(),
            "agents": agents(&day.agents),
            "features": features(&day.features),
            "governance": governance(&day.features),
            "answers": answers(&day.answers, |answers| answers.count),
            "answer_seconds": answers(&day.answers, |answers| answers.ms / 1000),
            "ask_outcomes": ask_outcomes(&day.ask_outcomes),
            "attention": {
                "auto_folded": day.attention.auto_folded,
                "batched": day.attention.batched,
                "quiet_hours_held": day.attention.quiet_hours_held,
                "budget_throttled": day.attention.budget_throttled,
            },
            "push_action_tapped": day.attention.push_action_tapped,
            "waited_on_person_seconds": day.waited_ms / 1000,
            "model_calls": day.model_use.calls,
            "cold_cache_rewrites": day.model_use.cold_rewrites,
            "calibration": calibration(&day.calibration),
            "compactions": {
                "by_agent": day.model_use.compacted_by_agent,
                "by_person": day.model_use.compacted_by_person,
                "idle": day.model_use.compacted_idle,
            },
            "rotations": {
                "expired": day.model_use.rotated_expired,
                "full": day.model_use.rotated_full,
                "other": day.model_use.rotated_other,
            },
            "cost_usd": priced.iter().sum::<f64>(),
        }),
    )];
    events.extend(day.tokens.iter().map(|tokens| {
        event(
            "tokens_day",
            json!({
                "agent": tokens.agent,
                "model": (!tokens.model.is_empty()).then_some(&tokens.model),
                "speed": tokens.speed,
                "input_tokens": tokens.input,
                "output_tokens": tokens.output,
                "cache_read_tokens": tokens.cache_read,
                "cache_write_tokens": tokens.cache_write,
                "tokens": total(tokens),
                "cost_usd": tokens.cost_usd,
            }),
        )
    }));
    events
}

fn agents(agents: &BTreeMap<String, ReportedAgent>) -> serde_json::Map<String, Value> {
    agents
        .iter()
        .map(|(name, agent)| {
            let counts = json!({
                "chats": agent.chats,
                "terminals": agent.terminals,
                "turns": agent.turns,
                "agent_ms": agent.agent_ms,
            });
            (name.clone(), counts)
        })
        .collect()
}

/// Uses by feature, named with who asked when it was not the app: `startChat`,
/// `startChat@device`, `git.commit@local`.
fn features(used: &[(String, String, i64)]) -> serde_json::Map<String, Value> {
    used.iter()
        .map(|(feature, via, count)| match via.as_str() {
            "app" => (feature.clone(), json!(count)),
            via => (format!("{feature}@{via}"), json!(count)),
        })
        .collect()
}

fn governance(used: &[(String, String, i64)]) -> Value {
    let core_count = |name: &str| -> i64 {
        used.iter()
            .filter(|(feature, via, _)| via == "core" && feature == name)
            .map(|(_, _, count)| *count)
            .sum()
    };
    json!({
        "rule_said_again": core_count("rule.saidAgain"),
        "rule_now_check": core_count("rule.nowCheck"),
        "check_blocked_pre_land": core_count("check.blocked_pre_land"),
        "check_override": core_count("check.override"),
        "brief_dropped_items": core_count("brief.dropped_items"),
    })
}

/// Calls answered by kind, named with the client when it was not the app, as [`features`] are.
fn answers(
    answered: &[ReportedAnswers],
    value: fn(&ReportedAnswers) -> i64,
) -> serde_json::Map<String, Value> {
    answered
        .iter()
        .map(|answers| {
            let name = match answers.via.as_str() {
                "app" => answers.kind.clone(),
                via => format!("{}@{via}", answers.kind),
            };
            (name, json!(value(answers)))
        })
        .collect()
}

fn ask_outcomes(
    outcomes: &BTreeMap<String, ReportedAskOutcomes>,
) -> serde_json::Map<String, Value> {
    outcomes
        .iter()
        .map(|(kind, counts)| {
            (
                kind.clone(),
                json!({
                    "picked_first": counts.picked_first,
                    "picked_other": counts.picked_other,
                    "custom_reply": counts.custom_reply,
                    "withdrawn": counts.withdrawn,
                    "snoozed": counts.snoozed,
                }),
            )
        })
        .collect()
}

fn calibration(rows: &BTreeMap<String, ReportedCalibration>) -> serde_json::Map<String, Value> {
    rows.iter()
        .map(|(harness, counts)| {
            let kpis = counts.kpis();
            (
                harness.clone(),
                json!({
                    "asks_opened": counts.asks_opened,
                    "asks_withdrawn": counts.asks_withdrawn,
                    "asks_taste_answered": counts.asks_taste_answered,
                    "asks_taste_picked_first": counts.asks_taste_picked_first,
                    "completed_works": counts.completed_works,
                    "work_reopened": counts.work_reopened,
                    "grader_revisions": counts.grader_revisions,
                    "tool_calls": counts.tool_calls,
                    "tool_failures": counts.tool_failures,
                    "tool_retries_after_error": counts.tool_retries_after_error,
                    "fresh_input_tokens": counts.fresh_input_tokens,
                    "cache_read_tokens": counts.cache_read_tokens,
                    "output_tokens": counts.output_tokens,
                    "cache_eligible_turns": counts.cache_eligible_turns,
                    "cache_cliff_turns": counts.cache_cliff_turns,
                    "cold_rewrites": counts.cold_rewrites,
                    "guard_blocks": counts.guard_blocks,
                    "guard_false_blocks": counts.guard_false_blocks,
                    "chief_wakes": counts.chief_wakes,
                    "workers_done": counts.workers_done,
                    "chief_wakes_per_worker_done": kpis.chief_wakes_per_worker_done,
                    "cache_hit_ratio": kpis.cache_hit_ratio,
                }),
            )
        })
        .collect()
}

/// The same day's event from the same install keeps its id, so PostHog drops
/// a report sent again after its answer was lost.
fn event_id(install_id: &str, name: &str, day: i64, properties: &Value) -> String {
    let key = [
        &properties["agent"],
        &properties["model"],
        &properties["speed"],
    ]
    .map(|value| value.as_str().unwrap_or_default());
    let digest = Sha256::digest(format!("{install_id}|{name}|{day}|{}", key.join("|")));
    uuid::Builder::from_random_bytes(digest.first_chunk::<16>().copied().unwrap_or_default())
        .into_uuid()
        .to_string()
}

fn platform() -> Platform {
    let (distro, release) = os_release();
    Platform {
        os: std::env::consts::OS,
        os_version: release.or_else(super::host::os_version),
        distro,
        arch: std::env::consts::ARCH,
    }
}

#[cfg(target_os = "linux")]
fn os_release() -> (Option<String>, Option<String>) {
    let text = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    (
        os_release_field(&text, "ID"),
        os_release_field(&text, "VERSION_ID"),
    )
}

#[cfg(not(target_os = "linux"))]
fn os_release() -> (Option<String>, Option<String>) {
    (None, None)
}

#[cfg(target_os = "linux")]
fn os_release_field(text: &str, key: &str) -> Option<String> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .find(|(name, _)| name.trim() == key)
        .map(|(_, value)| value.trim().trim_matches(['"', '\'']).to_owned())
        .filter(|value| !value.is_empty())
}

fn client() -> reqwest::Result<&'static Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    crate::http::shared(&CLIENT, || crate::http::builder().timeout(REQUEST_TIMEOUT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_sent_once_the_person_opts_out() {
        for install in [Install::App, Install::Host] {
            assert_eq!(Sharing::of(install, false, true, true), Sharing::Off);
        }
    }

    #[test]
    fn a_missing_or_corrupt_record_starts_a_new_install() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("usage.json");

        let first = load_record(&path).unwrap();
        assert_eq!(load_record(&path).unwrap().install_id, first.install_id);

        std::fs::write(&path, b"not json").unwrap();
        let replaced = load_record(&path).unwrap();
        assert_ne!(replaced.install_id, first.install_id);
        assert_eq!(replaced.last_reported_day, None);
    }

    #[test]
    fn the_event_carries_only_the_install_id_a_hashed_account_and_build_details() {
        let platform = Platform {
            os: "linux",
            os_version: Some("24.04".into()),
            distro: Some("ubuntu".into()),
            arch: "x86_64",
        };
        let active = Active {
            install: Install::Host,
            version: "0.4.2",
            channel: BuildChannel::Nightly,
            account: Some("user-1"),
            staff: false,
        };
        let event = active_event("install-1", &active, &platform, None);

        assert_eq!(event["distinct_id"], "install-1");
        assert_eq!(event["event"], "app_active");
        let properties = event["properties"].as_object().unwrap();
        let mut keys: Vec<&str> = properties.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "$lib",
                "$process_person_profile",
                "arch",
                "distro",
                "install",
                "os",
                "os_version",
                "source",
                "staff",
                "update_channel",
                "user",
                "version"
            ]
        );
        assert_eq!(properties["$process_person_profile"], false);
        assert_eq!(properties["user"], account_hash("user-1"));
        assert!(!properties["user"].as_str().unwrap().contains("user-1"));
    }

    #[test]
    fn activity_day_reports_rotations_separately_from_compactions() {
        let platform = Platform {
            os: "macos",
            os_version: Some("15.0".into()),
            distro: None,
            arch: "aarch64",
        };
        let active = Active {
            install: Install::App,
            version: "0.6.8",
            channel: BuildChannel::Nightly,
            account: None,
            staff: false,
        };
        let mut day = ReportedDay {
            day: 20_400,
            ..ReportedDay::default()
        };
        day.model_use.compacted_by_agent = 2;
        day.model_use.compacted_by_person = 1;
        day.model_use.compacted_idle = 1;
        day.model_use.rotated_expired = 3;
        day.model_use.rotated_full = 4;
        day.model_use.rotated_other = 1;

        let events = activity_events("install-1", &active, &platform, &day, None);
        let props = &events[0]["properties"];
        assert_eq!(
            props["compactions"],
            json!({ "by_agent": 2, "by_person": 1, "idle": 1 })
        );
        assert_eq!(
            props["rotations"],
            json!({ "expired": 3, "full": 4, "other": 1 })
        );
    }

    #[test]
    fn activity_day_reports_chief_wakes_per_worker_done_and_cache_hit_ratio() {
        let platform = Platform {
            os: "macos",
            os_version: Some("15.0".into()),
            distro: None,
            arch: "aarch64",
        };
        let active = Active {
            install: Install::App,
            version: "0.6.8",
            channel: BuildChannel::Nightly,
            account: None,
            staff: false,
        };
        let mut day = ReportedDay {
            day: 20_402,
            ..ReportedDay::default()
        };
        day.calibration.insert(
            "antigravity".to_owned(),
            ReportedCalibration {
                fresh_input_tokens: 25_000,
                cache_read_tokens: 75_000,
                chief_wakes: 3,
                workers_done: 2,
                ..ReportedCalibration::default()
            },
        );
        day.calibration
            .insert("codex".to_owned(), ReportedCalibration::default());

        let events = activity_events("install-1", &active, &platform, &day, None);
        let ag = &events[0]["properties"]["calibration"]["antigravity"];
        assert_eq!(ag["chief_wakes"], 3);
        assert_eq!(ag["workers_done"], 2);
        assert!((ag["chief_wakes_per_worker_done"].as_f64().unwrap() - 1.5).abs() < 1e-9);
        assert!((ag["cache_hit_ratio"].as_f64().unwrap() - 0.75).abs() < 1e-9);

        let codex = &events[0]["properties"]["calibration"]["codex"];
        assert_eq!(codex["chief_wakes"], 0);
        assert_eq!(codex["workers_done"], 0);
        assert!(codex["chief_wakes_per_worker_done"].is_null());
        assert!(codex["cache_hit_ratio"].is_null());
    }
}
