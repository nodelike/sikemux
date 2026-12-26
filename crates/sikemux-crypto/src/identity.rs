//! Who a person is to the people they share with, and the key of their own state. Both are sealed
//! under the account root key.

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::aead::{open_bound, random_key, seal_bound, Key, KEY_LEN};
use crate::keybag::{AccountRootKey, RootPlace};
use crate::pq::{PqKeyPair, PqPublicKey};
use crate::secret::{context, secret_key};
use crate::wrap::{x25519_public, x25519_secret, MontgomeryPoint};

const BUNDLE_LABEL: &str = "sikemux-cloud-identity|v1";
const PUBLIC_LABEL: &str = "sikemux-cloud-identity-key|v1";

secret_key!(
    /// Seals the keys of the objects only this person reads.
    PersonalStateKek
);

/// A person's Ed25519 key, which is their X25519 key too, and their ML-KEM-768 key.
#[derive(Clone)]
pub struct UserIdentityKey {
    seed: Zeroizing<Key>,
    signing_key: String,
    pq: PqKeyPair,
}

impl UserIdentityKey {
    pub fn generate() -> Option<Self> {
        Self::from_parts(Zeroizing::new(random_key()?), PqKeyPair::generate()?)
    }

    fn from_parts(seed: Zeroizing<Key>, pq: PqKeyPair) -> Option<Self> {
        let pair = Ed25519KeyPair::from_seed_unchecked(seed.as_slice()).ok()?;
        Some(Self {
            signing_key: hex::encode(pair.public_key()),
            seed,
            pq,
        })
    }

    /// The Ed25519 public key in lowercase hex.
    pub fn signing_key(&self) -> &str {
        &self.signing_key
    }

    pub fn public(&self, user: &str) -> Option<UserIdentityPublic> {
        let pq_key = self.pq.public().encode();
        let message = context(PUBLIC_LABEL, &[user, &self.signing_key, &pq_key])?;
        let pair = Ed25519KeyPair::from_seed_unchecked(self.seed.as_slice()).ok()?;
        Some(UserIdentityPublic {
            user: user.to_owned(),
            signing_key: self.signing_key.clone(),
            signature: URL_SAFE_NO_PAD.encode(pair.sign(message.as_bytes())),
            pq_key,
        })
    }

    pub(crate) fn x25519(&self) -> Zeroizing<Key> {
        Zeroizing::new(x25519_secret(&self.seed))
    }

    pub(crate) fn pq(&self) -> &PqKeyPair {
        &self.pq
    }
}

/// What the server hands out for a person. The signature ties the ML-KEM key to the Ed25519 one;
/// that the Ed25519 key is that person's is for the caller to know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserIdentityPublic {
    pub user: String,
    pub signing_key: String,
    pub pq_key: String,
    pub signature: String,
}

impl UserIdentityPublic {
    pub fn verify(&self) -> Option<Recipient> {
        let message = context(PUBLIC_LABEL, &[&self.user, &self.signing_key, &self.pq_key])?;
        let signature = URL_SAFE_NO_PAD.decode(&self.signature).ok()?;
        UnparsedPublicKey::new(&ED25519, hex::decode(&self.signing_key).ok()?)
            .verify(message.as_bytes(), &signature)
            .ok()?;
        Some(Recipient {
            user: self.user.clone(),
            x25519: x25519_public(&self.signing_key)?,
            pq: PqPublicKey::decode(&self.pq_key)?,
        })
    }
}

/// Someone keys can be wrapped for, made only by [`UserIdentityPublic::verify`].
#[derive(Clone)]
pub struct Recipient {
    pub(crate) user: String,
    pub(crate) x25519: MontgomeryPoint,
    pub(crate) pq: PqPublicKey,
}

/// What the account root key opens.
#[derive(Clone)]
pub struct IdentityBundle {
    pub identity: UserIdentityKey,
    pub personal: PersonalStateKek,
}

impl IdentityBundle {
    pub fn generate() -> Option<Self> {
        Some(Self {
            identity: UserIdentityKey::generate()?,
            personal: PersonalStateKek::generate()?,
        })
    }

    pub fn seal(&self, root: &AccountRootKey, place: RootPlace) -> Option<String> {
        let pq = Zeroizing::new(self.identity.pq.encode());
        let mut plain = Zeroizing::new(Vec::with_capacity(2 * KEY_LEN + pq.len()));
        plain.extend_from_slice(self.identity.seed.as_slice());
        plain.extend_from_slice(self.personal.as_bytes());
        plain.extend_from_slice(pq.as_bytes());
        seal_bound(root.as_bytes(), &bundle_context(place)?, &plain)
    }

    pub fn open(root: &AccountRootKey, place: RootPlace, sealed: &str) -> Option<Self> {
        let plain = open_bound(root.as_bytes(), &bundle_context(place)?, sealed)?;
        let plain = Zeroizing::new(plain);
        let (seed, rest) = plain.split_at_checked(KEY_LEN)?;
        let (personal, pq) = rest.split_at_checked(KEY_LEN)?;
        Some(Self {
            identity: UserIdentityKey::from_parts(
                Zeroizing::new(seed.try_into().ok()?),
                PqKeyPair::decode(std::str::from_utf8(pq).ok()?)?,
            )?,
            personal: PersonalStateKek::from_plain(personal.to_vec())?,
        })
    }
}

fn bundle_context(place: RootPlace) -> Option<String> {
    context(
        BUNDLE_LABEL,
        &[place.account, &place.generation.to_string()],
    )
}
