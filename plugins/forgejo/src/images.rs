use std::path::Path;

use reqwest::Url;
use sikemux_plugin_api::account::as_account;
use sikemux_plugin_api::codehost::asks::ImageRef;
use sikemux_plugin_api::images;

use crate::client;
use crate::config::PUBLIC;
use crate::error::ForgejoResult;

fn is_public(url: &Url, host: &str) -> bool {
    url.port().is_none()
        && (PUBLIC.contains(&host)
            || matches!(
                host,
                "secure.gravatar.com" | "www.gravatar.com" | "seccdn.libravatar.org"
            ))
}

pub async fn image(data_dir: &Path, input: ImageRef) -> ForgejoResult<String> {
    images::fetch_for_host(
        &client::HTTP,
        data_dir,
        &input.url,
        is_public,
        move |owner, request| async move {
            let session = as_account(Some(owner), client::current_session(data_dir)).await?;
            Ok(client::authorized(request, &session.token))
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Account;

    fn on(host: &str) -> Account {
        Account {
            id: Account::id_for(host, 1),
            host: host.into(),
            login: "someone".into(),
            display_name: None,
            avatar_url: None,
        }
    }

    fn token_for(raw: &str, accounts: &[Account]) -> Option<Option<String>> {
        images::match_host_account(&Url::parse(raw).expect("parses"), accounts, is_public)
            .map(|owner| owner.map(|account| account.id.clone()))
    }

    #[test]
    fn a_token_only_goes_to_its_own_accounts_server() {
        let accounts = [on("codeberg.org"), on("git.acme.dev:3000")];
        assert_eq!(
            token_for("https://codeberg.org/avatars/abc", &accounts),
            Some(Some("codeberg.org#1".into()))
        );
        assert_eq!(
            token_for("https://git.acme.dev:3000/avatars/abc", &accounts),
            Some(Some("git.acme.dev:3000#1".into()))
        );
        assert_eq!(
            token_for("https://gitea.com/avatars/abc", &accounts),
            Some(None)
        );
        for raw in [
            "http://codeberg.org/a.png",
            "https://evil.example/a.png",
            "https://codeberg.org.evil.example/a.png",
            "https://git.acme.dev/a.png",
            "https://user:pw@codeberg.org/a.png",
        ] {
            assert_eq!(token_for(raw, &accounts), None, "{raw}");
        }
    }
}
