//! Agent-assisted bug reporting: scrubbed diagnostics collection, unbypassable human approval
//! gate, and authenticated or PoW-protected submission to the Sikemux bug-reports endpoint.

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::accounts::protocol::{
    BugReportArea as ProtoBugReportArea, BugReportChallenge, BugReportPow, BugReportRequest,
    BugReportResponse, Channel as ProtoChannel,
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sikemux_calls::bug_reports::{
    BugDiagnosticsCounts, BugDiagnosticsSnapshot, BugFailedTool, BugReportArea,
    BugReportCancelParams, BugReportDiagnoseParams, BugReportPendingApproval,
    BugReportSubmitParams, BugReportSubmitResult, BugReportsPendingParams,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use tokio::sync::oneshot;

use crate::cli::protocol::HarnessRequest;
use crate::server::activity::{Activity, ActivityCore};
use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::chat_state::ChatParts;
use crate::server::part::Part;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
use crate::server::{Core, CoreError, CoreResult};

use super::bug_scrub::{ScrubAccumulator, ScrubContext};

const DEFAULT_APPROVAL_WAIT_MS: u64 = 50_000;
const MAX_APPROVAL_WAIT_MS: u64 = 55_000;
const MAX_CONSOLE_ERROR_LINES: usize = 50;
const LOG_TAIL_BYTES: u64 = 64 * 1024;
const MAX_RECENT_FAILED_TOOLS: usize = 12;
const MAX_TITLE_CHARS: usize = 120;
const MAX_BODY_CHARS: usize = 4_000;
const MAX_DIAGNOSTICS_CHARS: usize = 8_000;
const MAX_POW_DIFFICULTY: u32 = 28;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug)]
enum BugReportResolution {
    Submitted(BugReportSubmitResult),
    Cancelled { reason: Option<String> },
}

struct OpenBugApproval {
    view: BugReportPendingApproval,
    waiter: Option<oneshot::Sender<BugReportResolution>>,
}

#[derive(Default)]
struct BugReportState {
    pending: BTreeMap<String, OpenBugApproval>,
    recent_failed_tools: VecDeque<BugFailedTool>,
}

#[derive(Default)]
pub(crate) struct BugReports {
    state: Mutex<BugReportState>,
}

impl Part for BugReports {}

impl BugReports {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn has_open_for(&self, agent_id: &str) -> bool {
        self.state
            .locked()
            .pending
            .values()
            .any(|open| open.view.agent_id == agent_id)
    }

    pub(crate) fn waiting_for(&self, agent_id: &str) -> Option<(String, String, u64, usize)> {
        let state = self.state.locked();
        let all: Vec<(String, String, u64)> = state
            .pending
            .values()
            .filter(|open| open.view.agent_id == agent_id)
            .map(|open| {
                (
                    open.view.id.clone(),
                    format!("Approve bug report: {}", open.view.title),
                    open.view.created_at,
                )
            })
            .collect();
        let count = all.len();
        let (id, label, since) = all.into_iter().min_by_key(|(_, _, at)| *at)?;
        Some((id, label, since, count))
    }

    pub(crate) fn has_open_in_project(&self, project: &str) -> bool {
        self.state
            .locked()
            .pending
            .values()
            .any(|open| open.view.project == project)
    }

    pub(crate) fn all_waiting(&self) -> Vec<(String, String, String, Option<String>, u64)> {
        self.state
            .locked()
            .pending
            .values()
            .map(|open| {
                (
                    format!("bug-report:{}", open.view.id),
                    open.view.agent_id.clone(),
                    format!("Send bug report: {}", open.view.title),
                    Some(format!(
                        "{} ({} scrubbed)",
                        open.view.area.as_str(),
                        open.view.redactions_count
                    )),
                    open.view.created_at,
                )
            })
            .collect()
    }

    /// Records only the tool method and a coarse error category so runtime diagnostics carry zero
    /// raw error text, paths, or user data.
    pub(crate) fn record_tool_failure(&self, method: &str, error: &str) {
        let method = method.trim();
        if method.is_empty() || method.starts_with("bug.") {
            return;
        }
        let error_kind = classify_tool_error(error).to_owned();
        let mut state = self.state.locked();
        if state.recent_failed_tools.len() >= MAX_RECENT_FAILED_TOOLS {
            state.recent_failed_tools.pop_front();
        }
        state.recent_failed_tools.push_back(BugFailedTool {
            method: method.to_owned(),
            error_kind,
        });
    }

    fn recent_failed_tools(&self) -> Vec<BugFailedTool> {
        self.state
            .locked()
            .recent_failed_tools
            .iter()
            .cloned()
            .collect()
    }
}

fn classify_tool_error(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    if lower.contains("timeout") || lower.contains("timed out") {
        "timeout"
    } else if lower.contains("not signed in")
        || lower.contains("unauthorized")
        || lower.contains("auth")
        || lower.contains("401")
    {
        "auth"
    } else if lower.contains("permission")
        || lower.contains("denied")
        || lower.contains("refused")
        || lower.contains("forbidden")
    {
        "denied"
    } else if lower.contains("not found") || lower.contains("no such") || lower.contains("missing")
    {
        "not_found"
    } else if lower.contains("rate limit") || lower.contains("429") {
        "rate_limited"
    } else if lower.contains("unreachable")
        || lower.contains("connection")
        || lower.contains("network")
    {
        "network"
    } else if lower.contains("invalid") || lower.contains("must be") || lower.contains("required") {
        "invalid_input"
    } else {
        "failed"
    }
}

fn notify_wait_changed(core: &Core) {
    core.boards().wake.now();
    core.changed(What::Agents);
    core.changed(What::View);
    crate::server::finished::moved(core);
    crate::server::hosts::route::rows_moved(core);
}

fn shown_in(core: &Core, agent_id: &str, project: Option<&str>) -> Vec<String> {
    let mut desks = vec![agent_id.to_owned()];
    let open = core.workspaces().agent_ids();
    let workspace_leads = core.workspaces().agent_leads();
    let mut at = agent_id.to_owned();
    let mut seen = vec![at.clone()];
    while !crate::server::chief::is_chief(core, &at) {
        let next = core
            .names()
            .leads_of(&at)
            .into_iter()
            .next()
            .or_else(|| workspace_leads.get(&at).cloned())
            .or_else(|| core.hosts().team.get(&at)?.parent);
        let Some(lead) = next.filter(|lead| !seen.contains(lead)) else {
            break;
        };
        seen.push(lead.clone());
        at = lead;
    }
    if let Some(top) = seen.last().filter(|top| open.contains(*top)) {
        if !desks.contains(top) {
            desks.push(top.clone());
        }
    }
    let chief = crate::server::chief::chief_over(core, agent_id).or_else(|| {
        let folder = project?;
        crate::server::chief::chief_at(core, folder).filter(|chief| open.contains(chief))
    });
    if let Some(chief) = chief {
        if !desks.contains(&chief) {
            desks.push(chief);
        }
    }
    desks
}

fn active_harness_summary(core: &Core, agent_id: Option<&str>) -> Option<String> {
    let agent = agent_id
        .and_then(|id| core.workspaces().agent(id))
        .or_else(|| {
            core.running_agents()
                .into_iter()
                .find_map(|id| core.workspaces().agent(&id))
        })?;
    let provider = agent.provider.trim();
    if provider.is_empty() {
        return None;
    }
    let live_model = core
        .chats()
        .get(&agent.id)
        .and_then(|chat| chat.current_now().model)
        .or(agent.model);
    let summary = match live_model
        .as_deref()
        .and_then(sanitize_model_family)
        .filter(|m| !m.is_empty())
    {
        Some(family) => format!("{provider}/{family}"),
        None => provider.to_owned(),
    };
    Some(clip_chars(&summary, 64))
}

/// Keeps only the clean model family identifier (e.g. `claude-sonnet-4`, `gpt-5.4`, `gemini-4`),
/// dropping custom endpoint URLs or account-scoped prefixes.
fn sanitize_model_family(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains("://") || trimmed.contains('@') {
        return None;
    }
    let tail = trimmed.rsplit('/').next().unwrap_or(trimmed).trim();
    let clean: String = tail
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(48)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

fn os_label() -> String {
    let os = std::env::consts::OS;
    match super::host::os_version() {
        Some(ver) if !ver.trim().is_empty() => clip_chars(&format!("{os} {}", ver.trim()), 64),
        _ => os.to_owned(),
    }
}

fn read_tail_error_lines(path: &Path, limit: usize) -> Vec<String> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len > LOG_TAIL_BYTES {
        let _ = file.seek(SeekFrom::End(-(LOG_TAIL_BYTES as i64)));
    }
    let mut raw = Vec::new();
    if file.read_to_end(&mut raw).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&raw);
    let mut lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && is_error_or_warn_line(line))
        .map(|line| clip_chars(line, 300))
        .collect();
    if lines.len() > limit {
        lines.drain(..lines.len() - limit);
    }
    lines
}

fn is_error_or_warn_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("error")
        || lower.contains("warn")
        || lower.contains("panic")
        || lower.contains("failed")
        || lower.contains("fatal")
        || lower.contains("crash")
        || lower.contains("exception")
}

fn read_console_errors(previous_log: bool) -> Vec<String> {
    let Some(logs_dir) = sikemux_process::paths::logs_dir() else {
        return Vec::new();
    };
    let primary = if previous_log {
        logs_dir.join("app-previous.log")
    } else {
        logs_dir.join("app.log")
    };
    let mut lines = read_tail_error_lines(&primary, MAX_CONSOLE_ERROR_LINES);
    if lines.is_empty() && !previous_log {
        lines = read_tail_error_lines(&logs_dir.join("app-previous.log"), MAX_CONSOLE_ERROR_LINES);
    }
    lines
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutopsyCrash {
    #[serde(default)]
    process: String,
    #[serde(default)]
    captured_at_ms: u64,
    #[serde(default)]
    event_id: String,
    #[serde(default)]
    signal: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutopsyPanic {
    #[serde(default)]
    process: String,
    #[serde(default)]
    captured_at_ms: u64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    location: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutopsyHang {
    #[serde(default)]
    captured_at_ms: u64,
    #[serde(default)]
    watchdog: String,
    #[serde(default)]
    delay_ms: u64,
}

fn read_latest_crash_summary() -> (Option<String>, Option<String>) {
    let Some(autopsy_dir) = sikemux_process::paths::config_file("autopsy", "") else {
        return (None, None);
    };
    let Ok(entries) = std::fs::read_dir(&autopsy_dir) else {
        return (None, None);
    };

    let mut newest: Option<(u64, String, Option<String>)> = None;
    let mut consider = |at_ms: u64, summary: String, event_id: Option<String>| {
        if newest.as_ref().is_none_or(|(best, _, _)| at_ms >= *best) {
            newest = Some((at_ms, summary, event_id));
        }
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if path.is_file() && name.starts_with("crash-") && name.ends_with(".json") {
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(crash) = sikemux_base::json::from_slice::<AutopsyCrash>(&bytes) {
                    let proc_name = if crash.process.is_empty() {
                        "app"
                    } else {
                        &crash.process
                    };
                    let sig = if crash.signal.is_empty() {
                        "signal"
                    } else {
                        &crash.signal
                    };
                    let event_id = valid_sentry_event_id(&crash.event_id);
                    consider(
                        crash.captured_at_ms,
                        format!("crash ({proc_name}): {sig}"),
                        event_id,
                    );
                }
            }
        } else if path.is_file() && name.starts_with("panic-") && name.ends_with(".json") {
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(panic) = sikemux_base::json::from_slice::<AutopsyPanic>(&bytes) {
                    let proc_name = if panic.process.is_empty() {
                        "app"
                    } else {
                        &panic.process
                    };
                    let loc = panic_crate_site(&panic.location);
                    let msg = clip_chars(panic.message.trim(), 160);
                    let summary = if loc.is_empty() {
                        format!("panic ({proc_name}): {msg}")
                    } else {
                        format!("panic ({proc_name}) at {loc}: {msg}")
                    };
                    consider(panic.captured_at_ms, summary, None);
                }
            }
        } else if path.is_dir() && name.starts_with("hang-") {
            let report_path = path.join("report.json");
            if let Ok(bytes) = std::fs::read(&report_path) {
                if let Ok(hang) = sikemux_base::json::from_slice::<AutopsyHang>(&bytes) {
                    let wd = if hang.watchdog.is_empty() {
                        "ui"
                    } else {
                        &hang.watchdog
                    };
                    consider(
                        hang.captured_at_ms,
                        format!("hang ({wd}): stalled for {} ms", hang.delay_ms),
                        None,
                    );
                }
            }
        }
    }

    match newest {
        Some((_, summary, event_id)) => (Some(summary), event_id),
        None => (None, None),
    }
}

fn panic_crate_site(location: &str) -> String {
    let trimmed = location.trim();
    if let Some((folders, file)) = trimmed.rsplit_once("/src/") {
        let krate = folders.rsplit('/').next().unwrap_or(folders);
        return format!("{krate}/src/{file}");
    }
    if let Some((folders, file)) = trimmed.rsplit_once("\\src\\") {
        let krate = folders.rsplit('\\').next().unwrap_or(folders);
        return format!("{krate}/src/{file}");
    }
    String::new()
}

fn valid_sentry_event_id(raw: &str) -> Option<String> {
    let clean: String = raw.trim().chars().filter(|c| *c != '-').collect();
    if clean.len() == 32 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(clean.to_ascii_lowercase())
    } else {
        None
    }
}

/// Collects a pre-scrubbed diagnostic snapshot (safe for both the `bug.diagnose` agent tool and
/// the dead-agent direct modal fallback via `bugReportDiagnose`).
pub(crate) fn diagnose(core: &Core, params: BugReportDiagnoseParams) -> BugDiagnosticsSnapshot {
    let ctx = ScrubContext::gather(core, params.agent_id.as_deref(), None);
    diagnose_with_context(core, params, &ctx)
}

fn diagnose_with_context(
    core: &Core,
    params: BugReportDiagnoseParams,
    ctx: &ScrubContext,
) -> BugDiagnosticsSnapshot {
    let host = super::host::info();
    let mut acc = ScrubAccumulator::default();

    let console_errors: Vec<String> = read_console_errors(params.previous_log)
        .into_iter()
        .map(|line| acc.scrub(&line, ctx))
        .collect();

    let (raw_crash, sentry_event_id) = read_latest_crash_summary();
    let crash_summary = raw_crash.map(|s| acc.scrub(&s, ctx));
    let harness = active_harness_summary(core, params.agent_id.as_deref());

    let runtime_counts = BugDiagnosticsCounts {
        open_panes: core.layouts().open_pane_count(),
        active_agents: core.running_agents().len() as u32,
        recent_failed_tools: core.bug_reports().recent_failed_tools(),
    };

    BugDiagnosticsSnapshot {
        app_version: clip_chars(&host.version, 64),
        channel: host.channel.name().to_owned(),
        os: os_label(),
        arch: std::env::consts::ARCH.to_owned(),
        harness,
        console_errors,
        crash_summary,
        sentry_event_id,
        runtime_counts,
        redactions_count: acc.count(),
        redaction_categories: acc.categories(),
    }
}

fn scrub_snapshot(snapshot: &BugDiagnosticsSnapshot, ctx: &ScrubContext) -> BugDiagnosticsSnapshot {
    let mut acc = ScrubAccumulator::default();
    let console_errors = snapshot
        .console_errors
        .iter()
        .take(MAX_CONSOLE_ERROR_LINES)
        .map(|line| acc.scrub(line, ctx))
        .collect();
    let crash_summary = snapshot.crash_summary.as_deref().map(|s| acc.scrub(s, ctx));
    let harness = snapshot.harness.as_deref().map(|h| acc.scrub(h, ctx));
    let sentry_event_id = snapshot
        .sentry_event_id
        .as_deref()
        .and_then(valid_sentry_event_id);

    let mut cats = snapshot.redaction_categories.clone();
    for c in acc.categories() {
        if !cats.contains(&c) {
            cats.push(c);
        }
    }
    cats.sort();
    cats.dedup();

    BugDiagnosticsSnapshot {
        app_version: clip_chars(&snapshot.app_version, 64),
        channel: normalize_channel(&snapshot.channel).to_owned(),
        os: clip_chars(&acc.scrub(&snapshot.os, ctx), 64),
        arch: clip_chars(&snapshot.arch, 32),
        harness: harness.map(|h| clip_chars(&h, 64)),
        console_errors,
        crash_summary,
        sentry_event_id,
        runtime_counts: snapshot.runtime_counts.clone(),
        redactions_count: snapshot.redactions_count.saturating_add(acc.count()),
        redaction_categories: cats,
    }
}

fn normalize_channel(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stable" => "stable",
        "nightly" => "nightly",
        _ => "dev",
    }
}

/// Agent tool `bug.diagnose`: returns a pre-scrubbed diagnostic snapshot.
pub(crate) fn tool_diagnose(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let previous_log = request
        .params
        .get("previous")
        .or_else(|| request.params.get("previousLog"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let project = (!request.project.trim().is_empty()).then_some(request.project.as_str());
    let ctx = ScrubContext::gather(core, request.agent_id.as_deref(), project);
    let snapshot = diagnose_with_context(
        core,
        BugReportDiagnoseParams {
            agent_id: request.agent_id.clone(),
            previous_log,
        },
        &ctx,
    );
    serde_json::to_value(snapshot).map_err(|error| error.to_string())
}

/// Agent tool `bug.report`: scrubs locally and opens a 1-tap human approval card.
/// NEVER bypassed in YOLO (`PermissionMode::Bypass`) mode and NEVER makes any outbound network
/// request before explicit human approval via `bugReportSubmit`.
pub(crate) async fn tool_report(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or_else(|| "bug_report must be called by an agent".to_owned())?;
    let agent_name = core
        .names()
        .get(&agent_id)
        .map(|named| format!("@{}", named.name))
        .unwrap_or_else(|| agent_id.clone());

    let raw_title = request
        .params
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "bug_report requires a non-empty title".to_owned())?;
    let raw_body = request
        .params
        .get("body")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "bug_report requires a non-empty body".to_owned())?;
    let area = request
        .params
        .get("area")
        .and_then(Value::as_str)
        .map(BugReportArea::parse)
        .unwrap_or_default();
    let include_diagnostics = request
        .params
        .get("includeDiagnostics")
        .or_else(|| request.params.get("include_diagnostics"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let wait_ms = request
        .params
        .get("waitMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_APPROVAL_WAIT_MS)
        .min(MAX_APPROVAL_WAIT_MS);

    let project = (!request.project.trim().is_empty()).then_some(request.project.as_str());
    let ctx = ScrubContext::gather(core, Some(&agent_id), project);
    let mut acc = ScrubAccumulator::default();
    let title = clip_chars(&acc.scrub(raw_title, &ctx), MAX_TITLE_CHARS);
    let body = clip_chars(&acc.scrub(raw_body, &ctx), MAX_BODY_CHARS);

    let diagnostics = if include_diagnostics {
        Some(diagnose_with_context(
            core,
            BugReportDiagnoseParams {
                agent_id: Some(agent_id.clone()),
                previous_log: false,
            },
            &ctx,
        ))
    } else {
        None
    };

    let mut redactions_count = acc.count();
    let mut redaction_categories = acc.categories();
    if let Some(ref diag) = diagnostics {
        redactions_count = redactions_count.saturating_add(diag.redactions_count);
        for cat in &diag.redaction_categories {
            if !redaction_categories.contains(cat) {
                redaction_categories.push(cat.clone());
            }
        }
        redaction_categories.sort();
        redaction_categories.dedup();
    }

    let id = format!("bug_{}", uuid::Uuid::new_v4().simple());
    let (tx, mut rx) = oneshot::channel();
    let pending = BugReportPendingApproval {
        id: id.clone(),
        agent_id: agent_id.clone(),
        agent_name,
        project: request.project.clone(),
        title,
        body,
        area,
        include_diagnostics,
        diagnostics,
        redactions_count,
        redaction_categories: redaction_categories.clone(),
        created_at: epoch_ms(),
        shown_in: Vec::new(),
    };

    {
        let mut state = core.bug_reports().state.locked();
        state.pending.insert(
            id.clone(),
            OpenBugApproval {
                view: pending,
                waiter: Some(tx),
            },
        );
    }

    core.note_activity(&agent_id, Activity::NeedsYou);
    core.changed(What::Read(Topic::BugReports));
    notify_wait_changed(core);

    let resolved = if wait_ms == 0 {
        let mut state = core.bug_reports().state.locked();
        if let Some(open) = state.pending.get_mut(&id) {
            open.waiter = None;
        }
        None
    } else {
        match tokio::time::timeout(Duration::from_millis(wait_ms), &mut rx).await {
            Ok(res) => Some(res),
            Err(_) => {
                let still_open = {
                    let mut state = core.bug_reports().state.locked();
                    if let Some(open) = state.pending.get_mut(&id) {
                        open.waiter = None;
                        true
                    } else {
                        false
                    }
                };
                if still_open {
                    None
                } else {
                    Some(rx.await)
                }
            }
        }
    };

    match resolved {
        Some(Ok(BugReportResolution::Submitted(result))) => Ok(json!({
            "status": result.status,
            "issueNumber": result.issue_number,
            "issueUrl": result.issue_url,
            "deduplicated": result.deduplicated,
        })),
        Some(Ok(BugReportResolution::Cancelled { reason })) => Ok(json!({
            "status": "cancelled",
            "reason": reason,
        })),
        Some(Err(_)) => Ok(json!({
            "status": "cancelled",
        })),
        None => Ok(json!({
            "status": "awaiting_approval",
            "approvalId": id,
            "redactionsCount": redactions_count,
            "redactionCategories": redaction_categories,
            "note": "Waiting for the person to review and approve the bug report card. No network request has been made.",
        })),
    }
}

pub(crate) fn list_pending(
    core: &Core,
    params: BugReportsPendingParams,
) -> Vec<BugReportPendingApproval> {
    let items: Vec<BugReportPendingApproval> = {
        let state = core.bug_reports().state.locked();
        state
            .pending
            .values()
            .map(|open| open.view.clone())
            .collect()
    };
    items
        .into_iter()
        .map(|mut view| {
            let proj = (!view.project.is_empty()).then_some(view.project.as_str());
            view.shown_in = shown_in(core, &view.agent_id, proj);
            view
        })
        .filter(|view| {
            params
                .agent_id
                .as_deref()
                .is_none_or(|id| view.agent_id == id || view.shown_in.iter().any(|s| s == id))
        })
        .collect()
}

pub(crate) async fn cancel(core: &Arc<Core>, params: BugReportCancelParams) -> CoreResult<()> {
    let open = {
        let mut state = core.bug_reports().state.locked();
        state
            .pending
            .remove(&params.approval_id)
            .ok_or_else(|| CoreError::from("that bug report approval is no longer open"))?
    };
    let resolution = BugReportResolution::Cancelled {
        reason: params.reason.clone(),
    };
    let delivered_inline = open.waiter.is_some_and(|tx| tx.send(resolution).is_ok());
    core.changed(What::Read(Topic::BugReports));
    notify_wait_changed(core);
    if !delivered_inline {
        let why = params
            .reason
            .as_deref()
            .filter(|r| !r.trim().is_empty())
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        let note = format!(
            "The person cancelled the bug report '{}'{why}. Nothing was sent.",
            open.view.title
        );
        let _ = crate::server::messages::for_person_waiting(core, open.view.agent_id, note).await;
    }
    Ok(())
}

fn to_proto_area(area: BugReportArea) -> ProtoBugReportArea {
    match area {
        BugReportArea::Chat => ProtoBugReportArea::Chat,
        BugReportArea::Terminal => ProtoBugReportArea::Terminal,
        BugReportArea::Browser => ProtoBugReportArea::Browser,
        BugReportArea::Mobile => ProtoBugReportArea::Mobile,
        BugReportArea::Updates => ProtoBugReportArea::Updates,
        BugReportArea::Sync => ProtoBugReportArea::Sync,
        BugReportArea::Plugins => ProtoBugReportArea::Plugins,
        BugReportArea::Other => ProtoBugReportArea::Other,
    }
}

fn to_proto_channel(raw: &str) -> ProtoChannel {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stable" => ProtoChannel::Stable,
        "nightly" => ProtoChannel::Nightly,
        _ => ProtoChannel::Dev,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiErrorEnvelope {
    error: ApiErrorBody,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiErrorBody {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

pub(crate) async fn submit(
    core: &Arc<Core>,
    params: BugReportSubmitParams,
) -> CoreResult<BugReportSubmitResult> {
    let open = match params
        .approval_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(id) => {
            let mut state = core.bug_reports().state.locked();
            Some(
                state
                    .pending
                    .remove(id)
                    .ok_or_else(|| CoreError::from("that bug report approval is no longer open"))?,
            )
        }
        None => None,
    };

    let result = submit_inner(core, open.as_ref().map(|o| &o.view), params).await;
    match result {
        Ok(submitted) => {
            if let Some(open) = open {
                let delivered_inline = open.waiter.is_some_and(|tx| {
                    tx.send(BugReportResolution::Submitted(submitted.clone()))
                        .is_ok()
                });
                core.changed(What::Read(Topic::BugReports));
                notify_wait_changed(core);
                if !delivered_inline {
                    let note = format!(
                        "The person sent the bug report as issue #{} ({}).",
                        submitted.issue_number, submitted.issue_url
                    );
                    let _ =
                        crate::server::messages::for_person_waiting(core, open.view.agent_id, note)
                            .await;
                }
            }
            Ok(submitted)
        }
        Err(error) => {
            if let Some(open) = open {
                let mut state = core.bug_reports().state.locked();
                state.pending.entry(open.view.id.clone()).or_insert(open);
                drop(state);
                core.changed(What::Read(Topic::BugReports));
            }
            Err(error)
        }
    }
}

async fn submit_inner(
    core: &Arc<Core>,
    pending: Option<&BugReportPendingApproval>,
    params: BugReportSubmitParams,
) -> CoreResult<BugReportSubmitResult> {
    let raw_title = params
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| pending.map(|p| p.title.as_str()))
        .ok_or_else(|| CoreError::from("bug report title is required"))?;
    let raw_body = params
        .body
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| pending.map(|p| p.body.as_str()))
        .ok_or_else(|| CoreError::from("bug report body is required"))?;
    let area = params
        .area
        .or_else(|| pending.map(|p| p.area))
        .unwrap_or_default();
    let include_diagnostics = params
        .include_diagnostics
        .or_else(|| pending.map(|p| p.include_diagnostics))
        .unwrap_or(true);

    let credit_github_handle = match params
        .credit_github_handle
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(handle) => Some(validate_github_handle(handle)?),
        None => None,
    };

    let agent_id = pending.map(|p| p.agent_id.as_str());
    let project = pending
        .map(|p| p.project.as_str())
        .filter(|p| !p.trim().is_empty());
    let ctx = ScrubContext::gather(core, agent_id, project);

    // Always re-run the 3-layer local scrubber right before outbound submission (even if the user
    // edited the card or submitted directly via modal).
    let mut acc = ScrubAccumulator::default();
    let title = clip_chars(&acc.scrub(raw_title, &ctx), MAX_TITLE_CHARS);
    let body = clip_chars(&acc.scrub(raw_body, &ctx), MAX_BODY_CHARS);
    if title.is_empty() || body.is_empty() {
        return Err(CoreError::from("bug report title and body cannot be empty"));
    }

    let snapshot = if include_diagnostics {
        let base_diag = params
            .diagnostics
            .or_else(|| pending.and_then(|p| p.diagnostics.clone()))
            .unwrap_or_else(|| {
                diagnose_with_context(
                    core,
                    BugReportDiagnoseParams {
                        agent_id: agent_id.map(str::to_owned),
                        previous_log: false,
                    },
                    &ctx,
                )
            });
        Some(scrub_snapshot(&base_diag, &ctx))
    } else {
        None
    };

    let host = super::host::info();
    let channel = snapshot
        .as_ref()
        .map(|s| normalize_channel(&s.channel).to_owned())
        .unwrap_or_else(|| normalize_channel(host.channel.name()).to_owned());
    let os = snapshot
        .as_ref()
        .map(|s| s.os.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(os_label);
    let arch = snapshot
        .as_ref()
        .map(|s| s.arch.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| std::env::consts::ARCH.to_owned());
    let app_version = snapshot
        .as_ref()
        .map(|s| s.app_version.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| clip_chars(&host.version, 64));
    let harness = snapshot.as_ref().and_then(|s| s.harness.clone());
    let sentry_event_id = snapshot.as_ref().and_then(|s| s.sentry_event_id.clone());
    let diagnostics_str = snapshot
        .as_ref()
        .and_then(|s| sikemux_base::json::to_string_pretty(s).ok())
        .map(|s| clip_chars(&s, MAX_DIAGNOSTICS_CHARS));

    let dedupe_key = build_dedupe_key(pending.map(|p| p.id.as_str()), &title, area);

    let mut payload = BugReportRequest {
        title,
        body,
        area: Some(to_proto_area(area)),
        diagnostics: diagnostics_str,
        credit_github_handle,
        channel: Some(to_proto_channel(&channel)),
        os: Some(clip_chars(&os, 64)),
        arch: Some(clip_chars(&arch, 32)),
        app_version: Some(clip_chars(&app_version, 64)),
        harness: harness.map(|h| clip_chars(&h, 64)),
        sentry_event_id,
        dedupe_key: Some(dedupe_key),
        install_id: None,
        pow: None,
        turnstile_token: None,
    };

    let bug_server = core.servers().primary_for_cloud_only("bug_reports");
    let response = if bug_server.remote.signed_in_api().is_some() {
        let bytes = serde_json::to_vec(&payload).map_err(CoreError::from)?;
        crate::server::account::api::host_send_any_on(
            &bug_server,
            Method::POST,
            "/v1/bug-reports",
            Some(crate::server::account::api::Upload {
                bytes,
                content_type: "application/json".into(),
                headers: Vec::new(),
            }),
        )
        .await?
    } else {
        let base = accounts_api_base(core);
        let install_id =
            sanitize_install_id(&super::usage::install_id(core.config().data_dir.as_deref()));
        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        let client = crate::http::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|error| CoreError::from(error.to_string()))?;

        let challenge_url = format!("{}/v1/bug-reports/challenge", base.trim_end_matches('/'));
        let challenge_resp = client.post(&challenge_url).send().await.map_err(|error| {
            CoreError::unreachable(
                "could not reach Sikemux bug-reports challenge endpoint",
                &error,
            )
        })?;
        if !challenge_resp.status().is_success() {
            return Err(parse_api_error(challenge_resp).await);
        }
        let challenge: BugReportChallenge = challenge_resp.json().await.map_err(|error| {
            CoreError::from(format!("invalid bug-reports challenge response: {error}"))
        })?;
        let difficulty = u32::try_from(challenge.difficulty).map_err(|_| {
            CoreError::from(format!(
                "invalid bug-reports PoW difficulty {}",
                challenge.difficulty
            ))
        })?;

        let challenge_str = challenge.challenge.clone();
        let install_for_pow = install_id.clone();
        let nonce = sikemux_base::runtime::spawn_blocking(move || {
            solve_pow(&challenge_str, &install_for_pow, difficulty)
        })
        .await
        .map_err(|error| CoreError::from(error.to_string()))?
        .map_err(CoreError::from)?;

        payload.install_id = Some(install_id);
        payload.pow = Some(BugReportPow {
            challenge: challenge.challenge,
            nonce,
        });

        let submit_url = format!("{}/v1/bug-reports", base.trim_end_matches('/'));
        client
            .post(&submit_url)
            .json(&payload)
            .send()
            .await
            .map_err(|error| {
                CoreError::unreachable("could not reach Sikemux bug-reports endpoint", &error)
            })?
    };

    if !response.status().is_success() {
        return Err(parse_api_error(response).await);
    }

    let api_resp: BugReportResponse = response
        .json()
        .await
        .map_err(|error| CoreError::from(format!("invalid bug-reports response: {error}")))?;

    Ok(BugReportSubmitResult {
        status: "submitted".to_owned(),
        issue_number: api_resp.issue_number,
        issue_url: api_resp.issue_url,
        deduplicated: api_resp.deduplicated.unwrap_or(false),
    })
}

fn accounts_api_base(core: &Core) -> String {
    core.servers()
        .primary_for_cloud_only("bug_reports")
        .remote
        .inner
        .locked()
        .accounts_api
        .clone()
        .or_else(|| core.config().accounts_api.clone())
        .unwrap_or_else(crate::accounts::api_base)
}

async fn parse_api_error(response: reqwest::Response) -> CoreError {
    let status = response.status();
    let retry_after = crate::server::account::api::retry_after(&response);
    let body = response.text().await.unwrap_or_default();
    if let Ok(parsed) = sikemux_base::json::from_str::<ApiErrorEnvelope>(&body) {
        let mut msg = if parsed.error.message.trim().is_empty() {
            format!("bug report rejected ({status}: {})", parsed.error.code)
        } else {
            parsed.error.message
        };
        if let Some(wait) = retry_after {
            msg.push_str(&format!(" (retry after {}s)", wait.as_secs()));
        }
        return CoreError::from(msg);
    }
    CoreError::from(format!(
        "bug report failed ({status}): {}",
        clip_chars(body.trim(), 200)
    ))
}

fn validate_github_handle(raw: &str) -> CoreResult<String> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix('@').unwrap_or(trimmed);
    let valid_len = (1..=39).contains(&stripped.len());
    let valid_chars = stripped
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !stripped.starts_with('-')
        && !stripped.ends_with('-');
    if !valid_len || !valid_chars {
        return Err(CoreError::from(
            "GitHub handle must be 1 to 39 letters, digits, or hyphens (cannot start or end with a hyphen)",
        ));
    }
    Ok(trimmed.to_owned())
}

fn sanitize_install_id(raw: &str) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
        .take(128)
        .collect();
    if clean.len() >= 8 {
        clean
    } else {
        uuid::Uuid::new_v4().to_string()
    }
}

fn build_dedupe_key(approval_id: Option<&str>, title: &str, area: BugReportArea) -> String {
    if let Some(id) = approval_id {
        let clean: String = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
            .take(128)
            .collect();
        if clean.len() >= 8 {
            return clean;
        }
    }
    let digest = hex::encode(Sha256::digest(
        format!("{}|{}", area.as_str(), title).as_bytes(),
    ));
    let prefix = digest.get(..32).unwrap_or(digest.as_str());
    format!("bug:{prefix}")
}

/// Counts leading zero bits MSB-first across a 32-byte SHA-256 digest.
pub(crate) fn leading_zero_bits(digest: &[u8]) -> u32 {
    let mut bits = 0u32;
    for &byte in digest {
        if byte == 0 {
            bits += 8;
        } else {
            bits += byte.leading_zeros();
            break;
        }
    }
    bits
}

/// Solves `SHA-256(UTF-8("${challenge}:${installId}:${nonce}"))` with at least `difficulty`
/// leading zero bits.
pub(crate) fn solve_pow(
    challenge: &str,
    install_id: &str,
    difficulty: u32,
) -> Result<String, String> {
    if difficulty > MAX_POW_DIFFICULTY {
        return Err(format!(
            "bug-reports PoW difficulty {difficulty} exceeds local limit {MAX_POW_DIFFICULTY}"
        ));
    }
    let prefix = format!("{challenge}:{install_id}:");
    for counter in 0u64.. {
        let nonce = counter.to_string();
        let mut hasher = Sha256::new();
        hasher.update(prefix.as_bytes());
        hasher.update(nonce.as_bytes());
        let digest = hasher.finalize();
        if leading_zero_bits(&digest) >= difficulty {
            return Ok(nonce);
        }
    }
    Err("could not solve bug-reports PoW".to_owned())
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use sikemux_wire::protocol::{BuildIdentity, PermissionMode};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::server::ServerCore;

    #[test]
    fn pow_solver_matches_server_sha256_leading_zero_bits_formula() {
        let challenge = "chg_test_0123456789abcdef";
        let install_id = "inst-1234-5678-90ab";
        let difficulty = 12;
        let nonce = solve_pow(challenge, install_id, difficulty).expect("pow solves");
        let digest = Sha256::digest(format!("{challenge}:{install_id}:{nonce}").as_bytes());
        assert!(
            leading_zero_bits(&digest) >= difficulty,
            "expected >= {difficulty} leading zero bits, got {}",
            leading_zero_bits(&digest)
        );
    }

    #[tokio::test]
    async fn bug_report_never_bypasses_approval_gate_even_in_yolo_mode() {
        let dir = tempfile::tempdir().expect("temp dir");
        let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
        let project = dir.path().join("acme-secret-repo");
        std::fs::create_dir_all(&project).expect("project dir");

        // Start a local HTTP spy server that counts any outbound request.
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");
        core.servers()
            .primary_for_cloud_only("bug_reports_test")
            .remote
            .set_accounts_api(&base);

        let spy = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                hits_clone.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 16384];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let resp = if req.starts_with("POST /v1/bug-reports/challenge ") {
                    let body = json!({
                        "challenge": "test-challenge-token-12345",
                        "difficulty": 8,
                        "expiresAt": "2099-01-01T00:00:00Z"
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    // Verify scrubbed payload + PoW fields on actual submit.
                    let body_str = req.split("\r\n\r\n").nth(1).unwrap_or("");
                    let parsed: Value = serde_json::from_str(body_str).expect("valid json body");
                    assert!(
                        !body_str.contains("sk-proj-secret1234567890abcdef"),
                        "outbound body leaked secret: {body_str}"
                    );
                    assert!(
                        !body_str.contains("alice@private-corp.io"),
                        "outbound body leaked email: {body_str}"
                    );
                    assert!(
                        parsed["pow"]["challenge"].as_str() == Some("test-challenge-token-12345"),
                        "missing pow challenge: {parsed}"
                    );
                    let nonce = parsed["pow"]["nonce"].as_str().expect("pow nonce");
                    let install_id = parsed["installId"].as_str().expect("installId");
                    let digest = Sha256::digest(
                        format!("test-challenge-token-12345:{install_id}:{nonce}").as_bytes(),
                    );
                    assert!(leading_zero_bits(&digest) >= 8, "invalid pow proof");

                    let body = json!({
                        "issueNumber": 42,
                        "issueUrl": "https://github.com/nodelike/sikemux/issues/42",
                        "deduplicated": false
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 201 Created\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        // Register project + an agent explicitly configured with YOLO (`PermissionMode::Bypass`).
        use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
        let added = add_project(&core, AddProjectParams::at(project.clone()))
            .await
            .expect("add project");
        let project_str = project.to_string_lossy().into_owned();
        let params: crate::server::workspace::CreateAgentParams = serde_json::from_value(json!({
            "agent": {
                "provider": "claude",
                "project": added.id,
                "cwd": project_str,
                "title": "YOLO Agent",
                "name": "Yolo",
                "permissionMode": PermissionMode::Bypass
            }
        }))
        .expect("create agent params");
        let created =
            crate::server::workspace::create_agent(&core, params).expect("create yolo agent");
        let agent_id = created.id.clone();
        assert_eq!(
            core.workspaces().agent(&agent_id).unwrap().permission_mode,
            PermissionMode::Bypass
        );

        // Call bug.report with waitMs=0 so we inspect the pending gate immediately.
        let req = HarnessRequest {
            id: "req-bug-yolo".into(),
            project: project_str.clone(),
            agent_id: Some(agent_id.clone()),
            method: "bug.report".into(),
            params: json!({
                "title": "Crash with sk-proj-secret1234567890abcdef",
                "body": "Contact alice@private-corp.io when pane freezes",
                "area": "terminal",
                "includeDiagnostics": true,
                "waitMs": 0
            }),
        };
        let answer = tool_report(&core, &req).await.expect("tool_report ok");
        assert_eq!(answer["status"], json!("awaiting_approval"));
        let approval_id = answer["approvalId"]
            .as_str()
            .expect("approvalId")
            .to_owned();

        // ZERO network requests before explicit human approval, even in YOLO mode!
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "bug.report must never hit the network before explicit human approval"
        );
        assert!(core.bug_reports().has_open_for(&agent_id));

        let pending = list_pending(
            &core,
            BugReportsPendingParams {
                agent_id: Some(agent_id.clone()),
            },
        );
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, approval_id);
        assert!(!pending[0].title.contains("sk-proj-secret1234567890abcdef"));
        assert!(!pending[0].body.contains("alice@private-corp.io"));
        assert!(pending[0].redactions_count >= 2);

        // Explicit human approval triggers challenge + PoW + POST /v1/bug-reports.
        let submitted = submit(
            &core,
            BugReportSubmitParams {
                approval_id: Some(approval_id),
                ..Default::default()
            },
        )
        .await
        .expect("submit succeeds");
        assert_eq!(submitted.status, "submitted");
        assert_eq!(submitted.issue_number, 42);
        assert_eq!(
            submitted.issue_url,
            "https://github.com/nodelike/sikemux/issues/42"
        );
        assert!(!submitted.deduplicated);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "expected challenge + submit"
        );
        assert!(!core.bug_reports().has_open_for(&agent_id));

        spy.abort();
    }

    #[tokio::test]
    async fn bug_report_cancel_resolves_waiting_tool_call() {
        let dir = tempfile::tempdir().expect("temp dir");
        let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
        let req = HarnessRequest {
            id: "req-bug-cancel".into(),
            project: dir.path().to_string_lossy().into_owned(),
            agent_id: Some("agent-cancel-test".into()),
            method: "bug.report".into(),
            params: json!({
                "title": "Minor UI glitch",
                "body": "Border overlaps status pill",
                "includeDiagnostics": false,
                "waitMs": 10_000
            }),
        };

        let core_for_tool = core.clone();
        let tool_task = tokio::spawn(async move { tool_report(&core_for_tool, &req).await });

        let approval_id = loop {
            let pending = list_pending(&core, BugReportsPendingParams::default());
            if let Some(item) = pending.first() {
                break item.id.clone();
            }
            tokio::task::yield_now().await;
        };

        cancel(
            &core,
            BugReportCancelParams {
                approval_id,
                reason: Some("duplicate".into()),
            },
        )
        .await
        .expect("cancel ok");

        let answer = tool_task.await.expect("join").expect("tool_report ok");
        assert_eq!(answer["status"], json!("cancelled"));
        assert_eq!(answer["reason"], json!("duplicate"));
        assert!(!core.bug_reports().has_open_for("agent-cancel-test"));
    }
}
