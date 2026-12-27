//! The account root key, sealed once for each way the person can unlock it. The server keeps the
//! slots and can open none of them.

use argon2::{Algorithm, Argon2, Params, Version};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use icu_normalizer::ComposingNormalizerBorrowed;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::aead::{
    cipher, hkdf_key, open_bound, random_bytes, seal_with_nonce, Key, KEY_LEN, NONCE_LEN,
};
use crate::base32;
use crate::pq::{PqKeyPair, PqPublicKey};
use crate::secret::{context, secret_key};
use crate::wrap::{unwrap_from_holder_v3, wrap_from_v3, x25519_public, x25519_secret};

/// What every client passes a passkey as its PRF input. It is the same for everyone because a
/// client unlocking a new device does not yet know whose passkey will answer.
pub const PRF_INPUT: &[u8] = b"sikemux-cloud-ark-prf|v1";
pub const PRF_SALT_LEN: usize = 32;
pub const PASSPHRASE_SALT_LEN: usize = 16;
pub const RECOVERY_KEY_CHARS: usize = 52;
pub const ARGON2_MEMORY_KIB: u32 = 64 * 1024;
pub const ARGON2_PASSES: u32 = 3;
pub const ARGON2_LANES: u32 = 1;

const PRF_LABEL: &str = "sikemux-cloud-ark-prf|v1";
const DEVICE_LABEL: &str = "sikemux-cloud-ark-device|v3";
const RECOVERY_LABEL: &str = "sikemux-cloud-ark-recovery|v1";
const PASSPHRASE_LABEL: &str = "sikemux-cloud-ark-passphrase|v1";

secret_key!(
    /// The account root key: random, and never stored outside a slot.
    AccountRootKey
);
secret_key!(
    /// What the person writes down to get back in with no device left.
    RecoveryKey
);

impl RecoveryKey {
    /// 52 characters of Crockford's base32, in groups of four.
    pub fn text(&self) -> String {
        base32::digits(self.as_bytes())
    }

    /// Reads [`text`](Self::text) back as the person typed it, in any case and with any separators.
    pub fn parse(typed: &str) -> Option<Self> {
        let typed_chars = typed.chars().filter(char::is_ascii_alphanumeric).count();
        if typed_chars != RECOVERY_KEY_CHARS {
            return None;
        }
        Self::from_plain(base32::digit_bytes(typed)?)
    }
}

/// The root key a slot holds: whose it is, and how many times it has been replaced.
#[derive(Clone, Copy)]
pub struct RootPlace<'a> {
    pub account: &'a str,
    pub generation: u32,
}

impl RootPlace<'_> {
    fn context(&self, label: &str, slot: &str) -> Option<String> {
        context(label, &[self.account, &self.generation.to_string(), slot])
    }
}

/// Every slot of one account's root key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Keybag {
    pub account: String,
    pub generation: u32,
    pub slots: Vec<Slot>,
}

impl Keybag {
    pub fn place(&self) -> RootPlace<'_> {
        RootPlace {
            account: &self.account,
            generation: self.generation,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Slot {
    Device(DeviceSlot),
    Prf(PrfSlot),
    RecoveryKey(RecoveryKeySlot),
    Passphrase(PassphraseSlot),
}

/// The root key wrapped for a device's own key by a device that already held it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSlot {
    /// The device's Ed25519 key in lowercase hex.
    pub device_key: String,
    pub wrapped: String,
}

impl DeviceSlot {
    /// `from_seed` is the Ed25519 seed of the device adding the slot. The caller has checked that
    /// `to_pq` belongs to `device_key`.
    pub fn seal(
        root: &AccountRootKey,
        place: RootPlace,
        from_seed: &Key,
        device_key: &str,
        to_pq: &PqPublicKey,
    ) -> Option<Self> {
        let context = place.context(DEVICE_LABEL, device_key)?;
        let from = Zeroizing::new(x25519_secret(from_seed));
        let to = x25519_public(device_key)?;
        Some(Self {
            device_key: device_key.to_owned(),
            wrapped: wrap_from_v3(root.as_bytes(), &from, &to, to_pq, &context)?,
        })
    }

    /// Opens only what one of `trusted`, devices by their Ed25519 key in hex, sealed, so the
    /// server cannot hand over a root key of its own making.
    pub fn open<'a>(
        &self,
        place: RootPlace,
        seed: &Key,
        pq: &PqKeyPair,
        trusted: impl IntoIterator<Item = &'a str>,
    ) -> Option<AccountRootKey> {
        let context = place.context(DEVICE_LABEL, &self.device_key)?;
        let secret = Zeroizing::new(x25519_secret(seed));
        unwrap_from_holder_v3(&self.wrapped, &secret, pq, &context, trusted)
            .map(AccountRootKey::from_bytes)
    }
}

/// The root key sealed under what a passkey's PRF answers to [`PRF_INPUT`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrfSlot {
    /// The passkey's credential id in unpadded base64url.
    pub credential_id: String,
    pub salt: String,
    pub wrapped: String,
}

impl PrfSlot {
    pub fn seal(
        root: &AccountRootKey,
        place: RootPlace,
        credential_id: &str,
        prf_output: &Key,
    ) -> Option<Self> {
        let (salt, nonce) = (random_bytes()?, random_bytes()?);
        Self::seal_with(root, place, credential_id, prf_output, salt, nonce)
    }

    pub(crate) fn seal_with(
        root: &AccountRootKey,
        place: RootPlace,
        credential_id: &str,
        prf_output: &Key,
        salt: [u8; PRF_SALT_LEN],
        nonce: [u8; NONCE_LEN],
    ) -> Option<Self> {
        let context = place.context(PRF_LABEL, credential_id)?;
        let key = hkdf_key(prf_output, &salt, &[context.as_bytes()])?;
        Some(Self {
            credential_id: credential_id.to_owned(),
            salt: URL_SAFE_NO_PAD.encode(salt),
            wrapped: seal_root(root, &key, &context, nonce)?,
        })
    }

    pub fn open(&self, place: RootPlace, prf_output: &Key) -> Option<AccountRootKey> {
        let context = place.context(PRF_LABEL, &self.credential_id)?;
        let salt: [u8; PRF_SALT_LEN] = decode_salt(&self.salt)?;
        let key = hkdf_key(prf_output, &salt, &[context.as_bytes()])?;
        open_root(&self.wrapped, &key, &context)
    }
}

/// The root key sealed under the recovery key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryKeySlot {
    pub id: String,
    pub salt: String,
    pub wrapped: String,
}

impl RecoveryKeySlot {
    pub fn seal(
        root: &AccountRootKey,
        place: RootPlace,
        id: &str,
        recovery: &RecoveryKey,
    ) -> Option<Self> {
        let context = place.context(RECOVERY_LABEL, id)?;
        let salt: [u8; PRF_SALT_LEN] = random_bytes()?;
        let key = hkdf_key(recovery.as_bytes(), &salt, &[context.as_bytes()])?;
        Some(Self {
            id: id.to_owned(),
            salt: URL_SAFE_NO_PAD.encode(salt),
            wrapped: seal_root(root, &key, &context, random_bytes()?)?,
        })
    }

    pub fn open(&self, place: RootPlace, recovery: &RecoveryKey) -> Option<AccountRootKey> {
        let context = place.context(RECOVERY_LABEL, &self.id)?;
        let salt: [u8; PRF_SALT_LEN] = decode_salt(&self.salt)?;
        let key = hkdf_key(recovery.as_bytes(), &salt, &[context.as_bytes()])?;
        open_root(&self.wrapped, &key, &context)
    }
}

/// The root key sealed under a passphrase. Its Argon2id cost is fixed, never read from the slot, so
/// the server cannot choose it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassphraseSlot {
    pub id: String,
    pub salt: String,
    pub wrapped: String,
}

impl PassphraseSlot {
    pub fn seal(
        root: &AccountRootKey,
        place: RootPlace,
        id: &str,
        passphrase: &str,
    ) -> Option<Self> {
        let (salt, nonce) = (random_bytes()?, random_bytes()?);
        Self::seal_with(root, place, id, passphrase, salt, nonce)
    }

    pub(crate) fn seal_with(
        root: &AccountRootKey,
        place: RootPlace,
        id: &str,
        passphrase: &str,
        salt: [u8; PASSPHRASE_SALT_LEN],
        nonce: [u8; NONCE_LEN],
    ) -> Option<Self> {
        let context = place.context(PASSPHRASE_LABEL, id)?;
        let key = passphrase_key(passphrase, &salt)?;
        Some(Self {
            id: id.to_owned(),
            salt: URL_SAFE_NO_PAD.encode(salt),
            wrapped: seal_root(root, &key, &context, nonce)?,
        })
    }

    /// Takes 64 MiB and a noticeable moment, so never call it on a thread that draws.
    pub fn open(&self, place: RootPlace, passphrase: &str) -> Option<AccountRootKey> {
        let context = place.context(PASSPHRASE_LABEL, &self.id)?;
        let key = passphrase_key(passphrase, &decode_salt(&self.salt)?)?;
        open_root(&self.wrapped, &key, &context)
    }
}

/// Keyboards spell the same accented letter differently, so the passphrase is hashed in its
/// composed form (NFC, as JavaScript's `normalize()` gives).
pub(crate) fn passphrase_key(
    passphrase: &str,
    salt: &[u8; PASSPHRASE_SALT_LEN],
) -> Option<Zeroizing<Key>> {
    if passphrase.is_empty() {
        return None;
    }
    let composed = ComposingNormalizerBorrowed::new_nfc().normalize(passphrase);
    let composed = Zeroizing::new(composed.into_owned());
    let params = Params::new(
        ARGON2_MEMORY_KIB,
        ARGON2_PASSES,
        ARGON2_LANES,
        Some(KEY_LEN),
    )
    .ok()?;
    let mut key = Zeroizing::new([0; KEY_LEN]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(composed.as_bytes(), salt, key.as_mut())
        .ok()?;
    Some(key)
}

fn decode_salt<const N: usize>(salt: &str) -> Option<[u8; N]> {
    URL_SAFE_NO_PAD.decode(salt).ok()?.try_into().ok()
}

fn seal_root(
    root: &AccountRootKey,
    key: &Key,
    context: &str,
    nonce: [u8; NONCE_LEN],
) -> Option<String> {
    let sealed = seal_with_nonce(&cipher(key)?, nonce, context.as_bytes(), root.as_bytes())?;
    Some(URL_SAFE_NO_PAD.encode(sealed))
}

fn open_root(wrapped: &str, key: &Key, context: &str) -> Option<AccountRootKey> {
    AccountRootKey::from_plain(open_bound(key, context, wrapped)?)
}
