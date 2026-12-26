//! ML-KEM-768 key pairs, the post-quantum half of a v3 wrap.

use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, EncapsulationKey, ML_KEM_768};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use zeroize::Zeroize;

use crate::aead::Key;

pub const ML_KEM_768_PUBLIC_LEN: usize = 1184;
pub const ML_KEM_768_SECRET_LEN: usize = 2400;
pub const ML_KEM_768_CIPHERTEXT_LEN: usize = 1088;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PqPublicKey(Box<[u8; ML_KEM_768_PUBLIC_LEN]>);

impl PqPublicKey {
    pub fn as_bytes(&self) -> &[u8; ML_KEM_768_PUBLIC_LEN] {
        &self.0
    }

    pub fn encode(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0.as_slice())
    }

    pub fn decode(text: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(text).ok()?;
        let raw: [u8; ML_KEM_768_PUBLIC_LEN] = bytes.try_into().ok()?;
        EncapsulationKey::new(&ML_KEM_768, &raw).ok()?;
        Some(Self(Box::new(raw)))
    }
}

#[derive(Clone)]
pub struct PqKeyPair {
    public: PqPublicKey,
    secret: Box<[u8; ML_KEM_768_SECRET_LEN]>,
}

impl Drop for PqKeyPair {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

impl PqKeyPair {
    pub fn generate() -> Option<Self> {
        let dk = DecapsulationKey::generate(&ML_KEM_768).ok()?;
        let ek_bytes = dk.encapsulation_key().ok()?.key_bytes().ok()?;
        let dk_bytes = dk.key_bytes().ok()?;
        let public: [u8; ML_KEM_768_PUBLIC_LEN] = ek_bytes.as_ref().try_into().ok()?;
        let secret: [u8; ML_KEM_768_SECRET_LEN] = dk_bytes.as_ref().try_into().ok()?;
        Some(Self {
            public: PqPublicKey(Box::new(public)),
            secret: Box::new(secret),
        })
    }

    pub fn public(&self) -> &PqPublicKey {
        &self.public
    }

    pub fn encode(&self) -> String {
        let mut raw = Vec::with_capacity(ML_KEM_768_PUBLIC_LEN + ML_KEM_768_SECRET_LEN);
        raw.extend_from_slice(self.public.0.as_slice());
        raw.extend_from_slice(self.secret.as_slice());
        let encoded = URL_SAFE_NO_PAD.encode(&raw);
        raw.zeroize();
        encoded
    }

    pub fn decode(text: &str) -> Option<Self> {
        let mut raw = URL_SAFE_NO_PAD.decode(text.trim()).ok()?;
        if raw.len() != ML_KEM_768_PUBLIC_LEN + ML_KEM_768_SECRET_LEN {
            raw.zeroize();
            return None;
        }
        let (pub_slice, sec_slice) = raw.split_at_checked(ML_KEM_768_PUBLIC_LEN)?;
        let public: [u8; ML_KEM_768_PUBLIC_LEN] = pub_slice.try_into().ok()?;
        let secret: [u8; ML_KEM_768_SECRET_LEN] = sec_slice.try_into().ok()?;
        raw.zeroize();
        EncapsulationKey::new(&ML_KEM_768, &public).ok()?;
        DecapsulationKey::new(&ML_KEM_768, &secret).ok()?;
        Some(Self {
            public: PqPublicKey(Box::new(public)),
            secret: Box::new(secret),
        })
    }

    pub(crate) fn decapsulate(&self, ciphertext: &[u8]) -> Option<Key> {
        if ciphertext.len() != ML_KEM_768_CIPHERTEXT_LEN {
            return None;
        }
        let dk = DecapsulationKey::new(&ML_KEM_768, self.secret.as_slice()).ok()?;
        let shared = dk.decapsulate(Ciphertext::from(ciphertext)).ok()?;
        shared.as_ref().try_into().ok()
    }
}
