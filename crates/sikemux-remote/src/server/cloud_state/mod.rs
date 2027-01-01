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

    #[tokio::test]
    async fn p1_c_scope_key_manager_shared_methods_release_lock_across_http_await() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use tokio::sync::Notify;

        struct BlockingKtApi<T> {
            inner: T,
            blocked_scope: String,
            blocked_once: AtomicBool,
            entered: Arc<Notify>,
            release: Arc<Notify>,
        }

        impl<T: CloudStateApi + 'static> CloudStateApi for BlockingKtApi<T> {
            fn get_keybag(
                &self,
            ) -> client::BoxFuture<'_, super::super::CoreResult<Option<AccountKeybag>>>
            {
                self.inner.get_keybag()
            }
            fn put_keybag(
                &self,
                body: &AccountKeybagPut,
            ) -> client::BoxFuture<'_, super::super::CoreResult<AccountKeybag>> {
                self.inner.put_keybag(body)
            }
            fn add_keybag_slot(
                &self,
                body: &AccountKeySlotInput,
            ) -> client::BoxFuture<'_, super::super::CoreResult<AccountKeybag>> {
                self.inner.add_keybag_slot(body)
            }
            fn delete_keybag_slot(
                &self,
                slot_id: &str,
            ) -> client::BoxFuture<'_, super::super::CoreResult<()>> {
                self.inner.delete_keybag_slot(slot_id)
            }
            fn put_identity_key(
                &self,
                body: &UserIdentityKeyPut,
            ) -> client::BoxFuture<'_, super::super::CoreResult<UserIdentityKey>> {
                self.inner.put_identity_key(body)
            }
            fn get_identity_key(
                &self,
                user_id: &str,
            ) -> client::BoxFuture<'_, super::super::CoreResult<Option<UserIdentityKey>>>
            {
                self.inner.get_identity_key(user_id)
            }
            fn create_scope_epoch(
                &self,
                scope_id: &str,
                body: &ScopeEpochCreate,
            ) -> client::BoxFuture<'_, super::super::CoreResult<ScopeEpoch>> {
                self.inner.create_scope_epoch(scope_id, body)
            }
            fn list_scope_epochs(
                &self,
                scope_id: &str,
            ) -> client::BoxFuture<'_, super::super::CoreResult<Vec<ScopeEpoch>>> {
                self.inner.list_scope_epochs(scope_id)
            }
            fn list_scope_members(
                &self,
                scope_id: &str,
            ) -> client::BoxFuture<'_, super::super::CoreResult<ScopeMemberList>> {
                self.inner.list_scope_members(scope_id)
            }
            fn get_scope_epoch(
                &self,
                scope_id: &str,
                epoch: u32,
            ) -> client::BoxFuture<'_, super::super::CoreResult<Option<ScopeEpoch>>> {
                self.inner.get_scope_epoch(scope_id, epoch)
            }
            fn put_scope_epoch_wraps(
                &self,
                scope_id: &str,
                epoch: u32,
                body: &ScopeEpochWrapsPut,
            ) -> client::BoxFuture<'_, super::super::CoreResult<()>> {
                self.inner.put_scope_epoch_wraps(scope_id, epoch, body)
            }
            fn revoke_scope_member(
                &self,
                scope_id: &str,
                body: &ScopeMemberRevoke,
            ) -> client::BoxFuture<'_, super::super::CoreResult<ScopeMemberRevokeResult>>
            {
                self.inner.revoke_scope_member(scope_id, body)
            }
            fn get_transparency_log(
                &self,
                scope_id: &str,
                after_id: Option<i64>,
            ) -> client::BoxFuture<'_, super::super::CoreResult<KeyTransparencyLog>> {
                let should_block = scope_id == self.blocked_scope
                    && !self.blocked_once.swap(true, Ordering::SeqCst);
                let entered = Arc::clone(&self.entered);
                let release = Arc::clone(&self.release);
                let scope_owned = scope_id.to_owned();
                Box::pin(async move {
                    if should_block {
                        entered.notify_one();
                        release.notified().await;
                    }
                    self.inner
                        .get_transparency_log(&scope_owned, after_id)
                        .await
                })
            }
            fn get_quota(
                &self,
            ) -> client::BoxFuture<'_, super::super::CoreResult<CloudStateQuota>> {
                self.inner.get_quota()
            }
            fn upload_start(
                &self,
                body: &CloudStateObjectUploadStart,
            ) -> client::BoxFuture<'_, super::super::CoreResult<CloudStateObjectUploadTicket>>
            {
                self.inner.upload_start(body)
            }
            fn upload_blob(
                &self,
                upload_url: &str,
                bytes: Vec<u8>,
            ) -> client::BoxFuture<'_, super::super::CoreResult<()>> {
                self.inner.upload_blob(upload_url, bytes)
            }
            fn upload_commit(
                &self,
                object_id: &str,
                body: &CloudStateObjectUploadCommit,
            ) -> client::BoxFuture<'_, super::super::CoreResult<CloudStateObjectMeta>> {
                self.inner.upload_commit(object_id, body)
            }
            fn list_objects(
                &self,
                scope_id: &str,
                tier: Option<CloudStateTier>,
            ) -> client::BoxFuture<'_, super::super::CoreResult<CloudStateObjectList>> {
                self.inner.list_objects(scope_id, tier)
            }
            fn get_object(
                &self,
                object_id: &str,
            ) -> client::BoxFuture<'_, super::super::CoreResult<Option<CloudStateObjectGet>>>
            {
                self.inner.get_object(object_id)
            }
            fn download_blob(
                &self,
                download_url: &str,
            ) -> client::BoxFuture<'_, super::super::CoreResult<Vec<u8>>> {
                self.inner.download_blob(download_url)
            }
            fn download_blob_range(
                &self,
                download_url: &str,
                start: u64,
                end_inclusive: u64,
            ) -> client::BoxFuture<'_, super::super::CoreResult<Vec<u8>>> {
                self.inner
                    .download_blob_range(download_url, start, end_inclusive)
            }
            fn delete_object(
                &self,
                object_id: &str,
            ) -> client::BoxFuture<'_, super::super::CoreResult<CloudStateObjectDeleteResult>>
            {
                self.inner.delete_object(object_id)
            }
            fn append_delta(
                &self,
                object_id: &str,
                body: &CloudStateDeltaAppend,
            ) -> client::BoxFuture<'_, super::super::CoreResult<CloudStateDelta>> {
                self.inner.append_delta(object_id, body)
            }
            fn list_deltas(
                &self,
                object_id: &str,
                after_seq: Option<u64>,
            ) -> client::BoxFuture<'_, super::super::CoreResult<CloudStateDeltaList>> {
                self.inner.list_deltas(object_id, after_seq)
            }
            fn compact_object(
                &self,
                object_id: &str,
                body: &CloudStateCompactRequest,
            ) -> client::BoxFuture<'_, super::super::CoreResult<CloudStateCompactResult>>
            {
                self.inner.compact_object(object_id, body)
            }
        }

        let server = MockCloudStateServer::new();
        let alice_api = server.client_for("usr_alice");
        let secrets = MemorySecretStore::new();
        let enrolled = enroll_first_host(
            &alice_api,
            &secrets,
            "cloud",
            "usr_alice",
            &device_key(0x33),
            None,
        )
        .await
        .expect("alice enrolls");

        let scope_a = "org:acme_a";
        let scope_b = "org:acme_b";
        server.set_scope_members(
            scope_a,
            vec![("usr_alice".into(), ScopeMemberRole::Owner)],
            "usr_alice",
        );
        server.set_scope_members(
            scope_b,
            vec![("usr_alice".into(), ScopeMemberRole::Owner)],
            "usr_alice",
        );

        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let blocking_api = Arc::new(BlockingKtApi {
            inner: alice_api,
            blocked_scope: scope_a.to_owned(),
            blocked_once: AtomicBool::new(false),
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        });
        let scopes = Arc::new(tokio::sync::Mutex::new(ScopeKeyManager::new(
            enrolled.session,
        )));

        let scopes_a = Arc::clone(&scopes);
        let api_a = Arc::clone(&blocking_api);
        let task_a = tokio::spawn(async move {
            ScopeKeyManager::ensure_shared_scope_epoch_shared(&scopes_a, api_a.as_ref(), scope_a)
                .await
        });

        // Wait until task A is suspended inside the HTTP `get_transparency_log` call.
        entered.notified().await;

        // While task A is suspended in HTTP `.await`, the `scopes` mutex MUST NOT be held,
        // so unrelated scope B completes immediately without deadlocking or blocking!
        assert!(
            scopes.try_lock().is_ok(),
            "ScopeKeyManager mutex MUST NOT be held across HTTP .await"
        );
        let (ep_b, _) = ScopeKeyManager::ensure_shared_scope_epoch_shared(
            &scopes,
            blocking_api.as_ref(),
            scope_b,
        )
        .await
        .expect("scope B completes while scope A HTTP is in flight");
        assert_eq!(ep_b, 1);

        release.notify_one();
        let (ep_a, _) = task_a
            .await
            .expect("task A joined")
            .expect("scope A completes");
        assert_eq!(ep_a, 1);
    }
}
