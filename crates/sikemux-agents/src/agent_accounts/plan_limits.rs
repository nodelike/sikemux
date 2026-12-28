//! Plan limits of agents whose CLI keeps them to itself: Grok's and OpenCode Go's are
//! asked of the vendor's own usage endpoint with the sign-in their CLI saved. The token
//! is read afresh for each lookup and goes nowhere else. Antigravity's are printed by agy
//! itself, without its sign-in. A sign-in that has no plan, such as an API key,
//! has no limits rather than a failure.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;

use super::status::AgentStatus;
use super::usage::{Usage, UsageResetAt, UsageWindow};
use crate::agent_catalog::AgentKind;
use sikemux_process::user_environment::shell_var;

/// What a lookup answers when the account's sign-in has no plan limits to read.
pub const NO_LIMITS: &str = "This sign-in has no plan limits to read";

/// What a Grok lookup answers when the saved OIDC access token has expired.
pub const GROK_EXPIRED: &str = "Grok sign-in expired — run grok to refresh";

const SESSION: u64 = 300;
const WEEK: u64 = 7 * 24 * 60;
const MONTH: u64 = 30 * 24 * 60;

fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    crate::http::shared(&CLIENT, || {
        crate::http::builder().timeout(Duration::from_secs(10))
    })
    .map_err(|_| "Could not reach the usage service".to_owned())
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

enum AskOutcome {
    Body(Value),
    Unauthorized,
    NoLimits,
}

async fn ask(url: &str, token: &str) -> Result<AskOutcome, String> {
    let answer = client()?
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Could not reach the usage service".to_owned())?;
    match answer.status().as_u16() {
        401 => return Ok(AskOutcome::Unauthorized),
        403 | 404 => return Ok(AskOutcome::NoLimits),
        _ => {}
    }
    let answer = answer.error_for_status().map_err(|error| {
        format!(
            "The usage service said {}",
            error.status().unwrap_or_default()
        )
    })?;
    answer
        .json()
        .await
        .map(AskOutcome::Body)
        .map_err(|_| "The usage service's answer did not read".to_owned())
}

fn usage(provider: &str, windows: Vec<UsageWindow>) -> Usage {
    Usage {
        provider: provider.to_owned(),
        plan: None,
        tier: None,
        windows,
        unavailable_reason: None,
        resets: None,
        light: true,
    }
}

fn window(label: &str, minutes: u64, used: f64, resets_at: Option<&str>) -> UsageWindow {
    UsageWindow {
        label: label.to_owned(),
        scope: None,
        used_percent: used.clamp(0.0, 100.0),
        resets_at: resets_at.map(|at| UsageResetAt::Iso(at.to_owned())),
        window_minutes: Some(minutes),
    }
}

/// Settings that point Grok at another account or service, whose limits these are not.
const GROK_ELSEWHERE: &[&str] = &[
    "XAI_API_KEY",
    "GROK_AUTH",
    "GROK_AUTH_PATH",
    "GROK_CONFIG",
    "GROK_CONFIG_PATH",
    "GROK_LOCAL_AUTH",
    "GROK_AUTH_PROVIDER_COMMAND",
    "GROK_CLI_CHAT_PROXY_BASE_URL",
    "GROK_OIDC_ISSUER",
    "GROK_OAUTH2_ISSUER",
];
/// Where Grok keeps the sign-in to grok.com, among others it may keep.
const GROK_SIGN_INS: &[&str] = &[
    "https://auth.x.ai::b1a00492-073a-47ea-816f-4c329264a828",
    "https://accounts.x.ai/sign-in",
];

fn grok_points_elsewhere(home: &Path) -> bool {
    let points_elsewhere = |config: &str| {
        config.lines().any(|line| {
            let line = line.trim_start().trim_start_matches('[').trim_start();
            ["auth", "grok_com_config", "endpoints"]
                .iter()
                .any(|section| {
                    line.strip_prefix(section)
                        .is_some_and(|rest| rest.starts_with([']', '.', '=', ' ']))
                })
        })
    };
    let configs = ["config.toml", "managed_config.toml", "requirements.toml"];
    configs.iter().any(|name| {
        std::fs::read_to_string(home.join(name)).is_ok_and(|config| points_elsewhere(&config))
    })
}

fn grok_sign_in(home: &Path) -> Option<Value> {
    if grok_points_elsewhere(home) {
        return None;
    }
    let saved = read_json(&home.join("auth.json"))?;
    let sign_in = GROK_SIGN_INS.iter().find_map(|key| saved.get(*key))?;
    if sign_in.get("auth_mode").and_then(Value::as_str) == Some("api_key") {
        return None;
    }
    Some(sign_in.clone())
}

fn grok_token(home: &Path) -> Option<String> {
    let sign_in = grok_sign_in(home)?;
    let token = sign_in.get("key")?.as_str()?.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

fn grok_email_in(home: &Path) -> Option<String> {
    let sign_in = grok_sign_in(home)?;
    let email = sign_in.get("email")?.as_str()?.trim();
    if email.is_empty()
        || email.len() > 254
        || email
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let (local, domain) = email.split_once('@')?;
    (!local.is_empty() && !domain.is_empty() && !domain.contains('@') && domain.contains('.'))
        .then(|| email.to_owned())
}

fn grok_name_in(home: &Path) -> Option<String> {
    let sign_in = grok_sign_in(home)?;
    let name = sign_in.get("first_name")?.as_str()?.trim();
    (!name.is_empty() && name.len() <= 100 && !name.contains(char::is_control))
        .then(|| name.to_owned())
}

/// The name and email Grok recorded alongside its grok.com sign-in, if any.
pub fn grok_person(config_path: Option<&str>) -> (Option<String>, Option<String>) {
    if GROK_ELSEWHERE.iter().any(|name| shell_var(name).is_some()) {
        return (None, None);
    }
    let home = match config_path {
        Some(folder) => Some(sikemux_process::paths::account_dir(folder)),
        None => AgentKind::Grok.home_root(),
    };
    home.map_or((None, None), |home| {
        (grok_name_in(&home), grok_email_in(&home))
    })
}

const GROK_BILLING_URL: &str = "https://cli-chat-proxy.grok.com/v1/billing?format=credits";

async fn grok_at(url: &str, home: &Path) -> Result<Usage, String> {
    let token = grok_token(home).ok_or(NO_LIMITS)?;
    match ask(url, &token).await? {
        AskOutcome::Body(answer) => grok_usage(&answer).ok_or_else(|| NO_LIMITS.to_owned()),
        AskOutcome::Unauthorized => Err(GROK_EXPIRED.to_owned()),
        AskOutcome::NoLimits => Err(NO_LIMITS.to_owned()),
    }
}

/// Grok's allowance for its billing period, with the sign-in `grok login` saved.
pub async fn grok(config_path: Option<&str>) -> Result<Usage, String> {
    if GROK_ELSEWHERE.iter().any(|name| shell_var(name).is_some()) {
        return Err(NO_LIMITS.into());
    }
    let home = match config_path {
        Some(folder) => sikemux_process::paths::account_dir(folder),
        None => AgentKind::Grok.home_root().ok_or(NO_LIMITS)?,
    };
    grok_at(GROK_BILLING_URL, &home).await
}

fn grok_usage(answer: &Value) -> Option<Usage> {
    let config = answer.get("config")?;
    let used = config.get("creditUsagePercent")?.as_f64()?;
    let period = config.get("currentPeriod");
    let minutes = match period.and_then(|period| period.get("type")?.as_str()) {
        Some(kind) if kind.ends_with("WEEKLY") => WEEK,
        _ => MONTH,
    };
    let label = if minutes == WEEK { "7d" } else { "30d" };
    let resets = period.and_then(|period| period.get("end")?.as_str());
    Some(usage("grok", vec![window(label, minutes, used, resets)]))
}

fn opencode_go_key() -> Option<String> {
    let key = crate::sessions::opencode::saved_key("opencode-go")
        .or_else(|| shell_var("OPENCODE_API_KEY"))?;
    let key = key.trim();
    (!key.is_empty()).then(|| key.to_owned())
}

/// OpenCode Go's session, week and month, with the key OpenCode keeps for it.
pub async fn opencode() -> Result<Usage, String> {
    let key = opencode_go_key().ok_or(NO_LIMITS)?;
    let AskOutcome::Body(answer) = ask("https://opencode.ai/zen/go/v1/usage", &key).await? else {
        return Err(NO_LIMITS.to_owned());
    };
    opencode_usage(&answer).ok_or_else(|| NO_LIMITS.to_owned())
}

fn opencode_usage(answer: &Value) -> Option<Usage> {
    let usage_of = answer.get("usage")?;
    let read = |name: &str, label: &str, minutes: u64| {
        let window_of = usage_of.get(name)?;
        Some(window(
            label,
            minutes,
            window_of.get("percent")?.as_f64()?,
            window_of.get("resetsAt").and_then(Value::as_str),
        ))
    };
    let windows: Vec<UsageWindow> = [
        read("rolling", "5h", SESSION),
        read("weekly", "7d", WEEK),
        read("monthly", "30d", MONTH),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!windows.is_empty()).then(|| usage("opencode", windows))
}

/// Antigravity's five-hour and weekly limits per model group, as `agy -p /usage` prints them.
/// Signed out, agy's print mode opens Google's sign-in in the person's browser, so it runs
/// only once `agy models`, which never does, says agy is signed in.
pub async fn antigravity(program: &Path, config_path: Option<&str>) -> Result<Usage, String> {
    let signed_in = super::status::antigravity_sign_in(program, config_path, BTreeMap::new()).await;
    if !matches!(signed_in, AgentStatus::Ready { .. }) {
        return Err(super::usage::SIGNED_OUT.to_owned());
    }
    let mut command = super::cli("antigravity", program, config_path, BTreeMap::new());
    let question = super::antigravity::added(config_path)?
        .map(|account| account.question(&mut command))
        .transpose()?;
    let args = ["-p", "/usage", "--output-format", "json"];
    let printed = super::usage::ask("Antigravity", "usage lookup", command, &args, "").await?;
    if question.is_some_and(|question| !question.on_file_store()) {
        return Err(super::antigravity::WRONG_STORE.to_owned());
    }
    let answer: Value = serde_json::from_str(printed.trim())
        .map_err(|_| "Antigravity's usage did not read".to_owned())?;
    antigravity_usage(&answer).ok_or_else(|| NO_LIMITS.to_owned())
}

/// The first group is the plan's own, Gemini's; the others are named by the models they hold.
fn antigravity_usage(answer: &Value) -> Option<Usage> {
    let groups = answer.pointer("/command/data/groups")?.as_array()?;
    let mut windows = Vec::new();
    for (index, group) in groups.iter().enumerate() {
        let scope = (index > 0)
            .then(|| group.get("name")?.as_str())
            .flatten()
            .map(|name| name.trim_end_matches(" models").trim_end_matches(" Models"));
        for bucket in group
            .get("buckets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let (duration, minutes) = match bucket.get("window").and_then(Value::as_str) {
                Some("5h") => ("5h", SESSION),
                Some("weekly") => ("7d", WEEK),
                _ => continue,
            };
            let reset_time = bucket
                .get("reset_time")
                .and_then(Value::as_str)
                .filter(|reset| !reset.trim().is_empty());
            let left = match bucket.get("remaining_fraction").and_then(Value::as_f64) {
                Some(left) => left.clamp(0.0, 1.0),
                // Proto3/Go JSON encoders omit float zero; a bucket with a reset timer and no
                // remaining_fraction is exhausted rather than absent.
                None if reset_time.is_some() => 0.0,
                None => continue,
            };
            let label = match scope {
                Some(scope) => format!("{scope} · {duration}"),
                None => duration.to_owned(),
            };
            windows.push(UsageWindow {
                scope: scope.map(str::to_owned),
                ..window(&label, minutes, (1.0 - left) * 100.0, reset_time)
            });
        }
    }
    (!windows.is_empty()).then(|| Usage {
        light: false,
        ..usage("antigravity", windows)
    })
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A signed-out agy whose print mode leaves a mark where the real one opens a browser.
    #[tokio::test]
    async fn a_signed_out_antigravity_is_never_asked_in_print_mode() {
        let dir = tempfile::tempdir().expect("temp dir");
        let opened = dir.path().join("opened");
        let agy = dir.path().join("agy");
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = models ] && exit 1\ntouch '{}'\nexit 1\n",
            opened.display()
        );
        std::fs::write(&agy, script).expect("fake agy");
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).expect("mode");

        let read = antigravity(&agy, None).await;

        assert_eq!(read.err().as_deref(), Some(super::super::usage::SIGNED_OUT));
        assert!(!opened.exists(), "agy's print mode ran while signed out");
    }

    #[test]
    fn antigravity_usage_keeps_exhausted_third_party_buckets_when_remaining_fraction_omitted() {
        let payload = serde_json::json!({
            "command": {
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {
                                    "window": "weekly",
                                    "remaining_fraction": 0.84,
                                    "reset_time": "2026-12-28T02:26:18Z"
                                },
                                {
                                    "window": "5h",
                                    "remaining_fraction": 0.89,
                                    "reset_time": "2026-12-23T00:45:31Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {
                                    "window": "weekly",
                                    "reset_time": "2026-12-29T22:25:53Z"
                                },
                                {
                                    "window": "5h",
                                    "remaining_fraction": 0,
                                    "reset_time": "2026-12-23T03:25:53Z"
                                }
                            ]
                        }
                    ]
                }
            }
        });

        let parsed = antigravity_usage(&payload).expect("antigravity usage");
        let third_party: Vec<_> = parsed
            .windows
            .iter()
            .filter(|window| window.scope.as_deref() == Some("Claude and GPT"))
            .collect();
        assert_eq!(third_party.len(), 2);
        assert!(third_party
            .iter()
            .all(|window| window.used_percent == 100.0));
    }

    #[test]
    fn grok_email_reads_oidc_sign_in_and_ignores_api_key_or_custom_config() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            dir.path().join("auth.json"),
            serde_json::json!({
                "https://auth.x.ai::b1a00492-073a-47ea-816f-4c329264a828": {
                    "auth_mode": "oidc",
                    "email": "builder@example.com",
                    "first_name": "Sam",
                    "key": "synthetic-token"
                }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            grok_email_in(dir.path()).as_deref(),
            Some("builder@example.com")
        );
        assert_eq!(grok_name_in(dir.path()).as_deref(), Some("Sam"));

        // API-key mode must not report subscription email.
        std::fs::write(
            dir.path().join("auth.json"),
            serde_json::json!({
                "https://auth.x.ai::b1a00492-073a-47ea-816f-4c329264a828": {
                    "auth_mode": "api_key",
                    "email": "builder@example.com",
                    "key": "synthetic-key"
                }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(grok_email_in(dir.path()), None);

        // Custom endpoints override points Grok elsewhere.
        std::fs::write(
            dir.path().join("auth.json"),
            serde_json::json!({
                "https://auth.x.ai::b1a00492-073a-47ea-816f-4c329264a828": {
                    "auth_mode": "oidc",
                    "email": "builder@example.com",
                    "key": "synthetic-token"
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[endpoints]\nbase = \"x\"\n",
        )
        .unwrap();
        assert_eq!(grok_email_in(dir.path()), None);
    }

    #[tokio::test]
    async fn grok_http_401_reports_expired_session_not_no_limits() {
        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        async fn serve_once(status: &'static str, body: &'static str) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                if let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = socket.read(&mut buf).await;
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
            });
            format!("http://{addr}/v1/billing?format=credits")
        }

        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            dir.path().join("auth.json"),
            serde_json::json!({
                "https://auth.x.ai::b1a00492-073a-47ea-816f-4c329264a828": {
                    "auth_mode": "oidc",
                    "email": "builder@example.com",
                    "key": "expired-oidc-token"
                }
            })
            .to_string(),
        )
        .unwrap();

        let url_401 = serve_once(
            "401 Unauthorized",
            r#"{"error":"Invalid or expired credentials"}"#,
        )
        .await;
        let err = grok_at(&url_401, dir.path()).await.unwrap_err();
        assert_eq!(err, GROK_EXPIRED);
        assert_ne!(err, NO_LIMITS);

        let url_404 = serve_once("404 Not Found", r#"{"error":"not found"}"#).await;
        assert_eq!(grok_at(&url_404, dir.path()).await.unwrap_err(), NO_LIMITS);

        let url_200 = serve_once(
            "200 OK",
            r#"{"config":{"creditUsagePercent":25.0,"currentPeriod":{"type":"PERIOD_WEEKLY","end":"2026-12-30T00:00:00Z"}}}"#,
        )
        .await;
        let ok = grok_at(&url_200, dir.path()).await.unwrap();
        assert_eq!(ok.provider, "grok");
        assert_eq!(ok.windows.len(), 1);
        assert_eq!(ok.windows[0].used_percent, 25.0);
    }
}
