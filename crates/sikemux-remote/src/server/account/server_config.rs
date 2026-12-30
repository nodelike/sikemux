//! Persisted custom accounts server URL, enterprise CA bundle path, and cached auth discovery
//! metadata (`<data_dir>/account/server.json`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::accounts::auth_config::AuthConfig;
use crate::server::{Core, CoreError, CoreResult};

const FILE: &str = "server.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredServerConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_ca_certs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_key_id: Option<String>,
}

fn path_in(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

pub fn read_sync(dir: &Path) -> StoredServerConfig {
    let Ok(bytes) = std::fs::read(path_in(dir)) else {
        return StoredServerConfig::default();
    };
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value)
        .unwrap_or_default()
}

pub async fn read(dir: &Path) -> StoredServerConfig {
    let Ok(bytes) = tokio::fs::read(path_in(dir)).await else {
        return StoredServerConfig::default();
    };
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value)
        .unwrap_or_default()
}

pub async fn save(dir: &Path, stored: &StoredServerConfig) -> CoreResult<()> {
    let path = path_in(dir);
    let bytes =
        serde_json::to_value(stored).and_then(|value| sikemux_base::json::to_vec_pretty(&value))?;
    sikemux_base::runtime::spawn_blocking(move || {
        std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
        sikemux_process::files::write_atomic(&path, &bytes, true)
    })
    .await
    .map_err(|error| CoreError::from(error.to_string()))?
    .map_err(CoreError::from)
}

/// Loads persisted custom server settings on startup and applies them to `sikemux_accounts`
/// (unless overridden by `SIKEMUX_API_URL` / `SIKEMUX_EXTRA_CA_CERTS`). Returns the resolved
/// accounts API base URL.
pub fn load_and_apply(data_dir: Option<&Path>) -> String {
    if let Some(dir) = data_dir.map(|root| root.join(super::FOLDER)) {
        let stored = read_sync(&dir);
        if let Some(ref ca) = stored.extra_ca_certs {
            if let Err(error) = crate::accounts::set_runtime_extra_ca_certs(Some(PathBuf::from(ca)))
            {
                eprintln!("sikemux core: ignoring persisted extra CA bundle: {error}");
            }
        }
        if let Some(ref url) = stored.api_url {
            if let Err(error) = crate::accounts::set_runtime_api_base(Some(url.clone())) {
                eprintln!("sikemux core: ignoring persisted server URL: {error}");
            }
        }
        if let Some(ref app_origin) = stored.app_origin {
            crate::accounts::set_runtime_app_base(Some(app_origin.clone()));
        }
    }
    crate::accounts::api_base()
}

/// Records discovered auth config metadata (`appOrigin`, `provider`, `providerKind`, `label`).
pub async fn record_discovery(core: &Core, config: &AuthConfig) {
    crate::accounts::set_runtime_app_base(Some(config.app_origin().to_owned()));
    let Some(dir) = super::folder(core) else {
        return;
    };
    let mut stored = read(&dir).await;
    stored.app_origin = Some(config.app_origin().to_owned());
    stored.provider = Some(config.provider_name().to_owned());
    stored.provider_kind = config.oidc_provider_kind().map(str::to_owned);
    stored.provider_label = config.provider_label().map(str::to_owned);
    if let Some(key) = config.policy_public_key() {
        stored.policy_public_key = Some(key.to_owned());
        stored.policy_key_id = config.policy_key_id().map(str::to_owned);
    }
    let is_cloud =
        sikemux_accounts::ServerId::from_origin(config.api_origin()).is_ok_and(|id| id.is_cloud());
    if is_cloud {
        stored.join_public_key = None;
        stored.join_key_id = None;
    } else if config.join_public_key().is_some() || config.join_key_id().is_some() {
        stored.join_public_key = config.join_public_key().map(str::to_owned);
        stored.join_key_id = config.join_key_id().map(str::to_owned);
    }
    if let Err(error) = save(&dir, &stored).await {
        eprintln!("sikemux core: could not save discovered auth config: {error}");
    }
}
