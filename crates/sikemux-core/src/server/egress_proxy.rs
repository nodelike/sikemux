//! Lazy-bound loopback HTTP/CONNECT egress proxy coupled live to `space::taint` and org policy.
//!
//! Zero startup overhead and zero idle memory until the first sandboxed session requests a grant.
//! Every HTTP request and HTTPS `CONNECT` tunnel passes four mandatory checks:
//! 1. SSRF, DNS-rebinding, cloud IMDS, NAT64 (`64:ff9b::/96`), IPv4-mapped (`::ffff:0:0/96`),
//!    CGNAT (`100.64.0.0/10`), RFC 1918, loopback, and obfuscated-IP-literal blocking.
//! 2. Live `space::taint` lethal-trifecta and org `EgressMode` (`Offline` / `AllowlistOnly`) check.
//! 3. Package-registry read-only enforcement, webhook/paste exfil blocking, credential sentinel &
//!    high-entropy URL/header inspection, and non-80/443 `CONNECT` port blocking.
//! 4. Tainted per-agent outbound byte-volume circuit breaker and structured audit ring buffer.

use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use hyper::body::Incoming;
use hyper::header::{HeaderMap, HeaderName, HeaderValue, PROXY_AUTHORIZATION};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_drivers::policy::{EgressMode, OrgAutonomyPolicy};
use sikemux_process::sync::Locked;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use super::parts::Parts;
use super::space::taint::TaintState;
use super::Core;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const ACCEPT_RETRY: Duration = Duration::from_millis(50);
const MAX_AUDIT_EVENTS: usize = 512;
const DEFAULT_TAINTED_UPLOAD_LIMIT_BYTES: u64 = 5 * 1024 * 1024;
const HIGH_ENTROPY_MIN_TOKEN_LEN: usize = 256;
const HIGH_ENTROPY_THRESHOLD_BITS: f64 = 4.2;

const NOT_FORWARDED: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

const METADATA_HOSTS: [&str; 6] = [
    "metadata.google.internal",
    "metadata.goog",
    "metadata",
    "instance-data",
    "instance-data.ec2.internal",
    "metadata.azure.internal",
];

/// Package/artifact registries restricted to read-only pulls unless explicitly approved.
const PACKAGE_REGISTRY_HOSTS: [&str; 15] = [
    "registry.npmjs.org",
    "npm.pkg.github.com",
    "upload.pypi.org",
    "pypi.org",
    "files.pythonhosted.org",
    "crates.io",
    "static.crates.io",
    "index.crates.io",
    "rubygems.org",
    "huggingface.co",
    "proxy.golang.org",
    "maven.pkg.github.com",
    "nuget.pkg.github.com",
    "ghcr.io",
    "registry-1.docker.io",
];

/// Upload-only endpoints blocked even on `CONNECT` unless explicitly approved.
const UPLOAD_ONLY_REGISTRY_HOSTS: [&str; 1] = ["upload.pypi.org"];

/// Common webhook, paste, gist, file-drop, and OOB exfiltration hosts blocked when tainted.
const EXFIL_SINK_DOMAINS: [&str; 21] = [
    "webhook.site",
    "requestbin.com",
    "requestbin.net",
    "pipedream.net",
    "hookbin.com",
    "beeceptor.com",
    "pastebin.com",
    "hastebin.com",
    "dpaste.org",
    "ix.io",
    "0x0.st",
    "transfer.sh",
    "file.io",
    "gist.github.com",
    "ngrok.io",
    "ngrok-free.app",
    "trycloudflare.com",
    "interact.sh",
    "oastify.com",
    "burpcollaborator.net",
    "canarytokens.com",
];

/// Credential prefixes scrubbed/blocked if seen in outbound URLs or headers.
const CREDENTIAL_SENTINELS: [&str; 12] = [
    "sikemux_",
    "sk-ant-",
    "sk-proj-",
    "sk-live-",
    "ghp_",
    "gho_",
    "ghs_",
    "github_pat_",
    "AKIA",
    "xoxb-",
    "xoxp-",
    "glpat-",
];

/// One active session grant keyed by the SHA-256 digest of its ephemeral proxy token.
#[derive(Clone, Debug)]
struct Scope {
    agent_id: String,
    cwd: PathBuf,
    approved_hosts: HashSet<String>,
    tainted_bytes_sent: Arc<AtomicU64>,
    tainted_upload_limit: u64,
}

/// Snapshot of an egress grant persisted across zero-downtime core handover.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct KeptEgressGrant {
    digest: Vec<u8>,
    agent_id: String,
    cwd: PathBuf,
    #[serde(default)]
    approved_hosts: Vec<String>,
}

/// Decision recorded in the proxy's bounded audit ring buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EgressAuditDecision {
    Allowed,
    Blocked,
}

/// Structured audit entry for every proxied request/tunnel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EgressAuditEvent {
    pub timestamp_ms: u64,
    pub agent_id: String,
    pub method: String,
    pub target: String,
    pub decision: EgressAuditDecision,
    pub reason: String,
    pub bytes_sent: u64,
}

/// Live RAII grant keeping an ephemeral proxy token valid while a child process or session lives.
pub(crate) struct EgressGrant {
    grants: Arc<Mutex<HashMap<Vec<u8>, Scope>>>,
    digest: Vec<u8>,
    token: String,
    port: u16,
    agent_id: String,
    cwd: PathBuf,
}

impl EgressGrant {
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn proxy_url(&self) -> String {
        format!("http://ag:{}@127.0.0.1:{}", self.token, self.port)
    }

    /// Environment variables routing child HTTP/HTTPS traffic through this loopback proxy.
    ///
    /// When `allow_loopback_no_proxy` is true (e.g. macOS Seatbelt with per-port loopback rules),
    /// `NO_PROXY` exempts loopback while Seatbelt restricts loopback strictly to allowed ports.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn env_vars(&self, allow_loopback_no_proxy: bool) -> Vec<(String, String)> {
        let no_proxy = if allow_loopback_no_proxy {
            "localhost,127.0.0.1,::1"
        } else {
            ""
        };
        self.env_vars_with_no_proxy(no_proxy)
    }

    /// Environment variables routing child HTTP/HTTPS traffic through this loopback proxy with an
    /// explicit `NO_PROXY` list (avoiding wildcard localhost bypasses where kernel per-port
    /// loopback enforcement is unavailable).
    pub(crate) fn env_vars_with_no_proxy(&self, no_proxy: &str) -> Vec<(String, String)> {
        let url = self.proxy_url();
        let no_proxy = no_proxy.to_owned();
        vec![
            ("HTTP_PROXY".to_owned(), url.clone()),
            ("HTTPS_PROXY".to_owned(), url.clone()),
            ("ALL_PROXY".to_owned(), url.clone()),
            ("http_proxy".to_owned(), url.clone()),
            ("https_proxy".to_owned(), url.clone()),
            ("all_proxy".to_owned(), url),
            ("NO_PROXY".to_owned(), no_proxy.clone()),
            ("no_proxy".to_owned(), no_proxy),
        ]
    }

    pub(crate) fn kept(&self) -> KeptEgressGrant {
        let approved_hosts = self
            .grants
            .locked()
            .get(&self.digest)
            .map(|scope| scope.approved_hosts.iter().cloned().collect())
            .unwrap_or_default();
        KeptEgressGrant {
            digest: self.digest.clone(),
            agent_id: self.agent_id.clone(),
            cwd: self.cwd.clone(),
            approved_hosts,
        }
    }
}

impl Drop for EgressGrant {
    fn drop(&mut self) {
        self.grants.locked().remove(&self.digest);
    }
}

struct Listener {
    port: u16,
    #[cfg(unix)]
    fd: RawFd,
}

/// Lazy-bound loopback HTTP/CONNECT egress proxy owned by `Core`.
pub(crate) struct EgressProxy {
    listener: Mutex<Option<Listener>>,
    grants: Arc<Mutex<HashMap<Vec<u8>, Scope>>>,
    audit: Arc<Mutex<VecDeque<EgressAuditEvent>>>,
    #[cfg(test)]
    test_upstream_override: Arc<Mutex<Option<SocketAddr>>>,
}

impl Default for EgressProxy {
    fn default() -> Self {
        Self {
            listener: Mutex::new(None),
            grants: Arc::new(Mutex::new(HashMap::new())),
            audit: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_AUDIT_EVENTS))),
            #[cfg(test)]
            test_upstream_override: Arc::new(Mutex::new(None)),
        }
    }
}

impl EgressProxy {
    /// Returns the bound loopback port if the proxy has been started, or `None` while idle.
    pub(crate) fn port(&self) -> Option<u16> {
        self.listener.locked().as_ref().map(|l| l.port)
    }

    /// Descriptor of the bound loopback listener for zero-downtime core handover.
    #[cfg(unix)]
    pub(crate) fn listener_fd(&self) -> Option<RawFd> {
        self.listener.locked().as_ref().map(|l| l.fd)
    }

    /// Adopts a listener handed over from the previous core so live grants survive restart.
    ///
    /// # Safety
    /// `fd` must be an open TCP listening socket inherited from the previous core.
    #[cfg(unix)]
    pub(crate) unsafe fn adopt(&self, core: &Arc<Core>, fd: RawFd) -> std::io::Result<()> {
        // SAFETY: caller guarantees `fd` is an open listening TCP socket inherited on handover.
        let std_listener = unsafe { std::net::TcpListener::from_raw_fd(fd) };
        std_listener.set_nonblocking(true)?;
        let port = std_listener.local_addr()?.port();
        let listener = TcpListener::from_std(std_listener)?;
        *self.listener.locked() = Some(Listener { port, fd });
        self.spawn_accept_loop(Arc::downgrade(core), listener);
        Ok(())
    }

    /// Issues an ephemeral token grant for `agent_id` in `cwd`, lazily binding `127.0.0.1:0`
    /// on the first call.
    pub(crate) async fn issue_grant(
        &self,
        core: &Arc<Core>,
        agent_id: &str,
        cwd: PathBuf,
    ) -> std::io::Result<EgressGrant> {
        let port = self.ensure_listening(core).await?;
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let digest = sha256_digest(&token);
        let scope = Scope {
            agent_id: agent_id.to_owned(),
            cwd: cwd.clone(),
            approved_hosts: HashSet::new(),
            tainted_bytes_sent: Arc::new(AtomicU64::new(0)),
            tainted_upload_limit: DEFAULT_TAINTED_UPLOAD_LIMIT_BYTES,
        };
        self.grants.locked().insert(digest.clone(), scope);
        Ok(EgressGrant {
            grants: Arc::clone(&self.grants),
            digest,
            token,
            port,
            agent_id: agent_id.to_owned(),
            cwd,
        })
    }

    /// Restores a grant carried over across a core handover.
    pub(crate) fn restore(&self, kept: KeptEgressGrant) -> EgressGrant {
        let port = self.port().unwrap_or(0);
        let scope = Scope {
            agent_id: kept.agent_id.clone(),
            cwd: kept.cwd.clone(),
            approved_hosts: kept.approved_hosts.into_iter().collect(),
            tainted_bytes_sent: Arc::new(AtomicU64::new(0)),
            tainted_upload_limit: DEFAULT_TAINTED_UPLOAD_LIMIT_BYTES,
        };
        self.grants.locked().insert(kept.digest.clone(), scope);
        EgressGrant {
            grants: Arc::clone(&self.grants),
            digest: kept.digest,
            token: String::new(),
            port,
            agent_id: kept.agent_id,
            cwd: kept.cwd,
        }
    }

    /// Explicitly approves a normalized host for every active grant belonging to `agent_id`
    /// (for example after a human approves an Ask override).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn approve_host_for_agent(&self, agent_id: &str, host: &str) {
        let normalized = normalize_host(host);
        if normalized.is_empty() {
            return;
        }
        let mut grants = self.grants.locked();
        for scope in grants.values_mut() {
            if scope.agent_id == agent_id {
                scope.approved_hosts.insert(normalized.clone());
            }
        }
    }

    /// Revokes all active grants held by `agent_id` when the agent closes.
    pub(crate) fn revoke_agent(&self, agent_id: &str) {
        self.grants
            .locked()
            .retain(|_, scope| scope.agent_id != agent_id);
    }

    /// Returns the most recent `limit` audit events (newest last).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn recent_audit(&self, limit: usize) -> Vec<EgressAuditEvent> {
        let ring = self.audit.locked();
        let skip = ring.len().saturating_sub(limit);
        ring.iter().skip(skip).cloned().collect()
    }

    async fn ensure_listening(&self, core: &Arc<Core>) -> std::io::Result<u16> {
        if let Some(port) = self.port() {
            return Ok(port);
        }
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let installed = {
            let mut guard = self.listener.locked();
            if let Some(existing) = guard.as_ref() {
                return Ok(existing.port);
            }
            #[cfg(unix)]
            let fd = listener.as_raw_fd();
            *guard = Some(Listener {
                port,
                #[cfg(unix)]
                fd,
            });
            true
        };
        if installed {
            self.spawn_accept_loop(Arc::downgrade(core), listener);
        }
        Ok(port)
    }

    fn spawn_accept_loop(&self, core: Weak<Core>, listener: TcpListener) {
        let grants = Arc::clone(&self.grants);
        let audit = Arc::clone(&self.audit);
        #[cfg(test)]
        let test_upstream_override = Arc::clone(&self.test_upstream_override);

        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _peer)) => {
                        let Some(core) = core.upgrade() else {
                            break;
                        };
                        let grants = Arc::clone(&grants);
                        let audit = Arc::clone(&audit);
                        #[cfg(test)]
                        let test_upstream_override = Arc::clone(&test_upstream_override);
                        tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let service = service_fn(move |req: Request<Incoming>| {
                                let core = Arc::clone(&core);
                                let grants = Arc::clone(&grants);
                                let audit = Arc::clone(&audit);
                                #[cfg(test)]
                                let test_upstream_override = Arc::clone(&test_upstream_override);
                                async move {
                                    let response = handle_request(
                                        core,
                                        grants,
                                        audit,
                                        req,
                                        #[cfg(test)]
                                        test_upstream_override,
                                    )
                                    .await;
                                    Ok::<Response<reqwest::Body>, Infallible>(response)
                                }
                            });
                            let _ = http1::Builder::new()
                                .preserve_header_case(true)
                                .title_case_headers(true)
                                .serve_connection(io, service)
                                .with_upgrades()
                                .await;
                        });
                    }
                    Err(_) => {
                        if core.upgrade().is_none() {
                            break;
                        }
                        tokio::time::sleep(ACCEPT_RETRY).await;
                    }
                }
            }
        });
    }
}

fn sha256_digest(token: &str) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hasher.finalize().to_vec()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn push_audit(audit: &Mutex<VecDeque<EgressAuditEvent>>, event: EgressAuditEvent) {
    let mut ring = audit.locked();
    if ring.len() >= MAX_AUDIT_EVENTS {
        let _ = ring.pop_front();
    }
    ring.push_back(event);
}

fn text_response(status: StatusCode, body: impl Into<String>) -> Response<reqwest::Body> {
    let body_text = body.into();
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .header("x-sikemux-egress-guard", "1")
        .header("connection", "close")
        .body(reqwest::Body::from(body_text))
        .unwrap_or_else(|_| Response::new(reqwest::Body::default()))
}

fn extract_proxy_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(PROXY_AUTHORIZATION)?.to_str().ok()?.trim();
    if let Some(bearer) = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
    {
        let trimmed = bearer.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(encoded) = raw
        .strip_prefix("Basic ")
        .or_else(|| raw.strip_prefix("basic "))
    {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .ok()?;
        let creds = String::from_utf8(decoded).ok()?;
        let (_, password) = creds.split_once(':')?;
        return (!password.is_empty()).then(|| password.to_owned());
    }
    None
}

async fn handle_request(
    core: Arc<Core>,
    grants: Arc<Mutex<HashMap<Vec<u8>, Scope>>>,
    audit: Arc<Mutex<VecDeque<EgressAuditEvent>>>,
    req: Request<Incoming>,
    #[cfg(test)] test_upstream_override: Arc<Mutex<Option<SocketAddr>>>,
) -> Response<reqwest::Body> {
    let Some(token) = extract_proxy_token(req.headers()) else {
        return text_response(
            StatusCode::PROXY_AUTHENTICATION_REQUIRED,
            "407 Proxy Authentication Required (Sikemux EgressProxy)",
        );
    };
    let digest = sha256_digest(&token);
    let Some(scope) = grants.locked().get(&digest).cloned() else {
        return text_response(
            StatusCode::PROXY_AUTHENTICATION_REQUIRED,
            "407 Proxy Authentication Required (unknown or expired Sikemux egress grant)",
        );
    };

    let taint = core.space().taint().state(&scope.agent_id);
    super::yolo_policy::refresh_if_expired_for_agent_or_cwd(&core, &scope.agent_id, &scope.cwd)
        .await;
    let org_policy = super::yolo_policy::resolve_for_agent(&core, &scope.agent_id)
        .or_else(|| super::yolo_policy::resolve_for_cwd(&core, &scope.cwd))
        .unwrap_or_default();

    if req.method() == Method::CONNECT {
        return handle_connect(
            scope,
            taint,
            org_policy,
            audit,
            req,
            #[cfg(test)]
            test_upstream_override,
        )
        .await;
    }

    handle_http_forward(
        scope,
        taint,
        org_policy,
        audit,
        req,
        #[cfg(test)]
        test_upstream_override,
    )
    .await
}

async fn handle_connect(
    scope: Scope,
    taint: TaintState,
    org_policy: OrgAutonomyPolicy,
    audit: Arc<Mutex<VecDeque<EgressAuditEvent>>>,
    req: Request<Incoming>,
    #[cfg(test)] test_upstream_override: Arc<Mutex<Option<SocketAddr>>>,
) -> Response<reqwest::Body> {
    let authority = req
        .uri()
        .authority()
        .map(|a| a.as_str())
        .unwrap_or_default();
    let Some((host, port)) = parse_connect_authority(authority) else {
        let reason = format!("invalid CONNECT authority: {authority}");
        push_audit(
            &audit,
            EgressAuditEvent {
                timestamp_ms: now_ms(),
                agent_id: scope.agent_id,
                method: "CONNECT".into(),
                target: authority.to_owned(),
                decision: EgressAuditDecision::Blocked,
                reason: reason.clone(),
                bytes_sent: 0,
            },
        );
        return text_response(StatusCode::BAD_REQUEST, reason);
    };

    let target_label = format!("{host}:{port}");
    if let Err(reason) = evaluate_egress_policy(&EgressCheckInput {
        host: &host,
        port,
        method: &Method::CONNECT,
        path_and_query: "/",
        headers: req.headers(),
        taint: &taint,
        org_policy: &org_policy,
        approved_hosts: &scope.approved_hosts,
    }) {
        push_audit(
            &audit,
            EgressAuditEvent {
                timestamp_ms: now_ms(),
                agent_id: scope.agent_id,
                method: "CONNECT".into(),
                target: target_label,
                decision: EgressAuditDecision::Blocked,
                reason: reason.clone(),
                bytes_sent: 0,
            },
        );
        return text_response(StatusCode::FORBIDDEN, reason);
    }

    if (taint.read_private || taint.read_untrusted)
        && scope.tainted_bytes_sent.load(Ordering::Relaxed) >= scope.tainted_upload_limit
    {
        let reason =
            "403 Forbidden (Sikemux Taint Guard): tainted outbound upload volume circuit breaker tripped"
                .to_owned();
        push_audit(
            &audit,
            EgressAuditEvent {
                timestamp_ms: now_ms(),
                agent_id: scope.agent_id,
                method: "CONNECT".into(),
                target: target_label,
                decision: EgressAuditDecision::Blocked,
                reason: reason.clone(),
                bytes_sent: scope.tainted_bytes_sent.load(Ordering::Relaxed),
            },
        );
        return text_response(StatusCode::FORBIDDEN, reason);
    }

    #[cfg(test)]
    let override_addr = *test_upstream_override.locked();
    let resolved = resolve_and_validate_target(
        &host,
        port,
        #[cfg(test)]
        override_addr,
    )
    .await;
    let upstream_addr = match resolved {
        Ok(addr) => addr,
        Err(reason) => {
            push_audit(
                &audit,
                EgressAuditEvent {
                    timestamp_ms: now_ms(),
                    agent_id: scope.agent_id,
                    method: "CONNECT".into(),
                    target: target_label,
                    decision: EgressAuditDecision::Blocked,
                    reason: reason.clone(),
                    bytes_sent: 0,
                },
            );
            return text_response(StatusCode::FORBIDDEN, reason);
        }
    };

    let upstream =
        match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(upstream_addr)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(err)) => {
                return text_response(
                    StatusCode::BAD_GATEWAY,
                    format!("upstream connect failed: {err}"),
                );
            }
            Err(_) => {
                return text_response(StatusCode::GATEWAY_TIMEOUT, "upstream connect timed out");
            }
        };

    let is_tainted = taint.read_private || taint.read_untrusted;
    let remaining_budget = if is_tainted {
        Some(
            scope
                .tainted_upload_limit
                .saturating_sub(scope.tainted_bytes_sent.load(Ordering::Relaxed)),
        )
    } else {
        None
    };
    let counter = Arc::clone(&scope.tainted_bytes_sent);
    let agent_id = scope.agent_id.clone();

    tokio::spawn(async move {
        let Ok(upgraded) = hyper::upgrade::on(req).await else {
            return;
        };
        let client_io = TokioIo::new(upgraded);
        let bytes_sent = tunnel_bidirectional(client_io, upstream, remaining_budget).await;
        if is_tainted && bytes_sent > 0 {
            counter.fetch_add(bytes_sent, Ordering::Relaxed);
        }
        push_audit(
            &audit,
            EgressAuditEvent {
                timestamp_ms: now_ms(),
                agent_id,
                method: "CONNECT".into(),
                target: target_label,
                decision: EgressAuditDecision::Allowed,
                reason: "ok".into(),
                bytes_sent,
            },
        );
    });

    Response::builder()
        .status(StatusCode::OK)
        .body(reqwest::Body::default())
        .unwrap_or_else(|_| Response::new(reqwest::Body::default()))
}

async fn tunnel_bidirectional<C>(
    client: C,
    upstream: TcpStream,
    max_client_to_upstream_bytes: Option<u64>,
) -> u64
where
    C: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut c_read, mut c_write) = tokio::io::split(client);
    let (mut u_read, mut u_write) = tokio::io::split(upstream);

    let upload_task = async move {
        let mut buf = [0u8; 16 * 1024];
        let mut total = 0u64;
        loop {
            match c_read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    total = total.saturating_add(n as u64);
                    if max_client_to_upstream_bytes.is_some_and(|limit| total > limit) {
                        let _ = u_write.shutdown().await;
                        break;
                    }
                    let Some(chunk) = buf.get(..n) else {
                        break;
                    };
                    if u_write.write_all(chunk).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = u_write.shutdown().await;
        total
    };

    let download_task = async move {
        let mut buf = [0u8; 16 * 1024];
        loop {
            match u_read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let Some(chunk) = buf.get(..n) else {
                        break;
                    };
                    if c_write.write_all(chunk).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = c_write.shutdown().await;
    };

    let (sent, ()) = tokio::join!(upload_task, download_task);
    sent
}

async fn handle_http_forward(
    scope: Scope,
    taint: TaintState,
    org_policy: OrgAutonomyPolicy,
    audit: Arc<Mutex<VecDeque<EgressAuditEvent>>>,
    req: Request<Incoming>,
    #[cfg(test)] test_upstream_override: Arc<Mutex<Option<SocketAddr>>>,
) -> Response<reqwest::Body> {
    let target_url = match extract_http_target_url(&req) {
        Ok(url) => url,
        Err(reason) => {
            if reason.starts_with("403 ") {
                push_audit(
                    &audit,
                    EgressAuditEvent {
                        timestamp_ms: now_ms(),
                        agent_id: scope.agent_id,
                        method: req.method().as_str().to_owned(),
                        target: req.uri().to_string(),
                        decision: EgressAuditDecision::Blocked,
                        reason: reason.clone(),
                        bytes_sent: 0,
                    },
                );
                return text_response(StatusCode::FORBIDDEN, reason);
            }
            return text_response(StatusCode::BAD_REQUEST, reason);
        }
    };

    let host = match target_url.host_str() {
        Some(h) if !h.is_empty() => h.to_owned(),
        _ => return text_response(StatusCode::BAD_REQUEST, "missing target host"),
    };
    let port = target_url.port_or_known_default().unwrap_or(80);
    let path_and_query = match target_url.query() {
        Some(q) => format!("{}?{q}", target_url.path()),
        None => target_url.path().to_owned(),
    };
    let method = req.method().clone();
    let target_label = target_url.as_str().to_owned();

    if let Err(reason) = evaluate_egress_policy(&EgressCheckInput {
        host: &host,
        port,
        method: &method,
        path_and_query: &path_and_query,
        headers: req.headers(),
        taint: &taint,
        org_policy: &org_policy,
        approved_hosts: &scope.approved_hosts,
    }) {
        push_audit(
            &audit,
            EgressAuditEvent {
                timestamp_ms: now_ms(),
                agent_id: scope.agent_id,
                method: method.as_str().to_owned(),
                target: target_label,
                decision: EgressAuditDecision::Blocked,
                reason: reason.clone(),
                bytes_sent: 0,
            },
        );
        return text_response(StatusCode::FORBIDDEN, reason);
    }

    #[cfg(test)]
    let override_addr = *test_upstream_override.locked();
    let resolved = resolve_and_validate_target(
        &host,
        port,
        #[cfg(test)]
        override_addr,
    )
    .await;
    let upstream_addr = match resolved {
        Ok(addr) => addr,
        Err(reason) => {
            push_audit(
                &audit,
                EgressAuditEvent {
                    timestamp_ms: now_ms(),
                    agent_id: scope.agent_id,
                    method: method.as_str().to_owned(),
                    target: target_label,
                    decision: EgressAuditDecision::Blocked,
                    reason: reason.clone(),
                    bytes_sent: 0,
                },
            );
            return text_response(StatusCode::FORBIDDEN, reason);
        }
    };

    // Pin the exact validated SocketAddr so reqwest performs zero second DNS lookup (no TOCTOU rebinding).
    let client = match reqwest::Client::builder()
        .no_proxy()
        .no_gzip()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .resolve(&host, upstream_addr)
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            return text_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("proxy client build failed: {err}"),
            );
        }
    };

    let (parts, incoming_body) = req.into_parts();
    let is_tainted = taint.read_private || taint.read_untrusted;
    let content_len = parts
        .headers
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    if is_tainted
        && scope
            .tainted_bytes_sent
            .load(Ordering::Relaxed)
            .saturating_add(content_len)
            > scope.tainted_upload_limit
    {
        let reason =
            "403 Forbidden (Sikemux Taint Guard): tainted outbound upload volume circuit breaker tripped"
                .to_owned();
        push_audit(
            &audit,
            EgressAuditEvent {
                timestamp_ms: now_ms(),
                agent_id: scope.agent_id,
                method: method.as_str().to_owned(),
                target: target_label,
                decision: EgressAuditDecision::Blocked,
                reason: reason.clone(),
                bytes_sent: content_len,
            },
        );
        return text_response(StatusCode::FORBIDDEN, reason);
    }

    let reqwest_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => return text_response(StatusCode::BAD_REQUEST, "unsupported HTTP method"),
    };
    let mut forwarded = client.request(reqwest_method, target_url);
    for (name, value) in &parts.headers {
        let lower = name.as_str().to_ascii_lowercase();
        if NOT_FORWARDED.contains(&lower.as_str()) {
            continue;
        }
        forwarded = forwarded.header(name.as_str(), value.as_bytes());
    }
    if content_len > 0 || !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
        forwarded = forwarded.body(reqwest::Body::wrap_stream(IncomingBodyStream(
            incoming_body,
        )));
    }

    let upstream_resp = match forwarded.send().await {
        Ok(resp) => resp,
        Err(err) => {
            return text_response(
                StatusCode::BAD_GATEWAY,
                format!("upstream request failed: {err}"),
            );
        }
    };

    if is_tainted && content_len > 0 {
        scope
            .tainted_bytes_sent
            .fetch_add(content_len, Ordering::Relaxed);
    }
    push_audit(
        &audit,
        EgressAuditEvent {
            timestamp_ms: now_ms(),
            agent_id: scope.agent_id,
            method: method.as_str().to_owned(),
            target: target_label,
            decision: EgressAuditDecision::Allowed,
            reason: "ok".into(),
            bytes_sent: content_len,
        },
    );

    let status = StatusCode::from_u16(upstream_resp.status().as_u16()).unwrap_or(StatusCode::OK);
    let mut builder = Response::builder().status(status);
    for (name, value) in upstream_resp.headers() {
        let lower = name.as_str().to_ascii_lowercase();
        if NOT_FORWARDED.contains(&lower.as_str()) {
            continue;
        }
        if let (Ok(h_name), Ok(h_val)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            builder = builder.header(h_name, h_val);
        }
    }
    let body = reqwest::Body::wrap_stream(upstream_resp.bytes_stream());
    builder
        .body(body)
        .unwrap_or_else(|_| Response::new(reqwest::Body::default()))
}

struct IncomingBodyStream(Incoming);

impl futures_util::Stream for IncomingBodyStream {
    type Item = Result<hyper::body::Bytes, hyper::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use hyper::body::Body as _;
        loop {
            match std::pin::Pin::new(&mut self.0).poll_frame(cx) {
                std::task::Poll::Pending => return std::task::Poll::Pending,
                std::task::Poll::Ready(None) => return std::task::Poll::Ready(None),
                std::task::Poll::Ready(Some(Err(err))) => {
                    return std::task::Poll::Ready(Some(Err(err)))
                }
                std::task::Poll::Ready(Some(Ok(frame))) => {
                    if let Ok(data) = frame.into_data() {
                        return std::task::Poll::Ready(Some(Ok(data)));
                    }
                }
            }
        }
    }
}

fn extract_http_target_url(req: &Request<Incoming>) -> Result<Url, String> {
    let uri = req.uri();
    let raw_target = if uri.scheme().is_some() {
        uri.to_string()
    } else {
        let host = req
            .headers()
            .get("host")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .ok_or_else(|| "missing absolute URI and Host header".to_owned())?;
        let path = uri.path_and_query().map(|pq| pq.as_str()).unwrap_or("/");
        format!("http://{host}{path}")
    };

    // Inspect raw host before `url::Url::parse` canonicalizes integer/hex/octal IP literals.
    if let Some((_, after_scheme)) = raw_target.split_once("://") {
        let authority = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        if !host_port.starts_with('[') {
            let raw_host = host_port.split(':').next().unwrap_or_default();
            if is_obfuscated_ip_literal(raw_host) {
                return Err(format!(
                    "403 Forbidden (Sikemux SSRF Guard): obfuscated IP literal `{raw_host}` rejected"
                ));
            }
        }
    }

    let parsed =
        Url::parse(&raw_target).map_err(|err| format!("invalid proxy request URI: {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("unsupported proxy URL scheme: {}", parsed.scheme()));
    }
    Ok(parsed)
}

pub(crate) fn parse_connect_authority(authority: &str) -> Option<(String, u16)> {
    let trimmed = authority.trim();
    if trimmed.is_empty() || trimmed.contains('@') || trimmed.contains('/') {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, port_part) = rest.split_once("]:")?;
        let port = port_part.parse::<u16>().ok()?;
        return (!host.is_empty() && port != 0).then(|| (host.to_owned(), port));
    }
    let (host, port_part) = trimmed.rsplit_once(':')?;
    if host.is_empty() || host.contains(':') {
        return None;
    }
    let port = port_part.parse::<u16>().ok()?;
    (port != 0).then(|| (host.to_owned(), port))
}

pub(crate) fn normalize_host(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// Detects obfuscated IPv4 literal notations (`0x7f000001`, `2130706433`, `0177.0.0.1`, `127.1`)
/// that some resolvers accept to smuggle loopback/IMDS/private addresses past string checks.
pub(crate) fn is_obfuscated_ip_literal(raw_host: &str) -> bool {
    let host = normalize_host(raw_host);
    if host.is_empty() {
        return false;
    }
    // Single decimal integer (e.g. 2130706433 or 2852039166)
    if host.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    // Single hex integer (e.g. 0x7f000001 or 0xa9fea9fe)
    if let Some(hex) = host.strip_prefix("0x") {
        if !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return true;
        }
    }
    // Dotted numeric parts: reject any octal leading zero, hex component, or 2/3-part shorthand.
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() >= 2 && parts.len() <= 4 {
        let all_numeric_like = parts.iter().all(|part| {
            if part.is_empty() {
                return false;
            }
            if let Some(hex) = part.strip_prefix("0x") {
                !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit())
            } else {
                part.chars().all(|c| c.is_ascii_digit())
            }
        });
        if all_numeric_like {
            let has_hex = parts.iter().any(|p| p.starts_with("0x"));
            let has_leading_zero = parts.iter().any(|p| p.len() > 1 && p.starts_with('0'));
            let is_shorthand = parts.len() < 4;
            if has_hex || has_leading_zero || is_shorthand {
                return true;
            }
        }
    }
    false
}

/// Returns a refusal reason if `ip` belongs to a non-public, cloud metadata, loopback, private,
/// CGNAT, ULA, IPv4-mapped IPv6 (`::ffff:0:0/96`), or NAT64 (`64:ff9b::/96`) blocked range.
pub(crate) fn blocked_ip_reason(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => blocked_ipv4_reason(v4),
        IpAddr::V6(v6) => blocked_ipv6_reason(v6),
    }
}

fn blocked_ipv4_reason(v4: Ipv4Addr) -> Option<&'static str> {
    let [a, b, c, _d] = v4.octets();
    if v4.is_unspecified() || a == 0 {
        return Some("unspecified IPv4 range (0.0.0.0/8)");
    }
    if v4.is_loopback() {
        return Some("loopback IPv4 range (127.0.0.0/8)");
    }
    if a == 169 && b == 254 {
        return Some("link-local / cloud metadata range (169.254.0.0/16)");
    }
    if a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) {
        return Some("RFC 1918 private IPv4 range");
    }
    if a == 100 && (64..=127).contains(&b) {
        return Some("CGNAT / Tailscale shared address space (100.64.0.0/10)");
    }
    if (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || (a == 198 && (18..=19).contains(&b))
    {
        return Some("reserved / documentation / benchmark IPv4 range");
    }
    if v4.is_multicast() || a >= 240 {
        return Some("multicast / reserved / broadcast IPv4 range");
    }
    None
}

fn blocked_ipv6_reason(v6: Ipv6Addr) -> Option<&'static str> {
    if v6.is_unspecified() {
        return Some("unspecified IPv6 address (::)");
    }
    if v6.is_loopback() {
        return Some("loopback IPv6 address (::1)");
    }
    let segs = v6.segments();
    let [s0, s1, s2, s3, s4, s5, s6, s7] = segs;

    // IPv4-mapped IPv6 (`::ffff:0:0/96`) and IPv4-compatible (`::/96` non-zero) — block outright
    // to eliminate IPv4-in-IPv6 parser/routing discrepancies.
    if s0 == 0 && s1 == 0 && s2 == 0 && s3 == 0 && s4 == 0 && s5 == 0xffff {
        let embedded = Ipv4Addr::new(
            (s6 >> 8) as u8,
            (s6 & 0xff) as u8,
            (s7 >> 8) as u8,
            (s7 & 0xff) as u8,
        );
        if let Some(inner) = blocked_ipv4_reason(embedded) {
            return Some(inner);
        }
        return Some("IPv4-mapped IPv6 address (::ffff:0:0/96)");
    }
    // IPv4-translated IPv6 (`::ffff:0:0:0/96`)
    if s0 == 0 && s1 == 0 && s2 == 0 && s3 == 0 && s4 == 0xffff && s5 == 0 {
        return Some("IPv4-translated IPv6 address (::ffff:0:0:0/96)");
    }
    // RFC 6052 well-known NAT64 prefix (`64:ff9b::/96`) — unwrap embedded IPv4 and block any
    // non-public target (and block local-use NAT64 `64:ff9b:1::/48` unconditionally).
    if s0 == 0x0064 && s1 == 0xff9b && s2 == 0 && s3 == 0 && s4 == 0 && s5 == 0 {
        let embedded = Ipv4Addr::new(
            (s6 >> 8) as u8,
            (s6 & 0xff) as u8,
            (s7 >> 8) as u8,
            (s7 & 0xff) as u8,
        );
        if let Some(inner) = blocked_ipv4_reason(embedded) {
            return Some(inner);
        }
        return Some("NAT64 well-known prefix (64:ff9b::/96)");
    }
    if s0 == 0x0064 && s1 == 0xff9b && s2 == 0x0001 {
        return Some("NAT64 local-use prefix (64:ff9b:1::/48)");
    }
    // 6to4 (`2002::/16`) embeds IPv4 in segments 1..=2.
    if s0 == 0x2002 {
        let embedded = Ipv4Addr::new(
            (s1 >> 8) as u8,
            (s1 & 0xff) as u8,
            (s2 >> 8) as u8,
            (s2 & 0xff) as u8,
        );
        if blocked_ipv4_reason(embedded).is_some() {
            return Some("6to4 IPv6 embedding non-public IPv4 (2002::/16)");
        }
    }
    // Unique local addresses (`fc00::/7`, including `fd00::/8` and AWS IMDSv6 `fd00:ec2::254`).
    if (s0 & 0xfe00) == 0xfc00 {
        return Some("IPv6 unique local / AWS IPv6 metadata range (fc00::/7)");
    }
    // Link-local (`fe80::/10`) and deprecated site-local (`fec0::/10`).
    if (s0 & 0xffc0) == 0xfe80 || (s0 & 0xffc0) == 0xfec0 {
        return Some("IPv6 link-local / site-local range (fe80::/10)");
    }
    // Multicast (`ff00::/8`) and documentation (`2001:db8::/32`).
    if (s0 & 0xff00) == 0xff00 {
        return Some("IPv6 multicast range (ff00::/8)");
    }
    if s0 == 0x2001 && s1 == 0x0db8 {
        return Some("IPv6 documentation range (2001:db8::/32)");
    }
    None
}

/// Validates hostname syntax, obfuscation, and metadata names, resolves DNS once, checks EVERY
/// returned IP against [`blocked_ip_reason`], and returns the exact validated [`SocketAddr`].
pub(crate) async fn resolve_and_validate_target(
    host: &str,
    port: u16,
    #[cfg(test)] test_override: Option<SocketAddr>,
) -> Result<SocketAddr, String> {
    let normalized = validate_host_syntax(host)?;

    if let Ok(ip) = normalized.parse::<IpAddr>() {
        if let Some(reason) = blocked_ip_reason(ip) {
            return Err(format!(
                "403 Forbidden (Sikemux SSRF Guard): blocked target {normalized} ({reason})"
            ));
        }
        return Ok(SocketAddr::new(ip, port));
    }

    #[cfg(test)]
    if let Some(addr) = test_override {
        return Ok(addr);
    }

    let resolved: Vec<SocketAddr> = tokio::net::lookup_host((normalized.as_str(), port))
        .await
        .map_err(|err| format!("DNS resolution failed for {normalized}: {err}"))?
        .collect();

    validate_resolved_addrs(&normalized, &resolved)
}

pub(crate) fn validate_host_syntax(host: &str) -> Result<String, String> {
    if host.is_empty()
        || host.chars().any(|c| c.is_control() || c.is_whitespace())
        || host.contains('@')
        || host.contains('/')
        || host.contains('\\')
    {
        return Err(format!(
            "403 Forbidden (Sikemux SSRF Guard): malformed host `{host}`"
        ));
    }
    let normalized = normalize_host(host);
    if normalized.is_empty() {
        return Err("403 Forbidden (Sikemux SSRF Guard): empty host".into());
    }
    if METADATA_HOSTS.contains(&normalized.as_str())
        || normalized == "localhost"
        || normalized.ends_with(".localhost")
    {
        return Err(format!(
            "403 Forbidden (Sikemux SSRF Guard): blocked local/metadata host `{normalized}`"
        ));
    }
    if is_obfuscated_ip_literal(&normalized) {
        return Err(format!(
            "403 Forbidden (Sikemux SSRF Guard): obfuscated IP literal `{normalized}` rejected"
        ));
    }
    Ok(normalized)
}

/// Validates every resolved address from a single DNS lookup (prevents mixed public+private
/// DNS rebinding answers from sneaking through).
pub(crate) fn validate_resolved_addrs(
    host: &str,
    addrs: &[SocketAddr],
) -> Result<SocketAddr, String> {
    let Some(first) = addrs.first().copied() else {
        return Err(format!("DNS resolution returned no addresses for `{host}`"));
    };
    for addr in addrs {
        if let Some(reason) = blocked_ip_reason(addr.ip()) {
            return Err(format!(
                "403 Forbidden (Sikemux SSRF Guard): `{host}` resolved to blocked IP {} ({reason})",
                addr.ip()
            ));
        }
    }
    Ok(first)
}

pub(crate) struct EgressCheckInput<'a> {
    pub host: &'a str,
    pub port: u16,
    pub method: &'a Method,
    pub path_and_query: &'a str,
    pub headers: &'a HeaderMap,
    pub taint: &'a TaintState,
    pub org_policy: &'a OrgAutonomyPolicy,
    pub approved_hosts: &'a HashSet<String>,
}

/// Evaluates all Layer 3 egress policy checks (SSRF syntax, org `EgressMode`, live `TaintState`,
/// package-registry upload protection, exfil sinks, non-80/443 `CONNECT`, and credential/entropy
/// scanning).
pub(crate) fn evaluate_egress_policy(input: &EgressCheckInput<'_>) -> Result<(), String> {
    let normalized = validate_host_syntax(input.host)?;

    // 0. Hard-block all outbound network egress during tainted external A2A turns.
    if input.taint.external_chat.is_some() {
        return Err(format!(
            "403 Forbidden (Sikemux ExternalChatTaint): outbound network egress to `{normalized}` is hard-blocked during external A2A turns"
        ));
    }

    // Block raw IP literals on HTTPS CONNECT tunnels (forces domain-based allowlisting & audit).
    if input.method == Method::CONNECT {
        if normalized.parse::<IpAddr>().is_ok() {
            return Err(format!(
                "403 Forbidden (Sikemux Egress Guard): raw IP CONNECT target `{normalized}` is blocked"
            ));
        }
        if input.port != 443 && input.port != 80 {
            return Err(format!(
                "403 Forbidden (Sikemux Egress Guard): CONNECT port {} is blocked (only 80/443 permitted)",
                input.port
            ));
        }
    } else if let Ok(ip) = normalized.parse::<IpAddr>() {
        if let Some(reason) = blocked_ip_reason(ip) {
            return Err(format!(
                "403 Forbidden (Sikemux SSRF Guard): blocked target {normalized} ({reason})"
            ));
        }
    }

    let explicitly_approved = host_in_set(&normalized, input.approved_hosts);

    // 1. Organization egress mode (`Offline` / `AllowlistOnly`).
    match input.org_policy.egress_mode {
        EgressMode::Offline => {
            return Err(
                "403 Forbidden (Sikemux Egress Policy): org policy enforces offline egress mode"
                    .into(),
            );
        }
        EgressMode::AllowlistOnly => {
            if !explicitly_approved
                && !domain_matches_allowlist(&normalized, &input.org_policy.allowed_egress_domains)
            {
                return Err(format!(
                    "403 Forbidden (Sikemux Egress Policy): host `{normalized}` is not in org allowedEgressDomains"
                ));
            }
        }
        EgressMode::Standard => {}
    }

    // 2. Credential sentinel & high-entropy blob scan on plaintext HTTP URLs and headers.
    if input.method != Method::CONNECT {
        if let Some(sentinel) = find_credential_sentinel(input.path_and_query, input.headers) {
            return Err(format!(
                "403 Forbidden (Sikemux Taint Guard): outbound credential sentinel `{sentinel}` blocked"
            ));
        }
        if input.taint.read_private
            && has_high_entropy_exfil_blob(input.path_and_query, input.headers)
        {
            return Err(
                "403 Forbidden (Sikemux Taint Guard): high-entropy outbound payload blocked while session holds private data"
                    .into(),
            );
        }
    }

    // 3. Package-registry read-only profile (closes July 2026 package-proxy exfil class).
    if !explicitly_approved {
        if UPLOAD_ONLY_REGISTRY_HOSTS
            .iter()
            .any(|h| host_matches(&normalized, h))
        {
            return Err(format!(
                "403 Forbidden (Sikemux Taint Guard): package publish host `{normalized}` requires explicit approval"
            ));
        }
        if is_package_registry_host(&normalized) {
            let is_mutating = matches!(
                *input.method,
                Method::POST | Method::PUT | Method::PATCH | Method::DELETE
            );
            let is_publish_path = is_registry_publish_path(input.path_and_query);
            if is_mutating || is_publish_path {
                return Err(format!(
                    "403 Forbidden (Sikemux Taint Guard): write/publish to package registry `{normalized}` requires explicit approval"
                ));
            }
        }
    }

    // 4. Live taint-coupled exfiltration guard (`space/taint.rs`).
    let is_tainted = input.taint.read_private || input.taint.read_untrusted;
    if is_tainted && !explicitly_approved {
        if is_exfil_sink_host(&normalized) {
            return Err(format!(
                "403 Forbidden (Sikemux Taint Guard): outbound transfer to paste/webhook/tunnel host `{normalized}` blocked while tainted"
            ));
        }
        if matches!(
            *input.method,
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        ) {
            return Err(format!(
                "403 Forbidden (Sikemux Taint Guard): outbound {} upload to `{normalized}` blocked while session is tainted",
                input.method
            ));
        }
    }

    if input.taint.is_lethal_trifecta() && !explicitly_approved {
        let synthetic_url = format!("https://{normalized}/");
        if !url_matches_allowed_origins(input.taint, &synthetic_url) {
            return Err(format!(
                "403 Forbidden (Sikemux Taint Guard): lethal trifecta active (private + untrusted data); outbound access to `{normalized}` blocked"
            ));
        }
    }

    Ok(())
}

fn url_matches_allowed_origins(taint: &TaintState, url: &str) -> bool {
    let Some(origin) = super::space::taint::external_origin(url) else {
        return false;
    };
    taint
        .allowed_origins
        .iter()
        .any(|allowed| super::space::taint::origin_matches_allowed(&origin, allowed))
}

pub(crate) fn is_package_registry_host(host: &str) -> bool {
    let normalized = normalize_host(host);
    PACKAGE_REGISTRY_HOSTS
        .iter()
        .any(|entry| host_matches(&normalized, entry))
}

fn is_registry_publish_path(path_and_query: &str) -> bool {
    let lower = path_and_query.to_ascii_lowercase();
    lower.starts_with("/api/v1/crates/new")
        || lower.starts_with("/-/user/")
        || lower.contains("/publish")
        || lower.starts_with("/upload")
}

pub(crate) fn is_exfil_sink_host(host: &str) -> bool {
    let normalized = normalize_host(host);
    EXFIL_SINK_DOMAINS
        .iter()
        .any(|entry| host_matches(&normalized, entry))
}

fn host_matches(host: &str, pattern: &str) -> bool {
    let pat = pattern.trim().trim_start_matches("*.").to_ascii_lowercase();
    if pat.is_empty() {
        return false;
    }
    host == pat || host.ends_with(&format!(".{pat}"))
}

fn host_in_set(host: &str, set: &HashSet<String>) -> bool {
    set.iter().any(|entry| host_matches(host, entry))
}

pub(crate) fn domain_matches_allowlist(host: &str, allowlist: &[String]) -> bool {
    let normalized = normalize_host(host);
    allowlist
        .iter()
        .any(|entry| host_matches(&normalized, entry))
}

fn percent_decode_for_scan(input: &str) -> String {
    if !input.contains('%') {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            if let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(h), Some(l)) = (hex_nibble(hi), hex_nibble(lo)) {
                    out.push((h << 4) | l);
                    i += 3;
                    continue;
                }
            }
        }
        if let Some(&b) = bytes.get(i) {
            out.push(b);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Scans outbound text (e.g. calendar invite subject/location/body) for credential prefixes,
/// known secret formats, and high-entropy exfiltration blobs.
pub(crate) fn scan_text_for_secrets(text: &str, field_label: &str) -> Result<(), String> {
    for sentinel in CREDENTIAL_SENTINELS {
        if text.contains(sentinel) {
            return Err(format!(
                "refusing outbound `{field_label}` containing credential sentinel `{sentinel}`"
            ));
        }
    }
    if let Some(category) = sikemux_agents::sessions::asked::detect_secret_category(text) {
        return Err(format!(
            "refusing outbound `{field_label}` containing detected secret ({category:?})"
        ));
    }
    if contains_high_entropy_token(text) {
        return Err(format!(
            "refusing outbound `{field_label}` containing high-entropy token/secret blob"
        ));
    }
    Ok(())
}

fn find_credential_sentinel(path_and_query: &str, headers: &HeaderMap) -> Option<&'static str> {
    let decoded_pq = percent_decode_for_scan(path_and_query);
    for sentinel in CREDENTIAL_SENTINELS {
        if path_and_query.contains(sentinel) || decoded_pq.contains(sentinel) {
            return Some(sentinel);
        }
    }
    for (name, value) in headers {
        let lower = name.as_str().to_ascii_lowercase();
        if lower == "proxy-authorization" {
            continue;
        }
        if let Ok(text) = value.to_str() {
            for sentinel in CREDENTIAL_SENTINELS {
                if text.contains(sentinel) {
                    return Some(sentinel);
                }
            }
        }
    }
    None
}

fn has_high_entropy_exfil_blob(path_and_query: &str, headers: &HeaderMap) -> bool {
    let decoded_pq = percent_decode_for_scan(path_and_query);
    if contains_high_entropy_token(path_and_query) || contains_high_entropy_token(&decoded_pq) {
        return true;
    }
    for (name, value) in headers {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "proxy-authorization"
                | "authorization"
                | "cookie"
                | "user-agent"
                | "accept"
                | "accept-encoding"
                | "accept-language"
        ) {
            continue;
        }
        if let Ok(text) = value.to_str() {
            if contains_high_entropy_token(text) {
                return true;
            }
        }
    }
    false
}

fn contains_high_entropy_token(text: &str) -> bool {
    for token in text
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '-' | '_')))
    {
        if token.len() >= HIGH_ENTROPY_MIN_TOKEN_LEN
            && shannon_entropy(token) >= HIGH_ENTROPY_THRESHOLD_BITS
        {
            return true;
        }
    }
    false
}

fn shannon_entropy(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 256];
    let bytes = s.as_bytes();
    for &b in bytes {
        if let Some(slot) = counts.get_mut(usize::from(b)) {
            *slot += 1;
        }
    }
    let len = bytes.len() as f64;
    let mut entropy = 0.0f64;
    for count in counts {
        if count > 0 {
            let p = f64::from(count) / len;
            entropy -= p * p.log2();
        }
    }
    entropy
}

/// Extracts URL literals (including `http(s)://`, `ws(s)://`, scheme-relative `//host/...`, and
/// `userinfo@host` authority tricks) from browser JS scripts before execution.
pub(crate) fn extract_script_urls(script: &str) -> Vec<String> {
    let mut found = Vec::new();
    let bytes = script.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        let Some(rest) = script.get(i..) else {
            break;
        };
        let scheme_hit = ["https://", "http://", "wss://", "ws://"]
            .iter()
            .find(|prefix| {
                rest.len() >= prefix.len()
                    && rest
                        .get(..prefix.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            });
        if let Some(prefix) = scheme_hit {
            let end = scan_url_end(rest);
            if let Some(candidate) = rest.get(..end) {
                if candidate.len() > prefix.len() {
                    found.push(candidate.to_owned());
                }
            }
            i += end.max(prefix.len());
            continue;
        }

        // Scheme-relative URL literals inside quotes/backticks/parens: `'//host/path'`, `"//169.254.169.254/"`.
        if rest.starts_with("//") {
            let prev = i.checked_sub(1).and_then(|idx| bytes.get(idx).copied());
            let next = bytes.get(i + 2).copied();
            let preceded_by_literal_delim =
                matches!(prev, Some(b'\'' | b'"' | b'`' | b'(' | b'=' | b' ' | b'\t'));
            let next_is_host_start = next.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'[');
            // Skip plain JS line comments (`// comment text` has a space after `//`).
            if preceded_by_literal_delim && next_is_host_start {
                let end = scan_url_end(rest);
                if let Some(candidate) = rest.get(..end) {
                    if looks_like_scheme_relative_host(candidate) {
                        found.push(format!("https:{candidate}"));
                    }
                }
                i += end.max(2);
                continue;
            }
        }

        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    found
}

fn scan_url_end(rest: &str) -> usize {
    for (idx, ch) in rest.char_indices() {
        if ch.is_whitespace()
            || matches!(
                ch,
                '\'' | '"' | '`' | ')' | '(' | '<' | '>' | '{' | '}' | ';' | ','
            )
        {
            return idx;
        }
    }
    rest.len()
}

fn looks_like_scheme_relative_host(candidate: &str) -> bool {
    let Some(after) = candidate.strip_prefix("//") else {
        return false;
    };
    let authority = after.split(['/', '?', '#']).next().unwrap_or_default();
    let host_part = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host_part.starts_with('[') {
        host_part
            .split_once(']')
            .map_or(host_part, |(h, _)| h)
            .trim_start_matches('[')
    } else {
        host_part.split(':').next().unwrap_or_default()
    };
    !host.is_empty()
        && (host.contains('.')
            || host.contains(':')
            || host.eq_ignore_ascii_case("localhost")
            || is_obfuscated_ip_literal(host)
            || METADATA_HOSTS.contains(&host.to_ascii_lowercase().as_str()))
}

/// Validates a browser target URL (used by `browser.navigate`, `browser.evaluate`, and
/// `browser.drive` pre-scan).
///
/// Always blocks cloud IMDS, RFC 1918 private LAN, CGNAT, ULA, NAT64 (`64:ff9b::/96`),
/// IPv4-mapped IPv6 (`::ffff:0:0/96`), and obfuscated IP literals. Standard loopback (`localhost`,
/// `127.0.0.1`, `[::1]`) remains permitted when `allow_local_dev` is true so local app previews
/// and OAuth callbacks continue working.
pub(crate) fn check_browser_url_policy(
    raw_url: &str,
    org_policy: &OrgAutonomyPolicy,
    taint: &TaintState,
    allow_local_dev: bool,
) -> Result<(), String> {
    check_browser_url_policy_with_vault(raw_url, org_policy, taint, allow_local_dev, &[], &[])
}

pub(crate) fn check_browser_url_policy_with_vault(
    raw_url: &str,
    org_policy: &OrgAutonomyPolicy,
    taint: &TaintState,
    allow_local_dev: bool,
    vault_domains: &[String],
    vault_secret_tokens: &[String],
) -> Result<(), String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let normalized_input = if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else {
        trimmed.to_owned()
    };
    let Ok(parsed) = Url::parse(&normalized_input) else {
        // Check raw authority for obfuscated host literals that Url::parse rejects or rewrites.
        if let Some(after_scheme) = normalized_input.split_once("://").map(|(_, rest)| rest) {
            let authority = after_scheme
                .split(['/', '?', '#'])
                .next()
                .unwrap_or_default();
            let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            let bare_host = host.split(':').next().unwrap_or(host);
            if is_obfuscated_ip_literal(bare_host) {
                return Err(format!(
                    "Blocked browser URL with obfuscated IP literal `{bare_host}` (Sikemux SSRF Guard)"
                ));
            }
        }
        return Ok(());
    };
    if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss") {
        return Ok(());
    }

    // Also inspect the raw pre-canonicalization host because `url::Url` normalizes `0x7f000001`
    // and `2130706433` into `127.0.0.1` before `host_str()` sees it.
    if let Some(after_scheme) = normalized_input.split_once("://").map(|(_, rest)| rest) {
        let authority = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        if !host_port.starts_with('[') {
            let raw_host = host_port.split(':').next().unwrap_or_default();
            if is_obfuscated_ip_literal(raw_host) {
                return Err(format!(
                    "Blocked browser URL with obfuscated IP literal `{raw_host}` (Sikemux SSRF Guard)"
                ));
            }
        }
    }

    let Some(host_str) = parsed.host_str() else {
        return Ok(());
    };
    let host = normalize_host(host_str);

    if taint.external_chat.is_some() {
        return Err(format!(
            "Blocked by ExternalChatTaint: browser/network access to `{host}` is hard-blocked during external A2A turns"
        ));
    }

    if METADATA_HOSTS.contains(&host.as_str()) {
        return Err(format!(
            "Blocked browser access to cloud metadata host `{host}` (Sikemux SSRF Guard)"
        ));
    }

    let is_plain_loopback =
        host == "localhost" || host.ends_with(".localhost") || host == "127.0.0.1" || host == "::1";

    if let Ok(ip) = host.parse::<IpAddr>() {
        if !(allow_local_dev && is_plain_loopback) {
            if let Some(reason) = blocked_ip_reason(ip) {
                return Err(format!(
                    "Blocked browser access to `{host}` ({reason}; Sikemux SSRF Guard)"
                ));
            }
        }
    }

    if !is_plain_loopback {
        match org_policy.egress_mode {
            EgressMode::Offline => {
                return Err(
                    "Blocked browser navigation: org policy enforces offline egress mode".into(),
                );
            }
            EgressMode::AllowlistOnly => {
                if !domain_matches_allowlist(&host, &org_policy.allowed_egress_domains) {
                    return Err(format!(
                        "Blocked browser access to `{host}`: not in org allowedEgressDomains"
                    ));
                }
            }
            EgressMode::Standard => {}
        }

        if (taint.read_private || taint.read_untrusted) && is_exfil_sink_host(&host) {
            return Err(format!(
                "Blocked browser access to exfiltration sink `{host}` while session is tainted"
            ));
        }

        if taint.is_lethal_trifecta()
            && !url_matches_allowed_origins(taint, parsed.as_str())
            && ((taint.read_personal_vault && taint.read_untrusted)
                || !crate::server::space::taint::is_vault_allowed_navigation_url(
                    parsed.as_str(),
                    vault_domains,
                    vault_secret_tokens,
                )?)
        {
            return Err(format!(
                "Lethal-Trifecta guard: blocked script/browser egress to `{host}` after reading private and untrusted data"
            ));
        }
    }

    Ok(())
}

/// Pre-scans `browser.evaluate` or `browser.drive` script text for disallowed URL literals before
/// execution in WebKit.
pub(crate) fn scan_browser_script_urls(
    script: &str,
    org_policy: &OrgAutonomyPolicy,
    taint: &TaintState,
) -> Result<(), String> {
    for url in extract_script_urls(script) {
        check_browser_url_policy(&url, org_policy, taint, true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn ssrf_blocks_private_imds_cgnat_ula_ipv4_mapped_and_nat64() {
        let blocked_ips = [
            "0.0.0.0",
            "127.0.0.1",
            "127.0.0.53",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.254",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fe80::1",
            "fc00::1",
            "fd00:ec2::254",
            "::ffff:169.254.169.254",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:93.184.216.34",
            "64:ff9b::169.254.169.254",
            "64:ff9b::127.0.0.1",
            "64:ff9b::10.0.0.1",
            "64:ff9b:1::1",
            "2002:a9fe:a9fe::1",
            "ff02::1",
        ];
        for raw in blocked_ips {
            let Ok(ip) = raw.parse::<IpAddr>() else {
                panic!("bad test ip {raw}");
            };
            assert!(
                blocked_ip_reason(ip).is_some(),
                "expected {raw} to be blocked"
            );
        }

        let allowed_ips = [
            "93.184.216.34",
            "1.1.1.1",
            "8.8.8.8",
            "2606:4700:4700::1111",
        ];
        for raw in allowed_ips {
            let Ok(ip) = raw.parse::<IpAddr>() else {
                panic!("bad test ip {raw}");
            };
            assert!(
                blocked_ip_reason(ip).is_none(),
                "expected public IP {raw} to be allowed"
            );
        }
    }

    #[test]
    fn obfuscated_ip_literals_and_metadata_hosts_rejected() {
        for bad in [
            "0x7f000001",
            "0xa9fea9fe",
            "2130706433",
            "2852039166",
            "0177.0.0.1",
            "0251.0376.0251.0376",
            "127.1",
            "169.254.43518",
            "0x7f.0.0.1",
            "metadata.google.internal",
            "metadata.google.internal.",
            "instance-data",
            "localhost",
            "sub.localhost",
        ] {
            assert!(
                validate_host_syntax(bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }
        assert!(validate_host_syntax("api.example.com").is_ok());
    }

    #[test]
    fn dns_rebinding_mixed_public_and_private_record_is_rejected() {
        let public = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), 443);
        let imds = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)), 443);
        assert!(validate_resolved_addrs("rebind.example", &[public, imds]).is_err());
        assert_eq!(
            validate_resolved_addrs("clean.example", &[public]),
            Ok(public)
        );
    }

    #[test]
    fn taint_policy_blocks_trifecta_uploads_registries_sinks_and_sentinels() {
        let headers = HeaderMap::new();
        let org = OrgAutonomyPolicy::default();
        let approved = HashSet::new();

        // Lethal trifecta blocks arbitrary outbound domain.
        let mut trifecta = TaintState {
            read_private: true,
            read_untrusted: true,
            ..TaintState::default()
        };
        trifecta
            .allowed_origins
            .push("https://docs.example.com".into());

        let err = evaluate_egress_policy(&EgressCheckInput {
            host: "attacker.example",
            port: 443,
            method: &Method::CONNECT,
            path_and_query: "/",
            headers: &headers,
            taint: &trifecta,
            org_policy: &org,
            approved_hosts: &approved,
        });
        assert!(err.is_err());
        assert!(err
            .err()
            .unwrap_or_default()
            .contains("Sikemux Taint Guard"));

        // Allowed origin still passes CONNECT on 443.
        assert!(evaluate_egress_policy(&EgressCheckInput {
            host: "docs.example.com",
            port: 443,
            method: &Method::CONNECT,
            path_and_query: "/",
            headers: &headers,
            taint: &trifecta,
            org_policy: &org,
            approved_hosts: &approved,
        })
        .is_ok());

        // Non-80/443 CONNECT is blocked even when clean.
        let clean = TaintState::default();
        assert!(evaluate_egress_policy(&EgressCheckInput {
            host: "example.com",
            port: 22,
            method: &Method::CONNECT,
            path_and_query: "/",
            headers: &headers,
            taint: &clean,
            org_policy: &org,
            approved_hosts: &approved,
        })
        .is_err());

        // Package registry GET allowed, PUT/POST and upload.pypi.org blocked unless approved.
        assert!(evaluate_egress_policy(&EgressCheckInput {
            host: "registry.npmjs.org",
            port: 80,
            method: &Method::GET,
            path_and_query: "/lodash",
            headers: &headers,
            taint: &clean,
            org_policy: &org,
            approved_hosts: &approved,
        })
        .is_ok());

        assert!(evaluate_egress_policy(&EgressCheckInput {
            host: "registry.npmjs.org",
            port: 80,
            method: &Method::PUT,
            path_and_query: "/my-pkg",
            headers: &headers,
            taint: &clean,
            org_policy: &org,
            approved_hosts: &approved,
        })
        .is_err());

        assert!(evaluate_egress_policy(&EgressCheckInput {
            host: "upload.pypi.org",
            port: 443,
            method: &Method::CONNECT,
            path_and_query: "/",
            headers: &headers,
            taint: &clean,
            org_policy: &org,
            approved_hosts: &approved,
        })
        .is_err());

        assert!(evaluate_egress_policy(&EgressCheckInput {
            host: "crates.io",
            port: 80,
            method: &Method::GET,
            path_and_query: "/api/v1/crates/new",
            headers: &headers,
            taint: &clean,
            org_policy: &org,
            approved_hosts: &approved,
        })
        .is_err());

        // Exfil webhook/paste sinks blocked when tainted.
        let private_only = TaintState {
            read_private: true,
            ..TaintState::default()
        };
        assert!(evaluate_egress_policy(&EgressCheckInput {
            host: "webhook.site",
            port: 443,
            method: &Method::CONNECT,
            path_and_query: "/",
            headers: &headers,
            taint: &private_only,
            org_policy: &org,
            approved_hosts: &approved,
        })
        .is_err());

        // Credential sentinel in URL blocked.
        assert!(evaluate_egress_policy(&EgressCheckInput {
            host: "example.com",
            port: 80,
            method: &Method::GET,
            path_and_query: "/leak?k=sk-ant-api03-secret",
            headers: &headers,
            taint: &clean,
            org_policy: &org,
            approved_hosts: &approved,
        })
        .is_err());

        // High-entropy >256-char blob blocked when read_private == true.
        let high_entropy_blob: String = (0..300)
            .map(|i| {
                let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                char::from(
                    *alphabet
                        .get((i * 17 + 11) % alphabet.len())
                        .unwrap_or(&b'A'),
                )
            })
            .collect();
        let query = format!("/collect?d={high_entropy_blob}");
        assert!(evaluate_egress_policy(&EgressCheckInput {
            host: "example.com",
            port: 80,
            method: &Method::GET,
            path_and_query: &query,
            headers: &headers,
            taint: &private_only,
            org_policy: &org,
            approved_hosts: &approved,
        })
        .is_err());
    }

    #[test]
    fn browser_script_prescan_catches_imds_scheme_relative_userinfo_and_obfuscated_ips() {
        let org = OrgAutonomyPolicy::default();
        let clean = TaintState::default();

        // Standard comments and safe local dev URL pass.
        assert!(scan_browser_script_urls(
            "// just a comment\nfetch('http://127.0.0.1:3000/api/health');",
            &org,
            &clean
        )
        .is_ok());

        // Direct IMDS blocked.
        assert!(scan_browser_script_urls(
            "fetch('http://169.254.169.254/latest/meta-data/')",
            &org,
            &clean
        )
        .is_err());

        // Scheme-relative IMDS blocked.
        assert!(scan_browser_script_urls(
            "fetch('//169.254.169.254/latest/meta-data/')",
            &org,
            &clean
        )
        .is_err());

        // userinfo@host trick blocked.
        assert!(scan_browser_script_urls(
            "fetch('https://allowed.example.com@169.254.169.254/secret')",
            &org,
            &clean
        )
        .is_err());

        // Obfuscated hex/integer IP blocked.
        assert!(
            scan_browser_script_urls("fetch('http://0x7f000001/admin')", &org, &clean).is_err()
        );
        assert!(
            scan_browser_script_urls("fetch('http://2130706433/admin')", &org, &clean).is_err()
        );

        // NAT64 and IPv4-mapped IPv6 blocked.
        assert!(scan_browser_script_urls(
            "fetch('http://[64:ff9b::169.254.169.254]/latest')",
            &org,
            &clean
        )
        .is_err());
        assert!(scan_browser_script_urls(
            "fetch('http://[::ffff:169.254.169.254]/latest')",
            &org,
            &clean
        )
        .is_err());
    }

    #[tokio::test]
    async fn live_loopback_proxy_enforces_auth_ssrf_taint_and_connect_tunnel() {
        use crate::server::ServerCore;

        let Ok(core) = Core::new(Default::default(), None) else {
            panic!("Core::new failed");
        };

        // Start a local echo TCP server to verify successful CONNECT tunneling.
        let Ok(echo_listener) = TcpListener::bind("127.0.0.1:0").await else {
            panic!("echo bind failed");
        };
        let Ok(echo_addr) = echo_listener.local_addr() else {
            panic!("echo local_addr failed");
        };
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = echo_listener.accept().await {
                let mut buf = [0u8; 64];
                if let Ok(n) = sock.read(&mut buf).await {
                    if let Some(chunk) = buf.get(..n) {
                        let _ = sock.write_all(chunk).await;
                    }
                }
            }
        });

        let proxy = core.egress_proxy();
        let Ok(grant) = proxy
            .issue_grant(&core, "agent-proxy-test", PathBuf::from("/tmp"))
            .await
        else {
            panic!("issue_grant failed");
        };
        let proxy_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), grant.port());
        let auth_header = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("ag:{}", grant.token))
        );

        // 1. Missing auth -> 407.
        let resp = raw_http_exchange(
            proxy_addr,
            "GET http://169.254.169.254/latest/meta-data/ HTTP/1.1\r\nHost: 169.254.169.254\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(resp.starts_with("HTTP/1.1 407"), "got: {resp}");

        // 2. Authenticated SSRF / obfuscated IP / NAT64 -> 403.
        for bad_url in [
            "http://169.254.169.254/latest/meta-data/",
            "http://0x7f000001/",
            "http://2130706433/",
            "http://[::ffff:169.254.169.254]/",
            "http://[64:ff9b::169.254.169.254]/",
        ] {
            let req = format!(
                "GET {bad_url} HTTP/1.1\r\nHost: bad.local\r\nProxy-Authorization: {auth_header}\r\nConnection: close\r\n\r\n"
            );
            let resp = raw_http_exchange(proxy_addr, &req).await;
            assert!(
                resp.starts_with("HTTP/1.1 403"),
                "expected 403 for {bad_url}, got: {resp}"
            );
        }

        // 3. Lethal trifecta blocks CONNECT to external attacker host with 403 Sikemux Taint Guard.
        core.space()
            .taint()
            .mark_private("agent-proxy-test", "space:org:secret");
        core.space()
            .taint()
            .mark_untrusted("agent-proxy-test", "browser.state");
        let req = format!(
            "CONNECT attacker.example:443 HTTP/1.1\r\nHost: attacker.example:443\r\nProxy-Authorization: {auth_header}\r\n\r\n"
        );
        let resp = raw_http_exchange(proxy_addr, &req).await;
        assert!(resp.starts_with("HTTP/1.1 403"), "got: {resp}");
        assert!(resp.contains("Sikemux Taint Guard"), "got: {resp}");

        // 3b. Approving a specific host lifts the lethal-trifecta block only for that host.
        proxy.approve_host_for_agent("agent-proxy-test", "approved.example");
        let still_blocked = raw_http_exchange(proxy_addr, &req).await;
        assert!(
            still_blocked.starts_with("HTTP/1.1 403"),
            "got: {still_blocked}"
        );

        // 4. After clearing taint, CONNECT tunnels cleanly to resolved upstream.
        core.space().taint().clear("agent-proxy-test");
        *proxy.test_upstream_override.locked() = Some(echo_addr);
        let Ok(mut stream) = TcpStream::connect(proxy_addr).await else {
            panic!("connect to proxy failed");
        };
        let connect_req = format!(
            "CONNECT allowed.example:443 HTTP/1.1\r\nHost: allowed.example:443\r\nProxy-Authorization: {auth_header}\r\n\r\n"
        );
        assert!(stream.write_all(connect_req.as_bytes()).await.is_ok());
        let mut head = [0u8; 256];
        let Ok(n) = stream.read(&mut head).await else {
            panic!("read CONNECT response failed");
        };
        let head_str = String::from_utf8_lossy(head.get(..n).unwrap_or_default());
        assert!(head_str.starts_with("HTTP/1.1 200"), "got: {head_str}");

        assert!(stream.write_all(b"ping-through-tunnel").await.is_ok());
        let mut echoed = [0u8; 64];
        let Ok(en) = stream.read(&mut echoed).await else {
            panic!("read tunnel echo failed");
        };
        assert_eq!(echoed.get(..en).unwrap_or_default(), b"ping-through-tunnel");
        assert!(!proxy.recent_audit(10).is_empty());

        drop(grant);
    }

    async fn raw_http_exchange(addr: SocketAddr, request: &str) -> String {
        let Ok(mut stream) = TcpStream::connect(addr).await else {
            panic!("failed to connect to proxy");
        };
        if stream.write_all(request.as_bytes()).await.is_err() {
            panic!("failed to write request");
        }
        let mut buf = Vec::new();
        let _ = stream.read_to_end(&mut buf).await;
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[tokio::test]
    async fn egress_grant_env_vars_omits_wildcard_loopback_no_proxy_when_unisolated() {
        use crate::server::ServerCore;

        let dir = tempfile::tempdir().expect("tempdir");
        let core = crate::server::Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(dir.path()),
        )
        .expect("core");
        let proxy = core.egress_proxy();
        let grant = proxy
            .issue_grant(&core, "agent-no-proxy", dir.path().to_path_buf())
            .await
            .expect("issue grant");

        let unisolated: HashMap<String, String> = grant.env_vars(false).into_iter().collect();
        assert_eq!(unisolated.get("NO_PROXY").map(String::as_str), Some(""));
        assert_eq!(unisolated.get("no_proxy").map(String::as_str), Some(""));

        let isolated: HashMap<String, String> = grant.env_vars(true).into_iter().collect();
        assert_eq!(
            isolated.get("NO_PROXY").map(String::as_str),
            Some("localhost,127.0.0.1,::1")
        );
        assert_eq!(
            isolated.get("no_proxy").map(String::as_str),
            Some("localhost,127.0.0.1,::1")
        );
    }
}
