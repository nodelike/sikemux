//! Host-local Cloud State key persistence in macOS Keychain / Linux guarded store / Windows sealed
//! store via `sikemux_keychain`.
//!
//! Strictly disjoint from `sikemux-vault-*` services: Cloud State never reads, writes, or exports
//! `VaultKey` or any vault secret.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sikemux_crypto::keybag::AccountRootKey;
use sikemux_crypto::pq::PqKeyPair;
use sikemux_crypto::KEY_LEN;
use sikemux_process::sync::Locked;

use super::super::{CoreError, CoreResult};

pub const ARK_SERVICE: &str = if cfg!(debug_assertions) {
    "sikemux-cloud-state-ark-dev"
} else {
    "sikemux-cloud-state-ark"
};

pub const DEVICE_PQ_SERVICE: &str = if cfg!(debug_assertions) {
    "sikemux-cloud-state-pq-dev"
} else {
    "sikemux-cloud-state-pq"
};

const STATE_FILE: &str = "cloud-state.json";

/// Secret storage abstraction backed by `sikemux_keychain` in production and an isolated
/// in-memory store in tests.
pub trait SecretStore: Send + Sync {
    fn read(&self, service: &str, account: &str) -> CoreResult<Option<String>>;
    fn write(&self, service: &str, account: &str, secret: &str) -> CoreResult<()>;
    fn delete(&self, service: &str, account: &str) -> CoreResult<()>;
}

/// Production secret store backed by macOS Keychain / Linux guarded store / Windows sealed store.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemKeychainStore;

impl SecretStore for SystemKeychainStore {
    fn read(&self, service: &str, account: &str) -> CoreResult<Option<String>> {
        assert_not_vault_service(service)?;
        sikemux_keychain::read(service, account).map_err(|error| CoreError::from(error.to_string()))
    }

    fn write(&self, service: &str, account: &str, secret: &str) -> CoreResult<()> {
        assert_not_vault_service(service)?;
        sikemux_keychain::write(service, account, secret)
            .map_err(|error| CoreError::from(error.to_string()))
    }

    fn delete(&self, service: &str, account: &str) -> CoreResult<()> {
        assert_not_vault_service(service)?;
        sikemux_keychain::delete(service, account)
            .map_err(|error| CoreError::from(error.to_string()))
    }
}

fn assert_not_vault_service(service: &str) -> CoreResult<()> {
    if service.starts_with("sikemux-vault") {
        return Err(CoreError::from(
            "cloud state refused to touch host-only vault keychain service",
        ));
    }
    Ok(())
}

/// Isolated in-memory secret store for tests and headless verification.
#[derive(Clone, Debug, Default)]
pub struct MemorySecretStore {
    entries: Arc<Mutex<BTreeMap<(String, String), String>>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> BTreeMap<(String, String), String> {
        self.entries.locked().clone()
    }
}

impl SecretStore for MemorySecretStore {
    fn read(&self, service: &str, account: &str) -> CoreResult<Option<String>> {
        assert_not_vault_service(service)?;
        Ok(self
            .entries
            .locked()
            .get(&(service.to_owned(), account.to_owned()))
            .cloned())
    }

    fn write(&self, service: &str, account: &str, secret: &str) -> CoreResult<()> {
        assert_not_vault_service(service)?;
        self.entries
            .locked()
            .insert((service.to_owned(), account.to_owned()), secret.to_owned());
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> CoreResult<()> {
        assert_not_vault_service(service)?;
        self.entries
            .locked()
            .remove(&(service.to_owned(), account.to_owned()));
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredArkRecord {
    generation: u32,
    ark_b64: String,
    ark_fingerprint: String,
}

fn keychain_account(server_id: &str, user_id: &str) -> String {
    format!("{server_id}:{user_id}")
}

pub fn save_local_ark(
    store: &dyn SecretStore,
    server_id: &str,
    user_id: &str,
    generation: u32,
    ark: &AccountRootKey,
    ark_fingerprint: &str,
) -> CoreResult<()> {
    let record = StoredArkRecord {
        generation,
        ark_b64: URL_SAFE_NO_PAD.encode(ark.as_bytes()),
        ark_fingerprint: ark_fingerprint.to_owned(),
    };
    let encoded = serde_json::to_string(&record)?;
    store.write(ARK_SERVICE, &keychain_account(server_id, user_id), &encoded)
}

pub fn load_local_ark(
    store: &dyn SecretStore,
    server_id: &str,
    user_id: &str,
) -> CoreResult<Option<(u32, AccountRootKey, String)>> {
    let Some(raw) = store.read(ARK_SERVICE, &keychain_account(server_id, user_id))? else {
        return Ok(None);
    };
    let record: StoredArkRecord = sikemux_base::json::from_str(&raw)?;
    let bytes = URL_SAFE_NO_PAD
        .decode(&record.ark_b64)
        .map_err(|_| CoreError::from("stored cloud state ARK is corrupt"))?;
    let key: [u8; KEY_LEN] = bytes
        .try_into()
        .map_err(|_| CoreError::from("stored cloud state ARK has wrong length"))?;
    Ok(Some((
        record.generation,
        AccountRootKey::from_bytes(key),
        record.ark_fingerprint,
    )))
}

pub fn clear_local_ark(store: &dyn SecretStore, server_id: &str, user_id: &str) -> CoreResult<()> {
    store.delete(ARK_SERVICE, &keychain_account(server_id, user_id))
}

/// Loads or generates this host's ML-KEM-768 device keypair for Cloud State device slots
/// (stored separately from Vault's PQ keypair).
pub fn load_or_create_device_pq(
    store: &dyn SecretStore,
    server_id: &str,
    device_key_hex: &str,
) -> CoreResult<PqKeyPair> {
    let account = format!("{server_id}:{device_key_hex}");
    if let Some(encoded) = store.read(DEVICE_PQ_SERVICE, &account)? {
        if let Some(pair) = PqKeyPair::decode(&encoded) {
            return Ok(pair);
        }
    }
    let pair = PqKeyPair::generate()
        .ok_or_else(|| CoreError::from("could not generate device ML-KEM-768 keypair"))?;
    store.write(DEVICE_PQ_SERVICE, &account, &pair.encode())?;
    Ok(pair)
}

/// Pinned tail of a scope's append-only Key Transparency log (stored locally to detect equivocation).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinnedKtTail {
    pub last_id: i64,
    pub last_entry_hash: String,
}

/// Non-secret sync metadata persisted under `<data_dir>/cloud-state.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalCloudStateMeta {
    #[serde(default)]
    pub kt_tails: BTreeMap<String, PinnedKtTail>,
    #[serde(default)]
    pub brain_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub last_pulled_brain_hmac: BTreeMap<String, String>,
    #[serde(default)]
    pub object_versions: BTreeMap<String, u32>,
    #[serde(default)]
    pub uploaded_source_blobs: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub chat_compacted_seq: BTreeMap<String, u64>,
    #[serde(default)]
    pub chat_last_digest: BTreeMap<String, String>,
    #[serde(default)]
    pub local_only_transcripts: bool,
}

impl LocalCloudStateMeta {
    pub fn scoped_key(server_id: &str, key: &str) -> String {
        format!("{server_id}|{key}")
    }

    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(STATE_FILE)
    }

    pub fn load(data_dir: &Path) -> Self {
        let path = Self::path(data_dir);
        std::fs::read(&path)
            .ok()
            .and_then(|bytes| sikemux_base::json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> CoreResult<()> {
        std::fs::create_dir_all(data_dir)?;
        let path = Self::path(data_dir);
        let tmp = data_dir.join(format!("{STATE_FILE}.tmp.{}", std::process::id()));
        let bytes = sikemux_base::json::to_vec_pretty(self)?;
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}
