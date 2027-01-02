//! The recorded team's accounts API and stand-in teammates, played by the film: serves the
//! recorded orgs/shares/catalogs plus real E2EE Cloud State (`/v1/cloud-state/*`) and Canonical
//! Work Ledger (`/v1/work-ledger/*` + `/v1/live` receipts) so throwaway film cores exercise the
//! real Work Ledger sync & reconciliation path without Postgres.

use super::*;
use aws_lc_rs::signature::Ed25519KeyPair;
use aws_lc_rs::{hkdf, hmac};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, PublicKey, SecretKey};
use sha2::{Digest as _, Sha256};
use sikemux_accounts::peer::{ForwardedPageBlob, PeerHear, PeerSay, WorkRequestStatus, PEER_ALPN};
use sikemux_accounts::protocol::PeerTicket;
use sikemux_accounts::work_ledger::{
    WorkLedgerEvent, WorkLedgerEventAppendRequest, WorkLedgerEventAppendResponse,
    WorkLedgerEventKind, WorkLedgerEventListResponse, WorkLedgerItem, WorkLedgerItemCreateRequest,
    WorkLedgerItemListResponse, WorkLedgerItemUpdateRequest, WorkLedgerStatus,
    WORK_LEDGER_EVENT_TYPE,
};
use sikemux_client::join;
use sikemux_crypto::asset::{chunk_count, CHUNK_PLAIN_BYTES, CHUNK_TAG_BYTES};
use sikemux_crypto::epoch::{EpochKey, EpochPlace, ScopeEpoch};
use sikemux_crypto::identity::{IdentityBundle, PersonalStateKek, UserIdentityPublic};
use sikemux_crypto::keybag::{AccountRootKey, RootPlace};
use sikemux_crypto::object::{ObjectDek, ObjectPlace};
use sikemux_crypto::work_ledger::{derive_work_ledger_key, seal_work_event, seal_work_item};
use sikemux_crypto::wrap::x25519_public;
use sikemux_crypto::KEY_LEN;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read as _};
use std::sync::{Arc, Mutex};

const KT_GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const ARK_FINGERPRINT_PREFIX: &[u8] = b"sikemux-cloud-state|ark-fingerprint|v1|";
const CONTENT_HMAC_SALT: &[u8] = b"sikemux-cloud-state|content-hmac|v1";
const CONTENT_HMAC_INFO: &[u8] = b"hmac";
const IDENTITY_BOOTSTRAP_SALT: &[u8] = b"sikemux-cloud-identity-bootstrap|v1";
const ENVELOPE_MAGIC: [u8; 4] = *b"SKCS";
const ENVELOPE_VERSION: u8 = 1;
const ENVELOPE_FIXED_HEADER_LEN: usize = 4 + 1 + 4 + 8 + 2;

/// Minimal loopback accounts API backed by a recorded team's `orgs.json`, `shares.json`, and
/// `profile.json`, plus real E2EE Cloud State and Canonical Work Ledger endpoints so throwaway
/// film runs exercise the full real-core sync path without Postgres.
pub(super) struct RecordedApi {
    pub(super) url: String,
    addr: std::net::SocketAddr,
    /// Each org's catalog as the enterprise API would answer it, by org.
    catalogs: Arc<Mutex<Value>>,
    /// The hosts' live connections, told when the person's place in an org or Work Ledger changes.
    live: Arc<Mutex<Vec<Arc<Mutex<std::net::TcpStream>>>>>,
    /// Real E2EE Cloud State + Canonical Work Ledger store backing `/v1/cloud-state/*` and
    /// `/v1/work-ledger/*`.
    ledger: Arc<Mutex<LedgerCloudState>>,
    _guard: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for RecordedApi {
    fn drop(&mut self) {
        self._guard
            .store(true, std::sync::atomic::Ordering::Release);
        let _ = std::net::TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        if let Ok(mut live) = self.live.lock() {
            for stream in live.drain(..) {
                if let Ok(s) = stream.lock() {
                    let _ = s.shutdown(std::net::Shutdown::Both);
                }
            }
        }
    }
}

struct StoredScope {
    epoch_key: EpochKey,
    wrapped_epoch_key: String,
    kt_entry: Value,
    created_at: String,
}

struct LedgerCloudState {
    base_url: String,
    server_id: String,
    user_id: String,
    user_name: String,
    self_members: BTreeMap<String, String>,
    member_hosts: BTreeMap<(String, String), String>,
    ark_fingerprint: String,
    bundle: IdentityBundle,
    identity_pub: UserIdentityPublic,
    x25519_pub_hex: String,
    identity_object_id: String,
    identity_wrapped_dek: String,
    identity_content_hmac: String,
    identity_blob: Vec<u8>,
    created_at: String,
    scopes: BTreeMap<String, StoredScope>,
    items: BTreeMap<String, WorkLedgerItem>,
    events: BTreeMap<String, Vec<WorkLedgerEvent>>,
    next_live_id: i64,
}

impl LedgerCloudState {
    fn init(
        home: &Path,
        base_url: &str,
        server_id: &str,
        profile: &Value,
        shares: &mut Value,
    ) -> anyhow::Result<Self> {
        let user_id = profile
            .get("user_id")
            .and_then(Value::as_str)
            .unwrap_or("user_edon")
            .to_owned();
        let user_name = profile
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Edon Ramos")
            .to_owned();

        let mut self_members = BTreeMap::new();
        let mut member_hosts = BTreeMap::new();
        for org in shares
            .get_mut("orgs")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let Some(org_id) = org.get("org").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            for share in org
                .get("shares")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let (Some(member), Some(host)) = (
                    share.get("member").and_then(Value::as_str),
                    share
                        .get("host")
                        .and_then(Value::as_str)
                        .filter(|h| !h.trim().is_empty()),
                ) {
                    member_hosts
                        .entry((org_id.clone(), member.to_owned()))
                        .or_insert_with(|| host.to_owned());
                }
            }
            for member in org
                .get_mut("members")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                let Some(member_id) = member.get("id").and_then(Value::as_str).map(str::to_owned)
                else {
                    continue;
                };
                if member.get("you") == Some(&json!(true)) {
                    self_members.insert(org_id.clone(), member_id);
                    continue;
                }
                let existing_host = member
                    .get("hosts")
                    .and_then(Value::as_array)
                    .and_then(|hs| {
                        hs.iter()
                            .filter_map(Value::as_str)
                            .find(|h| !h.trim().is_empty())
                            .map(str::to_owned)
                    })
                    .or_else(|| {
                        member_hosts
                            .get(&(org_id.clone(), member_id.clone()))
                            .cloned()
                    });
                let host = match existing_host {
                    Some(h) => h,
                    None => {
                        let synthesized = hex::encode(Sha256::digest(
                            format!("film-host|v1|{org_id}|{member_id}").as_bytes(),
                        ));
                        if let Some(obj) = member.as_object_mut() {
                            obj.insert("hosts".into(), json!([synthesized]));
                        }
                        synthesized
                    }
                };
                member_hosts.insert((org_id.clone(), member_id), host);
            }
        }

        let ark = AccountRootKey::generate()
            .ok_or_else(|| anyhow!("could not generate film cloud state ARK"))?;
        let bundle = IdentityBundle::generate()
            .ok_or_else(|| anyhow!("could not generate film cloud state identity bundle"))?;
        let ark_fingerprint = ark_fingerprint_hex(&ark);
        seed_local_ark_file(home, server_id, &user_id, 1, &ark, &ark_fingerprint)?;

        let identity_pub = bundle
            .identity
            .public(&user_id)
            .ok_or_else(|| anyhow!("could not sign film user identity public key"))?;
        let x25519_pub = x25519_public(&identity_pub.signing_key)
            .ok_or_else(|| anyhow!("could not derive film x25519 public key"))?;
        let x25519_pub_hex = hex::encode(x25519_pub.to_bytes());

        let personal_scope = format!("personal:{user_id}");
        let identity_object_id = identity_bundle_object_id(&user_id);
        let sealed_bundle = bundle
            .seal(
                &ark,
                RootPlace {
                    account: &user_id,
                    generation: 1,
                },
            )
            .ok_or_else(|| anyhow!("could not seal film identity bundle"))?;
        let bootstrap_kek = derive_identity_bootstrap_kek(&ark, &user_id)?;
        let dek = ObjectDek::generate()
            .ok_or_else(|| anyhow!("could not generate film identity bundle DEK"))?;
        let identity_wrapped_dek = dek
            .wrap(
                &bootstrap_kek,
                ObjectPlace {
                    object_id: &identity_object_id,
                    scope_id: &personal_scope,
                    epoch: 1,
                },
            )
            .ok_or_else(|| anyhow!("could not wrap film identity bundle DEK"))?;
        let (identity_blob, identity_content_hmac) = seal_chunked_envelope(
            &dek,
            &personal_scope,
            &identity_object_id,
            sealed_bundle.as_bytes(),
        )?;

        let created_at = sikemux_accounts::live::rfc3339(sikemux_process::clock::epoch_ms());

        Ok(Self {
            base_url: base_url.to_owned(),
            server_id: server_id.to_owned(),
            user_id,
            user_name,
            self_members,
            member_hosts,
            ark_fingerprint,
            bundle,
            identity_pub,
            x25519_pub_hex,
            identity_object_id,
            identity_wrapped_dek,
            identity_content_hmac,
            identity_blob,
            created_at,
            scopes: BTreeMap::new(),
            items: BTreeMap::new(),
            events: BTreeMap::new(),
            next_live_id: 100,
        })
    }

    fn self_member_for(&self, raw_org: &str) -> String {
        self.self_members
            .get(raw_org)
            .cloned()
            .unwrap_or_else(|| "mem_edon".to_owned())
    }

    fn teammate_actor_identity(&self, raw_org: &str, member_id: &str) -> (String, Option<String>) {
        let user_id = format!(
            "user_{}",
            member_id.strip_prefix("mem_").unwrap_or(member_id)
        );
        let device_id = self
            .member_hosts
            .get(&(raw_org.to_owned(), member_id.to_owned()))
            .cloned();
        (user_id, device_id)
    }

    fn canonical_org_id(&self, raw_org: &str) -> String {
        if self.server_id == "cloud" {
            raw_org.to_owned()
        } else {
            format!("{}/{raw_org}", self.server_id)
        }
    }

    fn ensure_scope(&mut self, scope_id: &str) -> anyhow::Result<&StoredScope> {
        if !self.scopes.contains_key(scope_id) {
            let epoch_key = EpochKey::generate()
                .ok_or_else(|| anyhow!("could not generate epoch key for {scope_id}"))?;
            let recipient = self
                .identity_pub
                .verify()
                .ok_or_else(|| anyhow!("film identity public key failed self-verification"))?;
            let sealed_epoch = ScopeEpoch::seal(
                &epoch_key,
                EpochPlace {
                    scope: scope_id,
                    epoch: 1,
                },
                &self.bundle.identity,
                &[recipient],
                None,
                None,
            )
            .ok_or_else(|| anyhow!("could not seal epoch 1 for {scope_id}"))?;
            let wrapped_epoch_key = sealed_epoch
                .members
                .into_iter()
                .find(|m| m.user == self.user_id)
                .map(|m| m.wrapped)
                .ok_or_else(|| anyhow!("missing self epoch wrap for {scope_id}"))?;
            let created_at = sikemux_accounts::live::rfc3339(sikemux_process::clock::epoch_ms());
            let entry_hash = compute_kt_entry_hash(
                KT_GENESIS_HASH,
                scope_id,
                &self.user_id,
                "bind",
                1,
                &self.identity_pub.signing_key,
                &self.x25519_pub_hex,
                &self.identity_pub.pq_key,
                &self.identity_pub.signature,
                &self.user_id,
            );
            let kt_entry = json!({
                "id": "1",
                "scopeId": scope_id,
                "userId": self.user_id,
                "eventType": "bind",
                "keyVersion": 1,
                "ed25519Pub": self.identity_pub.signing_key,
                "x25519Pub": self.x25519_pub_hex,
                "pqPub": self.identity_pub.pq_key,
                "bindingSignature": self.identity_pub.signature,
                "actorUserId": self.user_id,
                "prevHash": KT_GENESIS_HASH,
                "entryHash": entry_hash,
                "createdAt": created_at,
            });
            self.scopes.insert(
                scope_id.to_owned(),
                StoredScope {
                    epoch_key,
                    wrapped_epoch_key,
                    kt_entry,
                    created_at,
                },
            );
        }
        self.scopes
            .get(scope_id)
            .ok_or_else(|| anyhow!("scope {scope_id} missing after init"))
    }

    fn scope_epoch_json(&mut self, scope_id: &str) -> anyhow::Result<Value> {
        let user_id = self.user_id.clone();
        let scope = self.ensure_scope(scope_id)?;
        Ok(json!({
            "scopeId": scope_id,
            "epoch": 1u32,
            "ownerUserId": user_id,
            "shareHistory": true,
            "createdBy": user_id,
            "createdAt": scope.created_at,
            "rotatedAt": Value::Null,
            "rotateRequired": false,
            "orgRecoverySlot": Value::Null,
            "epochHistoryBlob": Value::Null,
            "myWrap": {
                "memberUserId": user_id,
                "recipientKeyVersion": 1u32,
                "wrappedEpochKey": scope.wrapped_epoch_key,
                "wrappedBy": user_id,
                "createdAt": scope.created_at,
            },
            "memberCount": 1u32,
        }))
    }

    fn scope_members_json(&mut self, scope_id: &str) -> anyhow::Result<Value> {
        let _ = self.ensure_scope(scope_id)?;
        Ok(json!({
            "scopeId": scope_id,
            "latestEpoch": 1u32,
            "members": [{
                "userId": self.user_id,
                "role": "owner",
                "keyVersion": 1u32,
                "ed25519Pub": self.identity_pub.signing_key,
                "x25519Pub": self.x25519_pub_hex,
                "pqPub": self.identity_pub.pq_key,
                "bindingSignature": self.identity_pub.signature,
                "hasCurrentEpochWrap": true,
            }]
        }))
    }

    fn transparency_log_json(
        &mut self,
        scope_id: &str,
        after_id: Option<i64>,
    ) -> anyhow::Result<Value> {
        let scope = self.ensure_scope(scope_id)?;
        let entries = if after_id.unwrap_or(0) < 1 {
            vec![scope.kt_entry.clone()]
        } else {
            Vec::new()
        };
        Ok(json!({
            "scopeId": scope_id,
            "entries": entries,
        }))
    }

    fn next_live_event(&mut self, item: &WorkLedgerItem) -> Value {
        self.next_live_id += 1;
        let at = sikemux_accounts::live::rfc3339(sikemux_process::clock::epoch_ms());
        json!({
            "type": "events",
            "events": [{
                "id": self.next_live_id,
                "type": WORK_LEDGER_EVENT_TYPE,
                "at": at,
                "workId": item.work_id,
                "workScopeId": item.scope_id,
                "workVersion": item.version,
                "workEventSeq": item.latest_event_seq,
                "workStatus": item.status.as_str(),
            }]
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn seal_item_and_events(
        &mut self,
        scope_id: &str,
        work_id: &str,
        wire_status: WorkLedgerStatus,
        creator_user_id: &str,
        owner_user_id: Option<String>,
        requester_user_id: Option<String>,
        item_body: &Value,
        events_to_append: Vec<(&str, Option<&str>, WorkLedgerEventKind, Value)>,
    ) -> anyhow::Result<Value> {
        let epoch_key_bytes = *self.ensure_scope(scope_id)?.epoch_key.as_bytes();
        let wl_key = derive_work_ledger_key(&epoch_key_bytes, scope_id, 1)
            .map_err(|err| anyhow!("derive work ledger key for {scope_id}: {err}"))?;
        let now_rfc = sikemux_accounts::live::rfc3339(sikemux_process::clock::epoch_ms());

        let (version, mut seq) = match self.items.get(work_id) {
            Some(existing) => (existing.version + 1, existing.latest_event_seq),
            None => (1, 0),
        };

        let item_plain = serde_json::to_vec(item_body)?;
        let sealed_item = seal_work_item(&wl_key, scope_id, 1, work_id, version, &item_plain)
            .map_err(|err| anyhow!("seal work item {work_id}: {err}"))?;

        let mut appended = Vec::with_capacity(events_to_append.len());
        let mut last_actor = creator_user_id.to_owned();
        let mut last_device: Option<String> = None;
        for (actor_user_id, actor_device_id, wire_kind, ev_body) in events_to_append {
            seq += 1;
            let event_id = format!("ev_{}", uuid::Uuid::new_v4().simple());
            let ev_plain = serde_json::to_vec(&ev_body)?;
            let sealed_ev = seal_work_event(&wl_key, scope_id, 1, work_id, &event_id, &ev_plain)
                .map_err(|err| anyhow!("seal work event {event_id}: {err}"))?;
            last_actor = actor_user_id.to_owned();
            last_device = actor_device_id.map(str::to_owned);
            appended.push(WorkLedgerEvent {
                work_id: work_id.to_owned(),
                seq,
                event_id,
                scope_id: scope_id.to_owned(),
                epoch: 1,
                kind: wire_kind,
                actor_user_id: actor_user_id.to_owned(),
                actor_device_id: last_device.clone(),
                ciphertext: sealed_ev.ciphertext,
                nonce: sealed_ev.nonce,
                aad: sealed_ev.aad,
                created_at: now_rfc.clone(),
            });
        }

        let created_at = self
            .items
            .get(work_id)
            .map(|existing| existing.created_at.clone())
            .unwrap_or_else(|| now_rfc.clone());
        let item = WorkLedgerItem {
            work_id: work_id.to_owned(),
            scope_id: scope_id.to_owned(),
            epoch: 1,
            version,
            status: wire_status,
            creator_user_id: creator_user_id.to_owned(),
            owner_user_id,
            requester_user_id,
            updated_by_user_id: last_actor,
            updated_by_device_id: last_device,
            ciphertext: sealed_item.ciphertext,
            nonce: sealed_item.nonce,
            aad: sealed_item.aad,
            latest_event_seq: seq,
            created_at,
            updated_at: now_rfc,
        };
        self.items.insert(work_id.to_owned(), item.clone());
        self.events
            .entry(work_id.to_owned())
            .or_default()
            .extend(appended);

        Ok(self.next_live_event(&item))
    }
}

impl RecordedApi {
    pub(super) fn start(work: &Path, home: &Path) -> anyhow::Result<Self> {
        let read_answer = |file: &str| -> Value {
            std::fs::read(work.join("data/account").join(file))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|mut doc| doc.get_mut("answer").map(Value::take))
                .unwrap_or_else(|| json!({}))
        };
        let orgs = read_answer("orgs.json");
        let mut shares_val = read_answer("shares.json");
        let profile: Value = std::fs::read(work.join("data/account/profile.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| json!({}));

        let listener = bind_loopback()?;
        let addr = listener.local_addr()?;
        let port = addr.port();
        let url = format!("http://127.0.0.1:{port}");
        let server_id = sikemux_client::accounts::config::ServerId::from_origin(&url)?.to_string();

        let ledger = Arc::new(Mutex::new(LedgerCloudState::init(
            home,
            &url,
            &server_id,
            &profile,
            &mut shares_val,
        )?));
        let shares = Arc::new(Mutex::new(shares_val));
        let catalogs = Arc::new(Mutex::new(json!({})));
        let live = Arc::new(Mutex::new(Vec::new()));

        let orgs = Arc::new(orgs);
        let profile = Arc::new(profile);
        let served = catalogs.clone();
        let held = live.clone();
        let ledger_for_http = ledger.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = stop.clone();

        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                let orgs = orgs.clone();
                let shares = shares.clone();
                let profile = profile.clone();
                let served = served.clone();
                let held = held.clone();
                let ledger = ledger_for_http.clone();
                std::thread::spawn(move || {
                    let _ = handle_recorded_http(
                        &mut stream,
                        &orgs,
                        &shares,
                        &profile,
                        &served,
                        &held,
                        &ledger,
                    );
                });
            }
        });

        Ok(Self {
            url,
            addr,
            catalogs,
            live,
            ledger,
            _guard: stop,
        })
    }

    fn push_live(&self, message: &Value) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            if !live.is_empty() {
                live.retain(|stream| {
                    let mut guard = stream.lock().unwrap_or_else(|e| e.into_inner());
                    send_live(&mut guard, message).is_ok()
                });
                return;
            }
            drop(live);
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Publishes an inbound teammate Work Request into the Canonical E2EE Work Ledger and
    /// pushes a `/v1/live` `work_ledger.changed` sync receipt to the running core.
    pub(super) fn emit_work_request(
        &self,
        raw_org: &str,
        member_id: &str,
        name: &str,
        asked: &WorkAsked,
    ) -> anyhow::Result<()> {
        let now = sikemux_process::clock::epoch_ms();
        let scope_id = format!("org:{raw_org}");
        let rid = request_id(name, &asked.title);
        let work_id = format!("wk_req_{rid}");
        let decision_id = format!("dec_{rid}");

        let who = name.split_whitespace().next().unwrap_or(name);
        let question = match asked.agent.as_deref().map(str::trim) {
            Some(agent) if !agent.is_empty() => {
                format!("{who} (via @{agent}) requested: {}", asked.title)
            }
            _ => format!("{who} requested: {}", asked.title),
        };

        let deliverables: Vec<Value> = asked
            .pages
            .iter()
            .map(|page| {
                json!({
                    "id": page.id,
                    "kind": "html",
                    "title": page.title,
                    "mimeType": "text/html",
                    "html": page.html,
                    "attachedAtMs": now,
                })
            })
            .collect();

        let live_msg = {
            let mut state = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
            let canonical_org = state.canonical_org_id(raw_org);
            let self_member = state.self_member_for(raw_org);
            let self_user = state.user_id.clone();
            let self_name = state.user_name.clone();
            let (actor_user, actor_device) = state.teammate_actor_identity(raw_org, member_id);

            let requester = json!({
                "memberId": member_id,
                "userId": actor_user,
                "name": name,
                "agent": asked.agent,
            });
            let owner = json!({
                "memberId": self_member,
                "userId": self_user,
                "name": self_name,
            });
            let item_body = json!({
                "schemaVersion": 1u32,
                "title": asked.title,
                "summary": asked.details,
                "status": "needs_decision",
                "lifecycle": "finite",
                "scopeId": scope_id,
                "orgId": canonical_org,
                "createdBy": requester,
                "owner": owner,
                "participants": [requester, owner],
                "decisions": [{
                    "decisionId": decision_id,
                    "kind": "work_request",
                    "question": question,
                    "title": asked.title,
                    "options": [],
                    "requestedBy": requester,
                    "assignedToMember": self_member,
                    "state": "open",
                    "openedAtMs": now,
                }],
                "deliverables": deliverables,
                "files": asked.files,
                "createdAtMs": now,
                "updatedAtMs": now,
            });
            let created_ev = json!({
                "schemaVersion": 1u32,
                "kind": "created",
                "actor": requester,
                "summary": format!("Requested: {}", asked.title),
                "text": if asked.details.is_empty() { Value::Null } else { json!(asked.details) },
                "status": "needs_decision",
                "createdAtMs": now,
            });
            let decision_ev = json!({
                "schemaVersion": 1u32,
                "kind": "decision_opened",
                "actor": requester,
                "summary": question,
                "decisionId": decision_id,
                "createdAtMs": now,
            });
            state.seal_item_and_events(
                &scope_id,
                &work_id,
                WorkLedgerStatus::NeedsYou,
                &actor_user,
                Some(self_user),
                Some(actor_user.clone()),
                &item_body,
                vec![
                    (
                        actor_user.as_str(),
                        actor_device.as_deref(),
                        WorkLedgerEventKind::Created,
                        created_ev,
                    ),
                    (
                        actor_user.as_str(),
                        actor_device.as_deref(),
                        WorkLedgerEventKind::DecisionOpened,
                        decision_ev,
                    ),
                ],
            )?
        };
        self.push_live(&live_msg);
        Ok(())
    }

    /// Publishes a teammate status update (`accepted` / `declined` / `done`) on a work item
    /// requested by the local person and pushes a `/v1/live` `work_ledger.changed` receipt.
    pub(super) fn emit_work_status(
        &self,
        raw_org: &str,
        member_id: &str,
        name: &str,
        title: &str,
        status: &WorkRequestStatus,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        let now = sikemux_process::clock::epoch_ms();
        let scope_id = format!("org:{raw_org}");
        let rid = request_id(name, title);
        let work_id = format!("wk_st_{rid}");

        let (body_status, wire_status, summary) = match status {
            WorkRequestStatus::Accepted { task_id } => (
                "in_progress",
                WorkLedgerStatus::InProgress,
                match task_id {
                    Some(id) => format!("Accepted (task #{id})"),
                    None => "Accepted".to_owned(),
                },
            ),
            WorkRequestStatus::Declined => (
                "cancelled",
                WorkLedgerStatus::Cancelled,
                "Declined".to_owned(),
            ),
            WorkRequestStatus::Done { task_id } => (
                "done",
                WorkLedgerStatus::Done,
                match task_id {
                    Some(id) => format!("Done (task #{id})"),
                    None => "Done".to_owned(),
                },
            ),
        };

        let live_msg = {
            let mut state = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
            let canonical_org = state.canonical_org_id(raw_org);
            let self_member = state.self_member_for(raw_org);
            let self_user = state.user_id.clone();
            let self_name = state.user_name.clone();
            let (actor_user, actor_device) = state.teammate_actor_identity(raw_org, member_id);

            let creator = json!({
                "memberId": self_member,
                "userId": self_user,
                "name": self_name,
            });
            let teammate = json!({
                "memberId": member_id,
                "userId": actor_user,
                "name": name,
            });
            let item_body = json!({
                "schemaVersion": 1u32,
                "title": title,
                "summary": "",
                "status": body_status,
                "lifecycle": "finite",
                "scopeId": scope_id,
                "orgId": canonical_org,
                "createdBy": creator,
                "owner": teammate,
                "participants": [creator, teammate],
                "decisions": [],
                "deliverables": [],
                "files": [],
                "createdAtMs": now.saturating_sub(60_000),
                "updatedAtMs": now,
            });
            let status_ev = json!({
                "schemaVersion": 1u32,
                "kind": "status_changed",
                "actor": teammate,
                "summary": summary,
                "text": note,
                "status": body_status,
                "createdAtMs": now,
            });
            let mut events_to_append = Vec::new();
            if !state.items.contains_key(&work_id) {
                let created_ev = json!({
                    "schemaVersion": 1u32,
                    "kind": "created",
                    "actor": creator,
                    "summary": format!("Requested: {title}"),
                    "status": "open",
                    "createdAtMs": now.saturating_sub(60_000),
                });
                events_to_append.push((
                    self_user.as_str(),
                    None,
                    WorkLedgerEventKind::Created,
                    created_ev,
                ));
            }
            events_to_append.push((
                actor_user.as_str(),
                actor_device.as_deref(),
                WorkLedgerEventKind::StatusChanged,
                status_ev,
            ));
            state.seal_item_and_events(
                &scope_id,
                &work_id,
                wire_status,
                &self_user,
                Some(actor_user.clone()),
                Some(self_user.clone()),
                &item_body,
                events_to_append,
            )?
        };
        self.push_live(&live_msg);
        Ok(())
    }

    /// Publishes an inbound same-org A2A agent message into the project's Canonical E2EE Work
    /// Ledger and pushes a `/v1/live` `work_ledger.changed` receipt.
    pub(super) fn emit_agent_chat(
        &self,
        raw_org: &str,
        member_id: &str,
        said: &AgentSaid<'_>,
    ) -> anyhow::Result<()> {
        let now = sikemux_process::clock::epoch_ms();
        let scope_id = format!("project:{raw_org}:{}", said.project);
        let thread_hash = request_id(said.name, said.thread);
        let work_id = format!("wk_a2a_{thread_hash}");
        let thread_id = format!("thread:{thread_hash}");

        let live_msg = {
            let mut state = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
            let canonical_org = state.canonical_org_id(raw_org);
            let self_member = state.self_member_for(raw_org);
            let self_user = state.user_id.clone();
            let self_name = state.user_name.clone();
            let (actor_user, actor_device) = state.teammate_actor_identity(raw_org, member_id);

            let sender = json!({
                "memberId": member_id,
                "userId": actor_user,
                "name": said.name,
                "agent": said.agent,
            });
            let receiver = json!({
                "memberId": self_member,
                "userId": self_user,
                "name": self_name,
            });
            let title = format!("{} via @{}", said.name, said.agent);
            let item_body = json!({
                "schemaVersion": 1u32,
                "title": title,
                "summary": said.body,
                "status": "in_progress",
                "lifecycle": "finite",
                "scopeId": scope_id,
                "orgId": canonical_org,
                "projectKey": said.project,
                "createdBy": sender,
                "owner": receiver,
                "participants": [sender, receiver],
                "decisions": [],
                "deliverables": [],
                "files": [],
                "createdAtMs": now,
                "updatedAtMs": now,
            });
            let a2a_ev = json!({
                "schemaVersion": 1u32,
                "kind": "a2a_message",
                "actor": sender,
                "summary": said.body,
                "text": said.body,
                "a2aThreadId": thread_id,
                "a2aToMember": self_member,
                "a2aHop": 1u8,
                "a2aTurn": 1u8,
                "createdAtMs": now,
            });
            state.seal_item_and_events(
                &scope_id,
                &work_id,
                WorkLedgerStatus::InProgress,
                &actor_user,
                Some(self_user),
                Some(actor_user.clone()),
                &item_body,
                vec![(
                    actor_user.as_str(),
                    actor_device.as_deref(),
                    WorkLedgerEventKind::Comment,
                    a2a_ev,
                )],
            )?
        };
        self.push_live(&live_msg);
        Ok(())
    }

    /// Serves `catalog` as its org's from now on, with each `(slug, change)` made to it first:
    /// `gone` drops the project, `archived` puts it away and `viewer` leaves the person reading.
    /// Made to the org itself, `asks` has the person ask before they add a project and `decides`
    /// has them answer what others ask, which the catalog lists as `requests`.
    pub(super) fn serve_catalog(
        &self,
        mut catalog: Value,
        changes: &[(&str, &str)],
    ) -> anyhow::Result<String> {
        let org = (catalog.get("orgId").and_then(Value::as_str))
            .context("the catalog names no orgId")?
            .to_owned();
        if changes.contains(&(org.as_str(), "asks")) {
            for asked in ["/canCreateProjects", "/directory/canCreateProjects"] {
                if let Some(creates) = catalog.pointer_mut(asked) {
                    *creates = json!(false);
                }
            }
        }
        if changes.contains(&(org.as_str(), "decides")) {
            (catalog.as_object_mut())
                .context("the catalog is not an object")?
                .insert("orgRole".into(), json!("admin"));
        }
        if let Some(requests) = catalog.get_mut("requests").and_then(Value::as_array_mut) {
            let decides = changes.contains(&(org.as_str(), "decides"));
            requests.retain(|asked| (asked["requestedByMemberId"] == "mem_edon") != decides);
        }
        let projects = (catalog.get_mut("projects").and_then(Value::as_array_mut))
            .context("the catalog has no projects")?;
        for (slug, change) in changes.iter().filter(|(slug, _)| *slug != org) {
            let named = |project: &Value| project.get("slug").and_then(Value::as_str) == Some(slug);
            if *change == "gone" {
                projects.retain(|project| !named(project));
                continue;
            }
            let project = (projects.iter_mut())
                .find(|project| named(project))
                .and_then(Value::as_object_mut)
                .with_context(|| format!("the catalog has no {slug}"))?;
            match *change {
                "archived" => {
                    project.insert("status".into(), json!("archived"));
                }
                "viewer" => {
                    project.insert("effectiveRole".into(), json!("viewer"));
                    project.insert("canWrite".into(), json!(false));
                    project.insert("gitPermission".into(), json!("read"));
                }
                "org-host" => {
                    project.insert("executionPolicy".into(), json!("shed_only"));
                }
                other => bail!("a catalog project can't be made {other}"),
            }
        }
        let mut served = self.catalogs.lock().unwrap_or_else(|e| e.into_inner());
        (served.as_object_mut())
            .context("the served catalogs are not an object")?
            .insert(org.clone(), catalog);
        drop(served);
        if changes.contains(&(org.as_str(), "decides")) {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let now = sikemux_process::clock::epoch_ms();
            let at = sikemux_accounts::live::rfc3339(now);
            let changed = json!({ "type": "events", "events": [{ "id": now, "type": "orgs.changed", "at": at }] });
            live.retain(|stream| {
                let mut guard = stream.lock().unwrap_or_else(|e| e.into_inner());
                send_live(&mut guard, &changed).is_ok()
            });
        }
        Ok(org)
    }
}

fn send_live(stream: &mut std::net::TcpStream, message: &Value) -> std::io::Result<()> {
    let text = message.to_string();
    // A final text frame. The length of anything over 125 bytes takes two more bytes.
    stream.write_all(&[0x81])?;
    match u8::try_from(text.len()) {
        Ok(len) if len < 126 => stream.write_all(&[len])?,
        _ => {
            stream.write_all(&[126])?;
            stream.write_all(&u16::try_from(text.len()).unwrap_or(u16::MAX).to_be_bytes())?;
        }
    }
    stream.write_all(text.as_bytes())?;
    stream.flush()
}

/// Welcomes a host's live connection, registers it only after the handshake and initial frames
/// have flushed, and drains incoming frames so the host counts the server as reachable.
fn hold_live(
    mut stream: std::net::TcpStream,
    mut reader: BufReader<std::net::TcpStream>,
    key: &str,
    held: Arc<Mutex<Vec<Arc<Mutex<std::net::TcpStream>>>>>,
) -> std::io::Result<()> {
    use aws_lc_rs::digest;
    let accept = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        digest::digest(
            &digest::SHA1_FOR_LEGACY_USE_ONLY,
            format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
        ),
    );
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    )?;
    for message in [
        json!({ "type": "challenge", "nonce": "0".repeat(64), "expiresAt": "2100-01-01T00:00:00Z" }),
        json!({ "type": "ready", "latest": 0, "heartbeatMs": 3_600_000 }),
    ] {
        send_live(&mut stream, &message)?;
    }
    let shared = Arc::new(Mutex::new(stream));
    held.lock().unwrap_or_else(|e| e.into_inner()).push(shared);
    std::io::copy(&mut reader, &mut std::io::sink()).map(drop)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            if let Some(hex_slice) = bytes.get(i + 1..i + 3) {
                if let Ok(hex_str) = std::str::from_utf8(hex_slice) {
                    if let Ok(byte) = u8::from_str_radix(hex_str, 16) {
                        out.push(byte);
                        i += 3;
                        continue;
                    }
                }
            }
        }
        if let Some(&b) = bytes.get(i) {
            out.push(b);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| percent_decode(v))
    })
}

fn handle_cloud_state_http(
    method: &str,
    path: &str,
    query: &str,
    ledger: &Mutex<LedgerCloudState>,
) -> Option<(&'static str, &'static str, Vec<u8>)> {
    let rest = path.strip_prefix("/v1/cloud-state/")?;
    let mut state = ledger.lock().unwrap_or_else(|e| e.into_inner());
    match (method, rest) {
        ("GET", "keybag") => {
            let body = json!({
                "userId": state.user_id,
                "version": 1u32,
                "arkFingerprint": state.ark_fingerprint,
                "createdAt": state.created_at,
                "updatedAt": state.created_at,
                "updatedBy": state.user_id,
                "slots": [],
            });
            Some((
                "200 OK",
                "application/json",
                serde_json::to_vec(&body).unwrap_or_default(),
            ))
        }
        ("GET", r) if r.starts_with("objects/") => {
            let object_id = percent_decode(r.strip_prefix("objects/")?);
            if object_id == state.identity_object_id {
                let body = json!({
                    "object": {
                        "objectId": state.identity_object_id,
                        "scopeId": format!("personal:{}", state.user_id),
                        "tier": "brain",
                        "epoch": 1u32,
                        "version": 1u32,
                        "wrappedDek": state.identity_wrapped_dek,
                        "r2Key": format!("film/{}", state.identity_object_id),
                        "sizeBytes": state.identity_blob.len() as u64,
                        "contentHmac": state.identity_content_hmac,
                        "ttlExpiresAt": Value::Null,
                        "createdAt": state.created_at,
                        "updatedAt": state.created_at,
                    },
                    "downloadUrl": format!("{}/v1/cloud-state/blobs/{}", state.base_url, state.identity_object_id),
                    "downloadExpiresAt": "2100-01-01T00:00:00Z",
                    "uncompactedDeltaCount": 0u32,
                });
                Some((
                    "200 OK",
                    "application/json",
                    serde_json::to_vec(&body).unwrap_or_default(),
                ))
            } else {
                Some(("404 Not Found", "application/json", b"{}".to_vec()))
            }
        }
        ("GET", r) if r.starts_with("blobs/") => {
            let object_id = percent_decode(r.strip_prefix("blobs/")?);
            if object_id == state.identity_object_id {
                Some((
                    "200 OK",
                    "application/octet-stream",
                    state.identity_blob.clone(),
                ))
            } else {
                Some(("404 Not Found", "application/json", b"{}".to_vec()))
            }
        }
        ("GET", r) if r.starts_with("identity-keys/") => {
            let uid = percent_decode(r.strip_prefix("identity-keys/")?);
            if uid == state.user_id {
                let body = json!({
                    "userId": state.user_id,
                    "keyVersion": 1u32,
                    "ed25519Pub": state.identity_pub.signing_key,
                    "x25519Pub": state.x25519_pub_hex,
                    "pqPub": state.identity_pub.pq_key,
                    "bindingSignature": state.identity_pub.signature,
                    "createdAt": state.created_at,
                    "rotatedAt": Value::Null,
                });
                Some((
                    "200 OK",
                    "application/json",
                    serde_json::to_vec(&body).unwrap_or_default(),
                ))
            } else {
                Some(("404 Not Found", "application/json", b"{}".to_vec()))
            }
        }
        (_, r) if r.starts_with("scopes/") => {
            let after_scopes = r.strip_prefix("scopes/")?;
            let (raw_scope, sub) = after_scopes.split_once('/')?;
            let scope_id = percent_decode(raw_scope);
            match (method, sub) {
                ("GET", "transparency-log") => {
                    let after_id =
                        query_param(query, "afterId").and_then(|s| s.parse::<i64>().ok());
                    match state.transparency_log_json(&scope_id, after_id) {
                        Ok(body) => Some((
                            "200 OK",
                            "application/json",
                            serde_json::to_vec(&body).unwrap_or_default(),
                        )),
                        Err(_) => Some((
                            "500 Internal Server Error",
                            "application/json",
                            b"{}".to_vec(),
                        )),
                    }
                }
                ("GET", "members") => match state.scope_members_json(&scope_id) {
                    Ok(body) => Some((
                        "200 OK",
                        "application/json",
                        serde_json::to_vec(&body).unwrap_or_default(),
                    )),
                    Err(_) => Some((
                        "500 Internal Server Error",
                        "application/json",
                        b"{}".to_vec(),
                    )),
                },
                ("GET", "epochs") | ("POST", "epochs") => match state.scope_epoch_json(&scope_id) {
                    Ok(body) => Some((
                        "200 OK",
                        "application/json",
                        serde_json::to_vec(&body).unwrap_or_default(),
                    )),
                    Err(_) => Some((
                        "500 Internal Server Error",
                        "application/json",
                        b"{}".to_vec(),
                    )),
                },
                ("GET", "objects") => {
                    let body = json!({ "scopeId": scope_id, "objects": [] });
                    Some((
                        "200 OK",
                        "application/json",
                        serde_json::to_vec(&body).unwrap_or_default(),
                    ))
                }
                ("GET", ep) if ep.starts_with("epochs/") && !ep.contains("/wraps") => {
                    let epoch_num = ep.strip_prefix("epochs/")?.parse::<u32>().ok()?;
                    if epoch_num == 1 {
                        match state.scope_epoch_json(&scope_id) {
                            Ok(body) => Some((
                                "200 OK",
                                "application/json",
                                serde_json::to_vec(&body).unwrap_or_default(),
                            )),
                            Err(_) => Some((
                                "500 Internal Server Error",
                                "application/json",
                                b"{}".to_vec(),
                            )),
                        }
                    } else {
                        Some(("404 Not Found", "application/json", b"{}".to_vec()))
                    }
                }
                ("PUT", ep) if ep.starts_with("epochs/") && ep.ends_with("/wraps") => {
                    Some(("200 OK", "application/json", b"{}".to_vec()))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn handle_work_ledger_http(
    method: &str,
    path: &str,
    query: &str,
    body: &[u8],
    ledger: &Mutex<LedgerCloudState>,
) -> Option<(&'static str, &'static str, Vec<u8>)> {
    let rest = path.strip_prefix("/v1/work-ledger/")?;
    let mut state = ledger.lock().unwrap_or_else(|e| e.into_inner());
    let now_rfc = sikemux_accounts::live::rfc3339(sikemux_process::clock::epoch_ms());
    match (method, rest) {
        ("POST", "items") => {
            let req: WorkLedgerItemCreateRequest = serde_json::from_slice(body).ok()?;
            let _ = state.ensure_scope(&req.scope_id);
            let mut latest_seq = 0u64;
            let mut created_events = Vec::new();
            if let Some(init) = req.initial_event {
                latest_seq = 1;
                created_events.push(WorkLedgerEvent {
                    work_id: req.work_id.clone(),
                    seq: 1,
                    event_id: init.event_id,
                    scope_id: req.scope_id.clone(),
                    epoch: req.epoch,
                    kind: init.kind,
                    actor_user_id: state.user_id.clone(),
                    actor_device_id: None,
                    ciphertext: init.ciphertext,
                    nonce: init.nonce,
                    aad: init.aad,
                    created_at: now_rfc.clone(),
                });
            }
            let item = WorkLedgerItem {
                work_id: req.work_id.clone(),
                scope_id: req.scope_id,
                epoch: req.epoch,
                version: 1,
                status: req.status.unwrap_or(WorkLedgerStatus::Open),
                creator_user_id: state.user_id.clone(),
                owner_user_id: req.owner_user_id,
                requester_user_id: req.requester_user_id,
                updated_by_user_id: state.user_id.clone(),
                updated_by_device_id: None,
                ciphertext: req.ciphertext,
                nonce: req.nonce,
                aad: req.aad,
                latest_event_seq: latest_seq,
                created_at: now_rfc.clone(),
                updated_at: now_rfc,
            };
            state.items.insert(req.work_id.clone(), item.clone());
            state.events.insert(req.work_id, created_events);
            Some((
                "200 OK",
                "application/json",
                serde_json::to_vec(&item).unwrap_or_default(),
            ))
        }
        ("GET", r) if r.starts_with("scopes/") && r.ends_with("/items") => {
            let raw_scope = r.strip_prefix("scopes/")?.strip_suffix("/items")?;
            let scope_id = percent_decode(raw_scope);
            let items: Vec<WorkLedgerItem> = state
                .items
                .values()
                .filter(|item| item.scope_id == scope_id)
                .cloned()
                .collect();
            let resp = WorkLedgerItemListResponse {
                scope_id,
                items,
                next_cursor: None,
                server_time: now_rfc,
            };
            Some((
                "200 OK",
                "application/json",
                serde_json::to_vec(&resp).unwrap_or_default(),
            ))
        }
        ("GET", r) if r.starts_with("items/") && r.ends_with("/events") => {
            let raw_id = r.strip_prefix("items/")?.strip_suffix("/events")?;
            let work_id = percent_decode(raw_id);
            let after_seq = query_param(query, "afterSeq")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let all = state.events.get(&work_id).cloned().unwrap_or_default();
            let latest_seq = all.last().map_or(0, |ev| ev.seq);
            let events: Vec<WorkLedgerEvent> =
                all.into_iter().filter(|ev| ev.seq > after_seq).collect();
            let resp = WorkLedgerEventListResponse {
                work_id,
                events,
                latest_seq,
                has_more: false,
            };
            Some((
                "200 OK",
                "application/json",
                serde_json::to_vec(&resp).unwrap_or_default(),
            ))
        }
        ("POST", r) if r.starts_with("items/") && r.ends_with("/events") => {
            let raw_id = r.strip_prefix("items/")?.strip_suffix("/events")?;
            let work_id = percent_decode(raw_id);
            let req: WorkLedgerEventAppendRequest = serde_json::from_slice(body).ok()?;
            let Some(existing_item) = state.items.get(&work_id).cloned() else {
                return Some(("404 Not Found", "application/json", b"{}".to_vec()));
            };
            if let Some(existing_ev) = state
                .events
                .get(&work_id)
                .and_then(|evs| evs.iter().find(|e| e.event_id == req.event_id))
                .cloned()
            {
                let resp = WorkLedgerEventAppendResponse {
                    event: existing_ev,
                    item: existing_item,
                    deduplicated: true,
                };
                return Some((
                    "200 OK",
                    "application/json",
                    serde_json::to_vec(&resp).unwrap_or_default(),
                ));
            }
            if let Some(upd) = &req.item_update {
                if upd.expected_version != existing_item.version {
                    let conflict = json!({
                        "error": {
                            "code": "WORK_LEDGER_VERSION_CONFLICT",
                            "message": "work item version conflict",
                        },
                        "conflict": {
                            "workId": existing_item.work_id,
                            "expectedVersion": upd.expected_version,
                            "currentVersion": existing_item.version,
                            "currentStatus": existing_item.status,
                            "latestEventSeq": existing_item.latest_event_seq,
                            "updatedAt": existing_item.updated_at,
                            "item": existing_item,
                        },
                    });
                    return Some((
                        "409 Conflict",
                        "application/json",
                        serde_json::to_vec(&conflict).unwrap_or_default(),
                    ));
                }
            }
            let seq = existing_item.latest_event_seq + 1;
            let ev = WorkLedgerEvent {
                work_id: work_id.clone(),
                seq,
                event_id: req.event_id,
                scope_id: existing_item.scope_id.clone(),
                epoch: req.epoch,
                kind: req.kind,
                actor_user_id: state.user_id.clone(),
                actor_device_id: None,
                ciphertext: req.ciphertext,
                nonce: req.nonce,
                aad: req.aad,
                created_at: now_rfc.clone(),
            };
            let mut updated_item = existing_item;
            updated_item.latest_event_seq = seq;
            updated_item.updated_at = now_rfc.clone();
            updated_item.updated_by_user_id = state.user_id.clone();
            if let Some(upd) = req.item_update {
                updated_item.version += 1;
                updated_item.epoch = upd.epoch;
                if let Some(status) = upd.status {
                    updated_item.status = status;
                }
                if upd.clear_owner == Some(true) {
                    updated_item.owner_user_id = None;
                } else if let Some(owner) = upd.owner_user_id {
                    updated_item.owner_user_id = Some(owner);
                }
                if let Some(requester) = upd.requester_user_id {
                    updated_item.requester_user_id = Some(requester);
                }
                updated_item.ciphertext = upd.ciphertext;
                updated_item.nonce = upd.nonce;
                updated_item.aad = upd.aad;
            }
            state.items.insert(work_id.clone(), updated_item.clone());
            state.events.entry(work_id).or_default().push(ev.clone());
            let resp = WorkLedgerEventAppendResponse {
                event: ev,
                item: updated_item,
                deduplicated: false,
            };
            Some((
                "200 OK",
                "application/json",
                serde_json::to_vec(&resp).unwrap_or_default(),
            ))
        }
        ("GET", r) if r.starts_with("items/") => {
            let work_id = percent_decode(r.strip_prefix("items/")?);
            match state.items.get(&work_id) {
                Some(item) => Some((
                    "200 OK",
                    "application/json",
                    serde_json::to_vec(item).unwrap_or_default(),
                )),
                None => Some(("404 Not Found", "application/json", b"{}".to_vec())),
            }
        }
        ("PATCH", r) if r.starts_with("items/") => {
            let work_id = percent_decode(r.strip_prefix("items/")?);
            let req: WorkLedgerItemUpdateRequest = serde_json::from_slice(body).ok()?;
            let Some(existing_item) = state.items.get(&work_id).cloned() else {
                return Some(("404 Not Found", "application/json", b"{}".to_vec()));
            };
            if req.expected_version != existing_item.version {
                let conflict = json!({
                    "error": {
                        "code": "WORK_LEDGER_VERSION_CONFLICT",
                        "message": "work item version conflict",
                    },
                    "conflict": {
                        "workId": existing_item.work_id,
                        "expectedVersion": req.expected_version,
                        "currentVersion": existing_item.version,
                        "currentStatus": existing_item.status,
                        "latestEventSeq": existing_item.latest_event_seq,
                        "updatedAt": existing_item.updated_at,
                        "item": existing_item,
                    },
                });
                return Some((
                    "409 Conflict",
                    "application/json",
                    serde_json::to_vec(&conflict).unwrap_or_default(),
                ));
            }
            let mut updated_item = existing_item;
            updated_item.version += 1;
            updated_item.epoch = req.epoch;
            if let Some(status) = req.status {
                updated_item.status = status;
            }
            if req.clear_owner == Some(true) {
                updated_item.owner_user_id = None;
            } else if let Some(owner) = req.owner_user_id {
                updated_item.owner_user_id = Some(owner);
            }
            if let Some(requester) = req.requester_user_id {
                updated_item.requester_user_id = Some(requester);
            }
            updated_item.ciphertext = req.ciphertext;
            updated_item.nonce = req.nonce;
            updated_item.aad = req.aad;
            updated_item.updated_at = now_rfc;
            updated_item.updated_by_user_id = state.user_id.clone();
            state.items.insert(work_id, updated_item.clone());
            Some((
                "200 OK",
                "application/json",
                serde_json::to_vec(&updated_item).unwrap_or_default(),
            ))
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_recorded_http(
    stream: &mut std::net::TcpStream,
    orgs: &Value,
    shares: &Mutex<Value>,
    profile: &Value,
    catalogs: &Mutex<Value>,
    held: &Arc<Mutex<Vec<Arc<Mutex<std::net::TcpStream>>>>>,
    ledger: &Mutex<LedgerCloudState>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let raw_target = parts.next().unwrap_or_default();
    let (path, query) = raw_target.split_once('?').unwrap_or((raw_target, ""));
    let mut content_len = 0usize;
    let mut live_key = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((k, v)) = header.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
            if k.trim().eq_ignore_ascii_case("sec-websocket-key") {
                live_key = Some(v.trim().to_owned());
            }
        }
    }
    if let (("GET", "/v1/live"), Some(key)) = ((method, path), live_key) {
        let live = stream.try_clone()?;
        let held = Arc::clone(held);
        std::thread::spawn(move || hold_live(live, reader, &key, held));
        return Ok(());
    }
    let mut body = vec![0u8; content_len.min(1024 * 1024)];
    if !body.is_empty() {
        reader.read_exact(&mut body)?;
    }

    if let Some((status, content_type, payload)) =
        handle_cloud_state_http(method, path, query, ledger)
            .or_else(|| handle_work_ledger_http(method, path, query, &body, ledger))
    {
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(&payload)?;
        return stream.flush();
    }

    let catalog = (path.strip_prefix("/ee/v1/orgs/"))
        .and_then(|rest| rest.split_once('/'))
        .and_then(|(org, asked)| {
            let mut served = catalogs.lock().unwrap_or_else(|e| e.into_inner());
            let catalog = served.get_mut(org)?;
            match (method, asked) {
                ("GET", "catalog") => Some(catalog.clone()),
                ("GET", "directory") => catalog.get("directory").cloned(),
                ("GET", "project-requests") => {
                    Some(json!({ "orgId": org, "requests": catalog.get("requests") }))
                }
                ("POST", "project-requests") => {
                    let mut request = json!({
                        "id": "request_1",
                        "orgId": org,
                        "status": "pending",
                        "requestedByUserId": "user_edon",
                        "requestedByMemberId": "mem_edon",
                        "createdAt": sikemux_accounts::live::rfc3339(sikemux_process::clock::epoch_ms()),
                        "canDecide": false,
                    });
                    let asked = serde_json::from_slice::<Value>(&body).ok()?;
                    for (key, value) in asked.as_object()? {
                        let key = match key.as_str() {
                            "name" => "proposedName",
                            "slug" => "proposedSlug",
                            "repos" => "proposedRepos",
                            key => key,
                        };
                        request.as_object_mut()?.insert(key.into(), value.clone());
                    }
                    let requests = catalog.get_mut("requests")?.as_array_mut()?;
                    requests.push(request.clone());
                    Some(json!({ "request": request }))
                }
                ("POST", answered) => {
                    let (id, answer) =
                        (answered.strip_prefix("project-requests/")?).split_once('/')?;
                    let request = (catalog.get_mut("requests")?.as_array_mut()?.iter_mut())
                        .find(|request| request.get("id").and_then(Value::as_str) == Some(id))?;
                    request["status"] = json!(match answer {
                        "approve" => "approved",
                        "reject" => "rejected",
                        _ => "cancelled",
                    });
                    request["canDecide"] = json!(false);
                    request["decidedAt"] = json!("2026-12-27T09:00:00.000Z");
                    Some(json!({ "request": request }))
                }
                _ => None,
            }
        });
    let (status, payload) = match (method, path) {
        _ if catalog.is_some() => ("200 OK", serde_json::to_vec(&catalog).unwrap_or_default()),
        ("GET", path) if path.starts_with("/ee/v1/orgs/") && path.ends_with("/catalog") => {
            ("404 Not Found", b"{}".to_vec())
        }
        ("GET", "/v1/auth/config") => {
            let config = super::linked::auth_config(&format!("http://{}", stream.local_addr()?))
                .map_err(std::io::Error::other)?;
            ("200 OK", serde_json::to_vec(&config).unwrap_or_default())
        }
        ("GET", "/v1/account/orgs") => {
            let mut orgs = orgs.clone();
            let served = catalogs.lock().unwrap_or_else(|e| e.into_inner());
            for org in (orgs.get_mut("orgs").and_then(Value::as_array_mut))
                .into_iter()
                .flatten()
            {
                let id = org["id"].as_str().unwrap_or_default();
                let role = served.get(id).and_then(|catalog| catalog.get("orgRole"));
                if role == Some(&json!("admin")) {
                    org["role"] = json!("admin");
                }
            }
            ("200 OK", serde_json::to_vec(&orgs).unwrap_or_default())
        }
        ("GET", "/v1/account/shares") => {
            let guard = shares.lock().unwrap_or_else(|e| e.into_inner());
            ("200 OK", serde_json::to_vec(&*guard).unwrap_or_default())
        }
        ("GET", "/v1/account/profile") => {
            ("200 OK", serde_json::to_vec(profile).unwrap_or_default())
        }
        ("PUT", "/v1/account/shares") => {
            if let Ok(reg) = serde_json::from_slice::<Value>(&body) {
                let mut guard = shares.lock().unwrap_or_else(|e| e.into_inner());
                if let (Some(org_id), Some(project), Some(host), Some(list)) = (
                    reg.get("org").and_then(Value::as_str),
                    reg.get("project").and_then(Value::as_str),
                    reg.get("host").and_then(Value::as_str),
                    guard.get_mut("orgs").and_then(Value::as_array_mut),
                ) {
                    if let Some(org) = list
                        .iter_mut()
                        .find(|o| o.get("org").and_then(Value::as_str) == Some(org_id))
                    {
                        let member = org
                            .get("members")
                            .and_then(Value::as_array)
                            .and_then(|ms| {
                                ms.iter()
                                    .find(|m| m.get("you") == Some(&json!(true)))
                                    .and_then(|m| m.get("id").and_then(Value::as_str))
                            })
                            .unwrap_or("mem_edon")
                            .to_owned();
                        if let Some(mine) = org.get_mut("mine").and_then(Value::as_array_mut) {
                            mine.retain(|m| {
                                m.get("project").and_then(Value::as_str) != Some(project)
                            });
                            mine.push(json!({
                                "project": project,
                                "member": member,
                                "host": host,
                            }));
                        }
                    }
                }
            }
            ("200 OK", b"{}".to_vec())
        }
        ("POST", "/v1/account/shares/remove") => {
            if let Ok(rem) = serde_json::from_slice::<Value>(&body) {
                let mut guard = shares.lock().unwrap_or_else(|e| e.into_inner());
                if let (Some(org_id), Some(project), Some(list)) = (
                    rem.get("org").and_then(Value::as_str),
                    rem.get("project").and_then(Value::as_str),
                    guard.get_mut("orgs").and_then(Value::as_array_mut),
                ) {
                    if let Some(org) = list
                        .iter_mut()
                        .find(|o| o.get("org").and_then(Value::as_str) == Some(org_id))
                    {
                        if let Some(mine) = org.get_mut("mine").and_then(Value::as_array_mut) {
                            mine.retain(|m| {
                                m.get("project").and_then(Value::as_str) != Some(project)
                            });
                        }
                    }
                }
            }
            ("200 OK", b"{}".to_vec())
        }
        ("POST", "/v1/account/shares/move") => ("200 OK", b"{}".to_vec()),
        _ => ("503 Service Unavailable", b"{}".to_vec()),
    };

    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()
}

fn ark_fingerprint_hex(ark: &AccountRootKey) -> String {
    let mut hasher = Sha256::new();
    hasher.update(ARK_FINGERPRINT_PREFIX);
    hasher.update(ark.as_bytes());
    hex::encode(hasher.finalize())
}

fn seed_local_ark_file(
    home: &Path,
    server_id: &str,
    user_id: &str,
    generation: u32,
    ark: &AccountRootKey,
    ark_fingerprint: &str,
) -> anyhow::Result<()> {
    let service = if cfg!(debug_assertions) {
        "sikemux-cloud-state-ark-dev"
    } else {
        "sikemux-cloud-state-ark"
    };
    let root = home.join(".config/sikemux/secrets");
    let dir = root.join(service);
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let account = format!("{server_id}:{user_id}");
    let file_name = if cfg!(windows) {
        account.replace(':', "%3A")
    } else {
        account
    };
    let path = dir.join(file_name);
    let record = json!({
        "generation": generation,
        "arkB64": URL_SAFE_NO_PAD.encode(ark.as_bytes()),
        "arkFingerprint": ark_fingerprint,
    });
    std::fs::write(&path, serde_json::to_vec(&record)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn identity_bundle_object_id(user_id: &str) -> String {
    let scope_id = format!("personal:{user_id}");
    let mut hasher = Sha256::new();
    hasher.update(b"sikemux-cloud-object-id|v1|identity-bundle|");
    hasher.update(scope_id.as_bytes());
    hasher.update(b"|");
    hasher.update(user_id.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    if let Some(prefix) = digest.get(..16) {
        bytes.copy_from_slice(prefix);
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).hyphenated().to_string()
}

fn derive_identity_bootstrap_kek(
    ark: &AccountRootKey,
    user_id: &str,
) -> anyhow::Result<PersonalStateKek> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, IDENTITY_BOOTSTRAP_SALT);
    let prk = salt.extract(ark.as_bytes());
    let info = [user_id.as_bytes()];
    let okm = prk
        .expand(&info, hkdf::HKDF_SHA256)
        .map_err(|_| anyhow!("could not derive film identity bootstrap key"))?;
    let mut raw = [0u8; KEY_LEN];
    okm.fill(&mut raw)
        .map_err(|_| anyhow!("could not fill film identity bootstrap key"))?;
    Ok(PersonalStateKek::from_bytes(raw))
}

fn compute_content_hmac(dek: &ObjectDek, ciphertext: &[u8]) -> anyhow::Result<String> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, CONTENT_HMAC_SALT);
    let prk = salt.extract(dek.as_bytes());
    let info = [CONTENT_HMAC_INFO];
    let okm = prk
        .expand(&info, hkdf::HKDF_SHA256)
        .map_err(|_| anyhow!("could not derive film content HMAC key"))?;
    let mut hmac_key_bytes = [0u8; 32];
    okm.fill(&mut hmac_key_bytes)
        .map_err(|_| anyhow!("could not fill film content HMAC key"))?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, &hmac_key_bytes);
    let tag = hmac::sign(&key, ciphertext);
    Ok(hex::encode(tag.as_ref()))
}

fn seal_chunked_envelope(
    dek: &ObjectDek,
    scope_id: &str,
    object_id: &str,
    plaintext: &[u8],
) -> anyhow::Result<(Vec<u8>, String)> {
    let chunk_size = CHUNK_PLAIN_BYTES;
    let (blob_id, seal) = dek
        .new_blob(scope_id, object_id)
        .ok_or_else(|| anyhow!("could not derive AssetSeal for film object"))?;
    let blob_id_bytes = blob_id.as_bytes();
    let blob_id_len: u16 = blob_id_bytes
        .len()
        .try_into()
        .map_err(|_| anyhow!("film blob id too long"))?;
    let plain_len = plaintext.len() as u64;
    let total_chunks = chunk_count(plain_len, chunk_size);
    let cap = ENVELOPE_FIXED_HEADER_LEN
        + blob_id_bytes.len()
        + plaintext.len()
        + (total_chunks as usize).saturating_mul(CHUNK_TAG_BYTES);
    let mut out = Vec::with_capacity(cap);
    out.extend_from_slice(&ENVELOPE_MAGIC);
    out.push(ENVELOPE_VERSION);
    out.extend_from_slice(&(chunk_size as u32).to_be_bytes());
    out.extend_from_slice(&plain_len.to_be_bytes());
    out.extend_from_slice(&blob_id_len.to_be_bytes());
    out.extend_from_slice(blob_id_bytes);
    for (idx, chunk) in plaintext.chunks(chunk_size).enumerate() {
        let chunk_index = idx as u64;
        let is_final = chunk_index + 1 == total_chunks;
        let encrypted = seal
            .encrypt_chunk(chunk_index, is_final, chunk)
            .ok_or_else(|| anyhow!("could not encrypt film envelope chunk"))?;
        out.extend_from_slice(&encrypted);
    }
    let hmac_hex = compute_content_hmac(dek, &out)?;
    Ok((out, hmac_hex))
}

#[allow(clippy::too_many_arguments)]
fn compute_kt_entry_hash(
    prev_hash: &str,
    scope_id: &str,
    user_id: &str,
    event_type: &str,
    key_version: u32,
    ed25519_pub: &str,
    x25519_pub: &str,
    pq_pub: &str,
    binding_signature: &str,
    actor_user_id: &str,
) -> String {
    let payload = [
        "sikemux-kt-v1",
        prev_hash,
        scope_id,
        user_id,
        event_type,
        &key_version.to_string(),
        ed25519_pub,
        x25519_pub,
        pq_pub,
        binding_signature,
        actor_user_id,
    ]
    .join("|");
    hex::encode(Sha256::digest(payload.as_bytes()))
}

pub(super) struct Teammates {
    signer: Ed25519KeyPair,
    /// Each teammate's org and member id, by name, from the recorded account.
    members: Vec<(String, String, String)>,
}

impl Teammates {
    /// Has the core trust the tickets the film signs the way it trusts its accounts server's,
    /// listen for its teammates' hosts, and answer them with the stand-in Claude.
    pub(super) fn seat(work: &Path, home: &Path, claude: &Path) -> anyhow::Result<Self> {
        #[cfg(unix)]
        std::os::unix::fs::symlink(claude, work.join("bin/claude"))?;
        #[cfg(not(unix))]
        let _ = claude;
        let remote = work.join("core.sock.remote.json");
        let mut stored: Value = serde_json::from_slice(&std::fs::read(&remote)?)?;
        (stored.as_object_mut())
            .context("the recorded remote access is not an object")?
            .insert("enabled".into(), json!(true));
        std::fs::write(&remote, serde_json::to_vec(&stored)?)?;
        let pem = super::linked::trust_join_key(home)?;
        let signer = super::linked::ticket_signer(&pem)?;
        let shares: Value =
            serde_json::from_slice(&std::fs::read(work.join("data/account/shares.json"))?)?;
        let members = (shares.pointer("/answer/orgs").and_then(Value::as_array))
            .into_iter()
            .flatten()
            .flat_map(|org| {
                let id = (org.get("org").and_then(Value::as_str))
                    .unwrap_or_default()
                    .to_owned();
                (org.get("members").and_then(Value::as_array))
                    .into_iter()
                    .flatten()
                    .filter(|member| member.get("you") != Some(&json!(true)))
                    .filter_map(move |member| {
                        Some((
                            member.get("name")?.as_str()?.to_owned(),
                            id.clone(),
                            member.get("id")?.as_str()?.to_owned(),
                        ))
                    })
            })
            .collect();
        Ok(Self { signer, members })
    }

    /// `name`'s agent `agent` asks the core about task `task` of the project known by `origin`,
    /// and hears what it answers.
    pub(super) async fn ask(
        &self,
        core: &CoreClient,
        origin: &str,
        name: &str,
        agent: &str,
        task: u64,
        question: &str,
    ) -> anyhow::Result<Value> {
        let mut link = self.link(core, name).await?;
        let project = hex::encode(Sha256::digest(known_by(origin).as_bytes()));
        for say in [
            PeerSay::Read { project },
            PeerSay::Ask {
                id: 1,
                task: Some(task),
                focus: None,
                question: question.to_owned(),
                agent: agent.to_owned(),
                cli: Some("claude".into()),
            },
        ] {
            join::send(&mut link.writer, &say).await?;
        }
        let heard = loop {
            match join::receive::<PeerHear>(&mut link.reader, Duration::from_secs(120)).await? {
                PeerHear::Board { .. }
                | PeerHear::Ack { .. }
                | PeerHear::AgentMessageAck { .. } => {}
                PeerHear::Answered { said, .. } => break Ok(said),
                PeerHear::NotAnswered { reason, .. } | PeerHear::Refused { reason } => {
                    break Err(anyhow!("{name}'s ask was not answered: {reason}"))
                }
                PeerHear::Gone => break Err(anyhow!("the project is not shared with {name}")),
            }
        };
        link.endpoint.close().await;
        heard
    }

    /// The org and member id of the teammate `name`.
    pub(super) fn member(&self, name: &str) -> anyhow::Result<(&str, &str)> {
        (self.members.iter())
            .find(|(known, _, _)| known == name)
            .map(|(_, org, member)| (org.as_str(), member.as_str()))
            .with_context(|| format!("the team has no teammate named {name}"))
    }

    /// Opens the legacy peer link to the core as one of `name`'s hosts, and shows its ticket.
    async fn link(&self, core: &CoreClient, name: &str) -> anyhow::Result<Link> {
        let (org, member) = self.member(name)?;
        let status = core.remote_status().await?;
        let host: PublicKey = status.core_id.parse()?;
        let addr = (status.addresses.iter())
            .filter_map(|address| address.parse::<std::net::SocketAddr>().ok())
            .fold(EndpointAddr::new(host), EndpointAddr::with_ip_addr);
        let key = SecretKey::generate();
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(key.clone())
            .bind()
            .await?;
        let connection = endpoint.connect(addr, PEER_ALPN).await?;
        let (mut writer, reader) = connection.open_bi().await?;
        let now = sikemux_process::clock::epoch_secs() as i64;
        let from = key.public().to_string();
        let mut ticket = PeerTicket {
            v: 1,
            key_id: "dev-1".into(),
            org: org.to_owned(),
            member: member.to_owned(),
            member_name: name.to_owned(),
            from: from.clone(),
            to: status.core_id,
            issued_at: now,
            expires_at: now + 300,
            signature: String::new(),
        };
        ticket.signature = hex::encode(
            self.signer
                .sign(sikemux_accounts::peer::ticket_message(&ticket).as_bytes()),
        );
        join::send(&mut writer, &PeerSay::Ticket { ticket }).await?;
        Ok(Link {
            endpoint,
            writer,
            reader,
        })
    }
}

/// What a teammate's agent says in the exchange `thread`, about the org project `project`.
pub(super) struct AgentSaid<'a> {
    pub(super) name: &'a str,
    pub(super) agent: &'a str,
    pub(super) project: &'a str,
    pub(super) thread: &'a str,
    pub(super) body: &'a str,
}

/// What a teammate asks for in a work request.
pub(super) struct WorkAsked {
    pub(super) title: String,
    pub(super) details: String,
    pub(super) agent: Option<String>,
    pub(super) files: Vec<String>,
    pub(super) pages: Vec<ForwardedPageBlob>,
}

/// Where a scene says a work request stands, with the task it became.
pub(super) fn work_status(stage: &str, task: Option<u64>) -> anyhow::Result<WorkRequestStatus> {
    Ok(match stage {
        "accepted" => WorkRequestStatus::Accepted { task_id: task },
        "declined" => WorkRequestStatus::Declined,
        "done" => WorkRequestStatus::Done { task_id: task },
        other => bail!("a work request is accepted, declined or done, not {other}"),
    })
}

/// The same id each time a scene runs, for the request `name` and `title` make.
pub(super) fn request_id(name: &str, title: &str) -> String {
    let digest = Sha256::digest(format!("{name}\n{title}").as_bytes());
    hex::encode(digest.get(..16).unwrap_or_default())
}

/// One peer link to the core, open as a teammate's host.
struct Link {
    endpoint: Endpoint,
    writer: iroh::endpoint::SendStream,
    reader: iroh::endpoint::RecvStream,
}

/// What the accounts server knows a project by, for the remote the film gives every project.
fn known_by(origin: &str) -> &str {
    let address = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    address.strip_suffix(".git").unwrap_or(address)
}
