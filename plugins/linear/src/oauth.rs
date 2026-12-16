use sikemux_plugin_api::oauth::{Authorize, OAuthApp, Refreshing, Secret, TokenRequest};
use sikemux_plugin_api::vault::Listed;

use crate::client::HTTP;
use crate::config;
use crate::error::Linear;

pub const REVOKE_URL: &str = "https://api.linear.app/oauth/revoke";

pub static APP: OAuthApp = OAuthApp {
    icon: include_str!("../../../app/assets/icons/linear.svg"),
    callback: "/linear/callback",
    client_id: "a597de542170c3976bde9c670f879ee7",
    secret: Secret::None,
    authorize_url: "https://linear.app/oauth/authorize",
    authorize: Authorize::Code(&[("scope", "read,write")]),
    pkce: true,
    token_url: "https://api.linear.app/oauth/token",
    token_request: TokenRequest::Form,
};

pub static ACCESS: Refreshing<Linear> = Refreshing::new(&APP, &HTTP, config::KEYCHAIN);

pub fn bearer(access_token: &str) -> String {
    format!("Bearer {access_token}")
}

pub static BOOK: Listed<config::Workspace> =
    Listed::workspaces(config::KEYCHAIN).renewed_by(&ACCESS);
