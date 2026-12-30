//! Letting devices in: join tickets, the person's answer to each new device, and what each may do.

use super::*;
use crate::server::access;
use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::notify::Signal;
use crate::server::remote_state::RemoteParts;
pub use sikemux_calls::remote::ApprovalSetting;
pub use sikemux_calls::remote::{DeviceChange, PairingAnswer, RemotePairing};

pub fn set_access(core: &Core, id: &str, access: DeviceAccess) -> CoreResult<RemoteStatus> {
    let server = server_holding_device(core, id).unwrap_or_else(|| core.servers().primary());
    set_access_on(core, &server, id, access)
}

pub fn set_access_on(
    core: &Core,
    server: &crate::server::registry::ServerContext,
    id: &str,
    access: DeviceAccess,
) -> CoreResult<RemoteStatus> {
    server.remote.change(|stored| {
        let device = stored
            .devices
            .iter_mut()
            .find(|device| device.id == id)
            .ok_or_else(|| CoreError::from("no paired device has that id"))?;
        device.access = access;
        Ok(())
    })?;
    Ok(announce_on(core, server))
}

fn server_holding_device(
    core: &Core,
    id: &str,
) -> Option<Arc<crate::server::registry::ServerContext>> {
    core.servers()
        .list()
        .into_iter()
        .find(|server| server.remote.is_paired(id))
}

fn server_holding_pending(
    core: &Core,
    id: &str,
) -> Option<Arc<crate::server::registry::ServerContext>> {
    core.servers()
        .list()
        .into_iter()
        .find(|server| server.remote.is_pending(id))
}

/// Gives the device `id` paired here the name the account now has for it.
pub fn rename_paired(core: &Core, id: &str, name: &str) -> CoreResult<()> {
    rename_paired_on(core, &core.servers().primary(), id, name)
}

/// Gives the device `id` paired on `server` the name its account now has for it.
pub fn rename_paired_on(
    core: &Core,
    server: &crate::server::registry::ServerContext,
    id: &str,
    name: &str,
) -> CoreResult<()> {
    let renamed = server.remote.change(|stored| {
        let device = stored.devices.iter_mut().find(|device| device.id == id);
        Ok(device.map(|device| device.name = name.to_owned()).is_some())
    })?;
    if renamed {
        announce(core);
    }
    Ok(())
}

pub fn pairing(core: &Core) -> RemotePairing {
    let mut pending = Vec::new();
    let mut devices = Vec::new();
    let mut pending_links = Vec::new();
    for server in core.servers().list() {
        let status = server.remote.status();
        pending.extend(status.pending);
        devices.extend(status.devices);
        pending_links.extend(server.remote.pending_links());
    }
    RemotePairing {
        pending,
        devices,
        links: (core.remote_above().linked_hosts)(core),
        pending_links,
    }
}

pub fn pairing_on(core: &Core, server: &crate::server::registry::ServerContext) -> RemotePairing {
    let status = server.remote.status();
    let server_links: std::collections::HashSet<String> = server
        .remote
        .links()
        .into_iter()
        .map(|link| link.id)
        .collect();
    let links = (core.remote_above().linked_hosts)(core)
        .into_iter()
        .filter(|link| server_links.contains(&link.id))
        .collect();
    RemotePairing {
        pending: status.pending,
        devices: status.devices,
        links,
        pending_links: server.remote.pending_links(),
    }
}

pub fn pairing_for_peer(core: &Core, peer: &Peer) -> CoreResult<RemotePairing> {
    match peer {
        Peer::Device { server_id, .. } => {
            let server = core
                .servers()
                .get_str(server_id)
                .ok_or_else(|| CoreError::from(access::UNPAIRED))?;
            Ok(pairing_on(core, &server))
        }
        _ => Ok(pairing(core)),
    }
}

pub fn admissions_for_peer(
    core: &Core,
    peer: &Peer,
) -> CoreResult<Vec<sikemux_calls::remote::Admission>> {
    match peer {
        Peer::Device { server_id, .. } => {
            let server = core
                .servers()
                .get_str(server_id)
                .ok_or_else(|| CoreError::from(access::UNPAIRED))?;
            Ok(server.remote.admissions())
        }
        _ => Ok(core
            .servers()
            .list()
            .into_iter()
            .flat_map(|server| server.remote.admissions())
            .collect()),
    }
}

pub fn answer_pairing(core: &Core, answer: PairingAnswer) -> CoreResult<RemotePairing> {
    let server =
        server_holding_pending(core, &answer.id).unwrap_or_else(|| core.servers().primary());
    server
        .remote
        .answer(&answer.id, answer.allow.then_some(answer.access))?;
    announce_on(core, &server);
    Ok(pairing(core))
}

pub fn answer_pairing_for_peer(
    core: &Core,
    peer: &Peer,
    answer: PairingAnswer,
) -> CoreResult<RemotePairing> {
    match peer {
        Peer::Device { server_id, .. } => {
            let server = core
                .servers()
                .get_str(server_id)
                .ok_or_else(|| CoreError::from(access::UNPAIRED))?;
            server
                .remote
                .answer(&answer.id, answer.allow.then_some(answer.access))?;
            announce_on(core, &server);
            Ok(pairing_on(core, &server))
        }
        _ => answer_pairing(core, answer),
    }
}

/// What the person here said to a device or host asking to be let in.
pub enum Answer {
    Allowed(DeviceAccess),
    Denied,
    /// No answer in time, or the account took it off meanwhile.
    None,
    /// The same host asked again, and that request has the person's answer.
    TakenOver,
}

/// Asks the person here to let `device` in, as a card and a notification on every device acting
/// as them.
pub fn ask_person(core: &Core, device: PendingDevice, account: String, asking: Asking) -> Asked {
    ask_person_on(core, &core.servers().primary(), device, account, asking)
}

/// Asks the person here to let `device` in on `server`.
pub fn ask_person_on(
    core: &Core,
    server: &crate::server::registry::ServerContext,
    device: PendingDevice,
    account: String,
    asking: Asking,
) -> Asked {
    let asked = server.remote.ask(device, account, asking);
    if asked.new {
        announce_on(core, server);
        core.notify().send(Signal::Pairing {
            server_id: server.server_id.to_string(),
            device: asked.request.clone(),
        });
    }
    asked
}

/// Waits for what the person says to `asked`.
pub async fn answer_to(core: &Core, asked: Asked) -> Answer {
    answer_to_on(core, &core.servers().primary(), asked).await
}

/// Waits for what the person says to `asked` on `server`.
pub async fn answer_to_on(
    core: &Core,
    server: &crate::server::registry::ServerContext,
    asked: Asked,
) -> Answer {
    let Asked {
        request,
        joining,
        answered,
        ..
    } = asked;
    let left = Duration::from_millis(request.expires_at.saturating_sub(epoch_ms()));
    let answer = match tokio::time::timeout(left, answered).await {
        Ok(Ok(Some(access))) => Answer::Allowed(access),
        Ok(Ok(None)) => Answer::Denied,
        Ok(Err(_)) if server.remote.is_pending(&request.id) => return Answer::TakenOver,
        _ => Answer::None,
    };
    server.remote.forget_pending(&request.id);
    announce_on(core, server);
    core.notify().send(Signal::PairingSettled {
        server_id: server.server_id.to_string(),
        id: request.id,
    });
    if joining == Joining::Host {
        look_again(core);
    }
    answer
}

/// Links with the account's other hosts and seals the vaults' keys for them again, after a
/// change to which of them the person approved.
fn look_again(core: &Core) {
    (core.remote_above().hosts_relink)(core);
    core.vault().wake();
    core.vault().orgs().wake();
}

/// Reads the approval lock for `peer`'s owning server (fail-closed if unknown).
pub fn require_approval_for_peer(core: &Core, peer: &Peer) -> CoreResult<ApprovalSetting> {
    let server = match peer {
        Peer::Device { server_id, .. } => core
            .servers()
            .get_str(server_id)
            .ok_or_else(|| CoreError::from(access::UNPAIRED))?,
        _ => core.servers().primary(),
    };
    Ok(ApprovalSetting {
        require_approval: server.remote.requires_approval(),
    })
}

/// Turns the lock of ADR 0018 on or off on `server`: whether each new device and host
/// waits for the person rather than being let in on its account's word.
pub fn set_require_approval_on(
    core: &Core,
    server: &super::super::registry::ServerContext,
    setting: ApprovalSetting,
) -> CoreResult<RemoteStatus> {
    server.remote.change(|stored| {
        stored.require_approval = setting.require_approval;
        Ok(())
    })?;
    server.remote.inner.locked().asked_about.clear();
    server.remote.settle_listed();
    look_again(core);
    Ok(announce_on(core, server))
}

/// Turns the lock of ADR 0018 on or off on the primary server.
pub fn set_require_approval(core: &Core, setting: ApprovalSetting) -> CoreResult<RemoteStatus> {
    set_require_approval_on(core, &core.servers().primary(), setting)
}

/// Turns the lock of ADR 0018 on or off strictly on `peer`'s owning server (fail-closed if unknown).
pub fn set_require_approval_for_peer(
    core: &Core,
    peer: &Peer,
    setting: ApprovalSetting,
) -> CoreResult<RemoteStatus> {
    let server = match peer {
        Peer::Device { server_id, .. } => core
            .servers()
            .get_str(server_id)
            .ok_or_else(|| CoreError::from(access::UNPAIRED))?,
        _ => core.servers().primary(),
    };
    set_require_approval_on(core, &server, setting)
}

pub fn change_device(core: &Core, change: DeviceChange) -> CoreResult<RemotePairing> {
    match change.access {
        Some(access) => set_access(core, &change.id, access)?,
        None => revoke(core, &change.id)?,
    };
    Ok(pairing(core))
}

pub fn change_device_for_peer(
    core: &Core,
    peer: &Peer,
    change: DeviceChange,
) -> CoreResult<RemotePairing> {
    match peer {
        Peer::Device { server_id, .. } => {
            let server = core
                .servers()
                .get_str(server_id)
                .ok_or_else(|| CoreError::from(access::UNPAIRED))?;
            match change.access {
                Some(access) => set_access_on(core, &server, &change.id, access)?,
                None => {
                    let known = server.remote.is_paired(&change.id)
                        || server.remote.link(&change.id).is_some()
                        || server
                            .remote
                            .admissions()
                            .iter()
                            .any(|admission| admission.key == change.id);
                    if !known {
                        return Err("no paired device has that id".into());
                    }
                    revoke_on(core, &server, &change.id)?
                }
            };
            Ok(pairing_on(core, &server))
        }
        _ => change_device(core, change),
    }
}

/// Tells the app what changed and who was let in, and answers with the same status.
pub fn announce(core: &Core) -> RemoteStatus {
    announce_on(core, &core.servers().primary())
}

/// Tells the app what changed on `server` and who was let in, and answers with that server's status.
pub fn announce_on(core: &Core, server: &crate::server::registry::ServerContext) -> RemoteStatus {
    if let Some(core) = core.arc() {
        let server_id = server.server_id.clone();
        sikemux_base::runtime::spawn_task(async move {
            if let Some(ctx) = core.servers().get(&server_id) {
                crate::server::account::show_on(&core, &ctx).await;
            }
        });
    }
    if server.is_primary() {
        tell_admitted(core);
        core.changed(What::Read(Topic::Hosts));
    } else {
        core.changed(What::Read(Topic::Account));
        core.changed(What::Read(Topic::Hosts));
    }
    let status = server.remote.status();
    if server.is_primary() {
        core.changed(What::Event(&Event::Remote {
            status: Box::new(status.clone()),
        }));
    }
    status
}

impl Remote {
    pub fn join_keys(&self) -> TrustedKeys {
        let inner = self.inner.locked();
        #[cfg(any(test, feature = "testing"))]
        if let Some(keys) = inner.test_join_keys.clone() {
            return keys;
        }
        if inner.server_id.is_cloud() {
            return TrustedKeys::for_this_build();
        }
        inner.join_keys.clone().unwrap_or_default()
    }

    pub fn add_device(
        &self,
        mut device: DeviceInfo,
        account: Option<String>,
        how: AdmittedBy,
    ) -> CoreResult<()> {
        self.change(|stored| {
            stored.forget(&device.id);
            stored.admitting.insert(device.id.clone(), how);
            if stored.removed_here.remove(&device.id) == Some(DeviceAccess::Watch) {
                device.access = DeviceAccess::Watch;
            }
            if let Some(account) = account {
                stored.joined_through.insert(device.id.clone(), account);
            }
            stored.devices.push(device);
            Ok(())
        })
    }

    /// Forgets every phone that joined through `owner` before `since` and
    /// that `account`, the phones `owner`'s account listed from then on, no
    /// longer holds. Nothing changes if the host moved to another account
    /// meanwhile. A ticket issued before now is refused for each.
    pub fn forget_phones_off(
        &self,
        owner: &str,
        since: u64,
        account: &[String],
    ) -> CoreResult<Vec<DeviceInfo>> {
        self.change(|stored| {
            if stored.owner.as_deref() != Some(owner) {
                return Ok(Vec::new());
            }
            let gone: Vec<String> = stored
                .devices
                .iter()
                .filter(|device| device.paired_at < since)
                .filter(|device| {
                    stored.joined_through.get(&device.id).map(String::as_str) == Some(owner)
                })
                .filter(|device| !account.contains(&device.id))
                .map(|device| device.id.clone())
                .collect();
            let now = epoch_ms();
            let mut forgotten = Vec::new();
            for id in gone {
                forgotten.extend(stored.forget(&id));
                stored.revoked.insert(id, now);
            }
            Ok(forgotten)
        })
    }

    /// Whether a device or host with a good ticket waits for the person.
    pub fn requires_approval(&self) -> bool {
        self.inner.locked().stored.require_approval
    }

    /// Whether the key `id` may join without the person being asked. One they have not approved
    /// waits for them when they asked to approve each, or removed this one before.
    pub fn admits(&self, id: &str, joining: Joining) -> bool {
        self.inner.locked().stored.admits(id, joining)
    }

    /// A host with this key, signed in to `owner`, with these phones paired.
    #[cfg(any(test, feature = "testing"))]
    pub fn stand_in(&self, secret: SecretKey, owner: Option<&str>, devices: Vec<DeviceInfo>) {
        let mut inner = self.inner.locked();
        inner.secret = Some(secret);
        inner.stored.owner = owner.map(str::to_owned);
        inner.stored.devices = devices;
    }
}
