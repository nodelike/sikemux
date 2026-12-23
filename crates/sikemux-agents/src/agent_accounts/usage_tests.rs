use super::{
    inactive_claude_usage, parse_claude_usage, parse_codex_usage_result, run, UsageResetAt,
    SUBSCRIPTION_EXPIRED, SUBSCRIPTION_PAST_DUE,
};
use crate::agent_accounts::claude_resets::SubscriptionState;
use std::path::Path;

const ERROR_DETAIL_LIMIT: usize = 240;

#[cfg(unix)]
mod shell {
    pub const PROGRAM: &str = "/bin/sh";
    pub const KEPT: &str = "HOME";
    pub const READ_KEPT: &str = "printf '%s' \"${HOME-unset}\"";
    pub const READ_ALL_THEN_DONE: &str = "cat >/dev/null; printf done";

    pub fn args(script: &str) -> Vec<&str> {
        vec!["-c", script]
    }

    pub fn fail_saying(detail: &str) -> String {
        format!("printf 'first\\nsecond {detail}' >&2; exit 7")
    }
}

#[cfg(windows)]
mod shell {
    pub const PROGRAM: &str = "cmd";
    pub const KEPT: &str = "COMPUTERNAME";
    pub const READ_KEPT: &str =
        "(if defined COMPUTERNAME (<nul set /p =%COMPUTERNAME%) else (<nul set /p =unset)) & exit /b 0";
    pub const READ_ALL_THEN_DONE: &str = "more >nul & (<nul set /p =done) & exit /b 0";

    pub fn args(script: &str) -> Vec<&str> {
        vec!["/D", "/S", "/C", script]
    }

    pub fn fail_saying(detail: &str) -> String {
        format!("(echo first& echo second {detail}) 1>&2 & exit /b 7")
    }
}

#[tokio::test]
async fn a_lookup_drops_the_removed_environment() {
    let program = Path::new(shell::PROGRAM);
    let read = shell::args(shell::READ_KEPT);
    let kept = run("test-agent", program, &read, "", None, &[])
        .await
        .unwrap();
    let dropped = run("test-agent", program, &read, "", None, &[shell::KEPT])
        .await
        .unwrap();
    assert_ne!(kept, "unset");
    assert_eq!(dropped, "unset");
}

#[tokio::test]
async fn a_lookup_ends_its_input_so_a_cli_reading_to_the_end_answers() {
    let answer = run(
        "test-agent",
        Path::new(shell::PROGRAM),
        &shell::args(shell::READ_ALL_THEN_DONE),
        "request\n",
        None,
        &[],
    )
    .await
    .unwrap();
    assert_eq!(answer, "done");
}

#[tokio::test]
async fn a_failed_lookup_says_why_in_bounded_words() {
    let long_detail = "x".repeat(ERROR_DETAIL_LIMIT * 2);
    let script = shell::fail_saying(&long_detail);
    let error = run(
        "test-agent",
        Path::new(shell::PROGRAM),
        &shell::args(&script),
        "",
        None,
        &[],
    )
    .await
    .unwrap_err();
    assert!(error.contains("first second "), "{error}");
    assert!(error.ends_with('…'), "{error}");
    assert!(error.chars().count() < long_detail.len(), "{error}");
}

#[test]
fn claude_usage_normalizes_plan_windows_and_model_scopes() {
    let usage = parse_claude_usage(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"test-usage","response":{"subscription_type":"max","rate_limits":{"five_hour":{"utilization":21.5,"resets_at":"2026-08-13T12:00:00Z"},"seven_day":{"utilization":64,"resets_at":"2026-08-18T09:30:00Z"},"seven_day_opus":null,"model_scoped":[{"display_name":"Fable","utilization":9,"resets_at":"2026-08-20T00:00:00Z"}]}}}}"#,
        "test-usage",
    )
    .unwrap();

    assert_eq!(usage.provider, "claude");
    assert_eq!(usage.plan.as_deref(), Some("max"));
    assert_eq!(
        usage
            .windows
            .iter()
            .map(|window| window.label.as_str())
            .collect::<Vec<_>>(),
        vec!["5h", "7d", "Fable · 7d"]
    );
    assert_eq!(usage.windows[0].used_percent, 21.5);
    assert_eq!(usage.windows[0].window_minutes, Some(300));
    assert_eq!(
        usage.windows[0].resets_at,
        Some(UsageResetAt::Iso("2026-08-13T12:00:00Z".to_string()))
    );
}

#[test]
fn claude_usage_explains_unavailable_limits_and_rejects_unknown_payloads() {
    let usage = parse_claude_usage(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{"subscription_type":null,"rate_limits_available":false,"rate_limits":null}}}"#,
        "usage",
    ).unwrap();
    assert!(usage.windows.is_empty());
    assert!(usage.unavailable_reason.unwrap().contains("API keys"));
    assert!(parse_claude_usage(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{}}}"#,
        "usage",
    ).is_none());
}

#[test]
fn claude_usage_is_no_reading_when_limits_apply_but_none_came_back() {
    assert!(parse_claude_usage(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{"subscription_type":"max","rate_limits_available":true,"rate_limits":null}}}"#,
        "usage",
    ).is_none());
}

#[test]
fn codex_usage_prefers_multi_bucket_data_and_preserves_named_limits() {
    let usage = parse_codex_usage_result(&serde_json::json!({
        "rateLimits": {
            "limitId": "stale",
            "planType": "free",
            "primary": { "usedPercent": 99, "windowDurationMins": 60, "resetsAt": 1 }
        },
        "rateLimitsByLimitId": {
            "codex_spark": {
                "limitId": "codex_spark",
                "limitName": "GPT-5.3-Codex-Spark",
                "planType": "pro",
                "primary": { "usedPercent": 3, "windowDurationMins": 10080, "resetsAt": 1787220418 }
            },
            "codex": {
                "limitId": "codex",
                "planType": "pro",
                "primary": { "usedPercent": 4, "windowDurationMins": 300, "resetsAt": 1786998646 },
                "secondary": { "usedPercent": 17, "windowDurationMins": 10080, "resetsAt": 1787157619 }
            }
        }
    }));

    assert_eq!(usage.provider, "codex");
    assert_eq!(usage.plan.as_deref(), Some("pro"));
    assert_eq!(
        usage
            .windows
            .iter()
            .map(|window| window.label.as_str())
            .collect::<Vec<_>>(),
        vec!["5h", "7d", "GPT-5.3-Codex-Spark · 7d"]
    );
    assert_eq!(usage.windows[1].used_percent, 17.0);
    assert_eq!(
        usage.windows[1].resets_at,
        Some(UsageResetAt::Unix(1787157619))
    );
}

#[test]
fn inactive_claude_usage_clears_tier_and_windows_and_ignores_transient_states() {
    let past_due = inactive_claude_usage(SubscriptionState::PastDue).expect("past due");
    assert!(past_due.is_subscription_inactive());
    assert!(past_due.tier.is_none());
    assert!(past_due.plan.is_none());
    assert!(past_due.windows.is_empty());
    assert_eq!(
        past_due.unavailable_reason.as_deref(),
        Some(SUBSCRIPTION_PAST_DUE)
    );

    let expired = inactive_claude_usage(SubscriptionState::Expired).expect("expired");
    assert!(expired.is_subscription_inactive());
    assert!(expired.tier.is_none());
    assert!(expired.windows.is_empty());
    assert_eq!(
        expired.unavailable_reason.as_deref(),
        Some(SUBSCRIPTION_EXPIRED)
    );

    assert!(inactive_claude_usage(SubscriptionState::Active).is_none());
    assert!(inactive_claude_usage(SubscriptionState::Unknown).is_none());
}
