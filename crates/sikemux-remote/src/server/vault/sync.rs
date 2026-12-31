//! Keeps this host's copy and the account's vault in step: makes the vault when the account
//! has none, wraps its key for hosts that join, replaces it when one leaves, moves this host's
//! sign-ins in, writes back what changed here and takes in what changed elsewhere.

use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Method;
use serde_json::json;
use sikemux_plugin_api::vault::{Book, SignIn};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::accounts::protocol::DeviceList;
use crate::accounts::vault::{
    Vault as Remote, VaultCreate, VaultEntry, VaultEntryPut, VaultEntryReseal, VaultHostMode,
    VaultKeysAdd, VaultRotate, VaultState, VaultUse, VaultUsesAdd, VaultVouches, WrappedKey,
};

use super::super::account::api::{as_host_on, host_request_on};
use super::super::{connection::blocking, Core, CoreError, CoreResult};
use super::floor::{self, Floor};
use super::hosts;
use super::local::{self, Applied, Local, Mark, Marks};
use super::seal::{self, Key, PqKeyPair, PqPublicKey};
use super::trust::{self, Me, Pins};
use super::{announce, Body, Entry, State, Status};

/// How often the vault is read again with nothing to wake it, its uses sent and the access
/// tokens this host hands on renewed.
const TICK: Duration = Duration::from_secs(60);
/// A burst of changes, such as a sign-in writing several secrets, is taken in one go.
const SETTLE: Duration = Duration::from_secs(2);
/// An access token handed on is renewed this long before it runs out.
const RENEW_AHEAD_MS: u64 = 10 * 60 * 1000;
const RENEW_RETRY_MS: u64 = 60 * 60 * 1000;
const RECOVERY_HOLDER: &str = "recovery";

pub async fn run(core: Weak<Core>) {
    let Some(wake) = core.upgrade().map(|core| core.vault().wake.clone()) else {
        return;
    };
    if let Some(core) = core.upgrade() {
        keep_to_rules(&core).await;
    }
    loop {
        if tokio::time::timeout(TICK, wake.notified()).await.is_ok() {
            tokio::time::sleep(SETTLE).await;
        }
        let Some(core) = core.upgrade() else { return };
        let awaiting = std::mem::take(&mut *core.vault().awaiting.locked());
        let ended = match round(&core).await {
            Ok(()) => {
                core.vault().state.locked().failures = 0;
                Ok(())
            }
            Err(error) => Err(failed(&core, &error)),
        };
        for waiter in awaiting {
            let _ = waiter.send(ended);
        }
    }
}

/// Rounds that may fail before Settings says so: one lost to the network for a moment, as
/// when the Mac wakes, comes right on the next.
const FAILURES_SHOWN: u32 = 3;

fn failed(core: &Core, error: &CoreError) -> &'static str {
    eprintln!("sikemux core: the account vault did not sync: {error}");
    let said = if error.is_unreachable() {
        "Can't reach Sikemux's server. Trying again."
    } else {
        "The account vault could not sync. Trying again."
    };
    let changed = {
        let mut state = core.vault().state.locked();
        state.failures = state.failures.saturating_add(1);
        let failed = Status::Failed(said.to_owned());
        let shown = state.failures >= FAILURES_SHOWN
            && state.status != failed
            && state.status != Status::Waiting;
        if shown {
            state.status = failed;
        }
        shown
    };
    if changed {
        announce(core);
    }
    said
}

fn books(core: &Core) -> Vec<(String, PathBuf, &'static dyn Book)> {
    (core.remote_above().vault_books)(core)
}

fn rfc3339(ms: u64) -> String {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .ok()
        .and_then(|at| at.format(&Rfc3339).ok())
        .unwrap_or_default()
}

fn new_id() -> CoreResult<String> {
    seal::random_key()
        .map(|bytes| hex::encode(&bytes[..16]))
        .ok_or_else(|| CoreError::from("no randomness for a vault entry's id"))
}

async fn round(core: &Arc<Core>) -> CoreResult<()> {
    let server = core.servers().primary_for_cloud_only("account_vault");
    let (Some(account), Some(host), true) = (
        server.remote.owner(),
        server.remote.host_key(),
        server.remote.signed_in_api().is_some(),
    ) else {
        let mut state = core.vault().state.locked();
        if state.account.is_some() || state.status != Status::Off {
            *state = State::default();
            drop(state);
            announce(core);
        }
        return Ok(());
    };
    let me = host.public().to_string();
    let moved = core.vault().state.locked().account.as_deref() != Some(account.as_str());
    if moved {
        let reading = account.clone();
        let data_dir = core.data_dir().clone();
        let (recovery_text, kept, rules) = blocking(move || {
            let kept = local::kept_uses::<KeptUse>(data_dir.as_deref())
                .filter(|kept| kept.account == reading)
                .map(|kept| kept.uses)
                .unwrap_or_default();
            let rules = local::read(data_dir.as_deref())
                .filter(|local| local.account == reading)
                .map(|local| local.rules)
                .unwrap_or_default();
            Ok((local::recovery(&reading), kept, rules))
        })
        .await?;
        let mut uses: BTreeMap<String, u64> = BTreeMap::new();
        for kept in kept {
            let last = uses.entry(kept.entry).or_default();
            *last = (*last).max(kept.last);
        }
        *core.vault().state.locked() = State {
            account: Some(account.clone()),
            me: Some(me.clone()),
            rules,
            recovery_text,
            opened_at: epoch_ms(),
            uses,
            ..State::default()
        };
    }
    let secret = seal::host_secret(&host);
    let Some(key) = open(core, &account, &me, &host, &secret).await? else {
        return Ok(());
    };
    reconcile(core, &account, &me, key).await?;
    send_uses(core).await;
    renew_due(core, &me).await;
    Ok(())
}

pub(super) fn verified_pq_keys(vault: &Remote) -> HashMap<String, PqPublicKey> {
    vault
        .host_pq_keys
        .iter()
        .flatten()
        .filter_map(|entry| {
            let pq = seal::verify_pq_key(&entry.host_key, &entry.pq_key, &entry.signature)?;
            Some((entry.host_key.clone(), pq))
        })
        .collect()
}

fn advertised_pq<'a>(vault: &'a Remote, host_key: &str) -> Option<(&'a str, &'a str)> {
    let entry = vault
        .host_pq_keys
        .iter()
        .flatten()
        .find(|entry| entry.host_key == host_key)?;
    Some((entry.pq_key.as_str(), entry.signature.as_str()))
}

/// Reads the vault and opens its key, making the vault first when the account has none.
/// None while this host holds no key, or after it replaced the key, which the next round reads.
pub(super) async fn open(
    core: &Arc<Core>,
    account: &str,
    me: &str,
    host: &iroh::SecretKey,
    secret: &Key,
) -> CoreResult<Option<(Key, Remote)>> {
    let server = core.servers().primary_for_cloud_only("account_vault");
    let pq = super::ensure_host_pq_key(core, host).await;
    let read: VaultState = as_host_on(core, &server, Method::GET, "/v1/vault", None).await?;
    let vault = match read.vault {
        Some(vault) => vault,
        None => {
            create(core, account, me, host, secret, pq.as_ref()).await?;
            let read: VaultState =
                as_host_on(core, &server, Method::GET, "/v1/vault", None).await?;
            read.vault
                .ok_or_else(|| CoreError::from("the account has no vault after making one"))?
        }
    };
    let mut pq_keys = verified_pq_keys(&vault);
    let pq_ready = if let Some(pq) = pq.as_ref() {
        let advertised = advertised_pq(&vault, me);
        let ok = super::publish_pq_key(core, host, pq, advertised).await;
        if ok {
            pq_keys.insert(me.to_owned(), pq.public().clone());
        }
        ok
    } else {
        false
    };
    check_recovery_key(core, account, &vault.recovery_key).await?;
    let (mut floor, pinned) = check_floor(core, account, &vault).await?;
    if !pinned || floor.generation < vault.generation {
        floor.generation = vault.generation;
        save_floor(core, account, &vault.recovery_key, floor.clone()).await?;
    }
    let listed: DeviceList =
        as_host_on(core, &server, Method::GET, "/v1/devices?role=host", None).await?;
    let held = held_key(core, account, &vault.recovery_key, vault.generation).await;
    let me_trust = Me::with_pq(host, pq.clone());
    let pins = trusted(core, account, &me_trust, &vault).await?;
    let opened = match (vault.key.as_deref(), held) {
        (Some(_), Some(key)) => Some(OpenedWrap::Kept(key)),
        (Some(wrapped), None) => {
            open_wrap(wrapped, secret, pq.as_ref(), account, &vault, me, &pins)
        }
        (None, _) => None,
    };
    let key = opened.map(OpenedWrap::key);
    show_code(core, account, key.is_none()).await?;
    let changed = {
        let mut state = core.vault().state.locked();
        let before = (
            state.status.clone(),
            state.holders.clone(),
            state.waiting.clone(),
        );
        state.generation = vault.generation;
        state.recovery_key = Some(vault.recovery_key.clone());
        state.recovery_wrap = Some(vault.recovery_wrap.clone());
        state.holders = vault.holders.clone();
        state.waiting = vault.waiting.clone();
        state.hosts = listed
            .devices
            .into_iter()
            .map(|host| (host.key, host.name))
            .collect();
        state.key = key;
        state.mode = vault.mode;
        state.status = if key.is_some() {
            Status::Open
        } else {
            Status::Waiting
        };
        before
            != (
                state.status.clone(),
                state.holders.clone(),
                state.waiting.clone(),
            )
    };
    if changed {
        announce(core);
    }
    let Some(key) = key else { return Ok(None) };
    let kept = matches!(opened, Some(OpenedWrap::Kept(_)));
    if vault.mode != Some(VaultHostMode::Full) {
        if kept {
            forget_key(core, account).await;
        }
    } else if !kept {
        keep_key(core, account, &vault.recovery_key, vault.generation, &key).await;
    }
    let mut pins = pins;
    if vault.key.is_some() {
        let_in_pasted(core, account, &me_trust, &vault, &mut pins).await?;
        add_vouches(core, account, &me_trust, &vault, &pins).await;
    }
    let needs_pq_rotation = pq_ready
        && vault
            .key
            .as_deref()
            .is_some_and(|w| !seal::is_v3_envelope(w));
    if (vault.rotate || needs_pq_rotation)
        && rotate(
            core, account, me, secret, &vault, &key, &pq_keys, &pins, floor,
        )
        .await?
    {
        core.vault().wake();
        return Ok(None);
    }
    if !vault.waiting.is_empty() {
        add_keys(core, account, secret, &vault, &key, &pq_keys, &pins).await?;
    }
    Ok(Some((key, vault)))
}

/// Holds the server to the recovery key this host first saw the vault with, since it wraps the
/// vault key for that key whenever it replaces it. Also drops a kept recovery key that is not
/// this vault's, as a host that lost the race to make the vault keeps.
async fn check_recovery_key(core: &Core, account: &str, recovery_key: &str) -> CoreResult<()> {
    let data_dir = core.data_dir().clone();
    let pinned = blocking(move || Ok(local::read(data_dir.as_deref())))
        .await?
        .filter(|local| local.account == account && !local.vault.is_empty())
        .map(|local| local.vault);
    if pinned.is_some_and(|pinned| pinned != recovery_key) {
        return Err(CoreError::from(
            "the accounts server sent a vault recovery key this host has not seen before, so it does not trust it",
        ));
    }
    let stale = core
        .vault()
        .state
        .locked()
        .recovery_text
        .as_deref()
        .is_some_and(|text| {
            seal::recovery_secret(text).is_none_or(|secret| {
                hex::encode(seal::public_of(&secret).as_bytes()) != recovery_key
            })
        });
    if stale {
        core.vault().state.locked().recovery_text = None;
        let account = account.to_owned();
        blocking(move || local::forget_recovery(&account).map_err(CoreError::from)).await?;
        super::inbox_changed(core);
    }
    Ok(())
}

/// Refuses a vault whose key is an earlier generation than this host last read, and hands
/// back the floor it holds the vault's entries to and whether it has kept one for this vault.
async fn check_floor(core: &Core, account: &str, vault: &Remote) -> CoreResult<(Floor, bool)> {
    let data_dir = core.data_dir().clone();
    let (account, recovery_key) = (account.to_owned(), vault.recovery_key.clone());
    let kept = blocking(move || {
        let read = local::read(data_dir.as_deref());
        Ok(read.filter(|local| local.account == account && local.vault == recovery_key))
    })
    .await?;
    let pinned = kept.is_some();
    let floor = kept.map(|local| local.floor).unwrap_or_default();
    if !floor.takes_generation(vault.generation) {
        return Err(format!(
            "the accounts server handed back generation {} of the vault's key, older than the {} this host read",
            vault.generation, floor.generation
        )
        .into());
    }
    Ok((floor, pinned))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenedWrap {
    Kept(Key),
    V3(Key),
    V2(Key),
}

impl OpenedWrap {
    fn key(self) -> Key {
        match self {
            Self::Kept(key) | Self::V3(key) | Self::V2(key) => key,
        }
    }
}

/// Opens the key wrapped for this host. A v3 or v2 wrap naming its sealer is taken only from this
/// host or a holder this host trusts, never from one the server alone lists.
fn open_wrap(
    wrapped: &str,
    secret: &Key,
    pq: Option<&PqKeyPair>,
    account: &str,
    vault: &Remote,
    me: &str,
    pins: &Pins,
) -> Option<OpenedWrap> {
    let trusted = (vault.holders.iter().map(String::as_str)).filter(|host| pins.hold(host));
    let holders = std::iter::once(me).chain(trusted);
    if seal::is_v3_envelope(wrapped) {
        let pq = pq?;
        let context = seal::host_wrap_context_v3(account, vault.generation, me);
        return seal::unwrap_from_holder_v3(wrapped, secret, pq, &context, holders)
            .map(OpenedWrap::V3);
    }
    let context = seal::host_wrap_context(account, vault.generation, me);
    seal::unwrap_from_holder(wrapped, secret, &context, holders).map(OpenedWrap::V2)
}

/// The account's hosts this host trusts, brought up to date with `vault` and kept. The first time,
/// a host that already held this vault's key takes the hosts holding it now as trusted.
pub(super) async fn trusted(
    core: &Core,
    account: &str,
    me: &Me,
    vault: &Remote,
) -> CoreResult<Pins> {
    let cached = {
        let state = core.vault().state.locked();
        state.pins.clone().map(|pins| (pins, state.code))
    };
    let (kept, code, held_before) = match cached {
        Some((pins, code)) => (Some(pins), code, false),
        None => {
            let data_dir = core.data_dir().clone();
            let (account, vault_id) = (account.to_owned(), vault.recovery_key.clone());
            blocking(move || {
                let dir = data_dir.as_deref();
                let pins = local::pins(dir, &account).map_err(CoreError::from)?;
                let moved_in = local::read(dir).is_some_and(|local| {
                    local.account == account && local.vault == vault_id && local.moved_in
                });
                let held = moved_in || local::kept_any_key(dir, &account, &vault_id);
                Ok((pins, local::code_secret(dir, &account), held))
            })
            .await?
        }
    };
    let pins = {
        let server = core.servers().primary_for_cloud_only("account_vault");
        let approved = |host: &str| server.remote.person_approved_host(host);
        let learned = hosts::Learned {
            account,
            me,
            vault,
            approved: &approved,
            secret: code.as_ref(),
            held_before,
            now: epoch_ms().cast_signed(),
        };
        hosts::learn(kept.clone(), &learned)
    };
    if kept.as_ref() != Some(&pins) {
        keep_pins(core, account, &pins).await?;
    }
    let mut state = core.vault().state.locked();
    state.pins = Some(pins.clone());
    state.code = code;
    Ok(pins)
}

async fn keep_pins(core: &Core, account: &str, pins: &Pins) -> CoreResult<()> {
    let data_dir = core.data_dir().clone();
    let (account, pins) = (account.to_owned(), pins.clone());
    blocking(move || {
        local::keep_pins(data_dir.as_deref(), &account, &pins).map_err(CoreError::from)
    })
    .await
}

/// Makes the code this host shows while it waits for the key, and forgets it once it holds one.
async fn show_code(core: &Core, account: &str, waits: bool) -> CoreResult<()> {
    let had = core.vault().state.locked().code;
    let code = match (waits, had) {
        (true, None) => {
            Some(trust::new_secret().ok_or_else(|| CoreError::from("no randomness for a code"))?)
        }
        (true, Some(_)) | (false, None) => return Ok(()),
        (false, Some(_)) => None,
    };
    let data_dir = core.data_dir().clone();
    let account = account.to_owned();
    blocking(move || {
        local::keep_code_secret(data_dir.as_deref(), &account, code.as_ref())
            .map_err(CoreError::from)
    })
    .await?;
    core.vault().state.locked().code = code;
    super::inbox_changed(core);
    Ok(())
}

/// Lets in the host showing the code the person pasted here, if any: trusts it, and tells the
/// server its vouch, with whom this host trusts sealed for it alone.
async fn let_in_pasted(
    core: &Core,
    account: &str,
    me: &Me,
    vault: &Remote,
    pins: &mut Pins,
) -> CoreResult<()> {
    let Some(typed) = core.vault().state.locked().letting_in.take() else {
        return Ok(());
    };
    let before = pins.clone();
    let now = epoch_ms().cast_signed();
    let (host, vouch) = match hosts::let_in(pins, account, me, vault, &typed, now) {
        Ok(let_in) => let_in,
        Err(why) => {
            core.vault().state.locked().let_in = Some(Err(why.to_owned()));
            return Ok(());
        }
    };
    keep_pins(core, account, pins).await?;
    let put = json!(VaultVouches {
        vouches: vec![vouch],
    });
    let server = core.servers().primary_for_cloud_only("account_vault");
    if let Err(error) =
        host_request_on(core, &server, Method::PUT, "/v1/vault/vouches", Some(put)).await
    {
        *pins = before;
        keep_pins(core, account, pins).await?;
        core.vault().state.locked().pins = Some(pins.clone());
        core.vault().state.locked().let_in = Some(Err(error.to_string()));
        return Ok(());
    }
    let mut state = core.vault().state.locked();
    state.pins = Some(pins.clone());
    let computer = state.hosts.get(&host).cloned();
    state.let_in = Some(Ok(computer));
    Ok(())
}

/// Signs for the hosts this host trusts that no vouch it takes speaks for yet, so the account's
/// other hosts come to trust them too.
async fn add_vouches(core: &Core, account: &str, me: &Me, vault: &Remote, pins: &Pins) {
    let missing = hosts::unvouched(pins, account, me, vault, epoch_ms().cast_signed());
    let server = core.servers().primary_for_cloud_only("account_vault");
    for vouches in missing.chunks(16) {
        let put = json!(VaultVouches {
            vouches: vouches.to_vec(),
        });
        if let Err(error) =
            host_request_on(core, &server, Method::PUT, "/v1/vault/vouches", Some(put)).await
        {
            eprintln!("sikemux core: what this host says of the account's other hosts was not kept: {error}");
        }
    }
}

async fn held_key(core: &Core, account: &str, vault: &str, generation: i64) -> Option<Key> {
    {
        let state = core.vault().state.locked();
        if state.generation == generation && state.recovery_key.as_deref() == Some(vault) {
            if let Some(key) = state.key {
                return Some(key);
            }
        }
    }
    let data_dir = core.data_dir().clone();
    let (account, vault) = (account.to_owned(), vault.to_owned());
    blocking(move || {
        Ok(local::kept_key(
            data_dir.as_deref(),
            &account,
            &vault,
            generation,
        ))
    })
    .await
    .ok()
    .flatten()
}

async fn keep_key(core: &Core, account: &str, vault: &str, generation: i64, key: &Key) {
    let data_dir = core.data_dir().clone();
    let (account, vault, key) = (account.to_owned(), vault.to_owned(), *key);
    let saved = blocking(move || {
        local::keep_key(data_dir.as_deref(), &account, &vault, generation, &key)
            .map_err(CoreError::from)
    })
    .await;
    if let Err(error) = saved {
        eprintln!("sikemux core: the account vault's key was not kept in the keychain: {error}");
    }
}

/// Drops the key kept in the keychain: a host that keeps the person's own vault on demand
/// holds the key in memory only, opening its wrap again each time it starts.
async fn forget_key(core: &Core, account: &str) {
    let data_dir = core.data_dir().clone();
    let account = account.to_owned();
    let forgot =
        blocking(move || local::forget_key(data_dir.as_deref(), &account).map_err(CoreError::from))
            .await;
    if let Err(error) = forgot {
        eprintln!(
            "sikemux core: the account vault's key was not dropped from the keychain: {error}"
        );
    }
}

/// Saves `floor` at once, for when it moves in a round that may not reach its end.
async fn save_floor(core: &Core, account: &str, vault: &str, floor: Floor) -> CoreResult<()> {
    let data_dir = core.data_dir().clone();
    let (account, vault) = (account.to_owned(), vault.to_owned());
    blocking(move || {
        let mut local = local::load(data_dir.as_deref(), &account, &vault);
        local.floor = floor;
        local::save(data_dir.as_deref(), &local).map_err(CoreError::from)
    })
    .await
}

/// Makes the account's vault, unless this host already read one for it, since a server that
/// answers it has none would otherwise have the kept recovery key written over.
async fn create(
    core: &Arc<Core>,
    account: &str,
    me: &str,
    host: &iroh::SecretKey,
    secret: &Key,
    pq: Option<&PqKeyPair>,
) -> CoreResult<()> {
    let data_dir = core.data_dir().clone();
    let pinned = blocking(move || Ok(local::read(data_dir.as_deref())))
        .await?
        .is_some_and(|local| local.account == account && !local.vault.is_empty());
    if pinned {
        return Err(CoreError::from(
            "the accounts server says the account has no vault, but this host read one, so it does not make another",
        ));
    }
    let pq_ready = match pq {
        Some(pq) => super::publish_pq_key(core, host, pq, None).await,
        None => false,
    };
    let no_random = || CoreError::from("no randomness for the vault's keys");
    let key = seal::random_key().ok_or_else(no_random)?;
    let recovery = seal::random_key().ok_or_else(no_random)?;
    let recovery_public = seal::public_of(&recovery);
    let wrap_failed = || CoreError::from("the vault's key could not be wrapped");
    let own_wrap = match pq.filter(|_| pq_ready) {
        Some(pq) => seal::wrap_from_v3(
            &key,
            secret,
            &seal::public_of(secret),
            pq.public(),
            &seal::host_wrap_context_v3(account, 1, me),
        ),
        None => seal::wrap_from(
            &key,
            secret,
            &seal::public_of(secret),
            &seal::host_wrap_context(account, 1, me),
        ),
    }
    .ok_or_else(wrap_failed)?;
    let create = VaultCreate {
        recovery_key: hex::encode(recovery_public.as_bytes()),
        recovery_wrap: seal::wrap(
            &key,
            &recovery_public,
            &seal::wrap_context(account, 1, RECOVERY_HOLDER),
        )
        .ok_or_else(wrap_failed)?,
        key: own_wrap,
    };
    let text = seal::recovery_text(&recovery);
    let keeping = (account.to_owned(), text.clone());
    blocking(move || local::keep_recovery(&keeping.0, &keeping.1).map_err(CoreError::from)).await?;
    let server = core.servers().primary_for_cloud_only("account_vault");
    host_request_on(
        core,
        &server,
        Method::POST,
        "/v1/vault",
        Some(json!(create)),
    )
    .await?;
    core.vault().state.locked().recovery_text = Some(text);
    super::inbox_changed(core);
    Ok(())
}

fn wrap_for(
    key: &Key,
    from: &Key,
    account: &str,
    generation: i64,
    host: &str,
    recipient_pq: Option<&PqPublicKey>,
) -> Option<WrappedKey> {
    let public = seal::host_public(host)?;
    let wrapped = match recipient_pq {
        Some(pq) => seal::wrap_from_v3(
            key,
            from,
            &public,
            pq,
            &seal::host_wrap_context_v3(account, generation, host),
        )?,
        None => seal::wrap_from(
            key,
            from,
            &public,
            &seal::host_wrap_context(account, generation, host),
        )?,
    };
    Some(WrappedKey {
        host_key: host.to_owned(),
        wrapped,
    })
}

/// A waiting host gets the key, and uses every entry from then on, once this host trusts it: let
/// in here by a code or the person's approval, or vouched for by a host trusted here. The
/// account's list of hosts alone lets none in (ADR 0016).
#[allow(clippy::too_many_arguments)]
pub(super) async fn add_keys(
    core: &Arc<Core>,
    account: &str,
    secret: &Key,
    vault: &Remote,
    key: &Key,
    pq_keys: &HashMap<String, PqPublicKey>,
    pins: &Pins,
) -> CoreResult<()> {
    let keys: Vec<WrappedKey> = vault
        .waiting
        .iter()
        .filter(|host| pins.hold(host))
        .filter_map(|host| {
            wrap_for(
                key,
                secret,
                account,
                vault.generation,
                host,
                pq_keys.get(host.as_str()),
            )
        })
        .collect();
    if keys.is_empty() {
        return Ok(());
    }
    let add = VaultKeysAdd {
        generation: vault.generation,
        keys,
    };
    let server = core.servers().primary_for_cloud_only("account_vault");
    host_request_on(
        core,
        &server,
        Method::PUT,
        "/v1/vault/keys",
        Some(json!(add)),
    )
    .await?;
    super::inbox_changed(core);
    Ok(())
}

/// A host left, or this host upgraded to hybrid PQ envelopes, so the key is replaced. The entries
/// a departed host refreshed pass to this host. Not while the vault hands back an entry older than
/// this host's copy, since its reseal would carry that copy past every floor.
#[allow(clippy::too_many_arguments)]
pub(super) async fn rotate(
    core: &Arc<Core>,
    account: &str,
    me: &str,
    secret: &Key,
    vault: &Remote,
    key: &Key,
    pq_keys: &HashMap<String, PqPublicKey>,
    pins: &Pins,
    mut floor: Floor,
) -> CoreResult<bool> {
    let stale = (vault.entries.iter()).find(|entry| !floor.takes_entry(&entry.id, entry.revision));
    let held_before = std::mem::replace(
        &mut core.vault().state.locked().rotation_held,
        stale.is_some(),
    );
    if let Some(stale) = stale {
        if !held_before {
            eprintln!(
                "sikemux core: the vault's key is not replaced while the accounts server hands back entry {} older than this host's copy",
                stale.id
            );
        }
        return Ok(false);
    }
    let next = seal::random_key().ok_or_else(|| CoreError::from("no randomness for the key"))?;
    let generation = vault.generation + 1;
    let hosts: BTreeSet<&String> = (vault.holders.iter().chain(&vault.waiting))
        .filter(|host| hosts::trusts(pins, me, host))
        .collect();
    let keys = hosts
        .iter()
        .filter_map(|host| {
            wrap_for(
                &next,
                secret,
                account,
                generation,
                host,
                pq_keys.get(host.as_str()),
            )
        })
        .collect();
    let recovery = seal::recovery_public(&vault.recovery_key)
        .and_then(|public| {
            seal::wrap(
                &next,
                &public,
                &seal::wrap_context(account, generation, RECOVERY_HOLDER),
            )
        })
        .ok_or_else(|| CoreError::from("the vault's key could not be wrapped for recovery"))?;
    let mut entries = Vec::new();
    for entry in &vault.entries {
        let mut body = open_body(key, entry)
            .ok_or_else(|| CoreError::from(format!("vault entry {} does not open", entry.id)))?;
        if !hosts.contains(&body.refresher) {
            body.refresher = me.to_owned();
            body.shared = None;
        }
        entries.push(VaultEntryReseal {
            id: entry.id.clone(),
            sealed: seal_body(&next, &entry.id, generation, entry.revision, &body)?,
            revision: entry.revision,
        });
    }
    let personal = super::personal::read(core).await?.entries;
    let personal = super::personal::resealed(&personal, key, &next, generation)?;
    let rotate = VaultRotate {
        from: vault.generation,
        recovery_wrap: recovery,
        keys,
        entries,
        personal: (!personal.is_empty()).then_some(personal),
    };
    let server = core.servers().primary_for_cloud_only("account_vault");
    host_request_on(
        core,
        &server,
        Method::POST,
        "/v1/vault/rotate",
        Some(json!(rotate)),
    )
    .await?;
    if vault.mode == Some(VaultHostMode::Full) {
        keep_key(core, account, &vault.recovery_key, generation, &next).await;
    }
    floor.generation = generation;
    save_floor(core, account, &vault.recovery_key, floor).await?;
    Ok(true)
}

fn open_body(key: &Key, entry: &VaultEntry) -> Option<Body> {
    let place = seal::Place {
        id: &entry.id,
        generation: entry.generation,
        revision: entry.revision,
    };
    let plain = seal::open_entry(key, place, &entry.sealed)?;
    serde_json::from_slice::<serde_json::Value>(&plain)
        .and_then(serde_json::from_value)
        .ok()
}

/// Seals a body for the write made at `read_at`, which the server stores one revision on.
fn seal_body(
    key: &Key,
    id: &str,
    generation: i64,
    read_at: i64,
    body: &Body,
) -> CoreResult<String> {
    let plain = serde_json::to_vec(body)?;
    let place = seal::Place {
        id,
        generation,
        revision: read_at + 1,
    };
    seal::seal_entry(key, place, &plain)
        .ok_or_else(|| CoreError::from("a vault entry could not be sealed"))
}

/// A write to the vault this host decided on.
struct Write {
    id: String,
    body: Body,
    /// The revision it was read at; 0 makes the entry.
    revision: i64,
    /// What this host's store holds of it, when the write carries this host's own sign-in.
    holds: Option<String>,
}

struct Plan {
    writes: Vec<Write>,
    deletes: Vec<(String, i64)>,
    local: Local,
    /// What is decided for each sign-in this host holds.
    seen: Vec<Mark>,
    /// A sign-in left this host while its entry was left out, so its delete waits for a round
    /// that reads the entry.
    retry: bool,
}

/// Which entries a read of the vault lists, and which it lists as gone from this host.
struct Seen {
    listed: BTreeSet<String>,
    gone: BTreeMap<String, i64>,
}

impl Seen {
    /// Whether an entry this host took in has left the vault for it: listed as removed, or never
    /// marked and not listed, as when it was removed before this host kept marks.
    fn left(&self, id: &str, floor: &Floor) -> bool {
        self.gone.contains_key(id)
            || floor.ended.contains_key(id)
            || (!floor.revisions.contains_key(id) && !self.listed.contains(id))
    }
}

fn newest_change(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|file| file.metadata().ok()?.modified().ok())
        .filter_map(|at| at.duration_since(UNIX_EPOCH).ok())
        .map(|at| u64::try_from(at.as_millis()).unwrap_or(u64::MAX))
        .max()
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |at| u64::try_from(at.as_millis()).unwrap_or(0))
        })
}

/// The entry with this host's copy of the sign-in. A new token makes this host the one that
/// refreshes it; a change to the plugin's settings alone does not.
fn owned_body(body: &Body, sign_in: SignIn, me: &str, written_at: u64) -> Body {
    let mut body = body.clone();
    body.limited_to = None;
    let new_token = body.sign_in.secrets != sign_in.secrets;
    body.sign_in = sign_in;
    if new_token && body.refresher != me {
        body.refresher = me.to_owned();
        body.shared = None;
    }
    body.written_at = written_at;
    body
}

/// What changed in this host's store since it last matched the vault, as writes to the vault.
fn plan(
    books: &[(String, PathBuf, &'static dyn Book)],
    entries: &BTreeMap<String, Entry>,
    vault: &Seen,
    mut local: Local,
    marks: &Marks,
    me: &str,
) -> CoreResult<Plan> {
    let moving_in = !local.moved_in;
    let now = epoch_ms();
    let mut writes = Vec::new();
    let mut deletes = Vec::new();
    let mut seen = Vec::new();
    let mut retry = false;
    for (plugin, dir, book) in books {
        let here = book.sign_ins(dir).map_err(CoreError::from)?;
        let made_at = newest_change(dir);
        for sign_in in &here {
            let digest = local::digest(sign_in);
            let found = entries.iter().find(|(_, entry)| {
                entry.body.plugin == *plugin && entry.body.sign_in.identity == sign_in.identity
            });
            let kept = match marks.of(plugin, &sign_in.identity) {
                Some(mark) => mark.kept,
                None => {
                    let new_here = found.is_none_or(|(id, _)| !local.applied.contains_key(id));
                    new_here && marks.keep_new
                }
            };
            seen.push(Mark {
                plugin: plugin.clone(),
                identity: sign_in.identity.clone(),
                label: sign_in.label.clone(),
                kept,
            });
            if kept {
                local.applied.retain(|_, applied| {
                    applied.plugin != *plugin || applied.identity != sign_in.identity
                });
                if let Some((id, entry)) = found {
                    deletes.push((id.clone(), entry.revision));
                }
                continue;
            }
            match found {
                Some((id, entry)) => match local.applied.get(id) {
                    Some(applied) if applied.digest == digest => {}
                    Some(_) => writes.push(Write {
                        id: id.clone(),
                        body: owned_body(&entry.body, sign_in.clone(), me, now),
                        revision: entry.revision,
                        holds: Some(digest),
                    }),
                    None if !moving_in || made_at > entry.body.written_at => {
                        let written_at = if moving_in { made_at } else { now };
                        writes.push(Write {
                            id: id.clone(),
                            body: owned_body(&entry.body, sign_in.clone(), me, written_at),
                            revision: entry.revision,
                            holds: Some(digest),
                        });
                    }
                    None => {}
                },
                None => {
                    let removed_elsewhere = local.applied.iter().any(|(id, applied)| {
                        applied.plugin == *plugin
                            && applied.identity == sign_in.identity
                            && !entries.contains_key(id)
                    });
                    if removed_elsewhere {
                        continue;
                    }
                    writes.push(Write {
                        id: new_id()?,
                        body: Body {
                            plugin: plugin.clone(),
                            sign_in: sign_in.clone(),
                            origin: me.to_owned(),
                            refresher: me.to_owned(),
                            shared: None,
                            written_at: if moving_in { made_at } else { now },
                            limited_to: None,
                        },
                        revision: 0,
                        holds: Some(digest),
                    });
                }
            }
        }
        let signed_out: Vec<String> = local
            .applied
            .iter()
            .filter(|(_, applied)| {
                applied.plugin == *plugin
                    && !here
                        .iter()
                        .any(|sign_in| sign_in.identity == applied.identity)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in signed_out {
            if let Some(entry) = entries.get(&id) {
                deletes.push((id, entry.revision));
            } else if vault.left(&id, &local.floor) {
                local.applied.remove(&id);
            } else {
                retry = true;
            }
        }
    }
    for (id, entry) in entries {
        let touched = writes.iter().any(|write| write.id == *id)
            || deletes.iter().any(|(deleted, _)| deleted == id);
        if entry.body.limited_to.is_none() || touched {
            continue;
        }
        writes.push(Write {
            id: id.clone(),
            body: Body {
                limited_to: None,
                ..entry.body.clone()
            },
            revision: entry.revision,
            holds: local
                .applied
                .get(id)
                .filter(|applied| applied.revision == entry.revision)
                .map(|applied| applied.digest.clone()),
        });
    }
    let mut changed = Vec::new();
    for write in writes {
        let entry = entries
            .get(&write.id)
            .filter(|entry| entry.revision == write.revision);
        match entry {
            Some(entry) if same_contents(&entry.body, &write.body) => {
                if let Some(digest) = write.holds {
                    local.applied.insert(
                        write.id.clone(),
                        Applied {
                            revision: entry.revision,
                            plugin: entry.body.plugin.clone(),
                            identity: entry.body.sign_in.identity.clone(),
                            digest,
                        },
                    );
                }
            }
            _ => changed.push(write),
        }
    }
    local.moved_in = true;
    Ok(Plan {
        writes: changed,
        deletes,
        local,
        seen,
        retry,
    })
}

/// Whether two bodies seal the same sign-in, whenever each was written.
fn same_contents(one: &Body, other: &Body) -> bool {
    let mut other = other.clone();
    other.written_at = one.written_at;
    *one == other
}

/// Takes in each entry of `entries`, and lets go of a sign-in only once `gone` says its entry
/// left this host at or after the revision it took in.
fn apply(
    books: &[(String, PathBuf, &'static dyn Book)],
    entries: &BTreeMap<String, Entry>,
    gone: &BTreeMap<String, i64>,
    local: &mut Local,
    marks: &Marks,
) -> bool {
    let mut moved = false;
    let book = |plugin: &str| {
        books
            .iter()
            .find(|(id, _, _)| id == plugin)
            .map(|(_, dir, book)| (dir, *book))
    };
    for (id, entry) in entries {
        if marks.kept(&entry.body.plugin, &entry.body.sign_in.identity) {
            continue;
        }
        if local
            .applied
            .get(id)
            .is_some_and(|applied| applied.revision == entry.revision)
        {
            continue;
        }
        let Some((dir, kept)) = book(&entry.body.plugin) else {
            continue;
        };
        let sign_in = &entry.body.sign_in;
        let held = kept.take_in(dir, sign_in).and_then(|()| kept.sign_ins(dir));
        match held {
            Ok(here) => {
                let digest = here
                    .iter()
                    .find(|held| held.identity == sign_in.identity)
                    .map(local::digest)
                    .unwrap_or_default();
                moved = true;
                local.applied.insert(
                    id.clone(),
                    Applied {
                        revision: entry.revision,
                        plugin: entry.body.plugin.clone(),
                        identity: sign_in.identity.clone(),
                        digest,
                    },
                );
            }
            Err(error) => eprintln!(
                "sikemux core: could not take in {} from the account vault: {error}",
                sign_in.label
            ),
        }
    }
    local
        .applied
        .retain(|_, applied| !marks.kept(&applied.plugin, &applied.identity));
    let mut letting_go = Vec::new();
    for (id, applied) in local.applied.iter() {
        if entries.contains_key(id) {
            continue;
        }
        match gone.get(id) {
            Some(revision) if *revision >= applied.revision => {
                letting_go.push((id.clone(), applied.clone()));
            }
            _ => {}
        }
    }
    for (id, applied) in letting_go {
        let Some((dir, kept)) = book(&applied.plugin) else {
            continue;
        };
        match kept.let_go(dir, &applied.identity) {
            Ok(()) => {
                moved = true;
                local.applied.remove(&id);
            }
            Err(error) => eprintln!(
                "sikemux core: could not let go of a sign-in the account vault took away: {error}"
            ),
        }
    }
    moved
}

async fn reconcile(
    core: &Arc<Core>,
    account: &str,
    me: &str,
    opened: (Key, Remote),
) -> CoreResult<()> {
    let (key, vault) = opened;
    let shown_before = super::shown::vault(core);
    let data_dir = core.data_dir().clone();
    let loading = (account.to_owned(), vault.recovery_key.clone());
    let mut local =
        blocking(move || Ok(local::load(data_dir.as_deref(), &loading.0, &loading.1))).await?;
    let mut entries = BTreeMap::new();
    let mut opened = Vec::new();
    let mut left_out = BTreeMap::new();
    let mut gone = local.floor.ended.clone();
    floor::end(
        &mut gone,
        (vault.ended.iter().flatten()).map(|ended| (&ended.id, ended.revision)),
    );
    for entry in &vault.entries {
        if entry.generation != vault.generation {
            left_out.insert(
                entry.id.clone(),
                "is sealed under another generation of the key",
            );
            continue;
        }
        if (vault.ended.iter().flatten()).any(|ended| ended.id == entry.id) {
            continue;
        }
        if !local.floor.takes_entry(&entry.id, entry.revision) {
            left_out.insert(
                entry.id.clone(),
                "is older than this host's copy or was removed",
            );
            continue;
        }
        let Some(body) = open_body(&key, entry) else {
            left_out.insert(entry.id.clone(), "does not open");
            continue;
        };
        opened.push((entry.id.clone(), entry.revision));
        if body
            .limited_to
            .as_ref()
            .is_some_and(|hosts| !hosts.contains_key(me))
        {
            gone.insert(entry.id.clone(), entry.revision);
            continue;
        }
        entries.insert(
            entry.id.clone(),
            Entry {
                revision: entry.revision,
                body,
            },
        );
    }
    for id in local.floor.revisions.keys() {
        let listed = vault.entries.iter().any(|entry| entry.id == *id);
        if !listed && !gone.contains_key(id) {
            left_out.insert(id.clone(), "was left out without being listed as removed");
        }
    }
    local.floor.saw(
        vault.generation,
        opened,
        (vault.ended.iter().flatten()).map(|ended| (&ended.id, ended.revision)),
    );
    let left_out_ids: BTreeSet<String> = left_out.keys().cloned().collect();
    let (pending, carried) = {
        let mut state = core.vault().state.locked();
        let carried: BTreeMap<String, Entry> = (state.entries.iter())
            .filter(|(id, _)| left_out_ids.contains(*id))
            .map(|(id, entry)| (id.clone(), entry.clone()))
            .collect();
        let (held_back, pending): (BTreeSet<String>, BTreeSet<String>) =
            std::mem::take(&mut state.pending)
                .into_iter()
                .partition(|id| carried.contains_key(id));
        state.pending = held_back;
        let pending: Vec<(String, Body)> = pending
            .into_iter()
            .filter_map(|id| {
                let shared = state.entries.get(&id)?.body.shared.clone();
                let mut body = entries.get(&id)?.body.clone();
                (body.refresher == me).then(|| {
                    body.shared = shared;
                    (id, body)
                })
            })
            .collect();
        state.entries = entries.clone();
        state.entries.extend(carried.clone());
        state.rules.retain(|id, _| left_out_ids.contains(id));
        state.reindex();
        for (id, why) in &left_out {
            if !state.left_out.contains(id) {
                eprintln!(
                    "sikemux core: vault entry {id} {why}, so this host leaves it as it holds it"
                );
            }
        }
        state.left_out.clone_from(&left_out_ids);
        (pending, carried)
    };
    let compare = {
        let mut state = core.vault().state.locked();
        let compare = state.dirty || !state.compared;
        state.dirty = false;
        state.compared = true;
        compare
    };
    let books = books(core);
    let data_dir = core.data_dir().clone();
    let seen = Seen {
        listed: vault.entries.iter().map(|entry| entry.id.clone()).collect(),
        gone: gone.clone(),
    };
    let planning = (books.clone(), entries.clone(), me.to_owned());
    let plan = blocking(move || {
        let (books, entries, me) = planning;
        let marks = local::marks(data_dir.as_deref()).map_err(CoreError::from)?;
        let planned = compare || !local.moved_in;
        let plan = if planned {
            plan(&books, &entries, &seen, local, &marks, &me)?
        } else {
            Plan {
                writes: Vec::new(),
                deletes: Vec::new(),
                local,
                seen: Vec::new(),
                retry: false,
            }
        };
        let marks = local::change_marks(data_dir.as_deref(), |marks| {
            for seen in &plan.seen {
                match marks
                    .sign_ins
                    .iter_mut()
                    .find(|mark| mark.plugin == seen.plugin && mark.identity == seen.identity)
                {
                    Some(mark) => mark.label.clone_from(&seen.label),
                    None => marks.sign_ins.push(seen.clone()),
                }
            }
        })
        .map_err(CoreError::from)?;
        Ok((plan, marks, planned))
    })
    .await?;
    let (mut plan, marks, planned) = plan;
    if plan.retry {
        core.vault().state.locked().dirty = true;
    }
    {
        let mut state = core.vault().state.locked();
        state.marks = marks.clone();
        if planned {
            state.here.clone_from(&plan.seen);
        }
    }
    for (id, body) in pending {
        if let Some(write) = plan.writes.iter_mut().find(|write| write.id == id) {
            if write.body.refresher == me {
                write.body.shared = body.shared;
            }
            continue;
        }
        let revision = entries.get(&id).map_or(0, |entry| entry.revision);
        plan.writes.push(Write {
            id,
            body,
            revision,
            holds: None,
        });
    }
    plan.writes
        .retain(|write| !marks.kept(&write.body.plugin, &write.body.sign_in.identity));
    let wrote = !plan.writes.is_empty() || !plan.deletes.is_empty();
    for write in plan.writes {
        let put = VaultEntryPut {
            plugin: write.body.plugin.clone(),
            generation: vault.generation,
            sealed: seal_body(
                &key,
                &write.id,
                vault.generation,
                write.revision,
                &write.body,
            )?,
            revision: write.revision,
        };
        let path = format!("/v1/vault/entries/{}", write.id);
        let server = core.servers().primary_for_cloud_only("account_vault");
        let written: CoreResult<VaultEntry> =
            match as_host_on::<VaultEntry>(core, &server, Method::PUT, &path, Some(json!(put)))
                .await
            {
                Ok(written) if written.revision == write.revision + 1 => Ok(written),
                Ok(written) => Err(format!(
                    "the accounts server put vault entry {} at revision {}, not {}",
                    write.id,
                    written.revision,
                    write.revision + 1
                )
                .into()),
                Err(error) => Err(error),
            };
        let written = match written {
            Ok(written) => written,
            Err(error) => {
                core.vault().state.locked().dirty = true;
                save_floor(core, account, &vault.recovery_key, plan.local.floor).await?;
                return Err(error);
            }
        };
        plan.local.floor.wrote(&write.id, written.revision);
        if let Some(digest) = write.holds {
            plan.local.applied.insert(
                write.id.clone(),
                Applied {
                    revision: written.revision,
                    plugin: write.body.plugin.clone(),
                    identity: write.body.sign_in.identity.clone(),
                    digest,
                },
            );
        }
        entries.insert(
            write.id,
            Entry {
                revision: written.revision,
                body: write.body,
            },
        );
    }
    if !plan.deletes.is_empty() {
        let data_dir = core.data_dir().clone();
        let saving = plan.local.clone();
        blocking(move || local::save(data_dir.as_deref(), &saving).map_err(CoreError::from))
            .await?;
    }
    let server = core.servers().primary_for_cloud_only("account_vault");
    for (id, revision) in plan.deletes {
        let path = format!("/v1/vault/entries/{id}?revision={revision}");
        if let Err(error) = host_request_on(core, &server, Method::DELETE, &path, None).await {
            core.vault().state.locked().dirty = true;
            let data_dir = core.data_dir().clone();
            let saving = plan.local;
            blocking(move || local::save(data_dir.as_deref(), &saving).map_err(CoreError::from))
                .await?;
            return Err(error);
        }
        plan.local.applied.remove(&id);
        plan.local.floor.end([(&id, revision)]);
        entries.remove(&id);
        gone.insert(id, revision);
    }
    {
        let mut state = core.vault().state.locked();
        state.entries = entries.clone();
        state.entries.extend(carried);
        state.reindex();
    }
    let data_dir = core.data_dir().clone();
    let me = me.to_owned();
    let mut local = plan.local;
    let took_in_or_let_go = blocking(move || {
        let moved = apply(&books, &entries, &gone, &mut local, &marks);
        let mut rules = rules_of(&entries, &local);
        for id in &left_out_ids {
            if let Some(rule) = local.rules.get(id) {
                rules.entry(id.clone()).or_insert_with(|| rule.clone());
            }
        }
        local.rules = rules;
        local.host = me;
        local::save(data_dir.as_deref(), &local).map_err(CoreError::from)?;
        Ok(moved)
    })
    .await?;
    if wrote {
        super::inbox_changed(core);
    }
    if wrote || took_in_or_let_go || super::shown::vault(core) != shown_before {
        announce(core);
    }
    Ok(())
}

/// Until this host reaches the account, its keeper holds to the rules it kept when it last did.
async fn keep_to_rules(core: &Core) {
    let data_dir = core.data_dir().clone();
    let Ok(Some(local)) = blocking(move || Ok(local::read(data_dir.as_deref()))).await else {
        return;
    };
    let server = core.servers().primary_for_cloud_only("account_vault");
    if server.remote.owner().as_deref() != Some(local.account.as_str()) {
        return;
    }
    let mut state = core.vault().state.locked();
    if state.account.is_none() && !local.host.is_empty() {
        state.me = Some(local.host);
        state.rules = local.rules;
    }
}

fn rules_of(entries: &BTreeMap<String, Entry>, local: &Local) -> BTreeMap<String, local::Rule> {
    local
        .applied
        .keys()
        .filter_map(|id| {
            let body = &entries.get(id)?.body;
            let rule = local::Rule {
                label: body.sign_in.label.clone(),
                secrets: body
                    .sign_in
                    .secrets
                    .iter()
                    .map(|kept| (kept.service.clone(), kept.account.clone()))
                    .collect(),
                refresher: body.refresher.clone(),
            };
            Some((id.clone(), rule))
        })
        .collect()
}

/// One entry's unsent last use time, as the disk keeps it.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeptUse {
    entry: String,
    last: u64,
}

/// Writes the unsent uses to disk a moment after each new one, and again once they are sent.
pub async fn keep_uses(core: Weak<Core>) {
    let Some(used) = core.upgrade().map(|core| core.vault().used.clone()) else {
        return;
    };
    loop {
        used.notified().await;
        tokio::time::sleep(SETTLE).await;
        let Some(core) = core.upgrade() else { return };
        save_uses(&core).await;
    }
}

async fn save_uses(core: &Core) {
    let unsent = {
        let state = core.vault().state.locked();
        let Some(account) = state.account.clone() else {
            return;
        };
        local::Unsent {
            account,
            uses: state
                .uses
                .iter()
                .map(|(entry, &last)| KeptUse {
                    entry: entry.clone(),
                    last,
                })
                .collect(),
        }
    };
    let data_dir = core.data_dir().clone();
    let saved =
        blocking(move || local::keep_uses(data_dir.as_deref(), &unsent).map_err(CoreError::from))
            .await;
    if let Err(error) = saved {
        eprintln!("sikemux core: the account vault's uses were not kept: {error}");
    }
}

fn build_vault_uses(
    entries: &BTreeMap<String, Entry>,
    taken: BTreeMap<String, u64>,
) -> (BTreeMap<String, u64>, Vec<VaultUse>) {
    let mut unsent = BTreeMap::new();
    let mut uses = Vec::new();
    for (id, last) in taken {
        let Some(entry) = entries.get(&id) else {
            continue;
        };
        uses.push(VaultUse {
            entry_id: id.clone(),
            plugin: entry.body.plugin.clone(),
            actor: None,
            count: None,
            first_at: None,
            last_at: rfc3339(last),
        });
        unsent.insert(id, last);
    }
    (unsent, uses)
}

/// Sends the uses logged since the last time, keeping them for next time if it fails.
async fn send_uses(core: &Arc<Core>) {
    let (had_taken, mut unsent, uses) = {
        let mut state = core.vault().state.locked();
        let taken = std::mem::take(&mut state.uses);
        let had_taken = !taken.is_empty();
        let (unsent, uses) = build_vault_uses(&state.entries, taken);
        (had_taken, unsent, uses)
    };
    if uses.is_empty() {
        if had_taken {
            save_uses(core).await;
        }
        return;
    }
    let server = core.servers().primary_for_cloud_only("account_vault");
    let mut sent = true;
    for chunk in uses.chunks(200) {
        let add = VaultUsesAdd {
            uses: chunk.to_vec(),
        };
        if let Err(error) = host_request_on(
            core,
            &server,
            Method::POST,
            "/v1/vault/uses",
            Some(json!(add)),
        )
        .await
        {
            eprintln!("sikemux core: the account vault's uses were not sent: {error}");
            sent = false;
            break;
        }
        for each in chunk {
            unsent.remove(&each.entry_id);
        }
    }
    if !sent {
        let mut state = core.vault().state.locked();
        for (id, last) in unsent {
            let kept = state.uses.entry(id).or_default();
            *kept = (*kept).max(last);
        }
        return;
    }
    save_uses(core).await;
}

/// Renews the access token of each sign-in this host refreshes, before it runs out, while the
/// account has another host to use it, so those hosts never have to refresh it themselves.
async fn renew_due(core: &Arc<Core>, me: &str) {
    let now = epoch_ms();
    let due: Vec<(String, String, String)> = {
        let state = core.vault().state.locked();
        let others = state
            .holders
            .iter()
            .chain(&state.waiting)
            .any(|host| host != me);
        state
            .entries
            .iter()
            .filter(|(id, entry)| {
                others
                    && entry.body.refresher == me
                    && !state.left_out.contains(*id)
                    && entry
                        .body
                        .shared
                        .as_ref()
                        .is_none_or(|shared| shared.expires_at < now + RENEW_AHEAD_MS)
                    && state
                        .renew_failed
                        .get(*id)
                        .is_none_or(|at| now.saturating_sub(*at) > RENEW_RETRY_MS)
            })
            .map(|(id, entry)| {
                (
                    id.clone(),
                    entry.body.plugin.clone(),
                    entry.body.sign_in.identity.clone(),
                )
            })
            .collect()
    };
    let books = books(core);
    for (id, plugin, identity) in due {
        let Some(renewer) = books
            .iter()
            .find(|(each, _, _)| *each == plugin)
            .and_then(|(_, _, book)| book.renewer())
        else {
            continue;
        };
        if renewer.renew(&identity).await.is_err() {
            core.vault().state.locked().renew_failed.insert(id, now);
        }
    }
}

/// Opens the vault on a host that holds no key, with the recovery key the person kept.
pub async fn recover(core: &Arc<Core>, typed: &str) -> CoreResult<()> {
    let (account, me, generation, wrap) = {
        let state = core.vault().state.locked();
        (
            state.account.clone(),
            state.me.clone(),
            state.generation,
            state.recovery_wrap.clone(),
        )
    };
    let (Some(account), Some(me), Some(wrap)) = (account, me, wrap) else {
        return Err("this host has not reached the account's vault yet".into());
    };
    let secret = seal::recovery_secret(typed)
        .ok_or_else(|| CoreError::from("that is not a recovery key"))?;
    let key = seal::unwrap(
        &wrap,
        &secret,
        &seal::wrap_context(&account, generation, RECOVERY_HOLDER),
    )
    .ok_or_else(|| CoreError::from("that recovery key does not open this account's vault"))?;
    let server = core.servers().primary_for_cloud_only("account_vault");
    let host = server
        .remote
        .host_key()
        .ok_or_else(|| CoreError::from("this host has no key"))?;
    let host_secret = seal::host_secret(&host);
    let pq = super::ensure_host_pq_key(core, &host).await;
    let my_pq = match pq.as_ref() {
        Some(pq) if super::publish_pq_key_on(core, &server, &host, pq, None).await => {
            Some(pq.public())
        }
        _ => None,
    };
    let mine = wrap_for(&key, &host_secret, &account, generation, &me, my_pq)
        .ok_or_else(|| CoreError::from("the vault's key could not be wrapped for this host"))?;
    let add = VaultKeysAdd {
        generation,
        keys: vec![mine],
    };
    host_request_on(
        core,
        &server,
        Method::PUT,
        "/v1/vault/keys",
        Some(json!(add)),
    )
    .await?;
    core.vault().wake();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins trusting every host `vault` lists as holding its key.
    fn trusting(vault: &Remote) -> Pins {
        let mut pins = Pins::default();
        for holder in &vault.holders {
            pins.let_in(holder, "user", 1);
        }
        pins
    }

    #[test]
    fn a_wrap_sealed_by_a_holder_only_the_server_lists_is_rejected() {
        let forger = iroh::SecretKey::generate();
        let recipient = iroh::SecretKey::generate();
        let forger_key = forger.public().to_string();
        let recipient_key = recipient.public().to_string();
        let vault_key = seal::random_key().unwrap();
        let account = "user_forged";
        let vault = vault_with_holders(2, &[&forger_key, &recipient_key]);
        let forged = wrap_for(
            &vault_key,
            &seal::host_secret(&forger),
            account,
            2,
            &recipient_key,
            None,
        )
        .unwrap();
        let secret = seal::host_secret(&recipient);
        let open = |pins: &Pins| {
            open_wrap(
                &forged.wrapped,
                &secret,
                None,
                account,
                &vault,
                &recipient_key,
                pins,
            )
        };
        assert_eq!(open(&Pins::default()), None);
        assert_eq!(open(&trusting(&vault)), Some(OpenedWrap::V2(vault_key)));
    }

    fn vault_with_holders(generation: i64, holders: &[&str]) -> Remote {
        serde_json::from_value(json!({
            "generation": generation,
            "recoveryKey": "00".repeat(32),
            "recoveryWrap": "",
            "key": null,
            "holders": holders,
            "waiting": [],
            "rotate": false,
            "entries": [],
        }))
        .unwrap()
    }

    #[test]
    fn wrap_for_emits_authenticated_v2_and_open_wrap_rejects_v1_downgrade() {
        let holder = iroh::SecretKey::generate();
        let recipient = iroh::SecretKey::generate();
        let rogue = iroh::SecretKey::generate();
        let holder_key = holder.public().to_string();
        let recipient_key = recipient.public().to_string();
        let holder_secret = seal::host_secret(&holder);
        let recipient_secret = seal::host_secret(&recipient);
        let rogue_secret = seal::host_secret(&rogue);
        let vault_key = seal::random_key().unwrap();
        let account = "user_s10";
        let vault = vault_with_holders(2, &[&holder_key, &recipient_key]);

        let wrapped =
            wrap_for(&vault_key, &holder_secret, account, 2, &recipient_key, None).unwrap();
        assert_eq!(
            open_wrap(
                &wrapped.wrapped,
                &recipient_secret,
                None,
                account,
                &vault,
                &recipient_key,
                &trusting(&vault),
            ),
            Some(OpenedWrap::V2(vault_key)),
            "v2 wrap from a listed holder must open"
        );

        let from_rogue =
            wrap_for(&vault_key, &rogue_secret, account, 2, &recipient_key, None).unwrap();
        assert_eq!(
            open_wrap(
                &from_rogue.wrapped,
                &recipient_secret,
                None,
                account,
                &vault,
                &recipient_key,
                &trusting(&vault),
            ),
            None,
            "v2 wrap from an unlisted sealer must be rejected"
        );

        let v1_downgrade = seal::wrap(
            &vault_key,
            &seal::public_of(&recipient_secret),
            &seal::wrap_context(account, 2, &recipient_key),
        )
        .unwrap();
        assert_eq!(
            open_wrap(
                &v1_downgrade,
                &recipient_secret,
                None,
                account,
                &vault,
                &recipient_key,
                &trusting(&vault),
            ),
            None,
            "unauthenticated v1 wrap must be rejected"
        );
    }

    #[test]
    fn wrap_for_uses_v3_when_pq_key_published_and_falls_back_to_v2_for_legacy_hosts() {
        let holder = iroh::SecretKey::generate();
        let upgraded = iroh::SecretKey::generate();
        let legacy = iroh::SecretKey::generate();
        let holder_key = holder.public().to_string();
        let upgraded_key = upgraded.public().to_string();
        let legacy_key = legacy.public().to_string();
        let holder_secret = seal::host_secret(&holder);
        let upgraded_secret = seal::host_secret(&upgraded);
        let legacy_secret = seal::host_secret(&legacy);
        let upgraded_pq = PqKeyPair::generate().unwrap();
        let (pq_b64, pq_sig) = seal::sign_pq_key(&upgraded, upgraded_pq.public());
        let (forged_pq_b64, _) = seal::sign_pq_key(&legacy, upgraded_pq.public());
        let vault_key = seal::random_key().unwrap();
        let account = "user_pq_interop";

        let vault: Remote = serde_json::from_value(json!({
            "generation": 2,
            "recoveryKey": "00".repeat(32),
            "recoveryWrap": "",
            "key": null,
            "holders": [holder_key, upgraded_key, legacy_key],
            "waiting": [],
            "rotate": false,
            "entries": [],
            "hostPqKeys": [
                { "hostKey": upgraded_key, "pqKey": pq_b64, "signature": pq_sig },
                { "hostKey": legacy_key, "pqKey": forged_pq_b64, "signature": pq_sig }
            ]
        }))
        .unwrap();

        let pq_keys = verified_pq_keys(&vault);
        assert!(pq_keys.contains_key(&upgraded_key));
        assert!(
            !pq_keys.contains_key(&legacy_key),
            "forged PQ key signature must be ignored"
        );

        let v3_wrap = wrap_for(
            &vault_key,
            &holder_secret,
            account,
            2,
            &upgraded_key,
            pq_keys.get(&upgraded_key),
        )
        .unwrap();
        assert!(seal::is_v3_envelope(&v3_wrap.wrapped));
        assert_eq!(
            open_wrap(
                &v3_wrap.wrapped,
                &upgraded_secret,
                Some(&upgraded_pq),
                account,
                &vault,
                &upgraded_key,
                &trusting(&vault),
            ),
            Some(OpenedWrap::V3(vault_key))
        );
        assert_eq!(
            open_wrap(
                &v3_wrap.wrapped,
                &upgraded_secret,
                None,
                account,
                &vault,
                &upgraded_key,
                &trusting(&vault),
            ),
            None,
            "v3 wrap must not open without host ML-KEM-768 decapsulation key"
        );

        let v2_fallback = wrap_for(
            &vault_key,
            &holder_secret,
            account,
            2,
            &legacy_key,
            pq_keys.get(&legacy_key),
        )
        .unwrap();
        assert!(!seal::is_v3_envelope(&v2_fallback.wrapped));
        assert_eq!(
            open_wrap(
                &v2_fallback.wrapped,
                &legacy_secret,
                None,
                account,
                &vault,
                &legacy_key,
                &trusting(&vault),
            ),
            Some(OpenedWrap::V2(vault_key)),
            "legacy host without PQ key still receives and opens v2 wrap"
        );
    }

    #[test]
    fn build_vault_uses_omits_actor_and_count_and_skips_removed_entries() {
        let live_id = "a".repeat(32);
        let gone_id = "b".repeat(32);
        let mut entries = BTreeMap::new();
        entries.insert(
            live_id.clone(),
            Entry {
                revision: 1,
                body: Body {
                    plugin: "sikemux.github".into(),
                    sign_in: SignIn {
                        identity: "octocat".into(),
                        label: "GitHub".into(),
                        secrets: vec![],
                        records: serde_json::Value::Null,
                    },
                    origin: "host".into(),
                    refresher: "host".into(),
                    shared: None,
                    written_at: 1,
                    limited_to: None,
                },
            },
        );
        let taken = BTreeMap::from([
            (live_id.clone(), 1_700_000_000_000),
            (gone_id, 1_700_000_001_000),
        ]);

        let (unsent, uses) = build_vault_uses(&entries, taken);

        assert_eq!(
            unsent,
            BTreeMap::from([(live_id.clone(), 1_700_000_000_000)])
        );
        assert_eq!(uses.len(), 1);
        let serialized = serde_json::to_value(&uses[0]).unwrap();
        assert_eq!(
            serialized,
            json!({
                "entryId": live_id,
                "plugin": "sikemux.github",
                "lastAt": rfc3339(1_700_000_000_000),
            })
        );
    }
}
