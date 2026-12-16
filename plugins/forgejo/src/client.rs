use std::path::Path;

use reqwest::{Client, Method, RequestBuilder};
use serde::de::DeserializeOwned;
use serde_json::Value;
pub use sikemux_plugin_api::http::Page;
use sikemux_plugin_api::http::{Api, Calls, Http, Paging, Redirects, TokenSession};
use sikemux_plugin_api::store::Held;

use crate::config::{self, Account, ForgejoConfig};
use crate::error::{Forgejo, ForgejoResult};

pub const PER_PAGE: u32 = 50;
const PAGING: Paging = Paging::Limit {
    max: PER_PAGE,
    param: "limit",
    total_header: "x-total-count",
};

pub static HTTP: Http<Forgejo> = Http::new(Redirects::SameHost, 8);
pub static API: Calls<Forgejo> = Calls::new();
static TOKENS: Held<String> = Held::secrets();

pub fn api_base(host: &str) -> String {
    format!("https://{host}/api/v1")
}

pub fn authorized(request: RequestBuilder, token: &str) -> RequestBuilder {
    request.header("Authorization", format!("token {token}"))
}

pub fn forget(account: Option<&str>) {
    TOKENS.forget(account);
}

pub type Session = TokenSession<Account>;

pub async fn current_session(data_dir: &Path) -> ForgejoResult<Session> {
    Session::current::<ForgejoConfig, Forgejo>(
        data_dir,
        &TOKENS,
        config::KEYCHAIN,
        Account::keychain_account,
    )
    .await
}

pub fn error_message(bytes: &[u8]) -> Option<String> {
    let body: Value = serde_json::from_slice(bytes).ok()?;
    let message = body
        .get("message")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty());
    let errors: Vec<&str> = body
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty())
        .collect();
    match (message, errors.is_empty()) {
        (Some(message), true) => Some(message.to_string()),
        (Some(message), false) => Some(format!("{message}: {}", errors.join("; "))),
        (None, false) => Some(errors.join("; ")),
        (None, true) => None,
    }
}

impl Api for Forgejo {
    type Session = Session;

    fn http() -> &'static Http<Self> {
        &HTTP
    }

    async fn session(data_dir: &Path) -> ForgejoResult<Session> {
        current_session(data_dir).await
    }

    fn account(session: &Session) -> &str {
        &session.account.id
    }

    fn request(session: &Session, client: &Client, method: Method, path: &str) -> RequestBuilder {
        let url = format!("{}{path}", api_base(&session.account.host));
        authorized(client.request(method, url), &session.token)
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
) -> ForgejoResult<Page<T>> {
    API.get_page(data_dir, path, query, page, per_page, PAGING)
        .await
}

pub async fn get_all<T: DeserializeOwned>(
    data_dir: &Path,
    path: &str,
    query: &[(&str, String)],
    max_pages: u32,
) -> ForgejoResult<Vec<T>> {
    API.get_all(data_dir, path, query, max_pages, PAGING).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_plugin_api::http::next_page;

    #[test]
    fn reads_the_message_and_the_errors_beside_it() {
        assert_eq!(
            error_message(br#"{"message":"The target couldn't be found.","url":"x","errors":[]}"#)
                .as_deref(),
            Some("The target couldn't be found.")
        );
        assert_eq!(
            error_message(br#"{"message":"Validation Failed","errors":["Title cannot be empty"]}"#)
                .as_deref(),
            Some("Validation Failed: Title cannot be empty")
        );
        assert!(error_message(b"<html>").is_none());
    }

    #[test]
    fn a_page_has_a_next_while_the_total_says_so() {
        assert_eq!(next_page(1, 50, 50, Some(120)), Some(2));
        assert_eq!(next_page(3, 50, 20, Some(120)), None);
        assert_eq!(next_page(1, 50, 50, None), Some(2));
        assert_eq!(next_page(1, 50, 12, None), None);
    }
}
