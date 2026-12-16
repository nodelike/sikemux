use std::path::Path;

use reqwest::{Client, Method, RequestBuilder};
use serde::de::DeserializeOwned;
use serde_json::Value;
pub use sikemux_plugin_api::http::Page;
use sikemux_plugin_api::http::{Api, Calls, Http, Paging, Redirects, TokenSession};
use sikemux_plugin_api::ratelimit::LimitHeaders;
use sikemux_plugin_api::store::Held;

use crate::config::{self, Account, GitlabConfig};
use crate::error::{Gitlab, GitlabResult};

const PAGING: Paging = Paging::Headers { max: 100 };

pub static HTTP: Http<Gitlab> = Http::with_limits(
    Redirects::SameHost,
    8,
    LimitHeaders {
        remaining: Some("ratelimit-remaining"),
        reset: Some("ratelimit-reset"),
        resource: None,
    },
);
pub static API: Calls<Gitlab> = Calls::new();
static TOKENS: Held<String> = Held::secrets();

pub fn api_base(host: &str) -> String {
    format!("https://{host}/api/v4")
}

pub fn forget(account: Option<&str>) {
    TOKENS.forget(account);
}

pub type Session = TokenSession<Account>;

pub async fn current_session(data_dir: &Path) -> GitlabResult<Session> {
    Session::current::<GitlabConfig, Gitlab>(
        data_dir,
        &TOKENS,
        config::KEYCHAIN,
        Account::keychain_account,
    )
    .await
}

pub fn error_message(bytes: &[u8]) -> Option<String> {
    let body: Value = serde_json::from_slice(bytes).ok()?;
    let flatten = |value: &Value| -> Option<String> {
        match value {
            Value::String(text) => Some(text.clone()),
            Value::Array(items) => {
                let parts: Vec<String> = items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect();
                (!parts.is_empty()).then(|| parts.join("; "))
            }
            Value::Object(fields) => {
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(field, problems)| {
                        let said = match problems {
                            Value::Array(items) => items
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", "),
                            Value::String(text) => text.clone(),
                            other => other.to_string(),
                        };
                        format!("{field} {said}")
                    })
                    .collect();
                (!parts.is_empty()).then(|| parts.join("; "))
            }
            _ => None,
        }
    };
    if let Some(message) = body.get("message").and_then(flatten) {
        return Some(message);
    }
    let error = body.get("error").and_then(Value::as_str)?;
    Some(
        match body.get("error_description").and_then(Value::as_str) {
            Some(description) if !description.is_empty() => format!("{error}: {description}"),
            _ => error.to_string(),
        },
    )
}

impl Api for Gitlab {
    type Session = Session;

    fn http() -> &'static Http<Self> {
        &HTTP
    }

    async fn session(data_dir: &Path) -> GitlabResult<Session> {
        current_session(data_dir).await
    }

    fn account(session: &Session) -> &str {
        &session.account.id
    }

    fn request(session: &Session, client: &Client, method: Method, path: &str) -> RequestBuilder {
        client
            .request(method, format!("{}{path}", api_base(&session.account.host)))
            .bearer_auth(&session.token)
    }

    async fn turned_down(session: &Session) {
        forget(Some(&session.account.id));
    }
}

pub async fn get_page<T: DeserializeOwned>(
    data_dir: &Path,
    path: &str,
    query: &[(&str, String)],
    page: u32,
    per_page: u32,
) -> GitlabResult<Page<T>> {
    API.get_page(data_dir, path, query, page, per_page, PAGING)
        .await
}

pub async fn get_all<T: DeserializeOwned>(
    data_dir: &Path,
    path: &str,
    query: &[(&str, String)],
    max_pages: u32,
) -> GitlabResult<Vec<T>> {
    API.get_all(data_dir, path, query, max_pages, PAGING).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_shape_gitlab_reports_errors_in() {
        assert_eq!(
            error_message(br#"{"message":"404 Project Not Found"}"#).as_deref(),
            Some("404 Project Not Found")
        );
        assert_eq!(
            error_message(br#"{"message":{"title":["can't be blank"],"source_branch":["is invalid","is missing"]}}"#).as_deref(),
            Some("title can't be blank; source_branch is invalid, is missing")
        );
        assert_eq!(
            error_message(br#"{"message":["Branch cannot be merged","Pipeline must succeed"]}"#)
                .as_deref(),
            Some("Branch cannot be merged; Pipeline must succeed")
        );
        assert_eq!(
            error_message(br#"{"error":"insufficient_scope","error_description":"The request requires higher privileges"}"#).as_deref(),
            Some("insufficient_scope: The request requires higher privileges")
        );
        assert!(error_message(b"<html>").is_none());
    }
}
