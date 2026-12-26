//! Cryptographic envelope helpers shared between Keybag, Brain, Archive, and Media objects:
//! ARK fingerprint, ciphertext content HMAC, deterministic object UUIDs, and chunked `AssetSeal`
//! envelopes uploaded to R2.

use aws_lc_rs::{hkdf, hmac};
use sha2::{Digest, Sha256};
use sikemux_crypto::asset::{chunk_count, CHUNK_PLAIN_BYTES, CHUNK_TAG_BYTES};
use sikemux_crypto::keybag::AccountRootKey;
use sikemux_crypto::object::ObjectDek;

use super::super::{CoreError, CoreResult};

const ARK_FINGERPRINT_PREFIX: &[u8] = b"sikemux-cloud-state|ark-fingerprint|v1|";
const CONTENT_HMAC_SALT: &[u8] = b"sikemux-cloud-state|content-hmac|v1";
const CONTENT_HMAC_INFO: &[u8] = b"hmac";
const ENVELOPE_MAGIC: [u8; 4] = *b"SKCS";
const ENVELOPE_VERSION: u8 = 1;
const ENVELOPE_FIXED_HEADER_LEN: usize = 4 + 1 + 4 + 8 + 2;

/// 64-char lowercase hex SHA-256 fingerprint matching `server/protocol/src/cloud-state-crypto.ts`.
pub fn ark_fingerprint_hex(ark: &AccountRootKey) -> String {
    let mut hasher = Sha256::new();
    hasher.update(ARK_FINGERPRINT_PREFIX);
    hasher.update(ark.as_bytes());
    hex::encode(hasher.finalize())
}

/// 64-char lowercase hex HMAC-SHA256 over the full uploaded ciphertext envelope, keyed via
/// HKDF-SHA256 from `dek`, matching `server/protocol/src/cloud-state-crypto.ts`.
pub fn compute_content_hmac(dek: &ObjectDek, ciphertext: &[u8]) -> CoreResult<String> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, CONTENT_HMAC_SALT);
    let prk = salt.extract(dek.as_bytes());
    let info = [CONTENT_HMAC_INFO];
    let okm = prk
        .expand(&info, hkdf::HKDF_SHA256)
        .map_err(|_| CoreError::from("could not derive cloud state content HMAC key"))?;
    let mut hmac_key_bytes = [0u8; 32];
    okm.fill(&mut hmac_key_bytes)
        .map_err(|_| CoreError::from("could not fill cloud state content HMAC key"))?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, &hmac_key_bytes);
    let tag = hmac::sign(&key, ciphertext);
    Ok(hex::encode(tag.as_ref()))
}

pub fn verify_content_hmac(
    dek: &ObjectDek,
    ciphertext: &[u8],
    expected_hex: &str,
) -> CoreResult<()> {
    let actual = compute_content_hmac(dek, ciphertext)?;
    let actual_bytes = actual.as_bytes();
    let expected_bytes = expected_hex.as_bytes();
    if actual_bytes.len() != expected_bytes.len() {
        return Err(CoreError::from("cloud state object content HMAC mismatch"));
    }
    let mut diff = 0u8;
    for (a, b) in actual_bytes.iter().zip(expected_bytes.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return Err(CoreError::from("cloud state object content HMAC mismatch"));
    }
    Ok(())
}

/// Deterministically derives a lowercase RFC 4122 UUID v5-shaped ID for well-known cloud objects
/// (identity bundle, Tier-1 brain, chat archive, or media blob) without leaking names to the server.
pub fn deterministic_object_id(domain: &str, scope_id: &str, logical_key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sikemux-cloud-object-id|v1|");
    hasher.update(domain.as_bytes());
    hasher.update(b"|");
    hasher.update(scope_id.as_bytes());
    hasher.update(b"|");
    hasher.update(logical_key.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    if let Some(prefix) = digest.get(..16) {
        bytes.copy_from_slice(prefix);
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).hyphenated().to_string()
}

pub fn identity_bundle_object_id(user_id: &str) -> String {
    deterministic_object_id("identity-bundle", &format!("personal:{user_id}"), user_id)
}

pub fn brain_object_id(scope_id: &str) -> String {
    deterministic_object_id("tier1-brain", scope_id, "latest")
}

pub fn chat_archive_object_id(scope_id: &str, chat_id: &str) -> String {
    deterministic_object_id("tier2-archive", scope_id, chat_id)
}

pub fn media_blob_object_id(scope_id: &str, blob_id: &str) -> String {
    deterministic_object_id("tier2-media", scope_id, blob_id)
}

/// Seals `plaintext` into a self-describing chunked `AssetSeal` envelope bound to
/// `(scope_id, object_id)` and returns `(envelope_bytes, content_hmac_hex)`.
pub fn seal_chunked_envelope(
    dek: &ObjectDek,
    scope_id: &str,
    object_id: &str,
    plaintext: &[u8],
) -> CoreResult<(Vec<u8>, String)> {
    seal_chunked_envelope_with_chunk_size(dek, scope_id, object_id, plaintext, CHUNK_PLAIN_BYTES)
}

pub fn seal_chunked_envelope_with_chunk_size(
    dek: &ObjectDek,
    scope_id: &str,
    object_id: &str,
    plaintext: &[u8],
    chunk_size: usize,
) -> CoreResult<(Vec<u8>, String)> {
    if chunk_size == 0 || chunk_size > u32::MAX as usize {
        return Err(CoreError::from("invalid cloud state chunk size"));
    }
    let (blob_id, seal) = dek
        .new_blob(scope_id, object_id)
        .ok_or_else(|| CoreError::from("could not derive AssetSeal for cloud state object"))?;
    let blob_id_bytes = blob_id.as_bytes();
    let blob_id_len: u16 = blob_id_bytes
        .len()
        .try_into()
        .map_err(|_| CoreError::from("cloud state blob id too long"))?;

    let plain_len = plaintext.len() as u64;
    let total_chunks = chunk_count(plain_len, chunk_size);
    let cipher_capacity = ENVELOPE_FIXED_HEADER_LEN
        + blob_id_bytes.len()
        + plaintext.len()
        + (total_chunks as usize).saturating_mul(CHUNK_TAG_BYTES);
    let mut out = Vec::with_capacity(cipher_capacity);
    out.extend_from_slice(&ENVELOPE_MAGIC);
    out.push(ENVELOPE_VERSION);
    out.extend_from_slice(&(chunk_size as u32).to_be_bytes());
    out.extend_from_slice(&plain_len.to_be_bytes());
    out.extend_from_slice(&blob_id_len.to_be_bytes());
    out.extend_from_slice(blob_id_bytes);

    if total_chunks > 0 {
        for (idx, chunk) in plaintext.chunks(chunk_size).enumerate() {
            let chunk_index = idx as u64;
            let is_final = chunk_index + 1 == total_chunks;
            let encrypted = seal
                .encrypt_chunk(chunk_index, is_final, chunk)
                .ok_or_else(|| CoreError::from("could not encrypt cloud state chunk"))?;
            out.extend_from_slice(&encrypted);
        }
    }

    let content_hmac = compute_content_hmac(dek, &out)?;
    Ok((out, content_hmac))
}

/// Verifies `expected_hmac` (when provided) and decrypts a chunked `AssetSeal` envelope bound to
/// `(scope_id, object_id)`.
pub fn open_chunked_envelope(
    dek: &ObjectDek,
    scope_id: &str,
    object_id: &str,
    envelope: &[u8],
    expected_hmac: Option<&str>,
) -> CoreResult<Vec<u8>> {
    if let Some(expected) = expected_hmac {
        verify_content_hmac(dek, envelope, expected)?;
    }
    let fixed: &[u8; ENVELOPE_FIXED_HEADER_LEN] = envelope
        .get(..ENVELOPE_FIXED_HEADER_LEN)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| CoreError::from("cloud state envelope is truncated"))?;
    let [m0, m1, m2, m3, version, c0, c1, c2, c3, p0, p1, p2, p3, p4, p5, p6, p7, b0, b1] = *fixed;
    if [m0, m1, m2, m3] != ENVELOPE_MAGIC {
        return Err(CoreError::from("cloud state envelope has invalid magic"));
    }
    if version != ENVELOPE_VERSION {
        return Err(CoreError::from("unsupported cloud state envelope version"));
    }
    let chunk_size = u32::from_be_bytes([c0, c1, c2, c3]) as usize;
    if chunk_size == 0 {
        return Err(CoreError::from("cloud state envelope has zero chunk size"));
    }
    let plain_len = u64::from_be_bytes([p0, p1, p2, p3, p4, p5, p6, p7]);
    let blob_id_len = u16::from_be_bytes([b0, b1]) as usize;
    let body_start = ENVELOPE_FIXED_HEADER_LEN + blob_id_len;
    let blob_id_slice = envelope
        .get(ENVELOPE_FIXED_HEADER_LEN..body_start)
        .ok_or_else(|| CoreError::from("cloud state envelope header exceeds payload length"))?;
    let blob_id = std::str::from_utf8(blob_id_slice)
        .map_err(|_| CoreError::from("cloud state envelope blob id is not UTF-8"))?;
    let seal = dek
        .blob(scope_id, object_id, blob_id)
        .ok_or_else(|| CoreError::from("could not derive AssetSeal for decryption"))?;

    let ciphertext = envelope
        .get(body_start..)
        .ok_or_else(|| CoreError::from("cloud state envelope header exceeds payload length"))?;
    let total_chunks = chunk_count(plain_len, chunk_size);
    let expected_cipher_len = plain_len
        .checked_add(total_chunks.saturating_mul(CHUNK_TAG_BYTES as u64))
        .ok_or_else(|| CoreError::from("cloud state envelope size overflow"))?;
    if ciphertext.len() as u64 != expected_cipher_len {
        return Err(CoreError::from(
            "cloud state envelope ciphertext length does not match header",
        ));
    }

    let plain_cap: usize = plain_len
        .try_into()
        .map_err(|_| CoreError::from("cloud state plaintext exceeds memory bounds"))?;
    let mut plain = Vec::with_capacity(plain_cap);
    let mut offset = 0usize;
    for chunk_index in 0..total_chunks {
        let is_final = chunk_index + 1 == total_chunks;
        let remaining_plain = plain_cap.saturating_sub(plain.len());
        let this_plain_len = remaining_plain.min(chunk_size);
        let this_cipher_len = this_plain_len + CHUNK_TAG_BYTES;
        let slice = ciphertext
            .get(offset..offset + this_cipher_len)
            .ok_or_else(|| CoreError::from("cloud state chunk out of bounds"))?;
        let decrypted = seal
            .decrypt_chunk(chunk_index, is_final, slice)
            .ok_or_else(|| CoreError::from("cloud state chunk authentication failed"))?;
        plain.extend_from_slice(&decrypted);
        offset += this_cipher_len;
    }
    Ok(plain)
}
