use std::future::Future;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use sikemux_calls::streams::StreamParams;
use sikemux_calls::{call, Call};
use sikemux_client::client::ClientError;
use sikemux_wire::protocol::{ErrorKind, PermissionMode};
use tokio::sync::{mpsc, oneshot};

use super::types::{Ask, Asks, NewChat, Watch};
use crate::hosts::Place;
use crate::reads::Read;

#[derive(Clone, Debug)]
pub struct CallError {
    pub kind: Option<ErrorKind>,
    pub message: String,
    pub detail: Option<Value>,
    pub gone: bool,
}

impl CallError {
    pub(super) fn gone() -> Self {
        Self {
            kind: None,
            message: "the core is not connected".into(),
            detail: None,
            gone: true,
        }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<CallError> for String {
    fn from(error: CallError) -> Self {
        error.message
    }
}

impl From<String> for CallError {
    fn from(message: String) -> Self {
        Self {
            kind: None,
            message,
            detail: None,
            gone: false,
        }
    }
}

impl From<&str> for CallError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<ClientError> for CallError {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::Refused {
                kind,
                message,
                detail,
            } => Self {
                kind: Some(kind),
                message,
                detail,
                gone: false,
            },
            ClientError::Disconnected | ClientError::TimedOut | ClientError::Offline => Self {
                kind: None,
                message: error.to_string(),
                detail: None,
                gone: true,
            },
            other => other.to_string().into(),
        }
    }
}

pub struct Method {
    pub(super) name: &'static str,
    pub(super) params: Value,
}

impl Method {
    #[cfg(test)]
    pub(crate) fn name(&self) -> &'static str {
        self.name
    }

    pub(super) fn of<C: Call>(params: C::Params) -> Self
    where
        C::Params: Serialize,
    {
        let params = serde_json::to_value(params).unwrap_or_else(|error| {
            eprintln!(
                "sikemux: the params of {} did not write: {error}",
                C::METHOD
            );
            Value::Null
        });
        Self {
            name: C::METHOD,
            params,
        }
    }

    /// Agent id whose pending permission-mode switch must settle before this call hits the wire.
    pub(super) fn mode_barrier_agent(&self) -> Option<&str> {
        match self.name {
            call::RetryFailed::METHOD | call::SendGuestMessage::METHOD => {
                self.params.get("agentId").and_then(Value::as_str)
            }
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn params_of<C: Call>(&self) -> Option<C::Params>
    where
        C::Params: DeserializeOwned,
    {
        let params = (self.name == C::METHOD).then(|| self.params.clone())?;
        serde_json::from_value(params).ok()
    }
}

pub fn typed_call<C: Call>(params: C::Params) -> Ask
where
    C::Params: Serialize,
{
    Ask::Call(Method::of::<C>(params))
}

pub struct Part {
    pub items: Vec<Value>,
    pub done: bool,
    pub error: Option<Value>,
}

pub struct Streaming {
    pub parts: mpsc::UnboundedReceiver<Part>,
    stream: u64,
    target: Target,
}

impl Drop for Streaming {
    fn drop(&mut self) {
        self.target.call_typed::<call::StreamCancel>(StreamParams {
            stream: Some(self.stream),
        });
    }
}

#[derive(Clone)]
pub struct Target {
    asks: Asks,
    place: Place,
}

impl Target {
    pub fn new(asks: &Asks, place: Place) -> Self {
        Self {
            asks: asks.clone(),
            place,
        }
    }

    pub fn here(asks: &Asks) -> Self {
        Self::new(asks, Place::This)
    }

    pub fn place(&self) -> &Place {
        &self.place
    }

    pub fn asks(&self) -> &Asks {
        &self.asks
    }

    pub fn ask(&self, ask: Ask) {
        let _ = self.asks.send(match &self.place {
            Place::This => ask,
            Place::Account(host) => Ask::On(host.clone(), Box::new(ask)),
        });
    }

    pub fn request_typed<C: Call>(
        &self,
        params: C::Params,
    ) -> impl Future<Output = Result<C::Answer, String>> + use<C>
    where
        C::Params: Serialize,
        C::Answer: DeserializeOwned,
    {
        let called = self.try_request_typed::<C>(params);
        async move { Ok(called.await?) }
    }

    pub fn try_request_typed<C: Call>(
        &self,
        params: C::Params,
    ) -> impl Future<Output = Result<C::Answer, CallError>> + use<C>
    where
        C::Params: Serialize,
        C::Answer: DeserializeOwned,
    {
        let (reply, answer) = oneshot::channel();
        self.ask(Ask::Request(Method::of::<C>(params), reply));
        async move {
            let answer = answer.await.map_err(|_| CallError::gone())??;
            serde_json::from_value(answer).map_err(|error| {
                let said = format!("the core's answer to {} did not read: {error}", C::METHOD);
                eprintln!("sikemux: {said}");
                said.into()
            })
        }
    }

    pub fn watch<C: Call>(&self, read: Read, params: C::Params)
    where
        C::Params: Serialize,
    {
        self.watch_with::<C>(read, params, None);
    }

    pub fn watch_folder<C: Call>(&self, read: Read, params: C::Params, folder: String)
    where
        C::Params: Serialize,
    {
        self.watch_with::<C>(read, params, Some(folder));
    }

    fn watch_with<C: Call>(&self, read: Read, params: C::Params, folder: Option<String>)
    where
        C::Params: Serialize,
    {
        debug_assert_eq!(read.method(), C::METHOD);
        let params = Method::of::<C>(params).params;
        self.ask(Ask::Watch(self.asks.seat(read), Watch::new(params, folder)));
    }

    pub fn watch_plain(&self, read: Read) {
        self.ask(Ask::Watch(
            self.asks.seat(read),
            Watch::new(json!({}), None),
        ));
    }

    pub fn unwatch(&self, read: Read) {
        self.ask(Ask::Unwatch(self.asks.seat(read)));
    }

    pub fn call_typed<C: Call>(&self, params: C::Params)
    where
        C::Params: Serialize,
    {
        self.ask(typed_call::<C>(params));
    }

    /// Sends `C` without surfacing refusal toasts, for background calls older cores may not know.
    pub fn call_quietly<C: Call>(&self, params: C::Params)
    where
        C::Params: Serialize,
    {
        let (answer, _) = oneshot::channel();
        self.ask(Ask::Request(Method::of::<C>(params), answer));
    }

    pub fn start_chat(
        &self,
        launcher: String,
        project: String,
        mode: Option<PermissionMode>,
        started: Option<oneshot::Sender<String>>,
    ) {
        self.start_chat_as(launcher, project, mode, (None, None), started);
    }

    pub fn open_new_chat(&self, launcher: String, project: String, mode: Option<PermissionMode>) {
        self.ask(Ask::StartChat(NewChat {
            launcher,
            project,
            mode,
            model: None,
            effort: None,
            started: None,
            by_person: true,
        }));
    }

    pub fn start_chat_as(
        &self,
        launcher: String,
        project: String,
        mode: Option<PermissionMode>,
        (model, effort): (Option<String>, Option<String>),
        started: Option<oneshot::Sender<String>>,
    ) {
        self.ask(Ask::StartChat(NewChat {
            launcher,
            project,
            mode,
            model,
            effort,
            started,
            by_person: false,
        }));
    }

    pub fn answer<C: Call>(&self, read: Read, params: C::Params)
    where
        C::Params: Serialize,
    {
        debug_assert_eq!(read.method(), C::METHOD);
        let params = Method::of::<C>(params).params;
        self.ask(Ask::Answer {
            seat: self.asks.seat(read),
            params,
        });
    }

    /// Asks for `read` once for this window, which the core already watches for all of them.
    pub(crate) fn answer_plain(&self, read: Read) {
        self.ask(Ask::Answer {
            seat: self.asks.seat(read),
            params: json!({}),
        });
    }

    pub fn stream<C: Call>(&self, params: impl FnOnce(u64) -> C::Params) -> Streaming
    where
        C::Params: Serialize,
    {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let stream = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (sender, parts) = mpsc::unbounded_channel();
        self.ask(Ask::Stream {
            stream,
            method: Method::of::<C>(params(stream)),
            parts: sender,
        });
        Streaming {
            parts,
            stream,
            target: self.clone(),
        }
    }

    pub fn deliverable_info(
        &self,
        params: sikemux_calls::harness::DeliverableInfoParams,
    ) -> impl Future<Output = Result<sikemux_view::chat::DeliverableSet, String>> + use<> {
        self.request_typed::<call::DeliverableInfo>(params)
    }

    pub fn share_deliverable(
        &self,
        params: sikemux_calls::harness::ShareDeliverableParams,
    ) -> impl Future<Output = Result<sikemux_calls::harness::DeliverableShareResult, String>> + use<>
    {
        self.request_typed::<call::ShareDeliverable>(params)
    }

    pub fn stop_deliverable_share(
        &self,
        params: sikemux_calls::harness::StopDeliverableShareParams,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        self.request_typed::<call::StopDeliverableShare>(params)
    }

    pub fn deliverable_shares(
        &self,
        params: sikemux_calls::harness::DeliverableSharesParams,
    ) -> impl Future<Output = Result<Vec<sikemux_view::chat::DeliverableShare>, String>> + use<>
    {
        self.request_typed::<call::DeliverableShares>(params)
    }

    pub fn thought_dump(
        &self,
        params: sikemux_view::intake::ThoughtDumpRequest,
    ) -> impl Future<Output = Result<sikemux_view::intake::ThoughtReceiptView, String>> + use<>
    {
        self.request_typed::<call::ThoughtDump>(params)
    }

    pub fn thought_receipt_action(
        &self,
        params: sikemux_view::intake::ThoughtReceiptActionRequest,
    ) -> impl Future<Output = Result<sikemux_view::intake::ThoughtReceiptView, String>> + use<>
    {
        self.request_typed::<call::ThoughtReceiptAction>(params)
    }

    pub fn thought_list(
        &self,
        params: sikemux_view::intake::ThoughtListRequest,
    ) -> impl Future<Output = Result<sikemux_view::intake::ThoughtListView, String>> + use<> {
        self.request_typed::<call::ThoughtList>(Some(params))
    }

    pub fn servers_list(
        &self,
    ) -> impl Future<Output = Result<Vec<sikemux_view::device::ServerAccountView>, String>> + use<>
    {
        self.request_typed::<call::ServersList>(sikemux_calls::params::NoParams {})
    }

    pub fn servers_discover(
        &self,
        params: sikemux_calls::servers::ServersDiscoverParams,
    ) -> impl Future<Output = Result<sikemux_calls::servers::ServerDiscoveryPreview, String>> + use<>
    {
        self.request_typed::<call::ServersDiscover>(params)
    }

    pub fn servers_add(
        &self,
        params: sikemux_calls::servers::ServersAddParams,
    ) -> impl Future<Output = Result<sikemux_view::device::ServerAccountView, String>> + use<> {
        self.request_typed::<call::ServersAdd>(params)
    }

    pub fn servers_sign_in(
        &self,
        params: sikemux_calls::servers::ServersSignInParams,
    ) -> impl Future<Output = Result<sikemux_calls::servers::ServerSignInPage, String>> + use<>
    {
        self.request_typed::<call::ServersSignIn>(params)
    }

    pub fn servers_sign_in_finish(
        &self,
        params: sikemux_calls::servers::ServerIdParams,
    ) -> impl Future<Output = Result<sikemux_view::device::ServerAccountView, String>> + use<> {
        self.request_typed::<call::ServersSignInFinish>(params)
    }

    pub fn servers_sign_in_cancel(
        &self,
        params: sikemux_calls::servers::ServerIdParams,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        self.request_typed::<call::ServersSignInCancel>(params)
    }

    pub fn servers_sign_out(
        &self,
        params: sikemux_calls::servers::ServerIdParams,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        self.request_typed::<call::ServersSignOut>(params)
    }

    pub fn servers_remove(
        &self,
        params: sikemux_calls::servers::ServerIdParams,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        self.request_typed::<call::ServersRemove>(params)
    }

    pub fn tailscale_shares(
        &self,
        params: Option<sikemux_calls::tailscale::TailscaleSharesParams>,
    ) -> impl Future<Output = Result<sikemux_calls::tailscale::TailscaleSharesView, String>> + use<>
    {
        self.request_typed::<call::TailscaleShares>(params)
    }

    pub fn tailscale_share_start(
        &self,
        params: sikemux_calls::tailscale::TailscaleShareStartParams,
    ) -> impl Future<Output = Result<sikemux_calls::tailscale::TailscaleShareOutcome, String>> + use<>
    {
        self.request_typed::<call::TailscaleShareStart>(params)
    }

    pub fn tailscale_share_stop(
        &self,
        params: sikemux_calls::tailscale::TailscaleShareStopParams,
    ) -> impl Future<Output = Result<sikemux_calls::tailscale::TailscaleShareStopResult, String>> + use<>
    {
        self.request_typed::<call::TailscaleShareStop>(params)
    }

    pub fn tailscale_funnel_start(
        &self,
        params: sikemux_calls::tailscale::TailscaleFunnelStartParams,
    ) -> impl Future<Output = Result<sikemux_calls::tailscale::TailscaleShareOutcome, String>> + use<>
    {
        self.request_typed::<call::TailscaleFunnelStart>(params)
    }

    pub fn tailscale_funnel_stop(
        &self,
        params: sikemux_calls::tailscale::TailscaleFunnelStopParams,
    ) -> impl Future<Output = Result<sikemux_calls::tailscale::TailscaleShareOutcome, String>> + use<>
    {
        self.request_typed::<call::TailscaleFunnelStop>(params)
    }

    pub fn tailscale_acknowledge_cert_log(
        &self,
    ) -> impl Future<Output = Result<sikemux_view::tailscale::TailscaleCapabilities, String>> + use<>
    {
        self.request_typed::<call::TailscaleAcknowledgeCertLog>(sikemux_calls::params::NoParams {})
    }

    #[allow(dead_code)]
    pub fn vault_login_match(
        &self,
        params: sikemux_calls::vault::VaultLoginMatchParams,
    ) -> impl Future<Output = Result<sikemux_calls::vault::VaultLoginMatchResult, String>> + use<>
    {
        self.request_typed::<call::VaultLoginMatch>(params)
    }

    #[allow(dead_code)]
    pub fn vault_login_update(
        &self,
        params: sikemux_calls::vault::VaultLoginUpdateParams,
    ) -> impl Future<Output = Result<sikemux_calls::vault::VaultEntrySummary, String>> + use<> {
        self.request_typed::<call::VaultLoginUpdate>(params)
    }

    #[allow(dead_code)]
    pub fn vault_never_list(&self) -> impl Future<Output = Result<Vec<String>, String>> + use<> {
        self.request_typed::<call::VaultNeverList>(sikemux_calls::params::NoParams {})
    }

    #[allow(dead_code)]
    pub fn vault_never_set(
        &self,
        params: sikemux_calls::vault::VaultNeverSetParams,
    ) -> impl Future<Output = Result<Vec<String>, String>> + use<> {
        self.request_typed::<call::VaultNeverSet>(params)
    }
}
