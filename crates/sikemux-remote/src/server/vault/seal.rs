//! The vault's keys. The vault key seals every entry; each host gets it wrapped for its own key,
//! the Ed25519 key it joined the account with, taken as the X25519 key it converts to. The
//! recovery key is an X25519 key the person keeps, and the vault key is wrapped for it as well.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;

pub use sikemux_crypto::base32::{digit_bytes, digits, recovery_secret, recovery_text};
pub use sikemux_crypto::pq::{PqKeyPair, PqPublicKey};
pub use sikemux_crypto::wrap::{
    is_v3_envelope, open_from, open_from_v3, public_of, seal_from, seal_from_v3, unwrap,
    unwrap_from_holder, unwrap_from_holder_v3, wrap, wrap_from, wrap_from_v3,
    x25519_public as host_public, MontgomeryPoint,
};
pub use sikemux_crypto::{open_bound, open_bytes, random_key, seal_bound, seal_bytes, Key};

pub fn pq_key_binding_message(host_key: &str, pq_key: &str) -> String {
    format!("sikemux-vault-pq-key|v1|{host_key}|{pq_key}")
}

pub fn sign_pq_key(host: &iroh::SecretKey, pq_key: &PqPublicKey) -> (String, String) {
    let encoded = pq_key.encode();
    let host_key = host.public().to_string();
    let msg = pq_key_binding_message(&host_key, &encoded);
    let sig = URL_SAFE_NO_PAD.encode(host.sign(msg.as_bytes()).to_bytes());
    (encoded, sig)
}

pub fn verify_pq_key(host_key: &str, pq_key: &str, signature: &str) -> Option<PqPublicKey> {
    let public: iroh::PublicKey = host_key.parse().ok()?;
    let sig_bytes: [u8; 64] = URL_SAFE_NO_PAD.decode(signature).ok()?.try_into().ok()?;
    let sig = iroh::Signature::from_bytes(&sig_bytes);
    let msg = pq_key_binding_message(host_key, pq_key);
    public.verify(msg.as_bytes(), &sig).ok()?;
    PqPublicKey::decode(pq_key)
}

/// A host's X25519 secret, from its Ed25519 key.
pub fn host_secret(host: &iroh::SecretKey) -> Key {
    sikemux_crypto::wrap::x25519_secret(&host.to_bytes())
}

pub fn recovery_public(key: &str) -> Option<MontgomeryPoint> {
    let bytes: Key = hex::decode(key).ok()?.try_into().ok()?;
    Some(MontgomeryPoint(bytes))
}

/// What a wrapped vault key is bound to, so a copy cannot pass for another account's,
/// generation's or holder's.
pub fn wrap_context(account: &str, generation: i64, holder: &str) -> String {
    format!("sikemux-vault-key|v1|{account}|{generation}|{holder}")
}

/// What a vault key wrapped for a host by [`wrap_from`] is bound to, so a copy cannot pass for
/// another account's, generation's or holder's.
pub fn host_wrap_context(account: &str, generation: i64, holder: &str) -> String {
    format!("sikemux-vault-key|v2|{account}|{generation}|{holder}")
}

pub fn host_wrap_context_v3(account: &str, generation: i64, holder: &str) -> String {
    format!("sikemux-vault-key|v3|{account}|{generation}|{holder}")
}

/// What a sealed entry is bound to, so the server cannot hand back an older copy of it.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    pub id: &'a str,
    pub generation: i64,
    pub revision: i64,
}

fn entry_aad(place: Place) -> String {
    let Place {
        id,
        generation,
        revision,
    } = place;
    format!("sikemux-vault-entry|v1|{id}|{generation}|{revision}")
}

pub fn seal_entry(vault: &Key, place: Place, plain: &[u8]) -> Option<String> {
    seal_bound(vault, &entry_aad(place), plain)
}

pub fn open_entry(vault: &Key, place: Place, sealed: &str) -> Option<Vec<u8>> {
    open_bound(vault, &entry_aad(place), sealed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v3_hybrid_wrap_round_trips_and_serializes_pq_keys() {
        let sender_host = iroh::SecretKey::generate();
        let recipient_host = iroh::SecretKey::generate();
        let sender_secret = host_secret(&sender_host);
        let recipient_secret = host_secret(&recipient_host);
        let recipient_key = recipient_host.public().to_string();
        let sender_key = sender_host.public().to_string();

        let pq = PqKeyPair::generate().unwrap();
        let encoded = pq.encode();
        let restored = PqKeyPair::decode(&encoded).unwrap();
        assert_eq!(pq.public(), restored.public());

        let (pq_b64, sig_b64) = sign_pq_key(&recipient_host, restored.public());
        assert_eq!(pq_b64.len(), 1579);
        assert_eq!(sig_b64.len(), 86);
        let verified = verify_pq_key(&recipient_key, &pq_b64, &sig_b64).unwrap();
        assert_eq!(&verified, restored.public());
        assert!(verify_pq_key(&sender_key, &pq_b64, &sig_b64).is_none());

        let vault_key = random_key().unwrap();
        let ctx_v3 = host_wrap_context_v3("user_pq", 1, &recipient_key);
        let wrapped = wrap_from_v3(
            &vault_key,
            &sender_secret,
            &public_of(&recipient_secret),
            &verified,
            &ctx_v3,
        )
        .unwrap();
        assert!(is_v3_envelope(&wrapped));

        let v2_wrapped = wrap_from(
            &vault_key,
            &sender_secret,
            &public_of(&recipient_secret),
            &host_wrap_context("user_pq", 1, &recipient_key),
        )
        .unwrap();
        assert!(!is_v3_envelope(&v2_wrapped));

        let opened = unwrap_from_holder_v3(
            &wrapped,
            &recipient_secret,
            &restored,
            &ctx_v3,
            [sender_key.as_str()],
        );
        assert_eq!(opened, Some(vault_key));
    }
}
