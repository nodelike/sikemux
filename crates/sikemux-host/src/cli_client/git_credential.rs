//! Git credential helper (`sikemux git-credential` / `git-credential-sikemux`).
//!
//! Speaks the standard Git credential helper protocol on stdin/stdout, fetching short-lived,
//! repo-scoped tokens from `POST /ee/v1/orgs/:orgId/projects/:projectId/git-token` (either
//! through the local Sikemux core RPC `org_catalog.git_token` or directly via HTTP in
//! headless Org Shed / token-authenticated environments). Tokens are never logged to stderr.

use std::env;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use sikemux_client::client::CoreClient;
use sikemux_core::server::host_mode::ShedEnrollmentConfig;
use sikemux_core::server::org_catalog::shed_auth::{
    load_ed25519_keypair_from_file, parse_ed25519_keypair, parse_shed_ticket_json,
    sign_shed_request_with_keypair, Ed25519KeyPair, ShedAuthHeaders,
};
use sikemux_core::server::org_catalog::{
    format_credential_output, parse_credential_input, parse_proxy_url_target,
};

const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Get,
    Store,
    Erase,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ParsedArgs {
    action: Option<Action>,
    org_id: Option<String>,
    project_id: Option<String>,
    repo_alias: Option<String>,
    repo_id: Option<String>,
    delivery_path: Option<String>,
    device_id: Option<String>,
    socket: Option<PathBuf>,
    api_url: Option<String>,
}

/// Returns true when this binary was invoked via a `git-credential-sikemux` symlink/name.
pub fn is_git_credential_argv0(argv0: Option<&OsStr>) -> bool {
    let Some(argv0) = argv0 else {
        return false;
    };
    let Some(stem) = Path::new(argv0).file_name().and_then(OsStr::to_str) else {
        return false;
    };
    matches!(
        stem,
        "git-credential-sikemux" | "git-credential-sikemux.exe"
    )
}

/// Direct entrypoint when invoked as `git-credential-sikemux <args...>`.
pub fn run_if_git_credential_helper() -> Option<i32> {
    let argv0 = env::args_os().next();
    if !is_git_credential_argv0(argv0.as_deref()) {
        return None;
    }
    let args: Vec<String> = env::args().skip(1).collect();
    Some(match git_credential(&args) {
        Ok(code) => code,
        Err(message) => {
            sikemux_hostkit::errln!("git-credential-sikemux: {message}");
            1
        }
    })
}

pub(super) fn git_credential(args: &[String]) -> Result<i32, String> {
    let parsed = parse_args(args)?;
    let action = parsed.action.unwrap_or(Action::Get);
    match action {
        Action::Store | Action::Erase => {
            // Short-lived tokens are never persisted to disk.
            Ok(0)
        }
        Action::Get => run_get(parsed),
    }
}

fn next_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn parse_args(args: &[String]) -> Result<ParsedArgs, String> {
    let mut out = ParsedArgs::default();
    let mut idx = 0;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "get" => out.action = Some(Action::Get),
            "store" => out.action = Some(Action::Store),
            "erase" => out.action = Some(Action::Erase),
            "--org" | "--org-id" => out.org_id = Some(next_value(args, &mut idx, arg)?),
            "--project" | "--project-id" => {
                out.project_id = Some(next_value(args, &mut idx, arg)?);
            }
            "--repo" | "--repo-alias" => out.repo_alias = Some(next_value(args, &mut idx, arg)?),
            "--repo-id" => out.repo_id = Some(next_value(args, &mut idx, arg)?),
            "--delivery-path" => {
                let value = next_value(args, &mut idx, arg)?;
                match value.as_str() {
                    "local" | "shed" => out.delivery_path = Some(value),
                    other => {
                        return Err(format!(
                            "invalid --delivery-path {other:?}; expected local or shed"
                        ))
                    }
                }
            }
            "--device-id" => out.device_id = Some(next_value(args, &mut idx, arg)?),
            "--socket" => out.socket = Some(PathBuf::from(next_value(args, &mut idx, arg)?)),
            "--api-url" => out.api_url = Some(next_value(args, &mut idx, arg)?),
            other => {
                let help = "try `sikemux help git-credential`";
                return Err(format!(
                    "unknown argument for git-credential: {other} ({help})"
                ));
            }
        }
        idx += 1;
    }
    Ok(out)
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn resolve_target(
    parsed: &ParsedArgs,
    stdin_text: &str,
) -> Result<(String, String, Option<String>, Option<String>), String> {
    let input = parse_credential_input(stdin_text);
    let proxy = parse_proxy_url_target(&input);

    let org_id = parsed
        .org_id
        .clone()
        .or_else(|| non_empty_env("SIKEMUX_GIT_ORG_ID"))
        .or_else(|| proxy.as_ref().map(|target| target.org_id.clone()))
        .ok_or_else(|| {
            "missing org id; pass --org <ORG_ID> or use a Sikemux Smart-HTTP proxy URL".to_owned()
        })?;
    let project_id = parsed
        .project_id
        .clone()
        .or_else(|| non_empty_env("SIKEMUX_GIT_PROJECT_ID"))
        .or_else(|| proxy.as_ref().map(|target| target.project_id.clone()))
        .ok_or_else(|| {
            "missing project id; pass --project <PROJECT_ID> or use a Sikemux Smart-HTTP proxy URL"
                .to_owned()
        })?;
    let repo_alias = parsed
        .repo_alias
        .clone()
        .or_else(|| non_empty_env("SIKEMUX_GIT_REPO_ALIAS"));
    let repo_id = parsed
        .repo_id
        .clone()
        .or_else(|| non_empty_env("SIKEMUX_GIT_REPO_ID"))
        .or_else(|| proxy.map(|target| target.repo_id));

    Ok((org_id, project_id, repo_alias, repo_id))
}

fn run_get(parsed: ParsedArgs) -> Result<i32, String> {
    let mut stdin_text = String::new();
    io::stdin()
        .read_to_string(&mut stdin_text)
        .map_err(|error| format!("failed to read git credential request from stdin: {error}"))?;

    let (org_id, project_id, repo_alias, repo_id) = resolve_target(&parsed, &stdin_text)?;
    let delivery_path = parsed
        .delivery_path
        .clone()
        .or_else(|| non_empty_env("SIKEMUX_GIT_DELIVERY_PATH"))
        .unwrap_or_else(|| "local".to_owned());
    let device_id = parsed
        .device_id
        .clone()
        .or_else(|| non_empty_env("SIKEMUX_DEVICE_ID"));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;

    let answer = runtime.block_on(fetch_git_token(
        &parsed,
        &org_id,
        &project_id,
        repo_alias.as_deref(),
        repo_id.as_deref(),
        &delivery_path,
        device_id.as_deref(),
    ))?;

    let resolved_path = answer
        .get("deliveryPath")
        .and_then(Value::as_str)
        .unwrap_or("");
    let token = answer
        .get("token")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());

    // In Bitbucket Cloud OAuth 3LO mode the broker intentionally returns no token so
    // Git falls back to the user's own OAuth credential helper.
    if resolved_path == "local_oauth_3lo" && token.is_none() {
        return Ok(0);
    }

    let password =
        token.ok_or_else(|| "git token broker returned no credential token".to_owned())?;
    let username = answer
        .get("username")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("x-access-token");
    let expires_at = answer.get("expiresAt").and_then(Value::as_str);

    let formatted = format_credential_output(username, password, expires_at)?;
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(formatted.as_bytes())
        .map_err(|error| format!("failed to write git credential output: {error}"))?;
    stdout
        .flush()
        .map_err(|error| format!("failed to flush git credential output: {error}"))?;
    Ok(0)
}

fn default_shed_data_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("SIKEMUX_SHED_DATA_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    if let Some(base) = sikemux_process::paths::data_dir() {
        return Some(base.join("sikemux-shed"));
    }
    sikemux_process::paths::home().map(|home| home.join(".sikemux-shed"))
}

fn is_shed_caller(delivery_path: &str) -> bool {
    delivery_path == "shed"
        || non_empty_env("SIKEMUX_SHED_ID").is_some()
        || non_empty_env("SIKEMUX_SHED_TICKET").is_some()
        || non_empty_env("SIKEMUX_SHED_PRIVATE_KEY").is_some()
        || non_empty_env("SIKEMUX_SHED_KEY_FILE").is_some()
}

struct PreparedShedRequest {
    endpoint: String,
    body_bytes: Vec<u8>,
    headers: ShedAuthHeaders,
}

#[allow(clippy::too_many_arguments)]
fn build_shed_git_token_request(
    api_url: &str,
    shed_id: &str,
    private_key: &Ed25519KeyPair,
    shed_ticket: Value,
    org_id: &str,
    project_id: &str,
    repo_alias: Option<&str>,
    repo_id: Option<&str>,
    device_id: Option<&str>,
    timestamp_secs: u64,
) -> Result<PreparedShedRequest, String> {
    if !shed_ticket.is_object() {
        return Err("shedTicket must be a JSON object".to_owned());
    }
    let base = api_url.trim().trim_end_matches('/');
    let endpoint = format!("{base}/ee/v1/orgs/{org_id}/projects/{project_id}/git-token");
    let parsed_url = url::Url::parse(&endpoint)
        .map_err(|error| format!("invalid git token API URL {endpoint:?}: {error}"))?;

    let mut body = serde_json::Map::new();
    body.insert("deliveryPath".into(), json!("shed"));
    body.insert("shedTicket".into(), shed_ticket);
    if let Some(alias) = repo_alias {
        body.insert("repoAlias".into(), json!(alias));
    }
    if let Some(id) = repo_id {
        body.insert("repoId".into(), json!(id));
    }
    if let Some(device) = device_id {
        body.insert("deviceId".into(), json!(device));
        body.insert("hostKey".into(), json!(device));
    }

    let body_bytes = serde_json::to_vec(&Value::Object(body))
        .map_err(|error| format!("failed to encode git token request body: {error}"))?;
    let headers = sign_shed_request_with_keypair(
        shed_id,
        private_key,
        "POST",
        parsed_url.path(),
        timestamp_secs,
        &body_bytes,
    )?;

    Ok(PreparedShedRequest {
        endpoint,
        body_bytes,
        headers,
    })
}

async fn fetch_git_token(
    parsed: &ParsedArgs,
    org_id: &str,
    project_id: &str,
    repo_alias: Option<&str>,
    repo_id: Option<&str>,
    delivery_path: &str,
    device_id: Option<&str>,
) -> Result<Value, String> {
    if is_shed_caller(delivery_path) {
        return fetch_via_shed_http(parsed, org_id, project_id, repo_alias, repo_id, device_id)
            .await;
    }

    let direct_token = non_empty_env("SIKEMUX_AUTH_TOKEN");
    let direct_api = parsed
        .api_url
        .clone()
        .or_else(|| non_empty_env("SIKEMUX_API_URL"));

    if let (Some(bearer), Some(api_url)) = (direct_token, direct_api) {
        return fetch_via_bearer_http(
            &api_url,
            &bearer,
            org_id,
            project_id,
            repo_alias,
            repo_id,
            delivery_path,
            device_id,
        )
        .await;
    }

    let socket = match parsed.socket.clone() {
        Some(path) => path,
        None => match non_empty_env("SIKEMUX_SOCKET") {
            Some(path) => PathBuf::from(path),
            None => sikemux_core::default_socket_path()
                .ok_or_else(|| "home directory is unavailable".to_owned())?,
        },
    };

    let (core, _events) = CoreClient::connect(&socket)
        .await
        .map_err(|error| format!("could not reach the Sikemux core: {error}"))?;

    let mut params = serde_json::Map::new();
    params.insert("orgId".into(), json!(org_id));
    params.insert("projectId".into(), json!(project_id));
    params.insert("deliveryPath".into(), json!(delivery_path));
    if let Some(alias) = repo_alias {
        params.insert("repoAlias".into(), json!(alias));
    }
    if let Some(id) = repo_id {
        params.insert("repoId".into(), json!(id));
    }
    if let Some(device) = device_id {
        params.insert("deviceId".into(), json!(device));
    }

    core.call("org_catalog.git_token", Value::Object(params))
        .await
        .map_err(|error| error.to_string())
}

async fn fetch_via_shed_http(
    parsed: &ParsedArgs,
    org_id: &str,
    project_id: &str,
    repo_alias: Option<&str>,
    repo_id: Option<&str>,
    device_id: Option<&str>,
) -> Result<Value, String> {
    let shed_dir = default_shed_data_dir();
    let enrolled = shed_dir.as_deref().and_then(ShedEnrollmentConfig::load);

    let api_url = parsed
        .api_url
        .clone()
        .or_else(|| non_empty_env("SIKEMUX_API_URL"))
        .or_else(|| enrolled.as_ref().and_then(|cfg| cfg.api_url.clone()))
        .ok_or_else(|| {
            "missing API URL for Org Shed git-credential; set SIKEMUX_API_URL, --api-url, or enroll the Shed with --api-url".to_owned()
        })?;
    let shed_id = non_empty_env("SIKEMUX_SHED_ID")
        .or_else(|| enrolled.as_ref().map(|cfg| cfg.shed_id.clone()))
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| {
            "missing Org Shed id; set SIKEMUX_SHED_ID or enroll the Shed first".to_owned()
        })?;
    let ticket_raw = non_empty_env("SIKEMUX_SHED_TICKET").ok_or_else(|| {
        "missing SIKEMUX_SHED_TICKET JSON object required for Org Shed git-token minting".to_owned()
    })?;
    let shed_ticket = parse_shed_ticket_json(&ticket_raw)?;

    let keypair = if let Some(raw_key) = non_empty_env("SIKEMUX_SHED_PRIVATE_KEY") {
        parse_ed25519_keypair(&raw_key)?
    } else if let Some(key_file) = non_empty_env("SIKEMUX_SHED_KEY_FILE") {
        load_ed25519_keypair_from_file(Path::new(&key_file))?
    } else if let Some(default_key) = shed_dir.as_ref().map(|dir| dir.join("shed.key")) {
        load_ed25519_keypair_from_file(&default_key).map_err(|error| {
            format!(
                "missing Org Shed Ed25519 signing key (set SIKEMUX_SHED_PRIVATE_KEY or SIKEMUX_SHED_KEY_FILE): {error}"
            )
        })?
    } else {
        return Err(
            "missing Org Shed Ed25519 signing key; set SIKEMUX_SHED_PRIVATE_KEY or SIKEMUX_SHED_KEY_FILE".to_owned(),
        );
    };

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("system clock error: {error}"))?
        .as_secs();

    let prepared = build_shed_git_token_request(
        &api_url,
        &shed_id,
        &keypair,
        shed_ticket,
        org_id,
        project_id,
        repo_alias,
        repo_id,
        device_id,
        now_secs,
    )?;

    let client = reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|error| format!("failed to create HTTP client: {error}"))?;

    let response = client
        .post(&prepared.endpoint)
        .header("content-type", "application/json")
        .header("x-sikemux-principal", &prepared.headers.principal)
        .header("x-sikemux-timestamp", &prepared.headers.timestamp)
        .header("x-sikemux-signature", &prepared.headers.signature)
        .body(prepared.body_bytes)
        .send()
        .await
        .map_err(|error| format!("git token broker request failed: {error}"))?;

    parse_broker_response(response).await
}

#[allow(clippy::too_many_arguments)]
async fn fetch_via_bearer_http(
    api_url: &str,
    bearer: &str,
    org_id: &str,
    project_id: &str,
    repo_alias: Option<&str>,
    repo_id: Option<&str>,
    delivery_path: &str,
    device_id: Option<&str>,
) -> Result<Value, String> {
    let base = api_url.trim().trim_end_matches('/');
    let endpoint = format!("{base}/ee/v1/orgs/{org_id}/projects/{project_id}/git-token");

    let mut body = serde_json::Map::new();
    body.insert("deliveryPath".into(), json!(delivery_path));
    if let Some(alias) = repo_alias {
        body.insert("repoAlias".into(), json!(alias));
    }
    if let Some(id) = repo_id {
        body.insert("repoId".into(), json!(id));
    }
    if let Some(device) = device_id {
        body.insert("deviceId".into(), json!(device));
        body.insert("hostKey".into(), json!(device));
    }

    let client = reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|error| format!("failed to create HTTP client: {error}"))?;

    let response = client
        .post(&endpoint)
        .bearer_auth(bearer)
        .json(&Value::Object(body))
        .send()
        .await
        .map_err(|error| format!("git token broker request failed: {error}"))?;

    parse_broker_response(response).await
}

async fn parse_broker_response(response: reqwest::Response) -> Result<Value, String> {
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        let error_label = response
            .json::<Value>()
            .await
            .ok()
            .and_then(|val| {
                val.get("message")
                    .or_else(|| val.get("error"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| format!("HTTP {code}"));
        return Err(format!(
            "git token broker denied request ({code}): {error_label}"
        ));
    }

    response
        .json::<Value>()
        .await
        .map_err(|error| format!("failed to parse git token broker response: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_git_credential_argv0_variants() {
        assert!(is_git_credential_argv0(Some(OsStr::new(
            "git-credential-sikemux"
        ))));
        assert!(is_git_credential_argv0(Some(OsStr::new(
            "/usr/local/bin/git-credential-sikemux"
        ))));
        assert!(is_git_credential_argv0(Some(OsStr::new(
            "git-credential-sikemux.exe"
        ))));
        assert!(!is_git_credential_argv0(Some(OsStr::new("sikemux"))));
        assert!(!is_git_credential_argv0(None));
    }

    #[test]
    fn parses_flags_and_action_for_git_credential() {
        let args: Vec<String> = [
            "--org",
            "org-1",
            "--project",
            "proj-2",
            "--repo",
            "payments-api",
            "--delivery-path",
            "local",
            "--device-id",
            "dev-9",
            "get",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let parsed = parse_args(&args);
        assert_eq!(
            parsed,
            Ok(ParsedArgs {
                action: Some(Action::Get),
                org_id: Some("org-1".into()),
                project_id: Some("proj-2".into()),
                repo_alias: Some("payments-api".into()),
                repo_id: None,
                delivery_path: Some("local".into()),
                device_id: Some("dev-9".into()),
                socket: None,
                api_url: None,
            })
        );
    }

    #[test]
    fn rejects_invalid_delivery_path() {
        let args = vec!["--delivery-path".into(), "ssh".into(), "get".into()];
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn store_and_erase_are_no_ops() {
        assert_eq!(git_credential(&["store".into()]), Ok(0));
        assert_eq!(git_credential(&["erase".into()]), Ok(0));
    }

    #[test]
    fn resolves_target_from_smart_http_proxy_stdin_without_flags() {
        let parsed = ParsedArgs::default();
        let stdin =
            "protocol=https\nhost=api.sikemux.com\npath=ee/v1/git-proxy/org-9/proj-8/repo-7.git\n\n";
        assert_eq!(
            resolve_target(&parsed, stdin),
            Ok(("org-9".into(), "proj-8".into(), None, Some("repo-7".into())))
        );
    }

    #[test]
    fn shed_git_token_request_uses_ed25519_headers_and_json_ticket_object() {
        use sikemux_core::server::org_catalog::shed_auth::{
            canonical_shed_request_message, public_key_bytes, verify_shed_signature,
        };

        let seed_hex = "42".repeat(32);
        let keypair = parse_ed25519_keypair(&seed_hex).expect("ed25519 keypair");
        let pubkey = public_key_bytes(&keypair);
        let ticket = parse_shed_ticket_json(
            r#"{"v":1,"ticketId":"tkt-1","shedId":"shed-eu-1","orgId":"org-1","projectId":"proj-2","signature":"sig"}"#,
        )
        .expect("ticket json");

        let prepared = build_shed_git_token_request(
            "https://ee.acme.internal/",
            "shed-eu-1",
            &keypair,
            ticket.clone(),
            "org-1",
            "proj-2",
            Some("terraform"),
            Some("repo-tf"),
            Some("dev-1"),
            1_760_000_123,
        )
        .expect("build shed git token request");

        assert_eq!(
            prepared.endpoint,
            "https://ee.acme.internal/ee/v1/orgs/org-1/projects/proj-2/git-token"
        );
        assert_eq!(prepared.headers.principal, "shed:shed-eu-1");
        assert_eq!(prepared.headers.timestamp, "1760000123");

        let canonical = canonical_shed_request_message(
            "POST",
            "/ee/v1/orgs/org-1/projects/proj-2/git-token",
            1_760_000_123,
            &prepared.body_bytes,
        );
        assert!(verify_shed_signature(
            &pubkey,
            &canonical,
            &prepared.headers.signature
        ));

        let parsed_body: Value =
            serde_json::from_slice(&prepared.body_bytes).expect("body is valid json");
        assert_eq!(
            parsed_body.get("deliveryPath").and_then(Value::as_str),
            Some("shed")
        );
        assert_eq!(parsed_body.get("shedTicket"), Some(&ticket));
        assert_eq!(
            parsed_body.get("repoAlias").and_then(Value::as_str),
            Some("terraform")
        );
    }
}
