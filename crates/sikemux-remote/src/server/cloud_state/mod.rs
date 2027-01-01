//! Host-side Zero-Knowledge Cloud State client: Keybag/ARK lifecycle, OS Keychain persistence,
//! Key Transparency verification, Scope Epoch key management, and chunked `AssetSeal` R2 transfer.

pub mod blob;
pub mod client;
pub mod keybag;
pub mod keychain;
pub mod kt;
pub mod scope;
pub mod types;

pub use blob::{
    ark_fingerprint_hex, brain_object_id, chat_archive_object_id, chunked_envelope_cipher_range,
    compute_content_hmac, deterministic_object_id, identity_bundle_object_id, media_blob_object_id,
    open_chunked_envelope, open_chunked_envelope_range, org_project_scope_id, org_scope_id,
    parse_chunked_envelope_header, project_memory_object_id, seal_chunked_envelope,
    source_blob_object_id, verify_content_hmac, ChunkedEnvelopeHeader, ENVELOPE_HEADER_PROBE_BYTES,
};
pub use client::{
    cloud_state_conflict, cloud_state_http_status, is_cloud_state_forbidden,
    is_cloud_state_not_found, CloudStateApi, HttpCloudStateClient,
};
pub use keybag::{
    approve_device_slot, enroll_first_host, unlock_from_local_keychain, unlock_with_device_slot,
    unlock_with_passphrase, unlock_with_recovery_key, EnrollmentResult, HostDeviceKey,
    UnlockedCloudState,
};
pub use keychain::{
    clear_local_ark, load_local_ark, load_or_create_device_pq, save_local_ark, LocalCloudStateMeta,
    MemorySecretStore, PinnedKtTail, SecretStore, SystemKeychainStore, ARK_SERVICE,
    DEVICE_PQ_SERVICE,
};
pub use kt::{
    compute_kt_entry_hash, verify_kt_append, verify_kt_chain, VerifiedKtState, VerifiedPeerKey,
    GENESIS_HASH,
};
pub use scope::{ScopeKeyManager, ScopeSealKey};
pub use types::*;

#[cfg(test)]
mod tests {
    use super::client::mock::MockCloudStateServer;
    use super::*;

    fn device_key(seed_byte: u8) -> HostDeviceKey {
        let secret = iroh::SecretKey::from_bytes(&[seed_byte; 32]);
        HostDeviceKey::from_iroh(&secret)
    }

    #[tokio::test]
    async fn keybag_create_wipe_recover_kt_verify_and_scope_epoch_rotate() {
        let server = MockCloudStateServer::new();
        let alice_api = server.client_for("usr_alice");
        let bob_api = server.client_for("usr_bob");

        // 1. Alice enrolls on Host A with Recovery Kit + Passphrase.
        let alice_secrets_a = MemorySecretStore::new();
        let host_a = device_key(0x11);
        let enrolled = enroll_first_host(
            &alice_api,
            &alice_secrets_a,
            "cloud",
            "usr_alice",
            &host_a,
            Some("correct horse battery staple"),
        )
        .await
        .expect("alice enrolls on host A");
        let recovery_text = enrolled.recovery_key.text();

        // 2. Host A is wiped: Host B starts with empty secret store and fresh device key,
        //    recovers via Recovery Kit AND via Passphrase.
        let alice_secrets_b = MemorySecretStore::new();
        let host_b = device_key(0x22);
        let recovered_kit = unlock_with_recovery_key(
            &alice_api,
            &alice_secrets_b,
            "cloud",
            "usr_alice",
            &recovery_text,
            Some(&host_b),
        )
        .await
        .expect("unlock via recovery kit");
        assert_eq!(
            recovered_kit.ark_fingerprint,
            enrolled.session.ark_fingerprint
        );
        assert_eq!(
            recovered_kit.identity.signing_key(),
            enrolled.session.identity.signing_key()
        );
        assert_eq!(
            recovered_kit.personal_kek.as_bytes(),
            enrolled.session.personal_kek.as_bytes()
        );

        let alice_secrets_c = MemorySecretStore::new();
        let recovered_pass = unlock_with_passphrase(
            &alice_api,
            &alice_secrets_c,
            "cloud",
            "usr_alice",
            "correct horse battery staple",
            None,
        )
        .await
        .expect("unlock via passphrase");
        assert_eq!(
            recovered_pass.ark_fingerprint,
            enrolled.session.ark_fingerprint
        );

        // Wrong passphrase must fail.
        assert!(unlock_with_passphrase(
            &alice_api,
            &alice_secrets_c,
            "cloud",
            "usr_alice",
            "wrong passphrase",
            None,
        )
        .await
        .is_err());

        // Local keychain fast-path unlock works on Host B.
        let fast = unlock_from_local_keychain(&alice_api, &alice_secrets_b, "cloud", "usr_alice")
            .await
            .expect("keychain unlock")
            .expect("session present");
        assert_eq!(fast.ark_fingerprint, enrolled.session.ark_fingerprint);

        // 3. Approve a third device (Host C) via DeviceSlot from Host B.
        let host_c = device_key(0x33);
        let secrets_c = MemorySecretStore::new();
        let pq_c =
            load_or_create_device_pq(&secrets_c, "cloud", &host_c.public_hex).expect("device C PQ");
        approve_device_slot(
            &alice_api,
            &recovered_kit,
            &host_b,
            &host_c.public_hex,
            pq_c.public(),
        )
        .await
        .expect("approve device C");
        let unlocked_c = unlock_with_device_slot(
            &alice_api,
            &secrets_c,
            "cloud",
            "usr_alice",
            &host_c,
            std::slice::from_ref(&host_b.public_hex),
        )
        .await
        .expect("unlock via device slot");
        assert_eq!(unlocked_c.ark_fingerprint, enrolled.session.ark_fingerprint);

        // 4. Bob enrolls; Alice creates shared scope `org:acme`, verifies KT log, and wraps epoch 1.
        let bob_secrets = MemorySecretStore::new();
        let bob_enrolled = enroll_first_host(
            &bob_api,
            &bob_secrets,
            "cloud",
            "usr_bob",
            &device_key(0x44),
            None,
        )
        .await
        .expect("bob enrolls");

        let scope = "org:acme";
        server.record_scope_kt_bind(scope, "usr_alice", "usr_alice");
        server.record_scope_kt_bind(scope, "usr_bob", "usr_alice");

        let mut alice_scopes = ScopeKeyManager::new(recovered_kit);
        let mut bob_scopes = ScopeKeyManager::new(bob_enrolled.session);

        let (ep1, ep1_key) = alice_scopes
            .create_initial_shared_epoch(
                &alice_api,
                scope,
                &["usr_alice".into(), "usr_bob".into()],
                None,
            )
            .await
            .expect("create shared epoch 1");
        assert_eq!(ep1.epoch, 1);

        let bob_key = bob_scopes
            .read_key_for_epoch(&bob_api, scope, 1)
            .await
            .expect("bob unwraps epoch 1");
        match bob_key {
            ScopeSealKey::Shared(k) => assert_eq!(k.as_bytes(), ep1_key.as_bytes()),
            ScopeSealKey::Personal(_) => panic!("expected shared key"),
        }

        // 5. Revoke Bob -> server sets rotate_required = true -> Alice's next write auto-rotates to epoch 2.
        let revoke = alice_api
            .revoke_scope_member(
                scope,
                &ScopeMemberRevoke {
                    member_user_id: "usr_bob".into(),
                },
            )
            .await
            .expect("revoke bob");
        assert!(revoke.rotate_required);

        let (ep2_num, ep2_key) = alice_scopes
            .active_write_key(&alice_api, scope)
            .await
            .expect("auto-rotate on rotate_required");
        assert_eq!(ep2_num, 2);
        match ep2_key {
            ScopeSealKey::Shared(k) => assert_ne!(k.as_bytes(), ep1_key.as_bytes()),
            ScopeSealKey::Personal(_) => panic!("expected shared key"),
        }

        // Bob cannot unwrap epoch 2!
        assert!(bob_scopes
            .read_key_for_epoch(&bob_api, scope, 2)
            .await
            .is_err());

        // 6. Tampering with the Key Transparency log MUST be rejected.
        let log = alice_api
            .get_transparency_log(scope, None)
            .await
            .expect("kt log");
        let first_id = log.entries[0].id;
        server.tamper_kt_entry_key(first_id, &"ff".repeat(32));
        let tampered_log = alice_api
            .get_transparency_log(scope, None)
            .await
            .expect("tampered log");
        assert!(verify_kt_chain(&tampered_log.entries, None).is_err());
    }

    #[test]
    fn cloud_state_secret_store_rejects_vault_services() {
        let store = MemorySecretStore::new();
        assert!(store.read("sikemux-vault-key", "usr_alice").is_err());
        assert!(store
            .write("sikemux-vault-key-dev", "usr_alice", "secret")
            .is_err());
        assert!(store.delete("sikemux-vault-recovery", "usr_alice").is_err());
    }
}
