//! Lossless migration from legacy single-server storage (`<data_dir>/account/` and
//! `<socket>.remote.json`) into `<data_dir>/servers/registry.json` and per-server folders.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sikemux_accounts::ServerId;

use super::context::ServerEntry;
use crate::server::account::server_config;
use crate::server::{CoreError, CoreResult};

pub const REGISTRY_FILE: &str = "registry.json";
const REGISTRY_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedRegistry {
    pub version: u32,
    pub primary_server_id: String,
    pub servers: Vec<ServerEntry>,
}

pub fn servers_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("servers")
}

pub fn registry_path(data_dir: &Path) -> PathBuf {
    servers_dir(data_dir).join(REGISTRY_FILE)
}

pub fn write_registry(data_dir: &Path, registry: &PersistedRegistry) -> CoreResult<()> {
    let path = registry_path(data_dir);
    let bytes = sikemux_base::json::to_vec_pretty(registry)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    sikemux_process::files::write_atomic(&path, &bytes, true).map_err(CoreError::from)
}

/// Reads `<data_dir>/servers/registry.json`, or seamlessly migrates a legacy single-server
/// `<data_dir>/account/` directory into `<data_dir>/servers/<server_id>/account/` without
/// deleting the legacy files.
pub fn load_or_migrate(
    data_dir: Option<&Path>,
    default_api_override: Option<&str>,
) -> PersistedRegistry {
    if let Some(dir) = data_dir {
        let reg_path = registry_path(dir);
        if let Ok(bytes) = std::fs::read(&reg_path) {
            if let Ok(mut parsed) = sikemux_base::json::from_slice::<PersistedRegistry>(&bytes) {
                if !parsed.servers.is_empty() {
                    if let Some(override_api) = default_api_override
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        apply_api_override(&mut parsed, override_api);
                    }
                    return parsed;
                }
            }
        }
        return migrate_legacy_account(dir, default_api_override);
    }

    // In-memory / no data_dir (unit tests).
    let entry = default_api_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|api| ServerEntry::from_origin(api, None, None, true).ok())
        .unwrap_or_else(|| {
            ServerEntry::cloud_default(
                crate::accounts::default_api_base().to_owned(),
                crate::accounts::default_app_base().to_owned(),
            )
        });
    PersistedRegistry {
        version: REGISTRY_VERSION,
        primary_server_id: entry.server_id.clone(),
        servers: vec![entry],
    }
}

fn apply_api_override(registry: &mut PersistedRegistry, override_api: &str) {
    let Ok(override_id) = ServerId::from_origin(override_api) else {
        return;
    };
    if let Some(existing) = registry
        .servers
        .iter_mut()
        .find(|s| s.server_id == override_id.as_str())
    {
        if let Ok(canonical) = sikemux_accounts::canonical_origin(override_api) {
            existing.api_origin = canonical;
        }
        for s in &mut registry.servers {
            s.primary = s.server_id == override_id.as_str();
        }
        registry.primary_server_id = override_id.as_str().to_owned();
        return;
    }
    if let Ok(entry) = ServerEntry::from_origin(override_api, None, None, true) {
        for s in &mut registry.servers {
            s.primary = false;
        }
        registry.primary_server_id = entry.server_id.clone();
        registry.servers.push(entry);
    }
}

fn migrate_legacy_account(
    data_dir: &Path,
    default_api_override: Option<&str>,
) -> PersistedRegistry {
    let legacy_account_dir = data_dir.join("account");
    let stored = server_config::read_sync(&legacy_account_dir);

    let env_api = crate::accounts::env_api_base();
    let explicit_api = default_api_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(env_api)
        .or_else(|| stored.api_url.clone());

    let env_ca = crate::accounts::env_extra_ca_certs().map(|p| p.to_string_lossy().into_owned());
    let extra_ca_certs = env_ca.or_else(|| stored.extra_ca_certs.clone());

    let mut entry = explicit_api
        .as_deref()
        .and_then(|api| ServerEntry::from_origin(api, extra_ca_certs.clone(), None, true).ok())
        .unwrap_or_else(|| {
            let mut cloud = ServerEntry::cloud_default(
                crate::accounts::default_api_base().to_owned(),
                crate::accounts::default_app_base().to_owned(),
            );
            cloud.extra_ca_certs = extra_ca_certs;
            cloud
        });
    if let Some(app_origin) = stored.app_origin {
        entry.app_origin = app_origin;
    }
    if let Some(provider) = stored.provider {
        entry.auth_mode = provider;
    }
    entry.provider_kind = stored.provider_kind;
    entry.provider_label = stored.provider_label;
    entry.policy_public_key = stored.policy_public_key;
    entry.policy_key_id = stored.policy_key_id;
    if !entry.is_cloud() {
        entry.join_public_key = stored.join_public_key;
        entry.join_key_id = stored.join_key_id;
    }

    // Non-destructively copy legacy `<data_dir>/account/*` into `<data_dir>/servers/<id>/account/`
    // so the new per-server layout starts with zero data loss and older binaries remain unaffected.
    let target_account_dir = servers_dir(data_dir).join(&entry.server_id).join("account");
    if legacy_account_dir.is_dir() {
        if let Err(error) = copy_dir_missing(&legacy_account_dir, &target_account_dir) {
            eprintln!(
                "sikemux core: could not migrate legacy account files from {} to {}: {error}",
                legacy_account_dir.display(),
                target_account_dir.display()
            );
        }
    }

    let persisted = PersistedRegistry {
        version: REGISTRY_VERSION,
        primary_server_id: entry.server_id.clone(),
        servers: vec![entry],
    };
    if let Err(error) = write_registry(data_dir, &persisted) {
        eprintln!("sikemux core: could not persist migrated server registry: {error}");
    }
    persisted
}

/// Non-destructively copies `<socket>.remote.json` (and `.held.json` if present) into
/// `<data_dir>/servers/<server_id>/remote.json` when the per-server file does not exist yet.
/// `remote::load()` verifies `HostKey.trusted` against the canonical JSON digest, not the path,
/// so the migrated copy preserves full pairing & trust state with zero loss.
pub fn migrate_legacy_remote_file(socket: &Path, target_remote_path: &Path) {
    if target_remote_path.exists() {
        return;
    }
    let legacy = crate::server::remote::file_path(socket);
    if !legacy.is_file() {
        return;
    }
    if let Some(parent) = target_remote_path.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            eprintln!(
                "sikemux core: could not create server dir {}: {error}",
                parent.display()
            );
            return;
        }
    }
    if let Err(error) = std::fs::copy(&legacy, target_remote_path) {
        eprintln!(
            "sikemux core: could not migrate legacy remote file {} -> {}: {error}",
            legacy.display(),
            target_remote_path.display()
        );
    }
}

fn copy_dir_missing(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() {
            continue;
        }
        let dest = to.join(entry.file_name());
        if !dest.exists() {
            std::fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}
