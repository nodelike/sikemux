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
use crate::config::{self, Account, ForgejoConfig, CODEBERG};
use crate::error::{Forgejo, ForgejoError, ForgejoResult};
use crate::repo::{ApiPath, User};

pub fn host_of(typed: &str) -> ForgejoResult<String> {
    store::host_of::<Forgejo>(typed, CODEBERG, "Forgejo or Gitea")
}

async fn identify(host: &str, token: &str) -> ForgejoResult<User> {
    let request = client::authorized(
        client::HTTP
            .client()?
            .get(format!("{}/user", client::api_base(host))),
        token,
    );
    client::HTTP
        .ask(request, Read::IDENTITY)
        .await?
        .succeeded()?
        .parsed()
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
        Ok(session) => identify(&session.account.host, &session.token).await,
        Err(error) => Err(error),
    };
    match &check {
        Ok(user) => {
            if let Some(login) = user.login.clone() {
                signed.login = login;
            }
            signed.display_name = user.display_name();
            signed.avatar_url = user.avatar_url.clone();
            signed.can_write_ci = true;
        }
        Err(ForgejoError::RateLimited { .. }) => signed.can_write_ci = true,
        Err(_) => {}
    }
    Status::checked(account.is_some(), signed, &check)
}

fn new_account(host: &str, user: &User) -> ForgejoResult<Account> {
    Account::from_user(
        host,
        user.id,
        user.login.clone(),
        user.display_name(),
        user.avatar_url.clone(),
        "the server did not say who the token belongs to",
    )
}

#[derive(Deserialize)]
pub struct TokenSignIn {
    pub token: String,
    #[serde(default)]
    pub host: String,
}

pub async fn sign_in_with_token(data_dir: &Path, input: TokenSignIn) -> ForgejoResult<String> {
    let token = require_token(&input.token, "no token was given")?;
    let host = host_of(&input.host)?;
    let user = identify(&host, &token).await?;
    let account = new_account(&host, &user)?;
    let id = account.id.clone();
    store::save_account::<ForgejoConfig, Forgejo>(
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

pub async fn sign_out(data_dir: &Path) -> ForgejoResult<()> {
    let removed = store::sign_out_secret::<ForgejoConfig, Forgejo>(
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

pub async fn account_for(data_dir: &Path, input: AccountQuery) -> ForgejoResult<Option<String>> {
    answers::account_for_host(&client::API, data_dir, input.host, &input.repo.path("")?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_read_from_whatever_was_typed() -> ForgejoResult<()> {
        assert_eq!(host_of("")?, "codeberg.org");
        assert_eq!(host_of("gitea.com")?, "gitea.com");
        assert_eq!(host_of("https://Git.Acme.dev/user/login")?, "git.acme.dev");
        assert_eq!(host_of("git.acme.dev:3000")?, "git.acme.dev:3000");
        for typed in ["http://git.acme.dev", "localhost", "user@codeberg.org"] {
            assert!(host_of(typed).is_err(), "{typed}");
        }
        Ok(())
    }
}
