use sikemux_plugin_api::oauth::{Authorize, OAuthApp, Refreshing, Secret, TokenRequest};
use sikemux_plugin_api::vault::Listed;

use crate::client::HTTP;
use crate::config;
use crate::error::Cloudflare;

pub const REVOKE_URL: &str = "https://dash.cloudflare.com/oauth2/revoke";

pub const SCOPES: &str = "user-details.read account-settings.read zone.read zone.write dns.read \
    dns.write cache.purge workers-scripts.metadata_read workers-routes.read page.read \
    offline_access";

pub static APP: OAuthApp = OAuthApp {
    icon: include_str!("../../../app/assets/icons/cloudflare.svg"),
    callback: "/cloudflare/callback",
    client_id: "3817183e7e1e6f383bda840adf76220e",
    secret: Secret::None,
    authorize_url: "https://dash.cloudflare.com/oauth2/auth",
    authorize: Authorize::Code(&[("scope", SCOPES)]),
    pkce: true,
    token_url: "https://dash.cloudflare.com/oauth2/token",
    token_request: TokenRequest::Form,
};

pub static ACCESS: Refreshing<Cloudflare> = Refreshing::new(&APP, &HTTP, config::KEYCHAIN);

pub static BOOK: Listed<config::Account> = Listed::accounts(config::KEYCHAIN).renewed_by(&ACCESS);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorize_url_uses_pkce_and_cloudflare_callback() -> Result<(), String> {
        let address = APP.authorize_address("state-1", Some("verifier-1"));
        let url = url::Url::parse(&address).map_err(|error| error.to_string())?;
        assert_eq!(url.host_str(), Some("dash.cloudflare.com"));
        assert_eq!(url.path(), "/oauth2/auth");
        let param = |name: &str| {
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
                .unwrap_or_default()
        };
        assert_eq!(param("response_type"), "code");
        assert_eq!(param("code_challenge_method"), "S256");
        assert!(param("redirect_uri").ends_with("/cloudflare/callback"));
        assert!(param("scope")
            .split(' ')
            .any(|scope| scope == "offline_access"));
        assert!(!param("scope").contains(':'));
        Ok(())
    }

    #[test]
    fn tokens_parse_singular_cloudflare_scope_field() -> Result<(), String> {
        let tokens: sikemux_plugin_api::oauth::Tokens = serde_json::from_str(
            r#"{"access_token":"at","refresh_token":"rt","expires_in":3600,"scope":"zone.read dns.write offline_access"}"#,
        )
        .map_err(|error| error.to_string())?;
        assert_eq!(tokens.scopes, "zone.read dns.write offline_access");
        Ok(())
    }
}
