use crate::server::access::Peer;
use crate::server::connection::ClientConn;
use crate::server::remote::{self, AdmittedBy};
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::Core;
use crate::server::{account, hosts};
use sikemux_client::join::{self, JoinHello, JoinReply};
use sikemux_process::sync::Locked;
use sikemux_wire::protocol::PendingDevice;
use std::sync::Arc;

use crate::server::ServerCore;
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, SecretKey};

use crate::join::vector::{vector, Vector};
use crate::server::join::*;
use sikemux_client::join::JOIN_ALPN;
use sikemux_wire::accounts::protocol::JoinTicket;
use sikemux_wire::protocol::{ask, Event, ServerMessage};
use sikemux_wire::protocol::{AllowedDevice, BuildIdentity, DeviceAccess, RemoteStatus};

const ACCOUNT: &str = "user_2vectorTest";
const WAIT: Duration = Duration::from_secs(30);

struct Host {
    core: Arc<Core>,
}

async fn host(vector: &Vector) -> Host {
    let core = Core::new(BuildIdentity::default(), None).unwrap();
    core.servers()
        .primary()
        .remote
        .stand_in(SecretKey::generate(), Some(ACCOUNT), Vec::new());
    core.servers().primary().remote.listen_on_loopback();
    core.servers()
        .primary()
        .remote
        .trust_join_key(&vector.ticket.key_id, vector.public);
    remote::set_enabled(&core, true).await.unwrap();
    Host { core }
}

/// A host whose person asked to approve each new device.
async fn locked_host(vector: &Vector) -> Host {
    let host = host(vector).await;
    let setting = serde_json::from_value(serde_json::json!({ "requireApproval": true })).unwrap();
    remote::set_require_approval(&host.core, setting).unwrap();
    host
}

impl Host {
    fn status(&self) -> RemoteStatus {
        self.core.servers().primary().remote.status()
    }

    fn addr(&self) -> EndpointAddr {
        let status = self.status();
        status.addresses.iter().fold(
            EndpointAddr::new(status.core_id.parse().unwrap()),
            |addr, address| addr.with_ip_addr(address.parse().unwrap()),
        )
    }

    async fn until_asked(&self) -> PendingDevice {
        tokio::time::timeout(WAIT, async {
            loop {
                if let Some(request) = self.status().pending.first() {
                    return request.clone();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the host never asked")
    }
}

async fn phone(key: &SecretKey) -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .secret_key(key.clone())
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap()
        .bind()
        .await
        .unwrap()
}

fn now() -> i64 {
    sikemux_process::clock::epoch_secs() as i64
}

fn ticket(vector: &Vector, host: &Host, phone: &SecretKey) -> JoinTicket {
    vector.signed(|ticket| {
        ticket.account = ACCOUNT.into();
        ticket.host = host.status().core_id;
        ticket.phone = phone.public().to_string();
        ticket.issued_at = now() - 5;
        ticket.expires_at = ticket.issued_at + 600;
    })
}

fn hello(ticket: JoinTicket) -> JoinHello {
    JoinHello {
        ticket,
        name: "Pixel 8\u{7}".into(),
        platform: "android".into(),
    }
}

#[test]
fn a_device_name_loses_control_characters_and_length() {
    assert_eq!(
        clean("  Kishore's\u{7}\niPhone  ", NAME_LIMIT),
        "Kishore'siPhone"
    );
    assert_eq!(clean(&"x".repeat(200), NAME_LIMIT).len(), NAME_LIMIT);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_with_a_ticket_joins_once_the_person_allows_it() {
    let vector = vector();
    let host = locked_host(&vector).await;
    let key = SecretKey::generate();
    let endpoint = phone(&key).await;
    let hello = hello(ticket(&vector, &host, &key));

    let joining = tokio::spawn({
        let (endpoint, addr, hello) = (endpoint.clone(), host.addr(), hello.clone());
        async move { join::join(&endpoint, addr, &hello).await }
    });
    let request = host.until_asked().await;
    assert!(request.from_account);
    assert_eq!(request.name, "Pixel 8");
    assert_eq!(request.platform, "android");
    assert_eq!(request.device_id, key.public().to_string());
    let waits = request
        .expires_at
        .saturating_sub(sikemux_process::clock::epoch_ms());
    assert!(waits > 580_000 && waits <= 600_000, "{waits}");
    host.core
        .servers()
        .primary()
        .remote
        .answer(&request.id, Some(DeviceAccess::Watch))
        .unwrap();

    let reply = joining.await.unwrap().unwrap();
    assert_eq!(
        reply,
        JoinReply::Allowed {
            access: DeviceAccess::Watch
        }
    );
    let status = host.status();
    assert!(status.pending.is_empty());
    assert_eq!(status.devices.len(), 1);
    assert_eq!(status.devices[0].id, key.public().to_string());
    assert_eq!(status.devices[0].name, "Pixel 8");
    assert_eq!(status.devices[0].access, DeviceAccess::Watch);

    let (client, mut events) = sikemux_client::remote::connect(&endpoint, host.addr())
        .await
        .expect("the joined phone connects like any paired device");
    let first = tokio::time::timeout(WAIT, events.recv()).await.unwrap();
    assert!(
        matches!(
            first,
            Some(sikemux_client::client::ClientEvent::DeviceView(_))
        ),
        "the joined phone hears the host's view first, as a paired one does"
    );
    client
        .ask(ask::List)
        .await
        .expect("the joined phone lists sessions");

    let again = join::join(&endpoint, host.addr(), &hello).await.unwrap();
    assert_eq!(
        again,
        JoinReply::Allowed {
            access: DeviceAccess::Watch
        }
    );
    assert!(host.status().pending.is_empty());
    remote::stop(&host.core).await;
}

fn allowed(key: &SecretKey, access: DeviceAccess) -> AllowedDevice {
    AllowedDevice {
        id: key.public().to_string(),
        name: "Pixel 8".into(),
        platform: "android".into(),
        access,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_with_a_ticket_from_the_account_joins_at_full_access_without_asking() {
    let vector = vector();
    let host = host(&vector).await;
    let key = SecretKey::generate();
    let endpoint = phone(&key).await;

    let hello = hello(ticket(&vector, &host, &key));
    let reply = join::join(&endpoint, host.addr(), &hello).await.unwrap();
    assert_eq!(
        reply,
        JoinReply::Allowed {
            access: DeviceAccess::Full
        }
    );
    let status = host.status();
    assert!(status.pending.is_empty());
    assert_eq!(status.devices.len(), 1);
    assert_eq!(status.devices[0].access, DeviceAccess::Full);
    remote::stop(&host.core).await;
}

/// The names the host said had joined, of those the app was sent by now.
fn said_to_join(frames: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<[u8]>>) -> Vec<String> {
    let mut names = Vec::new();
    while let Ok(frame) = frames.try_recv() {
        let frame = sikemux_wire::protocol::read_frame_sync(&mut &frame[..])
            .unwrap()
            .unwrap();
        if let Ok(ServerMessage::Event {
            event: Event::AccountDevice { name, .. },
        }) = serde_json::from_slice(&frame.payload)
        {
            names.push(name);
        }
    }
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_let_in_by_ticket_is_told_of_before_its_answer_and_unpairing_keeps_its_record() {
    let vector = vector();
    let host = host(&vector).await;
    let (app, mut frames) = ClientConn::inside(&host.core, Peer::Local);
    host.core.register_client(app);
    let key = SecretKey::generate();
    let id = key.public().to_string();
    let endpoint = phone(&key).await;
    let hello = hello(ticket(&vector, &host, &key));

    join::join(&endpoint, host.addr(), &hello).await.unwrap();
    assert_eq!(said_to_join(&mut frames), ["Pixel 8"]);
    let admitted = host.core.servers().primary().remote.admissions();
    assert_eq!(admitted.len(), 1);
    assert_eq!(admitted[0].key, id);
    assert_eq!(admitted[0].how, AdmittedBy::Ticket);
    assert_eq!(admitted[0].left_at, None);

    remote::forget_leaving(&host.core, &id).unwrap();
    assert!(host.status().devices.is_empty());
    let left = host.core.servers().primary().remote.admissions();
    assert_eq!(left.len(), 1);
    assert!(left[0].left_at.is_some());

    join::join(&endpoint, host.addr(), &hello).await.unwrap();
    assert!(said_to_join(&mut frames).is_empty(), "once for each device");
    assert_eq!(host.core.servers().primary().remote.admissions().len(), 2);
    remote::stop(&host.core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_on_the_account_at_sign_in_are_told_of_together_and_any_other_alone() {
    let vector = vector();
    let host = host(&vector).await;
    let (app, mut frames) = ClientConn::inside(&host.core, Peer::Local);
    host.core.register_client(app);
    let [first, second, unseen] = [(); 3].map(|()| SecretKey::generate());
    let listed = [(&first, "Pixel 8"), (&second, "iPad")];
    (host.core.servers().primary().remote)
        .note_listed(
            listed
                .map(|(key, name)| (key.public().to_string(), name.into()))
                .into(),
        )
        .unwrap();

    for key in [&unseen, &second, &first] {
        let endpoint = phone(key).await;
        let hello = hello(ticket(&vector, &host, key));
        join::join(&endpoint, host.addr(), &hello).await.unwrap();
    }
    assert_eq!(said_to_join(&mut frames).len(), 2);
    let told_with = |key: &SecretKey| {
        let key = key.public().to_string();
        let admissions = host.core.servers().primary().remote.admissions();
        let admission = admissions.iter().find(|one| one.key == key).unwrap();
        admission.told_with.clone()
    };
    assert!(told_with(&unseen).is_empty());
    assert_eq!(told_with(&second), ["Pixel 8"]);
    assert!(told_with(&first).is_empty());
    remote::stop(&host.core).await;
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never came: {what}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_linked_host_tells_of_a_device_let_in_elsewhere_and_its_remove_reaches_that_host() {
    let vector = vector();
    let (desk, headless) = (host(&vector).await, host(&vector).await);
    let hosts = vec![desk.status().core_id, headless.status().core_id];
    let (accounts, _) = super::approval::accounts_server(hosts).await;
    desk.core
        .servers()
        .primary()
        .remote
        .set_accounts_api(&accounts);
    let linking = vector.signed(|ticket| {
        ticket.account = ACCOUNT.into();
        ticket.host = headless.status().core_id;
        ticket.phone = desk.status().core_id;
        ticket.issued_at = now() - 5;
        ticket.expires_at = ticket.issued_at + 600;
    });
    let link = serde_json::from_value(serde_json::json!({
        "ticket": linking, "name": "Headless", "addresses": headless.status().addresses,
    }));
    hosts::link_host(&desk.core, link.unwrap()).await.unwrap();
    let (app, mut frames) = ClientConn::inside(&desk.core, Peer::Local);
    desk.core.register_client(app);

    let key = SecretKey::generate();
    let id = key.public().to_string();
    let endpoint = phone(&key).await;
    let hello = hello(ticket(&vector, &headless, &key));
    join::join(&endpoint, headless.addr(), &hello)
        .await
        .unwrap();

    let copy = || {
        (desk
            .core
            .servers()
            .primary()
            .remote
            .admissions()
            .into_iter())
        .find(|one| one.key == id)
    };
    until("the copy", || copy().is_some()).await;
    let told = copy().unwrap();
    assert_eq!(told.told_by.as_deref(), Some("Headless"));
    assert_eq!(told.left_at, None);
    let mut said = Vec::new();
    until("the notice", || {
        said.extend(said_to_join(&mut frames));
        !said.is_empty()
    })
    .await;
    assert_eq!(said, ["Pixel 8"]);

    let removing = serde_json::from_value(serde_json::json!({ "key": id })).unwrap();
    account::devices::remove_device(&desk.core, removing)
        .await
        .unwrap();
    until("its removal there", || {
        (headless.status().devices.iter()).all(|device| device.id != id)
    })
    .await;
    let records = headless.core.servers().primary().remote.admissions();
    let record = records.iter().find(|one| one.key == id).unwrap();
    assert!(record.left_at.is_some());
    assert!(copy().unwrap().left_at.is_some());

    let again = tokio::spawn({
        let (endpoint, addr, hello) = (endpoint.clone(), headless.addr(), hello.clone());
        async move { join::join(&endpoint, addr, &hello).await }
    });
    assert_eq!(headless.until_asked().await.device_id, id);
    again.abort();
    remote::stop(&desk.core).await;
    remote::stop(&headless.core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn allowing_a_phone_at_sign_in_answers_it_if_it_is_already_waiting() {
    let vector = vector();
    let host = locked_host(&vector).await;
    let key = SecretKey::generate();
    let endpoint = phone(&key).await;
    let hello = hello(ticket(&vector, &host, &key));
    let joining = tokio::spawn({
        let addr = host.addr();
        async move { join::join(&endpoint, addr, &hello).await }
    });
    host.until_asked().await;
    host.core
        .servers()
        .primary()
        .remote
        .allow(vec![allowed(&key, DeviceAccess::Watch)])
        .unwrap();

    assert_eq!(
        joining.await.unwrap().unwrap(),
        JoinReply::Allowed {
            access: DeviceAccess::Watch
        }
    );
    let status = host.status();
    assert!(status.pending.is_empty());
    assert_eq!(status.devices.len(), 1);
    assert_eq!(status.devices[0].access, DeviceAccess::Watch);
    remote::stop(&host.core).await;
}

#[test]
fn only_device_keys_can_be_allowed() {
    let core = Core::new(BuildIdentity::default(), None).unwrap();
    let mut device = allowed(&SecretKey::generate(), DeviceAccess::Full);
    device.id = "not-a-key".into();
    assert!(core.servers().primary().remote.allow(vec![device]).is_err());
    assert!(core.servers().primary().remote.status().devices.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_the_person_denies_is_not_paired() {
    let vector = vector();
    let host = locked_host(&vector).await;
    let key = SecretKey::generate();
    let endpoint = phone(&key).await;
    let hello = hello(ticket(&vector, &host, &key));
    let joining = tokio::spawn({
        let addr = host.addr();
        async move { join::join(&endpoint, addr, &hello).await }
    });
    let request = host.until_asked().await;
    host.core
        .servers()
        .primary()
        .remote
        .answer(&request.id, None)
        .unwrap();
    assert_eq!(joining.await.unwrap().unwrap(), JoinReply::Denied);
    assert!(host.status().devices.is_empty());
    remote::stop(&host.core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_ticket_is_refused_without_asking_anyone() {
    let vector = vector();
    let host = host(&vector).await;
    let key = SecretKey::generate();
    let endpoint = phone(&key).await;
    let someone_else = SecretKey::generate();
    let theirs = hello(ticket(&vector, &host, &someone_else));
    let reply = join::join(&endpoint, host.addr(), &theirs).await.unwrap();
    assert_eq!(
        reply,
        JoinReply::Refused {
            reason: "wrong_phone".into()
        }
    );

    let connection = endpoint.connect(host.addr(), JOIN_ALPN).await.unwrap();
    let (mut writer, mut reader) = connection.open_bi().await.unwrap();
    join::send(&mut writer, &serde_json::json!({ "hello": "there" }))
        .await
        .unwrap();
    let reply: JoinReply = join::receive(&mut reader, WAIT).await.unwrap();
    assert_eq!(
        reply,
        JoinReply::Refused {
            reason: "unreadable".into()
        }
    );
    let status = host.status();
    assert!(status.pending.is_empty());
    assert!(status.devices.is_empty());
    remote::stop(&host.core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tailnet_only_host_refuses_valid_join_ticket_from_non_tailnet_peer() {
    let vector = vector();
    let host = host(&vector).await;
    host.core
        .servers()
        .primary()
        .remote
        .inner
        .locked()
        .stored
        .tailnet_only = true;

    let key = SecretKey::generate();
    let endpoint = phone(&key).await;
    let hello = hello(ticket(&vector, &host, &key));

    let reply = join::join(&endpoint, host.addr(), &hello).await.unwrap();
    match reply {
        JoinReply::Refused { reason } => {
            assert!(!reason.is_empty());
        }
        other => panic!("expected Refused when tailnet_only is set, got {other:?}"),
    }
    let status = host.status();
    assert!(status.pending.is_empty());
    assert!(status.devices.is_empty());
    remote::stop(&host.core).await;
}
