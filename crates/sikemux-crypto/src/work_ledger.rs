//! ScopeEpoch AES-256-GCM sealing and unsealing for Canonical E2EE Work Ledger
//! items and append-only events.
//!
//! Uses HKDF-SHA256 to derive a domain-separated 32-byte key from a `ScopeEpoch`
//! key (or personal state KEK) so Work Ledger ciphertexts never share key material
//! with Cloud State `ObjectDek` envelopes. Every ciphertext binds its canonical AAD
//! (`sikemux-work-item|v1|...` or `sikemux-work-event|v1|...`), matching
//! `server/protocol/src/work-ledger.ts` byte-for-byte.

use std::fmt;

use aws_lc_rs::aead::{Aad, Nonce, NONCE_LEN};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use zeroize::Zeroizing;

use crate::aead::{cipher, hkdf_key, random_bytes, Key, TAG_LEN};

pub const WORK_LEDGER_ITEM_AAD_PREFIX: &str = "sikemux-work-item|v1";
pub const WORK_LEDGER_EVENT_AAD_PREFIX: &str = "sikemux-work-event|v1";
pub const WORK_LEDGER_KEY_INFO: &[u8] = b"sikemux-work-ledger|v1";

/// Maximum base64url ciphertext length accepted by `server/protocol/schema/work-ledger.json`.
pub const WORK_LEDGER_MAX_CIPHERTEXT_CHARS: usize = 262_144;

/// Maximum plaintext bytes whose AES-256-GCM ciphertext+tag base64url-encodes within
/// `WORK_LEDGER_MAX_CIPHERTEXT_CHARS` (`floor(262_144 * 3 / 4) - 16 = 196_592`).
pub const WORK_LEDGER_MAX_PLAINTEXT_BYTES: usize =
    (WORK_LEDGER_MAX_CIPHERTEXT_CHARS / 4) * 3 - TAG_LEN;

/// Domain-separated 32-byte AES-256-GCM key derived from a ScopeEpoch key.
#[derive(Clone)]
pub struct WorkLedgerKey(Zeroizing<Key>);

impl WorkLedgerKey {
    pub fn from_raw(key: Key) -> Self {
        Self(Zeroizing::new(key))
    }

    pub fn as_bytes(&self) -> &Key {
        &self.0
    }
}

impl fmt::Debug for WorkLedgerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WorkLedgerKey([REDACTED])")
    }
}

/// Sealed Work Ledger item snapshot or event payload ready for `/v1/work-ledger`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedWorkPayload {
    pub ciphertext: String,
    pub nonce: String,
    pub aad: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkLedgerCryptoError {
    InvalidSegment(&'static str),
    InvalidCounter(&'static str),
    PayloadTooLarge { bytes: usize, max: usize },
    RngFailed,
    KeyDerivationFailed,
    EncryptFailed,
    AadMismatch,
    InvalidEncoding(&'static str),
    DecryptFailed,
}

impl fmt::Display for WorkLedgerCryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSegment(label) => {
                write!(f, "invalid work ledger AAD segment: {label}")
            }
            Self::InvalidCounter(label) => {
                write!(f, "work ledger AAD {label} must be >= 1")
            }
            Self::PayloadTooLarge { bytes, max } => {
                write!(
                    f,
                    "work ledger payload ({bytes} bytes) exceeds maximum ({max} bytes)"
                )
            }
            Self::RngFailed => f.write_str("failed to generate random AES-GCM nonce"),
            Self::KeyDerivationFailed => f.write_str("failed to derive work ledger key"),
            Self::EncryptFailed => f.write_str("failed to seal work ledger payload"),
            Self::AadMismatch => {
                f.write_str("sealed work ledger AAD does not match canonical metadata")
            }
            Self::InvalidEncoding(label) => {
                write!(f, "invalid base64url encoding in work ledger {label}")
            }
            Self::DecryptFailed => {
                f.write_str("failed to decrypt or authenticate work ledger payload")
            }
        }
    }
}

impl std::error::Error for WorkLedgerCryptoError {}

fn validate_aad_segment(value: &str, label: &'static str) -> Result<(), WorkLedgerCryptoError> {
    if value.is_empty() {
        return Err(WorkLedgerCryptoError::InvalidSegment(label));
    }
    if value.bytes().any(|b| b == b'|' || b <= 0x1f || b == 0x7f) {
        return Err(WorkLedgerCryptoError::InvalidSegment(label));
    }
    Ok(())
}

/// Derives the domain-separated AES-256-GCM key for Work Ledger ciphertexts in `(scope_id, epoch)`.
pub fn derive_work_ledger_key(
    epoch_key: &Key,
    scope_id: &str,
    epoch: u32,
) -> Result<WorkLedgerKey, WorkLedgerCryptoError> {
    validate_aad_segment(scope_id, "scopeId")?;
    if epoch == 0 {
        return Err(WorkLedgerCryptoError::InvalidCounter("epoch"));
    }
    let salt = format!("{scope_id}|{epoch}");
    let derived = hkdf_key(epoch_key, salt.as_bytes(), &[WORK_LEDGER_KEY_INFO])
        .ok_or(WorkLedgerCryptoError::KeyDerivationFailed)?;
    Ok(WorkLedgerKey(derived))
}

/// Builds the canonical item AAD matching `server/protocol/src/work-ledger.ts`.
pub fn build_work_item_aad(
    scope_id: &str,
    epoch: u32,
    work_id: &str,
    version: u64,
) -> Result<String, WorkLedgerCryptoError> {
    validate_aad_segment(scope_id, "scopeId")?;
    if epoch == 0 {
        return Err(WorkLedgerCryptoError::InvalidCounter("epoch"));
    }
    validate_aad_segment(work_id, "workId")?;
    if version == 0 {
        return Err(WorkLedgerCryptoError::InvalidCounter("version"));
    }
    Ok(format!(
        "{WORK_LEDGER_ITEM_AAD_PREFIX}|{scope_id}|{epoch}|{work_id}|{version}"
    ))
}

/// Builds the canonical event AAD matching `server/protocol/src/work-ledger.ts`.
pub fn build_work_event_aad(
    scope_id: &str,
    epoch: u32,
    work_id: &str,
    event_id: &str,
) -> Result<String, WorkLedgerCryptoError> {
    validate_aad_segment(scope_id, "scopeId")?;
    if epoch == 0 {
        return Err(WorkLedgerCryptoError::InvalidCounter("epoch"));
    }
    validate_aad_segment(work_id, "workId")?;
    validate_aad_segment(event_id, "eventId")?;
    Ok(format!(
        "{WORK_LEDGER_EVENT_AAD_PREFIX}|{scope_id}|{epoch}|{work_id}|{event_id}"
    ))
}

fn seal_with_aad(
    key: &WorkLedgerKey,
    aad: String,
    plaintext: &[u8],
) -> Result<SealedWorkPayload, WorkLedgerCryptoError> {
    if plaintext.len() > WORK_LEDGER_MAX_PLAINTEXT_BYTES {
        return Err(WorkLedgerCryptoError::PayloadTooLarge {
            bytes: plaintext.len(),
            max: WORK_LEDGER_MAX_PLAINTEXT_BYTES,
        });
    }
    let nonce_bytes: [u8; NONCE_LEN] = random_bytes().ok_or(WorkLedgerCryptoError::RngFailed)?;
    let aead_key = cipher(key.as_bytes()).ok_or(WorkLedgerCryptoError::EncryptFailed)?;
    let mut buf = Vec::with_capacity(plaintext.len() + TAG_LEN);
    buf.extend_from_slice(plaintext);
    let tag = aead_key
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(aad.as_bytes()),
            &mut buf,
        )
        .map_err(|_| WorkLedgerCryptoError::EncryptFailed)?;
    buf.extend_from_slice(tag.as_ref());
    let ciphertext = URL_SAFE_NO_PAD.encode(&buf);
    if ciphertext.len() > WORK_LEDGER_MAX_CIPHERTEXT_CHARS {
        return Err(WorkLedgerCryptoError::PayloadTooLarge {
            bytes: plaintext.len(),
            max: WORK_LEDGER_MAX_PLAINTEXT_BYTES,
        });
    }
    let nonce = URL_SAFE_NO_PAD.encode(nonce_bytes);
    Ok(SealedWorkPayload {
        ciphertext,
        nonce,
        aad,
    })
}

fn open_with_expected_aad(
    key: &WorkLedgerKey,
    expected_aad: &str,
    sealed: &SealedWorkPayload,
) -> Result<Vec<u8>, WorkLedgerCryptoError> {
    if sealed.aad != expected_aad {
        return Err(WorkLedgerCryptoError::AadMismatch);
    }
    if sealed.ciphertext.len() > WORK_LEDGER_MAX_CIPHERTEXT_CHARS {
        return Err(WorkLedgerCryptoError::InvalidEncoding("ciphertext"));
    }
    let nonce_vec = URL_SAFE_NO_PAD
        .decode(sealed.nonce.as_bytes())
        .map_err(|_| WorkLedgerCryptoError::InvalidEncoding("nonce"))?;
    let nonce_bytes: [u8; NONCE_LEN] = nonce_vec
        .try_into()
        .map_err(|_| WorkLedgerCryptoError::InvalidEncoding("nonce"))?;
    let mut ciphertext_and_tag = URL_SAFE_NO_PAD
        .decode(sealed.ciphertext.as_bytes())
        .map_err(|_| WorkLedgerCryptoError::InvalidEncoding("ciphertext"))?;
    if ciphertext_and_tag.len() < TAG_LEN {
        return Err(WorkLedgerCryptoError::InvalidEncoding("ciphertext"));
    }
    let aead_key = cipher(key.as_bytes()).ok_or(WorkLedgerCryptoError::DecryptFailed)?;
    let plain = aead_key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(expected_aad.as_bytes()),
            &mut ciphertext_and_tag,
        )
        .map_err(|_| WorkLedgerCryptoError::DecryptFailed)?;
    Ok(plain.to_vec())
}

/// Seals a canonical Work Ledger item snapshot under `(scope_id, epoch, work_id, version)`.
pub fn seal_work_item(
    key: &WorkLedgerKey,
    scope_id: &str,
    epoch: u32,
    work_id: &str,
    version: u64,
    plaintext: &[u8],
) -> Result<SealedWorkPayload, WorkLedgerCryptoError> {
    let aad = build_work_item_aad(scope_id, epoch, work_id, version)?;
    seal_with_aad(key, aad, plaintext)
}

/// Opens and authenticates a canonical Work Ledger item snapshot.
pub fn open_work_item(
    key: &WorkLedgerKey,
    scope_id: &str,
    epoch: u32,
    work_id: &str,
    version: u64,
    sealed: &SealedWorkPayload,
) -> Result<Vec<u8>, WorkLedgerCryptoError> {
    let expected_aad = build_work_item_aad(scope_id, epoch, work_id, version)?;
    open_with_expected_aad(key, &expected_aad, sealed)
}

/// Seals a canonical Work Ledger append-only event under `(scope_id, epoch, work_id, event_id)`.
pub fn seal_work_event(
    key: &WorkLedgerKey,
    scope_id: &str,
    epoch: u32,
    work_id: &str,
    event_id: &str,
    plaintext: &[u8],
) -> Result<SealedWorkPayload, WorkLedgerCryptoError> {
    let aad = build_work_event_aad(scope_id, epoch, work_id, event_id)?;
    seal_with_aad(key, aad, plaintext)
}

/// Opens and authenticates a canonical Work Ledger append-only event.
pub fn open_work_event(
    key: &WorkLedgerKey,
    scope_id: &str,
    epoch: u32,
    work_id: &str,
    event_id: &str,
    sealed: &SealedWorkPayload,
) -> Result<Vec<u8>, WorkLedgerCryptoError> {
    let expected_aad = build_work_event_aad(scope_id, epoch, work_id, event_id)?;
    open_with_expected_aad(key, &expected_aad, sealed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_and_event_round_trip_and_tamper_rejection() {
        let epoch_key = [0x42u8; 32];
        let wl_key = derive_work_ledger_key(&epoch_key, "org:acme", 2).expect("derive key");
        let other_epoch_key =
            derive_work_ledger_key(&epoch_key, "org:acme", 3).expect("derive epoch 3 key");
        let other_scope_key =
            derive_work_ledger_key(&epoch_key, "org:other", 2).expect("derive other scope key");

        let plain = br#"{"title":"Ship Work OS Phase 2","summary":"Canonical E2EE ledger"}"#;
        let sealed = seal_work_item(&wl_key, "org:acme", 2, "wk_01", 1, plain).expect("seal item");
        assert_eq!(sealed.aad, "sikemux-work-item|v1|org:acme|2|wk_01|1");
        assert_eq!(sealed.nonce.len(), 16);

        let opened =
            open_work_item(&wl_key, "org:acme", 2, "wk_01", 1, &sealed).expect("open item");
        assert_eq!(opened, plain);

        // Wrong version / workId / epoch / key must fail cleanly.
        assert_eq!(
            open_work_item(&wl_key, "org:acme", 2, "wk_01", 2, &sealed),
            Err(WorkLedgerCryptoError::AadMismatch)
        );
        assert_eq!(
            open_work_item(&other_epoch_key, "org:acme", 2, "wk_01", 1, &sealed),
            Err(WorkLedgerCryptoError::DecryptFailed)
        );
        assert_eq!(
            open_work_item(&other_scope_key, "org:acme", 2, "wk_01", 1, &sealed),
            Err(WorkLedgerCryptoError::DecryptFailed)
        );

        let ev_plain = br#"{"body":"Confirmed pricing sheet"}"#;
        let sealed_ev = seal_work_event(&wl_key, "org:acme", 2, "wk_01", "ev_01", ev_plain)
            .expect("seal event");
        assert_eq!(
            sealed_ev.aad,
            "sikemux-work-event|v1|org:acme|2|wk_01|ev_01"
        );
        let opened_ev = open_work_event(&wl_key, "org:acme", 2, "wk_01", "ev_01", &sealed_ev)
            .expect("open event");
        assert_eq!(opened_ev, ev_plain);
        assert_eq!(
            open_work_event(&wl_key, "org:acme", 2, "wk_01", "ev_02", &sealed_ev),
            Err(WorkLedgerCryptoError::AadMismatch)
        );
    }

    #[test]
    fn rejects_invalid_aad_segments_and_oversized_payloads() {
        let epoch_key = [0x11u8; 32];
        assert!(derive_work_ledger_key(&epoch_key, "org:a|b", 1).is_err());
        assert!(derive_work_ledger_key(&epoch_key, "org:acme", 0).is_err());
        assert!(build_work_item_aad("org:acme", 1, "wk_1", 0).is_err());
        assert!(build_work_event_aad("org:acme", 1, "wk_1", "").is_err());

        let wl_key = derive_work_ledger_key(&epoch_key, "org:acme", 1).expect("key");
        let huge = vec![b'a'; WORK_LEDGER_MAX_PLAINTEXT_BYTES + 1];
        assert!(matches!(
            seal_work_item(&wl_key, "org:acme", 1, "wk_1", 1, &huge),
            Err(WorkLedgerCryptoError::PayloadTooLarge { .. })
        ));
    }
}
