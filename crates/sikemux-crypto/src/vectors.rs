//! Cross-language golden vector parity tests shared with `server/protocol/vectors/`.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};

use crate::aead::{hkdf_key, open_bound, Key};
use crate::asset::{chunk_count, CHUNK_PLAIN_BYTES};
use crate::epoch::EpochKey;
use crate::identity::PersonalStateKek;
use crate::keybag::*;
use crate::object::{ObjectDek, ObjectPlace, SealsObjects};
use crate::wrap::{open_from, public_of, unwrap_from_holder, x25519_public, x25519_secret};

const CLOUD_STATE_FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../server/protocol/vectors/cloud-state.json"
);
const ORG_SHARE_KEYS_FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../server/protocol/vectors/org-share-keys.json"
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
    let wrong_place = RootPlace {
        account: "user_other",
        generation: 1,
    };
    assert!(slot.open(wrong_place, &output).is_none());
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
    assert!(slot.open(PLACE, "wrong passphrase").is_none());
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
    assert!(ObjectDek::unwrap(
        kek,
        ObjectPlace {
            epoch: epoch + 1,
            ..place
        },
        &wrapped
    )
    .is_none());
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
            assert!(seal.decrypt_chunk(index, index != last, &sealed).is_none());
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
    let disk: Value = serde_json::from_str(
        &std::fs::read_to_string(CLOUD_STATE_FILE).expect("read shared cloud-state.json"),
    )
    .expect("parse shared cloud-state.json");

    assert_eq!(disk["account"], json!(ACCOUNT));
    assert_eq!(disk["generation"], json!(PLACE.generation));
    assert_eq!(disk["rootKey"], json!(text(root.as_bytes())));
    assert_eq!(disk["prfSlot"], prf(&root));
    assert_eq!(
        disk["passphraseSlot"],
        passphrase(&root, "correct horse battery staple")
    );
    assert_eq!(
        disk["passphraseSlotDecomposed"],
        passphrase(&root, "cafe\u{301} au lait")
    );
    assert_eq!(
        disk["objectDek"],
        object_wrap(&EpochKey::from_bytes(bytes(0xa0)), "org_acme", 3, 0xd0)
    );
    assert_eq!(
        disk["personalObjectDek"],
        object_wrap(&PersonalStateKek::from_bytes(bytes(0xb0)), ACCOUNT, 1, 0xd8)
    );

    let expected_blob = blob();
    for field in [
        "dek",
        "scopeId",
        "objectId",
        "blobId",
        "share",
        "assetId",
        "defaultChunkSize",
        "chunkSize",
        "plain",
        "chunks",
    ] {
        assert_eq!(
            disk["assetSeal"][field], expected_blob[field],
            "assetSeal.{field} drifted"
        );
    }
}

#[test]
fn org_share_keys_x25519_wrap_and_aead_match_shared_vectors() {
    let decode32 = |s: &str| -> Key {
        hex::decode(s)
            .expect("valid hex")
            .try_into()
            .expect("32 bytes")
    };
    let disk: Value = serde_json::from_str(
        &std::fs::read_to_string(ORG_SHARE_KEYS_FILE).expect("read shared org-share-keys.json"),
    )
    .expect("parse shared org-share-keys.json");

    let sender_seed = decode32(
        disk["hosts"]["sender"]["testFixtureEd25519SeedHex"]
            .as_str()
            .unwrap(),
    );
    let recipient_seed = decode32(
        disk["hosts"]["recipient"]["testFixtureEd25519SeedHex"]
            .as_str()
            .unwrap(),
    );
    let untrusted_seed = decode32(
        disk["hosts"]["untrusted"]["testFixtureEd25519SeedHex"]
            .as_str()
            .unwrap(),
    );

    let sender_ed_pub = disk["hosts"]["sender"]["ed25519PublicKeyHex"]
        .as_str()
        .unwrap();
    let recipient_ed_pub = disk["hosts"]["recipient"]["ed25519PublicKeyHex"]
        .as_str()
        .unwrap();
    let untrusted_ed_pub = disk["hosts"]["untrusted"]["ed25519PublicKeyHex"]
        .as_str()
        .unwrap();

    let sender_x_secret = x25519_secret(&sender_seed);
    let recipient_x_secret = x25519_secret(&recipient_seed);
    let untrusted_x_secret = x25519_secret(&untrusted_seed);

    assert_eq!(
        hex::encode(public_of(&sender_x_secret).as_bytes()),
        disk["hosts"]["sender"]["x25519PublicKeyHex"]
            .as_str()
            .unwrap()
    );
    assert_eq!(
        hex::encode(x25519_public(sender_ed_pub).unwrap().as_bytes()),
        disk["hosts"]["sender"]["x25519PublicKeyHex"]
            .as_str()
            .unwrap()
    );
    assert_eq!(
        hex::encode(x25519_public(recipient_ed_pub).unwrap().as_bytes()),
        disk["hosts"]["recipient"]["x25519PublicKeyHex"]
            .as_str()
            .unwrap()
    );

    // Negative: off-curve, identity (y=1), order-2 (y=p-1), and out-of-range Ed25519 keys.
    for bad in disk["invalidEd25519PublicKeys"].as_array().unwrap() {
        let name = bad["name"].as_str().unwrap();
        let hex_key = bad["ed25519PublicKeyHex"].as_str().unwrap();
        assert!(
            x25519_public(hex_key).is_none(),
            "expected x25519_public to reject invalid Ed25519 key {name}"
        );
    }

    // 1. Org vault key wrap (wrap_from / unwrap_from_holder)
    let wrap = &disk["orgVaultKeyWrap"];
    let wrapped = wrap["wrappedBase64Url"].as_str().unwrap();
    let context = wrap["contextV2"].as_str().unwrap();
    let expected_vault_key = decode32(wrap["vaultKeyHex"].as_str().unwrap());

    let unwrapped = unwrap_from_holder(wrapped, &recipient_x_secret, context, [sender_ed_pub])
        .expect("unwrap org vault key from trusted sender");
    assert_eq!(unwrapped, expected_vault_key);

    // Negative: untrusted holder list, wrong recipient, wrong context, tampered payload.
    assert!(
        unwrap_from_holder(wrapped, &recipient_x_secret, context, [untrusted_ed_pub]).is_none()
    );
    assert!(unwrap_from_holder(wrapped, &untrusted_x_secret, context, [sender_ed_pub]).is_none());
    assert!(unwrap_from_holder(
        wrapped,
        &recipient_x_secret,
        &format!("{context}|tampered"),
        [sender_ed_pub]
    )
    .is_none());

    // 2. Org vault entry AEAD (open_bound)
    let entry = &disk["orgVaultEntry"];
    let entry_sealed = entry["sealedBase64Url"].as_str().unwrap();
    let entry_aad = entry["aad"].as_str().unwrap();
    let entry_plain = entry["plaintextUtf8"].as_str().unwrap();
    let opened_entry =
        open_bound(&expected_vault_key, entry_aad, entry_sealed).expect("open org vault entry");
    assert_eq!(String::from_utf8(opened_entry).unwrap(), entry_plain);
    assert!(open_bound(
        &expected_vault_key,
        &format!("{entry_aad}|wrong"),
        entry_sealed
    )
    .is_none());

    // 3. Dead-drop E2EE ciphertext (open_from)
    let dd = &disk["deadDropEnvelope"];
    let dd_ctx = dd["context"].as_str().unwrap();
    let dd_ct = dd["envelope"]["ciphertext"].as_str().unwrap();
    let dd_plain = dd["plaintextJson"].as_str().unwrap();
    let (opened_dd, actual_sender) =
        open_from(dd_ct, &recipient_x_secret, dd_ctx).expect("open dead-drop ciphertext");
    assert_eq!(String::from_utf8(opened_dd).unwrap(), dd_plain);
    assert_eq!(actual_sender, x25519_public(sender_ed_pub).unwrap());
    assert!(open_from(dd_ct, &untrusted_x_secret, dd_ctx).is_none());
    assert!(open_from(dd_ct, &recipient_x_secret, &format!("{dd_ctx}|bad")).is_none());
}
