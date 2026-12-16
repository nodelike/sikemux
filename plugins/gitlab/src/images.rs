use std::path::Path;

use reqwest::Url;
use sikemux_plugin_api::account::as_account;
use sikemux_plugin_api::codehost::asks::ImageRef;
use sikemux_plugin_api::images;

use crate::client;
use crate::error::GitlabResult;

fn is_public(_url: &Url, host: &str) -> bool {
    host == "gitlab.com"
        || host.ends_with(".gitlab-static.net")
        || host == "secure.gravatar.com"
        || host == "www.gravatar.com"
}

pub async fn image(data_dir: &Path, input: ImageRef) -> GitlabResult<String> {
    images::fetch_for_host(
        &client::HTTP,
        data_dir,
        &input.url,
        is_public,
        move |owner, request| async move {
            let session = as_account(Some(owner), client::current_session(data_dir)).await?;
            Ok(request.bearer_auth(&session.token))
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
        let accounts = [on("gitlab.com"), on("gitlab.acme.dev")];
        assert_eq!(
            token_for(
                "https://gitlab.acme.dev/uploads/-/system/user/avatar/3/a.png",
                &accounts
            ),
            Some(Some("gitlab.acme.dev#1".into()))
        );
        assert_eq!(
            token_for("https://gitlab.com/uploads/a.png", &accounts),
            Some(Some("gitlab.com#1".into()))
        );
        assert_eq!(
            token_for(
                "https://gitlab.com/uploads/-/system/user/avatar/3/a.png",
                &accounts[1..]
            ),
            Some(None)
        );
        assert_eq!(
            token_for("https://secure.gravatar.com/avatar/abc", &accounts),
            Some(None)
        );
        assert_eq!(
            token_for(
                "https://git.acme.dev:8443/a.png",
                &[on("git.acme.dev:8443")]
            ),
            Some(Some("git.acme.dev:8443#1".into()))
        );
    }

    #[test]
    fn anywhere_else_is_refused() {
        let accounts = [on("gitlab.acme.dev")];
        for raw in [
            "http://gitlab.com/a.png",
            "https://evil.example/a.png",
            "https://gitlab.acme.dev.evil.example/a.png",
            "https://gitlab.acme.dev:8443/a.png",
            "https://user:pw@gitlab.com/a.png",
        ] {
            assert_eq!(token_for(raw, &accounts), None, "{raw}");
        }
    }
}
