//! The person's own vault on the account (ADR 0016): items and documents sealed under the
//! account vault's key, so the accounts server holds only random ids, padded sizes, revisions
//! and times. Titles, field names, values and filenames all travel inside the ciphertext.
//!
//! Each host keeps it one of two ways. `full` keeps a sealed copy on disk for working offline.
//! `on_demand`, the default, keeps the key and what it read in memory only.

use reqwest::{Method, StatusCode};
use serde_json::json;
use sikemux_process::sync::Locked;

use crate::accounts::vault::{
    VaultHostMode, VaultHostModePut, VaultPersonal, VaultPersonalDoc, VaultPersonalEntry,
    VaultPersonalEntryPut, VaultPersonalReseal,
};

use super::super::account::api::{as_host_on, host_send_any_on, Upload};
use super::super::remote_state::RemoteParts;
use super::super::workspace_state::WorkspaceParts;
use super::super::{Core, CoreError, CoreResult};
use super::seal::{self, Key};

/// Items are padded to a power of two between these, so the server learns only the bucket.
const ITEM_SMALLEST: usize = 1024;
/// The largest bucket whose sealed text still fits the protocol's `VaultSealed`.
pub const ITEM_LARGEST: usize = 32 * 1024;
/// A sealed document is exactly a power of two between these.
const DOC_SMALLEST: usize = 64 * 1024;
pub const DOC_LARGEST: usize = 32 * 1024 * 1024;
/// What AES-GCM adds to a sealed text: its nonce and its tag.
const SEAL_OVERHEAD: usize = 12 + 16;
const ITEM_LENGTH: usize = 4;
const DOC_LENGTH: usize = 8;

/// How the server answered a write that names the revision it replaces.
#[derive(Debug, PartialEq, Eq)]
pub enum Written<T> {
    Done(T),
    /// Another host wrote first: read again and merge.
    Conflict,
    /// The account's vault is full.
    Full,
}

/// A new random id for an item, which its document shares.
pub fn new_id() -> Option<String> {
    seal::random_key().map(hex::encode)
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn padded(plain: &[u8], header: usize, smallest: usize, largest: usize) -> Option<Vec<u8>> {
    let length = plain.len();
    let bucket = (length + header + SEAL_OVERHEAD)
        .max(smallest)
        .checked_next_power_of_two()?;
    if bucket > largest {
        return None;
    }
    let mut out = Vec::with_capacity(bucket - SEAL_OVERHEAD);
    match header {
        ITEM_LENGTH => out.extend_from_slice(&u32::try_from(length).ok()?.to_be_bytes()),
        _ => out.extend_from_slice(&(length as u64).to_be_bytes()),
    }
    out.extend_from_slice(plain);
    out.resize(bucket - SEAL_OVERHEAD, 0);
    Some(out)
}

fn unpadded(mut padded: Vec<u8>, header: usize) -> Option<Vec<u8>> {
    let length = usize::try_from(match header {
        ITEM_LENGTH => u64::from(u32::from_be_bytes(padded.get(..4)?.try_into().ok()?)),
        _ => u64::from_be_bytes(padded.get(..8)?.try_into().ok()?),
    })
    .ok()?;
    if padded.len() < header + length {
        return None;
    }
    padded.truncate(header + length);
    padded.drain(..header);
    Some(padded)
}

fn item_context(id: &str, generation: i64, revision: i64) -> String {
    format!("sikemux-vault-personal-item|v1|{id}|{generation}|{revision}")
}

fn doc_context(id: &str) -> String {
    format!("sikemux-vault-personal-doc|v1|{id}")
}

/// Seals an item as it will read at `revision`, under the vault key of `generation`.
pub fn seal_item(
    vault: &Key,
    id: &str,
    generation: i64,
    revision: i64,
    plain: &[u8],
) -> Option<String> {
    let padded = padded(plain, ITEM_LENGTH, ITEM_SMALLEST, ITEM_LARGEST)?;
    seal::seal_bound(vault, &item_context(id, generation, revision), &padded)
}

/// Opens an item the server handed back, only if it was sealed for the id, generation and
/// revision the server lists it under.
pub fn open_item(vault: &Key, entry: &VaultPersonalEntry) -> Option<Vec<u8>> {
    let context = item_context(&entry.id, entry.generation, entry.revision);
    unpadded(
        seal::open_bound(vault, &context, &entry.sealed)?,
        ITEM_LENGTH,
    )
}

/// Seals a document under its own key, which travels inside its item.
pub fn seal_doc(doc: &Key, id: &str, plain: &[u8]) -> Option<Vec<u8>> {
    let padded = padded(plain, DOC_LENGTH, DOC_SMALLEST, DOC_LARGEST)?;
    seal::seal_bytes(doc, &doc_context(id), &padded)
}

pub fn open_doc(doc: &Key, id: &str, sealed: &[u8]) -> Option<Vec<u8>> {
    unpadded(seal::open_bytes(doc, &doc_context(id), sealed)?, DOC_LENGTH)
}

/// How this host keeps the person's own vault, as it last read the vault. A host the person
/// never chose for keeps it on demand.
pub fn mode(core: &Core) -> VaultHostMode {
    match core.vault().state.locked().mode {
        Some(VaultHostMode::Full) => VaultHostMode::Full,
        _ => VaultHostMode::OnDemand,
    }
}

/// The items and documents of the person's own vault, as the server lists them.
pub async fn read(core: &Core) -> CoreResult<VaultPersonal> {
    let server = core.servers().primary_for_cloud_only("personal_vault");
    as_host_on(core, &server, Method::GET, "/v1/vault/personal", None).await
}

async fn written<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
    path: &str,
) -> CoreResult<Written<Option<T>>> {
    match response.status() {
        StatusCode::CONFLICT => return Ok(Written::Conflict),
        StatusCode::PAYLOAD_TOO_LARGE => return Ok(Written::Full),
        StatusCode::NO_CONTENT => return Ok(Written::Done(None)),
        status if !status.is_success() => {
            let said = response.text().await.unwrap_or_default();
            return Err(format!("the accounts server answered {status} to {path}: {said}").into());
        }
        _ => {}
    }
    let body = response.bytes().await.map_err(|error| {
        CoreError::unreachable(&format!("the answer to {path} broke off"), &error)
    })?;
    serde_json::from_slice::<serde_json::Value>(&body)
        .and_then(serde_json::from_value)
        .map(Written::Done)
        .map_err(|error| {
            CoreError::from(format!(
                "the accounts server's answer to {path} is not what this build reads: {error}"
            ))
        })
}

fn checked(id: &str) -> CoreResult<&str> {
    valid_id(id)
        .then_some(id)
        .ok_or_else(|| CoreError::from("not an id of the person's own vault"))
}

fn some<T>(written: Written<Option<T>>, path: &str) -> CoreResult<Written<T>> {
    Ok(match written {
        Written::Done(Some(done)) => Written::Done(done),
        Written::Done(None) => {
            return Err(format!("the accounts server answered {path} with nothing").into())
        }
        Written::Conflict => Written::Conflict,
        Written::Full => Written::Full,
    })
}

fn none<T>(written: Written<Option<T>>) -> Written<()> {
    match written {
        Written::Done(_) => Written::Done(()),
        Written::Conflict => Written::Conflict,
        Written::Full => Written::Full,
    }
}

/// Writes an item over `put.revision`, the one this host last read, or 0 for a new one.
pub async fn put_item(
    core: &Core,
    id: &str,
    put: &VaultPersonalEntryPut,
) -> CoreResult<Written<VaultPersonalEntry>> {
    let path = format!("/v1/vault/personal/entries/{}", checked(id)?);
    let body = Upload {
        bytes: serde_json::to_vec(&json!(put))?,
        content_type: "application/json".into(),
        headers: Vec::new(),
    };
    let server = core.servers().primary_for_cloud_only("personal_vault");
    let response = host_send_any_on(&server, Method::PUT, &path, Some(body)).await?;
    some(written(response, &path).await?, &path)
}

pub async fn delete_item(core: &Core, id: &str, revision: i64) -> CoreResult<Written<()>> {
    let path = format!(
        "/v1/vault/personal/entries/{}?revision={revision}",
        checked(id)?
    );
    let server = core.servers().primary_for_cloud_only("personal_vault");
    let response = host_send_any_on(&server, Method::DELETE, &path, None).await?;
    Ok(none(written::<serde_json::Value>(response, &path).await?))
}

/// Writes an item's sealed document over `revision`, the one this host last read, or 0.
pub async fn put_doc(
    core: &Core,
    id: &str,
    revision: i64,
    sealed: Vec<u8>,
) -> CoreResult<Written<VaultPersonalDoc>> {
    let path = format!(
        "/v1/vault/personal/docs/{}?revision={revision}",
        checked(id)?
    );
    let body = Upload {
        bytes: sealed,
        content_type: "application/octet-stream".into(),
        headers: Vec::new(),
    };
    let server = core.servers().primary_for_cloud_only("personal_vault");
    let response = host_send_any_on(&server, Method::PUT, &path, Some(body)).await?;
    some(written(response, &path).await?, &path)
}

pub async fn get_doc(core: &Core, id: &str) -> CoreResult<Vec<u8>> {
    let path = format!("/v1/vault/personal/docs/{}", checked(id)?);
    let server = core.servers().primary_for_cloud_only("personal_vault");
    let response = host_send_any_on(&server, Method::GET, &path, None).await?;
    if !response.status().is_success() {
        return Err(format!(
            "the accounts server answered {} to {path}",
            response.status()
        )
        .into());
    }
    let bytes = response.bytes().await.map_err(|error| {
        CoreError::unreachable(&format!("the answer to {path} broke off"), &error)
    })?;
    if bytes.len() > DOC_LARGEST {
        return Err(format!("the document at {path} is larger than any this host sends").into());
    }
    Ok(bytes.to_vec())
}

/// Sets how `host` keeps the person's own vault. The vault reads again, so this host keeps or
/// drops its key as the new mode says.
pub async fn set_mode(core: &Core, host: &str, mode: VaultHostMode) -> CoreResult<()> {
    if mode == VaultHostMode::Unknown {
        return Err("not a way to keep the vault".into());
    }
    let path = format!("/v1/vault/hosts/{host}/mode");
    let body = Upload {
        bytes: serde_json::to_vec(&json!(VaultHostModePut { mode }))?,
        content_type: "application/json".into(),
        headers: Vec::new(),
    };
    let server = core.servers().primary_for_cloud_only("personal_vault");
    let response = host_send_any_on(&server, Method::PUT, &path, Some(body)).await?;
    if !response.status().is_success() {
        let status = response.status();
        let said = response.text().await.unwrap_or_default();
        return Err(format!("the accounts server answered {status}: {said}").into());
    }
    core.vault().wake();
    Ok(())
}

/// This host left the account, removed from it or not: it drops the vault key it kept and
/// what it kept of the person's own vault. Each use it logged stays on the account.
pub fn left(core: &Core, account: &str) {
    core.vault().state.locked().key = None;
    let (data_dir, account) = (core.data_dir().clone(), account.to_owned());
    std::thread::spawn(move || {
        if let Err(error) = super::local::forget_key(data_dir.as_deref(), &account) {
            eprintln!(
                "sikemux core: the account vault's key was not dropped from the keychain: {error}"
            );
        }
    });
    (core.remote_above().vault_left)(core);
}

/// Every item sealed again under the next key, keeping its id and revision, for the vault's
/// key to be replaced. One that does not open stops the replacement: the server would keep it
/// sealed under a key the remaining hosts no longer get.
pub fn resealed(
    entries: &[VaultPersonalEntry],
    key: &Key,
    next: &Key,
    generation: i64,
) -> Result<Vec<VaultPersonalReseal>, String> {
    entries
        .iter()
        .map(|entry| {
            let plain =
                open_item(key, entry).ok_or_else(|| format!("item {} does not open", entry.id))?;
            let sealed = seal_item(next, &entry.id, generation, entry.revision, &plain)
                .ok_or_else(|| format!("item {} could not be sealed again", entry.id))?;
            Ok(VaultPersonalReseal {
                id: entry.id.clone(),
                sealed,
                revision: entry.revision,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, generation: i64, revision: i64, sealed: String) -> VaultPersonalEntry {
        VaultPersonalEntry {
            id: id.to_owned(),
            generation,
            sealed,
            revision,
            updated_by: "host".into(),
            updated_at: "2026-12-13T00:00:00Z".into(),
        }
    }

    #[test]
    fn items_of_any_length_in_a_bucket_seal_to_the_same_size() {
        let (key, id) = (seal::random_key().unwrap(), new_id().unwrap());
        let short = seal_item(&key, &id, 1, 1, b"a").unwrap();
        let long = seal_item(&key, &id, 1, 1, &[7; 900]).unwrap();
        assert_eq!(short.len(), long.len());
        let larger = seal_item(&key, &id, 1, 1, &[7; 2000]).unwrap();
        assert!(larger.len() > short.len());
        assert!(seal_item(&key, &id, 1, 1, &[7; ITEM_LARGEST]).is_none());
        let biggest = seal_item(&key, &id, 1, 1, &[7; ITEM_LARGEST - 64]).unwrap();
        assert!(biggest.len() <= 87_400);
        let opened = open_item(&key, &entry(&id, 1, 1, long)).unwrap();
        assert_eq!(opened, vec![7; 900]);
    }

    #[test]
    fn an_item_moved_to_another_id_generation_or_revision_does_not_open() {
        let (key, id, other) = (
            seal::random_key().unwrap(),
            new_id().unwrap(),
            new_id().unwrap(),
        );
        let sealed = seal_item(&key, &id, 2, 5, b"secret").unwrap();
        assert!(open_item(&key, &entry(&id, 2, 5, sealed.clone())).is_some());
        assert!(open_item(&key, &entry(&other, 2, 5, sealed.clone())).is_none());
        assert!(open_item(&key, &entry(&id, 1, 5, sealed.clone())).is_none());
        assert!(open_item(&key, &entry(&id, 2, 4, sealed.clone())).is_none());
        let forged = seal_item(&seal::random_key().unwrap(), &id, 2, 5, b"forged").unwrap();
        assert!(open_item(&key, &entry(&id, 2, 5, forged)).is_none());
    }

    #[test]
    fn a_sealed_document_is_exactly_its_bucket_and_opens_only_under_its_id() {
        let (doc, id) = (seal::random_key().unwrap(), new_id().unwrap());
        let sealed = seal_doc(&doc, &id, b"%PDF").unwrap();
        assert_eq!(sealed.len(), DOC_SMALLEST);
        let sealed = seal_doc(&doc, &id, &vec![1; DOC_SMALLEST]).unwrap();
        assert_eq!(sealed.len(), 2 * DOC_SMALLEST);
        assert_eq!(open_doc(&doc, &id, &sealed).unwrap(), vec![1; DOC_SMALLEST]);
        assert!(open_doc(&doc, &new_id().unwrap(), &sealed).is_none());
        assert!(seal_doc(&doc, &id, &vec![0; DOC_LARGEST]).is_none());
    }

    #[test]
    fn reseal_keeps_ids_and_revisions_and_refuses_what_does_not_open() {
        let (key, next) = (seal::random_key().unwrap(), seal::random_key().unwrap());
        let id = new_id().unwrap();
        let listed = vec![entry(
            &id,
            3,
            9,
            seal_item(&key, &id, 3, 9, b"item").unwrap(),
        )];
        let resealed = resealed(&listed, &key, &next, 4).unwrap();
        assert_eq!(
            (resealed[0].id.as_str(), resealed[0].revision),
            (id.as_str(), 9)
        );
        let moved = entry(&id, 4, 9, resealed[0].sealed.clone());
        assert_eq!(open_item(&next, &moved).unwrap(), b"item");
        assert!(open_item(&key, &moved).is_none());
        let forged = vec![entry(&id, 3, 9, seal_item(&next, &id, 3, 9, b"x").unwrap())];
        assert!(super::resealed(&forged, &key, &next, 4).is_err());
    }

    #[test]
    fn ids_are_random_hex() {
        let (one, two) = (new_id().unwrap(), new_id().unwrap());
        assert!(valid_id(&one) && valid_id(&two) && one != two);
        assert!(!valid_id("../keys") && !valid_id(&one.to_uppercase()));
    }
}
