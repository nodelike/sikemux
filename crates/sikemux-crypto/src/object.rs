//! Each object's own key. Deleting its wrapped copy leaves the object unreadable wherever a copy
//! of the ciphertext is left, backups included.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;

use crate::aead::{
    cipher, open_bound, open_bytes, random_bytes, seal_bytes, seal_with_nonce, Key, NONCE_LEN,
};
use crate::asset::AssetSeal;
use crate::epoch::EpochKey;
use crate::identity::PersonalStateKek;
use crate::secret::{context, secret_key};

const WRAP_LABEL: &str = "sikemux-cloud-dek|v1";
const BODY_LABEL: &str = "sikemux-cloud-object|v1";
const BLOB_ID_LEN: usize = 16;

secret_key!(
    /// One object's key.
    ObjectDek
);

/// Where an object lives. A personal object's epoch is its account root key's generation.
#[derive(Clone, Copy)]
pub struct ObjectPlace<'a> {
    pub object_id: &'a str,
    pub scope_id: &'a str,
    pub epoch: u32,
}

impl ObjectPlace<'_> {
    fn context(&self) -> Option<String> {
        let epoch = self.epoch.to_string();
        context(WRAP_LABEL, &[self.object_id, self.scope_id, &epoch])
    }
}

/// A key that may seal object keys.
pub trait SealsObjects {
    fn key(&self) -> &Key;
}

impl SealsObjects for EpochKey {
    fn key(&self) -> &Key {
        self.as_bytes()
    }
}

impl SealsObjects for PersonalStateKek {
    fn key(&self) -> &Key {
        self.as_bytes()
    }
}

impl ObjectDek {
    pub fn wrap(&self, under: &impl SealsObjects, place: ObjectPlace) -> Option<String> {
        self.wrap_with(under, place, random_bytes()?)
    }

    pub(crate) fn wrap_with(
        &self,
        under: &impl SealsObjects,
        place: ObjectPlace,
        nonce: [u8; NONCE_LEN],
    ) -> Option<String> {
        let context = place.context()?;
        let key = cipher(under.key())?;
        let sealed = seal_with_nonce(&key, nonce, context.as_bytes(), self.as_bytes())?;
        Some(URL_SAFE_NO_PAD.encode(sealed))
    }

    pub fn unwrap(under: &impl SealsObjects, place: ObjectPlace, wrapped: &str) -> Option<Self> {
        Self::from_plain(open_bound(under.key(), &place.context()?, wrapped)?)
    }

    /// Seals a body small enough to hold in one piece. `revision` stops the server from handing
    /// back an older one.
    pub fn seal(&self, object_id: &str, revision: u64, plain: &[u8]) -> Option<Vec<u8>> {
        seal_bytes(self.as_bytes(), &body_context(object_id, revision)?, plain)
    }

    pub fn open(&self, object_id: &str, revision: u64, sealed: &[u8]) -> Option<Vec<u8>> {
        open_bytes(self.as_bytes(), &body_context(object_id, revision)?, sealed)
    }

    /// Seals one large file of the object in chunks, under an id made for this once. Chunk nonces
    /// come from the id, so writing the file again takes a new one.
    pub fn new_blob(&self, scope_id: &str, object_id: &str) -> Option<(String, AssetSeal)> {
        let blob_id = URL_SAFE_NO_PAD.encode(random_bytes::<BLOB_ID_LEN>()?);
        let seal = self.blob(scope_id, object_id, &blob_id)?;
        Some((blob_id, seal))
    }

    /// Reads a file that [`new_blob`](Self::new_blob) named `blob_id`.
    pub fn blob(&self, scope_id: &str, object_id: &str, blob_id: &str) -> Option<AssetSeal> {
        let scope = context("cloud", &[scope_id])?;
        let asset = context("object", &[object_id, blob_id])?;
        AssetSeal::derive(&scope, self.as_bytes(), &asset)
    }
}

fn body_context(object_id: &str, revision: u64) -> Option<String> {
    context(BODY_LABEL, &[object_id, &revision.to_string()])
}
