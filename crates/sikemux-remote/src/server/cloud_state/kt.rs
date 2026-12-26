//! Append-only SHA-256 Key Transparency log chain verifier.
//!
//! Matches `server/api/src/cloud-state/store.ts` (`GENESIS_HASH`, `sikemux-kt-v1|...`) and
//! cryptographically verifies each `UserIdentityPublic` binding signature before any peer key
//! is trusted for Scope Epoch wrapping or unwrapping.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use sikemux_crypto::identity::{Recipient, UserIdentityPublic};
use sikemux_crypto::wrap::x25519_public;

use super::super::{CoreError, CoreResult};
use super::keychain::PinnedKtTail;
use super::types::{KeyTransparencyEntry, KeyTransparencyEventType};

pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Verified state derived from replaying a scope's Key Transparency log.
#[derive(Clone, Default)]
pub struct VerifiedKtState {
    pub tail: Option<PinnedKtTail>,
    /// Active verified `Recipient` per `user_id` (updated on `bind`/`rotate`, removed on `revoke`).
    pub active_recipients: BTreeMap<String, VerifiedPeerKey>,
}

#[derive(Clone)]
pub struct VerifiedPeerKey {
    pub user_id: String,
    pub key_version: u32,
    pub ed25519_pub: String,
    pub recipient: Recipient,
}

impl VerifiedKtState {
    pub fn trusted_signing_keys(&self) -> Vec<&str> {
        self.active_recipients
            .values()
            .map(|peer| peer.ed25519_pub.as_str())
            .collect()
    }
}

/// Computes the exact SHA-256 `entry_hash` expected for `entry` per `sikemux-kt-v1`.
pub fn compute_kt_entry_hash(entry: &KeyTransparencyEntry) -> String {
    let scope = entry.scope_id.as_deref().unwrap_or("");
    let pq = entry.pq_pub.as_deref().unwrap_or("");
    let payload = [
        "sikemux-kt-v1",
        &entry.prev_hash,
        scope,
        &entry.user_id,
        entry.event_type.as_str(),
        &entry.key_version.to_string(),
        &entry.ed25519_pub,
        &entry.x25519_pub,
        pq,
        &entry.binding_signature,
        &entry.actor_user_id,
    ]
    .join("|");
    hex::encode(Sha256::digest(payload.as_bytes()))
}

/// Verifies a slice of ordered Key Transparency log entries starting from `pinned` (or
/// [`GENESIS_HASH`] if `None`), validating:
/// 1. Monotonically increasing `id`,
/// 2. Unbroken `prev_hash` -> `entry_hash` SHA-256 chain,
/// 3. Self-consistent `ed25519_pub` -> `x25519_pub` derivation and valid `UserIdentityPublic`
///    binding signature on `bind`/`rotate` events.
pub fn verify_kt_chain(
    entries: &[KeyTransparencyEntry],
    pinned: Option<&PinnedKtTail>,
) -> CoreResult<VerifiedKtState> {
    let mut state = VerifiedKtState {
        tail: pinned.cloned(),
        active_recipients: BTreeMap::new(),
    };
    verify_kt_append(&mut state, entries)?;
    Ok(state)
}

/// Appends and verifies incremental KT entries onto an existing [`VerifiedKtState`].
pub fn verify_kt_append(
    state: &mut VerifiedKtState,
    entries: &[KeyTransparencyEntry],
) -> CoreResult<()> {
    for entry in entries {
        let expected_prev = match &state.tail {
            Some(tail) => {
                if entry.id <= tail.last_id {
                    return Err(CoreError::from(format!(
                        "key transparency log id {} did not advance past {}",
                        entry.id, tail.last_id
                    )));
                }
                tail.last_entry_hash.as_str()
            }
            None => GENESIS_HASH,
        };

        if entry.prev_hash != expected_prev {
            return Err(CoreError::from(format!(
                "key transparency log hash chain broken at entry {}",
                entry.id
            )));
        }

        let computed = compute_kt_entry_hash(entry);
        if computed != entry.entry_hash {
            return Err(CoreError::from(format!(
                "key transparency log entry {} hash mismatch (tampered entry)",
                entry.id
            )));
        }

        match entry.event_type {
            KeyTransparencyEventType::Bind | KeyTransparencyEventType::Rotate => {
                let recipient = verify_identity_entry(entry)?;
                state.active_recipients.insert(
                    entry.user_id.clone(),
                    VerifiedPeerKey {
                        user_id: entry.user_id.clone(),
                        key_version: entry.key_version,
                        ed25519_pub: entry.ed25519_pub.clone(),
                        recipient,
                    },
                );
            }
            KeyTransparencyEventType::Revoke => {
                state.active_recipients.remove(&entry.user_id);
            }
        }

        state.tail = Some(PinnedKtTail {
            last_id: entry.id,
            last_entry_hash: entry.entry_hash.clone(),
        });
    }
    Ok(())
}

fn verify_identity_entry(entry: &KeyTransparencyEntry) -> CoreResult<Recipient> {
    let expected_x25519 = x25519_public(&entry.ed25519_pub).ok_or_else(|| {
        CoreError::from(format!(
            "key transparency entry {} has invalid Ed25519 public key",
            entry.id
        ))
    })?;
    let expected_x25519_hex = hex::encode(expected_x25519.to_bytes());
    if expected_x25519_hex != entry.x25519_pub {
        return Err(CoreError::from(format!(
            "key transparency entry {} x25519 key does not match ed25519 key",
            entry.id
        )));
    }
    let pq_key = entry.pq_pub.clone().ok_or_else(|| {
        CoreError::from(format!(
            "key transparency entry {} is missing ML-KEM-768 public key",
            entry.id
        ))
    })?;
    let public = UserIdentityPublic {
        user: entry.user_id.clone(),
        signing_key: entry.ed25519_pub.clone(),
        pq_key,
        signature: entry.binding_signature.clone(),
    };
    public.verify().ok_or_else(|| {
        CoreError::from(format!(
            "key transparency entry {} failed identity binding signature verification",
            entry.id
        ))
    })
}
