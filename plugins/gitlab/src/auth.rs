use std::path::Path;

use serde::Deserialize;
use sikemux_plugin_api::account::chosen;
use sikemux_plugin_api::codehost::answers;
use sikemux_plugin_api::codehost::asks::AccountQuery;
use sikemux_plugin_api::codehost::Signed;
use sikemux_plugin_api::http::Read;
use sikemux_plugin_api::signin::require_token;
use sikemux_plugin_api::store::{self, Accounts};
use sikemux_plugin_api::SignInStatus;

use crate::client;
use crate::config::{self, Account, GitlabConfig, GITLAB_COM};
use crate::error::{Gitlab, GitlabError, GitlabResult};
use crate::repo::{ApiPath, User};

pub fn host_of(typed: &str) -> GitlabResult<String> {
    store::host_of::<Gitlab>(typed, GITLAB_COM, "GitLab")
}

async fn get_with(host: &str, token: &str, path: &str) -> GitlabResult<serde_json::Value> {
    let request = client::HTTP
        .client()?
        .get(format!("{}{path}", client::api_base(host)))
        .bearer_auth(token);
    client::HTTP
        .ask(request, Read::IDENTITY)
        .await?
        .succeeded()?
        .parsed()
}

async fn identify(host: &str, token: &str) -> GitlabResult<User> {
    Ok(serde_json::from_value(
        get_with(host, token, "/user").await?,
    )?)
}

async fn scopes(host: &str, token: &str) -> Vec<String> {
    get_with(host, token, "/personal_access_tokens/self")
        .await
        .ok()
        .and_then(|token| token.get("scopes").cloned())
        .and_then(|scopes| serde_json::from_value(scopes).ok())
        .unwrap_or_default()
}

pub fn can_write(scopes: &[String]) -> bool {
    scopes.is_empty() || scopes.iter().any(|scope| scope == "api")
}

pub type Status = SignInStatus<Signed>;

pub async fn status(data_dir: &Path) -> Status {
    let config = match config::load(data_dir) {
        Ok(config) => config,
        Err(error) => return Status::checked(false, Signed::default(), &Err::<(), _>(error)),
    };
    let account = config.account(chosen().as_deref()).cloned();
    let mut signed = Signed::from_host_account(account.as_ref());
    let check = match client::current_session(data_dir).await {
        Ok(session) => identify(&session.account.host, &session.token)
            .await
            .map(|user| (session, user)),
        Err(error) => Err(error),
    };
    match &check {
        Ok((session, user)) => {
            signed.login = user
                .username
                .clone()
                .unwrap_or_else(|| session.account.login.clone());
            signed.display_name = user.name.clone();
            signed.avatar_url = user.avatar_url.clone();
            signed.can_write_ci = can_write(&scopes(&session.account.host, &session.token).await);
        }
        Err(GitlabError::RateLimited { .. }) => signed.can_write_ci = true,
        Err(_) => {}
    }
    Status::checked(account.is_some(), signed, &check)
}

fn new_account(host: &str, user: &User) -> GitlabResult<Account> {
    Account::from_user(
        host,
        user.id,
        user.username.clone(),
        user.name.clone(),
        user.avatar_url.clone(),
        "GitLab did not say who the token belongs to",
    )
}

#[derive(Deserialize)]
pub struct TokenSignIn {
    pub token: String,
    #[serde(default)]
    pub host: String,
}

pub async fn sign_in_with_token(data_dir: &Path, input: TokenSignIn) -> GitlabResult<String> {
    let token = require_token(&input.token, "no token was given")?;
    let host = host_of(&input.host)?;
    let user = identify(&host, &store::entered_secret(token.clone()).await?).await?;
    let account = new_account(&host, &user)?;
    let id = account.id.clone();
    store::save_account::<GitlabConfig, Gitlab>(
        data_dir,
        config::KEYCHAIN,
        account.keychain_account(),
        token,
        account,
    )
    .await?;
    client::forget(Some(&id));
    Ok(id)
}

pub async fn sign_out(data_dir: &Path) -> GitlabResult<()> {
    let removed = store::sign_out_secret::<GitlabConfig, Gitlab>(
        data_dir,
        chosen(),
        config::KEYCHAIN,
        Account::keychain_account,
    )
    .await?;
    if let Some(account) = removed {
        client::forget(Some(&account.id));
    }
    Ok(())
}

pub async fn account_for(data_dir: &Path, input: AccountQuery) -> GitlabResult<Option<String>> {
    answers::account_for_host(&client::API, data_dir, input.host, &input.repo.path("")?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_read_from_whatever_was_typed() -> GitlabResult<()> {
        assert_eq!(host_of("")?, "gitlab.com");
        assert_eq!(host_of("gitlab.acme.dev")?, "gitlab.acme.dev");
        assert_eq!(
            host_of("https://GitLab.Acme.dev/users/sign_in")?,
            "gitlab.acme.dev"
        );
        assert_eq!(host_of("git.acme.dev:8443")?, "git.acme.dev:8443");
        Ok(())
    }

    #[test]
    fn a_plain_http_or_odd_server_is_refused() {
        for typed in [
            "http://gitlab.acme.dev",
            "localhost",
            "user@gitlab.com",
            "gitlab..com",
            "a.b:99999",
        ] {
            assert!(host_of(typed).is_err(), "{typed}");
        }
    }

    #[test]
    fn only_the_api_scope_may_start_pipelines() {
        assert!(can_write(&["api".into(), "read_user".into()]));
        assert!(!can_write(&["read_api".into()]));
        assert!(can_write(&[]));
    }

    #[test]
    fn an_account_is_named_by_its_server_and_gitlabs_id() -> GitlabResult<()> {
        let user: User = serde_json::from_value(serde_json::json!({
            "id": 4211, "username": "ankit", "name": "Ankit Patidar", "avatar_url": "https://gitlab.com/uploads/a.png"
        }))?;
        let account = new_account("gitlab.com", &user)?;
        assert_eq!(account.id, "gitlab.com#4211");
        assert_eq!(account.login, "ankit");
        assert!(new_account("gitlab.com", &User::default()).is_err());
        Ok(())
    }
}
