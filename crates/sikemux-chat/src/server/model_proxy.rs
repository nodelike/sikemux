//! The loopback proxy agents reach a connected model provider through. An agent holds a
//! token that works only while its process runs; the core puts the provider's key on each
//! request here, so the key never enters an agent's environment.

use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddrV4};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use hyper::body::Incoming;
use hyper::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::sync::Locked;
use sikemux_process::user_environment::shell_var;
use tokio::net::{TcpListener, TcpStream};

use sikemux_wire::protocol::ChatLaunch;

use super::Core;
use crate::agent_catalog::{self, ProviderUse};
use crate::launch::providers::{
    AnthropicAuth, Kind, Provider, Providers, MODEL_PROXY_SLOT, MODEL_TOKEN_SLOT,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const ACCEPT_RETRY: Duration = Duration::from_millis(50);
const X_API_KEY: HeaderName = HeaderName::from_static("x-api-key");
const X_GOOG_API_KEY: HeaderName = HeaderName::from_static("x-goog-api-key");
const X_SIKEMUX_AGENT_ID: HeaderName = HeaderName::from_static("x-sikemux-agent-id");
const X_SIKEMUX_SESSION_ID: HeaderName = HeaderName::from_static("x-sikemux-session-id");
const X_SIKEMUX_SHED_REASON: HeaderName = HeaderName::from_static("x-sikemux-shed-reason");

/// Headers about one connection, which stop at the proxy, with `host`, what the agent sent
/// as its key, and internal Sikemux routing headers that only the proxy may attach.
const NOT_FORWARDED: [&str; 13] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "host",
    "x-api-key",
    "x-goog-api-key",
    "x-sikemux-agent-id",
    "x-sikemux-session-id",
];

/// Metadata attached to a proxy grant for local/custom sticky KV-prefix routing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrantMetadata {
    pub agent_id: Option<String>,
    pub session_id: Option<String>,
}

/// Structured pre-first-byte shedding metadata returned by a local or custom upstream on HTTP 503.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamShed {
    pub provider_id: String,
    pub reason: Option<String>,
    pub retry_after_secs: Option<u64>,
}

/// By a token's digest, what the token may reach.
type Grants = Mutex<HashMap<Vec<u8>, Scope>>;

#[derive(Clone)]
struct Scope {
    /// The one provider the token is good for, or `None` for any that is connected.
    provider: Option<String>,
    /// Where its agent works, which decides whether an org's keys are good there.
    cwd: PathBuf,
    /// Stable agent identity for local/custom sticky KV-prefix routing.
    agent_id: Option<String>,
    /// Stable session identity for local/custom sticky KV-prefix routing.
    session_id: Option<String>,
}

#[derive(Default)]
pub struct ModelProxy {
    /// Bound when the first agent needs it, so a person with no provider pays nothing.
    serving: Mutex<Option<Serving>>,
    grants: Arc<Grants>,
}

#[derive(Clone, Copy)]
struct Serving {
    port: u16,
    #[cfg(unix)]
    fd: RawFd,
}

/// An agent's token, good until this is dropped.
pub struct Grant {
    token: String,
    provider: Option<String>,
    cwd: PathBuf,
    agent_id: Option<String>,
    session_id: Option<String>,
    grants: Arc<Grants>,
}

/// A [`Grant`] as the core that takes a running agent over is told it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptGrant {
    token: String,
    provider: Option<String>,
    #[serde(default)]
    cwd: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
}

impl Grant {
    /// Lets go of the token without revoking it, for this core to take the agent up again.
    pub fn hand_over(mut self) -> KeptGrant {
        KeptGrant {
            token: std::mem::take(&mut self.token),
            provider: self.provider.take(),
            cwd: std::mem::take(&mut self.cwd),
            agent_id: self.agent_id.take(),
            session_id: self.session_id.take(),
        }
    }

    /// What a core that replaces this one needs to keep the token good.
    pub fn kept(&self) -> KeptGrant {
        KeptGrant {
            token: self.token.clone(),
            provider: self.provider.clone(),
            cwd: self.cwd.clone(),
            agent_id: self.agent_id.clone(),
            session_id: self.session_id.clone(),
        }
    }
}

impl Drop for Grant {
    fn drop(&mut self) {
        if !self.token.is_empty() {
            self.grants.locked().remove(&digest(&self.token));
        }
    }
}

fn digest(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

impl ModelProxy {
    /// `launch` with the proxy's address and a new token in place of its slots, and the grant
    /// that keeps the token good. `None` for a launch that reaches its provider directly.
    pub fn grant_chat(
        &self,
        core: &Arc<Core>,
        launch: &ChatLaunch,
    ) -> Result<Option<(Grant, ChatLaunch)>, String> {
        let reads_any = agent_catalog::agent(&launch.provider)
            .is_some_and(|agent| matches!(agent.providers, Some(ProviderUse::Reads)));
        let picked = || {
            let providers = core.workspaces().providers()?;
            Some(providers.gemini_route(&launch.provider)?.id.clone())
        };
        let scope = (launch.model_provider.clone())
            .or_else(picked)
            .filter(|_| !reads_any);
        let mut resolved = launch.clone();
        let agent_id = (!launch.agent_id.is_empty()).then(|| launch.agent_id.clone());
        let session_id = launch
            .resume_id
            .clone()
            .filter(|id| !id.is_empty())
            .or_else(|| agent_id.clone());
        let grant = self.grant(
            core,
            &mut resolved.env,
            &mut resolved.args,
            scope,
            &launch.cwd,
            GrantMetadata {
                agent_id,
                session_id,
            },
        )?;
        Ok(grant.map(|grant| (grant, resolved)))
    }

    /// Puts the proxy's address and a new token in place of the slots in `env` and `args`,
    /// answering with the grant that keeps the token good, for `scope` or any connected
    /// provider, for an agent working in `cwd`. `None` for a launch that holds no slots.
    pub fn grant(
        &self,
        core: &Arc<Core>,
        env: &mut BTreeMap<String, String>,
        args: &mut [String],
        scope: Option<String>,
        cwd: &Path,
        meta: GrantMetadata,
    ) -> Result<Option<Grant>, String> {
        let needs_proxy = needs_proxy_slots(env, args);
        if !needs_proxy {
            return Ok(None);
        }
        let port = self
            .serving(core)
            .map_err(|error| format!("Sikemux could not reach the model provider: {error}"))?
            .port;
        let token = (core.chat_above().new_token)();
        self.grants.locked().insert(
            digest(&token),
            Scope {
                provider: scope.clone(),
                cwd: cwd.to_owned(),
                agent_id: meta.agent_id.clone(),
                session_id: meta.session_id.clone(),
            },
        );
        let origin = format!("http://{}:{port}", Ipv4Addr::LOCALHOST);
        let filled = |value: &str| {
            value
                .replace(MODEL_PROXY_SLOT, &origin)
                .replace(MODEL_TOKEN_SLOT, &token)
        };
        for value in env.values_mut() {
            *value = filled(value);
        }
        for arg in args {
            *arg = filled(arg);
        }
        if outbound_proxy().is_some() {
            let bypass = match shell_var("NO_PROXY").or_else(|| shell_var("no_proxy")) {
                Some(listed) => format!("{listed},{}", Ipv4Addr::LOCALHOST),
                None => Ipv4Addr::LOCALHOST.to_string(),
            };
            env.insert("NO_PROXY".into(), bypass.clone());
            env.insert("no_proxy".into(), bypass);
        }
        Ok(Some(Grant {
            token,
            provider: scope,
            cwd: cwd.to_owned(),
            agent_id: meta.agent_id,
            session_id: meta.session_id,
            grants: self.grants.clone(),
        }))
    }

    /// Makes the token of an agent an earlier core ran good here.
    pub fn restore(&self, kept: KeptGrant) -> Grant {
        self.grants.locked().insert(
            digest(&kept.token),
            Scope {
                provider: kept.provider.clone(),
                cwd: kept.cwd.clone(),
                agent_id: kept.agent_id.clone(),
                session_id: kept.session_id.clone(),
            },
        );
        Grant {
            token: kept.token,
            provider: kept.provider,
            cwd: kept.cwd,
            agent_id: kept.agent_id,
            session_id: kept.session_id,
            grants: self.grants.clone(),
        }
    }

    fn serving(&self, core: &Arc<Core>) -> std::io::Result<Serving> {
        let mut serving = self.serving.locked();
        if let Some(serving) = *serving {
            return Ok(serving);
        }
        let listener = std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
        let bound = self.serve(core, listener)?;
        *serving = Some(bound);
        Ok(bound)
    }

    fn serve(&self, core: &Arc<Core>, listener: std::net::TcpListener) -> std::io::Result<Serving> {
        listener.set_nonblocking(true)?;
        let listener = TcpListener::from_std(listener)?;
        let serving = Serving {
            port: listener.local_addr()?.port(),
            #[cfg(unix)]
            fd: listener.as_raw_fd(),
        };
        sikemux_base::runtime::spawn_task(accept(
            Arc::downgrade(core),
            self.grants.clone(),
            listener,
        ));
        Ok(serving)
    }

    /// The bound loopback port, if the proxy has been started.
    pub fn port(&self) -> Option<u16> {
        self.serving.locked().map(|serving| serving.port)
    }

    /// The listening socket, which a core that replaces this one keeps serving, so a running
    /// agent's address stays good. `None` before any agent has used the proxy.
    #[cfg(unix)]
    pub fn listener_fd(&self) -> Option<RawFd> {
        self.serving.locked().map(|serving| serving.fd)
    }

    /// Keeps serving the socket an earlier core handed over.
    ///
    /// # Safety
    /// `fd` is an open listening socket this process owns and nothing else will close.
    #[cfg(unix)]
    pub unsafe fn adopt(&self, core: &Arc<Core>, fd: RawFd) -> std::io::Result<()> {
        // SAFETY: the caller hands this descriptor over, open and owned by nothing else.
        let listener = unsafe { std::net::TcpListener::from_raw_fd(fd) };
        let bound = self.serve(core, listener)?;
        *self.serving.locked() = Some(bound);
        Ok(())
    }
}

async fn accept(core: Weak<Core>, grants: Arc<Grants>, listener: TcpListener) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(ACCEPT_RETRY).await;
            continue;
        };
        sikemux_base::runtime::spawn_task(connection(stream, core.clone(), grants.clone()));
    }
}

async fn connection(stream: TcpStream, core: Weak<Core>, grants: Arc<Grants>) {
    // A reply's small pieces go out as they come, not held back to fill a packet.
    let _ = stream.set_nodelay(true);
    let service = service_fn(move |request| {
        let core = core.clone();
        let grants = grants.clone();
        async move { Ok::<_, Infallible>(answer(&core, &grants, request).await) }
    });
    let _ = http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

async fn answer(
    core: &Weak<Core>,
    grants: &Grants,
    request: Request<Incoming>,
) -> Response<reqwest::Body> {
    match forward(core, grants, request).await {
        Ok(response) => response,
        Err((status, message)) => refusal(status, &message),
    }
}

/// In OpenAI's error shape, which every agent here can show.
fn refusal(status: StatusCode, message: &str) -> Response<reqwest::Body> {
    let body = serde_json::json!({ "error": { "message": message, "type": "sikemux_proxy" } });
    let mut response = Response::new(reqwest::Body::from(body.to_string()));
    *response.status_mut() = status;
    response
}

type Refused = (StatusCode, String);

fn refused(status: StatusCode, message: impl Into<String>) -> Refused {
    (status, message.into())
}

async fn forward(
    core: &Weak<Core>,
    grants: &Grants,
    request: Request<Incoming>,
) -> Result<Response<reqwest::Body>, Refused> {
    let scope = presented_token(request.headers())
        .and_then(|token| grants.locked().get(&digest(token)).cloned())
        .ok_or_else(|| {
            refused(
                StatusCode::UNAUTHORIZED,
                "This token's chat has ended, or Sikemux never issued it",
            )
        })?;
    let route = Route::of(request.uri().path())
        .filter(|route| (scope.provider.as_deref()).is_none_or(|only| only == route.provider))
        .ok_or_else(|| refused(StatusCode::FORBIDDEN, "This token is for another provider"))?;
    let provider_id = route.provider.to_owned();
    let core = core
        .upgrade()
        .ok_or_else(|| refused(StatusCode::SERVICE_UNAVAILABLE, "Sikemux is stopping"))?;
    let (provider, key) = provider_and_key(core.clone(), provider_id, scope.cwd.clone()).await?;
    let target = route
        .target(&provider, request.uri().query())
        .ok_or_else(|| refused(StatusCode::NOT_FOUND, "That provider has no such API"))?;
    let api = route.api;
    let (parts, body) = request.into_parts();
    forward_upstream(
        Some(&core),
        &provider,
        key.as_deref(),
        &scope,
        api,
        parts.method,
        target,
        parts.headers,
        reqwest::Body::wrap(body),
    )
    .await
}

fn needs_proxy_slots(env: &BTreeMap<String, String>, args: &[String]) -> bool {
    env.values()
        .any(|value| value.contains(MODEL_TOKEN_SLOT) || value.contains(MODEL_PROXY_SLOT))
        || args
            .iter()
            .any(|arg| arg.contains(MODEL_TOKEN_SLOT) || arg.contains(MODEL_PROXY_SLOT))
}

fn is_local_or_custom(provider: &Provider) -> bool {
    provider.kind == Kind::Local || provider.custom
}

fn prepare_upstream_headers(
    headers: &mut HeaderMap,
    api: Api,
    provider: &Provider,
    key: Option<&str>,
    scope: &Scope,
) -> Result<(), Refused> {
    for name in NOT_FORWARDED {
        headers.remove(name);
    }
    headers.remove(AUTHORIZATION);
    if let Some(key) = key {
        let (name, value) = provider_credential(api, provider, key)?;
        headers.insert(name, value);
    }
    if is_local_or_custom(provider) {
        if let Some(agent_id) = scope.agent_id.as_deref().filter(|s| !s.is_empty()) {
            if let Ok(value) = HeaderValue::from_str(agent_id) {
                headers.insert(X_SIKEMUX_AGENT_ID, value);
            }
        }
        if let Some(session_id) = scope.session_id.as_deref().filter(|s| !s.is_empty()) {
            if let Ok(value) = HeaderValue::from_str(session_id) {
                headers.insert(X_SIKEMUX_SESSION_ID, value);
            }
        }
    }
    Ok(())
}

pub(crate) fn parse_upstream_shed(
    provider_id: &str,
    status: StatusCode,
    headers: &HeaderMap,
) -> Option<UpstreamShed> {
    if status != StatusCode::SERVICE_UNAVAILABLE {
        return None;
    }
    let reason = headers
        .get(&X_SIKEMUX_SHED_REASON)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let retry_after_secs = headers
        .get(hyper::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .and_then(|s| s.parse::<u64>().ok());
    Some(UpstreamShed {
        provider_id: provider_id.to_owned(),
        reason,
        retry_after_secs,
    })
}

#[allow(clippy::too_many_arguments)]
async fn forward_upstream(
    core: Option<&Core>,
    provider: &Provider,
    key: Option<&str>,
    scope: &Scope,
    api: Api,
    method: hyper::Method,
    target: url::Url,
    mut headers: HeaderMap,
    body: reqwest::Body,
) -> Result<Response<reqwest::Body>, Refused> {
    prepare_upstream_headers(&mut headers, api, provider, key, scope)?;
    let upstream = client_for(provider.kind)
        .request(method, target)
        .headers(headers)
        .body(body)
        .send()
        .await
        .map_err(|_| {
            if provider.kind == Kind::Local {
                if let Some(core) = core {
                    core.workspaces()
                        .local_models
                        .trigger_reprobe("proxy_connect_error");
                }
            }
            refused(
                StatusCode::BAD_GATEWAY,
                format!("{} could not be reached", provider.label),
            )
        })?;
    let status = upstream.status();
    if let Some(shed) = parse_upstream_shed(&provider.id, status, upstream.headers()) {
        if is_local_or_custom(provider) {
            eprintln!(
                "sikemux model proxy: {} shed request with 503 (reason={}, retry_after_secs={:?})",
                shed.provider_id,
                shed.reason.as_deref().unwrap_or("unspecified"),
                shed.retry_after_secs,
            );
            if provider.kind == Kind::Local {
                if let Some(core) = core {
                    core.workspaces()
                        .local_models
                        .trigger_reprobe("proxy_503_shed");
                }
            }
        }
    } else if status == StatusCode::BAD_GATEWAY && provider.kind == Kind::Local {
        if let Some(core) = core {
            core.workspaces().local_models.trigger_reprobe("proxy_502");
        }
    }
    let mut response = Response::<reqwest::Body>::from(upstream);
    for name in NOT_FORWARDED {
        response.headers_mut().remove(name);
    }
    Ok(response)
}

fn resolve_key_outcome(
    provider: Arc<Provider>,
    key: Option<String>,
) -> Result<(Arc<Provider>, Option<String>), Refused> {
    match key {
        Some(key) => Ok((provider, Some(key))),
        None if provider.key.is_none() => Ok((provider, None)),
        None => Err(refused(
            StatusCode::UNAUTHORIZED,
            format!("Connect {} in Settings to run chats on it", provider.label),
        )),
    }
}

/// Blocks, as reading a key can start the Keychain, so it runs off the async threads.
async fn provider_and_key(
    core: Arc<Core>,
    id: String,
    cwd: PathBuf,
) -> Result<(Arc<Provider>, Option<String>), Refused> {
    let found = sikemux_base::runtime::spawn_blocking(move || {
        let providers: &Providers = core.workspaces().providers()?;
        let provider = providers.find(&id)?;
        if let Some(org) = &provider.org {
            if (core.workspace_above().project_org)(&core, &cwd).as_deref() != Some(&org.id) {
                return Some(Err(org_only(&org.name)));
            }
        }
        let key = provider.key.as_ref().and_then(|_| providers.key(&id));
        Some(Ok((provider, key)))
    })
    .await;
    match found {
        Ok(Some(Err(refusal))) => Err(refused(StatusCode::FORBIDDEN, refusal)),
        Ok(Some(Ok((provider, key)))) => resolve_key_outcome(provider, key),
        _ => Err(refused(
            StatusCode::NOT_FOUND,
            "Sikemux no longer knows this provider",
        )),
    }
}

/// Why an org's provider does not run outside the projects shared with that org.
pub fn org_only(org: &str) -> String {
    format!("{org}'s key runs only in projects shared with {org}")
}

fn presented_token(headers: &HeaderMap) -> Option<&str> {
    let bearer = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    bearer
        .or_else(|| headers.get(X_API_KEY)?.to_str().ok())
        .or_else(|| headers.get(X_GOOG_API_KEY)?.to_str().ok())
}

fn provider_credential(
    api: Api,
    provider: &Provider,
    key: &str,
) -> Result<(HeaderName, HeaderValue), Refused> {
    let (name, value) = match (api, provider.anthropic.as_ref().map(|api| api.auth)) {
        (Api::Anthropic, Some(AnthropicAuth::XApiKey)) => (X_API_KEY, key.to_owned()),
        (Api::Gemini, _) => (X_GOOG_API_KEY, key.to_owned()),
        _ => (AUTHORIZATION, format!("Bearer {key}")),
    };
    let mut value = HeaderValue::from_str(&value).map_err(|_| {
        refused(
            StatusCode::BAD_GATEWAY,
            format!("The key saved for {} cannot be sent", provider.label),
        )
    })?;
    value.set_sensitive(true);
    Ok((name, value))
}

#[derive(Clone, Copy)]
enum Api {
    OpenAi,
    Anthropic,
    Gemini,
}

/// What a request's path names: `/<provider>/<api>/<the rest of the provider's path>`.
struct Route<'a> {
    provider: &'a str,
    api: Api,
    rest: &'a str,
}

impl<'a> Route<'a> {
    fn of(path: &'a str) -> Option<Self> {
        let mut parts = path.strip_prefix('/')?.splitn(3, '/');
        let provider = parts.next()?;
        let api = match parts.next()? {
            "openai" => Api::OpenAi,
            "anthropic" => Api::Anthropic,
            "gemini" => Api::Gemini,
            _ => return None,
        };
        Some(Self {
            provider,
            api,
            rest: parts.next().unwrap_or_default(),
        })
    }

    /// The provider's address for this request. Must stay on the provider's own host, since
    /// the key goes wherever this points.
    fn target(&self, provider: &Provider, query: Option<&str>) -> Option<url::Url> {
        let base = match self.api {
            Api::OpenAi => provider.openai.as_str(),
            Api::Anthropic => provider.anthropic.as_ref()?.url.as_str(),
            Api::Gemini => provider.gemini.as_deref()?,
        };
        let mut text = format!("{}/{}", base.trim_end_matches('/'), self.rest);
        if let Some(query) = query {
            text.push('?');
            text.push_str(query);
        }
        let target = url::Url::parse(&text).ok()?;
        (target.origin() == url::Url::parse(base).ok()?.origin()).then_some(target)
    }
}

/// The proxy an agent would have gone through itself, from the person's shell, as a core
/// opened from the Dock has none of its variables.
fn outbound_proxy() -> Option<String> {
    ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
        .into_iter()
        .find_map(shell_var)
}

fn client_for(kind: crate::launch::providers::Kind) -> &'static reqwest::Client {
    match kind {
        crate::launch::providers::Kind::Local => local_client(),
        crate::launch::providers::Kind::Api | crate::launch::providers::Kind::Plan => client(),
    }
}

fn local_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .no_gzip()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .unwrap_or_default()
    })
}

/// Passes the provider's bytes as they are, follows no redirect so the key cannot be carried
/// to another host, and has no overall limit since a streamed reply can run for many minutes.
fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let mut builder = reqwest::Client::builder()
            .no_gzip()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT);
        if let Some(proxy) = outbound_proxy().and_then(|url| reqwest::Proxy::all(url).ok()) {
            let loopback = "localhost,127.0.0.1,::1";
            let exempt = match shell_var("NO_PROXY").or_else(|| shell_var("no_proxy")) {
                Some(listed) => format!("{listed},{loopback}"),
                None => loopback.to_owned(),
            };
            builder = builder.proxy(proxy.no_proxy(reqwest::NoProxy::from_string(&exempt)));
        }
        builder.build().unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::providers::{catalogue, Custom};

    #[test]
    fn keyless_local_provider_succeeds_without_key_and_keyed_provider_returns_401() {
        let ollama = catalogue()
            .iter()
            .find(|p| p.id == "ollama")
            .expect("ollama")
            .clone();
        let (provider, key) = resolve_key_outcome(ollama, None).expect("keyless local allowed");
        assert_eq!(provider.id, "ollama");
        assert!(key.is_none());

        let groq = catalogue()
            .iter()
            .find(|p| p.key.is_some())
            .expect("keyed provider")
            .clone();
        let err = match resolve_key_outcome(groq, None) {
            Ok(_) => panic!("missing key must fail"),
            Err(err) => err,
        };
        assert_eq!(err.0, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn prepare_upstream_headers_strips_internal_proxy_tokens_for_keyless_local() {
        let local = Custom {
            id: "local-test".to_owned(),
            label: "Local Test".to_owned(),
            base_url: "http://127.0.0.1:18080/v1".to_owned(),
            keyed: false,
            responses: true,
            anthropic: None,
        }
        .provider();
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_static("Bearer sikemux-secret-grant-token"),
        );
        headers.insert(
            X_API_KEY,
            HeaderValue::from_static("sikemux-secret-grant-token"),
        );
        headers.insert(
            X_GOOG_API_KEY,
            HeaderValue::from_static("sikemux-secret-grant-token"),
        );
        headers.insert(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static("application/json"),
        );

        let empty_scope = Scope {
            provider: None,
            cwd: PathBuf::new(),
            agent_id: None,
            session_id: None,
        };
        prepare_upstream_headers(&mut headers, Api::OpenAi, &local, None, &empty_scope)
            .expect("strip headers for keyless local");
        assert!(!headers.contains_key(AUTHORIZATION));
        assert!(!headers.contains_key(X_API_KEY));
        assert!(!headers.contains_key(X_GOOG_API_KEY));
        assert_eq!(
            headers
                .get("content-type")
                .and_then(|value| value.to_str().ok()),
            Some("application/json")
        );

        let keyed = catalogue()
            .iter()
            .find(|p| p.key.is_some())
            .expect("keyed provider");
        let mut keyed_headers = HeaderMap::new();
        keyed_headers.insert(
            AUTHORIZATION,
            HeaderValue::from_static("Bearer sikemux-secret-grant-token"),
        );
        prepare_upstream_headers(
            &mut keyed_headers,
            Api::OpenAi,
            keyed,
            Some("sk-real-key"),
            &empty_scope,
        )
        .expect("attach provider key");
        assert_eq!(
            keyed_headers
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer sk-real-key")
        );
    }

    #[test]
    fn sticky_kv_headers_attach_only_for_local_and_custom_upstreams() {
        let scope = Scope {
            provider: None,
            cwd: PathBuf::from("/tmp/repo"),
            agent_id: Some("agent-123".to_owned()),
            session_id: Some("sess-456".to_owned()),
        };

        let local = Custom {
            id: "ollama".to_owned(),
            label: "Ollama".to_owned(),
            base_url: "http://127.0.0.1:11434/v1".to_owned(),
            keyed: false,
            responses: true,
            anthropic: None,
        }
        .provider();
        let mut local_headers = HeaderMap::new();
        local_headers.insert(
            X_SIKEMUX_AGENT_ID,
            HeaderValue::from_static("spoofed-agent"),
        );
        prepare_upstream_headers(&mut local_headers, Api::OpenAi, &local, None, &scope)
            .expect("local headers");
        assert_eq!(
            local_headers
                .get(&X_SIKEMUX_AGENT_ID)
                .and_then(|v| v.to_str().ok()),
            Some("agent-123")
        );
        assert_eq!(
            local_headers
                .get(&X_SIKEMUX_SESSION_ID)
                .and_then(|v| v.to_str().ok()),
            Some("sess-456")
        );

        let custom_remote = Custom {
            id: "fleet-router".to_owned(),
            label: "Fleet Router".to_owned(),
            base_url: "https://router.internal.example/v1".to_owned(),
            keyed: true,
            responses: true,
            anthropic: None,
        }
        .provider();
        assert!(custom_remote.custom);
        let mut custom_headers = HeaderMap::new();
        prepare_upstream_headers(
            &mut custom_headers,
            Api::OpenAi,
            &custom_remote,
            Some("sk-router"),
            &scope,
        )
        .expect("custom headers");
        assert_eq!(
            custom_headers
                .get(&X_SIKEMUX_AGENT_ID)
                .and_then(|v| v.to_str().ok()),
            Some("agent-123")
        );
        assert_eq!(
            custom_headers
                .get(&X_SIKEMUX_SESSION_ID)
                .and_then(|v| v.to_str().ok()),
            Some("sess-456")
        );

        let cloud = catalogue()
            .iter()
            .find(|p| p.kind != Kind::Local && !p.custom)
            .expect("cloud provider");
        let mut cloud_headers = HeaderMap::new();
        cloud_headers.insert(
            X_SIKEMUX_AGENT_ID,
            HeaderValue::from_static("spoofed-agent"),
        );
        cloud_headers.insert(
            X_SIKEMUX_SESSION_ID,
            HeaderValue::from_static("spoofed-session"),
        );
        prepare_upstream_headers(
            &mut cloud_headers,
            Api::OpenAi,
            cloud,
            Some("sk-cloud"),
            &scope,
        )
        .expect("cloud headers");
        assert!(!cloud_headers.contains_key(&X_SIKEMUX_AGENT_ID));
        assert!(!cloud_headers.contains_key(&X_SIKEMUX_SESSION_ID));
    }

    #[test]
    fn parse_upstream_shed_extracts_503_reason_and_retry_after() {
        let mut headers = HeaderMap::new();
        headers.insert(
            X_SIKEMUX_SHED_REASON,
            HeaderValue::from_static("kv_cache_full"),
        );
        headers.insert(hyper::header::RETRY_AFTER, HeaderValue::from_static("12"));

        assert_eq!(
            parse_upstream_shed("local-router", StatusCode::OK, &headers),
            None
        );
        assert_eq!(
            parse_upstream_shed("local-router", StatusCode::SERVICE_UNAVAILABLE, &headers),
            Some(UpstreamShed {
                provider_id: "local-router".to_owned(),
                reason: Some("kv_cache_full".to_owned()),
                retry_after_secs: Some(12),
            })
        );
    }

    #[test]
    fn kept_grant_round_trip_and_slot_detection_cover_args_and_env() {
        let env = BTreeMap::new();
        let args = vec![format!(
            "model_providers.ollama.base_url=\"{MODEL_PROXY_SLOT}/ollama/openai\""
        )];
        assert!(needs_proxy_slots(&env, &args));
        assert!(!needs_proxy_slots(&env, &["--model".to_owned()]));

        let proxy = ModelProxy::default();
        let kept = KeptGrant {
            token: "handover-token-123".to_owned(),
            provider: Some("ollama".to_owned()),
            cwd: PathBuf::from("/tmp/repo"),
            agent_id: Some("agent-99".to_owned()),
            session_id: Some("sess-88".to_owned()),
        };
        let encoded = serde_json::to_string(&kept).expect("serialize");
        let decoded: KeptGrant = serde_json::from_str(&encoded).expect("deserialize");
        let restored = proxy.restore(decoded);
        let scope = proxy
            .grants
            .locked()
            .get(&digest("handover-token-123"))
            .cloned()
            .expect("restored scope");
        assert_eq!(scope.agent_id.as_deref(), Some("agent-99"));
        assert_eq!(scope.session_id.as_deref(), Some("sess-88"));
        let re_kept = restored.hand_over();
        assert_eq!(re_kept.token, "handover-token-123");
        assert_eq!(re_kept.provider.as_deref(), Some("ollama"));
        assert_eq!(re_kept.agent_id.as_deref(), Some("agent-99"));
        assert_eq!(re_kept.session_id.as_deref(), Some("sess-88"));
        assert!(proxy
            .grants
            .locked()
            .contains_key(&digest("handover-token-123")));

        let legacy: KeptGrant = serde_json::from_str(r#"{"token":"old-tok","provider":"ollama"}"#)
            .expect("legacy json without sticky fields");
        assert_eq!(legacy.agent_id, None);
        assert_eq!(legacy.session_id, None);
    }

    #[test]
    fn omlx_anthropic_and_responses_proxy_routes_and_auth_headers_work_keyless_and_keyed() {
        use crate::launch::providers::{AnthropicApi, KeySpec, CUSTOM_KEY_ENV};

        let mut omlx = Custom {
            id: "omlx".to_owned(),
            label: "oMLX".to_owned(),
            base_url: "http://127.0.0.1:8000/v1".to_owned(),
            keyed: false,
            responses: true,
            anthropic: Some("http://127.0.0.1:8000".to_owned()),
        }
        .provider();
        omlx.custom = false;
        omlx.anthropic = Some(AnthropicApi {
            url: "http://127.0.0.1:8000".to_owned(),
            auth: AnthropicAuth::Bearer,
        });

        let messages_route = Route::of("/omlx/anthropic/v1/messages").expect("anthropic route");
        assert_eq!(
            messages_route
                .target(&omlx, None)
                .map(|url| url.to_string())
                .as_deref(),
            Some("http://127.0.0.1:8000/v1/messages")
        );

        let responses_route = Route::of("/omlx/openai/responses").expect("responses route");
        assert_eq!(
            responses_route
                .target(&omlx, None)
                .map(|url| url.to_string())
                .as_deref(),
            Some("http://127.0.0.1:8000/v1/responses")
        );

        let scope = Scope {
            provider: Some("omlx".to_owned()),
            cwd: PathBuf::from("/tmp/repo"),
            agent_id: Some("agent-1".to_owned()),
            session_id: Some("sess-1".to_owned()),
        };

        // Keyless auto-discovered oMLX: strip proxy auth headers completely.
        let mut keyless_headers = HeaderMap::new();
        keyless_headers.insert(
            AUTHORIZATION,
            HeaderValue::from_static("Bearer sikemux-minted-token"),
        );
        keyless_headers.insert(X_API_KEY, HeaderValue::from_static("stale-key"));
        prepare_upstream_headers(&mut keyless_headers, Api::Anthropic, &omlx, None, &scope)
            .expect("keyless anthropic headers");
        assert!(!keyless_headers.contains_key(AUTHORIZATION));
        assert!(!keyless_headers.contains_key(X_API_KEY));

        // Keyed oMLX (e.g. drop-in manifest or Settings): forward real Bearer key for both APIs.
        omlx.key = Some(KeySpec {
            env: vec![CUSTOM_KEY_ENV.to_owned()],
            check: "http://127.0.0.1:8000/v1/models".to_owned(),
        });
        for api in [Api::Anthropic, Api::OpenAi] {
            let mut keyed_headers = HeaderMap::new();
            keyed_headers.insert(
                AUTHORIZATION,
                HeaderValue::from_static("Bearer sikemux-minted-token"),
            );
            keyed_headers.insert(X_API_KEY, HeaderValue::from_static("stale-key"));
            prepare_upstream_headers(
                &mut keyed_headers,
                api,
                &omlx,
                Some("omlx-api-secret"),
                &scope,
            )
            .expect("keyed headers");
            assert_eq!(
                keyed_headers
                    .get(AUTHORIZATION)
                    .and_then(|value| value.to_str().ok()),
                Some("Bearer omlx-api-secret")
            );
            assert!(!keyed_headers.contains_key(X_API_KEY));
        }
    }
}
