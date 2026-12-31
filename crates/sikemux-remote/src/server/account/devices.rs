//! The person's devices and hosts on the account, as this host sees and changes them.

use crate::server::changed::ChangedCore;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::account::DeviceParams;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::accounts::host::ApprovedHost;
use crate::accounts::protocol::{
    Challenge, Device, DeviceList, DeviceRegistration, DeviceRole, Platform,
};
use crate::server::changed::What;
use sikemux_wire::accounts::protocol::{DeviceKey, JoinTicket};
use sikemux_wire::protocol::{DeviceInfo, Event};

use super::super::join::NAME_LIMIT;
use super::super::registry::ServerContext;
use super::super::{Core, CoreError, CoreResult};
use super::api::{as_host_on, host_request_on};

/// What the account asks one of the person's devices to sign before this host adds it:
/// the account's nonce, who owns the account, and what the account calls this host.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceChallenge {
    nonce: String,
    user_id: String,
    pub host_name: String,
}

/// Starts adding one of the person's own devices, such as an app, to the account as this host.
pub async fn device_challenge(core: &Core) -> CoreResult<DeviceChallenge> {
    let server = core.servers().personal_default();
    let status = server.remote.status();
    let user_id = status
        .owner
        .filter(|_| !status.core_id.is_empty())
        .ok_or_else(|| CoreError::from("sign in to reach your other hosts"))?;
    let hosts: DeviceList =
        as_host_on(core, &server, Method::GET, "/v1/devices?role=host", None).await?;
    let host_name = hosts
        .devices
        .iter()
        .find(|known| known.key == status.core_id)
        .map_or_else(|| "this host".to_owned(), |known| known.name.clone());
    let challenge: Challenge =
        as_host_on(core, &server, Method::POST, "/v1/devices/challenge", None).await?;
    Ok(DeviceChallenge {
        nonce: challenge.nonce,
        user_id,
        host_name,
    })
}

/// A device of the person's, signed over a challenge from [`device_challenge`], and the
/// host it is to join.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinTicketParams {
    key: DeviceKey,
    name: String,
    platform: Platform,
    nonce: String,
    signature: String,
    host: DeviceKey,
}

/// Adds the device to the account as one this host added, and asks the account for the
/// ticket that lets it join `host`. Where the person answers in this core's own window, the app
/// asking is only hands there, so it never signs for them on the host it joins either.
pub async fn device_join_ticket(core: &Core, params: JoinTicketParams) -> CoreResult<JoinTicket> {
    let registration = DeviceRegistration {
        key: params.key.clone(),
        role: DeviceRole::Client,
        name: params.name.chars().take(NAME_LIMIT).collect(),
        platform: params.platform,
        channel: None,
        hands_only: crate::server::remote::asks_in_window().then_some(true),
        replaces: None,
        installation_id: None,
        nonce: params.nonce,
        signature: params.signature,
    };
    let server = core.servers().personal_default();
    let _: Device = as_host_on(
        core,
        &server,
        Method::POST,
        "/v1/devices",
        Some(serde_json::to_value(&registration)?),
    )
    .await?;
    as_host_on(
        core,
        &server,
        Method::POST,
        &format!("/v1/devices/{}/join", params.key),
        Some(json!({ "host": params.host })),
    )
    .await
}

/// The code another host showed while signing in, as `ABCD-EFGH`.
#[derive(Deserialize)]
pub struct SignInCodeParams {
    code: String,
}

impl SignInCodeParams {
    pub fn new(code: String) -> Self {
        Self { code }
    }
}

/// Approves the sign-in code another host showed, as this host, for the person installing
/// Sikemux there, and answers with that host.
pub async fn approve_host_sign_in(
    core: &Core,
    params: SignInCodeParams,
) -> CoreResult<ApprovedHost> {
    let code = params.code.trim();
    if code.is_empty()
        || code.len() > 64
        || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err("that is not a sign-in code".into());
    }
    let server = core.servers().personal_default();
    as_host_on(
        core,
        &server,
        Method::POST,
        &format!("/v1/host-sign-ins/{code}/approve-from-host"),
        None,
    )
    .await
}

fn device_path(key: &str) -> CoreResult<String> {
    let usable = !key.is_empty()
        && key.len() <= 128
        && key
            .chars()
            .all(|char| char.is_ascii_alphanumeric() || matches!(char, '-' | '_'));
    if !usable {
        return Err(CoreError::from("that is not a device on the account"));
    }
    Ok(format!("/v1/devices/{key}"))
}

/// The key this host's app goes on the network with, offered by the app the first time.
#[derive(Deserialize)]
pub struct AppKeyParams {
    offered: String,
}

/// Keeps the app's network key for an app that may keep no secrets of its own, as on Linux,
/// where only the core reaches the guarded store. Answers with the key kept before, if any.
pub async fn app_device_key(params: AppKeyParams) -> CoreResult<String> {
    const SERVICE: &str = "sikemux-device";
    const ACCOUNT: &str = "app";
    let failed = |error: sikemux_keychain::KeychainError| CoreError::from(error.to_string());
    super::super::connection::blocking(move || {
        if let Some(kept) = sikemux_keychain::read(SERVICE, ACCOUNT).map_err(failed)? {
            return Ok(kept);
        }
        sikemux_keychain::write(SERVICE, ACCOUNT, &params.offered).map_err(failed)?;
        Ok(params.offered)
    })
    .await
}

fn name_sent_path_on(core: &Core, server: &ServerContext) -> Option<std::path::PathBuf> {
    Some(server.name_sent_path(core.data_dir().as_ref()?))
}

pub async fn remember_name_sent(core: &Core, name: &str) {
    remember_name_sent_on(core, &core.servers().primary(), name).await;
}

pub async fn remember_name_sent_on(core: &Core, server: &ServerContext, name: &str) {
    let Some(path) = name_sent_path_on(core, server) else {
        return;
    };
    let bytes = name.as_bytes().to_vec();
    let _ = sikemux_base::runtime::spawn_blocking_detached(move || {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = sikemux_process::files::write_atomic(&path, &bytes, true);
    })
    .await;
}

/// Gives the account this computer's new name after the person renames it, unless the
/// account's name for this host is no longer the one it last sent, since then someone
/// chose that name and it stays. Signing in again keeps the account's old name, so with no
/// name noted as sent, the account's is taken as this host's own.
pub async fn keep_name_current(core: &Core) {
    keep_name_current_on(core, &core.servers().primary()).await;
}

pub async fn keep_name_current_on(core: &Core, server: &ServerContext) {
    let (Some(path), Some(_)) = (name_sent_path_on(core, server), server.remote.owner()) else {
        return;
    };
    let Ok(current) = sikemux_base::runtime::spawn_blocking(super::super::host::name).await else {
        return;
    };
    let current: String = current.chars().take(NAME_LIMIT).collect();
    let sent = tokio::fs::read_to_string(&path).await.ok();
    if sent.as_deref() == Some(current.as_str()) {
        return;
    }
    let key = server.remote.status().core_id;
    let Ok(hosts) =
        as_host_on::<DeviceList>(core, server, Method::GET, "/v1/devices?role=host", None).await
    else {
        return;
    };
    let Some(on_account) = hosts.devices.into_iter().find(|known| known.key == key) else {
        return;
    };
    let sent_last = sent.as_deref().unwrap_or(&on_account.name);
    if on_account.name != current && sent_last == on_account.name {
        let renamed = rename_device_on(
            core,
            server,
            DeviceParams {
                key: key.to_string(),
                name: Some(current.clone()),
            },
        )
        .await;
        if renamed.is_err() {
            return;
        }
    }
    remember_name_sent_on(core, server, &current).await;
}

/// Renames a device or host on the account, which every device and host
/// shows from then on.
pub async fn rename_device(core: &Core, params: DeviceParams) -> CoreResult<()> {
    let server = core
        .servers()
        .for_device(&params.key)
        .or_else(|| core.servers().for_link(&params.key))
        .unwrap_or_else(|| core.servers().personal_default());
    rename_device_on(core, &server, params).await
}

pub async fn rename_device_on(
    core: &Core,
    server: &ServerContext,
    params: DeviceParams,
) -> CoreResult<()> {
    let name = params
        .name
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| CoreError::from("a device needs a name"))?;
    let path = format!("{}/name", device_path(&params.key)?);
    host_request_on(
        core,
        server,
        Method::POST,
        &path,
        Some(json!({ "name": name })),
    )
    .await?;
    if server.is_primary() && server.remote.core_id().as_deref() == Some(params.key.as_str()) {
        crate::server::host::note_account_name(Some(name.clone()));
    }
    crate::server::remote::rename_paired_on(core, server, &params.key, &name)?;
    Ok(())
}

/// Takes a device or host off the account, which revokes it on every host at once.
/// A host the account already lost is only forgotten here, and a device it never listed is
/// taken off this host and the hosts linked with it.
pub async fn remove_device(core: &Core, params: DeviceParams) -> CoreResult<()> {
    let server = core
        .servers()
        .for_device(&params.key)
        .or_else(|| core.servers().for_link(&params.key))
        .unwrap_or_else(|| core.servers().personal_default());
    let Err(error) = host_request_on(
        core,
        &server,
        Method::DELETE,
        &device_path(&params.key)?,
        None,
    )
    .await
    else {
        return Ok(());
    };
    let mut hosts: DeviceList =
        as_host_on(core, &server, Method::GET, "/v1/devices?role=host", None).await?;
    (core.remote_above().forget_hosts_off_account)(core, &server, &hosts)?;
    let clients: DeviceList =
        as_host_on(core, &server, Method::GET, "/v1/devices?role=client", None).await?;
    hosts.devices.extend(clients.devices);
    if hosts.devices.iter().any(|listed| listed.key == params.key) {
        return Err(error);
    }
    crate::server::remote::revoke_on(core, &server, &params.key)?;
    (core.remote_above().hosts_remove_device)(core, &params.key);
    Ok(())
}

/// Forgets the phones paired through the account that the account no longer
/// has, which it may have revoked while this host was away and never told it.
pub async fn forget_phones_off_account(core: &Core) -> CoreResult<()> {
    forget_phones_off_account_on(core, &core.servers().primary()).await
}

pub async fn forget_phones_off_account_on(core: &Core, server: &ServerContext) -> CoreResult<()> {
    let Some(owner) = server.remote.owner() else {
        return Ok(());
    };
    let since = sikemux_process::clock::epoch_ms();
    let list: DeviceList =
        as_host_on(core, server, Method::GET, "/v1/devices?role=client", None).await?;
    let keys: Vec<String> = list.devices.into_iter().map(|device| device.key).collect();
    let forgotten = server.remote.forget_phones_off(&owner, since, &keys)?;
    for device in &forgotten {
        core.close_device_clients_on(server.server_id.as_str(), Some(&device.id));
        eprintln!(
            "sikemux core: forgot a device ({}): the account no longer has it",
            device.id.get(..8).unwrap_or(&device.id)
        );
    }
    if !forgotten.is_empty() {
        crate::server::remote::announce_on(core, server);
    }
    Ok(())
}

/// The phones on the account this host has not paired, newest first, so the
/// person can let them in right after signing in.
pub async fn phones(core: &Core) -> CoreResult<Vec<Device>> {
    let server = core.servers().personal_default();
    let status = server.remote.status();
    if status.owner.is_none() || status.core_id.is_empty() {
        return Ok(Vec::new());
    }
    let list: DeviceList =
        as_host_on(core, &server, Method::GET, "/v1/devices?role=client", None).await?;
    Ok(unpaired_phones(list.devices, &status.devices))
}

fn unpaired_phones(devices: Vec<Device>, paired: &[DeviceInfo]) -> Vec<Device> {
    devices
        .into_iter()
        .filter(|device| device.role == DeviceRole::Client)
        .filter(|device| !paired.iter().any(|known| known.id == device.key))
        .collect()
}

/// How long signing in waits to learn who is on the account already.
const LISTED_WAIT: Duration = Duration::from_secs(5);

/// Notes who the account lists as this host signs in, so the person hears of them in one notice.
/// Without the list they hear of each as it comes.
pub async fn note_listed(core: &Core) {
    note_listed_on(core, &core.servers().primary()).await;
}

pub async fn note_listed_on(core: &Core, server: &ServerContext) {
    let listed = as_host_on::<DeviceList>(core, server, Method::GET, "/v1/devices", None);
    let Ok(Ok(list)) = tokio::time::timeout(LISTED_WAIT, listed).await else {
        return;
    };
    let named = (list.devices.into_iter())
        .map(|device| (device.key, device.name))
        .collect();
    if let Err(error) = server.remote.note_listed(named) {
        eprintln!("sikemux core: could not note who is on the account: {error}");
    }
}

/// Tells the app that a device or host joined the account, by the name the
/// account gives it, unless it was told when the device came to a host.
pub fn tell_joined(core: &Arc<Core>, key: String) {
    tell_joined_on(core, core.servers().primary(), key);
}

pub fn tell_joined_on(core: &Arc<Core>, server: Arc<ServerContext>, key: String) {
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let devices: CoreResult<DeviceList> =
            as_host_on(&core, &server, Method::GET, "/v1/devices", None).await;
        let Some(device) = devices
            .ok()
            .and_then(|list| list.devices.into_iter().find(|device| device.key == key))
        else {
            return;
        };
        if !server.remote.first_told(&key) {
            return;
        }
        core.changed(What::Event(&Event::AccountDevice {
            key,
            name: device.name,
            platform: serde_json::to_value(device.platform)
                .ok()
                .and_then(|platform| platform.as_str().map(str::to_owned))
                .unwrap_or_default(),
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::protocol::Platform;

    #[test]
    fn only_phones_this_host_has_not_paired_are_offered() {
        let device = |key: &str, role: DeviceRole| Device {
            key: key.into(),
            role,
            name: key.into(),
            platform: Platform::Ios,
            channel: None,
            created_at: "2026-10-08T00:00:00Z".into(),
            last_seen_at: None,
        };
        let paired = DeviceInfo {
            id: "paired".into(),
            name: "Paired".into(),
            platform: "ios".into(),
            access: sikemux_wire::protocol::DeviceAccess::Full,
            paired_at: 0,
            last_seen: None,
            via: None,
        };
        let offered = unpaired_phones(
            vec![
                device("new", DeviceRole::Client),
                device("paired", DeviceRole::Client),
                device("host", DeviceRole::Host),
            ],
            &[paired],
        );
        let keys: Vec<_> = offered.iter().map(|device| device.key.as_str()).collect();
        assert_eq!(keys, ["new"]);
    }
}
