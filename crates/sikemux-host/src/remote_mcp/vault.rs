use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock, Weak};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_plugin_api::vault::{Book, Kept, SignIn};
use sikemux_process::sync::{Locked, Shared};

use super::{oauth, read_state, write_state, PersistedState, StoredServer, CONFIG_FILE};

/// Serializes `remote_mcp.json` disk updates across [`super::RemoteMcpManager`] and Vault sync.
pub(crate) static CONFIG_IO_LOCK: Mutex<()> = Mutex::new(());

static LIVE_STATES: Mutex<Vec<(PathBuf, Weak<RwLock<PersistedState>>)>> = Mutex::new(Vec::new());

pub(crate) fn register_state(config_file: &Path, state: Weak<RwLock<PersistedState>>) {
    let mut live = LIVE_STATES.locked();
    live.retain(|(_, weak)| weak.strong_count() > 0);
    live.push((config_file.to_path_buf(), state));
}

pub(crate) fn notify_reloaded(config_file: &Path) {
    let fresh = read_state(config_file);
    let mut live = LIVE_STATES.locked();
    live.retain(|(path, weak)| {
        let Some(state) = weak.upgrade() else {
            return false;
        };
        if path == config_file {
            *state.write_locked() = fresh.clone();
        }
        true
    });
}

fn read_server_secrets_raw(server_id: &str) -> Result<Vec<Kept>, String> {
    let service = oauth::keychain_service();
    let mut kept = Vec::new();
    for account in [
        oauth::keychain_account(server_id),
        oauth::byo_secret_account(server_id),
    ] {
        if let Some(secret) = sikemux_keychain::read(service, &account)
            .map_err(|error| format!("Keychain read failed for {account}: {error}"))?
            .filter(|value| !value.trim().is_empty())
        {
            kept.push(Kept {
                service: service.to_owned(),
                account,
                secret,
            });
        }
    }
    Ok(kept)
}

fn write_server_secrets_raw(server_id: &str, secrets: &[Kept]) -> Result<(), String> {
    let expected_service = oauth::keychain_service();
    let token_account = oauth::keychain_account(server_id);
    let byo_account = oauth::byo_secret_account(server_id);
    let mut has_token = false;
    let mut has_byo = false;

    for kept in secrets {
        if kept.service != expected_service {
            return Err(format!(
                "refusing Remote MCP secret for unexpected Keychain service `{}`",
                kept.service
            ));
        }
        if kept.account == token_account {
            has_token = true;
        } else if kept.account == byo_account {
            has_byo = true;
        } else {
            return Err(format!(
                "refusing Remote MCP secret for unexpected Keychain account `{}`",
                kept.account
            ));
        }
        sikemux_keychain::write(&kept.service, &kept.account, &kept.secret)
            .map_err(|error| format!("Keychain write failed for {}: {error}", kept.account))?;
    }

    if !has_token {
        let _ = sikemux_keychain::delete(expected_service, &token_account);
    }
    if !has_byo {
        let _ = sikemux_keychain::delete(expected_service, &byo_account);
    }
    Ok(())
}

fn delete_server_secrets_raw(server_id: &str) -> Result<(), String> {
    let service = oauth::keychain_service();
    for account in [
        oauth::keychain_account(server_id),
        oauth::byo_secret_account(server_id),
    ] {
        sikemux_keychain::delete(service, &account)
            .map_err(|error| format!("Keychain delete failed for {account}: {error}"))?;
    }
    Ok(())
}

/// Account Vault book (ADR 0016) for Remote MCP connectors.
///
/// Strictly syncs personal `SpaceScope::Home` connectors and excludes all `SpaceScope::Org`
/// connectors so organization credentials never leak into a personal Account Vault.
pub struct RemoteMcpVaultBook;

pub static VAULT_BOOK: RemoteMcpVaultBook = RemoteMcpVaultBook;

impl Book for RemoteMcpVaultBook {
    fn sign_ins(&self, data_dir: &Path) -> Result<Vec<SignIn>, String> {
        let config_file = data_dir.join(CONFIG_FILE);
        let state = read_state(&config_file);
        let mut out = Vec::new();

        for server in state.servers.values() {
            if !server.space_scope.is_home() {
                continue;
            }
            let secrets = read_server_secrets_raw(&server.id)?;
            if !server.connected && secrets.is_empty() {
                continue;
            }
            if secrets.is_empty() {
                continue;
            }
            let mut record = server.clone();
            record.last_error = None;
            let records = serde_json::to_value(&record)
                .map_err(|error| format!("failed to encode Remote MCP record: {error}"))?;
            out.push(SignIn {
                identity: server.id.clone(),
                label: server.name.clone(),
                secrets,
                records,
            });
        }
        Ok(out)
    }

    fn take_in(&self, data_dir: &Path, sign_in: &SignIn) -> Result<(), String> {
        let mut incoming: StoredServer = serde_json::from_value(sign_in.records.clone())
            .map_err(|error| format!("invalid Remote MCP vault record: {error}"))?;
        if incoming.id.is_empty() {
            incoming.id = sign_in.identity.clone();
        }
        if incoming.id != sign_in.identity {
            return Err(format!(
                "Remote MCP vault record id `{}` does not match identity `{}`",
                incoming.id, sign_in.identity
            ));
        }
        if !incoming.space_scope.is_home() {
            return Err(
                "personal Account Vault cannot carry organization-scoped Remote MCP entries".into(),
            );
        }

        let config_file = data_dir.join(CONFIG_FILE);
        {
            let _io = CONFIG_IO_LOCK.locked();
            let mut state = read_state(&config_file);
            if let Some(existing) = state.servers.get(&incoming.id) {
                if !existing.space_scope.is_home() {
                    return Err(format!(
                        "refusing to overwrite organization-scoped connector `{}` from personal Account Vault",
                        incoming.id
                    ));
                }
            }
            write_server_secrets_raw(&incoming.id, &sign_in.secrets)?;
            incoming.last_error = None;
            state.servers.insert(incoming.id.clone(), incoming);
            write_state(&config_file, &state)?;
        }
        notify_reloaded(&config_file);
        Ok(())
    }

    fn let_go(&self, data_dir: &Path, identity: &str) -> Result<(), String> {
        let config_file = data_dir.join(CONFIG_FILE);
        {
            let _io = CONFIG_IO_LOCK.locked();
            let mut state = read_state(&config_file);
            if let Some(existing) = state.servers.get(identity) {
                if !existing.space_scope.is_home() {
                    return Ok(());
                }
            }
            delete_server_secrets_raw(identity)?;
            state.servers.remove(identity);
            write_state(&config_file, &state)?;
        }
        notify_reloaded(&config_file);
        Ok(())
    }
}

/// Org Vault payload (ADR 0026) for an organization-scoped Remote MCP connector.
///
/// Carried under the organization's vault key and never mixed into the personal Account Vault.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgVaultCredential {
    pub id: String,
    pub org_id: String,
    pub label: String,
    pub server: Value,
    pub secrets: Vec<Kept>,
}

/// Exports every Remote MCP connector belonging to `org_id` for Org Vault sealing.
pub fn export_org_credentials(
    data_dir: &Path,
    org_id: &str,
) -> Result<Vec<OrgVaultCredential>, String> {
    let org_id = org_id.trim();
    if org_id.is_empty() {
        return Err("org_id cannot be empty".into());
    }
    let config_file = data_dir.join(CONFIG_FILE);
    let state = read_state(&config_file);
    let mut out = Vec::new();

    for server in state.servers.values() {
        if !server.space_scope.matches_org(org_id) {
            continue;
        }
        let secrets = read_server_secrets_raw(&server.id)?;
        if !server.connected && secrets.is_empty() {
            continue;
        }
        let mut record = server.clone();
        record.last_error = None;
        let encoded = serde_json::to_value(&record)
            .map_err(|error| format!("failed to encode org Remote MCP record: {error}"))?;
        out.push(OrgVaultCredential {
            id: server.id.clone(),
            org_id: org_id.to_owned(),
            label: server.name.clone(),
            server: encoded,
            secrets,
        });
    }
    Ok(out)
}

/// Hydrates a single organization-scoped Remote MCP connector from Org Vault into local Keychain
/// and `remote_mcp.json`, without touching personal Account Vault state.
pub fn apply_org_credential(
    data_dir: &Path,
    org_id: &str,
    credential: &OrgVaultCredential,
) -> Result<(), String> {
    let org_id = org_id.trim();
    if org_id.is_empty() {
        return Err("org_id cannot be empty".into());
    }
    if credential.org_id != org_id {
        return Err(format!(
            "Org Vault credential org `{}` does not match target org `{org_id}`",
            credential.org_id
        ));
    }
    let mut incoming: StoredServer = serde_json::from_value(credential.server.clone())
        .map_err(|error| format!("invalid Org Vault Remote MCP record: {error}"))?;
    if incoming.id.is_empty() {
        incoming.id = credential.id.clone();
    }
    if incoming.id != credential.id {
        return Err(format!(
            "Org Vault credential id `{}` does not match record id `{}`",
            credential.id, incoming.id
        ));
    }
    if !incoming.space_scope.matches_org(org_id) {
        return Err(format!(
            "Org Vault record `{}` is not scoped to org `{org_id}`",
            incoming.id
        ));
    }

    let config_file = data_dir.join(CONFIG_FILE);
    {
        let _io = CONFIG_IO_LOCK.locked();
        let mut state = read_state(&config_file);
        if let Some(existing) = state.servers.get(&incoming.id) {
            if !existing.space_scope.matches_org(org_id) {
                return Err(format!(
                    "refusing to overwrite connector `{}` owned by a different space scope",
                    incoming.id
                ));
            }
        }
        write_server_secrets_raw(&incoming.id, &credential.secrets)?;
        incoming.last_error = None;
        state.servers.insert(incoming.id.clone(), incoming);
        write_state(&config_file, &state)?;
    }
    notify_reloaded(&config_file);
    Ok(())
}

/// Revokes a single organization-scoped Remote MCP connector from local Keychain and state.
pub fn revoke_org_credential(
    data_dir: &Path,
    org_id: &str,
    server_id: &str,
) -> Result<bool, String> {
    let org_id = org_id.trim();
    if org_id.is_empty() {
        return Err("org_id cannot be empty".into());
    }
    let config_file = data_dir.join(CONFIG_FILE);
    let removed = {
        let _io = CONFIG_IO_LOCK.locked();
        let mut state = read_state(&config_file);
        let Some(existing) = state.servers.get(server_id) else {
            return Ok(false);
        };
        if !existing.space_scope.matches_org(org_id) {
            return Err(format!(
                "refusing to revoke connector `{server_id}` owned by a different space scope"
            ));
        }
        delete_server_secrets_raw(server_id)?;
        state.servers.remove(server_id);
        write_state(&config_file, &state)?;
        true
    };
    if removed {
        notify_reloaded(&config_file);
    }
    Ok(removed)
}
