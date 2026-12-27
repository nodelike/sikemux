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
    assert_eq!(raw_cloud, "org_eng");

    let (resolved_ee, raw_ee) = registry.for_org_str(&ee_canon).unwrap();
    assert_eq!(resolved_ee.server_id, ee.server_id);
    assert_eq!(raw_ee, "org_eng");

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
