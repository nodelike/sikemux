//! A host whose person asked to approve each new device neither links with a host the accounts
//! server lists nor seals a vault's key for it until they let its key in.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::SecretKey;
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use sikemux_wire::protocol::{BuildIdentity, DeviceAccess, PendingDevice};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::accounts::vault::Vault;
use crate::server::hosts::account::relink;
use crate::server::parts::Parts;
use crate::server::remote;
use crate::server::remote_state::RemoteParts;
use crate::server::vault::{keys, random_key};
use crate::server::{Core, ServerCore};

const ACCOUNT: &str = "user_2approval";
const WAIT: Duration = Duration::from_secs(30);

pub(super) type Asked = Arc<Mutex<Vec<(String, Value)>>>;

/// An accounts server that lists `hosts` and no other device, removes none, and takes everything
/// else, keeping what it was asked.
pub(super) async fn accounts_server(hosts: Vec<String>) -> (String, Asked) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = Asked::default();
    let devices: Vec<Value> = hosts
        .iter()
        .map(|key| {
            json!({ "key": key, "role": "host", "name": "Studio", "platform": "macos",
                "createdAt": "2026-11-25T00:00:00Z", "lastSeenAt": null })
        })
        .collect();
    let listed = json!({ "devices": devices }).to_string();
    tokio::spawn({
        let asked = asked.clone();
        async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (asked, listed) = (asked.clone(), listed.clone());
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    let mut first = String::new();
                    stream.read_line(&mut first).await.unwrap();
                    let mut length = 0;
                    loop {
                        let mut line = String::new();
                        stream.read_line(&mut line).await.unwrap();
                        let line = line.trim().to_lowercase();
                        if line.is_empty() {
                            break;
                        }
                        if let Some(value) = line.strip_prefix("content-length:") {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    let mut body = vec![0; length];
                    stream.read_exact(&mut body).await.unwrap();
                    let request = first.rsplit_once(' ').unwrap().0.to_owned();
                    let (status, answer) = match request.as_str() {
                        "GET /v1/devices?role=host" => ("200 OK", listed),
                        "GET /v1/devices?role=client" => ("200 OK", r#"{"devices":[]}"#.into()),
                        "GET /v1/vault/personal" => (
                            "200 OK",
                            r#"{"entries":[],"docs":[],"used":0,"quota":0,"modes":[]}"#.into(),
                        ),
                        path if path.starts_with("DELETE ") => ("404 Not Found", "{}".into()),
                        path if path.ends_with("/join") => ("503 Service Unavailable", "{}".into()),
                        _ => ("200 OK", "{}".into()),
                    };
                    let body = serde_json::from_slice(&body).unwrap_or_default();
                    asked.locked().push((request, body));
                    let answer = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                        answer.len()
                    );
                    stream.write_all(answer.as_bytes()).await.unwrap();
                });
            }
        }
    });
    (base, asked)
}

struct Host {
    core: Arc<Core>,
    secret: SecretKey,
    asked: Asked,
}

impl Host {
    /// A host on an account the server says has `others` as well.
    async fn new(others: &[&str], lock: bool) -> Self {
        let secret = SecretKey::generate();
        let hosts = std::iter::once(secret.public().to_string())
            .chain(others.iter().map(|key| (*key).to_owned()))
            .collect();
        let (base, asked) = accounts_server(hosts).await;
        let core = Core::new(BuildIdentity::default(), None).unwrap();
        core.servers()
            .primary()
            .remote
            .stand_in(secret.clone(), Some(ACCOUNT), Vec::new());
        core.servers().primary().remote.listen_on_loopback();
        core.servers().primary().remote.set_accounts_api(&base);
        if lock {
            let setting = serde_json::from_value(json!({ "requireApproval": true })).unwrap();
            remote::set_require_approval(&core, setting).unwrap();
        }
        Self {
            core,
            secret,
            asked,
        }
    }

    fn me(&self) -> String {
        self.secret.public().to_string()
    }

    /// The hosts it asked the server for a ticket to link with.
    fn tickets(&self) -> Vec<String> {
        let asked = self.asked.locked();
        asked
            .iter()
            .filter(|(request, _)| request.ends_with("/join"))
            .map(|(_, body)| body["host"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Looks for hosts to link with, and waits for the pass to end.
    async fn look(&self) {
        let passes = |asked: &Asked| {
            let asked = asked.locked();
            asked
                .iter()
                .filter(|(r, _)| r.contains("role=host"))
                .count()
        };
        let before = passes(&self.asked);
        relink(&self.core);
        until("the host looked", || passes(&self.asked) > before).await;
        until("the pass ended", || {
            !self
                .core
                .hosts()
                .linking
                .load(std::sync::atomic::Ordering::Acquire)
        })
        .await;
    }

    async fn asks_about(&self, key: &str) -> PendingDevice {
        until("the host asked the person", || {
            !self
                .core
                .servers()
                .primary()
                .remote
                .pending_links()
                .is_empty()
        })
        .await;
        let mut pending = self.core.servers().primary().remote.pending_links();
        assert_eq!(pending.len(), 1);
        let request = pending.remove(0);
        assert_eq!(request.device_id, key);
        request
    }

    /// The hosts it sealed a key for, over every request since the last call.
    fn sealed_for(&self) -> Vec<String> {
        let mut sealed: Vec<String> = std::mem::take(&mut *self.asked.locked())
            .iter()
            .flat_map(|(_, body)| body["keys"].as_array().cloned().unwrap_or_default())
            .map(|key| key["hostKey"].as_str().unwrap().to_owned())
            .collect();
        sealed.sort();
        sealed
    }

    /// Everyone a vault's key is sealed for, when the server lists `waiting` as without it and
    /// `holders` as holding it: as it is handed out, then as it is replaced.
    async fn vault_keys(&self, waiting: &[&str], holders: &[&str]) -> [Vec<String>; 2] {
        let key = random_key().unwrap();
        let vault: Vault = serde_json::from_value(json!({
            "generation": 1, "recoveryKey": SecretKey::generate().public().to_string(),
            "recoveryWrap": "", "key": null, "holders": holders, "waiting": waiting,
            "rotate": true, "entries": [],
        }))
        .unwrap();
        keys::hand_out(&self.core, ACCOUNT, &vault, &key)
            .await
            .unwrap();
        let handed = self.sealed_for();
        assert!(keys::replace(&self.core, ACCOUNT, &self.me(), &vault, &key)
            .await
            .unwrap());
        [handed, self.sealed_for()]
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never: {what}"));
}

fn made_up() -> String {
    SecretKey::generate().public().to_string()
}

fn sorted(keys: &[&str]) -> Vec<String> {
    let mut keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
    keys.sort();
    keys
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_host_links_with_a_listed_host_only_once_the_person_allows_it() {
    let other = made_up();
    let host = Host::new(&[&other], true).await;
    host.look().await;
    let request = host.asks_about(&other).await;
    assert_eq!(request.name, "Studio");
    assert!(host.tickets().is_empty());
    assert!(host.core.servers().primary().remote.links().is_empty());

    host.look().await;
    assert_eq!(
        host.core.servers().primary().remote.pending_links().len(),
        1
    );
    assert!(host.tickets().is_empty());

    host.core
        .servers()
        .primary()
        .remote
        .answer(&request.id, Some(DeviceAccess::Full))
        .unwrap();
    host.look().await;
    assert_eq!(host.tickets(), vec![other]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_the_person_denies_is_neither_linked_nor_asked_about_again() {
    let other = made_up();
    let host = Host::new(&[&other], true).await;
    host.look().await;
    let request = host.asks_about(&other).await;
    host.core
        .servers()
        .primary()
        .remote
        .answer(&request.id, None)
        .unwrap();
    host.look().await;
    assert!(host.tickets().is_empty());
    assert!(host
        .core
        .servers()
        .primary()
        .remote
        .pending_links()
        .is_empty());
    assert!(host.vault_keys(&[&other], &[]).await[0].is_empty());
}

/// Its card would outlive the question, and a late no would undo nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_goes_once_the_host_is_let_in_another_way() {
    let other = made_up();
    let host = Host::new(&[&other], true).await;
    host.look().await;
    host.asks_about(&other).await;
    host.core
        .servers()
        .primary()
        .remote
        .approve_host(&other)
        .unwrap();
    assert!(host
        .core
        .servers()
        .primary()
        .remote
        .pending_links()
        .is_empty());

    let host = Host::new(&[&other], true).await;
    host.look().await;
    host.asks_about(&other).await;
    let setting = serde_json::from_value(json!({ "requireApproval": false })).unwrap();
    remote::set_require_approval(&host.core, setting).unwrap();
    assert!(host
        .core
        .servers()
        .primary()
        .remote
        .pending_links()
        .is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unlocked_host_links_with_a_listed_host_without_asking() {
    let other = made_up();
    let host = Host::new(&[&other], false).await;
    host.look().await;
    assert_eq!(host.tickets(), vec![other]);
    assert!(host
        .core
        .servers()
        .primary()
        .remote
        .pending_links()
        .is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_host_seals_the_vault_key_only_for_hosts_the_person_allowed() {
    let (new, held) = (made_up(), made_up());
    let host = Host::new(&[&new, &held], true).await;
    let me = host.me();
    let [handed, replaced] = host.vault_keys(&[&new], &[&me, &held]).await;
    assert!(handed.is_empty());
    assert_eq!(replaced, sorted(&[&me]));

    host.core
        .servers()
        .primary()
        .remote
        .approve_host(&new)
        .unwrap();
    let [handed, replaced] = host.vault_keys(&[&new], &[&me, &held]).await;
    assert_eq!(handed, sorted(&[&new]));
    assert_eq!(replaced, sorted(&[&me, &new]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_seals_the_vault_key_for_no_host_the_account_alone_lists() {
    let (new, held) = (made_up(), made_up());
    let host = Host::new(&[&new, &held], false).await;
    let me = host.me();
    let [handed, replaced] = host.vault_keys(&[&new], &[&me, &held]).await;
    assert!(handed.is_empty());
    assert_eq!(replaced, sorted(&[&me]));
}

#[tokio::test(flavor = "multi_thread")]
async fn account_vault_automatically_rotates_v2_wrap_to_v3_and_converges() {
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct MockVault {
        generation: i64,
        recovery_key: String,
        recovery_wrap: String,
        wraps: BTreeMap<String, String>,
        pq_keys: BTreeMap<String, (String, String)>,
        hosts: Vec<String>,
    }

    let me_secret = SecretKey::generate();
    let legacy_secret = SecretKey::generate();
    let me_key = me_secret.public().to_string();
    let legacy_key = legacy_secret.public().to_string();
    let initial_key = random_key().unwrap();
    let recovery = random_key().unwrap();
    let recovery_key = hex::encode(recovery);
    let initial_v2 = keys::account_wrap_v2(&initial_key, &me_secret, &me_key, ACCOUNT, 1);
    let legacy_v2 = keys::account_wrap_v2(&initial_key, &me_secret, &legacy_key, ACCOUNT, 1);
    assert!(!keys::is_v3_wrap(&initial_v2));

    let state = Arc::new(Mutex::new(MockVault {
        generation: 1,
        recovery_key,
        recovery_wrap: "cmVjb3Zlcnk".into(),
        wraps: BTreeMap::from([
            (me_key.clone(), initial_v2),
            (legacy_key.clone(), legacy_v2),
        ]),
        pq_keys: BTreeMap::new(),
        hosts: vec![me_key.clone(), legacy_key.clone()],
    }));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let serving = state.clone();
    let asker = me_key.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (serving, asker) = (serving.clone(), asker.clone());
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut first = String::new();
                stream.read_line(&mut first).await.unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    stream.read_line(&mut line).await.unwrap();
                    let line = line.trim().to_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                stream.read_exact(&mut body).await.unwrap();
                let request = first.rsplit_once(' ').unwrap().0.to_owned();
                let parsed: Value = serde_json::from_slice(&body).unwrap_or_default();
                let (status, answer) = {
                    let mut vault = serving.locked();
                    match request.as_str() {
                        "GET /v1/devices?role=host" => {
                            let devices: Vec<Value> = vault
                                .hosts
                                .iter()
                                .map(|key| {
                                    json!({
                                        "key": key,
                                        "role": "host",
                                        "name": "Mac",
                                        "platform": "macos",
                                        "createdAt": "2026-11-25T00:00:00Z",
                                        "lastSeenAt": null
                                    })
                                })
                                .collect();
                            ("200 OK", json!({ "devices": devices }).to_string())
                        }
                        "GET /v1/vault/personal" => (
                            "200 OK",
                            r#"{"entries":[],"docs":[],"used":0,"quota":0,"modes":[]}"#.into(),
                        ),
                        "PUT /v1/vault/pq-key" => {
                            let pq = parsed["pqKey"].as_str().unwrap().to_owned();
                            let sig = parsed["signature"].as_str().unwrap().to_owned();
                            vault.pq_keys.insert(asker.clone(), (pq, sig));
                            ("204 No Content", String::new())
                        }
                        "POST /v1/vault/rotate" => {
                            assert_eq!(parsed["from"].as_i64(), Some(vault.generation));
                            vault.generation += 1;
                            vault.recovery_wrap =
                                parsed["recoveryWrap"].as_str().unwrap().to_owned();
                            vault.wraps.clear();
                            for item in parsed["keys"].as_array().unwrap() {
                                vault.wraps.insert(
                                    item["hostKey"].as_str().unwrap().to_owned(),
                                    item["wrapped"].as_str().unwrap().to_owned(),
                                );
                            }
                            ("200 OK", "{}".into())
                        }
                        "GET /v1/vault" => {
                            let holders: Vec<&String> = vault.wraps.keys().collect();
                            let waiting: Vec<&String> = vault
                                .hosts
                                .iter()
                                .filter(|h| !vault.wraps.contains_key(*h))
                                .collect();
                            let host_pq_keys: Vec<Value> = vault
                                .pq_keys
                                .iter()
                                .map(|(host_key, (pq_key, sig))| {
                                    json!({
                                        "hostKey": host_key,
                                        "pqKey": pq_key,
                                        "signature": sig
                                    })
                                })
                                .collect();
                            (
                                "200 OK",
                                json!({
                                    "vault": {
                                        "generation": vault.generation,
                                        "recoveryKey": vault.recovery_key,
                                        "recoveryWrap": vault.recovery_wrap,
                                        "key": vault.wraps.get(&asker),
                                        "holders": holders,
                                        "waiting": waiting,
                                        "rotate": false,
                                        "entries": [],
                                        "hostPqKeys": host_pq_keys
                                    }
                                })
                                .to_string(),
                            )
                        }
                        _ => ("200 OK", "{}".into()),
                    }
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            });
        }
    });

    let core = Core::new(BuildIdentity::default(), None).unwrap();
    core.servers()
        .primary()
        .remote
        .stand_in(me_secret, Some(ACCOUNT), Vec::new());
    core.servers().primary().remote.set_accounts_api(&base);
    core.servers()
        .primary()
        .remote
        .approve_host(&legacy_key)
        .unwrap();

    // First round: host publishes ML-KEM-768 key, opens legacy v2 wrap, and triggers
    // automatic rotation 1 -> 2 (returning None so the next round reads generation 2).
    let first = keys::open_account_vault(&core, ACCOUNT).await.unwrap();
    assert!(first.is_none());
    {
        let vault = state.locked();
        assert_eq!(vault.generation, 2);
        assert!(vault.pq_keys.contains_key(&me_key));
        assert!(
            keys::is_v3_wrap(&vault.wraps[&me_key]),
            "upgraded host receives Envelope v3 wrap after automatic rotation"
        );
        assert!(
            !keys::is_v3_wrap(&vault.wraps[&legacy_key]),
            "legacy host without PQ key keeps receiving Envelope v2 wrap"
        );
    }

    // Second round: opens generation 2's fresh DEK under Envelope v3 and does NOT rotate again.
    let second = keys::open_account_vault(&core, ACCOUNT).await.unwrap();
    let rotated_key = second.expect("vault should open on generation 2");
    assert_ne!(
        rotated_key, initial_key,
        "automatic PQ upgrade must rotate to a fresh vault DEK"
    );
    assert_eq!(
        state.locked().generation,
        2,
        "already-v3 vault must converge without extra rotations"
    );
}
