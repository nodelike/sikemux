//! Sealing a share's frames with the key its link holds, so the accounts
//! server that carries them cannot read them.

use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::{digest, hmac};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;

#[cfg(test)]
pub use sikemux_crypto::asset::{chunk_cipher_range, CHUNK_TAG_BYTES};
pub use sikemux_crypto::asset::{chunk_count, chunked_cipher_size, AssetSeal, CHUNK_PLAIN_BYTES};
pub use sikemux_crypto::KEY_LEN;

/// `n` random bytes in unpadded base64url.
pub fn random_text(n: usize) -> Option<String> {
    let mut bytes = vec![0; n];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(URL_SAFE_NO_PAD.encode(bytes))
}

pub struct Seal {
    share: String,
    key_bytes: [u8; KEY_LEN],
    key: LessSafeKey,
    /// Binds every frame to its share, so one cannot be passed off as another's.
    aad: Vec<u8>,
    viewer_check: String,
}

impl Seal {
    /// `key` is the link's key in unpadded base64url.
    pub fn new(share: &str, key: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(key).ok()?;
        let key_bytes: [u8; KEY_LEN] = bytes.try_into().ok()?;
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key_bytes).ok()?);
        let proof = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, &key_bytes),
            format!("sikemux-share-viewer|v1|{share}").as_bytes(),
        );
        Some(Self {
            share: share.to_owned(),
            key_bytes,
            key,
            aad: format!("sikemux-share|v1|{share}").into_bytes(),
            viewer_check: hex::encode(digest::digest(&digest::SHA256, proof.as_ref())),
        })
    }

    pub fn asset(&self, asset_id: &str) -> Option<AssetSeal> {
        AssetSeal::derive(&self.share, &self.key_bytes, asset_id)
    }

    /// What lets the server check that a viewer holds the share's link,
    /// without the server learning what the link holds.
    pub fn viewer_check(&self) -> &str {
        &self.viewer_check
    }

    /// A random nonce, then the ciphertext and its tag, in unpadded base64url.
    pub fn seal(&self, plain: &[u8]) -> Option<String> {
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce).ok()?;
        let mut sealed = plain.to_vec();
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(&self.aad),
                &mut sealed,
            )
            .ok()?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&sealed);
        Some(URL_SAFE_NO_PAD.encode(out))
    }

    pub fn open(&self, sealed: &str) -> Option<Vec<u8>> {
        let bytes = URL_SAFE_NO_PAD.decode(sealed).ok()?;
        if bytes.len() < NONCE_LEN {
            return None;
        }
        let (nonce, rest) = bytes.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
        let mut rest = rest.to_vec();
        let plain = self
            .key
            .open_in_place(nonce, Aad::from(&self.aad), &mut rest)
            .ok()?;
        Some(plain.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;

    use super::{
        chunk_cipher_range, chunk_count, chunked_cipher_size, Seal, CHUNK_PLAIN_BYTES,
        CHUNK_TAG_BYTES,
    };

    #[test]
    fn the_viewer_check_matches_the_shared_vector() {
        let vector: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../server/protocol/vectors/share-viewer.json"
        ))
        .unwrap();
        let seal = Seal::new(
            vector["share"].as_str().unwrap(),
            vector["linkKey"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(seal.viewer_check(), vector["check"].as_str().unwrap());
    }

    #[test]
    fn chunked_aead_matches_shared_vector_and_random_ranges() {
        let vector: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../server/protocol/vectors/share-chunked.json"
        ))
        .unwrap();
        let share = vector["share"].as_str().unwrap();
        let link_key = vector["linkKey"].as_str().unwrap();
        let asset_id = vector["assetId"].as_str().unwrap();
        let chunk_size = vector["chunkSize"].as_u64().unwrap() as usize;
        let plain = URL_SAFE_NO_PAD
            .decode(vector["plainBase64Url"].as_str().unwrap())
            .unwrap();
        let expected_cipher = URL_SAFE_NO_PAD
            .decode(vector["cipherBase64Url"].as_str().unwrap())
            .unwrap();

        let seal = Seal::new(share, link_key).unwrap();
        let asset = seal.asset(asset_id).unwrap();
        let total_chunks = chunk_count(plain.len() as u64, chunk_size);
        let mut cipher = Vec::new();
        for idx in 0..total_chunks {
            let start = (idx as usize) * chunk_size;
            let end = (start + chunk_size).min(plain.len());
            let chunk = asset
                .encrypt_chunk(idx, idx + 1 == total_chunks, &plain[start..end])
                .unwrap();
            cipher.extend_from_slice(&chunk);
        }
        assert_eq!(cipher, expected_cipher);
        assert_eq!(
            cipher.len() as u64,
            chunked_cipher_size(plain.len() as u64, chunk_size)
        );

        for (start, end) in [(0u64, 0u64), (5, 22), (16, 39), (32, 39), (0, 39)] {
            let (_, _, cs, ce) =
                chunk_cipher_range(plain.len() as u64, chunk_size, start, end).unwrap();
            let got = asset
                .decrypt_range(
                    plain.len() as u64,
                    chunk_size,
                    start,
                    end,
                    &cipher[cs as usize..=ce as usize],
                )
                .unwrap();
            assert_eq!(got, &plain[start as usize..=end as usize]);
        }
    }

    #[test]
    fn chunked_aead_1mib_random_offset_roundtrip_and_tamper_rejection() {
        let share = "q3Jx0vT9bW2kLmN8pQrS1A";
        let link_key = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
        let seal = Seal::new(share, link_key).unwrap();
        let asset = seal.asset("a0").unwrap();

        let plain_len = 2 * CHUNK_PLAIN_BYTES + 123_457;
        let plain: Vec<u8> = (0..plain_len)
            .map(|i| ((i * 31 + (i >> 8)) & 0xff) as u8)
            .collect();
        let total_chunks = chunk_count(plain.len() as u64, CHUNK_PLAIN_BYTES);
        assert_eq!(total_chunks, 3);

        let mut cipher =
            Vec::with_capacity(chunked_cipher_size(plain.len() as u64, CHUNK_PLAIN_BYTES) as usize);
        for idx in 0..total_chunks {
            let start = (idx as usize) * CHUNK_PLAIN_BYTES;
            let end = (start + CHUNK_PLAIN_BYTES).min(plain.len());
            let enc = asset
                .encrypt_chunk(idx, idx + 1 == total_chunks, &plain[start..end])
                .unwrap();
            cipher.extend_from_slice(&enc);
        }

        let ranges = [
            (0u64, 65_535u64),
            (CHUNK_PLAIN_BYTES as u64 - 17, CHUNK_PLAIN_BYTES as u64 + 42),
            (
                (2 * CHUNK_PLAIN_BYTES) as u64 - 10,
                (plain.len() - 1) as u64,
            ),
            ((plain.len() - 1) as u64, (plain.len() - 1) as u64),
        ];
        for (start, end) in ranges {
            let (_, _, cs, ce) =
                chunk_cipher_range(plain.len() as u64, CHUNK_PLAIN_BYTES, start, end).unwrap();
            let got = asset
                .decrypt_range(
                    plain.len() as u64,
                    CHUNK_PLAIN_BYTES,
                    start,
                    end,
                    &cipher[cs as usize..=ce as usize],
                )
                .unwrap();
            assert_eq!(got, &plain[start as usize..=end as usize]);
        }

        let empty_cipher = asset.encrypt_chunk(0, true, &[]).unwrap();
        assert_eq!(empty_cipher.len(), CHUNK_TAG_BYTES);
        assert_eq!(
            asset.decrypt_chunk(0, true, &empty_cipher).unwrap(),
            Vec::<u8>::new()
        );

        let chunk0 = &cipher[..CHUNK_PLAIN_BYTES + CHUNK_TAG_BYTES];
        assert!(asset.decrypt_chunk(1, false, chunk0).is_none());
        assert!(asset.decrypt_chunk(0, true, chunk0).is_none());
        assert!(seal
            .asset("a1")
            .unwrap()
            .decrypt_chunk(0, false, chunk0)
            .is_none());
        let mut tampered = chunk0.to_vec();
        tampered[42] ^= 0x01;
        assert!(asset.decrypt_chunk(0, false, &tampered).is_none());
    }
}
