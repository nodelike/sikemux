// The HTTP side of the GitHub API: one warm client, a cap on how much a
// single answer may be, and GitHub's error shapes turned into ours. Nothing
// here signs in again on its own; a refused token is reported as such.

use std::path::Path;

use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde::de::DeserializeOwned;
use serde_json::Value;
use sikemux_plugin_api::account::chosen;
use sikemux_plugin_api::http::{Api, Calls, Http, Read, Redirects};
use sikemux_plugin_api::ratelimit::LimitHeaders;
use sikemux_plugin_api::store;

use crate::config::{self, Account};
use crate::error::{Github, GithubError, GithubResult};

pub const API_VERSION: &str = "2022-11-28";
pub const JSON: &str = "application/vnd.github+json";

/// GitHub answers for a renamed or moved repository with a redirect on its
/// own host, which keeps the token. A redirect anywhere else is storage, which
/// is left for the caller to ask without it.
pub static HTTP: Http<Github> = Http::with_limits(
    Redirects::SameHost,
    8,
    LimitHeaders {
        remaining: Some("x-ratelimit-remaining"),
        reset: Some("x-ratelimit-reset"),
        resource: Some("x-ratelimit-resource"),
    },
);
pub static API: Calls<Github> = Calls::new();

#[derive(Clone)]
pub struct Session {
    pub account: Account,
    pub token: String,
}

tokio::task_local! {
    static AS_APP: Session;
}

/// Runs `work` as the agents' App, whatever account the person signed in with.
pub async fn as_app<F: std::future::Future>(session: Session, work: F) -> F::Output {
    AS_APP.scope(session, work).await
}

impl Session {
    pub fn of_app(host: &str, bot: &str, token: String) -> Session {
        Session {
            account: Account {
                id: format!("app:{}", config::account_id(host, bot)),
                host: host.to_owned(),
                login: bot.to_owned(),
                source: config::TokenSource::Keychain,
                owns_token: false,
            },
            token,
        }
    }

    /// Read fresh every time, so a `gh auth login` in a terminal is picked up
    /// without restarting the app.
    pub async fn current(data_dir: &Path) -> GithubResult<Session> {
        if let Ok(session) = AS_APP.try_with(Session::clone) {
            return Ok(session);
        }
        let data_dir = data_dir.to_path_buf();
        let chosen = chosen();
        store::blocking(move || {
            let config = config::load(&data_dir)?;
            let (account, token) =
                config::resolve(&config, chosen.as_deref())?.ok_or(GithubError::Unconfigured)?;
            Ok(Session { account, token })
        })
        .await
    }
}

pub fn error_message(bytes: &[u8]) -> Option<String> {
    let body: Value = serde_json::from_slice(bytes).ok()?;
    let message = body.get("message")?.as_str()?.to_string();
    let detail = body
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|errors| errors.first())
        .and_then(|first| {
            first
                .get("message")
                .or_else(|| first.get("code"))
                .and_then(Value::as_str)
        });
    Some(match detail {
        Some(detail) if !message.contains(detail) => format!("{message}: {detail}"),
        _ => message,
    })
}

fn api_request(
    client: &Client,
    session: &Session,
    method: Method,
    path: &str,
    accept: &str,
) -> RequestBuilder {
    client
        .request(
            method,
            format!("{}{path}", config::api_base(&session.account.host)),
        )
        .bearer_auth(&session.token)
        .header("Accept", accept)
        .header("X-GitHub-Api-Version", API_VERSION)
}

/// GitHub enforces independent quotas per resource (notably `search` at 30/min vs `core` at 5000/hr).
pub fn limit_bucket(path: &str) -> &'static str {
    let path = path.split('?').next().unwrap_or(path);
    if path == "/search/code" {
        "code_search"
    } else if path == "/search" || path.starts_with("/search/") {
        "search"
    } else if path == "/graphql" {
        "graphql"
    } else {
        "core"
    }
}

impl Api for Github {
    type Session = Session;

    fn http() -> &'static Http<Self> {
        &HTTP
    }

    async fn session(data_dir: &Path) -> GithubResult<Session> {
        Session::current(data_dir).await
    }

    fn account(session: &Session) -> &str {
        &session.account.id
    }

    fn limit_bucket(path: &str) -> &'static str {
        limit_bucket(path)
    }

    fn request(session: &Session, client: &Client, method: Method, path: &str) -> RequestBuilder {
        api_request(client, session, method, path, JSON)
    }

    async fn turned_down(session: &Session) {
        config::forget_token(Some(&session.account.id));
    }
}

pub async fn get_all<P: DeserializeOwned, T>(
    data_dir: &Path,
    path: &str,
    query: &[(&str, String)],
    max_pages: u32,
    items: impl Fn(P) -> Vec<T>,
) -> GithubResult<Vec<T>> {
    API.get_all_numbered(data_dir, path, query, 100, max_pages, items)
        .await
}

/// Logs, artifacts and release files are served as a redirect to storage,
/// which is followed without the token: the signed address carries its own
/// permission, and storage refuses a request that sends both.
pub async fn open_download(data_dir: &Path, path: &str, accept: &str) -> GithubResult<Response> {
    let session = Session::current(data_dir).await?;
    let client = HTTP.transfer_client()?;
    let account = session.account.id.as_str();
    let mut bucket = limit_bucket(path);
    HTTP.check_in(account, bucket)?;
    let mut response = HTTP
        .send(api_request(client, &session, Method::GET, path, accept))
        .await?;
    if response.status().is_success() || response.status().is_redirection() {
        HTTP.observe_in(account, bucket, response.status(), response.headers(), b"");
    }
    if response.status().is_redirection() {
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| GithubError::Response("the download redirect had no address".into()))?
            .to_string();
        response = HTTP
            .limited(client.execute(from_storage(&location)?))
            .await?;
        bucket = "storage";
    }
    if !response.status().is_success() {
        return Err(failure(account, bucket, response).await);
    }
    Ok(response)
}

pub async fn failure(account: &str, bucket: &str, response: Response) -> GithubError {
    if response.status() == StatusCode::UNAUTHORIZED {
        config::forget_token(Some(account));
    }
    HTTP.refusal_in(account, bucket, response).await
}

/// A file GitHub hands over whole, such as a log or a workflow's YAML.
pub async fn download_as(
    data_dir: &Path,
    path: &str,
    accept: &str,
    read: Read,
) -> GithubResult<(Vec<u8>, bool)> {
    read.of(open_download(data_dir, path, accept).await?).await
}

/// Storage answers 400 to any `Authorization` header, an empty one included.
fn from_storage(location: &str) -> GithubResult<reqwest::Request> {
    let url = Url::parse(location)
        .ok()
        .filter(|url| url.scheme() == "https")
        .ok_or_else(|| {
            GithubError::Response("the download redirect was not an https address".into())
        })?;
    Ok(reqwest::Request::new(Method::GET, url))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};
    use sikemux_plugin_api::Service;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            if let Ok(value) = HeaderValue::from_str(value) {
                map.insert(*name, value);
            }
        }
        map
    }

    fn category(status: u16, headers: &HeaderMap, body: &str) -> String {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
        let spent = HTTP.observe("test", status, headers, body.as_bytes());
        let category =
            sikemux_plugin_api::PluginError::from(Github::refused(status, body.as_bytes(), spent))
                .category;
        serde_json::to_value(category)
            .ok()
            .and_then(|name| name.as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    #[test]
    fn tells_a_spent_rate_limit_apart_from_a_token_that_may_not() {
        let spent = headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "0")]);
        let allowed = headers(&[("x-ratelimit-remaining", "412")]);
        assert_eq!(category(403, &spent, "{}"), "rate-limited");
        assert_eq!(category(403, &allowed, "{}"), "forbidden");
        assert_eq!(category(403, &HeaderMap::new(), "{}"), "forbidden");
        assert_eq!(
            category(429, &headers(&[("retry-after", "30")]), "{}"),
            "rate-limited"
        );
    }

    #[test]
    fn error_messages_come_from_the_body_and_carry_the_first_detail() {
        let body = r#"{"message":"Validation Failed","errors":[{"message":"no ref named x"}]}"#;
        assert_eq!(
            error_message(body.as_bytes()).as_deref(),
            Some("Validation Failed: no ref named x")
        );
        assert_eq!(
            error_message(br#"{"message":"Not Found"}"#).as_deref(),
            Some("Not Found")
        );
        assert_eq!(error_message(b"<html>"), None);
    }

    #[test]
    fn a_download_from_storage_carries_no_authorization_header() {
        let request = from_storage("https://storage.example/log?sig=abc").expect("builds");
        assert!(request
            .headers()
            .get(reqwest::header::AUTHORIZATION)
            .is_none());
    }

    #[test]
    fn storage_is_only_reached_over_https() {
        assert!(from_storage("http://storage.example/log?sig=abc").is_err());
        assert!(from_storage("not an address").is_err());
    }

    #[test]
    fn search_rate_limit_does_not_block_ci_run_requests() {
        assert_eq!(limit_bucket("/search/issues"), "search");
        assert_eq!(limit_bucket("/search/issues?q=repo:o/r"), "search");
        assert_eq!(limit_bucket("/search/code"), "code_search");
        assert_eq!(limit_bucket("/graphql"), "graphql");
        assert_eq!(limit_bucket("/repos/o/r/actions/runs/49429425183"), "core");
        assert_eq!(limit_bucket("/repos/o/r"), "core");

        let account = "github.com:search-does-not-block-core";
        let reset = (sikemux_process::clock::epoch_secs() + 31).to_string();
        let search_spent = headers(&[
            ("x-ratelimit-limit", "30"),
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset),
            ("x-ratelimit-resource", "search"),
        ]);
        let spent = HTTP.observe_in(
            account,
            limit_bucket("/search/issues"),
            StatusCode::FORBIDDEN,
            &search_spent,
            br#"{"message":"API rate limit exceeded"}"#,
        );
        assert!(spent.is_some_and(|secs| (29..=31).contains(&secs)));
        assert!(HTTP
            .check_in(account, limit_bucket("/search/issues"))
            .is_err());
        assert!(HTTP
            .check_in(account, limit_bucket("/repos/o/r/actions/runs/49429425183"))
            .is_ok());
        assert!(HTTP.check_in(account, limit_bucket("/repos/o/r")).is_ok());
    }
}
