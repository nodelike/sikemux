//! A large file sealed in chunks, so any part of it opens without the rest.

use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use aws_lc_rs::hkdf;

use crate::aead::KEY_LEN;

pub const CHUNK_PLAIN_BYTES: usize = 1024 * 1024;
pub const CHUNK_TAG_BYTES: usize = 16;
const NONCE_PREFIX_LEN: usize = 4;

struct AssetKeyLen;

impl hkdf::KeyType for AssetKeyLen {
    fn len(&self) -> usize {
        KEY_LEN + NONCE_PREFIX_LEN
    }
}

pub fn chunk_count(plain_size: u64, chunk_size: usize) -> u64 {
    assert!(chunk_size > 0);
    if plain_size == 0 {
        1
    } else {
        plain_size.div_ceil(chunk_size as u64)
    }
}

pub fn chunked_cipher_size(plain_size: u64, chunk_size: usize) -> u64 {
    let chunks = chunk_count(plain_size, chunk_size);
    plain_size + chunks * (CHUNK_TAG_BYTES as u64)
}

pub fn chunk_cipher_range(
    plain_size: u64,
    chunk_size: usize,
    start: u64,
    end: u64,
) -> Option<(u64, u64, u64, u64)> {
    if plain_size == 0 || start > end || end >= plain_size || chunk_size == 0 {
        return None;
    }
    let chunk_u64 = chunk_size as u64;
    let cipher_chunk = chunk_u64 + CHUNK_TAG_BYTES as u64;
    let total_chunks = chunk_count(plain_size, chunk_size);
    let total_cipher = chunked_cipher_size(plain_size, chunk_size);
    let first_chunk = start / chunk_u64;
    let last_chunk = end / chunk_u64;
    let cipher_start = first_chunk * cipher_chunk;
    let cipher_end = if last_chunk + 1 == total_chunks {
        total_cipher - 1
    } else {
        (last_chunk + 1) * cipher_chunk - 1
    };
    Some((first_chunk, last_chunk, cipher_start, cipher_end))
}

/// Deterministic per-asset AES-256-GCM key and nonce prefix derived via HKDF-SHA256 from the
/// link key, so any 1 MiB chunk can be encrypted or randomly decrypted independently.
pub struct AssetSeal {
    share: String,
    asset_id: String,
    key: LessSafeKey,
    nonce_prefix: [u8; NONCE_PREFIX_LEN],
}

impl AssetSeal {
    pub fn derive(share: &str, key_bytes: &[u8], asset_id: &str) -> Option<Self> {
        if key_bytes.len() != KEY_LEN {
            return None;
        }
        let salt = hkdf::Salt::new(
            hkdf::HKDF_SHA256,
            format!("sikemux-share-asset|v2|{share}").as_bytes(),
        );
        let prk = salt.extract(key_bytes);
        let info = [asset_id.as_bytes()];
        let okm = prk.expand(&info, AssetKeyLen).ok()?;
        let mut derived = [0u8; KEY_LEN + NONCE_PREFIX_LEN];
        okm.fill(&mut derived).ok()?;
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &derived[..KEY_LEN]).ok()?);
        let mut nonce_prefix = [0u8; NONCE_PREFIX_LEN];
        nonce_prefix.copy_from_slice(&derived[KEY_LEN..]);
        Some(Self {
            share: share.to_owned(),
            asset_id: asset_id.to_owned(),
            key,
            nonce_prefix,
        })
    }

    fn nonce(&self, chunk_index: u64) -> Nonce {
        let mut nonce = [0u8; NONCE_LEN];
        nonce[..NONCE_PREFIX_LEN].copy_from_slice(&self.nonce_prefix);
        nonce[NONCE_PREFIX_LEN..].copy_from_slice(&chunk_index.to_be_bytes());
        Nonce::assume_unique_for_key(nonce)
    }

    fn aad(&self, chunk_index: u64, is_final: bool) -> Vec<u8> {
        format!(
            "sikemux-share-chunk|v2|{}|{}|{}|{}",
            self.share,
            self.asset_id,
            chunk_index,
            u8::from(is_final)
        )
        .into_bytes()
    }

    pub fn encrypt_chunk(&self, chunk_index: u64, is_final: bool, plain: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(plain.len() + CHUNK_TAG_BYTES);
        out.extend_from_slice(plain);
        self.key
            .seal_in_place_append_tag(
                self.nonce(chunk_index),
                Aad::from(self.aad(chunk_index, is_final)),
                &mut out,
            )
            .ok()?;
        Some(out)
    }

    pub fn decrypt_chunk(
        &self,
        chunk_index: u64,
        is_final: bool,
        cipher: &[u8],
    ) -> Option<Vec<u8>> {
        if cipher.len() < CHUNK_TAG_BYTES {
            return None;
        }
        let mut buf = cipher.to_vec();
        let plain = self
            .key
            .open_in_place(
                self.nonce(chunk_index),
                Aad::from(self.aad(chunk_index, is_final)),
                &mut buf,
            )
            .ok()?;
        Some(plain.to_vec())
    }

    pub fn decrypt_range(
        &self,
        plain_size: u64,
        chunk_size: usize,
        start: u64,
        end: u64,
        cipher_slice: &[u8],
    ) -> Option<Vec<u8>> {
        let (first_chunk, last_chunk, cipher_start, cipher_end) =
            chunk_cipher_range(plain_size, chunk_size, start, end)?;
        let expected_len = (cipher_end - cipher_start + 1) as usize;
        if cipher_slice.len() != expected_len {
            return None;
        }
        let total_chunks = chunk_count(plain_size, chunk_size);
        let cipher_chunk_bytes = chunk_size + CHUNK_TAG_BYTES;
        let mut assembled = Vec::with_capacity((end - start + 1) as usize);
        let mut offset = 0usize;
        for chunk_index in first_chunk..=last_chunk {
            let is_final = chunk_index + 1 == total_chunks;
            let len = if is_final {
                cipher_slice.len() - offset
            } else {
                cipher_chunk_bytes
            };
            let plain_chunk = self.decrypt_chunk(
                chunk_index,
                is_final,
                cipher_slice.get(offset..offset + len)?,
            )?;
            offset += len;
            let chunk_plain_start = chunk_index * chunk_size as u64;
            let slice_start = start.saturating_sub(chunk_plain_start) as usize;
            let slice_end = ((end + 1) - chunk_plain_start).min(plain_chunk.len() as u64) as usize;
            assembled.extend_from_slice(plain_chunk.get(slice_start..slice_end)?);
        }
        Some(assembled)
    }
}
