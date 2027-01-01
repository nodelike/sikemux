//! Each org's vault (ADR 0026): what an org's owners and admins keep for every member, sealed
//! under the org's own key, which the accounts server never sees. A member's host gets the key
//! from a host that holds it, keeps its copy in the secret store apart from the account's
//! vault, and lets it go when the account leaves the org or the host leaves the account.

use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sikemux_accounts::ServerId;
use sikemux_agents::launch::providers::{catalogue, OrgKey, ProviderOrg};
use sikemux_calls::vault::{
    OrgEntryParams, OrgLetIn, OrgLetInAnswer, OrgModelKeyAdd, OrgParams, OrgVaultStatus,
    ShownOrgModelKey, ShownOrgOpener, ShownOrgVault,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::device::{AccountOrg, OrgRole};
use tokio::sync::Notify;

use crate::accounts::orgvault::{
    OrgVault as Remote, OrgVaultCreate, OrgVaultEntry, OrgVaultEntryPut, OrgVaultEntryRead,
    OrgVaultHolder, OrgVaultKeysAdd, OrgVaultRemake, OrgVaultRotate, OrgVaultState,
    OrgVaultVouchPut, OrgVaultVouches, OrgWrappedKey,
};
use crate::accounts::vault::VaultEntryReseal;

use super::super::account::api::{host_request_on, host_send_any_on};
use super::super::registry::ServerContext;
use super::super::{connection::blocking, Core, CoreError, CoreResult};
use super::floor;
use super::seal::{self, Key, PqPublicKey};
use super::trust::{self, wrap_context, wrap_context_v3, Me, Pins};

const TICK: Duration = Duration::from_secs(60);
/// How often a vault this host waits on is read while computers that could let it in are listed,
/// so the person sees soon when the last of them goes offline. Nothing else tells this host.
const WAITING_TICK: Duration = Duration::from_secs(20);
const SETTLE: Duration = Duration::from_secs(2);
const MODEL_KEY: &str = "model-key";
/// The most hosts one request may seal the key for.
const WRAPS: usize = 500;
/// The longest sealed text the server takes of one entry.
const SEALED: usize = 87_400;

const SERVICE: &str = if cfg!(debug_assertions) {
    "sikemux-org-vaults-dev"
} else {
    "sikemux-org-vaults"
};
#[cfg(test)]
const ITEM: &str = "org-vaults";

/// What a model-key entry holds.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct ModelKey {
    /// The catalogue provider it is a key of.
    provider: String,
    key: String,
    /// The hosts it is kept to, as the account vault's entries mark it. A host left out does
    /// not use it.
    #[serde(default, rename = "access", skip_serializing_if = "Option::is_none")]
    limited_to: Option<BTreeMap<String, Value>>,
}

/// An entry as this host opened it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Opened {
    kind: String,
    revision: i64,
    body: Value,
}

/// One org's vault as this host holds it, which its secret store keeps between runs. The server
/// is refused anything older than this: an earlier generation of the key, or an earlier revision
/// of an entry held.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Held {
    generation: i64,
    key: Option<Key>,
    /// Every host this key was sealed for was let in. One kept from before hosts were let in is
    /// not, and goes to no other host.
    vetted: bool,
    /// This host made the key, or it opened an entry here at this generation, so it is known to be
    /// the vault's.
    proved: bool,
    entries: BTreeMap<String, Opened>,
    /// The last revision of each entry the vault removed, which a new entry under its id passes.
    ended: BTreeMap<String, i64>,
    /// When the vault these entries came from was last made again, as the accounts server said.
    /// An entry read before a different one began anew, under the same id.
    made: Option<String>,
    pins: Pins,
    /// This host's half of the code it shows while it waits for the key.
    code: Option<trust::Secret>,
}

impl Held {
    fn takes_generation(&self, generation: i64) -> bool {
        floor::takes_generation(self.generation, generation)
    }

    /// What this host holds once it cannot open the vault at `generation`: no key and no
    /// entries, only the hosts it trusts, the code that lets it in, and the generation, below
    /// which the server is refused anything it hands back.
    fn let_go(self, generation: i64) -> Held {
        Held {
            generation: generation.max(self.generation),
            key: None,
            vetted: false,
            proved: false,
            entries: BTreeMap::new(),
            ended: BTreeMap::new(),
            made: self.made,
            pins: self.pins,
            code: self.code.or_else(trust::new_secret),
        }
    }

    /// The marks of entries this host saw go once it reads `vault`: those the server lists, and
    /// in a full read those it leaves out, each at least one above the copy this host held.
    fn ended_after(&self, vault: &Remote, partial: bool) -> BTreeMap<String, i64> {
        let above_held = |id: &str| self.entries.get(id).map_or(0, |entry| entry.revision + 1);
        let listed =
            (vault.ended.iter()).map(|gone| (&gone.id, gone.revision.max(above_held(&gone.id))));
        let left_out = (self.entries.keys())
            .filter(|id| !partial && !vault.entries.iter().any(|entry| &entry.id == *id))
            .map(|id| (id, above_held(id)));
        let mut ended = self.ended.clone();
        floor::end(&mut ended, listed.chain(left_out));
        ended
    }

    /// The copy of `entry` this host opened before, unless the vault removed it since.
    fn copy_of(&self, ended: &BTreeMap<String, i64>, entry: &OrgVaultEntry) -> Option<&Opened> {
        (self.entries.get(&entry.id))
            .filter(|kept| (ended.get(&entry.id)).is_none_or(|mark| kept.revision > *mark))
    }

    fn takes_entry(&self, ended: &BTreeMap<String, i64>, id: &str, revision: i64) -> bool {
        floor::takes_entry(
            self.entries.get(id).map(|held| held.revision),
            ended.get(id).copied(),
            revision,
        )
    }
}

/// What this host keeps between runs: every org vault it holds, for one account. The secret
/// store keeps each org's key; each org's entries go in a file of their own, sealed under it.
#[derive(Clone, Default, PartialEq)]
struct Copy {
    account: String,
    orgs: BTreeMap<String, Held>,
}

/// The secret store's part of [`Copy`].
#[derive(Serialize, Deserialize)]
struct Keys {
    account: String,
    orgs: BTreeMap<String, KeptKey>,
}

/// An org's key at its generation. Once this host can no longer open the vault, only the
/// rest, as the entries file is sealed under the key let go.
#[derive(Serialize, Deserialize)]
struct KeptKey {
    generation: i64,
    key: Option<Key>,
    #[serde(default)]
    vetted: bool,
    #[serde(default)]
    proved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    made: Option<String>,
    #[serde(skip)]
    pins: Pins,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<trust::Secret>,
}

impl Copy {
    fn keys(&self) -> Keys {
        Keys {
            account: self.account.clone(),
            orgs: (self.orgs.iter())
                .map(|(id, held)| {
                    let kept = KeptKey {
                        generation: held.generation,
                        key: held.key,
                        vetted: held.vetted,
                        proved: held.proved,
                        made: held.made.clone(),
                        pins: Pins::default(),
                        code: held.code,
                    };
                    (id.clone(), kept)
                })
                .collect(),
        }
    }
}

fn entries_file_in(folder: &Path, org: &str) -> PathBuf {
    folder.join(URL_SAFE_NO_PAD.encode(org))
}

fn entries_context(account: &str, org: &str, generation: i64) -> String {
    format!("sikemux org vault entries\n{account}\n{org}\n{generation}")
}

fn read_entries_in(folder: Option<&Path>, account: &str, org: &str, kept: &KeptKey) -> Held {
    let Some(key) = kept.key else {
        return Held {
            generation: kept.generation,
            made: kept.made.clone(),
            pins: kept.pins.clone(),
            code: kept.code,
            ..Held::default()
        };
    };
    let (entries, ended) = folder
        .and_then(|dir| std::fs::read(entries_file_in(dir, org)).ok())
        .and_then(|sealed| {
            let context = entries_context(account, org, kept.generation);
            seal::open_bytes(&key, &context, &sealed)
        })
        .and_then(|plain| {
            serde_json::from_slice::<serde_json::Value>(&plain)
                .and_then(serde_json::from_value)
                .ok()
        })
        .unwrap_or_default();
    Held {
        generation: kept.generation,
        key: Some(key),
        vetted: kept.vetted,
        proved: kept.proved,
        entries,
        ended,
        made: kept.made.clone(),
        pins: kept.pins.clone(),
        code: kept.code,
    }
}

/// Writes the entries of each org in `now` that differ from `was`, and deletes the files of
/// orgs whose key is no longer held.
fn write_entries_in(folder: &Path, was: Option<&Copy>, now: Option<&Copy>) -> CoreResult<()> {
    let held = |copy: Option<&Copy>, org: &str| copy.and_then(|copy| copy.orgs.get(org)).cloned();
    if let Some(now) = now {
        std::fs::create_dir_all(folder)?;
        for (org, kept) in &now.orgs {
            let Some(key) = kept.key else {
                continue;
            };
            let same_account = was.is_some_and(|was| was.account == now.account);
            if same_account && held(was, org).as_ref() == Some(kept) {
                continue;
            }
            let plain = serde_json::to_vec(&(&kept.entries, &kept.ended))?;
            let context = entries_context(&now.account, org, kept.generation);
            let sealed = seal::seal_bytes(&key, &context, &plain)
                .ok_or_else(|| CoreError::from("the org vault's entries could not be sealed"))?;
            let path = entries_file_in(folder, org);
            let fresh = path.with_extension("new");
            std::fs::write(&fresh, sealed)?;
            std::fs::rename(&fresh, &path)?;
        }
    }
    let Ok(files) = std::fs::read_dir(folder) else {
        return Ok(());
    };
    for file in files.flatten() {
        let org = (file.file_name().to_str())
            .and_then(|name| URL_SAFE_NO_PAD.decode(name).ok())
            .and_then(|name| String::from_utf8(name).ok());
        if org.is_none_or(|org| held(now, &org).is_none_or(|held| held.key.is_none())) {
            std::fs::remove_file(file.path())?;
        }
    }
    Ok(())
}

#[derive(Clone, Default)]
struct Org {
    held: Held,
    status: OrgVaultStatus,
    holders: usize,
    failed: Option<String>,
    /// Why this host is past the most computers trusted, and what frees a place.
    full: Option<String>,
    /// The vault's count of changes when this host last took in its entries, so the next read
    /// asks only for what changed after it.
    changes: Option<i64>,
    /// The computers that hold the key and would let this host in, as the server tells an owner's
    /// or admin's host.
    openers: Option<Vec<OrgVaultHolder>>,
    remade_at: Option<String>,
    /// What the person pastes on a computer that holds the key to let this one in.
    code: Option<String>,
    /// The entries that do not open here and no copy of which is held, but those a host may take
    /// out itself when it replaces the key. All that do not open, when that stops it replacing it.
    unreadable: BTreeSet<String>,
    /// The account's orgs no longer name it, or the accounts server knows no such org for the
    /// account. The key is used for nothing meanwhile.
    left: bool,
}

impl Org {
    /// Why nothing may be sealed under the key held, as the end of a sentence: one that could not
    /// be replaced, or may have gone to hosts nobody let in, may be held by a host that left.
    fn unwritable(&self) -> Option<String> {
        match &self.failed {
            Some(why) => Some(format!(": {why}")),
            None => (self.held.key.is_some() && !self.held.vetted).then(String::new),
        }
    }
}

#[derive(Default)]
struct State {
    /// The account whose copy is loaded, once it is.
    account: Option<String>,
    orgs: BTreeMap<String, Org>,
    /// What the secret store holds, as last written or read; None until this run looked.
    kept: Option<Option<Copy>>,
    /// The orgs whose vault the accounts server has answered for since the copy was loaded.
    heard: BTreeSet<String>,
}

#[derive(Default)]
pub struct OrgVaults {
    states: Mutex<HashMap<ServerId, State>>,
    wake: Arc<Notify>,
    /// Told when this host first hears an org's vault, and each time its key or entries change.
    pub changed: Arc<Notify>,
    /// One round or change at a time, so a write never races the loop's reading of the vault.
    busy: tokio::sync::Mutex<()>,
}

impl OrgVaults {
    /// Whether this host can open the org's vault, and the code it shows while it waits.
    #[cfg(any(test, feature = "testing"))]
    pub fn seen(&self, org: &str) -> (OrgVaultStatus, Option<String>) {
        let states = self.states.locked();
        if let Some(parsed) = sikemux_accounts::OrgRef::parse(org) {
            if let Some(found) = states
                .get(&parsed.server_id)
                .and_then(|state| state.orgs.get(&parsed.org_id))
            {
                return (found.status, found.code.clone());
            }
            if !org.contains('/') && states.len() == 1 {
                if let Some(found) = states
                    .values()
                    .next()
                    .and_then(|state| state.orgs.get(&parsed.org_id))
                {
                    return (found.status, found.code.clone());
                }
            }
        }
        (OrgVaultStatus::Waiting, None)
    }

    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Drops in-memory org vault state for a removed server without touching any other server.
    pub fn clear_server(&self, server_id: &ServerId) {
        self.states.locked().remove(server_id);
    }

    fn waits_on_openers(&self) -> bool {
        (self.states.locked().values())
            .flat_map(|state| state.orgs.values())
            .any(|org| {
                org.status == OrgVaultStatus::Waiting
                    && org
                        .openers
                        .as_ref()
                        .is_some_and(|openers| !openers.is_empty())
            })
    }
}

fn raw_org_id(server: &ServerContext, org_id: &str) -> String {
    server
        .raw_org_id(org_id)
        .unwrap_or_else(|| org_id.to_owned())
}

fn resolve_org(core: &Core, org_id: &str) -> Option<(Arc<ServerContext>, String)> {
    core.servers()
        .for_org_str(org_id)
        .map(|(server, raw)| (server, raw.into_inner()))
}

fn app_host(server: &ServerContext) -> String {
    let origin = server.app_origin();
    origin
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_owned()
}

/// What a sealed entry is bound to, so the server cannot move it to another org, entry or kind,
/// or hand back another generation's copy.
fn entry_context(org: &str, id: &str, kind: &str, generation: i64, revision: i64) -> String {
    format!("sikemux-org-vault-entry|v1|{org}|{id}|{kind}|{generation}|{revision}")
}

fn manages(org: &AccountOrg) -> bool {
    matches!(org.role, OrgRole::Owner | OrgRole::Admin)
}

fn vault_path(org: &str) -> String {
    format!("/v1/orgs/{org}/vault")
}

pub fn start(core: &Arc<Core>) {
    tokio::spawn(run(Arc::downgrade(core)));
}

async fn run(core: Weak<Core>) {
    let Some(wake) = core.upgrade().map(|core| core.vault().orgs().wake.clone()) else {
        return;
    };
    let mut first = true;
    let mut tick = TICK;
    loop {
        if !first && tokio::time::timeout(tick, wake.notified()).await.is_ok() {
            tokio::time::sleep(SETTLE).await;
        }
        first = false;
        let Some(core) = core.upgrade() else { return };
        tick = match core.vault().orgs().waits_on_openers() {
            true => WAITING_TICK,
            false => TICK,
        };
        let _busy = core.vault().orgs().busy.lock().await;
        if let Err(error) = round(&core).await {
            eprintln!("sikemux core: the org vaults did not sync: {error}");
        }
    }
}

/// The server's orgs, or None while this host has not heard which.
fn server_orgs(server: &ServerContext) -> Option<Vec<AccountOrg>> {
    server.account.orgs()
}

async fn round(core: &Arc<Core>) -> CoreResult<()> {
    let mut first_error: Option<CoreError> = None;
    for server in core.servers().list() {
        if let Err(error) = round_server(core, &server).await {
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
    }
    hand_on_all(core);
    if let Some(error) = first_error {
        return Err(error);
    }
    Ok(())
}

async fn round_server(core: &Arc<Core>, server: &ServerContext) -> CoreResult<()> {
    if !server.remote.loaded() {
        return Ok(());
    }
    let (Some(account), Some(host), true) = (
        server.remote.owner(),
        server.remote.host_key(),
        server.remote.signed_in_api().is_some(),
    ) else {
        {
            let mut states = core.vault().orgs().states.locked();
            let entry = states.entry(server.server_id.clone()).or_default();
            let kept = entry.kept.take();
            *entry = State {
                kept,
                ..State::default()
            };
        }
        return keep_on(core, server, None).await;
    };
    load_on(core, server, &account).await?;
    let Some(orgs) = server_orgs(server) else {
        return Ok(());
    };
    let pq = super::ensure_host_pq_key(core, &host).await;
    let me = Me::with_pq(&host, pq);
    leave_unlisted_on(core, server, &orgs).await;
    for org in &orgs {
        if let Err(error) = sync_org_on(core, server, org, &me).await {
            let raw = raw_org_id(server, &org.id);
            core.vault()
                .orgs()
                .states
                .locked()
                .entry(server.server_id.clone())
                .or_default()
                .orgs
                .entry(raw)
                .or_default()
                .failed = Some(error.to_string());
            eprintln!("sikemux core: an org vault did not sync: {error}");
        }
    }
    keep_on(core, server, Some(&account)).await
}

/// Uses no vault of an org that `orgs` leaves out on the primary server.
#[cfg(any(test, feature = "testing"))]
pub(super) async fn leave_unlisted(core: &Core, orgs: &[AccountOrg]) {
    let server = core.servers().primary();
    leave_unlisted_on(core, &server, orgs).await;
}

/// Uses no vault of an org that `orgs` leaves out on `server`, and lets its key go once the
/// server also refuses the vault, so neither one wrong answer nor a lost list takes it away.
pub(super) async fn leave_unlisted_on(core: &Core, server: &ServerContext, orgs: &[AccountOrg]) {
    let listed: BTreeSet<String> = orgs.iter().map(|org| raw_org_id(server, &org.id)).collect();
    let keyed: Vec<String> = {
        let mut states = core.vault().orgs().states.locked();
        let state = states.entry(server.server_id.clone()).or_default();
        state
            .orgs
            .retain(|id, org| listed.contains(id) || org.held.generation > 0);
        state.heard.retain(|id| listed.contains(id));
        let mut unlisted = Vec::new();
        for (id, org) in &mut state.orgs {
            if listed.contains(id) {
                continue;
            }
            org.left = true;
            org.openers = None;
            org.changes = None;
            if org.held.key.is_some() {
                unlisted.push(id.clone());
            }
        }
        unlisted
    };
    for id in keyed {
        match fetch_on(server, &id, None).await {
            Ok(Fetched::Gone | Fetched::Refused(_)) => {
                let orgs = core.vault().orgs();
                if let Some(org) = orgs
                    .states
                    .locked()
                    .get_mut(&server.server_id)
                    .and_then(|state| state.orgs.get_mut(&id))
                {
                    org.held = std::mem::take(&mut org.held).let_go(0);
                    org.status = OrgVaultStatus::Waiting;
                    org.unreadable.clear();
                }
                orgs.changed.notify_one();
            }
            Ok(Fetched::Vault(_)) => {}
            Err(error) => eprintln!(
                "sikemux core: the vault of an org the account is not in now was not read: {error}"
            ),
        }
    }
}

/// The secret store's item of the hosts `account` trusts in `org` on Cloud (legacy format).
fn pins_item(account: &str, org: &str) -> String {
    let of = json!([account, org]).to_string();
    format!("org-hosts-{}", hex::encode(Sha256::digest(of.as_bytes())))
}

/// The secret store's item of the hosts `account` trusts in `org`, isolated per server.
fn pins_item_for(server_id: Option<&ServerId>, account: &str, org: &str) -> String {
    match server_id {
        None => pins_item(account, org),
        Some(sid) if sid.is_cloud() => pins_item(account, org),
        Some(sid) => {
            let of = json!([sid.as_str(), account, org]).to_string();
            format!("org-hosts-{}", hex::encode(Sha256::digest(of.as_bytes())))
        }
    }
}

#[cfg(test)]
fn read_keys(service: &str) -> CoreResult<Option<Keys>> {
    read_keys_for(service, ITEM, None)
}

fn read_keys_for(
    service: &str,
    item: &str,
    server_id: Option<&ServerId>,
) -> CoreResult<Option<Keys>> {
    let failed = |error: sikemux_keychain::KeychainError| CoreError::from(error.to_string());
    let mut keys: Option<Keys> = sikemux_keychain::read(service, item)
        .map_err(failed)?
        .and_then(|text| URL_SAFE_NO_PAD.decode(text.trim()).ok())
        .and_then(|bytes| {
            serde_json::from_slice::<serde_json::Value>(&bytes)
                .and_then(serde_json::from_value)
                .ok()
        });
    if let Some(keys) = &mut keys {
        for (org, key) in &mut keys.orgs {
            let pin_key = pins_item_for(server_id, &keys.account, org);
            let pins = (sikemux_keychain::read(service, &pin_key).map_err(failed)?)
                .and_then(|text| Pins::read(&text));
            // Without the hosts it trusted, the key is read again only from a sealed copy.
            if pins.is_none() {
                key.key = None;
            }
            key.pins = pins.unwrap_or_default();
        }
    }
    Ok(keys)
}

/// Reads the secret store's copy once per (server, account), dropping one another account left.
async fn load_on(core: &Core, server: &ServerContext, account: &str) -> CoreResult<()> {
    if core
        .vault()
        .orgs()
        .states
        .locked()
        .get(&server.server_id)
        .and_then(|state| state.account.as_deref())
        == Some(account)
    {
        return Ok(());
    }
    let item = server.org_vaults_keychain_item();
    let server_id = server.server_id.clone();
    let folder = core
        .data_dir()
        .as_deref()
        .map(|dir| server.org_vault_entries_dir(dir));
    let copy = blocking(move || {
        let keys = read_keys_for(SERVICE, &item, Some(&server_id))?;
        Ok(keys.map(|keys| Copy {
            orgs: (keys.orgs.iter())
                .map(|(org, key)| {
                    let held = read_entries_in(folder.as_deref(), &keys.account, org, key);
                    (org.clone(), held)
                })
                .collect(),
            account: keys.account,
        }))
    })
    .await?;
    let mut states = core.vault().orgs().states.locked();
    let state = states.entry(server.server_id.clone()).or_default();
    *state = State {
        account: Some(account.to_owned()),
        ..State::default()
    };
    if let Some(copy) = &copy {
        if copy.account == account {
            state.orgs = copy
                .orgs
                .iter()
                .map(|(id, held)| {
                    let status = match (held.key, held.generation) {
                        (Some(_), _) => OrgVaultStatus::Open,
                        (None, 0) => OrgVaultStatus::Unmade,
                        (None, _) => OrgVaultStatus::Waiting,
                    };
                    let org = Org {
                        held: held.clone(),
                        status,
                        ..Org::default()
                    };
                    (id.clone(), org)
                })
                .collect();
        }
    }
    state.kept = Some(copy);
    Ok(())
}

/// Writes what this host holds for `server` to the secret store when it changed, or deletes the
/// copy when it holds nothing.
async fn keep_on(core: &Core, server: &ServerContext, account: Option<&str>) -> CoreResult<()> {
    let (copy, unchanged, was) = {
        let states = core.vault().orgs().states.locked();
        let state = states.get(&server.server_id);
        let copy = account
            .map(|account| Copy {
                account: account.to_owned(),
                orgs: state
                    .map(|state| {
                        state
                            .orgs
                            .iter()
                            .filter(|(_, org)| org.held.key.is_some() || org.held.generation > 0)
                            .map(|(id, org)| (id.clone(), org.held.clone()))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
            .filter(|copy| !copy.orgs.is_empty());
        let unchanged = state.is_some_and(|state| state.kept.as_ref() == Some(&copy));
        let was = state.and_then(|state| state.kept.clone()).flatten();
        (copy, unchanged, was)
    };
    if unchanged {
        return Ok(());
    }
    let text = |copy: Option<&Copy>| {
        copy.map(|copy| serde_json::to_vec(&copy.keys()).map(|bytes| URL_SAFE_NO_PAD.encode(bytes)))
            .transpose()
    };
    let (text, kept_text) = (text(copy.as_ref())?, text(was.as_ref())?);
    let server_id = server.server_id.clone();
    let pins = |copy: Option<&Copy>| -> serde_json::Result<BTreeMap<String, String>> {
        (copy.iter())
            .flat_map(|copy| copy.orgs.iter().map(move |org| (&copy.account, org)))
            .map(|(account, (org, held))| {
                Ok((
                    pins_item_for(Some(&server_id), account, org),
                    held.pins.text()?,
                ))
            })
            .collect()
    };
    let (pins, kept_pins) = (pins(copy.as_ref())?, pins(was.as_ref())?);
    let item = server.org_vaults_keychain_item();
    let folder = core
        .data_dir()
        .as_deref()
        .map(|dir| server.org_vault_entries_dir(dir));
    let now = copy.clone();
    blocking(move || {
        let failed = |error: sikemux_keychain::KeychainError| CoreError::from(error.to_string());
        for (pin_key, text) in &pins {
            if kept_pins.get(pin_key) != Some(text) {
                sikemux_keychain::write(SERVICE, pin_key, text).map_err(failed)?;
            }
        }
        if text != kept_text {
            match &text {
                Some(text) => sikemux_keychain::write(SERVICE, &item, text),
                None => sikemux_keychain::delete(SERVICE, &item),
            }
            .map_err(failed)?;
        }
        for pin_key in kept_pins.keys().filter(|k| !pins.contains_key(*k)) {
            sikemux_keychain::delete(SERVICE, pin_key).map_err(failed)?;
        }
        let Some(folder) = folder else {
            return Ok(());
        };
        write_entries_in(&folder, was.as_ref(), now.as_ref())
    })
    .await?;
    core.vault()
        .orgs()
        .states
        .locked()
        .entry(server.server_id.clone())
        .or_default()
        .kept = Some(copy);
    Ok(())
}

/// Hands the model keys of active orgs across all connected servers to the host's providers.
/// Each org key carries its canonical `ProviderOrg.id` so providers keep servers cleanly separated.
fn hand_on_all(core: &Arc<Core>) {
    let Some(providers) = core.workspaces().providers() else {
        return;
    };
    let keys: Vec<OrgKey> = {
        let states = core.vault().orgs().states.locked();
        let mut all = Vec::new();
        for server in core.servers().list() {
            let Some(orgs) = server_orgs(&server) else {
                continue;
            };
            let Some(state) = states.get(&server.server_id) else {
                continue;
            };
            let me = server
                .remote
                .host_key()
                .map(|host| host.public().to_string());
            for org in orgs.iter().filter(|org| org.active) {
                let raw = raw_org_id(&server, &org.id);
                let Some(held) = state.orgs.get(&raw).filter(|held| !held.left) else {
                    continue;
                };
                for (_, key) in model_keys(&held.held).filter(|(_, key)| {
                    key.limited_to
                        .as_ref()
                        .is_none_or(|hosts| me.as_ref().is_some_and(|me| hosts.contains_key(me)))
                }) {
                    all.push(OrgKey {
                        org: ProviderOrg {
                            id: org.id.clone(),
                            name: org.name.clone(),
                        },
                        provider: key.provider,
                        key: key.key,
                    });
                }
            }
        }
        all
    };
    providers.set_org_keys(&keys);
    (core.workspace_above().org_keys_changed)(core);
}

fn model_keys(held: &Held) -> impl Iterator<Item = (&String, ModelKey)> {
    held.entries
        .iter()
        .filter(|(_, entry)| entry.kind == MODEL_KEY)
        .filter_map(|(id, entry)| Some((id, serde_json::from_value(entry.body.clone()).ok()?)))
}

#[cfg(any(test, feature = "testing"))]
pub(super) async fn sync_org(core: &Core, org: &AccountOrg, me: &Me) -> CoreResult<()> {
    let (server, _) = resolve_org(core, &org.id)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    sync_org_on(core, &server, org, me).await
}

pub(super) async fn sync_org_on(
    core: &Core,
    server: &ServerContext,
    org: &AccountOrg,
    me: &Me,
) -> CoreResult<()> {
    take_in_on(core, server, org, me).await?;
    let raw = raw_org_id(server, &org.id);
    let orgs = core.vault().orgs();
    if orgs
        .states
        .locked()
        .entry(server.server_id.clone())
        .or_default()
        .heard
        .insert(raw)
    {
        orgs.changed.notify_one();
    }
    Ok(())
}

/// Why the accounts server refused, in its own words.
fn refusal(said: &[u8]) -> String {
    serde_json::from_slice::<Value>(said)
        .ok()
        .and_then(|said| Some(said.get("error")?.get("message")?.as_str()?.to_owned()))
        .unwrap_or_else(|| String::from_utf8_lossy(said).into_owned())
}

/// The accounts server's answer for one org's vault.
enum Fetched {
    Vault(Option<Box<Remote>>),
    /// The account is in no such org.
    Gone,
    /// The account may not read it, in the server's words.
    Refused(String),
}

/// One org's vault from `server`, only what changed after `after` changes when given.
async fn fetch_on(
    server: &ServerContext,
    raw_org: &str,
    after: Option<i64>,
) -> CoreResult<Fetched> {
    let path = match after {
        Some(after) => format!("{}?after={after}", vault_path(raw_org)),
        None => vault_path(raw_org),
    };
    let answer = host_send_any_on(server, Method::GET, &path, None).await?;
    if answer.status() == StatusCode::NOT_FOUND {
        return Ok(Fetched::Gone);
    }
    let status = answer.status();
    let bytes = answer.bytes().await.map_err(|error| {
        CoreError::unreachable(&format!("the answer to {path} broke off"), &error)
    })?;
    if status == StatusCode::FORBIDDEN {
        return Ok(Fetched::Refused(refusal(&bytes)));
    }
    if !status.is_success() {
        return Err(format!(
            "the accounts server answered {status}: {}",
            String::from_utf8_lossy(&bytes)
        )
        .into());
    }
    let read: OrgVaultState =
        serde_json::from_slice::<serde_json::Value>(&bytes).and_then(serde_json::from_value)?;
    Ok(Fetched::Vault(read.vault.map(Box::new)))
}

/// All of one org's vault, or None when nobody made it yet.
async fn fetch_whole_on(server: &ServerContext, org: &AccountOrg) -> CoreResult<Option<Remote>> {
    let raw = raw_org_id(server, &org.id);
    match fetch_on(server, &raw, None).await? {
        Fetched::Vault(vault) => Ok(vault.map(|vault| *vault)),
        Fetched::Gone => Err(not_in(&org.name)),
        Fetched::Refused(why) => Err(why.into()),
    }
}

fn not_in(org: &str) -> CoreError {
    format!("The accounts server says the account is not in {org}").into()
}

/// Reads one org's vault on `server` and takes in what it holds: the hosts trusted with its key
/// and the key itself, sealed for each of them that waits and replaced when a host left, and every
/// entry.
async fn take_in_on(
    core: &Core,
    server: &ServerContext,
    org: &AccountOrg,
    me: &Me,
) -> CoreResult<()> {
    let raw = raw_org_id(server, &org.id);
    let before = core
        .vault()
        .orgs()
        .states
        .locked()
        .get(&server.server_id)
        .and_then(|state| state.orgs.get(&raw))
        .cloned()
        .unwrap_or_default();
    let mut held = before.held;
    let after = before.changes.filter(|_| held.key.is_some());
    let mut read = fetch_on(server, &raw, after).await?;
    if let Fetched::Vault(Some(vault)) = &read {
        let needs_pq_upgrade = me.pq.is_some()
            && vault
                .key
                .as_deref()
                .is_some_and(|w| !seal::is_v3_envelope(w));
        if vault.since.is_some() && replaces(org, vault, held.vetted, needs_pq_upgrade) {
            read = fetch_on(server, &raw, None).await?;
        }
    }
    let vault = match read {
        Fetched::Vault(vault) => vault,
        Fetched::Refused(why) => return Err(why.into()),
        Fetched::Gone => {
            if let Some(entry) = core
                .vault()
                .orgs()
                .states
                .locked()
                .get_mut(&server.server_id)
                .and_then(|state| state.orgs.get_mut(&raw))
            {
                entry.left = true;
                entry.changes = None;
            }
            return Err(not_in(&org.name));
        }
    };
    let Some(vault) = vault else {
        if held.generation > 0 {
            return Err(
                "the accounts server says the org has no vault, yet this host has read it".into(),
            );
        }
        set_on(core, &server.server_id, &raw, Org::default());
        return Ok(());
    };
    if !held.takes_generation(vault.generation) {
        return Err(format!(
            "the accounts server handed back generation {} of the org's key, older than the {} this host holds",
            vault.generation, held.generation
        )
        .into());
    }
    held.pins.refresh(&raw, &me.key, &vault, now());
    if let Some(secret) = &held.code {
        held.pins.introduced(&raw, me, &vault, secret, now());
        held.pins.refresh(&raw, &me.key, &vault, now());
    }
    let mut pq_keys = trust::pq_keys(&vault);
    let pq_ready = if let Some(pq) = me.pq.as_ref() {
        let advertised = trust::advertised_pq(&vault, &me.key);
        let ok = super::publish_pq_key_on(core, server, &me.host, pq, advertised).await;
        if ok {
            pq_keys.insert(me.key.clone(), pq.public().clone());
        }
        ok
    } else {
        false
    };
    let key = match (held.key, &vault.key) {
        (Some(key), _) if held.generation == vault.generation => {
            Some((key, held.vetted, held.proved))
        }
        (_, Some(wrapped)) => {
            let opened = open_wrap(wrapped, &raw, me, &vault, &held.pins);
            if opened.is_none() {
                eprintln!(
                    "sikemux core: an org's key came from a computer this one was not let in by"
                );
            }
            opened.map(|key| (key, true, false))
        }
        (_, None) => None,
    };
    let openers = (vault.holding.clone()).map(|openers| {
        openers
            .into_iter()
            .filter(|opener| opener.host_key != me.key)
            .collect()
    });
    let remade_at = vault.remade_at.clone();
    let member = (trust::listed(&vault)).and_then(|listed| listed.get(me.key.as_str()).copied());
    let then = match (key.is_some(), manages(org)) {
        (true, true) => "this one can let others in and replace the key",
        (true, false) => "this one can let others in",
        (false, _) => "this one can be let in",
    };
    let host_label = app_host(server);
    let full =
        member.and_then(|member| no_place(org, me, &vault, (&me.key, member), &host_label, then));
    let Some((key, vetted, proved)) = key else {
        let held = held.let_go(vault.generation);
        let code = (held.code.as_ref())
            .filter(|_| full.is_none())
            .and_then(|secret| Some(trust::code(&raw, &me.key, member?, secret)));
        set_on(
            core,
            &server.server_id,
            &raw,
            Org {
                held,
                status: OrgVaultStatus::Waiting,
                holders: vault.holders.len(),
                openers,
                remade_at,
                code,
                full,
                ..Org::default()
            },
        );
        return Ok(());
    };
    held.code = None;
    held.proved = proved || opens_any(&key, &raw, &vault);
    keep_pins_on(core, &server.server_id, &raw, &held.pins);
    // Past the most computers trusted, no other host takes this one's word or a key from it.
    let hands_on = full.is_none();
    if hands_on {
        add_vouches_on(core, server, org, &raw, me, &vault, &held.pins).await;
    }
    let sealable = sealable(&vault, &held.pins);
    // A rotation reseals every entry, so an answer at a new generation lists them all.
    let partial = vault.since.is_some() && held.generation == vault.generation;
    let mut ended = held.ended_after(&vault, partial);
    let needs_pq_upgrade = pq_ready
        && vault
            .key
            .as_deref()
            .is_some_and(|w| !seal::is_v3_envelope(w));
    let wants = replaces(org, &vault, vetted, needs_pq_upgrade);
    let replaces = hands_on && wants;
    let mut failed = full.clone().filter(|_| wants);
    if replaces {
        let change = Change {
            org: &raw,
            me,
            vault: &vault,
            key: &key,
            held: &held,
        };
        match rotate_on(
            core,
            server,
            &change,
            &sealable,
            &pq_keys,
            ended.clone(),
            Vec::new(),
        )
        .await
        {
            Ok(next) => {
                set_on(
                    core,
                    &server.server_id,
                    &raw,
                    Org {
                        held: Held {
                            made: remade_at.clone(),
                            ..next
                        },
                        status: OrgVaultStatus::Open,
                        holders: vault.holders.len(),
                        openers,
                        remade_at,
                        ..Org::default()
                    },
                );
                core.vault().orgs().wake();
                return Ok(());
            }
            Err(error) => {
                eprintln!("sikemux core: an org vault's key was not replaced: {error}");
                failed = Some(error.to_string());
            }
        }
    } else if vetted && hands_on {
        if needs_pq_upgrade {
            if let Err(error) =
                upgrade_own_wrap_on(core, server, &raw, me, &vault, &key, &pq_keys).await
            {
                eprintln!("sikemux core: an org vault's key wrap was not upgraded: {error}");
            }
        }
        if let Err(error) = add_keys_on(
            core, server, org, &raw, me, &vault, &key, &sealable, &pq_keys,
        )
        .await
        {
            eprintln!("sikemux core: an org vault's key was not handed on: {error}");
        }
    }
    let (mut entries, mut unreadable) = match partial {
        true => (held.entries.clone(), before.unreadable),
        false => Default::default(),
    };
    for gone in vault.ended.iter().filter(|_| partial) {
        entries.remove(&gone.id);
        unreadable.remove(&gone.id);
    }
    let shut = replaces && !(held.proved || vault.entries.is_empty());
    for entry in &vault.entries {
        match open_current(&key, &raw, &vault, &held, &ended, entry) {
            Some((_, body)) => {
                unreadable.remove(&entry.id);
                entries.insert(
                    entry.id.clone(),
                    Opened {
                        kind: entry.kind.clone(),
                        revision: entry.revision,
                        body,
                    },
                );
            }
            None => {
                eprintln!(
                    "sikemux core: entry {} of an org's vault is older than this host's copy or does not open, so the copy stays",
                    entry.id
                );
                if shut {
                    unreadable.insert(entry.id.clone());
                }
                match held.copy_of(&ended, entry) {
                    Some(kept) => {
                        entries
                            .entry(entry.id.clone())
                            .or_insert_with(|| kept.clone());
                    }
                    None if !is_memory(&entry.kind) => {
                        unreadable.insert(entry.id.clone());
                    }
                    None => {}
                }
            }
        }
    }
    ended.retain(|id, _| !entries.contains_key(id));
    set_on(
        core,
        &server.server_id,
        &raw,
        Org {
            held: Held {
                generation: vault.generation,
                key: Some(key),
                vetted,
                proved: held.proved,
                entries,
                ended,
                made: remade_at.clone(),
                pins: held.pins,
                code: None,
            },
            status: OrgVaultStatus::Open,
            holders: vault.holders.len(),
            changes: failed.is_none().then_some(vault.changes),
            failed,
            full,
            openers,
            remade_at,
            unreadable,
            ..Org::default()
        },
    );
    Ok(())
}

/// Whether this host replaces the key: a host that held it left, it is not known to have gone
/// only to hosts let in, or this host upgraded to hybrid PQ envelopes.
fn replaces(org: &AccountOrg, vault: &Remote, vetted: bool, needs_pq_upgrade: bool) -> bool {
    manages(org) && (vault.rotate || (org.active && (!vetted || needs_pq_upgrade)))
}

fn held_on(core: &Core, server_id: &ServerId, raw_org: &str) -> Held {
    core.vault()
        .orgs()
        .states
        .locked()
        .get(server_id)
        .and_then(|state| state.orgs.get(raw_org))
        .map(|org| org.held.clone())
        .unwrap_or_default()
}

#[cfg(any(test, feature = "testing"))]
pub(super) fn keep_from_before(core: &Core, org: &str, key: Key, generation: i64) {
    let Some((server, raw)) = resolve_org(core, org) else {
        return;
    };
    let held = Held {
        generation,
        key: Some(key),
        ..Held::default()
    };
    let org_vault = Org {
        held,
        status: OrgVaultStatus::Open,
        ..Org::default()
    };
    set_on(core, &server.server_id, &raw, org_vault);
}

#[cfg(any(test, feature = "testing"))]
pub(super) fn opened(core: &Core, org: &str) -> BTreeMap<String, (i64, Value)> {
    let Some((server, raw)) = resolve_org(core, org) else {
        return BTreeMap::new();
    };
    (held_on(core, &server.server_id, &raw).entries.into_iter())
        .map(|(id, entry)| (id, (entry.revision, entry.body)))
        .collect()
}

#[cfg(any(test, feature = "testing"))]
pub(super) fn full(core: &Core, org: &str) -> Option<String> {
    let (server, raw) = resolve_org(core, org)?;
    full_on(core, &server.server_id, &raw)
}

fn full_on(core: &Core, server_id: &ServerId, raw_org: &str) -> Option<String> {
    core.vault()
        .orgs()
        .states
        .locked()
        .get(server_id)
        .and_then(|state| state.orgs.get(raw_org))
        .and_then(|org| org.full.clone())
}

/// Why `host` can't be let in, and what would change that, when it is past the most computers
/// trusted. Said on `host` itself, or on one its code was pasted on, with what is `then` next.
fn no_place(
    org: &AccountOrg,
    me: &Me,
    vault: &Remote,
    (host, member): (&str, &str),
    host_label: &str,
    then: &str,
) -> Option<String> {
    let placed = trust::placed(vault)?;
    if placed.contains_key(host) {
        return None;
    }
    let earlier = (vault.hosts.iter().flatten())
        .take_while(|listed| listed.host_key != host)
        .filter(|listed| listed.member == member)
        .count();
    let over = (earlier + 1).saturating_sub(trust::COMPUTERS);
    let some = match over {
        0 => return None,
        1 => "one".to_owned(),
        over => over.to_string(),
    };
    let mine = trust::listed(vault)?.get(me.key.as_str()) == Some(&member);
    let (name, most) = (&org.name, trust::COMPUTERS);
    let why = match mine {
        true => format!("yours has {earlier} linked earlier. Once you remove {some} you don't use"),
        false => {
            format!("that member's has {earlier} linked earlier. Once they remove {some} they don't use")
        }
    };
    Some(format!(
        "{name}'s vault opens on at most {most} computers of one account, and {why} at {host_label}, {then}"
    ))
}

fn now() -> i64 {
    epoch_ms().cast_signed()
}

/// Keeps the hosts this host trusts with the org's key, before anything is sealed for them.
fn keep_pins_on(core: &Core, server_id: &ServerId, raw_org: &str, pins: &Pins) {
    if let Some(org) = core
        .vault()
        .orgs()
        .states
        .locked()
        .get_mut(server_id)
        .and_then(|state| state.orgs.get_mut(raw_org))
    {
        org.held.pins = pins.clone();
    }
}

/// The same, in the secret store too, so a core that stops halfway still knows.
async fn store_pins_on(
    core: &Core,
    server: &ServerContext,
    raw_org: &str,
    pins: &Pins,
) -> CoreResult<()> {
    keep_pins_on(core, &server.server_id, raw_org, pins);
    let account = core
        .vault()
        .orgs()
        .states
        .locked()
        .get(&server.server_id)
        .and_then(|state| state.account.clone());
    match account {
        Some(account) => keep_on(core, server, Some(&account)).await,
        None => Ok(()),
    }
}

/// Opens the key wrapped for this host, taking it only from itself or a holder it trusts, so no
/// server can hand over a key of its own making.
fn open_wrap(wrapped: &str, org: &str, me: &Me, vault: &Remote, pins: &Pins) -> Option<Key> {
    let trusted = (vault.holders.iter().map(String::as_str)).filter(|host| pins.hold(host));
    let holders = std::iter::once(me.key.as_str()).chain(trusted);
    if seal::is_v3_envelope(wrapped) {
        let pq = me.pq.as_ref()?;
        let context = wrap_context_v3(org, vault.generation, &me.key);
        return seal::unwrap_from_holder_v3(wrapped, &me.secret, pq, &context, holders);
    }
    let context = wrap_context(org, vault.generation, &me.key);
    seal::unwrap_from_holder(wrapped, &me.secret, &context, holders)
}

fn set_on(core: &Core, server_id: &ServerId, raw_org: &str, value: Org) {
    let orgs = core.vault().orgs();
    let seen = |org: &Org| (org.held.key.is_some(), org.held.entries.clone());
    let shown = |org: &Org| {
        (
            org.status,
            org.openers.clone(),
            org.remade_at.clone(),
            org.code.clone(),
            org.unreadable.clone(),
            org.failed.clone(),
            org.full.clone(),
            org.left,
        )
    };
    let (now, now_shown) = (seen(&value), shown(&value));
    let before = orgs
        .states
        .locked()
        .entry(server_id.clone())
        .or_default()
        .orgs
        .insert(raw_org.to_owned(), value);
    if before.as_ref().map(seen) != Some(now) {
        orgs.changed.notify_one();
    }
    if before.as_ref().map(shown) != Some(now_shown) {
        super::announce(core);
    }
}

fn is_memory(kind: &str) -> bool {
    [
        PROJECT_MEMORY,
        PROJECT_MEMORY_WAITING,
        PROJECT_MEMORY_DROPS,
        ORG_MEMORY,
        ORG_MEMORY_WAITING,
        ORG_MEMORY_DROPS,
    ]
    .contains(&kind)
}

/// What `entry` holds, as it was sealed and as read, when it opens under this generation's key
/// and is no older than this host's copy.
fn open_current(
    key: &Key,
    org: &str,
    vault: &Remote,
    held: &Held,
    ended: &BTreeMap<String, i64>,
    entry: &OrgVaultEntry,
) -> Option<(Vec<u8>, Value)> {
    let current =
        entry.generation == vault.generation && held.takes_entry(ended, &entry.id, entry.revision);
    current.then(|| open_entry(key, org, entry)).flatten()
}

fn opens_any(key: &Key, org: &str, vault: &Remote) -> bool {
    (vault.entries.iter())
        .any(|entry| entry.generation == vault.generation && open_entry(key, org, entry).is_some())
}

fn open_entry(key: &Key, org: &str, entry: &OrgVaultEntry) -> Option<(Vec<u8>, Value)> {
    let context = entry_context(
        org,
        &entry.id,
        &entry.kind,
        entry.generation,
        entry.revision,
    );
    let plain = seal::open_bound(key, &context, &entry.sealed)?;
    let body = serde_json::from_slice::<serde_json::Value>(&plain)
        .and_then(serde_json::from_value)
        .ok()?;
    Some((plain, body))
}

/// Seals `plain` for the write made at `read_at`, which the server stores one revision on.
pub(super) fn seal_entry(
    key: &Key,
    org: &str,
    id: &str,
    kind: &str,
    generation: i64,
    read_at: i64,
    plain: &[u8],
) -> CoreResult<String> {
    let context = entry_context(org, id, kind, generation, read_at + 1);
    seal::seal_bound(key, &context, plain)
        .ok_or_else(|| CoreError::from("an org vault entry could not be sealed"))
}

fn wrap_for(
    key: &Key,
    from: &Me,
    org: &str,
    generation: i64,
    host: &str,
    recipient_pq: Option<&PqPublicKey>,
) -> Option<OrgWrappedKey> {
    let public = seal::host_public(host)?;
    let wrapped = match recipient_pq {
        Some(pq) => seal::wrap_from_v3(
            key,
            &from.secret,
            &public,
            pq,
            &wrap_context_v3(org, generation, host),
        )?,
        None => seal::wrap_from(
            key,
            &from.secret,
            &public,
            &wrap_context(org, generation, host),
        )?,
    };
    Some(OrgWrappedKey {
        host_key: host.to_owned(),
        wrapped,
    })
}

async fn upgrade_own_wrap_on(
    core: &Core,
    server: &ServerContext,
    raw_org: &str,
    me: &Me,
    vault: &Remote,
    key: &Key,
    pq_keys: &HashMap<String, PqPublicKey>,
) -> CoreResult<()> {
    let Some(my_pq) = pq_keys.get(me.key.as_str()) else {
        return Ok(());
    };
    let Some(wrap) = wrap_for(key, me, raw_org, vault.generation, &me.key, Some(my_pq)) else {
        return Ok(());
    };
    let add = OrgVaultKeysAdd {
        generation: vault.generation,
        keys: vec![wrap],
        vouches: None,
        approved_only: Some(true),
    };
    let path = format!("{}/keys", vault_path(raw_org));
    host_request_on(core, server, Method::PUT, &path, Some(json!(add))).await?;
    Ok(())
}

/// The hosts this host may seal the key for besides itself: those it trusts that are listed.
fn sealable(vault: &Remote, pins: &Pins) -> BTreeSet<String> {
    (trust::listed(vault).iter().flatten())
        .map(|(host, _)| (*host).to_owned())
        .filter(|host| pins.hold(host))
        .collect()
}

/// Signs for the hosts this host trusts where the server holds no one's vouch that counts here.
async fn add_vouches_on(
    core: &Core,
    server: &ServerContext,
    org: &AccountOrg,
    raw_org: &str,
    me: &Me,
    vault: &Remote,
    pins: &Pins,
) {
    if !org.active {
        return;
    }
    let missing = pins.unvouched(raw_org, me, vault, manages(org), now());
    let path = format!("{}/vouches", vault_path(raw_org));
    for vouches in missing.chunks(WRAPS) {
        let put = json!(OrgVaultVouches {
            vouches: vouches.to_vec(),
        });
        if let Err(error) = host_request_on(core, server, Method::PUT, &path, Some(put)).await {
            eprintln!(
                "sikemux core: what this host says of an org's other hosts was not kept: {error}"
            );
        }
    }
}

/// Seals the key for each waiting host in `sealable`. A member's host seals it only for its own
/// account's hosts.
#[allow(clippy::too_many_arguments)]
async fn add_keys_on(
    core: &Core,
    server: &ServerContext,
    org: &AccountOrg,
    raw_org: &str,
    me: &Me,
    vault: &Remote,
    key: &Key,
    sealable: &BTreeSet<String>,
    pq_keys: &HashMap<String, PqPublicKey>,
) -> CoreResult<()> {
    let Some(listed) = trust::listed(vault) else {
        return Ok(());
    };
    let mine = listed.get(me.key.as_str());
    let keys: Vec<OrgWrappedKey> = (vault.waiting.iter())
        .filter(|host| sealable.contains(*host))
        .filter(|host| manages(org) || listed.get(host.as_str()) == mine)
        .filter_map(|host| {
            wrap_for(
                key,
                me,
                raw_org,
                vault.generation,
                host,
                pq_keys.get(host.as_str()),
            )
        })
        .collect();
    let path = format!("{}/keys", vault_path(raw_org));
    for keys in keys.chunks(WRAPS) {
        let add = OrgVaultKeysAdd {
            generation: vault.generation,
            keys: keys.to_vec(),
            vouches: None,
            approved_only: Some(true),
        };
        host_request_on(core, server, Method::PUT, &path, Some(json!(add))).await?;
    }
    Ok(())
}

/// An org's vault as this host read it and may change it.
struct Change<'a> {
    org: &'a str,
    me: &'a Me,
    vault: &'a Remote,
    key: &'a Key,
    held: &'a Held,
}

/// Replaces the key for this host, those in `sealable`, and one let in with it, sealing every
/// entry again under the new one. Past the most one request takes, the other hosts wait, and the
/// next round seals it for them. A project's entry that does not open goes back to the copy this
/// host holds, or out of the vault when it holds none, so nobody who may write one can keep the
/// key from being replaced. Where its key has opened nothing yet, it may not be the vault's, so it
/// replaces nothing.
async fn rotate_on(
    core: &Core,
    server: &ServerContext,
    change: &Change<'_>,
    sealable: &BTreeSet<String>,
    pq_keys: &HashMap<String, PqPublicKey>,
    mut ended: BTreeMap<String, i64>,
    let_in: Vec<OrgVaultVouchPut>,
) -> CoreResult<Held> {
    let Change {
        org,
        me,
        vault,
        key,
        held,
    } = *change;
    if !(held.proved || vault.entries.is_empty() || opens_any(key, org, vault)) {
        return Err(CoreError::from(
            "Nothing in the org's vault opens on this computer, so it can't replace the key. Another owner's or admin's computer can",
        ));
    }
    let next = seal::random_key().ok_or_else(|| CoreError::from("no randomness for the key"))?;
    let generation = vault.generation + 1;
    let own = std::iter::once(&me.key);
    let first = let_in.iter().map(|vouch| &vouch.host_key);
    let holders = vault.holders.iter().filter(|host| sealable.contains(*host));
    let mut given = BTreeSet::new();
    let keys = (own.chain(first).chain(holders).chain(sealable))
        .filter(|host| given.insert(*host))
        .filter_map(|host| wrap_for(&next, me, org, generation, host, pq_keys.get(host.as_str())))
        .take(WRAPS)
        .collect();
    let mut entries = Vec::new();
    let mut opened = BTreeMap::new();
    let mut drops = Vec::new();
    for entry in &vault.entries {
        let seal = |plain: &[u8]| {
            seal_entry(
                &next,
                org,
                &entry.id,
                &entry.kind,
                generation,
                entry.revision,
                plain,
            )
        };
        let resealed = match open_current(key, org, vault, held, &ended, entry) {
            Some((plain, body)) => Some((seal(&plain)?, body)),
            None if is_memory(&entry.kind) => match held
                .copy_of(&ended, entry)
                .filter(|kept| kept.kind == entry.kind && held.made == vault.remade_at)
            {
                Some(kept) => Some((seal(&serde_json::to_vec(&kept.body)?)?, kept.body.clone()))
                    .filter(|(sealed, _)| sealed.len() <= SEALED),
                None => None,
            },
            None => {
                return Err(CoreError::from(
                    "One of the org's keys does not open on this computer, or is older than the copy here. The vault's own key is replaced once it is removed",
                ))
            }
        };
        let Some((sealed, body)) = resealed else {
            drops.push(OrgVaultEntryRead {
                id: entry.id.clone(),
                revision: entry.revision,
            });
            continue;
        };
        entries.push(VaultEntryReseal {
            id: entry.id.clone(),
            sealed,
            revision: entry.revision,
        });
        opened.insert(
            entry.id.clone(),
            Opened {
                kind: entry.kind.clone(),
                revision: entry.revision + 1,
                body,
            },
        );
    }
    let gone: Vec<(String, i64)> = (drops.iter())
        .map(|drop| (drop.id.clone(), drop.revision + 1))
        .collect();
    let rotate = OrgVaultRotate {
        from: vault.generation,
        keys,
        entries,
        drops: Some(drops).filter(|drops| !drops.is_empty()),
        approved_only: Some(true),
        vouches: Some(let_in).filter(|vouches| !vouches.is_empty()),
    };
    let path = format!("{}/rotate", vault_path(org));
    host_request_on(core, server, Method::POST, &path, Some(json!(rotate))).await?;
    floor::end(&mut ended, gone);
    ended.retain(|id, _| !opened.contains_key(id));
    Ok(Held {
        generation,
        key: Some(next),
        vetted: true,
        proved: true,
        entries: opened,
        ended,
        made: held.made.clone(),
        pins: held.pins.clone(),
        code: None,
    })
}

/// The owning server, org, and this host's identity on that server.
async fn member_of(core: &Core, org_id: &str) -> CoreResult<(Arc<ServerContext>, AccountOrg, Me)> {
    let (server, raw) = resolve_org(core, org_id)
        .ok_or_else(|| CoreError::from("The account is not in that org"))?;
    let canonical = server.canonical_org_id(&raw);
    let org = server_orgs(&server)
        .unwrap_or_default()
        .into_iter()
        .find(|org| org.id == canonical || raw_org_id(&server, &org.id) == raw)
        .ok_or_else(|| CoreError::from("The account is not in that org"))?;
    let host = server
        .remote
        .host_key()
        .ok_or_else(|| CoreError::from("this host is not signed in"))?;
    let pq = super::ensure_host_pq_key(core, &host).await;
    Ok((server, org, Me::with_pq(&host, pq)))
}

/// The same, while the org's plan is paid.
async fn joined(core: &Core, org_id: &str) -> CoreResult<(Arc<ServerContext>, AccountOrg, Me)> {
    let (server, org, me) = member_of(core, org_id).await?;
    match org.active {
        true => Ok((server, org, me)),
        false => Err(format!(
            "{}'s Team plan has lapsed, so its vault is frozen",
            org.name
        )
        .into()),
    }
}

/// The same, when this host's account is an owner or admin there.
async fn managed(core: &Core, org_id: &str) -> CoreResult<(Arc<ServerContext>, AccountOrg, Me)> {
    let (server, org, me) = joined(core, org_id).await?;
    require_manager(&org)?;
    Ok((server, org, me))
}

fn require_manager(org: &AccountOrg) -> CoreResult<()> {
    match manages(org) {
        true => Ok(()),
        false => Err(format!("Only {}'s owners and admins change its vault", org.name).into()),
    }
}

/// Lets in the host that shows `code`: seals the key for it, and vouches for it to every other.
pub async fn let_in(core: &Arc<Core>, params: OrgLetIn) -> CoreResult<OrgLetInAnswer> {
    let _busy = core.vault().orgs().busy.lock().await;
    let (server, org, me) = joined(core, &params.org).await?;
    let answer = let_in_to_on(core, &server, &org, &me, &params.code).await?;
    if let Err(error) = settle(core).await {
        eprintln!("sikemux core: an org's vault was not read again: {error}");
    }
    Ok(answer)
}

#[cfg(any(test, feature = "testing"))]
pub(super) async fn let_in_to(
    core: &Core,
    org: &AccountOrg,
    me: &Me,
    code: &str,
) -> CoreResult<OrgLetInAnswer> {
    let (server, _) = resolve_org(core, &org.id)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    let_in_to_on(core, &server, org, me, code).await
}

pub(super) async fn let_in_to_on(
    core: &Core,
    server: &ServerContext,
    org: &AccountOrg,
    me: &Me,
    code: &str,
) -> CoreResult<OrgLetInAnswer> {
    let raw = raw_org_id(server, &org.id);
    let code = trust::Code::read(code)
        .ok_or_else(|| CoreError::from("That is not a whole code. Copy it again"))?;
    sync_org_on(core, server, org, me).await?;
    let mut held = held_on(core, &server.server_id, &raw);
    let vault = fetch_whole_on(server, org).await?;
    let (Some(key), Some(vault)) = (
        held.key,
        vault.filter(|vault| vault.generation == held.generation),
    ) else {
        return Err(format!("This computer does not hold {}'s key", org.name).into());
    };
    if let Some(why) = full_on(core, &server.server_id, &raw) {
        return Err(why.into());
    }
    if !held.vetted {
        let why = core
            .vault()
            .orgs()
            .states
            .locked()
            .get(&server.server_id)
            .and_then(|state| state.orgs.get(&raw))
            .and_then(|org| org.failed.clone())
            .map_or_else(String::new, |why| format!(": {why}"));
        return Err(format!(
            "An owner's or admin's computer has to replace {}'s key first{why}",
            org.name
        )
        .into());
    }
    held.pins.refresh(&raw, &me.key, &vault, now());
    let listed = trust::listed(&vault).unwrap_or_default();
    let (host, member) = listed
        .iter()
        .map(|(host, member)| (*host, *member))
        .find(|(host, member)| code.names(&raw, host, member))
        .ok_or_else(|| {
            CoreError::from(format!(
                "No computer of {}'s members shows that code now. Copy it again",
                org.name
            ))
        })?;
    if host == me.key {
        return Err("That is this computer's own code".into());
    }
    let mine = listed.get(me.key.as_str()) == Some(&member);
    if !manages(org) && !mine {
        return Err(format!(
            "That computer is another member's. Ask one of {}'s owners or admins to let it in",
            org.name
        )
        .into());
    }
    let host_label = app_host(server);
    if let Some(why) = no_place(
        org,
        me,
        &vault,
        (host, member),
        &host_label,
        "paste the code again",
    ) {
        return Err(why.into());
    }
    let placed = trust::placed(&vault).unwrap_or_default();
    if placed.get(host) != Some(&member) || !held.pins.takes(host, member) {
        return Err(format!(
            "{}'s vault is open on as many computers as it can be, of that account or in all. Once some that aren't used are removed at {host_label}, paste the code again",
            org.name
        )
        .into());
    }
    let answer = OrgLetInAnswer {
        computer: if mine {
            (vault.hosts.iter().flatten())
                .find(|listed| listed.host_key == host)
                .and_then(|listed| listed.computer.clone())
        } else {
            None
        },
        member: match mine {
            true => None,
            false => member_name_on(core, server, &raw, member).await,
        },
    };
    let sealed = vault.holders.iter().any(|holder| holder == host);
    let before = held.pins.clone();
    let at = held.pins.let_in(host, member, now());
    let introduction = trust::introduce(
        &raw,
        me,
        &vault,
        &held.pins,
        (host, member),
        at,
        &code.secret,
    )
    .ok_or_else(|| CoreError::from("this host's word could not be signed"))?;
    store_pins_on(core, server, &raw, &held.pins).await?;
    let waits = !sealed;
    let sent = send_let_in_on(
        core,
        server,
        org,
        &raw,
        me,
        (&vault, &key, &held),
        introduction,
        waits,
    )
    .await;
    if let Err(error) = sent {
        store_pins_on(core, server, &raw, &before).await?;
        return Err(error);
    }
    Ok(answer)
}

/// The org's member with that membership, by name.
async fn member_name_on(
    core: &Core,
    server: &ServerContext,
    raw_org: &str,
    member: &str,
) -> Option<String> {
    let registry = crate::server::account::shares::read_on(core, server).await?;
    let canonical = server.canonical_org_id(raw_org);
    let list = registry
        .orgs
        .into_iter()
        .find(|list| list.org == canonical || list.org == raw_org)?;
    let known = (list.members.into_iter()).find(|known| known.id == member)?;
    Some(known.name)
}

/// Hands the key to the host `introduction` lets in: sealed for it while it waits, else in a
/// replacement, which takes the key back from any host that got it otherwise.
#[allow(clippy::too_many_arguments)]
async fn send_let_in_on(
    core: &Core,
    server: &ServerContext,
    org: &AccountOrg,
    raw_org: &str,
    me: &Me,
    (vault, key, held): (&Remote, &Key, &Held),
    introduction: OrgVaultVouchPut,
    waits: bool,
) -> CoreResult<()> {
    let mut pq_keys = trust::pq_keys(vault);
    if let Some(pq) = me.pq.as_ref() {
        let advertised = trust::advertised_pq(vault, &me.key);
        if super::publish_pq_key_on(core, server, &me.host, pq, advertised).await {
            pq_keys.insert(me.key.clone(), pq.public().clone());
        }
    }
    if !waits && manages(org) {
        let sealable = sealable(vault, &held.pins);
        let change = Change {
            org: raw_org,
            me,
            vault,
            key,
            held,
        };
        let ended = held.ended_after(vault, false);
        let next = rotate_on(
            core,
            server,
            &change,
            &sealable,
            &pq_keys,
            ended,
            vec![introduction],
        )
        .await?;
        set_on(
            core,
            &server.server_id,
            raw_org,
            Org {
                held: next,
                status: OrgVaultStatus::Open,
                holders: vault.holders.len(),
                remade_at: vault.remade_at.clone(),
                ..Org::default()
            },
        );
        return Ok(());
    }
    if !waits {
        let path = format!("{}/vouches", vault_path(raw_org));
        let put = json!(OrgVaultVouches {
            vouches: vec![introduction],
        });
        host_request_on(core, server, Method::PUT, &path, Some(put)).await?;
        return Ok(());
    }
    let host = introduction.host_key.as_str();
    let wrap = wrap_for(key, me, raw_org, vault.generation, host, pq_keys.get(host))
        .ok_or_else(|| CoreError::from("the org's key could not be sealed for that computer"))?;
    let add = OrgVaultKeysAdd {
        generation: vault.generation,
        keys: vec![wrap],
        vouches: Some(vec![introduction]),
        approved_only: Some(true),
    };
    let path = format!("{}/keys", vault_path(raw_org));
    host_request_on(core, server, Method::PUT, &path, Some(json!(add))).await?;
    Ok(())
}

/// The org's vault open on this host, made first when it has none, for an owner or admin to
/// write to.
async fn writable_on(
    core: &Core,
    org_id: &str,
) -> CoreResult<(Arc<ServerContext>, AccountOrg, String, Held)> {
    let (server, org, me) = managed(core, org_id).await?;
    let raw = raw_org_id(&server, &org.id);
    sync_org_on(core, &server, &org, &me).await?;
    if org_status_on(core, &server.server_id, &raw) == OrgVaultStatus::Unmade {
        make_vault_on(core, &server, &raw, &me).await?;
    }
    let held = open_to_writes_on(core, &server.server_id, &org, &raw)?;
    Ok((server, org, raw, held))
}

/// The org's vault while it is open here and may be written to.
#[cfg(any(test, feature = "testing"))]
pub(super) fn open_to_writes(core: &Core, org: &AccountOrg) -> CoreResult<Held> {
    let (server, raw) = resolve_org(core, &org.id)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    open_to_writes_on(core, &server.server_id, org, &raw)
}

fn open_to_writes_on(
    core: &Core,
    server_id: &ServerId,
    org: &AccountOrg,
    raw_org: &str,
) -> CoreResult<Held> {
    let held = core
        .vault()
        .orgs()
        .states
        .locked()
        .get(server_id)
        .and_then(|state| state.orgs.get(raw_org))
        .filter(|held| held.status == OrgVaultStatus::Open)
        .cloned()
        .ok_or_else(|| {
            CoreError::from(format!(
                "This computer does not hold {}'s key yet. Paste its code on a computer that does",
                org.name
            ))
        })?;
    match held.unwritable() {
        Some(why) => Err(format!("{}'s vault key has to be replaced first{why}", org.name).into()),
        None => Ok(held.held),
    }
}

/// Makes the org's vault, its first key sealed for this host alone.
#[cfg(any(test, feature = "testing"))]
pub(super) async fn make_vault(core: &Core, org: &str, me: &Me) -> CoreResult<()> {
    let (server, raw) = resolve_org(core, org)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    make_vault_on(core, &server, &raw, me).await
}

pub(super) async fn make_vault_on(
    core: &Core,
    server: &ServerContext,
    raw_org: &str,
    me: &Me,
) -> CoreResult<()> {
    let my_pq = match me.pq.as_ref() {
        Some(pq) if super::publish_pq_key_on(core, server, &me.host, pq, None).await => {
            Some(pq.public())
        }
        _ => None,
    };
    let key = seal::random_key().ok_or_else(|| CoreError::from("no randomness for the key"))?;
    let create = OrgVaultCreate {
        key: wrap_for(&key, me, raw_org, 1, &me.key, my_pq)
            .map(|wrap| wrap.wrapped)
            .ok_or_else(|| CoreError::from("the org's key could not be wrapped"))?,
        approved_only: Some(true),
    };
    host_request_on(
        core,
        server,
        Method::POST,
        &vault_path(raw_org),
        Some(json!(create)),
    )
    .await?;
    set_on(
        core,
        &server.server_id,
        raw_org,
        Org {
            held: Held {
                generation: 1,
                key: Some(key),
                vetted: true,
                proved: true,
                ..Held::default()
            },
            status: OrgVaultStatus::Open,
            holders: 1,
            ..Org::default()
        },
    );
    Ok(())
}

fn org_status_on(core: &Core, server_id: &ServerId, raw_org: &str) -> OrgVaultStatus {
    core.vault()
        .orgs()
        .states
        .locked()
        .get(server_id)
        .and_then(|state| state.orgs.get(raw_org))
        .map(|held| held.status)
        .unwrap_or_default()
}

/// After a change: takes the vault in again and hands its keys on at once.
async fn settle(core: &Arc<Core>) -> CoreResult<()> {
    round(core).await?;
    super::announce(core);
    Ok(())
}

pub async fn add_model_key(core: &Arc<Core>, params: OrgModelKeyAdd) -> CoreResult<()> {
    let provider = catalogue()
        .iter()
        .find(|provider| provider.id == params.provider && provider.key.is_some())
        .ok_or_else(|| {
            CoreError::from(format!(
                "{} is not a provider Sikemux keeps keys of",
                params.provider
            ))
        })?;
    let key = params.key.trim();
    if key.is_empty() {
        return Err(format!("Enter {}'s key", provider.label).into());
    }
    let _busy = core.vault().orgs().busy.lock().await;
    let (server, _org, raw, held) = writable_on(core, &params.org).await?;
    let vault_key = held
        .key
        .ok_or_else(|| CoreError::from("the org's key is not open"))?;
    let found = model_keys(&held)
        .find(|(_, model)| model.provider == params.provider)
        .map(|(id, _)| {
            (
                id.clone(),
                held.entries.get(id).map_or(0, |entry| entry.revision),
            )
        });
    let (id, revision) = match found {
        Some(found) => found,
        None => (new_id()?, 0),
    };
    let body = ModelKey {
        provider: params.provider,
        key: key.to_owned(),
        limited_to: None,
    };
    let put = OrgVaultEntryPut {
        kind: MODEL_KEY.to_owned(),
        generation: held.generation,
        sealed: seal_entry(
            &vault_key,
            &raw,
            &id,
            MODEL_KEY,
            held.generation,
            revision,
            &serde_json::to_vec(&body)?,
        )?,
        revision,
        checked: None,
    };
    let path = format!("{}/entries/{id}", vault_path(&raw));
    host_request_on(core, &server, Method::PUT, &path, Some(json!(put))).await?;
    settle(core).await
}

pub async fn remove_entry(core: &Arc<Core>, params: OrgEntryParams) -> CoreResult<()> {
    let _busy = core.vault().orgs().busy.lock().await;
    let (server, org, _) = member_of(core, &params.org).await?;
    require_manager(&org)?;
    let raw = raw_org_id(&server, &org.id);
    let vault = fetch_whole_on(&server, &org).await?;
    let entry = (vault.iter().flat_map(|vault| &vault.entries))
        .find(|entry| entry.id == params.id)
        .ok_or_else(|| CoreError::from("The org's vault has no such entry"))?;
    let path = format!(
        "{}/entries/{}?revision={}",
        vault_path(&raw),
        params.id,
        entry.revision
    );
    host_request_on(core, &server, Method::DELETE, &path, None).await?;
    settle(core).await
}

/// Makes the org's vault again, empty, under a new key only this host holds, when no computer
/// can open it: none holds the key, or none that would let this one in is online.
pub async fn remake(core: &Arc<Core>, params: OrgParams) -> CoreResult<()> {
    let _busy = core.vault().orgs().busy.lock().await;
    let (server, org, me) = managed(core, &params.org).await?;
    let raw = raw_org_id(&server, &org.id);
    sync_org_on(core, &server, &org, &me).await?;
    let held = core
        .vault()
        .orgs()
        .states
        .locked()
        .get(&server.server_id)
        .and_then(|state| state.orgs.get(&raw))
        .cloned()
        .unwrap_or_default();
    if held.status != OrgVaultStatus::Waiting {
        return Err(format!(
            "This computer can open {}'s vault, so there is nothing to make again",
            org.name
        )
        .into());
    }
    if let Some(why) = held.full {
        return Err(why.into());
    }
    let Some(openers) = &held.openers else {
        return Err(format!(
            "The accounts server does not say yet which computers hold {}'s key, so it cannot make the vault again",
            org.name
        )
        .into());
    };
    if let Some(opener) = openers.iter().find(|opener| opener.online) {
        let host_label = if opener.yours {
            opener.computer.clone()
        } else if let Some(member) = opener.member.as_deref() {
            format!("A host of {member}'s")
        } else {
            "Another org host".to_owned()
        };
        return Err(format!(
            "{host_label} holds {}'s key and is online now. Paste this computer's code there; make the vault again only once no computer that holds it is left",
            org.name
        )
        .into());
    }
    let my_pq = match me.pq.as_ref() {
        Some(pq) if super::publish_pq_key_on(core, &server, &me.host, pq, None).await => {
            Some(pq.public())
        }
        _ => None,
    };
    let key = seal::random_key().ok_or_else(|| CoreError::from("no randomness for the key"))?;
    let generation = held.held.generation + 1;
    let remake = OrgVaultRemake {
        from: held.held.generation,
        key: wrap_for(&key, &me, &raw, generation, &me.key, my_pq)
            .map(|wrap| wrap.wrapped)
            .ok_or_else(|| CoreError::from("the org's key could not be wrapped"))?,
        approved_only: Some(true),
    };
    let path = format!("{}/remake", vault_path(&raw));
    let pins = held.held.pins.cleared(now());
    store_pins_on(core, &server, &raw, &pins).await?;
    let answer = host_request_on(core, &server, Method::POST, &path, Some(json!(remake))).await?;
    let made = (answer.bytes().await.ok())
        .and_then(|bytes| {
            serde_json::from_slice::<serde_json::Value>(&bytes)
                .and_then(serde_json::from_value::<OrgVaultState>)
                .ok()
        })
        .and_then(|state| state.vault)
        .and_then(|vault| vault.remade_at);
    if made.is_some() {
        set_on(
            core,
            &server.server_id,
            &raw,
            Org {
                held: Held {
                    generation,
                    key: Some(key),
                    vetted: true,
                    proved: true,
                    made,
                    pins,
                    ..Held::default()
                },
                status: OrgVaultStatus::Open,
                holders: 1,
                ..Org::default()
            },
        );
    }
    settle(core).await
}

pub fn shown(core: &Core) -> Vec<ShownOrgVault> {
    let states = core.vault().orgs().states.locked();
    let mut out = Vec::new();
    for server in core.servers().list() {
        let orgs = server_orgs(&server).unwrap_or_default();
        let state = states.get(&server.server_id);
        for org in orgs.iter().filter(|org| !org.hidden) {
            let raw = raw_org_id(&server, &org.id);
            let held = state
                .and_then(|state| state.orgs.get(&raw))
                .cloned()
                .unwrap_or_default();
            let model_keys = model_keys(&held.held)
                .filter(|_| !held.left)
                .map(|(id, key)| {
                    let label = catalogue()
                        .iter()
                        .find(|provider| provider.id == key.provider)
                        .map_or_else(|| key.provider.clone(), |provider| provider.label.clone());
                    let route = OrgKey {
                        org: ProviderOrg {
                            id: org.id.clone(),
                            name: org.name.clone(),
                        },
                        provider: key.provider.clone(),
                        key: String::new(),
                    }
                    .route();
                    ShownOrgModelKey {
                        id: id.clone(),
                        provider: key.provider,
                        label,
                        route,
                    }
                })
                .collect();
            let writes = manages(org) && org.active;
            let openers: Vec<ShownOrgOpener> = (held.openers.iter().flatten())
                .filter(|_| held.status == OrgVaultStatus::Waiting)
                .map(|opener| ShownOrgOpener {
                    host: if opener.yours {
                        opener.computer.clone()
                    } else {
                        "Org host".to_owned()
                    },
                    whose: opener.member.clone().filter(|_| !opener.yours),
                    yours: opener.yours,
                    owner: opener.role == crate::accounts::protocol::OrgRole::Owner,
                    online: opener.online,
                    last_online: (opener.last_seen_at.as_deref())
                        .and_then(crate::accounts::live::parse_rfc3339),
                })
                .collect();
            out.push(ShownOrgVault {
                org: org.id.clone(),
                name: org.name.clone(),
                status: held.status,
                holders: held.holders,
                active: org.active,
                writes,
                model_keys,
                unreadable: (held.unreadable.into_iter())
                    .filter(|_| manages(org))
                    .collect(),
                failed: held.failed,
                full: held.full.clone(),
                remakes: writes
                    && held.full.is_none()
                    && held.status == OrgVaultStatus::Waiting
                    && held.openers.is_some()
                    && !openers.iter().any(|opener| opener.online),
                openers,
                remade_at: (held.remade_at.as_deref())
                    .and_then(crate::accounts::live::parse_rfc3339),
                code: held.code,
            });
        }
    }
    out
}

/// A project's store of rules and knowledge in an org's vault, which agents read.
pub const PROJECT_MEMORY: &str = "project-memory";
/// One member's rules for a project, waiting for an owner or admin to keep or drop them; the
/// server lets only that member write them.
pub const PROJECT_MEMORY_WAITING: &str = "project-memory-waiting";
/// The waiting rules of a project that an owner or admin dropped; only they may write it.
pub const PROJECT_MEMORY_DROPS: &str = "project-memory-drops";
/// The org's own store of rules and knowledge, which agents read in every project of the org.
pub const ORG_MEMORY: &str = "org-memory";
/// One member's notes for the org's own store, waiting while its owners and admins approve rules.
pub const ORG_MEMORY_WAITING: &str = "org-memory-waiting";
/// The waiting notes for the org's own store that an owner's or admin's host dropped.
pub const ORG_MEMORY_DROPS: &str = "org-memory-drops";

/// Where the org's vault keeps `kind` of the project the server knows as `project`, as the
/// server works it out.
pub fn project_entry_id(kind: &str, project: &str) -> String {
    entry_id(&format!("{kind}|{project}"))
}

/// Where the org's vault keeps the waiting rules of `kind` of `member`, a membership in the org,
/// for the project the server knows as `project`.
pub fn waiting_entry_id(kind: &str, project: &str, member: &str) -> String {
    entry_id(&format!("{kind}|{project}|{member}"))
}

fn entry_id(of: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(of.as_bytes());
    hex::encode(digest.into_iter().take(16).collect::<Vec<u8>>())
}

/// An entry of an org's vault as this host last read it.
#[derive(Clone, Debug, PartialEq)]
pub struct Read {
    pub revision: i64,
    pub body: Value,
}

/// What this host holds of one id in an org's vault.
pub struct Reading {
    /// When the vault was last made again, as the accounts server said; an entry read under
    /// another of these came from a vault that is gone.
    pub made: Option<String>,
    /// None when the vault has no such entry.
    pub entry: Option<Read>,
}

/// Entry `id` of `org`'s vault: None while this host holds no key to it.
pub fn read(core: &Core, org: &str, id: &str) -> Option<Reading> {
    let (server, raw) = resolve_org(core, org)?;
    let states = core.vault().orgs().states.locked();
    let org = states
        .get(&server.server_id)
        .and_then(|state| state.orgs.get(&raw))
        .filter(|org| org.held.key.is_some() && !org.left)?;
    Some(Reading {
        made: org.held.made.clone(),
        entry: org.held.entries.get(id).map(|entry| Read {
            revision: entry.revision,
            body: entry.body.clone(),
        }),
    })
}

/// Evicts cached org-vault entries belonging to a revoked/archived org project from RAM and
/// re-seals the persisted entries file without them.
pub async fn evict_project_cache(
    core: &Core,
    org: &str,
    project_keys: &[String],
    member_ids: &[String],
) {
    let Some((server, raw)) = resolve_org(core, org) else {
        return;
    };
    let mut ids: Vec<String> = Vec::new();
    for key in project_keys {
        if key.is_empty() {
            continue;
        }
        ids.push(project_entry_id(PROJECT_MEMORY, key));
        ids.push(project_entry_id(PROJECT_MEMORY_DROPS, key));
        for member in member_ids {
            if !member.is_empty() {
                ids.push(waiting_entry_id(PROJECT_MEMORY_WAITING, key, member));
            }
        }
    }
    if ids.is_empty() {
        return;
    }
    let _busy = core.vault().orgs().busy.lock().await;
    let (changed, account) = {
        let mut states = core.vault().orgs().states.locked();
        let Some(state) = states.get_mut(&server.server_id) else {
            return;
        };
        let account = state.account.clone();
        let Some(org_state) = state.orgs.get_mut(&raw) else {
            return;
        };
        let mut removed = false;
        for id in &ids {
            removed |= org_state.held.entries.remove(id).is_some();
            removed |= org_state.held.ended.remove(id).is_some();
            removed |= org_state.unreadable.remove(id);
        }
        if removed {
            org_state.changes = None;
        }
        (removed, account)
    };
    if changed {
        let _ = keep_on(core, &server, account.as_deref()).await;
        core.vault().orgs().changed.notify_one();
    }
}

/// Immediately drops cached PDEK/key material and all cached vault entries for an org whose
/// membership was revoked, persisting the cleared state to the secret store and entries folder.
pub async fn evict_org_cache(core: &Core, org: &str) {
    let Some((server, raw)) = resolve_org(core, org) else {
        return;
    };
    let _busy = core.vault().orgs().busy.lock().await;
    let (changed, account) = {
        let mut states = core.vault().orgs().states.locked();
        let Some(state) = states.get_mut(&server.server_id) else {
            return;
        };
        let account = state.account.clone();
        let Some(org_state) = state.orgs.get_mut(&raw) else {
            return;
        };
        let had_data = org_state.held.key.is_some()
            || !org_state.held.entries.is_empty()
            || !org_state.unreadable.is_empty()
            || !org_state.left;
        org_state.held = std::mem::take(&mut org_state.held).let_go(0);
        org_state.status = OrgVaultStatus::Waiting;
        org_state.unreadable.clear();
        org_state.openers = None;
        org_state.changes = None;
        org_state.left = true;
        state.heard.remove(&raw);
        (had_data, account)
    };
    if changed {
        let _ = keep_on(core, &server, account.as_deref()).await;
        core.vault().orgs().changed.notify_one();
    }
}

/// Whether this host holds the key to `org`'s vault, so the org's entries can be read and
/// written; None while it holds one it may not use now, or holds none and the accounts server has
/// not answered for the vault yet.
pub fn holds_key(core: &Core, org: &str) -> Option<bool> {
    let (server, raw) = resolve_org(core, org)?;
    let states = core.vault().orgs().states.locked();
    let state = states.get(&server.server_id)?;
    match state.orgs.get(&raw).filter(|org| org.held.key.is_some()) {
        Some(held) => (!held.left).then_some(true),
        None => state.heard.contains(&raw).then_some(false),
    }
}

pub fn held_key(core: &Core, org: &str) -> Option<(i64, Key)> {
    let (server, raw) = resolve_org(core, org)?;
    let states = core.vault().orgs().states.locked();
    let org = states
        .get(&server.server_id)
        .and_then(|state| state.orgs.get(&raw))
        .filter(|org| !org.left)?;
    Some((org.held.generation, org.held.key?))
}

/// Makes `org`'s vault when nobody has yet, from an owner's or admin's host.
pub async fn make(core: &Arc<Core>, org: &str) -> CoreResult<()> {
    let Some((server, raw)) = resolve_org(core, org) else {
        return Err("The account is not in that org".into());
    };
    if org_status_on(core, &server.server_id, &raw) != OrgVaultStatus::Unmade {
        return Ok(());
    }
    let _busy = core.vault().orgs().busy.lock().await;
    writable_on(core, org).await?;
    settle(core).await
}

/// Whether this host's account manages `org` on its owning server.
pub fn manages_org(core: &Core, org: &str) -> bool {
    let Some((server, raw)) = resolve_org(core, org) else {
        return false;
    };
    let canonical = server.canonical_org_id(&raw);
    server_orgs(&server)
        .unwrap_or_default()
        .iter()
        .any(|known| {
            (known.id == canonical || raw_org_id(&server, &known.id) == raw) && manages(known)
        })
}

pub enum Put {
    /// Written at this revision.
    Written(i64),
    /// Another host wrote it after `revision`; read it again and redo the change.
    Stale,
    /// The server will not take it, saying why in words for the person.
    Refused(String),
}

/// Where an entry was read: its revision (0 for none), and when the vault it came from was last
/// made again.
#[derive(Clone, Debug, PartialEq)]
pub struct At {
    pub revision: i64,
    pub made: Option<String>,
}

/// Writes a project's entry of `kind` over the one read `at`, and reads the vault again. Stale
/// once the vault was made again since, or once any entry in `checked` has moved on from the
/// revision given beside it.
pub async fn put_project(
    core: &Core,
    org: &str,
    kind: &str,
    id: &str,
    at: &At,
    body: &Value,
    checked: &[(String, i64)],
) -> CoreResult<Put> {
    if !is_memory(kind) {
        return Err(format!("a store of rules is never of kind {kind}").into());
    }
    let (server, raw) = resolve_org(core, org)
        .ok_or_else(|| CoreError::from("this host holds no key to the org's vault"))?;
    let _busy = core.vault().orgs().busy.lock().await;
    let (generation, key, revision) = {
        let states = core.vault().orgs().states.locked();
        let org_state = states
            .get(&server.server_id)
            .and_then(|state| state.orgs.get(&raw))
            .filter(|org| !org.left);
        if let Some(why) = org_state.and_then(Org::unwritable) {
            return Err(format!("the org's key has to be replaced first{why}").into());
        }
        let held = org_state.map(|org| org.held.clone()).unwrap_or_default();
        if held.made != at.made {
            return Ok(Put::Stale);
        }
        let added_after = (at.revision == 0 && !held.entries.contains_key(id))
            .then(|| held.ended.get(id).copied())
            .flatten();
        (
            held.generation,
            held.key
                .ok_or_else(|| CoreError::from("this host holds no key to the org's vault"))?,
            added_after.unwrap_or(at.revision),
        )
    };
    let put = OrgVaultEntryPut {
        kind: kind.to_owned(),
        generation,
        sealed: seal_entry(
            &key,
            &raw,
            id,
            kind,
            generation,
            revision,
            &serde_json::to_vec(body)?,
        )?,
        revision,
        checked: (!checked.is_empty()).then(|| {
            (checked.iter())
                .map(|(id, revision)| OrgVaultEntryRead {
                    id: id.clone(),
                    revision: *revision,
                })
                .collect()
        }),
    };
    let path = format!("{}/entries/{id}", vault_path(&raw));
    let upload = super::super::account::api::Upload {
        bytes: serde_json::to_vec(&put)?,
        content_type: "application/json".into(),
        headers: Vec::new(),
    };
    let answer = host_send_any_on(&server, Method::PUT, &path, Some(upload)).await?;
    let status = answer.status();
    let outcome = if status == StatusCode::CONFLICT {
        Put::Stale
    } else if status.is_success() {
        let raw_bytes = answer.bytes().await.map_err(|error| {
            CoreError::unreachable(&format!("the answer to {path} broke off"), &error)
        })?;
        let written: OrgVaultEntry = serde_json::from_slice::<serde_json::Value>(&raw_bytes)
            .and_then(serde_json::from_value)?;
        let orgs = core.vault().orgs();
        if let Some(held) = orgs
            .states
            .locked()
            .get_mut(&server.server_id)
            .and_then(|state| state.orgs.get_mut(&raw))
        {
            held.held.entries.insert(
                id.to_owned(),
                Opened {
                    kind: kind.to_owned(),
                    revision: written.revision,
                    body: body.clone(),
                },
            );
        }
        Put::Written(written.revision)
    } else if status.is_client_error() && !answers_later(status) {
        Put::Refused(refusal(&answer.bytes().await.unwrap_or_default()))
    } else {
        return Err(format!("the accounts server answered {status}").into());
    };
    let canonical = server.canonical_org_id(&raw);
    if let Some(known) = server_orgs(&server)
        .unwrap_or_default()
        .into_iter()
        .find(|known| known.id == canonical || raw_org_id(&server, &known.id) == raw)
    {
        if let Some(host) = server.remote.host_key() {
            let pq = super::ensure_host_pq_key(core, &host).await;
            sync_org_on(core, &server, &known, &Me::with_pq(&host, pq)).await?;
        }
    }
    Ok(outcome)
}

/// A refusal the server takes back by itself: an expired sign-in, or too many writes at once.
fn answers_later(status: StatusCode) -> bool {
    [
        StatusCode::UNAUTHORIZED,
        StatusCode::REQUEST_TIMEOUT,
        StatusCode::TOO_MANY_REQUESTS,
    ]
    .contains(&status)
}

fn new_id() -> CoreResult<String> {
    seal::random_key()
        .map(|bytes| hex::encode(&bytes[..16]))
        .ok_or_else(|| CoreError::from("no randomness for an entry's id"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_pins_drops_cached_org_key() {
        let service = format!("sikemux-org-vaults-test-{}", std::process::id());
        let keys = Keys {
            account: "account".to_owned(),
            orgs: BTreeMap::from([(
                "org".to_owned(),
                KeptKey {
                    generation: 2,
                    key: Some([7; 32]),
                    vetted: true,
                    proved: true,
                    made: None,
                    pins: Pins::default(),
                    code: None,
                },
            )]),
        };
        let mut pins = Pins::default();
        pins.let_in("host", "member", 1);
        let text = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&keys).unwrap());
        sikemux_keychain::write(&service, ITEM, &text).unwrap();
        sikemux_keychain::write(
            &service,
            &pins_item("account", "org"),
            &pins.text().unwrap(),
        )
        .unwrap();
        let read = read_keys(&service).unwrap().unwrap();
        assert_eq!(read.orgs["org"].key, Some([7; 32]));
        assert!(read.orgs["org"].pins == pins);
        sikemux_keychain::delete(&service, &pins_item("account", "org")).unwrap();
        let without = read_keys(&service).unwrap().unwrap();
        assert_eq!(without.orgs["org"].key, None);
        sikemux_keychain::delete(&service, ITEM).unwrap();
    }

    #[test]
    fn shared_golden_vector_org_vault_ids_and_contexts() {
        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../server/protocol/vectors/org-share-keys.json"
        ));
        let vec: serde_json::Value =
            serde_json::from_str(raw).expect("parse shared org-share-keys.json");

        for case in vec["projectShareKeys"].as_array().unwrap() {
            let share_key = case["shareKey"].as_str().unwrap();
            assert_eq!(
                project_entry_id("project-memory", share_key),
                case["memoryEntryId"].as_str().unwrap()
            );
            assert_eq!(
                waiting_entry_id("project-memory-waiting", share_key, "mem_alice_01"),
                case["waitingEntryId"].as_str().unwrap()
            );
        }

        let wrap = &vec["orgVaultKeyWrap"];
        assert_eq!(
            wrap_context(
                wrap["orgId"].as_str().unwrap(),
                wrap["generation"].as_i64().unwrap(),
                wrap["holderHostKey"].as_str().unwrap(),
            ),
            wrap["contextV2"].as_str().unwrap()
        );
        assert_eq!(
            wrap_context_v3(
                wrap["orgId"].as_str().unwrap(),
                wrap["generation"].as_i64().unwrap(),
                wrap["holderHostKey"].as_str().unwrap(),
            ),
            wrap["contextV3"].as_str().unwrap()
        );

        let entry = &vec["orgVaultEntry"];
        assert_eq!(
            entry_context(
                entry["orgId"].as_str().unwrap(),
                entry["entryId"].as_str().unwrap(),
                entry["kind"].as_str().unwrap(),
                entry["generation"].as_i64().unwrap(),
                entry["revision"].as_i64().unwrap(),
            ),
            entry["aad"].as_str().unwrap()
        );
    }
}
