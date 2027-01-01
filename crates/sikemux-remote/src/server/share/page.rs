//! Pages shared through a link. The page is sealed with the link's key and kept by the accounts
//! server, so the link works while this computer sleeps and the server cannot read it.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::Read;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::Stream;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use sikemux_accounts::protocol::{
    PageAccessLevel, PageAccessUpdate, PageUploadAssetInput, PageUploadSession,
    PageUploadStartRequest,
};
use sikemux_pages::ShareAsset;
use tokio::sync::{mpsc, Semaphore};
use tokio::task::JoinSet;

use super::seal::{self, AssetSeal, Seal, CHUNK_PLAIN_BYTES};
use crate::server::account::api::{host_send_any_on, retry_after, Upload};
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::{Core, CoreError, CoreResult};

pub const SIGNED_OUT_PROBLEM: &str = "Sign in to Sikemux to update this shared artifact.";
pub const UNREACHABLE_PROBLEM: &str =
    "Could not reach Sikemux. Check your connection and try again.";
const TOO_LARGE_PROBLEM: &str = "This artifact is too large to share (limit is 25 MiB).";
const MAX_SEALED_BYTES: usize = 25 * 1024 * 1024;
const HEADER_CHARS: usize = 200;
const KIND_CHARS: usize = 40;
const MAX_INLINE_ASSETS_PLAIN_BYTES: u64 = 18 * 1024 * 1024;
const UPLOAD_CONCURRENCY: usize = 4;
const UPLOAD_ATTEMPTS: usize = 3;
const DIRECT_PUT_MIN_TIMEOUT: Duration = Duration::from_secs(60);
const DIRECT_PUT_SLOWEST_BPS: u64 = 64 * 1024;

/// Why putting a page behind its link failed, split by whether trying again can succeed.
#[derive(Debug)]
pub enum PutError {
    Transient {
        message: String,
        retry_after: Option<Duration>,
        unreachable: bool,
    },
    SignedOut,
    Ended,
    DirectUnavailable,
    Refused(String),
}

impl fmt::Display for PutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transient { message, .. } | Self::Refused(message) => f.write_str(message),
            Self::SignedOut => f.write_str(SIGNED_OUT_PROBLEM),
            Self::Ended => f.write_str("That share has ended."),
            Self::DirectUnavailable => {
                f.write_str("This server does not support direct media uploads.")
            }
        }
    }
}

impl From<PutError> for CoreError {
    fn from(error: PutError) -> Self {
        match error {
            PutError::Transient {
                unreachable: true, ..
            } => CoreError {
                unreachable: true,
                ..CoreError::from(UNREACHABLE_PROBLEM)
            },
            other => CoreError::from(other.to_string()),
        }
    }
}

fn error_code(body: &str) -> Option<String> {
    serde_json::from_str::<Value>(body).ok().and_then(|value| {
        value
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
}

fn error_message(status: StatusCode, body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| {
            let trimmed = body.trim();
            if trimmed.is_empty() {
                format!("the accounts server answered {status}")
            } else {
                format!("the accounts server answered {status}: {trimmed}")
            }
        })
}

/// A new link's id and key.
pub fn new_link() -> CoreResult<(String, String)> {
    let random = |n| seal::random_text(n).ok_or_else(|| CoreError::from("no randomness"));
    Ok((random(16)?, random(seal::KEY_LEN)?))
}

/// Where a viewer opens the page: the key rides after `#`, so it never reaches the server.
pub fn url(id: &str, key: &str) -> String {
    format!("{}/p/{id}#{key}", crate::accounts::app_base())
}

/// Where a viewer opens a page shared through a specific `server`.
pub fn url_on(server: &ServerContext, id: &str, key: &str) -> String {
    format!("{}/p/{id}#{key}", server.app_origin())
}

/// Opens a sealed single-blob page payload using its link `id` and `#<key>` fragment.
pub fn open_sealed(id: &str, key: &str, sealed: &str) -> Option<Vec<u8>> {
    Seal::new(id, key)?.open(sealed)
}

/// How a link shows its page.
pub struct Sharing {
    /// Whether the title and the sharer's name go unsealed, for the link's preview.
    pub told: bool,
    /// Optional human-readable kind label for link preview cards (e.g. "Workbook", "4 files").
    pub kind: Option<String>,
}

/// Access scope attached to a shared page upload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageShareAccess {
    pub access_level: Option<String>,
    pub org_id: Option<String>,
    pub project_id: Option<String>,
}

impl PageShareAccess {
    /// Whether this access scope allows public (unauthenticated) access and link previews.
    pub fn is_public(&self) -> bool {
        self.access_level
            .as_deref()
            .map(|level| level.eq_ignore_ascii_case("public"))
            .unwrap_or(true)
    }

    pub fn protocol_level(&self) -> Option<PageAccessLevel> {
        match self.access_level.as_deref()?.trim() {
            "public" => Some(PageAccessLevel::Public),
            "org" => Some(PageAccessLevel::Org),
            "project" => Some(PageAccessLevel::Project),
            _ => None,
        }
    }

    fn append_headers(&self, headers: &mut Vec<(&'static str, String)>) {
        if let Some(level) = self
            .access_level
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            headers.push(("x-page-access", level.to_owned()));
        }
        if let Some(org_id) = self
            .org_id
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            headers.push(("x-page-org-id", org_id.to_owned()));
        }
        if let Some(project_id) = self
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            headers.push(("x-page-project-id", project_id.to_owned()));
        }
    }
}

/// The start of `words`, as a header may carry it.
fn encoded(words: &str) -> String {
    let start: String = words.chars().take(HEADER_CHARS).collect();
    url::form_urlencoded::byte_serialize(start.as_bytes())
        .map(|part| part.replace('+', "%20"))
        .collect()
}

/// Puts `html` under link `id` on the primary server, replacing what it showed before.
pub async fn put(
    core: &Core,
    link: (&str, &str),
    title: &str,
    html: &str,
    sharing: Sharing,
) -> Result<(), PutError> {
    let server = core.servers().primary();
    put_on(&server, link, title, html, sharing).await
}

/// Puts `html` under link `id` strictly through `server`.
pub async fn put_on(
    server: &ServerContext,
    link: (&str, &str),
    title: &str,
    html: &str,
    sharing: Sharing,
) -> Result<(), PutError> {
    put_on_with_access(
        server,
        link,
        title,
        html,
        sharing,
        &PageShareAccess::default(),
    )
    .await
}

/// Puts `html` under link `id` strictly through `server` with explicit access scope.
/// Strips all plaintext preview headers whenever `access` is non-public (layer 1 OG protection).
pub async fn put_on_with_access(
    server: &ServerContext,
    (id, key): (&str, &str),
    title: &str,
    html: &str,
    sharing: Sharing,
    access: &PageShareAccess,
) -> Result<(), PutError> {
    if server.remote.signed_in_api().is_none() {
        return Err(PutError::SignedOut);
    }
    let seal = Seal::new(id, key)
        .ok_or_else(|| PutError::Refused("the page's link holds no key".into()))?;
    let plain = serde_json::to_vec(&json!({ "title": title, "html": html }))
        .map_err(|error| PutError::Refused(error.to_string()))?;
    let sealed = seal
        .seal(&plain)
        .ok_or_else(|| PutError::Refused("the page could not be sealed".into()))?;
    if sealed.len() > MAX_SEALED_BYTES {
        return Err(PutError::Refused(TOO_LARGE_PROBLEM.into()));
    }
    let mut headers = vec![("x-page-viewer-check", seal.viewer_check().to_owned())];
    access.append_headers(&mut headers);
    let send_preview = sharing.told && access.is_public();
    if send_preview {
        headers.push(("x-page-title", encoded(title)));
        if let Some(kind) = sharing
            .kind
            .as_deref()
            .filter(|k| !k.is_empty() && !k.contains('@'))
        {
            let short: String = kind.chars().take(KIND_CHARS).collect();
            headers.push(("x-page-kind", encoded(&short)));
        }
        let name = server.account.shown().and_then(|person| person.name);
        if let Some(name) = name.filter(|name| !name.contains('@')) {
            headers.push(("x-page-shared-by", encoded(&name)));
        }
    }
    let upload = Upload {
        bytes: sealed.into_bytes(),
        content_type: "application/octet-stream".into(),
        headers,
    };
    let response = match host_send_any_on(
        server,
        Method::PUT,
        &format!("/v1/pages/{id}"),
        Some(upload),
    )
    .await
    {
        Ok(response) => response,
        Err(error) if error.is_unreachable() => {
            return Err(PutError::Transient {
                message: error.message,
                retry_after: None,
                unreachable: true,
            });
        }
        Err(_) if server.remote.signed_in_api().is_none() => return Err(PutError::SignedOut),
        Err(error) => return Err(PutError::Refused(error.message)),
    };
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let hint = retry_after(&response);
    let body = response.text().await.unwrap_or_default();
    Err(map_api_error(status, hint, &body, true))
}

fn map_api_error(
    status: StatusCode,
    hint: Option<Duration>,
    body: &str,
    legacy_size_limit: bool,
) -> PutError {
    let message = error_message(status, body);
    match status {
        StatusCode::UNAUTHORIZED => PutError::SignedOut,
        StatusCode::NOT_FOUND | StatusCode::GONE => PutError::Ended,
        StatusCode::PAYLOAD_TOO_LARGE => PutError::Refused(if legacy_size_limit {
            TOO_LARGE_PROBLEM.into()
        } else {
            message
        }),
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => PutError::Transient {
            message,
            retry_after: hint,
            unreachable: false,
        },
        status if status.is_server_error() => PutError::Transient {
            message,
            retry_after: hint,
            unreachable: false,
        },
        _ => PutError::Refused(message),
    }
}

struct ChunkStream(mpsc::Receiver<Result<Vec<u8>, std::io::Error>>);

impl Stream for ChunkStream {
    type Item = Result<Vec<u8>, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

fn upload_timeout(bytes: u64) -> Duration {
    DIRECT_PUT_MIN_TIMEOUT + Duration::from_secs(bytes / DIRECT_PUT_SLOWEST_BPS)
}

async fn put_bytes_direct(
    client: &reqwest::Client,
    url: &str,
    content_type: &str,
    bytes: Vec<u8>,
) -> Result<(), PutError> {
    let expected_len = bytes.len() as u64;
    for attempt in 0..UPLOAD_ATTEMPTS {
        let send = client
            .put(url)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .header(reqwest::header::CONTENT_LENGTH, expected_len)
            .timeout(upload_timeout(expected_len))
            .body(bytes.clone())
            .send()
            .await;
        match send {
            Ok(response) if response.status().is_success() => return Ok(()),
            Ok(response) => {
                let status = response.status();
                let hint = retry_after(&response);
                let body = response.text().await.unwrap_or_default();
                let retryable = matches!(
                    status,
                    StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                ) || status.is_server_error();
                if retryable && attempt + 1 < UPLOAD_ATTEMPTS {
                    let delay = hint.unwrap_or_else(|| Duration::from_millis(500 * (1 << attempt)));
                    tokio::time::sleep(delay).await;
                    continue;
                }
                let message = error_message(status, &body);
                return Err(if retryable {
                    PutError::Transient {
                        message,
                        retry_after: hint,
                        unreachable: false,
                    }
                } else {
                    PutError::Refused(message)
                });
            }
            Err(error) => {
                if attempt + 1 < UPLOAD_ATTEMPTS {
                    tokio::time::sleep(Duration::from_millis(500 * (1 << attempt))).await;
                    continue;
                }
                return Err(PutError::Transient {
                    message: format!("direct upload failed: {error}"),
                    retry_after: None,
                    unreachable: true,
                });
            }
        }
    }
    Err(PutError::Refused("direct upload failed".into()))
}

fn spawn_chunked_encryptor(
    path: PathBuf,
    expected_plain_size: u64,
    asset_seal: Arc<AssetSeal>,
) -> mpsc::Receiver<Result<Vec<u8>, std::io::Error>> {
    let (tx, rx) = mpsc::channel(2);
    sikemux_base::runtime::spawn_blocking(move || {
        let mut file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(error) => {
                let _ = tx.blocking_send(Err(error));
                return;
            }
        };
        if expected_plain_size == 0 {
            let Some(cipher) = asset_seal.encrypt_chunk(0, true, &[]) else {
                let _ = tx.blocking_send(Err(std::io::Error::other("could not seal empty asset")));
                return;
            };
            let _ = tx.blocking_send(Ok(cipher));
            return;
        }
        let total_chunks = seal::chunk_count(expected_plain_size, CHUNK_PLAIN_BYTES);
        let mut buf = vec![0u8; CHUNK_PLAIN_BYTES];
        let mut remaining = expected_plain_size;
        for chunk_index in 0..total_chunks {
            let want = remaining.min(CHUNK_PLAIN_BYTES as u64) as usize;
            let mut filled = 0usize;
            while filled < want {
                let Some(slice) = buf.get_mut(filled..want) else {
                    let _ =
                        tx.blocking_send(Err(std::io::Error::other("chunk buffer out of bounds")));
                    return;
                };
                match file.read(slice) {
                    Ok(0) => {
                        let _ = tx.blocking_send(Err(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "asset changed on disk during upload",
                        )));
                        return;
                    }
                    Ok(n) => filled += n,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        let _ = tx.blocking_send(Err(error));
                        return;
                    }
                }
            }
            remaining -= want as u64;
            let is_final = chunk_index + 1 == total_chunks;
            let Some(plain) = buf.get(..want) else {
                let _ = tx.blocking_send(Err(std::io::Error::other("chunk buffer out of bounds")));
                return;
            };
            let Some(cipher) = asset_seal.encrypt_chunk(chunk_index, is_final, plain) else {
                let _ = tx.blocking_send(Err(std::io::Error::other("could not seal asset chunk")));
                return;
            };
            if tx.blocking_send(Ok(cipher)).is_err() {
                return;
            }
        }
    });
    rx
}

async fn put_asset_stream(
    client: reqwest::Client,
    url: String,
    content_type: String,
    path: PathBuf,
    plain_size: u64,
    asset_seal: Arc<AssetSeal>,
) -> Result<(), PutError> {
    let expected_cipher_len = seal::chunked_cipher_size(plain_size, CHUNK_PLAIN_BYTES);
    for attempt in 0..UPLOAD_ATTEMPTS {
        let disk_len = std::fs::metadata(&path)
            .map_err(|error| PutError::Refused(format!("could not read asset: {error}")))?
            .len();
        if disk_len != plain_size {
            return Err(PutError::Transient {
                message: "An artifact media file changed during upload.".into(),
                retry_after: None,
                unreachable: false,
            });
        }
        let rx = spawn_chunked_encryptor(path.clone(), plain_size, asset_seal.clone());
        let body = reqwest::Body::wrap_stream(ChunkStream(rx));
        let send = client
            .put(&url)
            .header(reqwest::header::CONTENT_TYPE, &content_type)
            .header(reqwest::header::CONTENT_LENGTH, expected_cipher_len)
            .timeout(upload_timeout(expected_cipher_len))
            .body(body)
            .send()
            .await;
        match send {
            Ok(response) if response.status().is_success() => return Ok(()),
            Ok(response) => {
                let status = response.status();
                let hint = retry_after(&response);
                let body = response.text().await.unwrap_or_default();
                let retryable = matches!(
                    status,
                    StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                ) || status.is_server_error();
                if retryable && attempt + 1 < UPLOAD_ATTEMPTS {
                    let delay = hint.unwrap_or_else(|| Duration::from_millis(500 * (1 << attempt)));
                    tokio::time::sleep(delay).await;
                    continue;
                }
                let message = error_message(status, &body);
                return Err(if retryable {
                    PutError::Transient {
                        message,
                        retry_after: hint,
                        unreachable: false,
                    }
                } else {
                    PutError::Refused(message)
                });
            }
            Err(error) => {
                if attempt + 1 < UPLOAD_ATTEMPTS {
                    tokio::time::sleep(Duration::from_millis(500 * (1 << attempt))).await;
                    continue;
                }
                return Err(PutError::Transient {
                    message: format!("direct asset upload failed: {error}"),
                    retry_after: None,
                    unreachable: true,
                });
            }
        }
    }
    Err(PutError::Refused("direct asset upload failed".into()))
}

/// Uploads a v2 shared page manifest and its chunked-AEAD assets directly to R2 via presigned PUT
/// URLs on the primary server.
pub async fn put_chunked(
    core: &Core,
    link: (&str, &str),
    title: &str,
    html: &str,
    assets: &[ShareAsset],
    sharing: Sharing,
) -> Result<(), PutError> {
    let server = core.servers().primary();
    put_chunked_on(&server, link, title, html, assets, sharing).await
}

/// Uploads a v2 shared page manifest and its chunked-AEAD assets strictly through `server`.
pub async fn put_chunked_on(
    server: &ServerContext,
    link: (&str, &str),
    title: &str,
    html: &str,
    assets: &[ShareAsset],
    sharing: Sharing,
) -> Result<(), PutError> {
    put_chunked_on_with_access(
        server,
        link,
        title,
        html,
        assets,
        sharing,
        &PageShareAccess::default(),
    )
    .await
}

/// Uploads a v2 shared page manifest and its chunked-AEAD assets strictly through `server` with
/// explicit access scope. Strips preview metadata whenever `access` is non-public.
pub async fn put_chunked_on_with_access(
    server: &ServerContext,
    (id, key): (&str, &str),
    title: &str,
    html: &str,
    assets: &[ShareAsset],
    sharing: Sharing,
    access: &PageShareAccess,
) -> Result<(), PutError> {
    if server.remote.signed_in_api().is_none() {
        return Err(PutError::SignedOut);
    }
    let seal = Seal::new(id, key)
        .ok_or_else(|| PutError::Refused("the page's link holds no key".into()))?;

    let mut manifest_assets = BTreeMap::new();
    let mut upload_inputs = Vec::with_capacity(assets.len());
    let mut by_asset_id: HashMap<String, (&ShareAsset, Arc<AssetSeal>)> =
        HashMap::with_capacity(assets.len());

    for (index, asset) in assets.iter().enumerate() {
        let asset_id = format!("a{index}");
        let cipher_size = seal::chunked_cipher_size(asset.size, CHUNK_PLAIN_BYTES);
        let size_i64 = i64::try_from(cipher_size)
            .map_err(|_| PutError::Refused("asset is too large to share".into()))?;
        let asset_seal = Arc::new(
            seal.asset(&asset_id)
                .ok_or_else(|| PutError::Refused("could not derive asset key".into()))?,
        );
        manifest_assets.insert(
            asset.reference.clone(),
            json!({
                "id": asset_id,
                "mime": asset.mime,
                "size": asset.size,
            }),
        );
        upload_inputs.push(PageUploadAssetInput {
            id: asset_id.clone(),
            size: size_i64,
        });
        by_asset_id.insert(asset_id, (asset, asset_seal));
    }

    let plain_manifest = serde_json::to_vec(&json!({
        "version": 2,
        "title": title,
        "html": html,
        "chunkSize": CHUNK_PLAIN_BYTES,
        "assets": manifest_assets,
    }))
    .map_err(|error| PutError::Refused(error.to_string()))?;
    let sealed_manifest = seal
        .seal(&plain_manifest)
        .ok_or_else(|| PutError::Refused("the page could not be sealed".into()))?;
    if sealed_manifest.len() > MAX_SEALED_BYTES {
        return Err(PutError::Refused(TOO_LARGE_PROBLEM.into()));
    }

    let send_preview = sharing.told && access.is_public();
    let preview_title = send_preview.then(|| title.chars().take(HEADER_CHARS).collect::<String>());
    let preview_shared_by = send_preview
        .then(|| {
            server
                .account
                .shown()
                .and_then(|person| person.name)
                .filter(|name| !name.contains('@'))
                .map(|name| name.chars().take(HEADER_CHARS).collect::<String>())
        })
        .flatten();
    let preview_kind = send_preview
        .then(|| {
            sharing
                .kind
                .as_deref()
                .filter(|kind| !kind.is_empty() && !kind.contains('@'))
                .map(|kind| kind.chars().take(KIND_CHARS).collect::<String>())
        })
        .flatten();

    let start_req = PageUploadStartRequest {
        viewer_check: seal.viewer_check().to_owned(),
        anyone: None,
        expires_at: None,
        title: preview_title,
        shared_by: preview_shared_by,
        kind: preview_kind,
        access_level: access.protocol_level(),
        org_id: access.org_id.clone(),
        project_id: access.project_id.clone(),
        manifest_size: sealed_manifest.len() as i64,
        assets: Some(upload_inputs),
    };
    let start_bytes =
        serde_json::to_vec(&start_req).map_err(|error| PutError::Refused(error.to_string()))?;
    let start_upload = Upload {
        bytes: start_bytes,
        content_type: "application/json".into(),
        headers: Vec::new(),
    };

    let start_resp = match host_send_any_on(
        server,
        Method::POST,
        &format!("/v1/pages/{id}/uploads"),
        Some(start_upload),
    )
    .await
    {
        Ok(response) => response,
        Err(error) if error.is_unreachable() => {
            return Err(PutError::Transient {
                message: error.message,
                retry_after: None,
                unreachable: true,
            });
        }
        Err(_) if server.remote.signed_in_api().is_none() => return Err(PutError::SignedOut),
        Err(error) => return Err(PutError::Refused(error.message)),
    };
    let start_status = start_resp.status();
    if !start_status.is_success() {
        let hint = retry_after(&start_resp);
        let body = start_resp.text().await.unwrap_or_default();
        if start_status == StatusCode::SERVICE_UNAVAILABLE
            && error_code(&body).as_deref() == Some("unavailable")
        {
            return Err(PutError::DirectUnavailable);
        }
        if start_status == StatusCode::NOT_FOUND
            && error_message(start_status, &body).starts_with("No route matches")
        {
            return Err(PutError::DirectUnavailable);
        }
        return Err(map_api_error(start_status, hint, &body, false));
    }
    let session: PageUploadSession = start_resp
        .json()
        .await
        .map_err(|error| PutError::Refused(format!("invalid upload session: {error}")))?;

    let client = server
        .http_client()
        .map_err(|error| PutError::Refused(error.message))?;

    put_bytes_direct(
        &client,
        &session.manifest.url,
        &session.manifest.content_type,
        sealed_manifest.into_bytes(),
    )
    .await?;

    let semaphore = Arc::new(Semaphore::new(UPLOAD_CONCURRENCY));
    let mut set = JoinSet::new();
    for target in session.assets {
        let Some((asset, asset_seal)) = by_asset_id.get(&target.id) else {
            return Err(PutError::Refused(format!(
                "server returned unexpected asset target {}",
                target.id
            )));
        };
        let permit = semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| PutError::Refused("upload cancelled".into()))?;
        let client = client.clone();
        let path = asset.path.clone();
        let plain_size = asset.size;
        let asset_seal = asset_seal.clone();
        set.spawn(async move {
            let _permit = permit;
            put_asset_stream(
                client,
                target.url,
                target.content_type,
                path,
                plain_size,
                asset_seal,
            )
            .await
        });
    }
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                set.abort_all();
                return Err(error);
            }
            Err(error) => {
                set.abort_all();
                return Err(PutError::Refused(format!(
                    "asset upload task failed: {error}"
                )));
            }
        }
    }

    let commit_resp = match host_send_any_on(
        server,
        Method::POST,
        &format!("/v1/pages/{id}/uploads/{}/commit", session.revision),
        None,
    )
    .await
    {
        Ok(response) => response,
        Err(error) if error.is_unreachable() => {
            return Err(PutError::Transient {
                message: error.message,
                retry_after: None,
                unreachable: true,
            });
        }
        Err(_) if server.remote.signed_in_api().is_none() => return Err(PutError::SignedOut),
        Err(error) => return Err(PutError::Refused(error.message)),
    };
    let commit_status = commit_resp.status();
    if commit_status.is_success() {
        return Ok(());
    }
    let hint = retry_after(&commit_resp);
    let body = commit_resp.text().await.unwrap_or_default();
    Err(map_api_error(commit_status, hint, &body, false))
}

/// Uploads a v3 universal deliverable/bundle manifest and all its chunked-AEAD file/media assets
/// on the primary server.
#[allow(clippy::too_many_arguments)]
pub async fn put_universal_chunked(
    core: &Core,
    link: (&str, &str),
    title: &str,
    kind: &str,
    html: &str,
    items: &[Value],
    assets: &[ShareAsset],
    sharing: Sharing,
) -> Result<(), PutError> {
    let server = core.servers().primary();
    put_universal_chunked_on(&server, link, title, kind, html, items, assets, sharing).await
}

/// Uploads a v3 universal deliverable/bundle manifest and all its chunked-AEAD file/media assets
/// strictly through `server`.
#[allow(clippy::too_many_arguments)]
pub async fn put_universal_chunked_on(
    server: &ServerContext,
    link: (&str, &str),
    title: &str,
    kind: &str,
    html: &str,
    items: &[Value],
    assets: &[ShareAsset],
    sharing: Sharing,
) -> Result<(), PutError> {
    put_universal_chunked_on_with_access(
        server,
        link,
        title,
        kind,
        html,
        items,
        assets,
        sharing,
        &PageShareAccess::default(),
    )
    .await
}

/// Uploads a v3 universal deliverable/bundle manifest and all its chunked-AEAD file/media assets
/// strictly through `server` with explicit access scope.
#[allow(clippy::too_many_arguments)]
pub async fn put_universal_chunked_on_with_access(
    server: &ServerContext,
    (id, key): (&str, &str),
    title: &str,
    kind: &str,
    html: &str,
    items: &[Value],
    assets: &[ShareAsset],
    sharing: Sharing,
    access: &PageShareAccess,
) -> Result<(), PutError> {
    if server.remote.signed_in_api().is_none() {
        return Err(PutError::SignedOut);
    }
    let seal = Seal::new(id, key)
        .ok_or_else(|| PutError::Refused("the share link holds no key".into()))?;

    let mut manifest_assets = BTreeMap::new();
    let mut upload_inputs = Vec::with_capacity(assets.len());
    let mut by_asset_id: HashMap<String, (&ShareAsset, Arc<AssetSeal>)> =
        HashMap::with_capacity(assets.len());

    for (index, asset) in assets.iter().enumerate() {
        let asset_id = format!("a{index}");
        let cipher_size = seal::chunked_cipher_size(asset.size, CHUNK_PLAIN_BYTES);
        let size_i64 = i64::try_from(cipher_size)
            .map_err(|_| PutError::Refused("asset is too large to share".into()))?;
        let asset_seal = Arc::new(
            seal.asset(&asset_id)
                .ok_or_else(|| PutError::Refused("could not derive asset key".into()))?,
        );
        manifest_assets.insert(
            asset.reference.clone(),
            json!({
                "id": asset_id,
                "mime": asset.mime,
                "size": asset.size,
            }),
        );
        upload_inputs.push(PageUploadAssetInput {
            id: asset_id.clone(),
            size: size_i64,
        });
        by_asset_id.insert(asset_id, (asset, asset_seal));
    }

    let plain_manifest = serde_json::to_vec(&json!({
        "version": 3,
        "title": title,
        "kind": kind,
        "html": html,
        "chunkSize": CHUNK_PLAIN_BYTES,
        "assets": manifest_assets,
        "items": items,
    }))
    .map_err(|error| PutError::Refused(error.to_string()))?;
    let sealed_manifest = seal
        .seal(&plain_manifest)
        .ok_or_else(|| PutError::Refused("the share manifest could not be sealed".into()))?;
    if sealed_manifest.len() > MAX_SEALED_BYTES {
        return Err(PutError::Refused(TOO_LARGE_PROBLEM.into()));
    }

    let send_preview = sharing.told && access.is_public();
    let preview_title = send_preview.then(|| title.chars().take(HEADER_CHARS).collect::<String>());
    let preview_shared_by = send_preview
        .then(|| {
            server
                .account
                .shown()
                .and_then(|person| person.name)
                .filter(|name| !name.contains('@'))
                .map(|name| name.chars().take(HEADER_CHARS).collect::<String>())
        })
        .flatten();
    let preview_kind = send_preview
        .then(|| {
            sharing
                .kind
                .as_deref()
                .unwrap_or(kind)
                .chars()
                .take(KIND_CHARS)
                .collect::<String>()
        })
        .filter(|value| !value.is_empty() && !value.contains('@'));

    let start_req = PageUploadStartRequest {
        viewer_check: seal.viewer_check().to_owned(),
        anyone: None,
        expires_at: None,
        title: preview_title,
        shared_by: preview_shared_by,
        kind: preview_kind,
        access_level: access.protocol_level(),
        org_id: access.org_id.clone(),
        project_id: access.project_id.clone(),
        manifest_size: sealed_manifest.len() as i64,
        assets: Some(upload_inputs),
    };
    let start_bytes =
        serde_json::to_vec(&start_req).map_err(|error| PutError::Refused(error.to_string()))?;
    let start_upload = Upload {
        bytes: start_bytes,
        content_type: "application/json".into(),
        headers: Vec::new(),
    };

    let start_resp = match host_send_any_on(
        server,
        Method::POST,
        &format!("/v1/pages/{id}/uploads"),
        Some(start_upload),
    )
    .await
    {
        Ok(response) => response,
        Err(error) if error.is_unreachable() => {
            return Err(PutError::Transient {
                message: error.message,
                retry_after: None,
                unreachable: true,
            });
        }
        Err(_) if server.remote.signed_in_api().is_none() => return Err(PutError::SignedOut),
        Err(error) => return Err(PutError::Refused(error.message)),
    };
    let start_status = start_resp.status();
    if !start_status.is_success() {
        let hint = retry_after(&start_resp);
        let body = start_resp.text().await.unwrap_or_default();
        if start_status == StatusCode::SERVICE_UNAVAILABLE
            && error_code(&body).as_deref() == Some("unavailable")
        {
            return Err(PutError::DirectUnavailable);
        }
        if start_status == StatusCode::NOT_FOUND
            && error_message(start_status, &body).starts_with("No route matches")
        {
            return Err(PutError::DirectUnavailable);
        }
        return Err(map_api_error(start_status, hint, &body, false));
    }
    let session: PageUploadSession = start_resp
        .json()
        .await
        .map_err(|error| PutError::Refused(format!("invalid upload session: {error}")))?;

    let client = server
        .http_client()
        .map_err(|error| PutError::Refused(error.message))?;

    put_bytes_direct(
        &client,
        &session.manifest.url,
        &session.manifest.content_type,
        sealed_manifest.into_bytes(),
    )
    .await?;

    let semaphore = Arc::new(Semaphore::new(UPLOAD_CONCURRENCY));
    let mut set = JoinSet::new();
    for target in session.assets {
        let Some((asset, asset_seal)) = by_asset_id.get(&target.id) else {
            return Err(PutError::Refused(format!(
                "server returned unexpected asset target {}",
                target.id
            )));
        };
        let permit = semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| PutError::Refused("upload cancelled".into()))?;
        let client = client.clone();
        let path = asset.path.clone();
        let plain_size = asset.size;
        let asset_seal = asset_seal.clone();
        set.spawn(async move {
            let _permit = permit;
            put_asset_stream(
                client,
                target.url,
                target.content_type,
                path,
                plain_size,
                asset_seal,
            )
            .await
        });
    }
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                set.abort_all();
                return Err(error);
            }
            Err(error) => {
                set.abort_all();
                return Err(PutError::Refused(format!(
                    "asset upload task failed: {error}"
                )));
            }
        }
    }

    let commit_resp = match host_send_any_on(
        server,
        Method::POST,
        &format!("/v1/pages/{id}/uploads/{}/commit", session.revision),
        None,
    )
    .await
    {
        Ok(response) => response,
        Err(error) if error.is_unreachable() => {
            return Err(PutError::Transient {
                message: error.message,
                retry_after: None,
                unreachable: true,
            });
        }
        Err(_) if server.remote.signed_in_api().is_none() => return Err(PutError::SignedOut),
        Err(error) => return Err(PutError::Refused(error.message)),
    };
    let commit_status = commit_resp.status();
    if commit_status.is_success() {
        return Ok(());
    }
    let hint = retry_after(&commit_resp);
    let body = commit_resp.text().await.unwrap_or_default();
    Err(map_api_error(commit_status, hint, &body, false))
}

/// Fallback single-blob upload for v3 universal shares when direct-to-R2 uploads are unavailable.
#[allow(clippy::too_many_arguments)]
pub async fn put_universal_inline(
    core: &Core,
    link: (&str, &str),
    title: &str,
    kind: &str,
    html: &str,
    items: &[Value],
    assets: &[ShareAsset],
    sharing: Sharing,
) -> Result<(), PutError> {
    let server = core.servers().primary();
    put_universal_inline_on(&server, link, title, kind, html, items, assets, sharing).await
}

/// Fallback single-blob upload for v3 universal shares strictly through `server`.
#[allow(clippy::too_many_arguments)]
pub async fn put_universal_inline_on(
    server: &ServerContext,
    link: (&str, &str),
    title: &str,
    kind: &str,
    html: &str,
    items: &[Value],
    assets: &[ShareAsset],
    sharing: Sharing,
) -> Result<(), PutError> {
    put_universal_inline_on_with_access(
        server,
        link,
        title,
        kind,
        html,
        items,
        assets,
        sharing,
        &PageShareAccess::default(),
    )
    .await
}

/// Fallback single-blob upload for v3 universal shares strictly through `server` with explicit
/// access scope.
#[allow(clippy::too_many_arguments)]
pub async fn put_universal_inline_on_with_access(
    server: &ServerContext,
    (id, key): (&str, &str),
    title: &str,
    kind: &str,
    html: &str,
    items: &[Value],
    assets: &[ShareAsset],
    sharing: Sharing,
    access: &PageShareAccess,
) -> Result<(), PutError> {
    use base64::Engine as _;

    if server.remote.signed_in_api().is_none() {
        return Err(PutError::SignedOut);
    }
    let seal = Seal::new(id, key)
        .ok_or_else(|| PutError::Refused("the share link holds no key".into()))?;

    let total_plain: u64 = assets.iter().map(|asset| asset.size).sum();
    if total_plain > MAX_INLINE_ASSETS_PLAIN_BYTES {
        return Err(PutError::Refused(TOO_LARGE_PROBLEM.into()));
    }

    let assets_owned = assets.to_vec();
    let inline_assets = sikemux_base::runtime::spawn_blocking(move || {
        let mut map = BTreeMap::new();
        for asset in assets_owned {
            let bytes = std::fs::read(&asset.path)
                .map_err(|error| format!("could not read {}: {error}", asset.reference))?;
            map.insert(
                asset.reference,
                json!({
                    "mime": asset.mime,
                    "size": bytes.len(),
                    "base64": base64::engine::general_purpose::STANDARD.encode(bytes),
                }),
            );
        }
        Ok::<_, String>(map)
    })
    .await
    .map_err(|error| PutError::Refused(error.to_string()))?
    .map_err(PutError::Refused)?;

    let plain = serde_json::to_vec(&json!({
        "version": 3,
        "title": title,
        "kind": kind,
        "html": html,
        "chunkSize": CHUNK_PLAIN_BYTES,
        "assets": {},
        "inlineAssets": inline_assets,
        "items": items,
    }))
    .map_err(|error| PutError::Refused(error.to_string()))?;
    let sealed = seal
        .seal(&plain)
        .ok_or_else(|| PutError::Refused("the share could not be sealed".into()))?;
    if sealed.len() > MAX_SEALED_BYTES {
        return Err(PutError::Refused(TOO_LARGE_PROBLEM.into()));
    }

    let mut headers = vec![("x-page-viewer-check", seal.viewer_check().to_owned())];
    access.append_headers(&mut headers);
    let send_preview = sharing.told && access.is_public();
    if send_preview {
        headers.push(("x-page-title", encoded(title)));
        let label = sharing.kind.as_deref().unwrap_or(kind);
        if !label.is_empty() && !label.contains('@') {
            let short: String = label.chars().take(KIND_CHARS).collect();
            headers.push(("x-page-kind", encoded(&short)));
        }
        let name = server.account.shown().and_then(|person| person.name);
        if let Some(name) = name.filter(|name| !name.contains('@')) {
            headers.push(("x-page-shared-by", encoded(&name)));
        }
    }
    let upload = Upload {
        bytes: sealed.into_bytes(),
        content_type: "application/octet-stream".into(),
        headers,
    };
    let response = match host_send_any_on(
        server,
        Method::PUT,
        &format!("/v1/pages/{id}"),
        Some(upload),
    )
    .await
    {
        Ok(response) => response,
        Err(error) if error.is_unreachable() => {
            return Err(PutError::Transient {
                message: error.message,
                retry_after: None,
                unreachable: true,
            });
        }
        Err(_) if server.remote.signed_in_api().is_none() => return Err(PutError::SignedOut),
        Err(error) => return Err(PutError::Refused(error.message)),
    };
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let hint = retry_after(&response);
    let body = response.text().await.unwrap_or_default();
    Err(map_api_error(status, hint, &body, true))
}

/// Ends link `id` on the primary server. One the server no longer holds has ended already.
pub async fn delete(core: &Core, id: &str) -> CoreResult<()> {
    let server = core.servers().primary();
    delete_on(&server, id).await
}

/// Updates access scope on an existing shared page in place via `PATCH /v1/pages/{id}/access`.
pub async fn update_access_on(
    server: &ServerContext,
    id: &str,
    access: &PageShareAccess,
) -> CoreResult<()> {
    let Some(level) = access.protocol_level() else {
        return Err("accessLevel must be 'public', 'org', or 'project'".into());
    };
    let payload = PageAccessUpdate {
        access_level: level,
        org_id: access.org_id.clone(),
        project_id: access.project_id.clone(),
    };
    let bytes = serde_json::to_vec(&payload).map_err(|error| CoreError::from(error.to_string()))?;
    let upload = Upload {
        bytes,
        content_type: "application/json".into(),
        headers: Vec::new(),
    };
    let answer = match host_send_any_on(
        server,
        Method::PATCH,
        &format!("/v1/pages/{id}/access"),
        Some(upload),
    )
    .await
    {
        Ok(answer) => answer,
        Err(error) if error.is_unreachable() => {
            return Err(CoreError {
                unreachable: true,
                ..CoreError::from(UNREACHABLE_PROBLEM)
            });
        }
        Err(error) => return Err(error),
    };
    let status = answer.status();
    if status.is_success() {
        return Ok(());
    }
    if status == StatusCode::UNAUTHORIZED {
        return Err(CoreError::from(SIGNED_OUT_PROBLEM));
    }
    let body = answer.text().await.unwrap_or_default();
    Err(error_message(status, &body).into())
}

/// Ends link `id` strictly through `server`.
pub async fn delete_on(server: &ServerContext, id: &str) -> CoreResult<()> {
    let answer =
        match host_send_any_on(server, Method::DELETE, &format!("/v1/pages/{id}"), None).await {
            Ok(answer) => answer,
            Err(error) if error.is_unreachable() => {
                eprintln!("sikemux core: could not stop shared page {id}: {error}");
                return Err(CoreError {
                    unreachable: true,
                    ..CoreError::from(UNREACHABLE_PROBLEM)
                });
            }
            Err(error) => return Err(error),
        };
    let status = answer.status();
    if status.is_success() || matches!(status, StatusCode::NOT_FOUND | StatusCode::GONE) {
        return Ok(());
    }
    if status == StatusCode::UNAUTHORIZED {
        return Err(CoreError::from(SIGNED_OUT_PROBLEM));
    }
    let body = answer.text().await.unwrap_or_default();
    Err(error_message(status, &body).into())
}
