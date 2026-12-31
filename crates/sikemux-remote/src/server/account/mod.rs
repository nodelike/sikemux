//! Signing this host in to a Sikemux account, so devices on the same account
//! find it. Sign-in happens in the person's browser (OAuth with PKCE), which
//! hands back to a one-time listener on 127.0.0.1. The core passes the code
//! it got to the account server, which trades it at Clerk itself, and signs
//! the challenge that comes back with its key. The core never holds a sign-in
//! token; every later request is signed with the key, so taking the host off
//! the account cuts it off. The keychain keeps who signed in, the data folder their name and
//! picture, and the core's remote access which account owns the host. A host
//! with no browser signs in by a code approved elsewhere, and keeps no record.

pub mod a2a;
mod allowance;
pub mod api;
mod code;
pub mod devices;
mod flags;
mod kept;
mod orgs;
mod profile;
pub mod server_config;
pub mod shares;

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
pub use allowance::{refresh as refresh_allowance, refresh_on as refresh_allowance_on};
pub use code::{sign_in_by_code, sign_in_by_code_on};
pub use orgs::{
    autonomy_policy, autonomy_policy_verified, autonomy_policy_verified_on,
    canonical_policy_payload, fetch_logos_on as fetch_org_logos_on, policy as org_policy,
    policy_cached as org_policy_cached, policy_is_expired, policy_needs_renewal,
    policy_renew_at_secs, policy_retry_backoff_secs, read_on as read_orgs_on,
    refresh as refresh_orgs, refresh_on as refresh_orgs_on, refresh_org_policy_if_expired,
    refresh_orgs_single_flight_on, server_eligible_for_policy_refresh, server_renewal_schedule,
    stale_expired_server_for_org, start_policy_renewal, verify_policy_record, wake_policy_renewal,
    OrgAutonomyPolicyRecord, OrgPolicy, PolicySigningKeys, PolicyVerification, RenewalSchedule,
    DEFAULT_OFFLINE_GRACE_SECS, ON_DEMAND_POLICY_REFRESH_TIMEOUT,
};
pub use server_config::load_and_apply as load_server_config;
pub use sikemux_calls::account::AccountPictureParams;
pub use sikemux_calls::account::{JoinedOrg, SeatFoldLink, SignInCode, SignInPage};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use sikemux_loopback::{challenge, Callback, Finish, LoopbackError};
use sikemux_process::sync::Locked;
use tokio::sync::{oneshot, watch, Notify};

use crate::accounts::protocol::{
    AccountProfile, Device, FoldIntent, FoldStart, FoldWhy, MacSignIn, MacSignInFinish,
    MacSignInState, Org, OrgJoin,
};
use sikemux_view::device::{AccountInfo, AccountOrg};
use sikemux_wire::protocol::HostRegistration;

use self::api::as_host_on;
use super::access::Peer;
use super::changed::Topic;
use super::join::NAME_LIMIT;
use super::registry::ServerContext;
use super::remote_image::PictureData;
use super::{remote, Core, CoreError, CoreResult};
use crate::accounts::feature_name;

/// The Clerk instance accounts live in, and this host's OAuth client there.
/// Dev builds use Clerk's development instance, which the accounts server on
/// this computer trusts.
#[cfg(not(debug_assertions))]
const CLERK: &str = "https://clerk.sikemux.com";
#[cfg(not(debug_assertions))]
const CLIENT_ID: &str = "I4QXaIf3c7zntZR8";
#[cfg(debug_assertions)]
const CLERK: &str = "https://immense-llama-6668.clerk.accounts.dev";
#[cfg(debug_assertions)]
const CLIENT_ID: &str = "IfRz79s1n2WGOt3J";
const SCOPES: &str = "email profile";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How often the name and picture are looked at, and how soon a failed
/// fetch of them is tried again.
const PROFILE_RETRY: Duration = Duration::from_secs(15 * 60);
/// How often the core looks whether the person renamed this computer.
const RENAME_CHECK: Duration = Duration::from_secs(30);
pub(super) const FOLDER: &str = "account";

#[cfg(not(any(test, feature = "testing")))]
const KEY_SERVICE: &str = "sikemux-account";
#[cfg(any(test, feature = "testing"))]
const KEY_SERVICE: &str = "sikemux-account-test";

/// Who signed this host in from the browser.
#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    user_id: String,
    email: Option<String>,
}

/// A sign-in under way.
struct Flight {
    cancel: oneshot::Sender<()>,
    done: watch::Receiver<Option<Result<AccountInfo, String>>>,
}

/// Cached Ed25519 signature verification result for an org's autonomy policy record.
#[derive(Clone)]
pub(crate) struct CachedSigVerification {
    pub(crate) generation: u64,
    pub(crate) keys: Option<PolicySigningKeys>,
    pub(crate) outcome: orgs::SigVerification,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PolicyCacheSource {
    #[default]
    Unloaded,
    MissingOnDisk,
    LoadedFromDisk,
    FetchedFromServer,
}

#[derive(Default)]
struct AutonomyPolicyCache {
    policies: Option<HashMap<String, OrgAutonomyPolicyRecord>>,
    corrupt: bool,
    source: PolicyCacheSource,
}

pub struct Account {
    /// Who signed in, as the keychain keeps it, once read; the core is the
    /// only one that writes it.
    saved: Mutex<Option<Option<Saved>>>,
    /// What clients are sent.
    shown: Mutex<Option<AccountInfo>>,
    /// The orgs in what clients are sent are what the account answered, not empty because this
    /// host has not heard.
    orgs_heard: AtomicBool,
    stood_in: AtomicBool,
    /// Whether the most recent org policy sync reached the server.
    orgs_policy_reachable: AtomicBool,
    /// Cached org collaboration policies indexed by org ID (`None` until first load).
    org_policies: Mutex<Option<HashMap<String, OrgPolicy>>>,
    /// Cached org autonomy policies and disk-corruption flag guarded by one mutex so readers
    /// never observe a torn `(policies, corrupt)` snapshot.
    autonomy_policies: Mutex<AutonomyPolicyCache>,
    /// Generation bumped whenever autonomy policies, signing keys, or corrupt state mutate.
    policy_cache_gen: AtomicU64,
    /// Cached Ed25519 signature verification outcomes per org ID to avoid re-verifying on every view.
    verified_signatures: Mutex<HashMap<String, CachedSigVerification>>,
    /// Highest verified `policy_version` observed per org to prevent rollback attacks.
    max_policy_versions: Mutex<HashMap<String, u64>>,
    /// Optional runtime/test Ed25519 signing keys for verifying signed org policy envelopes.
    policy_signing_keys: Mutex<Option<PolicySigningKeys>>,
    /// Non-empty when the server rejected host registration/requests with `device_pending_approval`.
    pending_approval: Mutex<Option<String>>,
    last_fold_id: Mutex<Option<String>>,
    flight: Mutex<Option<Flight>>,
    profile_tried: Mutex<Option<Instant>>,
    /// Active single-flight `/v1/account/orgs` refresh coalescing concurrent callers per server.
    pub(crate) orgs_refresh_flight: Mutex<Option<watch::Receiver<bool>>>,
    /// Last time a sync policy check kicked a debounced background refresh for an expired cache.
    pub(crate) stale_refresh_kicked_at: Mutex<Option<Instant>>,
    /// Shared wake signal into the core-wide proactive policy renewal loop.
    policy_renewal_wake: Mutex<Option<Arc<Notify>>>,
}

impl Default for Account {
    fn default() -> Self {
        Self {
            saved: Mutex::new(None),
            shown: Mutex::new(None),
            orgs_heard: AtomicBool::new(false),
            stood_in: AtomicBool::new(false),
            orgs_policy_reachable: AtomicBool::new(true),
            org_policies: Mutex::new(None),
            autonomy_policies: Mutex::new(AutonomyPolicyCache::default()),
            policy_cache_gen: AtomicU64::new(0),
            verified_signatures: Mutex::new(HashMap::new()),
            max_policy_versions: Mutex::new(HashMap::new()),
            policy_signing_keys: Mutex::new(None),
            pending_approval: Mutex::new(None),
            last_fold_id: Mutex::new(None),
            flight: Mutex::new(None),
            profile_tried: Mutex::new(None),
            orgs_refresh_flight: Mutex::new(None),
            stale_refresh_kicked_at: Mutex::new(None),
            policy_renewal_wake: Mutex::new(None),
        }
    }
}

impl Account {
    pub fn shown(&self) -> Option<AccountInfo> {
        self.shown.locked().clone()
    }

    /// True only when an in-process test injected an account view via `stand_in`.
    pub fn is_stood_in(&self) -> bool {
        self.stood_in.load(Ordering::Acquire)
    }

    /// The orgs the account holds a seat in, or None while this host has not heard which.
    pub fn orgs(&self) -> Option<Vec<AccountOrg>> {
        let shown = self.shown.locked();
        let heard = self.orgs_heard.load(Ordering::Acquire);
        (shown.as_ref().filter(|_| heard)).map(|shown| shown.orgs.clone())
    }

    pub fn pending_approval_reason(&self) -> Option<String> {
        self.pending_approval.locked().clone()
    }

    pub fn set_pending_approval(&self, reason: Option<String>) {
        *self.pending_approval.locked() = reason;
    }

    pub fn clear_pending_approval(&self) {
        *self.pending_approval.locked() = None;
    }

    pub fn orgs_policy_reachable(&self) -> bool {
        self.orgs_policy_reachable.load(Ordering::Acquire)
    }

    pub fn set_orgs_policy_reachable(&self, reachable: bool) {
        self.orgs_policy_reachable
            .store(reachable, Ordering::Release);
    }

    pub fn orgs_policy_corrupt(&self) -> bool {
        self.autonomy_policies.locked().corrupt
    }

    pub fn set_orgs_policy_corrupt(&self, corrupt: bool) {
        {
            let mut guard = self.autonomy_policies.locked();
            guard.corrupt = corrupt;
            self.policy_cache_gen.fetch_add(1, Ordering::AcqRel);
        }
        self.verified_signatures.locked().clear();
    }

    pub fn set_org_policies(&self, policies: HashMap<String, OrgPolicy>) {
        *self.org_policies.locked() = Some(policies);
    }

    pub(crate) fn cached_org_policy(&self, org_id: &str) -> Option<OrgPolicy> {
        let guard = self.org_policies.locked();
        guard
            .as_ref()
            .map(|map| map.get(org_id).copied().unwrap_or_default())
    }

    pub(crate) fn attach_policy_renewal_wake(&self, wake: Arc<Notify>) {
        *self.policy_renewal_wake.locked() = Some(wake);
    }

    fn notify_policy_renewal(&self) {
        if let Some(wake) = self.policy_renewal_wake.locked().as_ref() {
            wake.notify_one();
        }
    }

    pub fn set_autonomy_policies(&self, policies: HashMap<String, OrgAutonomyPolicyRecord>) {
        let _ = self.set_autonomy_policies_with_gen(policies);
    }

    pub(crate) fn set_autonomy_policies_with_gen(
        &self,
        policies: HashMap<String, OrgAutonomyPolicyRecord>,
    ) -> u64 {
        let generation = {
            let mut guard = self.autonomy_policies.locked();
            guard.policies = Some(policies);
            guard.source = PolicyCacheSource::FetchedFromServer;
            self.policy_cache_gen.fetch_add(1, Ordering::AcqRel) + 1
        };
        self.verified_signatures.locked().clear();
        self.notify_policy_renewal();
        generation
    }

    pub(crate) fn set_autonomy_policies_with_corrupt(
        &self,
        policies: HashMap<String, OrgAutonomyPolicyRecord>,
        corrupt: bool,
    ) -> u64 {
        let generation = {
            let mut guard = self.autonomy_policies.locked();
            guard.corrupt = corrupt;
            guard.policies = Some(policies);
            guard.source = PolicyCacheSource::FetchedFromServer;
            self.policy_cache_gen.fetch_add(1, Ordering::AcqRel) + 1
        };
        self.verified_signatures.locked().clear();
        self.notify_policy_renewal();
        generation
    }

    pub(crate) fn clear_autonomy_policies(&self) {
        {
            let mut guard = self.autonomy_policies.locked();
            guard.corrupt = false;
            guard.policies = None;
            guard.source = PolicyCacheSource::Unloaded;
            self.policy_cache_gen.fetch_add(1, Ordering::AcqRel);
        }
        self.verified_signatures.locked().clear();
        self.notify_policy_renewal();
    }

    pub(crate) fn autonomy_policies_unloaded(&self) -> bool {
        self.autonomy_policies.locked().policies.is_none()
    }

    pub(crate) fn set_autonomy_policies_if_unloaded(
        &self,
        policies: HashMap<String, OrgAutonomyPolicyRecord>,
        corrupt: bool,
        source: PolicyCacheSource,
    ) -> bool {
        let installed = {
            let mut guard = self.autonomy_policies.locked();
            if guard.policies.is_some() {
                false
            } else {
                guard.corrupt = corrupt;
                guard.policies = Some(policies);
                guard.source = source;
                self.policy_cache_gen.fetch_add(1, Ordering::AcqRel);
                true
            }
        };
        if installed {
            self.verified_signatures.locked().clear();
            self.notify_policy_renewal();
        }
        installed
    }

    /// Installs `(policies, corrupt, source)` only if the autonomy policy cache is still unloaded,
    /// and returns the winning `(record, corrupt, source, generation)` snapshot for `org_id` under
    /// the same mutex critical section so cold-start disk loads never clobber concurrent network
    /// refreshes.
    pub(crate) fn install_autonomy_policies_if_unloaded_and_get(
        &self,
        org_id: &str,
        policies: HashMap<String, OrgAutonomyPolicyRecord>,
        corrupt: bool,
        source: PolicyCacheSource,
    ) -> (
        Option<OrgAutonomyPolicyRecord>,
        bool,
        PolicyCacheSource,
        u64,
    ) {
        let (installed, snapshot) = {
            let mut guard = self.autonomy_policies.locked();
            let (installed, generation) = if guard.policies.is_some() {
                (false, self.policy_cache_gen.load(Ordering::Acquire))
            } else {
                guard.corrupt = corrupt;
                guard.policies = Some(policies);
                guard.source = source;
                (
                    true,
                    self.policy_cache_gen.fetch_add(1, Ordering::AcqRel) + 1,
                )
            };
            let record = guard
                .policies
                .as_ref()
                .and_then(|map| map.get(org_id).cloned());
            (installed, (record, guard.corrupt, guard.source, generation))
        };
        if installed {
            self.verified_signatures.locked().clear();
            self.notify_policy_renewal();
        }
        snapshot
    }

    /// Earliest proactive renewal timestamp (Unix seconds) across cached autonomy policies that
    /// carry an `expires_at`, or `None` when no cached policy expires.
    pub fn earliest_policy_renew_at_secs(&self) -> Option<i64> {
        let guard = self.autonomy_policies.locked();
        guard
            .policies
            .as_ref()?
            .values()
            .filter_map(orgs::policy_renew_at_secs)
            .min()
    }

    /// Whether any cached autonomy policy on this account is expired or inside its pre-expiry
    /// renewal window at `now_secs`.
    pub fn has_policy_due_for_renewal_at(&self, now_secs: i64) -> bool {
        self.earliest_policy_renew_at_secs()
            .is_some_and(|renew_at| now_secs >= renew_at)
    }

    /// Whether any cached autonomy policy on this account is expired or inside its pre-expiry
    /// renewal window right now.
    pub fn has_policy_due_for_renewal(&self) -> bool {
        self.has_policy_due_for_renewal_at(orgs::now_unix_secs())
    }

    pub fn set_policy_signing_keys(&self, keys: Option<PolicySigningKeys>) {
        {
            let mut guard = self.policy_signing_keys.locked();
            *guard = keys;
            self.policy_cache_gen.fetch_add(1, Ordering::AcqRel);
        }
        self.verified_signatures.locked().clear();
    }

    pub fn policy_signing_keys(&self) -> Option<PolicySigningKeys> {
        self.policy_signing_keys.locked().clone()
    }

    pub(crate) fn autonomy_policy_state_and_gen(&self) -> (bool, PolicyCacheSource, u64) {
        let guard = self.autonomy_policies.locked();
        (
            guard.corrupt,
            guard.source,
            self.policy_cache_gen.load(Ordering::Acquire),
        )
    }

    pub(crate) fn cached_sig_verification(
        &self,
        org_id: &str,
        generation: u64,
        keys: &Option<PolicySigningKeys>,
    ) -> Option<orgs::SigVerification> {
        let guard = self.verified_signatures.locked();
        let entry = guard.get(org_id)?;
        (entry.generation == generation && entry.keys == *keys).then(|| entry.outcome.clone())
    }

    pub(crate) fn store_sig_verification(
        &self,
        org_id: &str,
        generation: u64,
        keys: Option<PolicySigningKeys>,
        outcome: orgs::SigVerification,
    ) {
        let mut guard = self.verified_signatures.locked();
        if self.policy_cache_gen.load(Ordering::Acquire) != generation {
            return;
        }
        guard.insert(
            org_id.to_owned(),
            CachedSigVerification {
                generation,
                keys,
                outcome,
            },
        );
    }

    pub(crate) fn check_and_record_policy_version(
        &self,
        org_id: &str,
        version: Option<u64>,
    ) -> Result<(), u64> {
        let mut versions = self.max_policy_versions.locked();
        match version {
            Some(ver) => {
                if let Some(&previous) = versions.get(org_id) {
                    if ver < previous {
                        return Err(previous);
                    }
                }
                versions.insert(org_id.to_owned(), ver);
                Ok(())
            }
            None => {
                if let Some(&previous) = versions.get(org_id) {
                    return Err(previous);
                }
                Ok(())
            }
        }
    }

    pub(crate) fn cached_autonomy_policy_with_gen(
        &self,
        org_id: &str,
    ) -> Option<(
        Option<OrgAutonomyPolicyRecord>,
        bool,
        PolicyCacheSource,
        u64,
    )> {
        let guard = self.autonomy_policies.locked();
        guard.policies.as_ref().map(|map| {
            (
                map.get(org_id).cloned(),
                guard.corrupt,
                guard.source,
                self.policy_cache_gen.load(Ordering::Acquire),
            )
        })
    }

    /// Sets the account view directly for in-process tests without contacting the accounts server.
    pub fn stand_in(&self, info: AccountInfo) {
        self.stood_in.store(true, Ordering::Release);
        *self.shown.locked() = Some(info);
        self.orgs_heard.store(true, Ordering::Release);
    }
}

/// The keychain takes only token-like text, so the saved sign-in goes in as base64 JSON.
fn encode_saved(saved: &Saved) -> CoreResult<String> {
    Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(saved)?))
}

fn decode_saved(text: &str) -> Option<Saved> {
    sikemux_base::json::from_slice(&URL_SAFE_NO_PAD.decode(text.trim()).ok()?).ok()
}

async fn saved_on(server: &ServerContext) -> Option<Saved> {
    if let Some(saved) = server.account.saved.locked().clone() {
        return saved;
    }
    let key_acct = server.keychain_account();
    let read = sikemux_base::runtime::spawn_blocking(move || {
        sikemux_keychain::read(KEY_SERVICE, &key_acct)
    })
    .await
    .ok()
    .and_then(Result::ok)
    .flatten()
    .and_then(|text| decode_saved(&text));
    *server.account.saved.locked() = Some(read.clone());
    read
}

async fn keep_saved_on(server: &ServerContext, saved: Option<Saved>) -> CoreResult<()> {
    if saved.is_none() {
        eprintln!(
            "sikemux core: deleting the saved sign-in from the keychain for {}",
            server.server_id
        );
    }
    let text = saved.as_ref().map(encode_saved).transpose()?;
    let key_acct = server.keychain_account();
    sikemux_base::runtime::spawn_blocking(move || match text {
        Some(text) => sikemux_keychain::write(KEY_SERVICE, &key_acct, &text),
        None => sikemux_keychain::delete(KEY_SERVICE, &key_acct),
    })
    .await
    .map_err(|error| CoreError::from(error.to_string()))?
    .map_err(|error| CoreError::from(error.to_string()))?;
    *server.account.saved.locked() = Some(saved);
    Ok(())
}

/// The account let this host go while it was not looking: the core has a key
/// but no longer this account as its owner.
fn released(owner: Option<&str>, has_key: bool, user_id: &str) -> bool {
    has_key && owner != Some(user_id)
}

pub(crate) fn folder(core: &Core) -> Option<PathBuf> {
    folder_for(core, &core.servers().primary())
}

pub(crate) fn folder_for(core: &Core, server: &ServerContext) -> Option<PathBuf> {
    if let Some(dir) = &server.account_dir {
        return Some(dir.clone());
    }
    server
        .is_primary()
        .then(|| core.data_dir().as_ref().map(|dir| dir.join(FOLDER)))
        .flatten()
}

pub async fn forget_on(core: &Core, server: &ServerContext) -> CoreResult<()> {
    keep_saved_on(server, None).await?;
    if let Some(folder) = folder_for(core, server) {
        profile::forget(&folder).await?;
    }
    Ok(())
}

/// Works out what clients show of the primary account again, and tells them when it
/// changed.
pub async fn show(core: &Core) {
    show_on(core, &core.servers().primary()).await;
}

/// Works out what clients show of `server`'s account again, and tells them when it
/// changed. A sign-in the account let go of while the host was not looking
/// is forgotten here.
pub async fn show_on(core: &Core, server: &ServerContext) {
    if server.account.stood_in.load(Ordering::Acquire) {
        return;
    }
    let owner = server.remote.owner();
    let mut saved = saved_on(server).await;
    let has_key = server.remote.host_key().is_some();
    if saved
        .as_ref()
        .is_some_and(|saved| released(owner.as_deref(), has_key, &saved.user_id))
    {
        eprintln!(
            "sikemux core: the account on {} no longer owns this host, so its saved sign-in is forgotten",
            server.server_id
        );
        if let Err(error) = forget_on(core, server).await {
            eprintln!("sikemux core: could not forget the account: {error}");
        }
        saved = None;
    }
    if owner.is_none() {
        *server.account.last_fold_id.locked() = None;
    }
    let last_fold_id = server.account.last_fold_id.locked().clone();
    let pending_approval_reason = server.account.pending_approval_reason();
    let pending_approval = pending_approval_reason.is_some();
    let mut orgs_heard = false;
    let shown = match (owner, folder_for(core, server)) {
        (None, _) => None,
        (Some(owner), Some(folder)) => {
            let profile = profile::read(&folder)
                .await
                .filter(|profile| profile.user_id == owner);
            let picture_hash = profile
                .as_ref()
                .and_then(|profile| profile.picture.as_deref())
                .filter(|url| profile::picture_path(&folder, url).is_file())
                .map(profile::cache_key);
            let saved_email = saved
                .filter(|saved| saved.user_id == owner)
                .and_then(|saved| saved.email);
            let (name, email, staff) = match profile {
                Some(profile) => (profile.name, profile.email.or(saved_email), profile.staff),
                None => (None, saved_email, false),
            };
            let allowance = allowance::read(&folder, &owner).await;
            let orgs = orgs::read_for(server, &folder, &owner).await;
            orgs_heard = orgs.is_some();
            Some(AccountInfo {
                name,
                email,
                picture_hash,
                staff,
                flags: flags::resolve(staff, &server.remote.flags_off()),
                features: allowance
                    .map(|allowance| allowance.features.into_iter().map(feature_name).collect()),
                orgs: orgs.unwrap_or_default(),
                last_fold_id,
                pending_approval,
                pending_approval_reason,
            })
        }
        (Some(_), None) => Some(AccountInfo {
            name: None,
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            orgs: Vec::new(),
            last_fold_id,
            pending_approval,
            pending_approval_reason,
        }),
    };
    let changed = {
        let mut kept = server.account.shown.locked();
        let changed = *kept != shown;
        *kept = shown;
        (server.account.orgs_heard).store(orgs_heard, Ordering::Release);
        changed
    };
    if changed {
        core.changed(What::Read(Topic::Account));
        (core.remote_above().account_changed)(core);
        (core.remote_above().check_updates_soon)(core);
    }
}

/// Shows the accounts once the core is up, then asks each signed-in server for
/// the name and picture again whenever the cached ones are a few hours old.
pub fn start(core: &Arc<Core>) {
    let core = Arc::downgrade(core);
    follow_renames(core.clone());
    orgs::start_policy_renewal(core.clone());
    sikemux_base::runtime::spawn_task(async move {
        loop {
            let Some(alive) = core.upgrade() else {
                return;
            };
            for server in alive.servers().list() {
                refresh_profile_on(&alive, &server).await;
                orgs::ensure_logos_on(&alive, &server).await;
                devices::keep_name_current_on(&alive, &server).await;
            }
            drop(alive);
            tokio::time::sleep(PROFILE_RETRY).await;
        }
    });
}

/// Passes the computer's new name on soon after the person renames it: to every signed-in server,
/// which tells the other devices and hosts, and to the devices paired here.
fn follow_renames(core: std::sync::Weak<Core>) {
    sikemux_base::runtime::spawn_task(async move {
        let mut ticker = tokio::time::interval(RENAME_CHECK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let Some(alive) = core.upgrade() else {
                return;
            };
            if let Ok(Some(_)) = sikemux_base::runtime::spawn_blocking(super::host::renamed).await {
                for server in alive.servers().list() {
                    devices::keep_name_current_on(&alive, &server).await;
                }
                remote::announce(&alive);
            }
        }
    });
}

async fn refresh_profile_on(core: &Core, server: &ServerContext) {
    let (Some(owner), Some(folder)) = (server.remote.owner(), folder_for(core, server)) else {
        show_on(core, server).await;
        return;
    };
    let stale = profile::read(&folder)
        .await
        .filter(|profile| profile.user_id == owner)
        .is_none_or(|profile| profile.is_stale(profile::now()));
    let tried_lately = server
        .account
        .profile_tried
        .locked()
        .is_some_and(|at| at.elapsed() < PROFILE_RETRY);
    if stale && !tried_lately {
        *server.account.profile_tried.locked() = Some(Instant::now());
        if let Ok(account) =
            as_host_on::<AccountProfile>(core, server, Method::GET, "/v1/account/profile", None)
                .await
        {
            let fresh = profile::from_account(account, owner, profile::now());
            let _ = profile::save(&folder, &fresh).await;
        }
    }
    show_on(core, server).await;
}

/// The account's picture, while `hash` names the one cached on any configured server.
pub async fn picture(core: &Core, hash: &str) -> Option<PictureData> {
    for server in core.servers().list() {
        let Some(dir) = folder_for(core, &server) else {
            continue;
        };
        if let Some((mime, bytes)) = profile::picture(&dir, hash).await {
            return Some(PictureData {
                mime: mime.to_string(),
                data: STANDARD.encode(bytes),
            });
        }
    }
    None
}

pub async fn org_logo(core: &Core, id: &str) -> Option<PictureData> {
    for server in core.servers().list() {
        let Some(dir) = folder_for(core, &server) else {
            continue;
        };
        if let Some((mime, bytes)) = orgs::logo(&dir, id).await {
            return Some(PictureData {
                mime: mime.to_string(),
                data: STANDARD.encode(bytes),
            });
        }
    }
    None
}

fn authorize_url(redirect: &str, state: &str, challenge: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", CLIENT_ID)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect)
        .append_pair("scope", SCOPES)
        .append_pair("state", state)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();
    format!("{CLERK}/oauth/authorize?{query}")
}

/// Starts a browser sign-in (Clerk or OIDC PKCE) on a specific `server`.
/// Multiple servers can sign in concurrently using independent loopback listeners and auth modes.
pub async fn sign_in_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    peer: Peer,
) -> CoreResult<SignInPage> {
    sikemux_keychain::ready().map_err(|error| CoreError::from(error.to_string()))?;
    server.account.clear_pending_approval();

    let api_base = server.api_origin();
    let ca_path = server.extra_ca_certs();
    let discovered = match crate::accounts::auth_config::fetch_auth_config_for(
        &api_base,
        ca_path.as_deref().map(Path::new),
    )
    .await
    {
        Ok(config) => {
            server.update_from_auth_config(&config);
            let _ = core.servers().persist();
            if server.is_primary() {
                server_config::record_discovery(core, &config).await;
            }
            Some(config)
        }
        Err(error) => {
            if !server.is_cloud() || api_base != crate::accounts::default_api_base() {
                return Err(CoreError::from(error));
            }
            None
        }
    };

    let refused = |error: LoopbackError| CoreError::from(error.0);
    let signed_in = format!("{}/signed-in", server.app_origin().trim_end_matches('/'));
    let callback = Callback::bind_any(
        "/callback",
        Finish::Redirect {
            refused: format!("{signed_in}?cancelled"),
            done: signed_in,
        },
    )
    .await
    .map_err(refused)?;
    let state = sikemux_loopback::new_state().map_err(refused)?;
    let verifier = sikemux_loopback::new_verifier().map_err(refused)?;
    let url = match discovered {
        Some(ref config) => crate::accounts::auth_config::mac_authorize_url(
            config,
            callback.redirect_uri(),
            &state,
            &challenge(&verifier),
            CLERK,
            CLIENT_ID,
            SCOPES,
        )
        .map_err(CoreError::from)?,
        None => authorize_url(callback.redirect_uri(), &state, &challenge(&verifier)),
    };
    let signing = core.clone();
    let server_signing = server.clone();
    take_off_on(server, async move {
        finish_on(
            &signing,
            &server_signing,
            &peer,
            &callback,
            &state,
            &verifier,
        )
        .await
    });
    Ok(SignInPage { url })
}

/// Bounded inline wait for on-demand `Refusal::UnknownKey` `/v1/auth/config` recovery.
pub const UNKNOWN_KEY_REFRESH_TIMEOUT: Duration = Duration::from_secs(3);
/// Cooldown after a successful `/v1/auth/config` refresh that populated a valid join signing key.
pub const UNKNOWN_KEY_REFRESH_POSITIVE_COOLDOWN: Duration = Duration::from_secs(60);
/// Short negative cooldown after a failed or empty-key `/v1/auth/config` refresh so mid-rollout
/// servers recover promptly without allowing request amplification.
pub const UNKNOWN_KEY_REFRESH_NEGATIVE_COOLDOWN: Duration = Duration::from_secs(5);

struct AuthConfigRefreshFlightGuard {
    server: Arc<ServerContext>,
    done_tx: watch::Sender<bool>,
    outcome: Option<super::registry::AuthConfigRefreshOutcome>,
    positive_cooldown: Duration,
    negative_cooldown: Duration,
}

impl AuthConfigRefreshFlightGuard {
    fn set_outcome(&mut self, outcome: super::registry::AuthConfigRefreshOutcome) {
        self.outcome = Some(outcome);
    }
}

impl Drop for AuthConfigRefreshFlightGuard {
    fn drop(&mut self) {
        let outcome = self
            .outcome
            .unwrap_or(super::registry::AuthConfigRefreshOutcome::FailedOrEmpty);
        self.server.finish_auth_config_refresh(
            outcome,
            self.positive_cooldown,
            self.negative_cooldown,
        );
        let _ = self.done_tx.send(true);
    }
}

async fn refresh_auth_config_inner(
    core: &Core,
    server: &ServerContext,
    no_cache: bool,
) -> super::registry::AuthConfigRefreshOutcome {
    if server.is_cloud() {
        return super::registry::AuthConfigRefreshOutcome::FailedOrEmpty;
    }
    let before_key = server.join_signing_key();
    let api_base = server.api_origin();
    let ca_path = server.extra_ca_certs();
    let fetched = if no_cache {
        crate::accounts::auth_config::fetch_auth_config_fresh_for(
            &api_base,
            ca_path.as_deref().map(Path::new),
        )
        .await
    } else {
        crate::accounts::auth_config::fetch_auth_config_for(
            &api_base,
            ca_path.as_deref().map(Path::new),
        )
        .await
    };
    match fetched {
        Ok(config) => {
            let entry_changed = server.update_from_auth_config(&config);
            if entry_changed {
                let _ = core.servers().persist();
            }
            if server.is_primary() {
                server_config::record_discovery(core, &config).await;
            }
            let after_key = server.join_signing_key();
            let key_changed = after_key != before_key;
            let fetched_valid_key = config.join_public_key().is_some()
                && config.join_key_id().is_some()
                && after_key.is_some();
            if fetched_valid_key {
                super::registry::AuthConfigRefreshOutcome::KeyPopulated { key_changed }
            } else {
                super::registry::AuthConfigRefreshOutcome::FailedOrEmpty
            }
        }
        Err(error) => {
            eprintln!(
                "sikemux core: could not refresh auth config for {}: {error}",
                server.server_id
            );
            super::registry::AuthConfigRefreshOutcome::FailedOrEmpty
        }
    }
}

/// Refreshes `GET /v1/auth/config` for a non-Cloud server so existing self-hosted installs
/// acquire initial or rotated `joinPublicKey`/`joinKeyId` metadata on startup or reconnect.
/// Returns `true` when the server's validated join signing key changed.
pub async fn refresh_auth_config_on(core: &Core, server: &ServerContext) -> bool {
    matches!(
        refresh_auth_config_inner(core, server, false).await,
        super::registry::AuthConfigRefreshOutcome::KeyPopulated { key_changed: true }
    )
}

fn start_unknown_key_auth_config_refresh(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    positive_cooldown: Duration,
    negative_cooldown: Duration,
) -> Option<watch::Receiver<bool>> {
    match server.begin_auth_config_refresh() {
        super::registry::AuthConfigRefreshFlight::Skipped => None,
        super::registry::AuthConfigRefreshFlight::Wait(rx) => Some(rx),
        super::registry::AuthConfigRefreshFlight::Leader { done_tx, done_rx } => {
            let core = Arc::clone(core);
            let server = Arc::clone(server);
            sikemux_base::runtime::spawn_task(async move {
                let mut guard = AuthConfigRefreshFlightGuard {
                    server: Arc::clone(&server),
                    done_tx,
                    outcome: None,
                    positive_cooldown,
                    negative_cooldown,
                };
                let outcome = refresh_auth_config_inner(&core, &server, true).await;
                guard.set_outcome(outcome);
                drop(guard);
                if matches!(
                    outcome,
                    super::registry::AuthConfigRefreshOutcome::KeyPopulated { key_changed: true }
                ) {
                    (core.remote_above().dead_drop_ready)(&core, server.server_id.clone());
                }
            });
            Some(done_rx)
        }
    }
}

/// Bounded single-flight `Cache-Control: no-cache` `/v1/auth/config` refresh triggered inline when
/// a non-Cloud server refuses a peer ticket with `Refusal::UnknownKey`. Returns `true` when a
/// refresh flight completed within `timeout` so the caller should re-verify the ticket once inline.
pub async fn refresh_auth_config_on_unknown_key_with(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    timeout: Duration,
    positive_cooldown: Duration,
    negative_cooldown: Duration,
) -> bool {
    let Some(mut rx) =
        start_unknown_key_auth_config_refresh(core, server, positive_cooldown, negative_cooldown)
    else {
        return false;
    };
    tokio::time::timeout(timeout, async {
        let _ = rx.wait_for(|done| *done).await;
    })
    .await
    .is_ok()
}

/// Bounded inline single-flight `Cache-Control: no-cache` `/v1/auth/config` refresh using the
/// default timeout (3s), positive cooldown (60s), and negative cooldown (5s).
pub async fn refresh_auth_config_on_unknown_key(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
) -> bool {
    refresh_auth_config_on_unknown_key_with(
        core,
        server,
        UNKNOWN_KEY_REFRESH_TIMEOUT,
        UNKNOWN_KEY_REFRESH_POSITIVE_COOLDOWN,
        UNKNOWN_KEY_REFRESH_NEGATIVE_COOLDOWN,
    )
    .await
}

/// Fire-and-forget single-flight `Cache-Control: no-cache` `/v1/auth/config` refresh triggered
/// when a non-Cloud server refuses a ticket with `Refusal::UnknownKey` in background paths (such
/// as dead-drop pulls). Coalesces with any active inline refresh and applies the 60s positive /
/// 5s negative cooldown. Re-triggers `dead_drop_ready` if the validated join signing key changed.
pub fn trigger_auth_config_refresh_on_unknown_key(core: &Arc<Core>, server: &Arc<ServerContext>) {
    let _ = start_unknown_key_auth_config_refresh(
        core,
        server,
        UNKNOWN_KEY_REFRESH_POSITIVE_COOLDOWN,
        UNKNOWN_KEY_REFRESH_NEGATIVE_COOLDOWN,
    );
}

/// Runs `signing` as the sign-in under way on `server`, in place of any other, until it ends, is
/// cancelled or runs out of time.
fn take_off_on(
    server: &ServerContext,
    signing: impl Future<Output = Result<AccountInfo, String>> + Send + 'static,
) {
    let (cancel, cancelled) = oneshot::channel();
    let (done, finished) = watch::channel(None);
    if let Some(previous) = server.account.flight.locked().replace(Flight {
        cancel,
        done: finished,
    }) {
        let _ = previous.cancel.send(());
    }
    sikemux_base::runtime::spawn_task(async move {
        let result = tokio::select! {
            result = signing => result,
            _ = cancelled => Err("sign-in was cancelled".to_owned()),
            () = tokio::time::sleep(SIGN_IN_TIMEOUT) => Err("sign-in took too long; try again".to_owned()),
        };
        let _ = done.send(Some(result));
    });
}

/// Waits for the sign-in under way on the primary server, and answers with the account it signed
/// in to.
pub async fn sign_in_finished(core: &Core) -> CoreResult<AccountInfo> {
    sign_in_finished_on(&core.servers().primary()).await
}

/// Waits for the sign-in under way on `server`.
pub async fn sign_in_finished_on(server: &ServerContext) -> CoreResult<AccountInfo> {
    let mut done = server
        .account
        .flight
        .locked()
        .as_ref()
        .map(|flight| flight.done.clone())
        .ok_or("no sign-in is under way")?;
    let finished = done
        .wait_for(Option::is_some)
        .await
        .map_err(|_| CoreError::from("sign-in was cancelled"))?
        .clone();
    match finished {
        Some(result) => result.map_err(CoreError::from),
        None => Err("sign-in was cancelled".into()),
    }
}

pub fn cancel_sign_in_on(server: &ServerContext) {
    if let Some(flight) = server.account.flight.locked().take() {
        let _ = flight.cancel.send(());
    }
}

/// Takes this host off the primary account and turns remote access off, then forgets
/// the account here.
pub async fn sign_out(core: &Arc<Core>, peer: &Peer) -> CoreResult<()> {
    let server = core.servers().primary();
    sign_out_on(core, &server, peer).await
}

/// Takes this host off `server`'s account without disturbing any other server's plane.
pub async fn sign_out_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    peer: &Peer,
) -> CoreResult<()> {
    cancel_sign_in_on(server);
    remote::set_owner_on(core, server, None, peer).await?;
    *server.account.last_fold_id.locked() = None;
    server.account.clear_pending_approval();
    server.account.set_orgs_policy_reachable(true);
    server.account.clear_autonomy_policies();
    server.account.max_policy_versions.locked().clear();
    server.account.stood_in.store(false, Ordering::Release);
    let forget_result = forget_on(core, server).await;
    show_on(core, server).await;
    (core.remote_above().autonomy_policies_changed)(core);
    forget_result
}

pub async fn note_fold_done(core: &Core, fold_id: String) {
    note_fold_done_on(core, &core.servers().primary(), fold_id).await;
}

pub async fn note_fold_done_on(core: &Core, server: &ServerContext, fold_id: String) {
    *server.account.last_fold_id.locked() = Some(fold_id);
    show_on(core, server).await;
}

pub async fn start_seat_fold(core: &Core) -> CoreResult<SeatFoldLink> {
    let server = core.servers().primary();
    let body = serde_json::to_value(FoldStart {
        why: FoldWhy::Seat,
        invite_token: None,
    })?;
    let intent: FoldIntent =
        as_host_on(core, &server, Method::POST, "/v1/account/folds", Some(body)).await?;
    let base = server.app_origin();
    let url = format!(
        "{}/folds/{}#{}",
        base.trim_end_matches('/'),
        intent.id,
        intent.secret
    );
    Ok(SeatFoldLink {
        id: intent.id,
        url,
        expires_at: intent.expires_at,
    })
}

fn resolve_join_server(
    servers: &super::registry::ServerRegistry,
    server_origin: Option<&str>,
) -> CoreResult<Arc<ServerContext>> {
    let Some(raw) = server_origin else {
        return Ok(servers
            .for_origin(sikemux_client::accounts::config::CLOUD_API_ORIGIN)
            .unwrap_or_else(|| servers.primary()));
    };
    let canonical = sikemux_client::accounts::config::canonical_origin(raw)
        .map_err(|error| CoreError::from(format!("Invalid server URL: {error}")))?;
    servers.for_origin(&canonical).ok_or_else(|| {
        CoreError::from(format!(
            "Server {canonical} is not connected on this host. Add and sign in to it first."
        ))
    })
}

pub async fn join_org(
    core: &Core,
    token: String,
    server_origin: Option<String>,
) -> CoreResult<JoinedOrg> {
    let server = resolve_join_server(core.servers(), server_origin.as_deref())?;
    join_org_on(core, &server, token).await
}

/// Joins an organization for `peer`, scoping `Peer::Device` strictly to its owning server so a
/// remote phone on one server can never mutate or join orgs on Cloud or another server.
pub async fn join_org_for_peer(
    core: &Core,
    peer: &Peer,
    token: String,
    server_origin: Option<String>,
) -> CoreResult<JoinedOrg> {
    match peer {
        Peer::Device { server_id, .. } => {
            let own = core
                .servers()
                .get_str(server_id)
                .ok_or_else(|| CoreError::from(super::access::UNPAIRED))?;
            if let Some(raw) = server_origin.as_deref() {
                let target = resolve_join_server(core.servers(), Some(raw))?;
                if target.server_id != own.server_id {
                    return Err(CoreError::from(
                        "cannot join an organization on another server from this device",
                    ));
                }
            }
            join_org_on(core, &own, token).await
        }
        _ => join_org(core, token, server_origin).await,
    }
}

async fn join_org_on(core: &Core, server: &ServerContext, token: String) -> CoreResult<JoinedOrg> {
    let body = serde_json::to_value(OrgJoin { token })?;
    let org: Org = as_host_on(core, server, Method::POST, "/v1/orgs/join", Some(body)).await?;
    orgs::refresh_on(core, server).await;
    allowance::refresh_on(core, server).await;
    Ok(JoinedOrg {
        id: server.canonical_org_id(&org.id),
        name: org.name,
    })
}

async fn finish_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    peer: &Peer,
    callback: &Callback,
    state: &str,
    verifier: &str,
) -> Result<AccountInfo, String> {
    let landed = callback
        .code(state)
        .await
        .map_err(|error| format!("sign-in was not finished: {}", error.0))?;
    let code = landed.code().to_owned();
    let joined = join_on(core, server, peer, code, callback.redirect_uri(), verifier).await;
    landed
        .answer(joined.as_ref().map(drop).map_err(String::clone))
        .await;
    joined
}

/// Joins this host to the account whose sign-in gave `code` on `server`.
async fn join_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    peer: &Peer,
    code: String,
    redirect_uri: &str,
    verifier: &str,
) -> Result<AccountInfo, String> {
    let user_id = register_host_on(core, server, peer, code, redirect_uri, verifier).await?;
    keep_saved_on(
        server,
        Some(Saved {
            user_id: user_id.clone(),
            email: None,
        }),
    )
    .await
    .map_err(|error| error.to_string())?;
    if let Err(error) = remote::set_owner_on(core, server, Some(user_id.clone()), peer).await {
        let _ = keep_saved_on(server, None).await;
        return Err(error.to_string());
    }
    if let Some(email) = fetch_profile_on(core, server, &user_id).await {
        keep_saved_on(server, Some(Saved { user_id, email }))
            .await
            .map_err(|error| error.to_string())?;
    }
    signed_in_on(core, server).await
}

/// Reads the name and picture of the account this host just signed in to on `server`, and answers
/// with its email once the account answers.
async fn fetch_profile_on(
    core: &Core,
    server: &ServerContext,
    user_id: &str,
) -> Option<Option<String>> {
    let folder = folder_for(core, server);
    if let Some(folder) = &folder {
        let _ = profile::forget(folder).await;
    }
    let account =
        as_host_on::<AccountProfile>(core, server, Method::GET, "/v1/account/profile", None)
            .await
            .ok()?;
    let email = account.email.clone();
    if let Some(folder) = &folder {
        let fresh = profile::from_account(account, user_id.to_owned(), profile::now());
        let _ = profile::save(folder, &fresh).await;
    }
    *server.account.profile_tried.locked() = Some(Instant::now());
    Some(email)
}

async fn signed_in_on(core: &Core, server: &ServerContext) -> Result<AccountInfo, String> {
    show_on(core, server).await;
    server
        .account
        .shown()
        .ok_or_else(|| "the account let this host go as it signed in".to_owned())
}

/// Registers the core's per-server key with the account the browser signed in to on `server`.
async fn register_host_on(
    core: &Core,
    server: &ServerContext,
    peer: &Peer,
    code: String,
    redirect_uri: &str,
    verifier: &str,
) -> Result<String, String> {
    let sign_in = MacSignIn {
        code,
        code_verifier: verifier.to_owned(),
        redirect_uri: redirect_uri.to_owned(),
    };
    let state: MacSignInState = code::post_on(server, "/v1/mac-sign-ins", &sign_in).await?;
    sikemux_client::accounts::check_user_id(&state.account)?;
    let host = host_registration_on(server, &state.nonce, &state.account, peer)
        .await
        .map_err(|error| error.to_string())?;
    let finish = MacSignInFinish {
        key: host.key,
        name: host.name.chars().take(NAME_LIMIT).collect(),
        platform: super::host::PLATFORM,
        channel: host.channel.into(),
        nonce: state.nonce,
        signature: host.signature,
    };
    let _: Device =
        code::post_for_host_on(core, server, "/v1/mac-sign-ins/finish", &finish).await?;
    server.account.clear_pending_approval();
    Ok(state.account)
}

/// This host as `user_id`'s account is to register it on the primary server.
pub async fn host_registration(
    core: &Core,
    nonce: &str,
    user_id: &str,
    peer: &Peer,
) -> CoreResult<HostRegistration> {
    host_registration_on(&core.servers().primary(), nonce, user_id, peer).await
}

/// This host as `user_id`'s account is to register it on `server`, signed with `server`'s own
/// isolated Ed25519 host key.
pub async fn host_registration_on(
    server: &ServerContext,
    nonce: &str,
    user_id: &str,
    peer: &Peer,
) -> CoreResult<HostRegistration> {
    server.remote.may_join(user_id, peer)?;
    let (key, signature) = server.remote.sign_registration(nonce, user_id)?;
    let (host, name) =
        super::connection::blocking(|| Ok((super::host::info(), super::host::name()))).await?;
    Ok(HostRegistration {
        key,
        name,
        channel: host.channel,
        signature,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_sign_in_reaches_the_keychain_as_token_like_text_and_comes_back() {
        let saved = Saved {
            user_id: "user_1".into(),
            email: Some("someone@example.com".into()),
        };
        let text = encode_saved(&saved).expect("encode");
        assert!(text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')));
        let back = decode_saved(&text).expect("decode");
        assert_eq!(back.user_id, "user_1");
        assert_eq!(back.email.as_deref(), Some("someone@example.com"));
    }

    #[test]
    fn the_authorize_url_asks_for_a_pkce_code_back_on_this_mac() {
        let url = url::Url::parse(&authorize_url(
            "http://127.0.0.1:5555/callback",
            "s1",
            &challenge("v1"),
        ))
        .unwrap();
        let params: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params["client_id"], CLIENT_ID);
        assert_eq!(params["redirect_uri"], "http://127.0.0.1:5555/callback");
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["code_challenge"], challenge("v1"));
        assert_eq!(params["state"], "s1");
        assert!(!params["scope"].contains("offline_access"));
    }

    #[test]
    fn the_host_is_signed_in_only_while_the_core_keeps_the_account() {
        assert!(!released(Some("user_1"), true, "user_1"));
        assert!(released(None, true, "user_1"));
        assert!(released(Some("user_2"), true, "user_1"));
        assert!(!released(None, false, "user_1"));
    }

    #[test]
    fn join_org_routes_self_hosted_origin_strictly_and_never_falls_back_to_primary() {
        use super::super::registry::{ServerEntry, ServerRegistry};
        use sikemux_accounts::auth_config::AuthConfig;
        use sikemux_client::accounts::config::ServerId;

        let dir = tempfile::tempdir().expect("tempdir");
        let registry = ServerRegistry::new(Some(dir.path()), None);
        let ee_api = "https://api.sikemux.swishx.com";
        let ee_app = "https://app.sikemux.swishx.com";
        let ee_id = ServerId::from_origin(ee_api).expect("ee server id");
        let oidc_cfg: AuthConfig = serde_json::from_value(serde_json::json!({
            "provider": "oidc",
            "apiOrigin": ee_api,
            "appOrigin": ee_app,
            "serverName": "SwishX",
            "oidc": {
                "issuer": "https://login.microsoftonline.com/tenant/v2.0",
                "authorizeUrl": "https://login.microsoftonline.com/tenant/oauth2/v2.0/authorize",
                "clientId": "swishx-client",
                "scopes": ["openid", "profile", "email"],
                "providerKind": "microsoft",
                "label": "Microsoft"
            }
        }))
        .expect("oidc auth config");
        let ee_entry =
            ServerEntry::from_origin(ee_api, None, Some(&oidc_cfg), false).expect("ee entry");
        registry.add_or_update(ee_entry, false).expect("add ee");
        assert!(registry.primary().server_id.is_cloud());

        // None routes to primary (Cloud)
        let default_ctx = resolve_join_server(&registry, None).expect("default routes to primary");
        assert_eq!(default_ctx.server_id, ServerId::cloud());

        // Explicit self-hosted API origin routes to EE, NOT Cloud primary
        let ee_ctx = resolve_join_server(&registry, Some("HTTPS://API.SIKEMUX.SWISHX.COM:443/"))
            .expect("routes to ee by api_origin");
        assert_eq!(ee_ctx.server_id, ee_id);

        // Explicit self-hosted app_origin also resolves strictly to EE
        let ee_app_ctx =
            resolve_join_server(&registry, Some(ee_app)).expect("routes to ee by app_origin");
        assert_eq!(ee_app_ctx.server_id, ee_id);

        // Unknown self-hosted origin errors and NEVER falls back to primary
        let missing = resolve_join_server(&registry, Some("https://other.example.com"));
        assert!(
            missing.is_err(),
            "unknown server must error, not route to primary"
        );

        // Invalid or empty origin errors and NEVER falls back to primary
        for bad in [
            "",
            "http://api.sikemux.swishx.com",
            "javascript:alert(1)",
            "https://user:pass@api.sikemux.swishx.com",
            "https://api.sikemux.swishx.com/v1/orgs/join",
        ] {
            assert!(
                resolve_join_server(&registry, Some(bad)).is_err(),
                "invalid origin {bad:?} must error"
            );
        }
    }

    #[test]
    fn join_org_routes_cloud_invites_to_cloud_even_when_self_hosted_is_primary() {
        use super::super::registry::{ServerEntry, ServerRegistry};
        use sikemux_accounts::auth_config::AuthConfig;
        use sikemux_client::accounts::config::{ServerId, CLOUD_API_ORIGIN};

        let dir = tempfile::tempdir().expect("tempdir");
        let registry = ServerRegistry::new(Some(dir.path()), None);
        let ee_api = "https://api.sikemux.swishx.com";
        let ee_id = ServerId::from_origin(ee_api).expect("ee server id");
        let oidc_cfg: AuthConfig = serde_json::from_value(serde_json::json!({
            "provider": "oidc",
            "apiOrigin": ee_api,
            "appOrigin": "https://app.sikemux.swishx.com",
            "serverName": "SwishX",
            "oidc": {
                "issuer": "https://login.microsoftonline.com/tenant/v2.0",
                "authorizeUrl": "https://login.microsoftonline.com/tenant/oauth2/v2.0/authorize",
                "clientId": "swishx-client",
                "scopes": ["openid", "profile", "email"],
                "providerKind": "microsoft",
                "label": "Microsoft"
            }
        }))
        .expect("oidc auth config");
        let ee_entry =
            ServerEntry::from_origin(ee_api, None, Some(&oidc_cfg), true).expect("ee entry");
        registry
            .add_or_update(ee_entry, true)
            .expect("make ee primary");
        assert_eq!(registry.primary().server_id, ee_id);

        // Bare Cloud join (server_origin = None) MUST route to Cloud when Cloud is registered,
        // never leaking the Cloud token to the self-hosted primary server.
        let bare_ctx = resolve_join_server(&registry, None).expect("routes bare join to cloud");
        assert_eq!(bare_ctx.server_id, ServerId::cloud());

        // Explicit Cloud origin also routes to Cloud, not the self-hosted primary.
        let explicit_cloud =
            resolve_join_server(&registry, Some(CLOUD_API_ORIGIN)).expect("routes explicit cloud");
        assert_eq!(explicit_cloud.server_id, ServerId::cloud());

        // When Cloud is removed so only the self-hosted server exists, None falls back to primary,
        // while explicit Cloud origin strictly errors rather than leaking to self-hosted.
        registry.remove(&ServerId::cloud()).expect("remove cloud");
        assert_eq!(registry.primary().server_id, ee_id);
        let sole_ctx =
            resolve_join_server(&registry, None).expect("falls back to sole primary when no cloud");
        assert_eq!(sole_ctx.server_id, ee_id);
        assert!(
            resolve_join_server(&registry, Some(CLOUD_API_ORIGIN)).is_err(),
            "explicit Cloud origin must error when Cloud is not connected"
        );
    }

    #[tokio::test]
    async fn self_hosted_origins_save_load_refresh_and_delete_keychain_credentials_alongside_cloud()
    {
        use super::super::registry::{ServerContext, ServerEntry};

        let dir = tempfile::tempdir().expect("tempdir");
        let cloud = ServerContext::cloud_default(Some(dir.path()));
        let swishx_entry =
            ServerEntry::from_origin("https://api.sikemux.swishx.com", None, None, false)
                .expect("swishx entry");
        let swishx = ServerContext::new(swishx_entry.clone(), Some(dir.path())).expect("swishx");
        let custom_port_entry =
            ServerEntry::from_origin("https://api.example.com:8443", None, None, false)
                .expect("custom port entry");
        let custom_port =
            ServerContext::new(custom_port_entry.clone(), Some(dir.path())).expect("custom port");
        let default_port_entry =
            ServerEntry::from_origin("https://api.example.com", None, None, false)
                .expect("default port entry");
        let default_port =
            ServerContext::new(default_port_entry, Some(dir.path())).expect("default port");

        // Cloud preserves the exact legacy keychain account key so existing installs never re-auth.
        let expected_cloud_account = if cfg!(debug_assertions) {
            "dev"
        } else {
            "default"
        };
        assert_eq!(cloud.keychain_account(), expected_cloud_account);

        // Self-hosted origins map deterministically and collision-free without disallowed chars.
        assert_eq!(
            swishx.keychain_account(),
            format!("{expected_cloud_account}-{}", swishx.server_id)
        );
        assert_eq!(
            custom_port.keychain_account(),
            format!("{expected_cloud_account}-{}", custom_port.server_id)
        );
        assert_ne!(cloud.keychain_account(), swishx.keychain_account());
        assert_ne!(swishx.keychain_account(), custom_port.keychain_account());
        assert_ne!(
            custom_port.keychain_account(),
            default_port.keychain_account()
        );
        for acct in [
            cloud.keychain_account(),
            swishx.keychain_account(),
            custom_port.keychain_account(),
            default_port.keychain_account(),
        ] {
            assert!(
                !acct.contains('/'),
                "keychain account must not contain /: {acct}"
            );
        }

        // Save credentials concurrently for Cloud, SwishX, and a non-default port server.
        keep_saved_on(
            &cloud,
            Some(Saved {
                user_id: "user_cloud123".into(),
                email: Some("cloud@example.com".into()),
            }),
        )
        .await
        .expect("save cloud credential");
        keep_saved_on(
            &swishx,
            Some(Saved {
                user_id: "user_swishx123".into(),
                email: None,
            }),
        )
        .await
        .expect("save swishx credential");
        keep_saved_on(
            &custom_port,
            Some(Saved {
                user_id: "user_port8443".into(),
                email: Some("ops@example.com".into()),
            }),
        )
        .await
        .expect("save custom-port credential");

        // Refresh/update SwishX saved metadata (as join_on does after fetch_profile_on).
        keep_saved_on(
            &swishx,
            Some(Saved {
                user_id: "user_swishx123".into(),
                email: Some("member@swishx.com".into()),
            }),
        )
        .await
        .expect("refresh swishx credential");

        // Fresh ServerContext instances (cold in-memory cache, simulating core restart) load each
        // server's exact credential from sikemux-keychain without cross-server collision.
        let cloud_reloaded = ServerContext::cloud_default(Some(dir.path()));
        let swishx_reloaded =
            ServerContext::new(swishx_entry.clone(), Some(dir.path())).expect("swishx reload");
        let custom_port_reloaded =
            ServerContext::new(custom_port_entry.clone(), Some(dir.path())).expect("port reload");

        let loaded_cloud = saved_on(&cloud_reloaded).await.expect("cloud reloaded");
        assert_eq!(loaded_cloud.user_id, "user_cloud123");
        assert_eq!(loaded_cloud.email.as_deref(), Some("cloud@example.com"));

        let loaded_swishx = saved_on(&swishx_reloaded).await.expect("swishx reloaded");
        assert_eq!(loaded_swishx.user_id, "user_swishx123");
        assert_eq!(loaded_swishx.email.as_deref(), Some("member@swishx.com"));

        let loaded_port = saved_on(&custom_port_reloaded)
            .await
            .expect("custom port reloaded");
        assert_eq!(loaded_port.user_id, "user_port8443");
        assert_eq!(loaded_port.email.as_deref(), Some("ops@example.com"));

        // Deleting SwishX removes only SwishX; Cloud and custom-port remain intact.
        keep_saved_on(&swishx_reloaded, None)
            .await
            .expect("delete swishx credential");
        let swishx_after_delete =
            ServerContext::new(swishx_entry, Some(dir.path())).expect("swishx post-delete");
        assert!(saved_on(&swishx_after_delete).await.is_none());

        let cloud_still_there = ServerContext::cloud_default(Some(dir.path()));
        assert_eq!(
            saved_on(&cloud_still_there).await.map(|s| s.user_id),
            Some("user_cloud123".into())
        );
        let port_still_there =
            ServerContext::new(custom_port_entry, Some(dir.path())).expect("port post-delete");
        assert_eq!(
            saved_on(&port_still_there).await.map(|s| s.user_id),
            Some("user_port8443".into())
        );

        // Clean up remaining test entries from the test keychain service.
        keep_saved_on(&cloud_still_there, None)
            .await
            .expect("cleanup cloud");
        keep_saved_on(&port_still_there, None)
            .await
            .expect("cleanup custom port");
    }
}
