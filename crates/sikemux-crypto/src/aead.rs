//! AES-256-GCM sealing, and the keys HKDF-SHA256 derives for it.

use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use aws_lc_rs::hkdf;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use zeroize::Zeroizing;

pub use aws_lc_rs::aead::NONCE_LEN;

pub const KEY_LEN: usize = 32;
pub const TAG_LEN: usize = 16;

pub type Key = [u8; KEY_LEN];

pub fn random_key() -> Option<Key> {
    let mut key = [0; KEY_LEN];
    SystemRandom::new().fill(&mut key).ok()?;
    Some(key)
}

/// Fresh random bytes, for a salt or a nonce.
pub(crate) fn random_bytes<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(bytes)
}

struct Length;

impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        KEY_LEN
    }
}

pub(crate) fn hkdf_key(ikm: &[u8], salt: &[u8], info: &[&[u8]]) -> Option<Zeroizing<Key>> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    let mut key = Zeroizing::new([0; KEY_LEN]);
    prk.expand(info, Length).ok()?.fill(key.as_mut()).ok()?;
    Some(key)
}

pub(crate) fn cipher(key: &Key) -> Option<LessSafeKey> {
    Some(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?))
}

pub(crate) fn aead_key(shared: &[u8], context: &str, info: &[&[u8]]) -> Option<LessSafeKey> {
    cipher(&*hkdf_key(shared, context.as_bytes(), info)?)
}

/// The nonce, then the ciphertext and its tag. A key must never see the same nonce twice.
pub(crate) fn seal_with_nonce(
    key: &LessSafeKey,
    nonce: [u8; NONCE_LEN],
    aad: &[u8],
    plain: &[u8],
) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(NONCE_LEN + plain.len() + TAG_LEN);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(plain);
    let tag = key
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad),
            out.get_mut(NONCE_LEN..)?,
        )
        .ok()?;
    out.extend_from_slice(tag.as_ref());
    Some(out)
}

pub(crate) fn seal_with_aad(key: &LessSafeKey, aad: &[u8], plain: &[u8]) -> Option<Vec<u8>> {
    seal_with_nonce(key, random_bytes()?, aad, plain)
}

pub(crate) fn open_with_aad(key: &LessSafeKey, aad: &[u8], bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < NONCE_LEN {
        return None;
    }
    let (nonce, rest) = bytes.split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut rest = rest.to_vec();
    let plain = key.open_in_place(nonce, Aad::from(aad), &mut rest).ok()?;
    Some(plain.to_vec())
}

pub(crate) fn seal_with(key: &LessSafeKey, aad: &str, plain: &[u8]) -> Option<Vec<u8>> {
    seal_with_aad(key, aad.as_bytes(), plain)
}

pub(crate) fn open_with(key: &LessSafeKey, aad: &str, bytes: &[u8]) -> Option<Vec<u8>> {
    open_with_aad(key, aad.as_bytes(), bytes)
}

/// Seals `plain` under `key`, bound to `context`, which opening must name again.
pub fn seal_bound(key: &Key, context: &str, plain: &[u8]) -> Option<String> {
    Some(URL_SAFE_NO_PAD.encode(seal_bytes(key, context, plain)?))
}

pub fn open_bound(key: &Key, context: &str, sealed: &str) -> Option<Vec<u8>> {
    open_bytes(key, context, &URL_SAFE_NO_PAD.decode(sealed).ok()?)
}

/// Seals `plain` under `key`, bound to `context`, as bytes rather than text.
pub fn seal_bytes(key: &Key, context: &str, plain: &[u8]) -> Option<Vec<u8>> {
    seal_with(&cipher(key)?, context, plain)
}

pub fn open_bytes(key: &Key, context: &str, sealed: &[u8]) -> Option<Vec<u8>> {
    open_with(&cipher(key)?, context, sealed)
}
