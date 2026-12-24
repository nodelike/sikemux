// Shared HTTP plumbing. A rejected token is reported as an `auth` error;
// nothing here logs in again on its own.

use std::collections::BTreeMap;
use std::sync::Mutex;

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::{Client, Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use sikemux_plugin_api::http::{self, Answer, Deadline, Http, Read, Redirects};
use sikemux_process::sync::Locked;

use crate::error::{Rundeck, RundeckError, RundeckResult};

use crate::config;

pub const API_VERSION: u32 = 41;
/// Job definitions are only served as JSON from API v44 on.
pub const JOB_DEFINITION_API_VERSION: u32 = 44;
const MAX_REQUESTS_IN_FLIGHT: usize = 12;
const TOKEN_AUTH_ERROR_CODES: &[&str] = &["api.error.invalid.token", "api.error.auth.required"];
const REDIRECTED: &str = "Rundeck redirected the API call — a proxy or SSO login is in front of it";
const NOT_API_DATA: &str =
    "Rundeck answered with a web page instead of API data — a proxy or SSO login is in front of it";

/// Every Rundeck call shares one bound on how many run at once.
static HTTP: Http<Rundeck> = Http::new(Redirects::Refuse, MAX_REQUESTS_IN_FLIGHT);

const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// Percent-encodes one value for use as a single URL path segment.
pub fn seg(value: &str) -> RundeckResult<String> {
    if matches!(value, "" | "." | "..") {
        return Err(RundeckError::BadArg(
            "empty or dot-only path segment".into(),
        ));
    }
    Ok(utf8_percent_encode(value, PATH_SEGMENT).to_string())
}

/// A warm client per pinned target. Building one per request threw away the
/// connection pool, so a private-HTTP install paid a fresh handshake on every
/// call. The key is the pinned address set, so a
/// different DNS answer never reuses the old client.
fn pinned_http(transport: &config::ValidatedTransport) -> RundeckResult<Client> {
    const MAX_CACHED_CLIENTS: usize = 8;
    static CACHE: Mutex<BTreeMap<String, Client>> = Mutex::new(BTreeMap::new());

    let key = transport.pin_key();
    let mut cache = CACHE.locked();
    if let Some(client) = cache.get(&key) {
        return Ok(client.clone());
    }

    let client = transport
        .pin_dns(http::builder::<Rundeck>(
            Redirects::Refuse,
            Deadline::WholeAnswer,
        ))
        .build()?;
    if cache.len() >= MAX_CACHED_CLIENTS {
        cache.clear();
    }
    cache.insert(key, client.clone());
    Ok(client)
}

fn api_url(base: &str, version: u32, endpoint: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    format!("{trimmed}/api/{version}{endpoint}")
}

/// Where a request goes, which token it carries, and who that token is.
pub struct Session {
    pub url: String,
    pub token: String,
    pub user: String,
    pub allow_insecure_private_http: bool,
}

impl Session {
    pub fn of(saved: &config::Saved) -> RundeckResult<Session> {
        match &saved.token {
            Some(token) if !saved.settings.url.is_empty() => Ok(Session {
                url: saved.settings.url.clone(),
                token: token.clone(),
                user: saved.settings.user.clone(),
                allow_insecure_private_http: saved.settings.allow_insecure_private_http,
            }),
            _ => Err(RundeckError::Unconfigured),
        }
    }
}

async fn send(
    session: &Session,
    version: u32,
    method: Method,
    endpoint: &str,
    body: Option<&Value>,
    query: &[(&str, String)],
) -> RundeckResult<Answer> {
    let transport =
        config::validate_transport(&session.url, session.allow_insecure_private_http).await?;

    // For acknowledged private HTTP, bind this client to the exact private
    // addresses that passed validation. This closes the re-resolution gap a
    // DNS rebinding response could otherwise exploit between policy and send.
    let private_client = if transport.pins_private_dns() {
        Some(pinned_http(&transport)?)
    } else {
        None
    };
    let client = match private_client.as_ref() {
        Some(client) => client,
        None => HTTP.client()?,
    };
    let mut req = client
        .request(method, api_url(&session.url, version, endpoint))
        .header("X-Rundeck-Auth-Token", &session.token)
        .header("Accept", "application/json");
    if !query.is_empty() {
        req = req.query(query);
    }
    if let Some(b) = body {
        req = req.json(b);
    }
    HTTP.ask(req, Read::ALL).await
}

pub async fn request_as<T: DeserializeOwned>(
    session: &Session,
    method: Method,
    endpoint: &str,
    body: Option<&Value>,
    query: &[(&str, String)],
) -> RundeckResult<T> {
    decode(send(session, API_VERSION, method, endpoint, body, query).await?)
}

pub async fn get_json<T: DeserializeOwned>(
    session: &Session,
    endpoint: &str,
    query: &[(&str, String)],
) -> RundeckResult<T> {
    request_as(session, Method::GET, endpoint, None, query).await
}

pub async fn get_json_at_version<T: DeserializeOwned>(
    session: &Session,
    version: u32,
    endpoint: &str,
    query: &[(&str, String)],
) -> RundeckResult<T> {
    decode(send(session, version, Method::GET, endpoint, None, query).await?)
}

pub async fn post_json_at_version<T: DeserializeOwned>(
    session: &Session,
    version: u32,
    endpoint: &str,
    body: &Value,
    query: &[(&str, String)],
) -> RundeckResult<T> {
    decode(send(session, version, Method::POST, endpoint, Some(body), query).await?)
}

pub async fn post_json<B: Serialize, T: DeserializeOwned>(
    session: &Session,
    endpoint: &str,
    body: &B,
) -> RundeckResult<T> {
    let val = serde_json::to_value(body).map_err(RundeckError::from)?;
    request_as(session, Method::POST, endpoint, Some(&val), &[]).await
}

pub async fn post_empty_json<T: DeserializeOwned>(
    session: &Session,
    endpoint: &str,
) -> RundeckResult<T> {
    request_as(session, Method::POST, endpoint, None, &[]).await
}

pub async fn delete_empty(session: &Session, endpoint: &str) -> RundeckResult<()> {
    let answer = send(session, API_VERSION, Method::DELETE, endpoint, None, &[]).await?;
    classify(answer.status, &answer.bytes).map(|_| ())
}

fn decode<T: DeserializeOwned>(answer: Answer) -> RundeckResult<T> {
    let value = classify(answer.status, &answer.bytes)?;
    serde_json::from_value::<T>(value).map_err(RundeckError::from)
}

fn classify(status: StatusCode, bytes: &[u8]) -> RundeckResult<Value> {
    if status.is_redirection() {
        return Err(RundeckError::Auth(REDIRECTED.into()));
    }
    if !status.is_success() {
        let body = String::from_utf8_lossy(bytes);
        let details = ErrorDetails::parse(&body);
        let message = details.message.unwrap_or_else(|| {
            if body.trim().is_empty() || looks_like_html(&body) {
                status.canonical_reason().unwrap_or("error").to_string()
            } else {
                body.to_string()
            }
        });
        return Err(match status.as_u16() {
            401 => RundeckError::Auth(message),
            403 if is_token_auth_error(details.code.as_deref(), &message) => {
                RundeckError::Auth(message)
            }
            403 => RundeckError::Forbidden(message),
            status => RundeckError::Http { status, message },
        });
    }
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(bytes).map_err(|_| RundeckError::Auth(NOT_API_DATA.into()))
}

fn is_token_auth_error(code: Option<&str>, message: &str) -> bool {
    if code.is_some_and(|code| TOKEN_AUTH_ERROR_CODES.contains(&code)) {
        return true;
    }
    let lower = message.to_ascii_lowercase();
    lower.contains("invalid token")
        || lower.contains("token has expired")
        || lower.contains("token is expired")
        || lower.contains("unauthenticated")
}

fn looks_like_html(body: &str) -> bool {
    body.trim_start().starts_with('<')
}

struct ErrorDetails {
    message: Option<String>,
    code: Option<String>,
}

impl ErrorDetails {
    fn parse(body: &str) -> Self {
        let Ok(value) = serde_json::from_str::<Value>(body) else {
            return Self {
                message: None,
                code: None,
            };
        };
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(String::from);
        Self {
            message: ["message", "error", "errorMessage"]
                .into_iter()
                .find_map(text),
            code: text("errorCode"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn category(status: u16, body: &str) -> String {
        let error = classify(StatusCode::from_u16(status).unwrap(), body.as_bytes()).unwrap_err();
        let category = sikemux_plugin_api::PluginError::from(error).category;
        serde_json::to_value(category)
            .ok()
            .and_then(|name| name.as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    #[test]
    fn acl_denials_are_forbidden_and_invalid_tokens_are_auth() {
        let item = r#"{"error":true,"errorCode":"api.error.item.unauthorized","message":"Not authorized for action Run"}"#;
        let export_acl = r#"{"error":true,"errorCode":"unauthorized","message":"(Token:Abcd1****) is not authorized for: /api/44/project/demo/jobs/export"}"#;
        let forbidden_code =
            r#"{"error":true,"errorCode":"api.error.item.forbidden","message":"no"}"#;
        let invalid_token =
            r#"{"error":true,"errorCode":"api.error.invalid.token","message":"Invalid API Token"}"#;
        assert_eq!(category(403, item), "forbidden");
        assert_eq!(category(403, export_acl), "forbidden");
        assert_eq!(category(403, forbidden_code), "forbidden");
        assert_eq!(category(403, ""), "forbidden");
        assert_eq!(category(403, invalid_token), "auth");
        assert_eq!(category(401, "{}"), "auth");
    }

    #[test]
    fn redirects_and_web_pages_count_as_signed_out() {
        assert_eq!(category(302, ""), "auth");
        assert_eq!(category(200, "<!DOCTYPE html><html></html>"), "auth");
        assert_eq!(category(404, "<html>missing</html>"), "http");
    }

    #[test]
    fn error_messages_come_from_the_json_body() {
        let err = classify(
            StatusCode::BAD_REQUEST,
            br#"{"errorCode":"api.error.x","message":"bad job"}"#,
        )
        .unwrap_err();
        assert!(
            matches!(err, RundeckError::Http { status: 400, ref message } if message == "bad job")
        );
    }

    #[test]
    fn path_segments_are_percent_encoded() {
        assert_eq!(seg("my project/x").unwrap(), "my%20project%2Fx");
        assert_eq!(seg("a?b#c%").unwrap(), "a%3Fb%23c%25");
        assert_eq!(seg("dev-api_1.x~").unwrap(), "dev-api_1.x~");
        assert!(seg("..").is_err());
        assert!(seg("").is_err());
    }
}
