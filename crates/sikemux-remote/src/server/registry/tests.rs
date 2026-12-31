use super::*;
use crate::server::host_key::{HostKey, Keeper};
use iroh::SecretKey;
use sikemux_accounts::auth_config::{AuthConfig, OidcAuthConfig};
use sikemux_client::accounts::network;
use sikemux_wire::accounts::protocol::Relay;

fn sample_oidc_auth_config(api_origin: &str, app_origin: &str) -> AuthConfig {
    let payload = serde_json::json!({
        "provider": "oidc",
        "apiOrigin": api_origin,
        "appOrigin": app_origin,
        "serverName": "Fernhill Enterprise",
        "iconUrl": "https://sikemux.fernhill.example/icon.png",
        "allowedDomains": ["fernhill.example"],
        "oidc": {
            "issuer": "https://login.microsoftonline.com/tenant-123/v2.0",
            "authorizeUrl": "https://login.microsoftonline.com/tenant-123/oauth2/v2.0/authorize",
            "clientId": "ent-client-id",
            "scopes": ["openid", "profile", "email"],
            "providerKind": "microsoft",
            "label": "Microsoft Entra ID"
        }
    });
    let config: AuthConfig = serde_json::from_value(payload).expect("valid OIDC AuthConfig");
    assert_eq!(config.provider_name(), "oidc");
    let _check: Option<&OidcAuthConfig> = match &config {
        AuthConfig::Oidc { oidc, .. } => Some(oidc),
        _ => None,
    };
    assert!(_check.is_some());
    config
}

#[test]
fn simultaneous_cloud_clerk_and_self_hosted_oidc_planes_are_isolated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("sikemux.sock");

    let registry = ServerRegistry::new(Some(dir.path()), None);
    let cloud = registry.primary();
    assert!(cloud.is_cloud());
    assert_eq!(cloud.entry().auth_mode, "clerk");

    let ee_api = "https://sikemux.fernhill.example";
    let ee_app = "https://app.fernhill.example";
    let oidc_cfg = sample_oidc_auth_config(ee_api, ee_app);
    let ee_entry = ServerEntry::from_origin(ee_api, None, Some(&oidc_cfg), false).unwrap();
    let ee = registry.add_or_update(ee_entry, false).unwrap();

    // Simultaneous Cloud (Clerk) + Self-Hosted (OIDC) coexist with distinct metadata and storage.
    assert_eq!(registry.list().len(), 2);
    assert!(!ee.is_cloud());
    assert_eq!(ee.entry().auth_mode, "oidc");
    assert_eq!(ee.entry().provider_kind.as_deref(), Some("microsoft"));
    assert_eq!(ee.app_origin(), ee_app);
    assert_ne!(cloud.server_id, ee.server_id);
    assert_ne!(cloud.root_dir, ee.root_dir);
    assert_ne!(cloud.account_dir, ee.account_dir);
    assert_ne!(cloud.remote_path, ee.remote_path);

    // Distinct Ed25519 HostKeys per (socket, server_id) so Cloud cannot correlate EE identity.
    let cloud_keeper = Keeper::for_server(&socket, &cloud.server_id, false).unwrap();
    let ee_keeper = Keeper::for_server(&socket, &ee.server_id, false).unwrap();
    let cloud_secret = SecretKey::generate();
    let ee_secret = SecretKey::generate();
    cloud_keeper
        .save(&HostKey {
            secret: cloud_secret.clone(),
            trusted: "cloud-trusted".into(),
            account: Some("usr_cloud".into()),
            retired: None,
            written: None,
        })
        .unwrap();
    ee_keeper
        .save(&HostKey {
            secret: ee_secret.clone(),
            trusted: "ee-trusted".into(),
            account: Some("usr_ee".into()),
            retired: None,
            written: None,
        })
        .unwrap();
    let cloud_loaded = cloud_keeper.load().unwrap().unwrap();
    let ee_loaded = ee_keeper.load().unwrap().unwrap();
    assert_ne!(cloud_loaded.secret.public(), ee_loaded.secret.public());

    // Removing the EE host key leaves Cloud's host key completely untouched.
    ee_keeper.remove().unwrap();
    assert_eq!(
        cloud_keeper.load().unwrap().unwrap().secret.public(),
        cloud_secret.public()
    );
    assert!(ee_keeper.load().unwrap().is_none());

    // Secret-store-backed host keys also pass sikemux-keychain validation for self-hosted origins.
    let ee_store_keeper = Keeper::for_server(&socket, &ee.server_id, true).unwrap();
    ee_store_keeper
        .save(&HostKey {
            secret: ee_secret.clone(),
            trusted: "ee-store-trusted".into(),
            account: Some("user_ee123".into()),
            retired: None,
            written: None,
        })
        .unwrap();
    assert_eq!(
        ee_store_keeper.load().unwrap().unwrap().secret.public(),
        ee_secret.public()
    );
    ee_store_keeper.remove().unwrap();
    assert!(ee_store_keeper.load().unwrap().is_none());

    // Structural zero-egress RelayMap: Cloud falls back to relay.sikemux.com; self-hosted NEVER does.
    let cloud_relays = network::usable_relays_for_server(&cloud.server_id, Vec::new());
    assert!(
        cloud_relays
            .iter()
            .any(|r| r.url.contains("relay.sikemux.com")),
        "Cloud should use default Cloud relay when none provided"
    );
    let ee_empty_relays = network::usable_relays_for_server(&ee.server_id, Vec::new());
    assert!(
        ee_empty_relays.is_empty(),
        "Self-hosted server must NEVER fall back to relay.sikemux.com"
    );
    let ee_custom_relays = network::usable_relays_for_server(
        &ee.server_id,
        vec![Relay {
            url: "https://relay.fernhill.example/".into(),
            region: "eu-internal".into(),
            quic_port: None,
        }],
    );
    assert_eq!(ee_custom_relays.len(), 1);
    assert_eq!(ee_custom_relays[0].url, "https://relay.fernhill.example/");
    assert!(!ee_custom_relays
        .iter()
        .any(|r| r.url.contains("relay.sikemux.com")));

    // Persisted registry.json reloads both servers identically across restarts.
    let reloaded = ServerRegistry::new(Some(dir.path()), None);
    assert_eq!(reloaded.list().len(), 2);
    let reloaded_ee = reloaded.get(&ee.server_id).expect("EE server persisted");
    assert_eq!(reloaded_ee.entry().auth_mode, "oidc");
    assert_eq!(reloaded_ee.app_origin(), ee_app);
}

#[test]
fn legacy_single_server_account_and_remote_migrate_losslessly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let legacy_account = dir.path().join("account");
    std::fs::create_dir_all(&legacy_account).unwrap();
    std::fs::write(
        legacy_account.join("server.json"),
        r#"{"apiUrl":"https://api.fernhill.example","appOrigin":"https://app.fernhill.example","provider":"oidc","providerKind":"okta","providerLabel":"Okta"}"#,
    )
    .unwrap();
    std::fs::write(
        legacy_account.join("profile.json"),
        r#"{"user_id":"usr_legacy","answer":{"name":"Legacy User"}}"#,
    )
    .unwrap();
    std::fs::write(
        legacy_account.join("orgs.json"),
        r#"{"user_id":"usr_legacy","answer":[]}"#,
    )
    .unwrap();

    let socket = dir.path().join("sikemux.sock");
    let legacy_remote = crate::server::remote::file_path(&socket);
    std::fs::write(&legacy_remote, r#"{"enabled":true,"owner":"usr_legacy"}"#).unwrap();

    let registry = ServerRegistry::new(Some(dir.path()), None);
    let primary = registry.primary();
    let expected_id = ServerId::from_origin("https://api.fernhill.example").unwrap();
    assert_eq!(primary.server_id, expected_id);
    assert_eq!(primary.entry().auth_mode, "oidc");
    assert_eq!(primary.entry().provider_kind.as_deref(), Some("okta"));
    assert_eq!(primary.app_origin(), "https://app.fernhill.example");

    // Migrated files exist in the new per-server folder while legacy files remain intact.
    let migrated_account = primary.account_dir.as_ref().unwrap();
    assert!(migrated_account.join("profile.json").is_file());
    assert!(migrated_account.join("orgs.json").is_file());
    assert!(legacy_account.join("profile.json").is_file());

    let migrated_remote = primary.remote_path.as_ref().unwrap();
    migrate_legacy_remote_file(&socket, migrated_remote);
    assert!(migrated_remote.is_file());
    assert_eq!(
        std::fs::read_to_string(migrated_remote).unwrap(),
        std::fs::read_to_string(&legacy_remote).unwrap()
    );
    assert!(legacy_remote.is_file());
    assert!(migrate::registry_path(dir.path()).is_file());
}

#[test]
fn org_routing_never_leaks_across_servers_and_views_omit_pii() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = ServerRegistry::new(Some(dir.path()), None);
    let cloud = registry.primary();

    let ee_entry =
        ServerEntry::from_origin("https://sikemux.fernhill.example", None, None, false).unwrap();
    let ee = registry.add_or_update(ee_entry, false).unwrap();

    // Same raw org ID "org_eng" on Cloud vs Self-Hosted produces distinct canonical keys.
    let cloud_canon = cloud.canonical_org_id("org_eng");
    let ee_canon = ee.canonical_org_id("org_eng");
    assert_eq!(cloud_canon, "org_eng");
    assert_eq!(ee_canon, format!("{}/org_eng", ee.server_id));
    assert_ne!(cloud_canon, ee_canon);

    let (resolved_cloud, raw_cloud) = registry.for_org_str(&cloud_canon).unwrap();
    assert_eq!(resolved_cloud.server_id, cloud.server_id);
    assert_eq!(raw_cloud.as_str(), "org_eng");

    let (resolved_ee, raw_ee) = registry.for_org_str(&ee_canon).unwrap();
    assert_eq!(resolved_ee.server_id, ee.server_id);
    assert_eq!(raw_ee.as_str(), "org_eng");

    let typed_cloud = sikemux_accounts::CanonicalOrgId::parse(&cloud_canon).unwrap();
    let typed_ee = sikemux_accounts::CanonicalOrgId::parse(&ee_canon).unwrap();
    assert_eq!(
        registry.for_org(&typed_cloud).unwrap().0.server_id,
        cloud.server_id
    );
    assert_eq!(
        registry.for_org(&typed_ee).unwrap().0.server_id,
        ee.server_id
    );
    assert_eq!(
        registry.for_org(&typed_ee).unwrap().1,
        sikemux_accounts::RawOrgId::parse("org_eng").unwrap()
    );

    // Dynamic make_primary switches primary() and personal_default() without any frozen startup cache.
    let ee_primary_entry =
        ServerEntry::from_origin("https://sikemux.fernhill.example", None, None, true).unwrap();
    registry.add_or_update(ee_primary_entry, true).unwrap();
    assert_eq!(registry.primary().server_id, ee.server_id);
    assert_eq!(registry.personal_default().server_id, ee.server_id);
    assert_eq!(registry.cloud().unwrap().server_id, cloud.server_id);
    assert_eq!(
        registry.primary_for_cloud_only("test_cloud_only").server_id,
        cloud.server_id
    );

    // Unknown server-scoped org NEVER falls back to Cloud.
    let unknown_id = ServerId::from_origin("https://other.corp.example").unwrap();
    assert!(registry
        .for_org_str(&format!("{unknown_id}/org_eng"))
        .is_none());

    // Removing the EE server leaves Cloud intact and causes EE orgs to stop resolving.
    let removed = registry.remove(&ee.server_id).unwrap();
    assert!(removed.is_some());
    assert!(registry.for_org_str(&ee_canon).is_none());
    assert_eq!(
        registry.for_org_str(&cloud_canon).unwrap().0.server_id,
        cloud.server_id
    );

    // ServerAccountView serialized JSON contains zero email/PII fields (Rule #15).
    let views_json = serde_json::to_string(&registry.views()).unwrap();
    assert!(!views_json.contains("email"));
}

#[test]
fn non_cloud_server_trusts_join_public_key_while_cloud_stays_pinned() {
    use sikemux_corekit::join::TrustedKeys;

    let dir = tempfile::tempdir().expect("tempdir");
    let registry = ServerRegistry::new(Some(dir.path()), None);
    let cloud = registry.primary();
    assert!(cloud.is_cloud());

    let custom_bytes = [0x42u8; 32];
    let custom_hex = hex::encode(custom_bytes);
    let spoofed_bytes = [0x99u8; 32];
    let spoofed_hex = hex::encode(spoofed_bytes);

    // Cloud MUST stay strictly pinned to TrustedKeys::for_this_build() even if /v1/auth/config,
    // ServerEntry, or set_join_keys attempts to inject a dynamic key.
    let cloud_cfg: AuthConfig = serde_json::from_value(serde_json::json!({
        "provider": "clerk",
        "apiOrigin": "https://api.sikemux.com",
        "appOrigin": "https://app.sikemux.com",
        "joinPublicKey": spoofed_hex,
        "joinKeyId": "evil-cloud-key"
    }))
    .unwrap();
    cloud.update_from_auth_config(&cloud_cfg);
    let mut injected = TrustedKeys::default();
    injected.insert("evil-cloud-key", spoofed_bytes);
    cloud.remote.set_join_keys(Some(injected));

    assert!(
        cloud.join_signing_key().is_none(),
        "Cloud must never expose a dynamic join_signing_key"
    );
    assert!(
        cloud.entry().join_public_key.is_none() && cloud.entry().join_key_id.is_none(),
        "Cloud ServerEntry must never persist dynamic join_public_key/join_key_id"
    );
    registry.persist().unwrap();
    let reg_json = std::fs::read_to_string(dir.path().join("servers/registry.json")).unwrap();
    assert!(
        !reg_json.contains("evil-cloud-key") && !reg_json.contains(&spoofed_hex),
        "Cloud join key fields must never be written to registry.json"
    );
    assert!(
        cloud.remote.join_keys().get("evil-cloud-key").is_none(),
        "Cloud must never trust a dynamically injected join key"
    );
    assert_eq!(
        cloud.remote.join_keys().get("prod-1"),
        TrustedKeys::for_this_build().get("prod-1"),
        "Cloud must stay strictly pinned to compile-time TrustedKeys::for_this_build()"
    );

    // Non-Cloud server trusts its own validated 32-byte joinPublicKey + joinKeyId.
    let ee_api = "https://sikemux.swishx.example";
    let ee_cfg: AuthConfig = serde_json::from_value(serde_json::json!({
        "provider": "oidc",
        "apiOrigin": ee_api,
        "appOrigin": ee_api,
        "joinPublicKey": custom_hex,
        "joinKeyId": "swishx-prod-1",
        "oidc": {
            "providerKind": "microsoft",
            "label": "Entra ID",
            "authorizeUrl": "https://sikemux.swishx.example/v1/auth/oidc/start"
        }
    }))
    .unwrap();
    let ee_entry = ServerEntry::from_origin(ee_api, None, Some(&ee_cfg), false).unwrap();
    let ee = registry.add_or_update(ee_entry, false).unwrap();

    assert_eq!(
        ee.join_signing_key(),
        Some(("swishx-prod-1".to_owned(), custom_bytes))
    );
    assert_eq!(
        ee.remote.join_keys().get("swishx-prod-1"),
        Some(&custom_bytes)
    );
    assert!(
        ee.remote.join_keys().get("prod-1").is_none(),
        "Non-Cloud server with its own join key should trust only its own key"
    );

    // Persisted registry.json restores non-Cloud join keys cleanly across restarts.
    let reloaded = ServerRegistry::new(Some(dir.path()), None);
    let reloaded_ee = reloaded.get(&ee.server_id).expect("EE server persisted");
    assert_eq!(
        reloaded_ee.remote.join_keys().get("swishx-prod-1"),
        Some(&custom_bytes)
    );

    // Malformed non-Cloud joinPublicKey or empty joinKeyId MUST fail closed (empty TrustedKeys).
    let bad_len_cfg: AuthConfig = serde_json::from_value(serde_json::json!({
        "provider": "oidc",
        "apiOrigin": ee_api,
        "appOrigin": ee_api,
        "joinPublicKey": "abcd1234",
        "joinKeyId": "swishx-bad",
        "oidc": {
            "providerKind": "microsoft",
            "label": "Entra ID",
            "authorizeUrl": "https://sikemux.swishx.example/v1/auth/oidc/start"
        }
    }))
    .unwrap();
    ee.update_from_auth_config(&bad_len_cfg);
    assert!(ee.join_signing_key().is_none());
    assert!(ee.remote.join_keys().get("swishx-bad").is_none());
    assert!(ee.remote.join_keys().get("swishx-prod-1").is_none());
    assert!(ee.remote.join_keys().get("prod-1").is_none());

    // Missing joinKeyId also fails closed.
    let missing_id_cfg: AuthConfig = serde_json::from_value(serde_json::json!({
        "provider": "oidc",
        "apiOrigin": ee_api,
        "appOrigin": ee_api,
        "joinPublicKey": custom_hex,
        "oidc": {
            "providerKind": "microsoft",
            "label": "Entra ID",
            "authorizeUrl": "https://sikemux.swishx.example/v1/auth/oidc/start"
        }
    }))
    .unwrap();
    ee.update_from_auth_config(&missing_id_cfg);
    assert!(ee.join_signing_key().is_none());
    assert!(ee.remote.join_keys().get("prod-1").is_none());
}

#[tokio::test]
async fn refresh_auth_config_acquires_and_rotates_join_keys_for_self_hosted_server() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let key_v1 = [0x7au8; 32];
    let key_v2 = [0x8bu8; 32];
    let key_v1_hex = hex::encode(key_v1);
    let key_v2_hex = hex::encode(key_v2);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://127.0.0.1:{}", addr.port());
    let origin_resp = origin.clone();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();

    let server_task = tokio::spawn(async move {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf).await;
            let n = hits_clone.fetch_add(1, Ordering::SeqCst);
            let (kid, pub_hex) = if n < 2 {
                ("selfhost-1", key_v1_hex.as_str())
            } else {
                ("selfhost-2", key_v2_hex.as_str())
            };
            let body = serde_json::json!({
                "provider": "oidc",
                "apiOrigin": origin_resp,
                "appOrigin": origin_resp,
                "joinPublicKey": pub_hex,
                "joinKeyId": kid,
                "oidc": {
                    "providerKind": "microsoft",
                    "label": "Entra ID",
                    "authorizeUrl": format!("{origin_resp}/v1/auth/oidc/start")
                }
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });

    let dir = tempfile::tempdir().expect("tempdir");
    let registry = ServerRegistry::new(Some(dir.path()), None);
    let cloud = registry.primary();
    assert!(
        !cloud.try_claim_auth_config_refresh(Duration::from_secs(60)),
        "Cloud must never claim on-demand auth config refresh"
    );

    let entry = ServerEntry::from_origin(&origin, None, None, false).unwrap();
    let ee = registry.add_or_update(entry, false).unwrap();
    assert!(ee.join_signing_key().is_none());

    // 1. Initial fetch acquires selfhost-1 and marks entry changed.
    let fetched_v1 = sikemux_accounts::auth_config::fetch_auth_config_for(&ee.api_origin(), None)
        .await
        .expect("fetch v1 auth config");
    assert!(ee.update_from_auth_config(&fetched_v1));
    registry.persist().unwrap();
    assert_eq!(
        ee.join_signing_key(),
        Some(("selfhost-1".to_owned(), key_v1))
    );
    assert_eq!(ee.remote.join_keys().get("selfhost-1"), Some(&key_v1));

    // 2. Identical config reports entry unchanged.
    let fetched_v1_again =
        sikemux_accounts::auth_config::fetch_auth_config_for(&ee.api_origin(), None)
            .await
            .expect("fetch unchanged v1 auth config");
    assert!(!ee.update_from_auth_config(&fetched_v1_again));

    // 3. Rotated key selfhost-2 updates entry and replaces trusted key in Remote.
    let fetched_v2 = sikemux_accounts::auth_config::fetch_auth_config_for(&ee.api_origin(), None)
        .await
        .expect("fetch rotated v2 auth config");
    assert!(ee.update_from_auth_config(&fetched_v2));
    registry.persist().unwrap();
    server_task.await.unwrap();
    assert_eq!(
        ee.join_signing_key(),
        Some(("selfhost-2".to_owned(), key_v2))
    );
    assert_eq!(ee.remote.join_keys().get("selfhost-2"), Some(&key_v2));
    assert!(ee.remote.join_keys().get("selfhost-1").is_none());

    // 4. Persisted rotated key survives restart.
    let reloaded = ServerRegistry::new(Some(dir.path()), None);
    let reloaded_ee = reloaded.get(&ee.server_id).unwrap();
    assert_eq!(
        reloaded_ee.remote.join_keys().get("selfhost-2"),
        Some(&key_v2)
    );

    // 5. Rate-limiter enforces cooldown per non-Cloud server.
    assert!(ee.try_claim_auth_config_refresh(Duration::from_secs(60)));
    assert!(!ee.try_claim_auth_config_refresh(Duration::from_secs(60)));
}

#[test]
fn ee_join_keys_fail_closed_and_peer_device_may_sign_is_server_scoped() {
    use sikemux_corekit::join::TrustedKeys;
    use sikemux_wire::protocol::{DeviceAccess, DeviceInfo};

    let dir = tempfile::tempdir().expect("tempdir");
    let registry = ServerRegistry::new(Some(dir.path()), None);
    let cloud = registry.primary();
    let ee_cfg = sample_oidc_auth_config(
        "https://ee.fernhill.example",
        "https://app.fernhill.example",
    );
    let ee_entry =
        ServerEntry::from_origin("https://ee.fernhill.example", None, Some(&ee_cfg), false)
            .expect("ee entry");
    let ee = registry
        .add_or_update(ee_entry, false)
        .expect("add ee server");

    // 1. Cloud remains strictly pinned to built-in prod keys; EE without a configured key fails
    // closed (empty TrustedKeys) and never falls back to Cloud keys.
    assert!(cloud.remote.join_keys().get("prod-1").is_some());
    assert!(
        ee.remote.join_keys().get("prod-1").is_none(),
        "EE server without configured join_keys must fail closed and never trust Cloud keys"
    );

    let mut ee_keys = TrustedKeys::default();
    ee_keys.insert("ee-k1", [7u8; 32]);
    ee.remote.set_join_keys(Some(ee_keys));
    assert_eq!(ee.remote.join_keys().get("ee-k1"), Some(&[7u8; 32]));
    assert!(ee.remote.join_keys().get("prod-1").is_none());

    // 2. Peer::Device signing authorization is strictly scoped to its owning server_id.
    cloud.remote.inner.locked().stored.enabled = true;
    cloud.remote.inner.locked().stored.owner = Some("user-cloud".into());
    cloud
        .remote
        .add_device(
            DeviceInfo {
                id: "dev-shared-id".into(),
                name: "Cloud Phone".into(),
                platform: "ios".into(),
                access: DeviceAccess::Full,
                paired_at: 1,
                last_seen: Some(1),
                via: None,
            },
            Some("user-cloud".into()),
            crate::server::remote::AdmittedBy::Ticket,
        )
        .expect("pair cloud phone");

    ee.remote.inner.locked().stored.enabled = true;
    ee.remote.inner.locked().stored.owner = Some("user-ee".into());
    ee.remote
        .add_device(
            DeviceInfo {
                id: "dev-ee-only".into(),
                name: "EE Phone".into(),
                platform: "ios".into(),
                access: DeviceAccess::Full,
                paired_at: 1,
                last_seen: Some(1),
                via: None,
            },
            Some("user-ee".into()),
            crate::server::remote::AdmittedBy::Ticket,
        )
        .expect("pair ee phone");

    let ee_peer = crate::server::access::Peer::Device {
        server_id: ee.server_id.as_str().to_owned(),
        id: "dev-ee-only".into(),
    };
    assert!(ee.remote.may_sign(&ee_peer).is_ok());
    assert!(
        cloud.remote.may_sign(&ee_peer).is_err(),
        "EE device must never pass Cloud may_sign"
    );

    let spoofed_server_peer = crate::server::access::Peer::Device {
        server_id: "cloud".into(),
        id: "dev-ee-only".into(),
    };
    assert!(
        ee.remote.may_sign(&spoofed_server_peer).is_err(),
        "Peer::Device with mismatched server_id must fail may_sign on EE server"
    );

    let cloud_peer_on_ee = crate::server::access::Peer::Device {
        server_id: ee.server_id.as_str().to_owned(),
        id: "dev-shared-id".into(),
    };
    assert!(
        cloud.remote.may_sign(&cloud_peer_on_ee).is_err(),
        "Peer::Device stamped with EE server_id must fail Cloud may_sign even if device id exists on Cloud"
    );
}

#[test]
fn auth_config_refresh_distinguishes_positive_negative_cooldowns_and_single_flight() {
    use super::{AuthConfigRefreshFlight, AuthConfigRefreshOutcome};
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().expect("tempdir");
    let registry = ServerRegistry::new(Some(dir.path()), None);
    let cloud = registry.primary();
    let ee_entry =
        ServerEntry::from_origin("https://sikemux.swishx.example", None, None, false).unwrap();
    let ee = registry.add_or_update(ee_entry, false).unwrap();

    let pos = Duration::from_secs(60);
    let neg = Duration::from_secs(5);
    let t0 = Instant::now();

    // Cloud never refreshes /v1/auth/config on UnknownKey.
    assert!(matches!(
        cloud.begin_auth_config_refresh_at(t0),
        AuthConfigRefreshFlight::Skipped
    ));

    // 1. First caller on EE wins the single-flight leader slot; concurrent caller coalesces.
    let (done_tx, _done_rx) = match ee.begin_auth_config_refresh_at(t0) {
        AuthConfigRefreshFlight::Leader { done_tx, done_rx } => (done_tx, done_rx),
        _ => panic!("expected Leader for initial EE refresh"),
    };
    let wait_rx = match ee.begin_auth_config_refresh_at(t0 + Duration::from_millis(50)) {
        AuthConfigRefreshFlight::Wait(rx) => rx,
        _ => panic!("expected concurrent caller to coalesce onto active flight"),
    };
    assert!(!*wait_rx.borrow());

    // 2. Failed or empty-key refresh sets the short 5s negative cooldown (NOT 60s).
    let t1 = t0 + Duration::from_millis(100);
    ee.finish_auth_config_refresh_at(t1, AuthConfigRefreshOutcome::FailedOrEmpty, pos, neg);
    let _ = done_tx.send(true);
    assert!(*wait_rx.borrow());

    assert!(
        matches!(
            ee.begin_auth_config_refresh_at(t1 + Duration::from_secs(4)),
            AuthConfigRefreshFlight::Skipped
        ),
        "negative cooldown must block anti-amplification retries within 5s"
    );

    let t2 = t1 + Duration::from_secs(5);
    let (done_tx2, _done_rx2) = match ee.begin_auth_config_refresh_at(t2) {
        AuthConfigRefreshFlight::Leader { done_tx, done_rx } => (done_tx, done_rx),
        _ => panic!("must allow retry once 5s negative cooldown elapses"),
    };

    // 3. Key-populated refresh sets the full 60s positive cooldown.
    let t3 = t2 + Duration::from_millis(100);
    ee.finish_auth_config_refresh_at(
        t3,
        AuthConfigRefreshOutcome::KeyPopulated { key_changed: true },
        pos,
        neg,
    );
    let _ = done_tx2.send(true);

    assert!(matches!(
        ee.begin_auth_config_refresh_at(t3 + Duration::from_secs(5)),
        AuthConfigRefreshFlight::Skipped
    ));
    assert!(matches!(
        ee.begin_auth_config_refresh_at(t3 + Duration::from_secs(59)),
        AuthConfigRefreshFlight::Skipped
    ));
    assert!(matches!(
        ee.begin_auth_config_refresh_at(t3 + Duration::from_secs(60)),
        AuthConfigRefreshFlight::Leader { .. }
    ));
}
