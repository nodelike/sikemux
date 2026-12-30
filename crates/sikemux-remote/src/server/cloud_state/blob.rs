//! Cryptographic envelope helpers shared between Keybag, Brain, Archive, and Media objects:
//! ARK fingerprint, ciphertext content HMAC, deterministic object UUIDs, and chunked `AssetSeal`
//! envelopes uploaded to R2.

use aws_lc_rs::{hkdf, hmac};
use sha2::{Digest, Sha256};
use sikemux_crypto::asset::{chunk_cipher_range, chunk_count, CHUNK_PLAIN_BYTES, CHUNK_TAG_BYTES};
use sikemux_crypto::keybag::AccountRootKey;
use sikemux_crypto::object::ObjectDek;

use super::super::{CoreError, CoreResult};

const ARK_FINGERPRINT_PREFIX: &[u8] = b"sikemux-cloud-state|ark-fingerprint|v1|";
const CONTENT_HMAC_SALT: &[u8] = b"sikemux-cloud-state|content-hmac|v1";
const CONTENT_HMAC_INFO: &[u8] = b"hmac";
const ENVELOPE_MAGIC: [u8; 4] = *b"SKCS";
const ENVELOPE_VERSION: u8 = 1;
const ENVELOPE_FIXED_HEADER_LEN: usize = 4 + 1 + 4 + 8 + 2;
/// Prefix probe size sufficient to parse the fixed header plus `blob_id` via HTTP `Range: bytes=0-255`.
pub const ENVELOPE_HEADER_PROBE_BYTES: u64 = 256;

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

pub fn org_scope_id(org_id: &str) -> String {
    format!("org:{org_id}")
}

pub fn org_project_scope_id(org_id: &str, org_project_id: &str) -> String {
    format!("project:{org_id}:{org_project_id}")
}

pub fn identity_bundle_object_id(user_id: &str) -> String {
    deterministic_object_id("identity-bundle", &format!("personal:{user_id}"), user_id)
}

pub fn brain_object_id(scope_id: &str) -> String {
    deterministic_object_id("tier1-brain", scope_id, "latest")
}

pub fn project_memory_object_id(scope_id: &str) -> String {
    deterministic_object_id("org-project-memory", scope_id, "latest")
}

pub fn chat_archive_object_id(scope_id: &str, chat_id: &str) -> String {
    deterministic_object_id("tier2-archive", scope_id, chat_id)
}

pub fn media_blob_object_id(scope_id: &str, blob_id: &str) -> String {
    deterministic_object_id("tier2-media", scope_id, blob_id)
}

/// Deterministic content-addressed object UUID for an immutable Tier-2 research source blob.
pub fn source_blob_object_id(scope_id: &str, content_sha256: &str) -> String {
    deterministic_object_id("tier2-source-blob", scope_id, content_sha256)
}

/// Parsed header of a chunked `AssetSeal` envelope, allowing 1 MiB random-access HTTP range reads
/// without downloading the full ciphertext.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkedEnvelopeHeader {
    pub chunk_size: usize,
    pub plain_len: u64,
    pub blob_id: String,
    pub body_start: u64,
}

/// Parses the envelope header from a prefix slice (e.g. `Range: bytes=0-255`).
pub fn parse_chunked_envelope_header(prefix: &[u8]) -> CoreResult<ChunkedEnvelopeHeader> {
    let fixed: &[u8; ENVELOPE_FIXED_HEADER_LEN] = prefix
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
    let blob_id_slice = prefix
        .get(ENVELOPE_FIXED_HEADER_LEN..body_start)
        .ok_or_else(|| CoreError::from("cloud state envelope header exceeds payload length"))?;
    let blob_id = std::str::from_utf8(blob_id_slice)
        .map_err(|_| CoreError::from("cloud state envelope blob id is not UTF-8"))?;
    Ok(ChunkedEnvelopeHeader {
        chunk_size,
        plain_len,
        blob_id: blob_id.to_owned(),
        body_start: body_start as u64,
    })
}

/// Computes the inclusive ciphertext byte range `(envelope_start, envelope_end_inclusive)` needed
/// to decrypt plaintext bytes `[start..=end_inclusive]` via [`AssetSeal::decrypt_range`].
pub fn chunked_envelope_cipher_range(
    header: &ChunkedEnvelopeHeader,
    start: u64,
    end_inclusive: u64,
) -> CoreResult<(u64, u64)> {
    let (_, _, rel_start, rel_end) =
        chunk_cipher_range(header.plain_len, header.chunk_size, start, end_inclusive)
            .ok_or_else(|| CoreError::from("cloud state plaintext range out of bounds"))?;
    let abs_start = header
        .body_start
        .checked_add(rel_start)
        .ok_or_else(|| CoreError::from("cloud state range overflow"))?;
    let abs_end = header
        .body_start
        .checked_add(rel_end)
        .ok_or_else(|| CoreError::from("cloud state range overflow"))?;
    Ok((abs_start, abs_end))
}

/// Decrypts an arbitrary plaintext byte slice `[start..=end_inclusive]` from the corresponding
/// chunk-aligned ciphertext slice fetched via HTTP `Range` using `AssetSeal::decrypt_range`.
pub fn open_chunked_envelope_range(
    dek: &ObjectDek,
    scope_id: &str,
    object_id: &str,
    header: &ChunkedEnvelopeHeader,
    start: u64,
    end_inclusive: u64,
    cipher_slice: &[u8],
) -> CoreResult<Vec<u8>> {
    let seal = dek
        .blob(scope_id, object_id, &header.blob_id)
        .ok_or_else(|| CoreError::from("could not derive AssetSeal for range decryption"))?;
    seal.decrypt_range(
        header.plain_len,
        header.chunk_size,
        start,
        end_inclusive,
        cipher_slice,
    )
    .ok_or_else(|| CoreError::from("cloud state chunk range authentication failed"))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_envelope_1mib_random_access_range_decrypt() {
        let dek = ObjectDek::generate().expect("generate dek");
        let scope_id = "org:acme";
        let object_id = source_blob_object_id(scope_id, "deadbeef");

        // > 2.2 MiB plaintext spans 3 x 1 MiB AssetSeal chunks.
        let plain_len = 2 * CHUNK_PLAIN_BYTES + 220_000;
        let plaintext: Vec<u8> = (0..plain_len)
            .map(|i| ((i.wrapping_mul(31) ^ (i >> 7)) & 0xff) as u8)
            .collect();

        let (envelope, _hmac) =
            seal_chunked_envelope(&dek, scope_id, &object_id, &plaintext).expect("seal");

        let probe_end = (ENVELOPE_HEADER_PROBE_BYTES as usize).min(envelope.len());
        let header = parse_chunked_envelope_header(&envelope[..probe_end]).expect("parse header");
        assert_eq!(header.chunk_size, CHUNK_PLAIN_BYTES);
        assert_eq!(header.plain_len, plain_len as u64);

        // 1. Single-chunk slice inside middle chunk (chunk 1 only, ~1 MiB fetched, not full 2.2 MiB).
        let s1 = (CHUNK_PLAIN_BYTES + 4096) as u64;
        let e1 = (CHUNK_PLAIN_BYTES + 12_345) as u64;
        let (c_start, c_end) = chunked_envelope_cipher_range(&header, s1, e1).expect("range 1");
        assert_eq!(
            (c_end - c_start + 1) as usize,
            CHUNK_PLAIN_BYTES + CHUNK_TAG_BYTES
        );
        let got1 = open_chunked_envelope_range(
            &dek,
            scope_id,
            &object_id,
            &header,
            s1,
            e1,
            &envelope[c_start as usize..=c_end as usize],
        )
        .expect("decrypt middle chunk slice");
        assert_eq!(got1, &plaintext[s1 as usize..=e1 as usize]);

        // 2. Cross-chunk boundary slice straddling chunk 0 -> chunk 1.
        let s2 = (CHUNK_PLAIN_BYTES - 512) as u64;
        let e2 = (CHUNK_PLAIN_BYTES + 1024) as u64;
        let (c_start2, c_end2) = chunked_envelope_cipher_range(&header, s2, e2).expect("range 2");
        let got2 = open_chunked_envelope_range(
            &dek,
            scope_id,
            &object_id,
            &header,
            s2,
            e2,
            &envelope[c_start2 as usize..=c_end2 as usize],
        )
        .expect("decrypt cross-chunk slice");
        assert_eq!(got2, &plaintext[s2 as usize..=e2 as usize]);

        // 3. Final tail slice inside chunk 2 (final chunk flag checked via AAD).
        let s3 = (plain_len - 4096) as u64;
        let e3 = (plain_len - 1) as u64;
        let (c_start3, c_end3) = chunked_envelope_cipher_range(&header, s3, e3).expect("range 3");
        let got3 = open_chunked_envelope_range(
            &dek,
            scope_id,
            &object_id,
            &header,
            s3,
            e3,
            &envelope[c_start3 as usize..=c_end3 as usize],
        )
        .expect("decrypt tail slice");
        assert_eq!(got3, &plaintext[s3 as usize..=e3 as usize]);

        // 4. Tampered ciphertext byte must fail GCM authentication.
        let mut tampered = envelope[c_start as usize..=c_end as usize].to_vec();
        tampered[100] ^= 0xff;
        assert!(open_chunked_envelope_range(
            &dek, scope_id, &object_id, &header, s1, e1, &tampered
        )
        .is_err());

        // 5. Wrong scope AAD must fail authentication.
        assert!(open_chunked_envelope_range(
            &dek,
            "org:other",
            &object_id,
            &header,
            s1,
            e1,
            &envelope[c_start as usize..=c_end as usize],
        )
        .is_err());
    }

    #[test]
    fn shared_golden_vector_cloud_state_envelope() {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine;

        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../server/protocol/vectors/cloud-state.json"
        ));
        let vec: serde_json::Value =
            serde_json::from_str(raw).expect("parse shared cloud-state.json");

        let root_bytes: [u8; 32] = URL_SAFE_NO_PAD
            .decode(vec["rootKey"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let ark = AccountRootKey::from_bytes(root_bytes);
        assert_eq!(
            ark_fingerprint_hex(&ark),
            vec["arkFingerprintHex"].as_str().unwrap()
        );

        let ce = &vec["chunkedEnvelope"];
        let dek_bytes: [u8; 32] = URL_SAFE_NO_PAD
            .decode(ce["dek"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let dek = ObjectDek::from_bytes(dek_bytes);
        let scope_id = ce["scopeId"].as_str().unwrap();
        let object_id = ce["objectId"].as_str().unwrap();
        let blob_id = ce["blobId"].as_str().unwrap();
        let chunk_size = ce["chunkSize"].as_u64().unwrap() as usize;
        let expected_plain = URL_SAFE_NO_PAD
            .decode(ce["plain"].as_str().unwrap())
            .unwrap();
        let envelope = URL_SAFE_NO_PAD
            .decode(ce["envelope"].as_str().unwrap())
            .unwrap();
        let expected_hmac = ce["contentHmacHex"].as_str().unwrap();

        let header = parse_chunked_envelope_header(&envelope).expect("parse SKCS header");
        assert_eq!(header.chunk_size, chunk_size);
        assert_eq!(header.plain_len, expected_plain.len() as u64);
        assert_eq!(header.blob_id, blob_id);

        assert_eq!(
            compute_content_hmac(&dek, &envelope).expect("compute hmac"),
            expected_hmac
        );
        verify_content_hmac(&dek, &envelope, expected_hmac).expect("verify hmac");

        let opened =
            open_chunked_envelope(&dek, scope_id, object_id, &envelope, Some(expected_hmac))
                .expect("open shared SKCS envelope");
        assert_eq!(opened, expected_plain);

        // Raw AssetSeal chunks content HMAC parity.
        let mut raw_chunks = Vec::new();
        for chunk_b64 in vec["assetSeal"]["chunks"].as_array().unwrap() {
            raw_chunks
                .extend_from_slice(&URL_SAFE_NO_PAD.decode(chunk_b64.as_str().unwrap()).unwrap());
        }
        assert_eq!(
            compute_content_hmac(&dek, &raw_chunks).expect("raw chunks hmac"),
            vec["assetSeal"]["rawCiphertextContentHmacHex"]
                .as_str()
                .unwrap()
        );

        // Negative: bad HMAC, wrong scope, tampered version, truncated envelope.
        assert!(
            open_chunked_envelope(&dek, scope_id, object_id, &envelope, Some(&"0".repeat(64)),)
                .is_err()
        );
        assert!(open_chunked_envelope(&dek, "org_other", object_id, &envelope, None).is_err());
        let mut bad_ver = envelope.clone();
        bad_ver[4] = 2;
        assert!(open_chunked_envelope(&dek, scope_id, object_id, &bad_ver, None).is_err());
        assert!(open_chunked_envelope(&dek, scope_id, object_id, &envelope[..10], None).is_err());
    }
}
