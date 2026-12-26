//! Scope Epoch key management across generic scopes (`personal:*`, `org:*`, `space:*`,
//! `project:*` — Rule #134), verifying the append-only Key Transparency log before trusting any
//! peer identity key and honoring `rotate_required` after member revocation.

use std::collections::BTreeMap;

use sikemux_crypto::epoch::{
    EpochHistoryMap, EpochKey, EpochPlace, EpochWrap, ScopeEpoch as CryptoScopeEpoch,
};
use sikemux_crypto::identity::{PersonalStateKek, Recipient};
use sikemux_crypto::object::{ObjectDek, ObjectPlace};

use super::super::{CoreError, CoreResult};
use super::client::CloudStateApi;
use super::keybag::UnlockedCloudState;
use super::keychain::PinnedKtTail;
use super::kt::{verify_kt_append, verify_kt_chain, VerifiedKtState};
use super::types::*;

/// Key material active for one scope (`personal:*` or shared `org:*`/`space:*`/`project:*`).
#[derive(Clone)]
pub enum ScopeSealKey {
    Personal(PersonalStateKek),
    Shared(EpochKey),
}

impl ScopeSealKey {
    pub fn wrap_dek(&self, dek: &ObjectDek, place: ObjectPlace<'_>) -> CoreResult<String> {
        match self {
            Self::Personal(kek) => dek.wrap(kek, place),
            Self::Shared(epoch_key) => dek.wrap(epoch_key, place),
        }
        .ok_or_else(|| CoreError::from("could not wrap cloud state ObjectDek"))
    }

    pub fn unwrap_dek(&self, place: ObjectPlace<'_>, wrapped: &str) -> CoreResult<ObjectDek> {
        match self {
            Self::Personal(kek) => ObjectDek::unwrap(kek, place, wrapped),
            Self::Shared(epoch_key) => ObjectDek::unwrap(epoch_key, place, wrapped),
        }
        .ok_or_else(|| CoreError::from("could not unwrap cloud state ObjectDek"))
    }
}

/// Manages KT verification, Scope Epoch unwrapping/caching, historical epoch unwrapping, and
/// `rotate_required` key rotation for an unlocked Cloud State session.
#[derive(Clone)]
pub struct ScopeKeyManager {
    session: UnlockedCloudState,
    kt_states: BTreeMap<String, VerifiedKtState>,
    /// Cached unwrapped epoch keys per `(scope_id, epoch)`.
    epoch_keys: BTreeMap<(String, u32), EpochKey>,
    latest_epoch: BTreeMap<String, ScopeEpoch>,
}

impl ScopeKeyManager {
    pub fn new(session: UnlockedCloudState) -> Self {
        Self {
            session,
            kt_states: BTreeMap::new(),
            epoch_keys: BTreeMap::new(),
            latest_epoch: BTreeMap::new(),
        }
    }

    pub fn session(&self) -> &UnlockedCloudState {
        &self.session
    }

    pub fn kt_tails(&self) -> BTreeMap<String, PinnedKtTail> {
        self.kt_states
            .iter()
            .filter_map(|(scope, state)| Some((scope.clone(), state.tail.clone()?)))
            .collect()
    }

    /// Fetches and verifies the append-only Key Transparency log for `scope_id` before trusting any
    /// peer identity keys in that scope.
    pub async fn sync_kt_log(
        &mut self,
        api: &dyn CloudStateApi,
        scope_id: &str,
        initial_pin: Option<&PinnedKtTail>,
    ) -> CoreResult<&VerifiedKtState> {
        let after_id = self
            .kt_states
            .get(scope_id)
            .and_then(|s| s.tail.as_ref().map(|t| t.last_id))
            .or_else(|| initial_pin.map(|p| p.last_id));
        let log = api.get_transparency_log(scope_id, after_id).await?;
        if let Some(existing) = self.kt_states.get_mut(scope_id) {
            verify_kt_append(existing, &log.entries)?;
        } else {
            let verified = verify_kt_chain(&log.entries, initial_pin)?;
            self.kt_states.insert(scope_id.to_owned(), verified);
        }
        self.kt_states
            .get(scope_id)
            .ok_or_else(|| CoreError::from("KT state missing after verification"))
    }

    /// Returns the active `(epoch, ScopeSealKey)` for writing new objects in `scope_id`.
    /// For `personal:<self>`, uses `PersonalStateKek` at the ARK generation.
    /// For shared scopes, verifies the KT log, checks `rotate_required`, and returns the latest
    /// unwrapped `EpochKey` (automatically rotating if `rotate_required` is set).
    pub async fn active_write_key(
        &mut self,
        api: &dyn CloudStateApi,
        scope_id: &str,
    ) -> CoreResult<(u32, ScopeSealKey)> {
        if scope_id == self.session.personal_scope_id() {
            return Ok((
                self.session.generation,
                ScopeSealKey::Personal(self.session.personal_kek.clone()),
            ));
        }

        self.sync_kt_log(api, scope_id, None).await?;
        let epochs = api.list_scope_epochs(scope_id).await?;
        let latest = epochs
            .iter()
            .max_by_key(|e| e.epoch)
            .cloned()
            .ok_or_else(|| CoreError::from(format!("no epochs found for scope {scope_id}")))?;

        if latest.rotate_required {
            let (new_epoch, key) = self.rotate_scope_epoch(api, scope_id, false, None).await?;
            return Ok((new_epoch.epoch, ScopeSealKey::Shared(key)));
        }

        let key = self.unwrap_epoch(scope_id, &latest)?;
        self.latest_epoch
            .insert(scope_id.to_owned(), latest.clone());
        Ok((latest.epoch, ScopeSealKey::Shared(key)))
    }

    /// Evicts every cached epoch key and KT state for `scope_id` (e.g. on `403` / membership
    /// revocation) so subsequent reads cannot reuse stale scope keys.
    pub fn evict_scope(&mut self, scope_id: &str) {
        self.kt_states.remove(scope_id);
        self.latest_epoch.remove(scope_id);
        self.epoch_keys.retain(|(scope, _), _| scope != scope_id);
    }

    /// Returns the `ScopeSealKey` needed to read an object stored at `(scope_id, epoch)`.
    /// Unwraps historical epochs via `epochHistoryBlob` when only the latest epoch wrap is present.
    pub async fn read_key_for_epoch(
        &mut self,
        api: &dyn CloudStateApi,
        scope_id: &str,
        epoch: u32,
    ) -> CoreResult<ScopeSealKey> {
        if scope_id == self.session.personal_scope_id() {
            return Ok(ScopeSealKey::Personal(self.session.personal_kek.clone()));
        }
        if let Some(cached) = self.epoch_keys.get(&(scope_id.to_owned(), epoch)) {
            return Ok(ScopeSealKey::Shared(cached.clone()));
        }

        self.sync_kt_log(api, scope_id, None).await?;
        if let Some(target) = api.get_scope_epoch(scope_id, epoch).await? {
            if target.my_wrap.is_some() {
                let key = self.unwrap_epoch(scope_id, &target)?;
                return Ok(ScopeSealKey::Shared(key));
            }
        }

        // Fall back to opening the earlier epoch from the latest epoch's sealed history map.
        let epochs = api.list_scope_epochs(scope_id).await?;
        let latest = epochs
            .iter()
            .max_by_key(|e| e.epoch)
            .ok_or_else(|| CoreError::from(format!("no epochs found for scope {scope_id}")))?;
        let latest_key = self.unwrap_epoch(scope_id, latest)?;
        let history = parse_history_blob(latest.epoch_history_blob.as_deref())?;
        let crypto_epoch = CryptoScopeEpoch {
            scope: scope_id.to_owned(),
            epoch: latest.epoch,
            members: Vec::new(),
            org_recovery: None,
            history,
        };
        let earlier = crypto_epoch
            .open_earlier(&latest_key, epoch)
            .ok_or_else(|| {
                CoreError::from(format!(
                    "scope {scope_id} epoch {epoch} is not accessible to this member"
                ))
            })?;
        self.epoch_keys
            .insert((scope_id.to_owned(), epoch), earlier.clone());
        Ok(ScopeSealKey::Shared(earlier))
    }

    /// Creates epoch 1 for a newly created shared scope (`org:*`, `space:*`, `project:*`), wrapping
    /// the freshly generated `EpochKey` strictly for KT-verified members.
    pub async fn create_initial_shared_epoch(
        &mut self,
        api: &dyn CloudStateApi,
        scope_id: &str,
        member_user_ids: &[String],
        org_recovery: Option<&Recipient>,
    ) -> CoreResult<(ScopeEpoch, EpochKey)> {
        self.sync_kt_log(api, scope_id, None).await?;
        let recipients = self.verified_recipients(scope_id, member_user_ids)?;
        let key = EpochKey::generate()
            .ok_or_else(|| CoreError::from("could not generate scope epoch key"))?;
        let sealed = CryptoScopeEpoch::seal(
            &key,
            EpochPlace {
                scope: scope_id,
                epoch: 1,
            },
            &self.session.identity,
            &recipients,
            org_recovery,
            None,
        )
        .ok_or_else(|| CoreError::from("could not seal initial scope epoch"))?;

        let created = api
            .create_scope_epoch(
                scope_id,
                &ScopeEpochCreate {
                    epoch: 1,
                    org_recovery_slot: sealed.org_recovery.map(|r| r.wrapped),
                    epoch_history_blob: None,
                    wraps: sealed
                        .members
                        .into_iter()
                        .map(|m| ScopeEpochWrapInput {
                            member_user_id: m.user,
                            wrapped_epoch_key: m.wrapped,
                        })
                        .collect(),
                },
            )
            .await?;

        self.epoch_keys
            .insert((scope_id.to_owned(), 1), key.clone());
        self.latest_epoch
            .insert(scope_id.to_owned(), created.clone());
        Ok((created, key))
    }

    /// Rotates a shared scope to `latest + 1` (e.g. after `revoke_scope_member` sets
    /// `rotate_required = true`), wrapping strictly for remaining KT-verified active members.
    /// When `share_history` is true, seals all known prior epoch keys into `epochHistoryBlob`;
    /// after revocation, callers pass `share_history = false` so revoked/new boundaries hold.
    pub async fn rotate_scope_epoch(
        &mut self,
        api: &dyn CloudStateApi,
        scope_id: &str,
        share_history: bool,
        org_recovery: Option<&Recipient>,
    ) -> CoreResult<(ScopeEpoch, EpochKey)> {
        self.sync_kt_log(api, scope_id, None).await?;
        let epochs = api.list_scope_epochs(scope_id).await?;
        let prev_epoch_num = epochs.iter().map(|e| e.epoch).max().unwrap_or(0);
        let next_epoch_num = prev_epoch_num + 1;

        let kt = self
            .kt_states
            .get(scope_id)
            .ok_or_else(|| CoreError::from("KT state missing for scope rotation"))?;
        let recipients: Vec<Recipient> = kt
            .active_recipients
            .values()
            .map(|peer| peer.recipient.clone())
            .collect();
        if recipients.is_empty() {
            return Err(CoreError::from(format!(
                "no KT-verified active members left to rotate scope {scope_id}"
            )));
        }

        let earlier_map = if share_history && prev_epoch_num > 0 {
            let mut earlier = BTreeMap::new();
            for ep in 1..=prev_epoch_num {
                if let ScopeSealKey::Shared(k) = self.read_key_for_epoch(api, scope_id, ep).await? {
                    earlier.insert(ep, k);
                }
            }
            Some(earlier)
        } else {
            None
        };

        let new_key = EpochKey::generate()
            .ok_or_else(|| CoreError::from("could not generate rotated scope epoch key"))?;
        let sealed = CryptoScopeEpoch::seal(
            &new_key,
            EpochPlace {
                scope: scope_id,
                epoch: next_epoch_num,
            },
            &self.session.identity,
            &recipients,
            org_recovery,
            earlier_map.as_ref(),
        )
        .ok_or_else(|| CoreError::from("could not seal rotated scope epoch"))?;

        let history_blob = sealed
            .history
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        let created = api
            .create_scope_epoch(
                scope_id,
                &ScopeEpochCreate {
                    epoch: next_epoch_num,
                    org_recovery_slot: sealed.org_recovery.map(|r| r.wrapped),
                    epoch_history_blob: history_blob,
                    wraps: sealed
                        .members
                        .into_iter()
                        .map(|m| ScopeEpochWrapInput {
                            member_user_id: m.user,
                            wrapped_epoch_key: m.wrapped,
                        })
                        .collect(),
                },
            )
            .await?;

        self.epoch_keys
            .insert((scope_id.to_owned(), next_epoch_num), new_key.clone());
        self.latest_epoch
            .insert(scope_id.to_owned(), created.clone());
        Ok((created, new_key))
    }

    fn verified_recipients(
        &self,
        scope_id: &str,
        member_user_ids: &[String],
    ) -> CoreResult<Vec<Recipient>> {
        let kt = self
            .kt_states
            .get(scope_id)
            .ok_or_else(|| CoreError::from("KT log must be verified before wrapping scope keys"))?;
        let mut out = Vec::with_capacity(member_user_ids.len());
        for user_id in member_user_ids {
            let peer = kt.active_recipients.get(user_id).ok_or_else(|| {
                CoreError::from(format!(
                    "member {user_id} has no verified active key in KT log for {scope_id}"
                ))
            })?;
            out.push(peer.recipient.clone());
        }
        Ok(out)
    }

    fn unwrap_epoch(&mut self, scope_id: &str, epoch: &ScopeEpoch) -> CoreResult<EpochKey> {
        if let Some(cached) = self.epoch_keys.get(&(scope_id.to_owned(), epoch.epoch)) {
            return Ok(cached.clone());
        }
        let my_wrap = epoch.my_wrap.as_ref().ok_or_else(|| {
            CoreError::from(format!(
                "no epoch wrap for user {} in {scope_id} epoch {}",
                self.session.user_id, epoch.epoch
            ))
        })?;
        let kt = self
            .kt_states
            .get(scope_id)
            .ok_or_else(|| CoreError::from("KT log not verified before opening scope epoch"))?;
        let mut trusted: Vec<&str> = kt.trusted_signing_keys();
        if !trusted.contains(&self.session.identity.signing_key()) {
            trusted.push(self.session.identity.signing_key());
        }

        let crypto_epoch = CryptoScopeEpoch {
            scope: scope_id.to_owned(),
            epoch: epoch.epoch,
            members: vec![EpochWrap {
                user: self.session.user_id.clone(),
                wrapped: my_wrap.wrapped_epoch_key.clone(),
            }],
            org_recovery: None,
            history: None,
        };
        let key = crypto_epoch
            .open(&self.session.user_id, &self.session.identity, trusted)
            .ok_or_else(|| {
                CoreError::from(format!(
                    "could not unwrap scope {scope_id} epoch {} from any KT-verified member",
                    epoch.epoch
                ))
            })?;
        self.epoch_keys
            .insert((scope_id.to_owned(), epoch.epoch), key.clone());
        Ok(key)
    }
}

fn parse_history_blob(raw: Option<&str>) -> CoreResult<Option<EpochHistoryMap>> {
    match raw {
        None => Ok(None),
        Some(text) => Ok(Some(serde_json::from_str(text)?)),
    }
}
