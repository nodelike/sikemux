//! Persisted custom accounts server URL, enterprise CA bundle path, and cached auth discovery
//! metadata (`<data_dir>/account/server.json`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sikemux_calls::account::{AccountServerInfo, AccountServerSetParams};

use crate::accounts::auth_config::{self, AuthConfig};
use crate::server::remote_state::RemoteParts;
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
    let bytes = serde_json::to_value(stored).and_then(|value| serde_json::to_vec_pretty(&value))?;
    tokio::task::spawn_blocking(move || {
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
    if let Err(error) = save(&dir, &stored).await {
        eprintln!("sikemux core: could not save discovered auth config: {error}");
    }
}

/// Returns the active server URL, CA bundle path, discovered provider metadata, and pending
/// approval state for Settings.
pub async fn get(core: &Core) -> AccountServerInfo {
    let stored = match super::folder(core) {
        Some(dir) => read(&dir).await,
        None => StoredServerConfig::default(),
    };
    let env_locked = crate::accounts::env_api_base().is_some();
    let ca_env_locked = crate::accounts::env_extra_ca_certs().is_some();
    AccountServerInfo {
        api_url: crate::accounts::api_base(),
        default_api_url: crate::accounts::default_api_base().to_owned(),
        extra_ca_certs: crate::accounts::extra_ca_certs_path()
            .map(|path| path.to_string_lossy().into_owned()),
        env_locked,
        ca_env_locked,
        provider: stored.provider,
        provider_kind: stored.provider_kind,
        provider_label: stored.provider_label,
        pending_approval_reason: core.account().pending_approval_reason(),
    }
}

/// Updates the custom server URL and/or enterprise CA PEM bundle, probes `/v1/auth/config`,
/// and persists the result.
pub async fn set(core: &Core, params: AccountServerSetParams) -> CoreResult<AccountServerInfo> {
    let env_locked = crate::accounts::env_api_base().is_some();
    let ca_env_locked = crate::accounts::env_extra_ca_certs().is_some();

    let requested_url = params
        .api_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(auth_config::validate_api_url)
        .transpose()
        .map_err(CoreError::from)?;
    let requested_ca = params
        .extra_ca_certs
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    let default_url = crate::accounts::default_api_base();
    let effective_url = requested_url.as_deref().unwrap_or(default_url).to_owned();
    let current_url = crate::accounts::api_base();
    let url_changing = effective_url != current_url;

    if url_changing {
        if env_locked {
            return Err("Server URL is controlled by SIKEMUX_API_URL.".into());
        }
        if core.remote().owner().is_some() {
            return Err("Sign out before changing the server URL.".into());
        }
    }

    if !ca_env_locked {
        crate::accounts::set_runtime_extra_ca_certs(requested_ca.as_deref().map(PathBuf::from))
            .map_err(CoreError::from)?;
    }

    let persisted_url = requested_url.filter(|url| url != default_url);
    if !env_locked {
        crate::accounts::set_runtime_api_base(persisted_url.clone()).map_err(CoreError::from)?;
        core.remote().set_accounts_api(&crate::accounts::api_base());
    }

    let mut stored = match super::folder(core) {
        Some(dir) => read(&dir).await,
        None => StoredServerConfig::default(),
    };
    if !env_locked {
        stored.api_url = persisted_url;
    }
    if !ca_env_locked {
        stored.extra_ca_certs = requested_ca;
    }
    if url_changing {
        stored.app_origin = None;
        stored.provider = None;
        stored.provider_kind = None;
        stored.provider_label = None;
        stored.policy_public_key = None;
        stored.policy_key_id = None;
        crate::accounts::set_runtime_app_base(None);
        core.account().clear_pending_approval();
    }

    let active_api = crate::accounts::api_base();
    let mut discovered_config = None;
    if let Ok(config) = auth_config::fetch_auth_config(&active_api).await {
        crate::accounts::set_runtime_app_base(Some(config.app_origin().to_owned()));
        stored.app_origin = Some(config.app_origin().to_owned());
        stored.provider = Some(config.provider_name().to_owned());
        stored.provider_kind = config.oidc_provider_kind().map(str::to_owned);
        stored.provider_label = config.provider_label().map(str::to_owned);
        if let Some(key) = config.policy_public_key() {
            stored.policy_public_key = Some(key.to_owned());
            stored.policy_key_id = config.policy_key_id().map(str::to_owned);
        }
        discovered_config = Some(config);
    }

    if let Some(dir) = super::folder(core) {
        save(&dir, &stored).await?;
    }

    // Keep the primary ServerContext in ServerRegistry synchronized with legacy single-server settings.
    let primary = core.servers().primary();
    primary.update_entry(|entry| {
        entry.api_origin = active_api.clone();
        if !ca_env_locked {
            entry.extra_ca_certs = stored.extra_ca_certs.clone();
        }
        if let Some(ref config) = discovered_config {
            entry.apply_auth_config(config);
        } else if url_changing {
            entry.app_origin = crate::accounts::app_base();
            entry.provider_kind = None;
            entry.provider_label = None;
            entry.policy_public_key = None;
            entry.policy_key_id = None;
        }
    });
    let _ = core.servers().persist();

    Ok(get(core).await)
}
