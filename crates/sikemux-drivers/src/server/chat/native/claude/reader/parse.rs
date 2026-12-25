use serde_json::{json, Map, Value};
use sikemux_fold::UpdateKind;
use sikemux_view::chat::StopReason;

use crate::acp::failure::{sounds_offline, Failure, FailureKind};

use super::super::super::super::cap;
use super::super::super::super::reset::{month_day, twelve_hour, WallClock, Zone};
use super::super::super::json::{self, text};
use super::super::failure;
use super::super::messages::TurnResult;

/// Slash commands that only apply in Claude Code's own terminal.
const TERMINAL_COMMANDS: [&str; 8] = [
    "clear",
    "cost",
    "keybindings-help",
    "login",
    "logout",
    "output-style:new",
    "release-notes",
    "todos",
];

pub(super) fn tool_refused(reason: &str) -> Value {
    json!({
        "continue": true,
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        },
    })
}

pub(super) fn usage_total(usage: &Value) -> Option<u64> {
    let field = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    usage.is_object().then(|| {
        field("input_tokens")
            + field("output_tokens")
            + field("cache_read_input_tokens")
            + field("cache_creation_input_tokens")
    })
}

pub(crate) fn available_commands(commands: &Value) -> Value {
    let commands: Vec<Value> = commands
        .as_array()
        .map(|commands| {
            commands
                .iter()
                .filter_map(|command| {
                    let name = text(command, "name")?;
                    if TERMINAL_COMMANDS.contains(&name) {
                        return None;
                    }
                    let name = match name.strip_suffix(" (MCP)") {
                        Some(name) => format!("mcp:{name}"),
                        None => name.to_owned(),
                    };
                    let hint = match command.get("argumentHint") {
                        Some(Value::String(hint)) if !hint.is_empty() => Some(hint.clone()),
                        Some(Value::Array(parts)) if !parts.is_empty() => Some(
                            parts
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(" "),
                        ),
                        _ => None,
                    };
                    Some(json!({
                        "name": name,
                        "description": command.get("description").and_then(Value::as_str).unwrap_or_default(),
                        "input": hint.map(|hint| json!({ "hint": hint })),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "sessionUpdate": UpdateKind::AvailableCommandsUpdate, "availableCommands": commands })
}

pub(super) fn failure_of(message: &Value) -> Option<Failure> {
    let inner = message.get("message")?;
    let said = json::joined_text(inner.get("content").filter(|content| content.is_array()));
    let synthetic = failure::is_synthetic(inner);
    let title = |fallback: &str| {
        if said.trim().is_empty() {
            fallback.to_owned()
        } else {
            said.trim().to_owned()
        }
    };
    if synthetic && failure::asks_sign_in(&said) {
        return Some(Failure::sign_in(title("Sign in to continue using Claude.")));
    }
    if synthetic && failure::out_of_usage(&said) {
        return Some(Failure {
            kind: FailureKind::Limit,
            title: title("The Claude account has no available quota."),
            details: None,
            resets_at: limit_resets_at(message, &said),
            verify_at: None,
        });
    }
    if synthetic && sounds_offline(&said) {
        return Some(Failure::lost_connection(said.trim().to_owned()));
    }
    let error = text(message, "error")?;
    let kind = match error {
        _ if failure::says_unpaid(&said) => FailureKind::Payment,
        "authentication_failed" => FailureKind::SignIn,
        "oauth_org_not_allowed" => FailureKind::Payment,
        "billing_error" | "account_on_hold" | "rate_limit" => FailureKind::Limit,
        _ => FailureKind::Other,
    };
    let title = title("The model provider reported an error.");
    if kind == FailureKind::Other && sounds_offline(&title) {
        return Some(Failure::lost_connection(title));
    }
    Some(Failure {
        kind,
        title,
        details: None,
        resets_at: (kind == FailureKind::Limit)
            .then(|| limit_resets_at(message, &said))
            .flatten(),
        verify_at: None,
    })
}

fn limit_resets_at(message: &Value, said: &str) -> Option<u64> {
    let Some(limit) = message.pointer("/api_error_params/rate_limit_info") else {
        return resets_in_text(said);
    };
    let rejected = |status, at| {
        (text(limit, status) == Some("rejected"))
            .then(|| limit.get(at)?.as_u64())
            .flatten()
    };
    let seconds = [
        rejected("status", "resetsAt"),
        rejected("overageStatus", "overageResetsAt"),
    ];
    seconds.into_iter().flatten().min()?.checked_mul(1000)
}

/// Parses reset time from limit text (Unix seconds after `|` or a wall-clock phrase).
fn resets_in_text(said: &str) -> Option<u64> {
    let epoch = said.trim().rsplit_once('|');
    if let Some(seconds) = epoch.and_then(|(_, seconds)| seconds.parse::<u64>().ok()) {
        return seconds.checked_mul(1000);
    }
    let (_, rest) = said.split_once("resets ")?;
    let rest = rest.strip_prefix("at ").unwrap_or(rest);
    let end = ["am", "pm"]
        .iter()
        .filter_map(|half| rest.find(half))
        .min()?
        + 2;
    let (stamp, after) = rest.split_at(end);
    let zone = match after
        .strip_prefix(" (")
        .and_then(|after| after.split_once(')'))
    {
        None => Zone::Host,
        Some(("UTC", _)) => Zone::Utc,
        Some((zone, _)) if host_zone().as_deref() == Some(zone) => Zone::Host,
        Some(_) => return None,
    };
    let mut parts: Vec<&str> = stamp.split(", ").collect();
    let clock = parts.pop()?;
    let (clock, pm) = match clock.strip_suffix("pm") {
        Some(clock) => (clock, true),
        None => (clock.strip_suffix("am")?, false),
    };
    let (hour, minute) = twelve_hour(clock, pm)?;
    let date = match parts.as_slice() {
        [] => None,
        [day] | [day, _] => {
            let (month, day) = month_day(day)?;
            let year = match parts.get(1) {
                Some(year) => Some(year.parse::<i32>().ok()?),
                None => None,
            };
            Some((year, month, day))
        }
        _ => return None,
    };
    WallClock {
        zone,
        date,
        hour,
        minute,
    }
    .unix_ms()
}

fn host_zone() -> Option<String> {
    if let Ok(zone) = std::env::var("TZ") {
        return Some(zone.trim_start_matches(':').to_owned());
    }
    let link = std::fs::read_link("/etc/localtime").ok()?;
    Some(link.to_str()?.split_once("zoneinfo/")?.1.to_owned())
}

pub(super) fn stop_reason(result: &TurnResult) -> StopReason {
    match (result.stop_reason.as_deref(), result.subtype.as_deref()) {
        (Some("refusal"), _) => StopReason::Refusal,
        (Some("max_tokens"), _) => StopReason::MaxTokens,
        (
            _,
            Some(
                "error_max_turns" | "error_max_budget_usd" | "error_max_structured_output_retries",
            ),
        ) => StopReason::MaxTurnRequests,
        _ => StopReason::EndTurn,
    }
}

pub(super) fn local_output(content: &str) -> Option<String> {
    if !content.contains("<local-command-stdout>") {
        return None;
    }
    let output = content
        .replace("<local-command-stdout>", "")
        .replace("</local-command-stdout>", "");
    let output = output.trim();
    (!output.is_empty()).then(|| output.to_owned())
}

pub(super) fn workflow_agents(progress: &[Value]) -> Value {
    let mut agents: Vec<&Value> = progress
        .iter()
        .filter(|entry| text(entry, "type") == Some("workflow_agent"))
        .collect();
    agents.sort_by_key(|agent| agent.get("index").and_then(Value::as_u64));
    let agents = agents
        .into_iter()
        .map(|agent| {
            let state = match text(agent, "state") {
                Some("done") => "completed",
                Some("error") => "failed",
                _ if agent.get("startedAt").is_some_and(|at| !at.is_null()) => "running",
                Some("progress") => "running",
                _ => "queued",
            };
            let mut shown = Map::new();
            shown.insert("index".to_owned(), json!(agent.get("index")));
            shown.insert(
                "label".to_owned(),
                json!(text(agent, "label").unwrap_or("agent")),
            );
            shown.insert("state".to_owned(), json!(state));
            for (from, to) in [
                ("phaseTitle", "phase"),
                ("lastToolSummary", "activity"),
                ("error", "error"),
            ] {
                if let Some(value) = text(agent, from) {
                    shown.insert(to.to_owned(), json!(value));
                }
            }
            if !shown.contains_key("activity") {
                if let Some(tool) = text(agent, "lastToolName") {
                    shown.insert("activity".to_owned(), json!(tool));
                }
            }
            for key in ["tokens", "toolCalls"] {
                if let Some(count) = agent.get(key).and_then(Value::as_u64) {
                    shown.insert(key.to_owned(), json!(count));
                }
            }
            Value::Object(shown)
        })
        .collect();
    Value::Array(agents)
}

pub(super) fn task_type(kind: Option<&str>) -> String {
    match kind {
        Some("local_bash") => "shell".into(),
        Some("local_workflow") => "workflow".into(),
        Some("monitor_mcp" | "monitor_ws") => "monitor".into(),
        Some(other) => other.into(),
        None => "task".into(),
    }
}

pub(super) fn default_window() -> u64 {
    cap::CLAUDE_WINDOW
}
