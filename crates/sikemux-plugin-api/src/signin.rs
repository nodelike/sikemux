//! Whether a plugin is signed in, as whom, and whether its sign-in still works,
//! in the one shape Settings reads for every plugin.

use std::future::Future;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::service::{Service, ServiceError};
use crate::{reply, PluginError, PluginResult, StreamSink};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStatus<D> {
    pub configured: bool,
    pub ok: bool,
    /// The service refused the sign-in, so signing in again is what helps.
    pub auth_failed: bool,
    pub message: Option<String>,
    /// Who is signed in, as the person would name it, such as an email or a site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in_as: Option<String>,
    #[serde(flatten)]
    pub details: D,
}

/// What a plugin's sign-in details say of who is signed in, for its status to name.
pub trait SignedInAs {
    fn signed_in_as(&self) -> Option<String>;
}

impl<D: SignedInAs> SignInStatus<D> {
    /// What asking the service as the signed-in account found. A spent rate
    /// limit or a refusal of that one request still means the sign-in works,
    /// and a sign-in with its secret gone needs doing again.
    pub fn checked<T, S: Service>(
        configured: bool,
        details: D,
        check: &Result<T, ServiceError<S>>,
    ) -> Self {
        let (ok, auth_failed) = match check {
            Ok(_) | Err(ServiceError::RateLimited { .. } | ServiceError::Forbidden(_)) => {
                (true, false)
            }
            Err(ServiceError::Auth(_)) => (false, true),
            Err(ServiceError::Unconfigured) => (false, configured),
            Err(_) => (false, false),
        };
        let message = match check {
            Ok(_) => None,
            Err(ServiceError::Unconfigured) if !configured => None,
            Err(error) => Some(error.to_string()),
        };
        Self {
            configured,
            ok,
            auth_failed,
            message,
            signed_in_as: details.signed_in_as().filter(|_| configured),
            details,
        }
    }
}

/// `ankit in Acme, ankit in Side`, for a service with workspaces.
pub fn people_in<'a>(workspaces: impl Iterator<Item = (&'a str, &'a str)>) -> Option<String> {
    let named: Vec<String> = workspaces
        .map(|(person, workspace)| format!("{person} in {workspace}"))
        .collect();
    (!named.is_empty()).then(|| named.join(", "))
}

pub fn require_token<S>(raw: &str, empty_message: &str) -> Result<String, ServiceError<S>> {
    let token = raw.trim().to_string();
    if token.is_empty() {
        return Err(ServiceError::BadArg(empty_message.into()));
    }
    Ok(token)
}

pub async fn account_signed_in<D, E, Fut>(
    sign_in: impl Future<Output = Result<String, E>>,
    status: impl FnOnce() -> Fut,
) -> PluginResult<Value>
where
    D: Serialize,
    E: Into<PluginError>,
    Fut: Future<Output = D>,
{
    let id = sign_in.await.map_err(Into::into)?;
    reply(crate::account::as_account(Some(id), status()).await)
}

pub async fn browser_stream<D, E, StatusFut>(
    method: &str,
    sink: &StreamSink,
    sign_in: impl Future<Output = Result<(), E>>,
    status: impl FnOnce() -> StatusFut,
) -> PluginResult<()>
where
    D: Serialize,
    E: Into<PluginError>,
    StatusFut: Future<Output = D>,
{
    match method {
        "signInWithBrowser" => {
            sign_in.await.map_err(Into::into)?;
            sink.send(reply(status().await)?)
        }
        _ => Err(PluginError::unknown_method(method)),
    }
}
