//! Zero-knowledge E2EE org sync for Shared Space LWW-CRDT documents and 64-hex blobs.
//! Uses the Org Vault key and binds every push/blob upload to `X-Org-Vault-Generation`.

use reqwest::Method;

use super::super::super::account::api::{host_send_any, Upload};
use super::super::super::vault::{open_bound, org as org_vault, seal_bound, Key};
use super::super::super::{Core, CoreError, CoreResult};
use crate::accounts::vault::{ModDocumentPut, ModFileStored, ModsPulled, ModsPush, ModsPushed};

const GENERATION_HEADER: &str = "x-org-vault-generation";

pub(crate) fn org_space_aad(org_id: &str, namespace: &str, id: &str) -> String {
    format!("org-space/v1/{org_id}/{namespace}/{id}")
}

pub(crate) fn seal_org_payload(
    key: &Key,
    org_id: &str,
    namespace: &str,
    id: &str,
    plaintext: &[u8],
) -> CoreResult<String> {
    let aad = org_space_aad(org_id, namespace, id);
    seal_bound(key, &aad, plaintext)
        .ok_or_else(|| CoreError::from("failed to seal org space payload"))
}

pub(crate) fn open_org_payload(
    key: &Key,
    org_id: &str,
    namespace: &str,
    id: &str,
    sealed: &str,
) -> CoreResult<Vec<u8>> {
    let aad = org_space_aad(org_id, namespace, id);
    open_bound(key, &aad, sealed).ok_or_else(|| CoreError::from("failed to open org space payload"))
}

#[allow(dead_code)]
pub(crate) async fn push_org_documents(
    core: &Core,
    org_id: &str,
    documents: Vec<ModDocumentPut>,
) -> CoreResult<ModsPushed> {
    let (generation, _) = org_vault::held_key(core, org_id)
        .ok_or_else(|| CoreError::from("this host does not hold the org vault key"))?;
    let body = serde_json::to_vec(&ModsPush {
        generation,
        documents,
    })?;
    let path = format!("/v1/orgs/{org_id}/mods/documents");
    let response = host_send_any(
        core,
        Method::POST,
        &path,
        Some(Upload {
            bytes: body,
            content_type: "application/json".into(),
            headers: vec![(GENERATION_HEADER, generation.to_string())],
        }),
    )
    .await?;
    let status = response.status();
    if !status.is_success() {
        let detail = response.text().await.unwrap_or_default();
        return Err(CoreError::from(format!(
            "org space push failed ({status}): {detail}"
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| CoreError::unreachable("org space push response failed", &error))?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[allow(dead_code)]
pub(crate) async fn pull_org_documents(
    core: &Core,
    org_id: &str,
    since: u64,
) -> CoreResult<ModsPulled> {
    let path = format!("/v1/orgs/{org_id}/mods/documents?since={since}");
    let response = host_send_any(core, Method::GET, &path, None).await?;
    let status = response.status();
    if !status.is_success() {
        let detail = response.text().await.unwrap_or_default();
        return Err(CoreError::from(format!(
            "org space pull failed ({status}): {detail}"
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| CoreError::unreachable("org space pull response failed", &error))?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[allow(dead_code)]
pub(crate) async fn put_org_blob(
    core: &Core,
    org_id: &str,
    namespace: &str,
    blob_id: &str,
    plaintext: &[u8],
) -> CoreResult<ModFileStored> {
    let (generation, key) = org_vault::held_key(core, org_id)
        .ok_or_else(|| CoreError::from("this host does not hold the org vault key"))?;
    let sealed = seal_org_payload(&key, org_id, namespace, blob_id, plaintext)?;
    let path = format!("/v1/orgs/{org_id}/mods/{namespace}/files/{blob_id}");
    let response = host_send_any(
        core,
        Method::PUT,
        &path,
        Some(Upload {
            bytes: sealed.into_bytes(),
            content_type: "application/octet-stream".into(),
            headers: vec![(GENERATION_HEADER, generation.to_string())],
        }),
    )
    .await?;
    let status = response.status();
    if !status.is_success() {
        let detail = response.text().await.unwrap_or_default();
        return Err(CoreError::from(format!(
            "org space blob upload failed ({status}): {detail}"
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| CoreError::unreachable("org space blob upload response failed", &error))?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[allow(dead_code)]
pub(crate) async fn get_org_blob(
    core: &Core,
    org_id: &str,
    namespace: &str,
    blob_id: &str,
) -> CoreResult<Vec<u8>> {
    let (_, key) = org_vault::held_key(core, org_id)
        .ok_or_else(|| CoreError::from("this host does not hold the org vault key"))?;
    let path = format!("/v1/orgs/{org_id}/mods/{namespace}/files/{blob_id}");
    let response = host_send_any(core, Method::GET, &path, None).await?;
    let status = response.status();
    if !status.is_success() {
        let detail = response.text().await.unwrap_or_default();
        return Err(CoreError::from(format!(
            "org space blob fetch failed ({status}): {detail}"
        )));
    }
    let sealed = response
        .text()
        .await
        .map_err(|error| CoreError::unreachable("org space blob response failed", &error))?;
    open_org_payload(&key, org_id, namespace, blob_id, &sealed)
}
