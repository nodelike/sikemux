//! Signing in a host with no browser: the core shows a code its person approves
//! on a device already signed in, then registers its key with that account.

use std::sync::Arc;
use std::time::Duration;

use reqwest::Response;
use serde::de::DeserializeOwned;
use serde::Serialize;
use sikemux_calls::account::SignInCode;
use sikemux_process::clock::epoch_ms;

use super::{host_registration_on, remote, signed_in_on, take_off_on};
use crate::accounts::host::{
    HostSignIn, HostSignInFinish, HostSignInPoll, HostSignInStart, HostSignInState,
    HostSignInStatus,
};
use crate::accounts::protocol::Device;
use crate::server::access::Peer;
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::{connection, host, Core, CoreError, CoreResult};

/// Starts a sign-in by code, in place of any under way, and answers with the code and
/// where the person enters it. `accountSignInFinish` waits for it to end.
pub async fn sign_in_by_code(core: &Arc<Core>, peer: Peer) -> CoreResult<SignInCode> {
    let server = core.servers().primary();
    sign_in_by_code_on(core, &server, peer).await
}

/// Starts a sign-in by code on a specific `server`.
pub async fn sign_in_by_code_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    peer: Peer,
) -> CoreResult<SignInCode> {
    let key = server.remote.status().core_id;
    if key.is_empty() {
        return Err("the core's key has not loaded".into());
    }
    let info = connection::blocking(|| Ok(host::info())).await?;
    let start = HostSignInStart {
        key,
        name: info.name.chars().take(64).collect(),
        platform: host::PLATFORM,
        channel: info.channel.into(),
    };
    let signing: HostSignIn = post_on(server, "/v1/host-sign-ins", &start)
        .await
        .map_err(CoreError::from)?;
    let shown = SignInCode {
        url: signing.verification_url.clone(),
        code: signing.user_code.clone(),
    };
    let core_signing = core.clone();
    let server_signing = server.clone();
    take_off_on(server, async move {
        let account = finish_on(&core_signing, &server_signing, &peer, signing).await?;
        remote::set_owner_on(&core_signing, &server_signing, Some(account.clone()), &peer)
            .await
            .map_err(|error| error.to_string())?;
        super::fetch_profile_on(&core_signing, &server_signing, &account).await;
        signed_in_on(&core_signing, &server_signing).await
    });
    Ok(shown)
}

async fn finish_on(
    core: &Core,
    server: &ServerContext,
    peer: &Peer,
    signing: HostSignIn,
) -> Result<String, String> {
    let (account, nonce) = wait_for_approval_on(server, &signing).await?;
    sikemux_client::accounts::check_user_id(&account)?;
    let registration = host_registration_on(server, &nonce, &account, peer)
        .await
        .map_err(|error| error.to_string())?;
    let finish = HostSignInFinish {
        code: signing.code,
        nonce,
        signature: registration.signature,
    };
    let _: Device = post_for_host_on(core, server, "/v1/host-sign-ins/finish", &finish).await?;
    server.account.clear_pending_approval();
    Ok(account)
}

/// Asks whether the person approved the code until they do or it expires,
/// riding out a dropped network, a busy server and being asked to slow down.
/// Answers with the account and the challenge to sign.
async fn wait_for_approval_on(
    server: &ServerContext,
    signing: &HostSignIn,
) -> Result<(String, String), String> {
    let poll = HostSignInPoll {
        code: signing.code.clone(),
    };
    let interval = Duration::from_secs(signing.interval.max(1).unsigned_abs());
    let expires = crate::accounts::live::parse_rfc3339(&signing.expires_at)
        .ok_or("the account server gave a code with no expiry")?;
    let mut wait = interval;
    loop {
        tokio::time::sleep(wait).await;
        if epoch_ms() >= expires {
            return Err("the code expired before it was approved; try again".into());
        }
        wait = interval;
        match send_on(server, "/v1/host-sign-ins/poll", &poll).await {
            Ok(response) if response.status().is_success() => {
                let state: HostSignInState = read_json(response).await?;
                if let (HostSignInStatus::Approved, Some(account), Some(nonce)) =
                    (state.status, state.account, state.nonce)
                {
                    return Ok((account, nonce));
                }
            }
            Ok(response) if passing(response.status().as_u16()) => {
                wait = retry_after(&response).unwrap_or(interval).max(interval);
            }
            Ok(response) => return Err(crate::accounts::refusal(response).await),
            Err(_) => {}
        }
    }
}

/// A refusal that says nothing about the code: the server is busy or asks
/// for fewer requests.
fn passing(status: u16) -> bool {
    status >= 500 || status == 429
}

fn retry_after(response: &Response) -> Option<Duration> {
    let seconds = response
        .headers()
        .get("retry-after")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds))
}

async fn send_value_on(
    server: &ServerContext,
    path: &str,
    body: serde_json::Value,
) -> Result<Response, String> {
    let base = server.api_origin();
    server
        .http_client()
        .map_err(|error| error.to_string())?
        .post(format!("{}{path}", base.trim_end_matches('/')))
        .json(&body)
        .send()
        .await
        .map_err(|error| error.to_string())
}

async fn send_on(
    server: &ServerContext,
    path: &str,
    body: &impl Serialize,
) -> Result<Response, String> {
    let body = serde_json::to_value(body).map_err(|error| error.to_string())?;
    send_value_on(server, path, body).await
}

async fn read_json_value(response: Response) -> Result<serde_json::Value, String> {
    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
    sikemux_base::json::from_slice(&bytes).map_err(|error| error.to_string())
}

async fn read_json<T: DeserializeOwned>(response: Response) -> Result<T, String> {
    let value = read_json_value(response).await?;
    serde_json::from_value(value).map_err(|error| error.to_string())
}

pub(super) async fn post_on<T: DeserializeOwned>(
    server: &ServerContext,
    path: &str,
    body: &impl Serialize,
) -> Result<T, String> {
    let response = send_on(server, path, body).await?;
    if !response.status().is_success() {
        return Err(crate::accounts::refusal(response).await);
    }
    read_json(response).await
}

/// Like [`post_on`], but records `device_pending_approval` on `server` when the server puts host
/// registration into admin approval hold.
pub(super) async fn post_for_host_on<T: DeserializeOwned>(
    core: &Core,
    server: &ServerContext,
    path: &str,
    body: &impl Serialize,
) -> Result<T, String> {
    let response = send_on(server, path, body).await?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        if let Some(reason) =
            crate::accounts::auth_config::device_pending_approval_reason(status.as_u16(), &text)
        {
            server.account.set_pending_approval(Some(reason.clone()));
            super::show_on(core, server).await;
            return Err(reason);
        }
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text)
            .and_then(serde_json::from_value::<crate::accounts::protocol::ApiError>)
        {
            return Err(format!(
                "the account server refused: {}",
                parsed.error.message
            ));
        }
        return Err(format!("the account server answered {status}"));
    }
    read_json(response).await
}
