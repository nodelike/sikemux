//! Pictures a service shows beside its text. The window only draws images the
//! app holds itself, so each is fetched by the plugin and handed over as a
//! `data:` address.

use std::future::Future;
use std::path::Path;

use base64::Engine;
use reqwest::{RequestBuilder, Response, Url};

use crate::http::{read_body, Http};
use crate::service::{Service, ServiceError};
use crate::store::{self, Accounts, HostAccount, HostConfig};

pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// How many addresses are asked for one image before it is given up on.
const MAX_HOPS: usize = 3;

/// `image/png` and the like, and nothing that could break out of a `data:` address.
pub fn image_kind(content_type: &str) -> Option<String> {
    let kind = content_type.split(';').next()?.trim().to_ascii_lowercase();
    let plain = kind
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '+' | '.' | '-'));
    (kind.starts_with("image/") && plain).then_some(kind)
}

pub fn data_address(kind: &str, bytes: &[u8]) -> String {
    format!(
        "data:{kind};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// Asks for an image, following it wherever it moves. `prepare` sees each
/// address before it is asked: it refuses one the plugin does not fetch, and
/// adds the plugin's credential to the request where that address should get
/// it. The first answer that is not a move comes back, for the plugin to read.
pub async fn follow<S, F, Fut>(
    http: &Http<S>,
    mut url: Url,
    mut prepare: F,
) -> Result<Response, ServiceError<S>>
where
    S: Service,
    F: FnMut(Url, RequestBuilder) -> Fut,
    Fut: Future<Output = Result<RequestBuilder, ServiceError<S>>>,
{
    for _ in 0..MAX_HOPS {
        let request = prepare(url.clone(), http.client()?.get(url.clone())).await?;
        let response = http.send(request).await?;
        if !response.status().is_redirection() {
            return Ok(response);
        }
        url = moved_to(&response, &url)?;
    }
    Err(ServiceError::Response(
        "the image moved too many times".into(),
    ))
}

fn moved_to<S: Service>(response: &Response, from: &Url) -> Result<Url, ServiceError<S>> {
    response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .and_then(|location| from.join(location).ok())
        .ok_or_else(|| ServiceError::Response("the image moved to no address".into()))
}

pub fn https_authority(url: &Url) -> Option<(&str, String)> {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?;
    let authority = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    Some((host, authority))
}

pub fn refused<S: Service>() -> ServiceError<S> {
    ServiceError::BadArg(format!("that is not an image {} serves", S::NAME))
}

pub async fn fetch<S, F, Fut>(
    http: &Http<S>,
    raw_url: &str,
    prepare: F,
) -> Result<String, ServiceError<S>>
where
    S: Service,
    F: FnMut(Url, RequestBuilder) -> Fut,
    Fut: Future<Output = Result<RequestBuilder, ServiceError<S>>>,
{
    let url = Url::parse(raw_url).map_err(|_| refused::<S>())?;
    let response = follow(http, url, prepare).await?;
    let status = response.status();
    if !status.is_success() {
        return Err(S::refused(status, &[], None));
    }
    read_image(response).await
}

pub fn match_host_account<'a>(
    url: &Url,
    accounts: &'a [HostAccount],
    public: impl FnOnce(&Url, &str) -> bool,
) -> Option<Option<&'a HostAccount>> {
    let (host, with_port) = https_authority(url)?;
    if let Some(account) = accounts.iter().find(|account| account.host == with_port) {
        return Some(Some(account));
    }
    public(url, host).then_some(None)
}

pub async fn fetch_for_host<S, F, Fut>(
    http: &Http<S>,
    data_dir: &Path,
    raw_url: &str,
    public: impl Fn(&Url, &str) -> bool + Copy,
    authorize: F,
) -> Result<String, ServiceError<S>>
where
    S: Service,
    F: Fn(String, RequestBuilder) -> Fut + Copy,
    Fut: Future<Output = Result<RequestBuilder, ServiceError<S>>>,
{
    let chosen = crate::account::chosen();
    let mut accounts = store::load::<HostConfig>(data_dir)?.in_order();
    accounts.sort_by_key(|account| Some(&account.id) != chosen.as_ref());
    let accounts = &accounts;
    fetch(http, raw_url, move |url, request| async move {
        let Some(owner) = match_host_account(&url, accounts, public).ok_or_else(refused::<S>)?
        else {
            return Ok(request);
        };
        authorize(owner.id.clone(), request).await
    })
    .await
}

pub async fn read_image<S: Service>(response: Response) -> Result<String, ServiceError<S>> {
    let kind = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .and_then(image_kind)
        .ok_or_else(|| ServiceError::Response("that address is not an image".into()))?;
    let bytes = read_body(response, MAX_IMAGE_BYTES).await?;
    Ok(data_address(&kind, &bytes))
}
