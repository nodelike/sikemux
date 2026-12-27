//! Fixed inputs and what they seal to, which the web client checks its own sealing against. A new
//! file is written with SIKEMUX_WRITE_CLOUD_VECTORS=1.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};

use crate::aead::{hkdf_key, Key};
use crate::asset::{chunk_count, CHUNK_PLAIN_BYTES};
use crate::epoch::EpochKey;
use crate::identity::PersonalStateKek;
use crate::keybag::*;
use crate::object::{ObjectDek, ObjectPlace, SealsObjects};

const FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/vectors/cloud_state_v1.json"
);
const ACCOUNT: &str = "user_2x7Kq9";
const PLACE: RootPlace = RootPlace {
    account: ACCOUNT,
    generation: 1,
};

/// `N` bytes counting up from `start`.
fn bytes<const N: usize>(start: u8) -> [u8; N] {
    std::array::from_fn(|i| start.wrapping_add(i as u8))
}

fn text(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn prf(root: &AccountRootKey) -> Value {
    let (output, salt, nonce) = (bytes::<32>(0x20), bytes::<32>(0x40), bytes(0x60));
    let credential = text(bytes::<16>(0x70));
    let slot = PrfSlot::seal_with(root, PLACE, &credential, &output, salt, nonce).unwrap();
    let opened = slot.open(PLACE, &output).unwrap();
    assert_eq!(opened.as_bytes(), root.as_bytes());
    let context = format!("sikemux-cloud-ark-prf|v1|{ACCOUNT}|1|{credential}");
    json!({
        "description": "key = HKDF-SHA256(ikm prfOutput, salt, info context). wrapped = nonce | AES-256-GCM(key, nonce, aad context, rootKey) | tag.",
        "prfInput": text(PRF_INPUT),
        "prfOutput": text(output),
        "context": context,
        "key": text(hkdf_key(&output, &salt, &[context.as_bytes()]).unwrap().as_slice()),
        "nonce": text(nonce),
        "slot": Slot::Prf(slot),
    })
}

fn passphrase(root: &AccountRootKey, typed: &str) -> Value {
    let (salt, nonce) = (bytes(0x80), bytes(0x90));
    let slot = PassphraseSlot::seal_with(root, PLACE, "passphrase-1", typed, salt, nonce).unwrap();
    let opened = slot.open(PLACE, typed).unwrap();
    assert_eq!(opened.as_bytes(), root.as_bytes());
    json!({
        "description": "key = Argon2id v1.3(NFC(passphrase) in UTF-8, salt), 32 bytes. wrapped = nonce | AES-256-GCM(key, nonce, aad context, rootKey) | tag.",
        "memoryKib": ARGON2_MEMORY_KIB,
        "passes": ARGON2_PASSES,
        "lanes": ARGON2_LANES,
        "passphrase": typed,
        "context": format!("sikemux-cloud-ark-passphrase|v1|{ACCOUNT}|1|passphrase-1"),
        "key": text(passphrase_key(typed, &salt).unwrap().as_slice()),
        "nonce": text(nonce),
        "slot": Slot::Passphrase(slot),
    })
}

fn object_wrap(kek: &impl SealsObjects, scope_id: &str, epoch: u32, nonce_from: u8) -> Value {
    let dek = ObjectDek::from_bytes(bytes(0xc0));
    let place = ObjectPlace {
        object_id: "obj_chat_01",
        scope_id,
        epoch,
    };
    let nonce = bytes(nonce_from);
    let wrapped = dek.wrap_with(kek, place, nonce).unwrap();
    let opened = ObjectDek::unwrap(kek, place, &wrapped).unwrap();
    assert_eq!(opened.as_bytes(), dek.as_bytes());
    json!({
        "description": "wrapped = nonce | AES-256-GCM(kek, nonce, aad context, dek) | tag.",
        "kek": text(kek.key()),
        "dek": text(dek.as_bytes()),
        "objectId": place.object_id,
        "scopeId": scope_id,
        "epoch": epoch,
        "context": format!("sikemux-cloud-dek|v1|{}|{scope_id}|{epoch}", place.object_id),
        "nonce": text(nonce),
        "wrapped": wrapped,
    })
}

fn blob() -> Value {
    const CHUNK: usize = 16;
    let dek_bytes: Key = bytes(0xc0);
    let blob_id = text(bytes::<16>(0xe0));
    let plain: [u8; 40] = bytes(0x30);
    let seal = (ObjectDek::from_bytes(dek_bytes))
        .blob("org_acme", "obj_chat_01", &blob_id)
        .unwrap();
    let last = chunk_count(plain.len() as u64, CHUNK) - 1;
    let chunks: Vec<String> = (plain.chunks(CHUNK).zip(0..))
        .map(|(chunk, index)| {
            let sealed = seal.encrypt_chunk(index, index == last, chunk).unwrap();
            let opened = seal.decrypt_chunk(index, index == last, &sealed).unwrap();
            assert_eq!(opened, chunk);
            text(sealed)
        })
        .collect();
    json!({
        "description": "The share asset v2 scheme with share = `cloud|scopeId` and assetId = `object|objectId|blobId`: key | noncePrefix = HKDF-SHA256(ikm dek, salt `sikemux-share-asset|v2|share`, info assetId), 36 bytes. Chunk i = AES-256-GCM(key, noncePrefix | i as a big-endian u64, aad `sikemux-share-chunk|v2|share|assetId|i|final`) | tag. Real chunks hold defaultChunkSize bytes.",
        "dek": text(dek_bytes),
        "scopeId": "org_acme",
        "objectId": "obj_chat_01",
        "blobId": blob_id,
        "share": "cloud|org_acme",
        "assetId": format!("object|obj_chat_01|{blob_id}"),
        "defaultChunkSize": CHUNK_PLAIN_BYTES,
        "chunkSize": CHUNK,
        "plain": text(plain),
        "chunks": chunks,
    })
}

#[test]
fn cloud_state_seals_to_the_shared_vectors() {
    let root = AccountRootKey::from_bytes(bytes(0));
    let vectors = json!({
        "description": "Cloud state v1, sealed from fixed inputs by crates/sikemux-crypto. Byte strings are unpadded base64url; contexts are UTF-8.",
        "account": ACCOUNT,
        "generation": PLACE.generation,
        "rootKey": text(root.as_bytes()),
        "prfSlot": prf(&root),
        "passphraseSlot": passphrase(&root, "correct horse battery staple"),
        "passphraseSlotDecomposed": passphrase(&root, "cafe\u{301} au lait"),
        "objectDek": object_wrap(&EpochKey::from_bytes(bytes(0xa0)), "org_acme", 3, 0xd0),
        "personalObjectDek": object_wrap(&PersonalStateKek::from_bytes(bytes(0xb0)), ACCOUNT, 1, 0xd8),
        "assetSeal": blob(),
    });
    let written = serde_json::to_string_pretty(&vectors).unwrap() + "\n";
    if std::env::var_os("SIKEMUX_WRITE_CLOUD_VECTORS").is_some() {
        std::fs::write(FILE, &written).unwrap();
    }
    assert_eq!(std::fs::read_to_string(FILE).unwrap(), written);
}
