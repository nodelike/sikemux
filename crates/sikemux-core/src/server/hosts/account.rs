//! Every host on an account links with every other (ADR 0018). This host asks
//! the account which hosts it has, links with each it is not linked with,
//! with a ticket it asks for itself, and calls each what the account calls it.

use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Method;
use serde_json::json;
use sikemux_process::clock::epoch_ms;

use crate::accounts::protocol::{Device, DeviceList, DeviceRole};
use sikemux_client::join::APPROVAL_TIMEOUT;
use sikemux_wire::accounts::protocol::JoinTicket;
use sikemux_wire::protocol::PendingDevice;

use super::super::account::api::{as_host_on, host_send_any_on, retry_after, Upload};
use super::super::join::{clean, NAME_LIMIT};
use super::super::registry::ServerContext;
use super::super::remote::{answer_to_on, ask_person_on, Asking, Joining};
use super::super::{Core, CoreError, CoreResult};
use super::join::{link_with_on, LinkParams, Linking};

/// How soon a pass that found one already running looks again.
const AGAIN: Duration = Duration::from_secs(5);
/// How long to wait when the account is too busy to say how long, or did not
/// answer at all.
const BUSY: Duration = Duration::from_secs(60);

/// Forgets the linked hosts that `hosts`, the account's, no longer holds on `server`.
pub(crate) fn forget_hosts_off_account_on(
    core: &Core,
    server: &ServerContext,
    hosts: &DeviceList,
) -> CoreResult<()> {
    let keys: Vec<String> = hosts.devices.iter().map(|host| host.key.clone()).collect();
    let names: Vec<(String, String)> = (server.remote.links().into_iter())
        .map(|link| (link.id, link.name))
        .collect();
    let gone = server.remote.forget_links_off(&keys)?;
    for host in &gone {
        let name = (names.iter())
            .find(|(id, _)| id == host)
            .map_or(host.as_str(), |(_, name)| name);
        super::rehome::host_removed(core, server, host, name);
        super::unlinked(core, host, "it was removed from your account");
    }
    if !gone.is_empty() {
        super::super::remote::announce_on(core, server);
    }
    Ok(())
}

/// Links this host with every other host on each signed-in account it is not linked
/// with yet. One pass at a time; a pass asked for meanwhile runs after.
pub(crate) fn relink(core: &Arc<Core>) {
    let any_signed_in = core
        .servers()
        .all()
        .into_iter()
        .any(|server| server.remote.signed_in_api().is_some());
    if !any_signed_in {
        return;
    }
    if core.hosts().linking.swap(true, Ordering::AcqRel) {
        core.hosts()
            .relink
            .at(epoch_ms() + AGAIN.as_millis() as u64);
        return;
    }
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        if let Err(error) = link_all(&core).await {
            eprintln!("sikemux core: could not link with the account's other hosts: {error}");
            core.hosts().relink.at(epoch_ms() + BUSY.as_millis() as u64);
        }
        core.hosts().linking.store(false, Ordering::Release);
    });
}

async fn link_all(core: &Arc<Core>) -> CoreResult<()> {
    let mut first_err: Option<CoreError> = None;
    let servers: Vec<Arc<ServerContext>> = core
        .servers()
        .all()
        .into_iter()
        .filter(|server| server.remote.signed_in_api().is_some())
        .collect();
    for server in servers {
        if let Err(error) = link_all_on(core, &server).await {
            if first_err.is_none() {
                first_err = Some(error);
            } else {
                eprintln!(
                    "sikemux core: could not link hosts on {}: {error}",
                    server.server_id
                );
            }
        }
    }
    if let Some(error) = first_err {
        return Err(error);
    }
    Ok(())
}

async fn link_all_on(core: &Arc<Core>, server: &Arc<ServerContext>) -> CoreResult<()> {
    let own = server
        .remote
        .core_id()
        .ok_or_else(|| CoreError::from("this host's key has not loaded"))?;
    let hosts: DeviceList =
        as_host_on(core, server, Method::GET, "/v1/devices?role=host", None).await?;
    forget_hosts_off_account_on(core, server, &hosts)?;
    if server.is_primary() {
        super::super::host::note_account_name(
            (hosts.devices.iter())
                .find(|host| host.key == own)
                .map(|host| host.name.clone()),
        );
    }
    let names: Vec<(String, String)> = hosts
        .devices
        .iter()
        .map(|host| (host.key.clone(), host.name.clone()))
        .collect();
    if server.remote.name_links(&names)? {
        super::super::remote::announce_on(core, server);
    }
    let on_account: Vec<String> = hosts.devices.iter().map(|host| host.key.clone()).collect();
    let linked: Vec<String> = server
        .remote
        .links()
        .into_iter()
        .map(|link| link.id)
        .collect();
    let declined = server.remote.declined_links();
    let now = epoch_ms();
    let mut next = None;
    let mut links = Vec::new();
    for host in hosts.devices {
        if host.role != DeviceRole::Host
            || host.key == own
            || linked.contains(&host.key)
            || declined.contains(&host.key)
            || server.remote.removed_here(&host.key)
        {
            continue;
        }
        if !server.remote.admits(&host.key, Joining::Host) {
            match server.remote.may_ask_about(&host.key, now) {
                Some(at) if at > now => next = sooner(next, at),
                Some(_) => ask_about(core, server, &host),
                None => {}
            }
            continue;
        }
        if let Some(due) = server.remote.relink_due(&host.key).filter(|due| *due > now) {
            next = sooner(next, due);
            continue;
        }
        let ticket = match ticket_on(core, server, &own, &host.key).await {
            Ok(Ticket::Issued(ticket)) => ticket,
            Ok(Ticket::Later(at)) => {
                next = sooner(next, at);
                break;
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: no ticket to link with {}: {error}",
                    host.key.get(..8).unwrap_or(&host.key)
                );
                next = sooner(next, server.remote.relink_failed(&host.key));
                continue;
            }
        };
        let params = LinkParams {
            ticket,
            name: host.name.clone(),
            platform: platform_of(&host),
            addresses: Vec::new(),
        };
        let core = core.clone();
        let server = server.clone();
        let on_account = on_account.clone();
        links.push(async move {
            let named = if host.name.is_empty() {
                &host.key
            } else {
                &host.name
            };
            match link_with_on(&core, &server, params).await {
                Ok(Linking::Linked) => {
                    server.remote.relink_succeeded(&host.key);
                    None
                }
                Ok(Linking::Declined) => {
                    server.remote.relink_succeeded(&host.key);
                    eprintln!("sikemux core: {named} turned down linking; it is not asked again");
                    if let Err(error) = server.remote.decline_link(&host.key, &on_account) {
                        eprintln!("sikemux core: could not save that {named} turned down linking: {error}");
                    }
                    None
                }
                Err(error) => {
                    eprintln!("sikemux core: could not link with {named}: {error}");
                    Some(server.remote.relink_failed(&host.key))
                }
            }
        });
    }
    for due in futures_util::future::join_all(links)
        .await
        .into_iter()
        .flatten()
    {
        next = sooner(next, due);
    }
    if let Some(next) = next {
        core.hosts().relink.at(next);
    }
    Ok(())
}

/// Asks the person here about a host the account lists, while they have each approved. Waits
/// apart from the pass that found it, and their answer starts another.
fn ask_about(core: &Arc<Core>, server: &Arc<ServerContext>, host: &Device) {
    let Some(account) = server.remote.owner() else {
        return;
    };
    let name = clean(&host.name, NAME_LIMIT);
    let request = PendingDevice {
        id: uuid::Uuid::new_v4().to_string(),
        device_id: host.key.clone(),
        name: if name.is_empty() { "Host".into() } else { name },
        platform: platform_of(host),
        from_account: true,
        expires_at: epoch_ms() + APPROVAL_TIMEOUT.as_millis() as u64,
    };
    let asked = ask_person_on(core, server, request, account, Asking::Listed);
    let core = core.clone();
    let server = server.clone();
    sikemux_base::runtime::spawn_task(async move {
        let _ = answer_to_on(&core, &server, asked).await;
    });
}

fn platform_of(host: &Device) -> String {
    let platform = serde_json::to_value(host.platform).unwrap_or_default();
    platform.as_str().unwrap_or_default().to_owned()
}

fn sooner(next: Option<u64>, at: u64) -> Option<u64> {
    Some(next.map_or(at, |next| next.min(at)))
}

enum Ticket {
    Issued(JoinTicket),
    /// The account asks for no more tickets until then.
    Later(u64),
}

/// A ticket for this host, `own`, to join `host`, or when the account will
/// give one if it asks to wait.
async fn ticket_on(
    _core: &Core,
    server: &ServerContext,
    own: &str,
    host: &str,
) -> CoreResult<Ticket> {
    let body = serde_json::to_vec(&json!({ "host": host }))?;
    let response = host_send_any_on(
        server,
        Method::POST,
        &format!("/v1/devices/{own}/join"),
        Some(Upload {
            bytes: body,
            content_type: "application/json".into(),
            headers: Vec::new(),
        }),
    )
    .await?;
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let wait = retry_after(&response).unwrap_or(BUSY);
        return Ok(Ticket::Later(epoch_ms() + wait.as_millis() as u64));
    }
    if !response.status().is_success() {
        let status = response.status();
        let said = response.text().await.unwrap_or_default();
        return Err(format!("the accounts server answered {status}: {said}").into());
    }
    let ticket = response
        .json()
        .await
        .map_err(|error| CoreError::from(error.to_string()))?;
    Ok(Ticket::Issued(ticket))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::protocol::{Device, DeviceList, DeviceRole, Platform};
    use crate::server::registry::ServerEntry;
    use crate::server::ServerCore;
    use sikemux_calls::remote::AdmittedBy;
    use sikemux_remote::server::remote::StoredLink;

    fn sample_link(id: &str, name: &str) -> StoredLink {
        StoredLink {
            id: id.into(),
            name: name.into(),
            platform: "linux".into(),
            kind: None,
            linked_at: 1,
            last_seen: None,
            addresses: Vec::new(),
        }
    }

    #[tokio::test]
    async fn forget_hosts_off_account_on_ee_does_not_wipe_cloud_linked_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let cloud = core.servers().primary();
        let ee_entry =
            ServerEntry::from_origin("https://ee.acme.example", None, None, false).unwrap();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();

        cloud
            .remote
            .change(|stored| {
                stored.enabled = true;
                Ok(())
            })
            .unwrap();
        ee.remote
            .change(|stored| {
                stored.enabled = true;
                Ok(())
            })
            .unwrap();

        cloud
            .remote
            .add_link(sample_link("cloud-host-1", "Cloud Mac"), AdmittedBy::SignIn)
            .unwrap();
        cloud
            .remote
            .add_link(
                sample_link("cloud-host-2", "Cloud Linux"),
                AdmittedBy::SignIn,
            )
            .unwrap();
        ee.remote
            .add_link(sample_link("ee-host-keep", "EE Keep"), AdmittedBy::SignIn)
            .unwrap();
        ee.remote
            .add_link(sample_link("ee-host-gone", "EE Gone"), AdmittedBy::SignIn)
            .unwrap();

        // Reconcile EE host list through RemoteAbove (same path as account::devices::remove_device).
        let ee_listed = DeviceList {
            devices: vec![Device {
                key: "ee-host-keep".into(),
                name: "EE Keep".into(),
                role: DeviceRole::Host,
                platform: Platform::Linux,
                channel: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                last_seen_at: None,
            }],
        };
        (core.remote_above().forget_hosts_off_account)(&core, &ee, &ee_listed).unwrap();

        // EE reconciled accurately...
        let ee_links: Vec<String> = ee.remote.links().into_iter().map(|l| l.id).collect();
        assert_eq!(ee_links, vec!["ee-host-keep".to_owned()]);

        // ...while Cloud linked hosts are completely untouched!
        let mut cloud_links: Vec<String> = cloud.remote.links().into_iter().map(|l| l.id).collect();
        cloud_links.sort();
        assert_eq!(
            cloud_links,
            vec!["cloud-host-1".to_owned(), "cloud-host-2".to_owned()]
        );
    }
}
