//! Zero-Knowledge Keybag, IdentityBundle, and host enrollment / reinstall unlock flows.

use aws_lc_rs::hkdf;
use sikemux_crypto::epoch::{EpochKey, EpochPlace, ScopeEpoch};
use sikemux_crypto::identity::{IdentityBundle, PersonalStateKek, UserIdentityKey};
use sikemux_crypto::keybag::{
    AccountRootKey, DeviceSlot, PassphraseSlot, RecoveryKey, RecoveryKeySlot, RootPlace,
    ARGON2_LANES, ARGON2_MEMORY_KIB, ARGON2_PASSES,
};
use sikemux_crypto::object::{ObjectDek, ObjectPlace};
use sikemux_crypto::pq::PqPublicKey;
use sikemux_crypto::wrap::x25519_public;
use sikemux_crypto::{Key, KEY_LEN};
use uuid::Uuid;

use super::super::{CoreError, CoreResult};
use super::blob::{
    ark_fingerprint_hex, identity_bundle_object_id, open_chunked_envelope, seal_chunked_envelope,
};
use super::client::CloudStateApi;
use super::keychain::{load_local_ark, load_or_create_device_pq, save_local_ark, SecretStore};
use super::types::*;

const IDENTITY_BOOTSTRAP_SALT: &[u8] = b"sikemux-cloud-identity-bootstrap|v1";

/// This host's Ed25519 identity used to seal/open Keybag device slots (distinct from VaultKey).
#[derive(Clone)]
pub struct HostDeviceKey {
    pub seed: Key,
    pub public_hex: String,
}

impl HostDeviceKey {
    pub fn from_iroh(secret: &iroh::SecretKey) -> Self {
        let seed = secret.to_bytes();
        let public_hex = hex::encode(secret.public().as_bytes());
        Self { seed, public_hex }
    }
}

/// An unlocked Cloud State cryptographic session for one `(server_id, user_id)`.
#[derive(Clone)]
pub struct UnlockedCloudState {
    pub server_id: String,
    pub user_id: String,
    pub generation: u32,
    pub ark: AccountRootKey,
    pub ark_fingerprint: String,
    pub identity: UserIdentityKey,
    pub personal_kek: PersonalStateKek,
}

impl UnlockedCloudState {
    pub fn personal_scope_id(&self) -> String {
        format!("personal:{}", self.user_id)
    }

    pub fn root_place(&self) -> RootPlace<'_> {
        RootPlace {
            account: &self.user_id,
            generation: self.generation,
        }
    }
}

/// Output of first-host enrollment: the unlocked session plus the generated 52-char Recovery Kit.
pub struct EnrollmentResult {
    pub session: UnlockedCloudState,
    pub recovery_key: RecoveryKey,
    pub keybag: AccountKeybag,
}

/// Derives a deterministic KEK from `ARK` + `user_id` used solely to wrap the `ObjectDek` of the
/// user's sealed `IdentityBundle` object, so a freshly wiped host holding only `ARK` can fetch
/// and open its `IdentityBundle` (Ed25519 + ML-KEM-768 + `PersonalStateKek`).
fn derive_identity_bootstrap_kek(
    ark: &AccountRootKey,
    user_id: &str,
) -> CoreResult<PersonalStateKek> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, IDENTITY_BOOTSTRAP_SALT);
    let prk = salt.extract(ark.as_bytes());
    let info = [user_id.as_bytes()];
    let okm = prk
        .expand(&info, hkdf::HKDF_SHA256)
        .map_err(|_| CoreError::from("could not derive identity bootstrap key"))?;
    let mut raw = [0u8; KEY_LEN];
    okm.fill(&mut raw)
        .map_err(|_| CoreError::from("could not fill identity bootstrap key"))?;
    Ok(PersonalStateKek::from_bytes(raw))
}

fn slot_aad(generation: u32, kind: &str, slot_key: &str) -> String {
    format!("v1|gen={generation}|slot={kind}|{slot_key}")
}

fn parse_generation_from_aad(aad: &str) -> u32 {
    for part in aad.split('|') {
        if let Some(raw) = part.strip_prefix("gen=") {
            if let Ok(gen) = raw.parse::<u32>() {
                if gen >= 1 {
                    return gen;
                }
            }
        }
    }
    1
}

/// First-time enrollment on the user's initial host:
/// 1. Generates `AccountRootKey`, `RecoveryKey`, and `IdentityBundle`.
/// 2. Wraps ARK into a Device slot (X25519+ML-KEM-768 v3), Recovery Kit slot, and optional
///    Argon2id Passphrase slot; publishes `PUT /v1/cloud-state/keybag`.
/// 3. Publishes `UserIdentityKey` (`PUT /v1/cloud-state/identity-key`).
/// 4. Initializes `personal:<user_id>` Epoch 1 and uploads the ARK-sealed `IdentityBundle` object.
/// 5. Persists local ARK + device PQ key in the OS Keychain / secret store.
pub async fn enroll_first_host(
    api: &dyn CloudStateApi,
    secrets: &dyn SecretStore,
    server_id: &str,
    user_id: &str,
    host_device: &HostDeviceKey,
    passphrase: Option<&str>,
) -> CoreResult<EnrollmentResult> {
    let generation = 1u32;
    let ark = AccountRootKey::generate()
        .ok_or_else(|| CoreError::from("could not generate account root key"))?;
    let recovery_key = RecoveryKey::generate()
        .ok_or_else(|| CoreError::from("could not generate recovery key"))?;
    let bundle = IdentityBundle::generate()
        .ok_or_else(|| CoreError::from("could not generate user identity bundle"))?;
    let ark_fingerprint = ark_fingerprint_hex(&ark);
    let place = RootPlace {
        account: user_id,
        generation,
    };

    let device_pq = load_or_create_device_pq(secrets, server_id, &host_device.public_hex)?;
    let device_slot = DeviceSlot::seal(
        &ark,
        place,
        &host_device.seed,
        &host_device.public_hex,
        device_pq.public(),
    )
    .ok_or_else(|| CoreError::from("could not seal device slot for keybag"))?;
    let device_slot_id = Uuid::new_v4().hyphenated().to_string();

    let recovery_slot_id = Uuid::new_v4().hyphenated().to_string();
    let recovery_slot = RecoveryKeySlot::seal(&ark, place, &recovery_slot_id, &recovery_key)
        .ok_or_else(|| CoreError::from("could not seal recovery slot for keybag"))?;

    let mut slots = vec![
        AccountKeySlotInput {
            id: device_slot_id,
            slot_type: CloudStateSlotType::Device,
            slot_ref: Some(host_device.public_hex.clone()),
            wrapped_ark: device_slot.wrapped,
            kdf_params: CloudStateKdfParams {
                algorithm: Some("x25519-mlkem768-v3".into()),
                ..Default::default()
            },
            aad_context: slot_aad(generation, "device", &host_device.public_hex),
        },
        AccountKeySlotInput {
            id: recovery_slot_id.clone(),
            slot_type: CloudStateSlotType::Recovery,
            slot_ref: Some(recovery_slot_id.clone()),
            wrapped_ark: recovery_slot.wrapped,
            kdf_params: CloudStateKdfParams {
                algorithm: Some("hkdf-sha256".into()),
                salt: Some(recovery_slot.salt),
                ..Default::default()
            },
            aad_context: slot_aad(generation, "recovery", &recovery_slot_id),
        },
    ];

    if let Some(pass) = passphrase.filter(|p| !p.is_empty()) {
        let pass_slot_id = Uuid::new_v4().hyphenated().to_string();
        let pass_owned = pass.to_owned();
        let ark_clone = ark.clone();
        let user_owned = user_id.to_owned();
        let pass_slot_id_clone = pass_slot_id.clone();
        // Argon2id uses 64 MiB and noticeable CPU time; run off async worker threads.
        let pass_slot = sikemux_base::runtime::spawn_blocking(move || {
            let p = RootPlace {
                account: &user_owned,
                generation,
            };
            PassphraseSlot::seal(&ark_clone, p, &pass_slot_id_clone, &pass_owned)
        })
        .await
        .map_err(|error| CoreError::from(format!("passphrase sealing task failed: {error}")))?
        .ok_or_else(|| CoreError::from("could not seal passphrase slot for keybag"))?;

        slots.push(AccountKeySlotInput {
            id: pass_slot_id.clone(),
            slot_type: CloudStateSlotType::Passphrase,
            slot_ref: Some(pass_slot_id.clone()),
            wrapped_ark: pass_slot.wrapped,
            kdf_params: CloudStateKdfParams {
                algorithm: Some("argon2id".into()),
                salt: Some(pass_slot.salt),
                memory_kib: Some(ARGON2_MEMORY_KIB),
                iterations: Some(ARGON2_PASSES),
                parallelism: Some(ARGON2_LANES),
                prf_credential_id: None,
            },
            aad_context: slot_aad(generation, "passphrase", &pass_slot_id),
        });
    }

    let keybag = api
        .put_keybag(&AccountKeybagPut {
            expected_version: None,
            ark_fingerprint: ark_fingerprint.clone(),
            slots,
        })
        .await?;

    let public_identity = bundle
        .identity
        .public(user_id)
        .ok_or_else(|| CoreError::from("could not sign user identity public key"))?;
    let x25519_pub = x25519_public(&public_identity.signing_key)
        .ok_or_else(|| CoreError::from("could not derive x25519 public key"))?;
    let identity_key = api
        .put_identity_key(&UserIdentityKeyPut {
            expected_version: None,
            ed25519_pub: public_identity.signing_key.clone(),
            x25519_pub: hex::encode(x25519_pub.to_bytes()),
            pq_pub: Some(public_identity.pq_key.clone()),
            binding_signature: public_identity.signature.clone(),
        })
        .await?;

    let personal_scope = format!("personal:{user_id}");
    let recipient = public_identity
        .verify()
        .ok_or_else(|| CoreError::from("generated identity failed self-verification"))?;
    let personal_epoch_key = EpochKey::generate()
        .ok_or_else(|| CoreError::from("could not generate personal scope epoch key"))?;
    let sealed_epoch = ScopeEpoch::seal(
        &personal_epoch_key,
        EpochPlace {
            scope: &personal_scope,
            epoch: 1,
        },
        &bundle.identity,
        &[recipient],
        None,
        None,
    )
    .ok_or_else(|| CoreError::from("could not seal personal scope epoch 1"))?;
    let wraps = sealed_epoch
        .members
        .into_iter()
        .map(|m| ScopeEpochWrapInput {
            member_user_id: m.user,
            recipient_key_version: identity_key.key_version,
            wrapped_epoch_key: m.wrapped,
        })
        .collect();
    api.create_scope_epoch(
        &personal_scope,
        &ScopeEpochCreate {
            epoch: Some(1),
            share_history: false,
            org_recovery_slot: None,
            epoch_history_blob: None,
            wraps,
        },
    )
    .await?;

    upload_identity_bundle(api, user_id, generation, &ark, &bundle).await?;
    save_local_ark(
        secrets,
        server_id,
        user_id,
        generation,
        &ark,
        &ark_fingerprint,
    )?;

    Ok(EnrollmentResult {
        session: UnlockedCloudState {
            server_id: server_id.to_owned(),
            user_id: user_id.to_owned(),
            generation,
            ark,
            ark_fingerprint,
            identity: bundle.identity,
            personal_kek: bundle.personal,
        },
        recovery_key,
        keybag,
    })
}

async fn upload_identity_bundle(
    api: &dyn CloudStateApi,
    user_id: &str,
    generation: u32,
    ark: &AccountRootKey,
    bundle: &IdentityBundle,
) -> CoreResult<()> {
    let scope_id = format!("personal:{user_id}");
    let object_id = identity_bundle_object_id(user_id);
    let place = RootPlace {
        account: user_id,
        generation,
    };
    let sealed_bundle = bundle
        .seal(ark, place)
        .ok_or_else(|| CoreError::from("could not seal identity bundle under ARK"))?;
    let bootstrap_kek = derive_identity_bootstrap_kek(ark, user_id)?;
    let dek = ObjectDek::generate()
        .ok_or_else(|| CoreError::from("could not generate identity bundle DEK"))?;
    let wrapped_dek = dek
        .wrap(
            &bootstrap_kek,
            ObjectPlace {
                object_id: &object_id,
                scope_id: &scope_id,
                epoch: generation,
            },
        )
        .ok_or_else(|| CoreError::from("could not wrap identity bundle DEK"))?;

    let (envelope, content_hmac) =
        seal_chunked_envelope(&dek, &scope_id, &object_id, sealed_bundle.as_bytes())?;
    let size_bytes = envelope.len() as u64;
    let ticket = api
        .upload_start(&CloudStateObjectUploadStart {
            object_id: Some(object_id.clone()),
            scope_id: scope_id.clone(),
            tier: CloudStateTier::Brain,
            epoch: generation,
            size_bytes,
            ttl_seconds: None,
            expected_version: None,
        })
        .await?;
    api.upload_blob(&ticket.upload_url, envelope).await?;
    api.upload_commit(
        &object_id,
        &CloudStateObjectUploadCommit {
            upload_id: ticket.upload_id,
            wrapped_dek,
            content_hmac,
            ttl_seconds: None,
            no_expiry: None,
            expected_version: None,
        },
    )
    .await?;
    Ok(())
}

async fn fetch_identity_bundle(
    api: &dyn CloudStateApi,
    user_id: &str,
    generation: u32,
    ark: &AccountRootKey,
) -> CoreResult<IdentityBundle> {
    let scope_id = format!("personal:{user_id}");
    let object_id = identity_bundle_object_id(user_id);
    let obj = api
        .get_object(&object_id)
        .await?
        .ok_or_else(|| CoreError::from("identity bundle object not found in cloud state"))?;
    let wrapped_dek = obj
        .object
        .wrapped_dek
        .as_deref()
        .ok_or_else(|| CoreError::from("identity bundle object was shredded"))?;
    let bootstrap_kek = derive_identity_bootstrap_kek(ark, user_id)?;
    let dek = ObjectDek::unwrap(
        &bootstrap_kek,
        ObjectPlace {
            object_id: &object_id,
            scope_id: &scope_id,
            epoch: obj.object.epoch,
        },
        wrapped_dek,
    )
    .ok_or_else(|| CoreError::from("could not unwrap identity bundle DEK"))?;
    let envelope = api.download_blob(&obj.download_url).await?;
    let plain = open_chunked_envelope(
        &dek,
        &scope_id,
        &object_id,
        &envelope,
        Some(&obj.object.content_hmac),
    )?;
    let sealed_text = std::str::from_utf8(&plain)
        .map_err(|_| CoreError::from("identity bundle plaintext is not valid UTF-8"))?;
    let place = RootPlace {
        account: user_id,
        generation,
    };
    IdentityBundle::open(ark, place, sealed_text)
        .ok_or_else(|| CoreError::from("could not open identity bundle with unlocked ARK"))
}

/// Finishes unlocking once `ark` has been opened from any slot: verifies `arkFingerprint`,
/// downloads & opens `IdentityBundle`, optionally enrolls this host's own device slot, and caches
/// the ARK in the local OS Keychain.
#[allow(clippy::too_many_arguments)]
async fn finalize_unlock(
    api: &dyn CloudStateApi,
    secrets: &dyn SecretStore,
    server_id: &str,
    user_id: &str,
    generation: u32,
    ark: AccountRootKey,
    keybag: &AccountKeybag,
    enroll_host_device: Option<&HostDeviceKey>,
) -> CoreResult<UnlockedCloudState> {
    let actual_fp = ark_fingerprint_hex(&ark);
    if actual_fp != keybag.ark_fingerprint {
        return Err(CoreError::from(
            "unlocked account root key does not match keybag fingerprint",
        ));
    }
    let bundle = fetch_identity_bundle(api, user_id, generation, &ark).await?;
    if let Some(device) = enroll_host_device {
        let already_enrolled = keybag.slots.iter().any(|s| {
            s.slot_type == CloudStateSlotType::Device
                && s.revoked_at.is_none()
                && s.slot_ref.as_deref() == Some(device.public_hex.as_str())
        });
        if !already_enrolled {
            let pq = load_or_create_device_pq(secrets, server_id, &device.public_hex)?;
            let place = RootPlace {
                account: user_id,
                generation,
            };
            let device_slot =
                DeviceSlot::seal(&ark, place, &device.seed, &device.public_hex, pq.public())
                    .ok_or_else(|| CoreError::from("could not seal device slot on unlock"))?;
            api.add_keybag_slot(&AccountKeySlotInput {
                id: Uuid::new_v4().hyphenated().to_string(),
                slot_type: CloudStateSlotType::Device,
                slot_ref: Some(device.public_hex.clone()),
                wrapped_ark: device_slot.wrapped,
                kdf_params: CloudStateKdfParams {
                    algorithm: Some("x25519-mlkem768-v3".into()),
                    ..Default::default()
                },
                aad_context: slot_aad(generation, "device", &device.public_hex),
            })
            .await?;
        }
    }
    save_local_ark(secrets, server_id, user_id, generation, &ark, &actual_fp)?;
    Ok(UnlockedCloudState {
        server_id: server_id.to_owned(),
        user_id: user_id.to_owned(),
        generation,
        ark,
        ark_fingerprint: actual_fp,
        identity: bundle.identity,
        personal_kek: bundle.personal,
    })
}

/// Unlocks an existing Keybag on a freshly wiped/reinstalled host using the 52-char Recovery Kit.
pub async fn unlock_with_recovery_key(
    api: &dyn CloudStateApi,
    secrets: &dyn SecretStore,
    server_id: &str,
    user_id: &str,
    recovery_text: &str,
    host_device: Option<&HostDeviceKey>,
) -> CoreResult<UnlockedCloudState> {
    let recovery = RecoveryKey::parse(recovery_text)
        .ok_or_else(|| CoreError::from("invalid recovery key format"))?;
    let keybag = api
        .get_keybag()
        .await?
        .ok_or_else(|| CoreError::from("no cloud state keybag found for this account"))?;

    for slot in keybag
        .slots
        .iter()
        .filter(|s| s.slot_type == CloudStateSlotType::Recovery && s.revoked_at.is_none())
    {
        let Some(salt) = slot.kdf_params.salt.as_ref() else {
            continue;
        };
        let generation = parse_generation_from_aad(&slot.aad_context);
        let crypto_slot = RecoveryKeySlot {
            id: slot.id.clone(),
            salt: salt.clone(),
            wrapped: slot.wrapped_ark.clone(),
        };
        let place = RootPlace {
            account: user_id,
            generation,
        };
        if let Some(ark) = crypto_slot.open(place, &recovery) {
            return finalize_unlock(
                api,
                secrets,
                server_id,
                user_id,
                generation,
                ark,
                &keybag,
                host_device,
            )
            .await;
        }
    }
    Err(CoreError::from(
        "recovery key did not unlock any active keybag slot",
    ))
}

/// Unlocks an existing Keybag on a freshly wiped/reinstalled host using the Argon2id Passphrase
/// slot (always using `sikemux-crypto`'s fixed 64 MiB / 3 / 1 cost parameters).
pub async fn unlock_with_passphrase(
    api: &dyn CloudStateApi,
    secrets: &dyn SecretStore,
    server_id: &str,
    user_id: &str,
    passphrase: &str,
    host_device: Option<&HostDeviceKey>,
) -> CoreResult<UnlockedCloudState> {
    let keybag = api
        .get_keybag()
        .await?
        .ok_or_else(|| CoreError::from("no cloud state keybag found for this account"))?;

    let candidates: Vec<(u32, PassphraseSlot)> = keybag
        .slots
        .iter()
        .filter(|s| s.slot_type == CloudStateSlotType::Passphrase && s.revoked_at.is_none())
        .filter_map(|s| {
            let salt = s.kdf_params.salt.as_ref()?;
            let generation = parse_generation_from_aad(&s.aad_context);
            Some((
                generation,
                PassphraseSlot {
                    id: s.id.clone(),
                    salt: salt.clone(),
                    wrapped: s.wrapped_ark.clone(),
                },
            ))
        })
        .collect();

    if candidates.is_empty() {
        return Err(CoreError::from(
            "no active passphrase slot exists in this keybag",
        ));
    }

    let user_owned = user_id.to_owned();
    let pass_owned = passphrase.to_owned();
    let opened = sikemux_base::runtime::spawn_blocking(move || {
        for (generation, slot) in candidates {
            let place = RootPlace {
                account: &user_owned,
                generation,
            };
            if let Some(ark) = slot.open(place, &pass_owned) {
                return Some((generation, ark));
            }
        }
        None
    })
    .await
    .map_err(|error| CoreError::from(format!("passphrase unlock task failed: {error}")))?;

    let Some((generation, ark)) = opened else {
        return Err(CoreError::from(
            "passphrase did not unlock any active keybag slot",
        ));
    };

    finalize_unlock(
        api,
        secrets,
        server_id,
        user_id,
        generation,
        ark,
        &keybag,
        host_device,
    )
    .await
}

/// Unlocks an existing Keybag using a Device slot wrapped for `host_device` by one of
/// `trusted_approver_keys` (Ed25519 hex public keys of trusted devices on this account).
pub async fn unlock_with_device_slot(
    api: &dyn CloudStateApi,
    secrets: &dyn SecretStore,
    server_id: &str,
    user_id: &str,
    host_device: &HostDeviceKey,
    trusted_approver_keys: &[String],
) -> CoreResult<UnlockedCloudState> {
    let keybag = api
        .get_keybag()
        .await?
        .ok_or_else(|| CoreError::from("no cloud state keybag found for this account"))?;
    let pq = load_or_create_device_pq(secrets, server_id, &host_device.public_hex)?;
    let trusted_refs: Vec<&str> = trusted_approver_keys.iter().map(String::as_str).collect();

    for slot in keybag.slots.iter().filter(|s| {
        s.slot_type == CloudStateSlotType::Device
            && s.revoked_at.is_none()
            && s.slot_ref.as_deref() == Some(host_device.public_hex.as_str())
    }) {
        let generation = parse_generation_from_aad(&slot.aad_context);
        let crypto_slot = DeviceSlot {
            device_key: host_device.public_hex.clone(),
            wrapped: slot.wrapped_ark.clone(),
        };
        let place = RootPlace {
            account: user_id,
            generation,
        };
        if let Some(ark) =
            crypto_slot.open(place, &host_device.seed, &pq, trusted_refs.iter().copied())
        {
            return finalize_unlock(
                api, secrets, server_id, user_id, generation, ark, &keybag, None,
            )
            .await;
        }
    }
    Err(CoreError::from(
        "no trusted device slot matched this host in the keybag",
    ))
}

/// Unlocks Cloud State from the locally persisted OS Keychain ARK (fast startup path).
pub async fn unlock_from_local_keychain(
    api: &dyn CloudStateApi,
    secrets: &dyn SecretStore,
    server_id: &str,
    user_id: &str,
) -> CoreResult<Option<UnlockedCloudState>> {
    let Some((generation, ark, stored_fp)) = load_local_ark(secrets, server_id, user_id)? else {
        return Ok(None);
    };
    let actual_fp = ark_fingerprint_hex(&ark);
    if actual_fp != stored_fp {
        return Err(CoreError::from(
            "local keychain ARK does not match stored fingerprint",
        ));
    }
    let Some(keybag) = api.get_keybag().await? else {
        return Ok(None);
    };
    if keybag.ark_fingerprint != actual_fp {
        return Err(CoreError::from(
            "cloud state keybag ARK fingerprint changed on server; re-unlock required",
        ));
    }
    let bundle = fetch_identity_bundle(api, user_id, generation, &ark).await?;
    Ok(Some(UnlockedCloudState {
        server_id: server_id.to_owned(),
        user_id: user_id.to_owned(),
        generation,
        ark,
        ark_fingerprint: actual_fp,
        identity: bundle.identity,
        personal_kek: bundle.personal,
    }))
}

/// Approves a newly paired device from an already-unlocked host by wrapping the ARK into a
/// hybrid X25519+ML-KEM-768 DeviceSlot and posting it to `/v1/cloud-state/keybag/slots`.
pub async fn approve_device_slot(
    api: &dyn CloudStateApi,
    session: &UnlockedCloudState,
    approver_device: &HostDeviceKey,
    target_device_key_hex: &str,
    target_pq_pub: &PqPublicKey,
) -> CoreResult<AccountKeybag> {
    let slot = DeviceSlot::seal(
        &session.ark,
        session.root_place(),
        &approver_device.seed,
        target_device_key_hex,
        target_pq_pub,
    )
    .ok_or_else(|| CoreError::from("could not wrap ARK for target device"))?;
    api.add_keybag_slot(&AccountKeySlotInput {
        id: Uuid::new_v4().hyphenated().to_string(),
        slot_type: CloudStateSlotType::Device,
        slot_ref: Some(target_device_key_hex.to_owned()),
        wrapped_ark: slot.wrapped,
        kdf_params: CloudStateKdfParams {
            algorithm: Some("x25519-mlkem768-v3".into()),
            ..Default::default()
        },
        aad_context: slot_aad(session.generation, "device", target_device_key_hex),
    })
    .await
}
