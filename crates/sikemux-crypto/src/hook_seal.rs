//! Anonymous edge sealed-box encryption for scope-bound webhooks (Task #3753, Decision #1290).
//!
//! Cloud ingress seals raw webhook requests immediately on arrival under a scope's registered
//! public seal key and discards plaintext before writing Postgres:
//! - Envelope v1 (`0x01`): ephemeral X25519 + HKDF-SHA256 + AES-256-GCM (Node 22+ & Rust).
//! - Envelope v2 (`0x02`): hybrid ephemeral X25519 + ML-KEM-768 + HKDF-SHA256 + AES-256-GCM.

use aws_lc_rs::aead::NONCE_LEN;
use aws_lc_rs::kem::{EncapsulationKey, ML_KEM_768};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use curve25519_dalek::montgomery::MontgomeryPoint;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

#[cfg(test)]
use crate::aead::seal_with_nonce;
use crate::aead::{
    cipher, hkdf_key, open_with_aad, random_key, seal_with_aad, Key, KEY_LEN, TAG_LEN,
};
use crate::pq::{PqKeyPair, PqPublicKey, ML_KEM_768_CIPHERTEXT_LEN};
use crate::wrap::public_of;

pub const HOOK_SEAL_V1_VERSION: u8 = 0x01;
pub const HOOK_SEAL_V2_VERSION: u8 = 0x02;

const DOMAIN_V1: &[u8] = b"sikemux-hook-seal|v1";
const DOMAIN_V2: &[u8] = b"sikemux-hook-seal|v2";

const V1_HEADER_LEN: usize = 1 + KEY_LEN;
const V1_MIN_LEN: usize = V1_HEADER_LEN + NONCE_LEN + TAG_LEN;
const V2_HEADER_LEN: usize = 1 + KEY_LEN + ML_KEM_768_CIPHERTEXT_LEN;
const V2_MIN_LEN: usize = V2_HEADER_LEN + NONCE_LEN + TAG_LEN;

#[derive(Clone, Copy, Debug)]
pub struct HookSealContext<'a> {
    pub hook_id: &'a str,
    pub scope_id: &'a str,
    pub seal_pubkey_id: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookSealPublicKey {
    pub x25519: MontgomeryPoint,
    pub pq: Option<PqPublicKey>,
}

impl HookSealPublicKey {
    pub fn encode(&self) -> String {
        let base = URL_SAFE_NO_PAD.encode(self.x25519.as_bytes());
        match &self.pq {
            Some(pq) => format!("{base}.{}", pq.encode()),
            None => base,
        }
    }

    pub fn decode(encoded: &str) -> Option<Self> {
        let mut parts = encoded.split('.');
        let x25519_b64 = parts.next()?;
        let pq_b64 = parts.next();
        if parts.next().is_some() {
            return None;
        }
        let x25519_bytes: Key = URL_SAFE_NO_PAD.decode(x25519_b64).ok()?.try_into().ok()?;
        let x25519 = MontgomeryPoint(x25519_bytes);
        let pq = match pq_b64 {
            Some(text) => Some(PqPublicKey::decode(text)?),
            None => None,
        };
        Some(Self { x25519, pq })
    }

    pub fn pubkey_id(&self) -> String {
        let encoded = self.encode();
        let digest = Sha256::digest(encoded.as_bytes());
        hex::encode(digest.get(..8).unwrap_or(digest.as_slice()))
    }
}

#[derive(Clone)]
pub struct HookSealKeyPair {
    x25519_secret: Zeroizing<Key>,
    x25519_public: MontgomeryPoint,
    pq: Option<PqKeyPair>,
}

impl HookSealKeyPair {
    pub fn generate() -> Option<Self> {
        let x25519_secret = Zeroizing::new(random_key()?);
        let x25519_public = public_of(&x25519_secret);
        let pq = Some(PqKeyPair::generate()?);
        Some(Self {
            x25519_secret,
            x25519_public,
            pq,
        })
    }

    pub fn generate_x25519_only() -> Option<Self> {
        let x25519_secret = Zeroizing::new(random_key()?);
        let x25519_public = public_of(&x25519_secret);
        Some(Self {
            x25519_secret,
            x25519_public,
            pq: None,
        })
    }

    pub fn from_x25519_secret(secret: Key, pq: Option<PqKeyPair>) -> Self {
        let x25519_public = public_of(&secret);
        Self {
            x25519_secret: Zeroizing::new(secret),
            x25519_public,
            pq,
        }
    }

    pub fn public(&self) -> HookSealPublicKey {
        HookSealPublicKey {
            x25519: self.x25519_public,
            pq: self.pq.as_ref().map(|kp| kp.public().clone()),
        }
    }

    pub fn x25519_secret(&self) -> &Key {
        &self.x25519_secret
    }

    pub fn pq(&self) -> Option<&PqKeyPair> {
        self.pq.as_ref()
    }
}

fn dh(point: &MontgomeryPoint, secret: &Key) -> Option<Zeroizing<Key>> {
    let shared = point.mul_clamped(*secret).0;
    let non_zero = shared
        .iter()
        .fold(0u8, |acc, &byte| acc | std::hint::black_box(byte));
    (non_zero != 0).then_some(Zeroizing::new(shared))
}

fn v1_context(ctx: &HookSealContext<'_>) -> String {
    format!(
        "sikemux-hook-seal|v1|{}|{}|{}",
        ctx.hook_id, ctx.scope_id, ctx.seal_pubkey_id
    )
}

fn v2_context(ctx: &HookSealContext<'_>) -> String {
    format!(
        "sikemux-hook-seal|v2|{}|{}|{}",
        ctx.hook_id, ctx.scope_id, ctx.seal_pubkey_id
    )
}

fn derive_v1_key(
    ss_eph: &Key,
    eph_pub: &MontgomeryPoint,
    recipient_pub: &MontgomeryPoint,
    ctx: &str,
) -> Option<Zeroizing<Key>> {
    let version = [HOOK_SEAL_V1_VERSION];
    let info: [&[u8]; 5] = [
        DOMAIN_V1,
        &version,
        eph_pub.as_bytes(),
        recipient_pub.as_bytes(),
        ctx.as_bytes(),
    ];
    hkdf_key(ss_eph, ctx.as_bytes(), &info)
}

fn build_v1_aad(eph_pub: &MontgomeryPoint, ctx: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(DOMAIN_V1.len() + 1 + KEY_LEN + ctx.len());
    aad.extend_from_slice(DOMAIN_V1);
    aad.push(HOOK_SEAL_V1_VERSION);
    aad.extend_from_slice(eph_pub.as_bytes());
    aad.extend_from_slice(ctx.as_bytes());
    aad
}

fn derive_v2_key(
    ss_pq: &Key,
    ss_eph: &Key,
    eph_pub: &MontgomeryPoint,
    recipient_pub: &MontgomeryPoint,
    recipient_pq_pub: &PqPublicKey,
    pq_ct: &[u8],
    ctx: &str,
) -> Option<Zeroizing<Key>> {
    let mut ikm = [ss_pq.as_slice(), ss_eph.as_slice()].concat();
    let pq_pub_hash = Sha256::digest(recipient_pq_pub.as_bytes());
    let pq_ct_hash = Sha256::digest(pq_ct);
    let version = [HOOK_SEAL_V2_VERSION];
    let info: [&[u8]; 7] = [
        DOMAIN_V2,
        &version,
        eph_pub.as_bytes(),
        recipient_pub.as_bytes(),
        pq_pub_hash.as_slice(),
        pq_ct_hash.as_slice(),
        ctx.as_bytes(),
    ];
    let key = hkdf_key(&ikm, ctx.as_bytes(), &info);
    ikm.zeroize();
    key
}

fn build_v2_aad(eph_pub: &MontgomeryPoint, pq_ct: &[u8], ctx: &str) -> Vec<u8> {
    let pq_ct_hash = Sha256::digest(pq_ct);
    let mut aad = Vec::with_capacity(DOMAIN_V2.len() + 1 + KEY_LEN + 32 + ctx.len());
    aad.extend_from_slice(DOMAIN_V2);
    aad.push(HOOK_SEAL_V2_VERSION);
    aad.extend_from_slice(eph_pub.as_bytes());
    aad.extend_from_slice(pq_ct_hash.as_slice());
    aad.extend_from_slice(ctx.as_bytes());
    aad
}

pub fn seal_hook_payload_v1(
    plain: &[u8],
    to_x25519: &MontgomeryPoint,
    ctx: &HookSealContext<'_>,
) -> Option<String> {
    let eph_secret = Zeroizing::new(random_key()?);
    let eph_pub = public_of(&eph_secret);
    let ss_eph = dh(to_x25519, &eph_secret)?;
    let ctx_str = v1_context(ctx);
    let key = derive_v1_key(&ss_eph, &eph_pub, to_x25519, &ctx_str)?;
    let aead = cipher(&key)?;
    let aad = build_v1_aad(&eph_pub, &ctx_str);
    let sealed = seal_with_aad(&aead, &aad, plain)?;
    let mut out = Vec::with_capacity(V1_HEADER_LEN + sealed.len());
    out.push(HOOK_SEAL_V1_VERSION);
    out.extend_from_slice(eph_pub.as_bytes());
    out.extend_from_slice(&sealed);
    Some(URL_SAFE_NO_PAD.encode(out))
}

#[cfg(test)]
pub(crate) fn seal_hook_payload_v1_deterministic(
    plain: &[u8],
    to_x25519: &MontgomeryPoint,
    ctx: &HookSealContext<'_>,
    eph_secret: &Key,
    nonce: [u8; NONCE_LEN],
) -> Option<String> {
    let eph_pub = public_of(eph_secret);
    let ss_eph = dh(to_x25519, eph_secret)?;
    let ctx_str = v1_context(ctx);
    let key = derive_v1_key(&ss_eph, &eph_pub, to_x25519, &ctx_str)?;
    let aead = cipher(&key)?;
    let aad = build_v1_aad(&eph_pub, &ctx_str);
    let sealed = seal_with_nonce(&aead, nonce, &aad, plain)?;
    let mut out = Vec::with_capacity(V1_HEADER_LEN + sealed.len());
    out.push(HOOK_SEAL_V1_VERSION);
    out.extend_from_slice(eph_pub.as_bytes());
    out.extend_from_slice(&sealed);
    Some(URL_SAFE_NO_PAD.encode(out))
}

pub fn seal_hook_payload_v2(
    plain: &[u8],
    to_x25519: &MontgomeryPoint,
    to_pq: &PqPublicKey,
    ctx: &HookSealContext<'_>,
) -> Option<String> {
    let eph_secret = Zeroizing::new(random_key()?);
    let eph_pub = public_of(&eph_secret);
    let ss_eph = dh(to_x25519, &eph_secret)?;
    let ek = EncapsulationKey::new(&ML_KEM_768, to_pq.as_bytes()).ok()?;
    let (pq_ct, ss_pq_raw) = ek.encapsulate().ok()?;
    let ss_pq = Zeroizing::new(Key::try_from(ss_pq_raw.as_ref()).ok()?);
    if pq_ct.as_ref().len() != ML_KEM_768_CIPHERTEXT_LEN {
        return None;
    }
    let ctx_str = v2_context(ctx);
    let key = derive_v2_key(
        &ss_pq,
        &ss_eph,
        &eph_pub,
        to_x25519,
        to_pq,
        pq_ct.as_ref(),
        &ctx_str,
    )?;
    let aead = cipher(&key)?;
    let aad = build_v2_aad(&eph_pub, pq_ct.as_ref(), &ctx_str);
    let sealed = seal_with_aad(&aead, &aad, plain)?;
    let mut out = Vec::with_capacity(V2_HEADER_LEN + sealed.len());
    out.push(HOOK_SEAL_V2_VERSION);
    out.extend_from_slice(eph_pub.as_bytes());
    out.extend_from_slice(pq_ct.as_ref());
    out.extend_from_slice(&sealed);
    Some(URL_SAFE_NO_PAD.encode(out))
}

pub fn seal_hook_payload(
    plain: &[u8],
    to: &HookSealPublicKey,
    ctx: &HookSealContext<'_>,
) -> Option<String> {
    match &to.pq {
        Some(pq) => seal_hook_payload_v2(plain, &to.x25519, pq, ctx),
        None => seal_hook_payload_v1(plain, &to.x25519, ctx),
    }
}

pub fn open_hook_payload(
    sealed: &str,
    key_pair: &HookSealKeyPair,
    ctx: &HookSealContext<'_>,
) -> Option<Vec<u8>> {
    let bytes = URL_SAFE_NO_PAD.decode(sealed).ok()?;
    let (&version, rest) = bytes.split_first()?;
    match version {
        HOOK_SEAL_V1_VERSION => {
            if bytes.len() < V1_MIN_LEN {
                return None;
            }
            let (eph_bytes, aead_bytes) = rest.split_at_checked(KEY_LEN)?;
            let eph_pub = MontgomeryPoint(eph_bytes.try_into().ok()?);
            let ss_eph = dh(&eph_pub, key_pair.x25519_secret())?;
            let ctx_str = v1_context(ctx);
            let key = derive_v1_key(&ss_eph, &eph_pub, &key_pair.x25519_public, &ctx_str)?;
            let aead = cipher(&key)?;
            let aad = build_v1_aad(&eph_pub, &ctx_str);
            open_with_aad(&aead, &aad, aead_bytes)
        }
        HOOK_SEAL_V2_VERSION => {
            let pq = key_pair.pq()?;
            if bytes.len() < V2_MIN_LEN {
                return None;
            }
            let (eph_bytes, rest) = rest.split_at_checked(KEY_LEN)?;
            let (pq_ct, aead_bytes) = rest.split_at_checked(ML_KEM_768_CIPHERTEXT_LEN)?;
            let eph_pub = MontgomeryPoint(eph_bytes.try_into().ok()?);
            let ss_eph = dh(&eph_pub, key_pair.x25519_secret())?;
            let ss_pq = Zeroizing::new(pq.decapsulate(pq_ct)?);
            let ctx_str = v2_context(ctx);
            let key = derive_v2_key(
                &ss_pq,
                &ss_eph,
                &eph_pub,
                &key_pair.x25519_public,
                pq.public(),
                pq_ct,
                &ctx_str,
            )?;
            let aead = cipher(&key)?;
            let aad = build_v2_aad(&eph_pub, pq_ct, &ctx_str);
            open_with_aad(&aead, &aad, aead_bytes)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_seal_v1_and_v2_round_trip_and_context_binding() {
        let kp = HookSealKeyPair::generate().unwrap();
        let pubkey = kp.public();
        let encoded_pub = pubkey.encode();
        let decoded_pub = HookSealPublicKey::decode(&encoded_pub).unwrap();
        assert_eq!(decoded_pub, pubkey);

        let ctx = HookSealContext {
            hook_id: "0123456789abcdef0123456789abcdef",
            scope_id: "org:acme",
            seal_pubkey_id: &pubkey.pubkey_id(),
        };
        let plain = br#"{"method":"post","headers":[],"query":"a=1","body":"aGVsbG8="}"#;

        let sealed_v1 = seal_hook_payload_v1(plain, &pubkey.x25519, &ctx).unwrap();
        assert_eq!(
            open_hook_payload(&sealed_v1, &kp, &ctx).as_deref(),
            Some(plain.as_slice())
        );

        let sealed_v2 = seal_hook_payload(plain, &pubkey, &ctx).unwrap();
        assert_eq!(
            open_hook_payload(&sealed_v2, &kp, &ctx).as_deref(),
            Some(plain.as_slice())
        );

        // Wrong context must fail decryption.
        let wrong_ctx = HookSealContext {
            scope_id: "org:other",
            ..ctx
        };
        assert!(open_hook_payload(&sealed_v1, &kp, &wrong_ctx).is_none());
        assert!(open_hook_payload(&sealed_v2, &kp, &wrong_ctx).is_none());

        // Wrong keypair must fail decryption.
        let other = HookSealKeyPair::generate().unwrap();
        assert!(open_hook_payload(&sealed_v1, &other, &ctx).is_none());
        assert!(open_hook_payload(&sealed_v2, &other, &ctx).is_none());
    }

    #[test]
    fn hook_seal_cross_language_vector() {
        let raw = include_str!("../../../server/protocol/vectors/hook-seal.json");
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        let recipient_sec: Key = hex::decode(v["recipientX25519SecretHex"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let eph_sec: Key = hex::decode(v["ephemeralX25519SecretHex"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let nonce: [u8; NONCE_LEN] = hex::decode(v["nonceHex"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let kp = HookSealKeyPair::from_x25519_secret(recipient_sec, None);
        assert_eq!(
            kp.public().encode(),
            v["recipientPublicB64Url"].as_str().unwrap()
        );
        let ctx = HookSealContext {
            hook_id: v["hookId"].as_str().unwrap(),
            scope_id: v["scopeId"].as_str().unwrap(),
            seal_pubkey_id: v["sealPubkeyId"].as_str().unwrap(),
        };
        let plain = v["plaintextUtf8"].as_str().unwrap().as_bytes();
        let expected_sealed = v["sealedV1"].as_str().unwrap();

        let sealed =
            seal_hook_payload_v1_deterministic(plain, &kp.public().x25519, &ctx, &eph_sec, nonce)
                .unwrap();
        assert_eq!(sealed, expected_sealed);
        assert_eq!(
            open_hook_payload(expected_sealed, &kp, &ctx).as_deref(),
            Some(plain)
        );
    }
}
