//! Multi-server management RPC handlers (`servers.*`).
//!
//! Additive RPC surface layered over `ServerRegistry` so desktop UI and mobile clients can list,
//! discover, add, sign into, sign out of, and remove `0..N` simultaneous Sikemux servers (Cloud +
//! self-hosted Enterprise) without breaking legacy single-account RPCs.

use std::path::Path;
use std::sync::Arc;

use sikemux_accounts::auth_config::{fetch_auth_config_for, validate_api_url};
use sikemux_accounts::discovery::{
    discover_by_deep_link, discover_by_email, discover_by_url, DiscoverySource,
};
use sikemux_accounts::ServerId;
use sikemux_calls::servers::{
    ServerDiscoveryPreview, ServerIdParams, ServerSignInPage, ServersAddParams,
    ServersDiscoverParams, ServersSignInParams,
};
use sikemux_view::device::ServerAccountView;

use super::access::Peer;
use super::account;
use super::changed::{ChangedCore, Topic, What};
use super::hooks;
use super::parts::Parts;
use super::registry::{RemovedServer, ServerContext, ServerEntry};
use super::remote;
use super::remote_state::RemoteParts;
use super::share;
use super::{Core, CoreError, CoreResult};

fn source_label(source: DiscoverySource) -> &'static str {
    match source {
        DiscoverySource::CloudDefault => "cloud_default",
        DiscoverySource::DirectUrl => "direct_url",
        DiscoverySource::DeepLink => "deep_link",
        DiscoverySource::DnsTxt => "dns_txt",
        DiscoverySource::WellKnown => "well_known",
    }
}

fn non_empty_trimmed(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn resolve_server(core: &Core, server_id: &str) -> CoreResult<Arc<ServerContext>> {
    let parsed = ServerId::parse_id(server_id)
        .ok_or_else(|| CoreError::from("That server identifier is not valid."))?;
    core.servers()
        .get(&parsed)
        .ok_or_else(|| CoreError::from("That server is no longer configured."))
}

async fn ensure_runtime_started(core: &Arc<Core>, server: &Arc<ServerContext>) {
    if server.remote.loaded() {
        return;
    }
    let Some(rt) = core.servers().runtime() else {
        return;
    };
    remote::start_server(
        core,
        server,
        &rt.socket,
        rt.direct_only,
        rt.secret_store,
        Some(server.api_origin()),
    )
    .await;
}

/// `servers.list`: returns PII-free `ServerAccountView` projections for every configured server.
pub(crate) fn list(core: &Core) -> Vec<ServerAccountView> {
    core.servers().views()
}

/// `servers.discover`: discovers a server by `deepLink`, `url`, or `email` (DNS TXT + `.well-known`)
/// and returns its `/v1/auth/config` preview for user confirmation. Never mutates `ServerRegistry`.
pub(crate) async fn discover(
    core: &Core,
    params: ServersDiscoverParams,
) -> CoreResult<ServerDiscoveryPreview> {
    let ca_path = non_empty_trimmed(params.extra_ca_certs.as_deref());
    let ca_ref = ca_path.as_deref().map(Path::new);

    let discovered = if let Some(deep_link) = non_empty_trimmed(params.deep_link.as_deref()) {
        discover_by_deep_link(&deep_link, ca_ref)
            .await
            .map_err(CoreError::from)?
    } else if let Some(url) = non_empty_trimmed(params.url.as_deref()) {
        discover_by_url(&url, ca_ref)
            .await
            .map_err(CoreError::from)?
    } else if let Some(email) = non_empty_trimmed(params.email.as_deref()) {
        discover_by_email(&email, ca_ref)
            .await
            .map_err(CoreError::from)?
    } else {
        return Err(CoreError::from(
            "servers.discover requires one of `deepLink`, `url`, or `email`",
        ));
    };

    let server_name = discovered.server_name.clone().unwrap_or_else(|| {
        if discovered.server_id.is_cloud() {
            "Sikemux Cloud".to_owned()
        } else {
            url::Url::parse(&discovered.api_origin)
                .ok()
                .and_then(|parsed| parsed.host_str().map(str::to_owned))
                .unwrap_or_else(|| discovered.server_id.as_str().to_owned())
        }
    });
    let already_added = core.servers().get(&discovered.server_id).is_some();

    Ok(ServerDiscoveryPreview {
        server_id: discovered.server_id.as_str().to_owned(),
        server_name,
        api_origin: discovered.api_origin,
        app_origin: discovered.app_origin,
        icon_url: discovered.icon_url,
        auth_mode: discovered.auth_config.provider_name().to_owned(),
        provider_kind: discovered
            .auth_config
            .oidc_provider_kind()
            .map(str::to_owned),
        provider_label: discovered.auth_config.provider_label().map(str::to_owned),
        allowed_domains: discovered.auth_config.allowed_domains().to_vec(),
        already_added,
        source: source_label(discovered.source).to_owned(),
    })
}

/// `servers.add`: validates `url`, probes `GET <url>/v1/auth/config`, registers (or updates) an
/// isolated `ServerContext` in `ServerRegistry`, initializes its runtime host key/plane if the core
/// is already running, and returns its `ServerAccountView`.
pub(crate) async fn add(
    core: &Arc<Core>,
    params: ServersAddParams,
) -> CoreResult<ServerAccountView> {
    let normalized = validate_api_url(&params.url).map_err(CoreError::from)?;
    let server_id =
        ServerId::from_origin(&normalized).map_err(|error| CoreError::from(error.to_string()))?;
    let known = core.servers().get(&server_id);
    let ca_path = non_empty_trimmed(params.extra_ca_certs.as_deref())
        .or_else(|| known.and_then(|server| server.extra_ca_certs()));

    let auth_config =
        match fetch_auth_config_for(&normalized, ca_path.as_deref().map(Path::new)).await {
            Ok(config) => Some(config),
            Err(error) => {
                if !server_id.is_cloud() {
                    return Err(CoreError::from(error));
                }
                None
            }
        };

    let make_primary = params.make_primary.unwrap_or(false);
    let entry = ServerEntry::from_origin(&normalized, ca_path, auth_config.as_ref(), make_primary)?;
    let _lifecycle = core.servers().lifecycle_lock(&server_id).lock_owned().await;
    let server = core.servers().add_or_update(entry, make_primary)?;
    ensure_runtime_started(core, &server).await;
    core.changed(What::Read(Topic::Account));
    Ok(server.to_view())
}

/// `servers.sign_in`: initiates Clerk or OIDC PKCE loopback sign-in for `server_id` (or adds and
/// signs into `url`). Multiple servers can run sign-in flows simultaneously.
pub(crate) async fn sign_in(
    core: &Arc<Core>,
    params: ServersSignInParams,
    peer: Peer,
) -> CoreResult<ServerSignInPage> {
    let target_id = if let Some(server_id) = non_empty_trimmed(params.server_id.as_deref()) {
        ServerId::parse_id(&server_id)
            .ok_or_else(|| CoreError::from("That server identifier is not valid."))?
    } else if let Some(url) = non_empty_trimmed(params.url.as_deref()) {
        let view = add(
            core,
            ServersAddParams {
                url,
                extra_ca_certs: params.extra_ca_certs,
                make_primary: Some(false),
            },
        )
        .await?;
        ServerId::parse_id(&view.server_id)
            .ok_or_else(|| CoreError::from("That server identifier is not valid."))?
    } else {
        core.servers().primary().server_id.clone()
    };

    let _lifecycle = core.servers().lifecycle_lock(&target_id).lock_owned().await;
    let server = core
        .servers()
        .get(&target_id)
        .ok_or_else(|| CoreError::from("That server is no longer configured."))?;

    ensure_runtime_started(core, &server).await;
    let page = account::sign_in_on(core, &server, peer).await?;
    Ok(ServerSignInPage {
        server_id: server.server_id.as_str().to_owned(),
        url: page.url,
    })
}

/// `servers.sign_in_finish`: waits for the in-flight browser sign-in on `server_id` to complete,
/// connects its `/v1/hooks/live` plane, and returns its updated `ServerAccountView`.
pub(crate) async fn sign_in_finish(
    core: &Arc<Core>,
    params: ServerIdParams,
) -> CoreResult<ServerAccountView> {
    let server = resolve_server(core, &params.server_id)?;
    let _account = account::sign_in_finished_on(&server).await?;
    core.org_catalog_sync()
        .clear_etags_for_server(&server.server_id);
    // Whoever waited for this asks for the organizations' projects next.
    if let Some(orgs) = account::read_orgs_on(core, &server).await {
        let (core, server) = (core.clone(), server.clone());
        sikemux_base::runtime::spawn_task(async move {
            account::fetch_org_logos_on(&core, &server, orgs).await
        });
    }
    hooks::connect_on(core, server.clone());
    super::triggers::push_reminders::sync_all_active_for_server_async(
        core,
        Some(&server.server_id),
    );
    core.changed(What::Read(Topic::Account));
    Ok(server.to_view())
}

/// `servers.sign_in_cancel`: cancels an in-flight sign-in on `server_id`.
pub(crate) fn sign_in_cancel(core: &Core, params: ServerIdParams) -> CoreResult<()> {
    let server = resolve_server(core, &params.server_id)?;
    account::cancel_sign_in_on(&server);
    Ok(())
}

/// `servers.sign_out`: signs this host out of `server_id`, disconnects its hooks and share sockets,
/// and clears its cached Org Vault state without disturbing any other server.
pub(crate) async fn sign_out(
    core: &Arc<Core>,
    params: ServerIdParams,
    peer: &Peer,
) -> CoreResult<()> {
    let server_id = ServerId::parse_id(&params.server_id)
        .ok_or_else(|| CoreError::from("That server identifier is not valid."))?;
    let _lifecycle = core.servers().lifecycle_lock(&server_id).lock_owned().await;
    let server = core
        .servers()
        .get(&server_id)
        .ok_or_else(|| CoreError::from("That server is no longer configured."))?;
    hooks::disconnect_server(core, &server.server_id);
    share::stop_all_on(core, &server);
    account::sign_out_on(core, &server, peer).await?;
    core.vault().orgs().clear_server(&server.server_id);
    core.org_catalog_sync().clear_server(&server.server_id);
    super::memory::mirror::wipe_server(core, server.server_id.as_str());
    core.changed(What::Read(Topic::Account));
    Ok(())
}

async fn finish_detached_remove(core: &Arc<Core>, server: &Arc<ServerContext>) {
    let server_id = &server.server_id;
    if core.servers().get(server_id).is_some() {
        remote::stop_detached_server(core, server).await;
        return;
    }

    remote::teardown_server(core, server).await;
    if core.servers().get(server_id).is_some() {
        return;
    }

    core.vault().orgs().clear_server(server_id);
    core.org_catalog_sync().clear_server(server_id);
    super::memory::mirror::wipe_server(core, server_id.as_str());

    if let Some(root_dir) = &server.root_dir {
        let _ = tokio::fs::remove_dir_all(root_dir).await;
    }
}

/// `servers.remove`: cleanly tears down `server_id`'s entire isolated plane (`iroh::Endpoint`,
/// `/v1/live`, `/v1/share`, `/v1/hooks/live`, Ed25519 host key, direct peer cache, Org Vault
/// cache, and `<data_dir>/servers/<server_id>/` files) without touching any other server.
///
/// Serializes per-`server_id` lifecycle against `add`/`sign_in`/`sign_out` and succeeds
/// idempotently if `server_id` was already removed, while guarding post-await shared storage wipes
/// so a re-added server or sole-Cloud fallback can never be wiped by an earlier removal.
pub(crate) async fn remove(
    core: &Arc<Core>,
    params: ServerIdParams,
    peer: &Peer,
) -> CoreResult<()> {
    let server_id = ServerId::parse_id(&params.server_id)
        .ok_or_else(|| CoreError::from("That server identifier is not valid."))?;
    let _lifecycle = core.servers().lifecycle_lock(&server_id).lock_owned().await;

    match core.servers().detach_for_remove(&server_id)? {
        RemovedServer::NotFound => Ok(()),
        RemovedServer::SoleRemaining(server) => {
            // Cloud is the sole server: tear down and wipe the old plane before swapping in the
            // clean fallback Cloud slot so the fallback never shares cleanup with the removed one.
            core.org_catalog_sync().clear_server(&server_id);
            account::cancel_sign_in_on(&server);
            hooks::disconnect_server(core, &server_id);
            share::stop_all_on(core, &server);

            let _ = account::sign_out_on(core, &server, peer).await;
            remote::teardown_server(core, &server).await;
            core.vault().orgs().clear_server(&server_id);
            core.org_catalog_sync().clear_server(&server_id);
            super::memory::mirror::wipe_server(core, server_id.as_str());

            if let Some(root_dir) = &server.root_dir {
                let _ = tokio::fs::remove_dir_all(root_dir).await;
            }

            let _ = core.servers().remove(&server_id)?;
            core.changed(What::Read(Topic::Account));
            super::org_catalog::sync::wake(core);
            Ok(())
        }
        RemovedServer::Detached(server) => {
            core.org_catalog_sync().clear_server(&server_id);
            core.changed(What::Read(Topic::Account));
            super::org_catalog::sync::wake(core);

            account::cancel_sign_in_on(&server);
            hooks::disconnect_server(core, &server_id);
            share::stop_all_on(core, &server);

            // Best-effort server-side deregistration so removing an offline/decommissioned server still succeeds.
            let _ = account::sign_out_on(core, &server, peer).await;

            finish_detached_remove(core, &server).await;

            core.changed(What::Read(Topic::Account));
            super::org_catalog::sync::wake(core);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::workspace::{self, AddProjectParamsExt};
    use crate::server::ServerCore;
    use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
    use sikemux_view::workspace::SpaceInfo;

    #[tokio::test(flavor = "multi_thread")]
    async fn server_for_project_routes_strictly_by_org_server_with_zero_cloud_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let cloud_proj = dir.path().join("cloud-repo");
        let ee_proj = dir.path().join("ee-repo");
        let solo_proj = dir.path().join("solo-repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&cloud_proj).unwrap();
        std::fs::create_dir_all(&ee_proj).unwrap();
        std::fs::create_dir_all(&solo_proj).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();

        let cloud = core.servers().primary();
        let ee_entry =
            ServerEntry::from_origin("https://sikemux.fernhill.example", None, None, false)
                .unwrap();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        let ee_org = ee.canonical_org_id("org_fernhill");

        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: "sp-cloud".into(),
                        name: "Cloud Org".into(),
                        icon: "building".into(),
                        browser_profile: None,
                        org_id: Some("org_cloud".into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: "sp-ee".into(),
                        name: "Fernhill".into(),
                        icon: "building".into(),
                        browser_profile: None,
                        org_id: Some(ee_org),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                ],
            },
        )
        .unwrap();

        let cloud_info = workspace::add_project(&core, AddProjectParams::at(cloud_proj.clone()))
            .await
            .unwrap();
        workspace::update_project(
            &core,
            UpdateProjectParams::space(cloud_info.id, Some("sp-cloud".into())),
        )
        .unwrap();
        let ee_info = workspace::add_project(&core, AddProjectParams::at(ee_proj.clone()))
            .await
            .unwrap();
        workspace::update_project(
            &core,
            UpdateProjectParams::space(ee_info.id, Some("sp-ee".into())),
        )
        .unwrap();
        let _solo_info = workspace::add_project(&core, AddProjectParams::at(solo_proj.clone()))
            .await
            .unwrap();

        assert_eq!(
            crate::server::shares::server_for_project(&core, &cloud_proj)
                .unwrap()
                .server_id,
            cloud.server_id
        );
        assert_eq!(
            crate::server::shares::server_for_project(&core, &ee_proj)
                .unwrap()
                .server_id,
            ee.server_id
        );
        assert_eq!(
            crate::server::shares::server_for_project(&core, &solo_proj)
                .unwrap()
                .server_id,
            cloud.server_id
        );

        // Removing the EE server MUST cause EE project routing to error — NEVER fall back to Cloud!
        core.servers().remove(&ee.server_id).unwrap();
        assert!(crate::server::shares::server_for_project(&core, &ee_proj).is_err());
        assert_eq!(
            crate::server::shares::server_for_project(&core, &cloud_proj)
                .unwrap()
                .server_id,
            cloud.server_id
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn server_for_project_canonicalizes_symlinked_paths_without_cloud_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let real_root = dir.path().join("real");
        let ee_space_proj = real_root.join("ee-space-repo");
        let ee_space_nested = ee_space_proj.join("crates/app");
        let ee_shared_proj = real_root.join("ee-shared-repo");
        let link_root = dir.path().join("link");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&ee_space_nested).unwrap();
        std::fs::create_dir_all(&ee_shared_proj).unwrap();
        std::os::unix::fs::symlink(&real_root, &link_root).unwrap();

        let ee_space_via_link = link_root.join("ee-space-repo");
        let ee_nested_via_link = link_root.join("ee-space-repo/crates/app");
        let ee_shared_via_link = link_root.join("ee-shared-repo");

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let cloud = core.servers().primary();
        let ee_entry =
            ServerEntry::from_origin("https://sikemux.fernhill.example", None, None, false)
                .unwrap();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        let ee_org = ee.canonical_org_id("org_fernhill");

        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "sp-ee".into(),
                    name: "Fernhill".into(),
                    icon: "building".into(),
                    browser_profile: None,
                    org_id: Some(ee_org.clone()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        // Bind via symlink path, look up via both symlink and canonical path (plus a nested dir).
        let ee_info =
            workspace::add_project(&core, AddProjectParams::at(ee_space_via_link.clone()))
                .await
                .unwrap();
        workspace::update_project(
            &core,
            UpdateProjectParams::space(ee_info.id, Some("sp-ee".into())),
        )
        .unwrap();

        use crate::server::workspace_state::WorkspaceParts;
        // Bind an active org-catalog project via canonical path, look up via symlink path.
        let shared_info =
            workspace::add_project(&core, AddProjectParams::at(ee_shared_proj.clone()))
                .await
                .unwrap();
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == shared_info.id) {
                    p.identity = Some(sikemux_view::workspace::org_project_identity(
                        &ee_org,
                        "op-shared",
                    ));
                    p.org_project = Some(sikemux_view::org_catalog::OrgProjectLink {
                        org_id: ee_org.clone(),
                        org_name: None,
                        org_logo: None,
                        org_project_id: "op-shared".into(),
                        slug: "shared".into(),
                        role: sikemux_calls::org_catalog::ProjectRole::Contributor,
                        can_write: true,
                        can_manage: false,
                        can_approve_production: false,
                        git_permission: sikemux_calls::org_catalog::GitPermission::Write,
                        org_sync_state: sikemux_view::org_catalog::OrgSyncState::Active,
                        execution_policy: None,
                        access_source: Some(
                            sikemux_calls::org_catalog::ProjectAccessSource::Direct,
                        ),
                        via_break_glass: false,
                        vault_epoch: Some(1),
                        last_synced_at: Some(1),
                        paused: false,
                        discoverable: false,
                        pending_server_move: None,
                    });
                }
                Ok(())
            })
            .unwrap();

        for path in [
            ee_space_proj.as_path(),
            ee_space_via_link.as_path(),
            ee_nested_via_link.as_path(),
            ee_shared_proj.as_path(),
            ee_shared_via_link.as_path(),
        ] {
            assert_eq!(
                crate::server::shares::server_for_project(&core, path)
                    .unwrap()
                    .server_id,
                ee.server_id,
                "path {path:?} must resolve to the EE org server"
            );
        }

        // Non-existent paths fall back cleanly without panicking or failing canonicalization.
        let missing = dir.path().join("does-not-exist-yet");
        assert_eq!(
            crate::server::shares::server_for_project(&core, &missing)
                .unwrap()
                .server_id,
            cloud.server_id
        );

        // Removing the EE server MUST fail for symlinked EE paths rather than falling back to Cloud.
        core.servers().remove(&ee.server_id).unwrap();
        assert!(crate::server::shares::server_for_project(&core, &ee_space_via_link).is_err());
        assert!(crate::server::shares::server_for_project(&core, &ee_nested_via_link).is_err());
        assert!(crate::server::shares::server_for_project(&core, &ee_shared_via_link).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn device_view_account_tracks_newly_promoted_primary_server() {
        use crate::server::device_view::DeviceViewCore;
        use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        // Fresh install starts with signed-out Cloud as primary.
        assert!(core.build_device_view().0.account.is_none());

        // New member signs into self-hosted EE server and promotes it to primary (make_server_default).
        let ee_entry =
            ServerEntry::from_origin("https://api.sikemux.swishx.com", None, None, true).unwrap();
        let ee = core.servers().add_or_update(ee_entry, true).unwrap();
        let swishx_org = ee.canonical_org_id("org_swishx");
        ee.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            orgs: vec![AccountOrg {
                id: swishx_org.clone(),
                name: "SwishX".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: Some("8ca15963-d1ba-4590-892e-db18bce7fac1".into()),
            }],
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
        });

        let (view, _) = core.build_device_view();
        let account = view
            .account
            .expect("DeviceView.account must reflect the newly promoted primary server");
        assert_eq!(account.orgs.len(), 1);
        assert_eq!(account.orgs[0].id, swishx_org);
        assert_eq!(
            account.orgs[0].logo.as_deref(),
            Some("8ca15963-d1ba-4590-892e-db18bce7fac1")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn remove_is_idempotent_clears_catalog_cache_and_hides_raw_server_ids() {
        use sikemux_calls::org_catalog::{
            BitbucketLocalMode, OrgCatalogResponse, ProjectCreationPolicy,
        };
        use sikemux_view::device::OrgRole;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let ee_entry =
            ServerEntry::from_origin("https://api.sikemux.swishx.com", None, None, false).unwrap();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        let ee_id = ee.server_id.as_str().to_owned();
        let ee_org = ee.canonical_org_id("b76b693f-80fb-4048-a6cb-335a6d71610f");

        core.org_catalog_sync().store_cached(
            ee_org.clone(),
            OrgCatalogResponse {
                org_id: ee_org.clone(),
                org_role: OrgRole::Member,
                can_create_projects: true,
                project_creation: ProjectCreationPolicy::EveryMember,
                bitbucket_local_mode: BitbucketLocalMode::Proxy,
                org_vcs_boundaries: Vec::new(),
                revocation_epoch: 1,
                projects: Vec::new(),
            },
            Some("\"etag-swishx\"".into()),
            1_000,
        );
        assert!(core.org_catalog_sync().cached(&ee_org).is_some());

        // Concurrent and repeated removals must all succeed cleanly without error.
        let peer_a = Peer::Local;
        let peer_b = Peer::Local;
        let (first, second) = tokio::join!(
            remove(
                &core,
                ServerIdParams {
                    server_id: ee_id.clone(),
                },
                &peer_a,
            ),
            remove(
                &core,
                ServerIdParams {
                    server_id: ee_id.clone(),
                },
                &peer_b,
            ),
        );
        first.expect("first remove must succeed");
        second.expect("concurrent duplicate remove must succeed idempotently");
        remove(
            &core,
            ServerIdParams {
                server_id: ee_id.clone(),
            },
            &Peer::Local,
        )
        .await
        .expect("subsequent remove on already-removed server must succeed idempotently");

        assert!(core.servers().get(&ee.server_id).is_none());
        assert!(
            core.org_catalog_sync().cached(&ee_org).is_none(),
            "removing a server must clear its cached org catalogs"
        );

        // Non-remove calls against a missing or invalid server ID must never leak raw `srv_...` IDs.
        let missing_err = sign_in_cancel(
            &core,
            ServerIdParams {
                server_id: ee_id.clone(),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(
            !missing_err.contains(&ee_id) && !missing_err.contains("srv_"),
            "missing-server error leaked internal ID: {missing_err}"
        );

        let invalid_err = sign_in_cancel(
            &core,
            ServerIdParams {
                server_id: "srv_not_valid_token".into(),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(
            !invalid_err.contains("srv_not_valid_token") && !invalid_err.contains("srv_"),
            "invalid-server error leaked internal ID: {invalid_err}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn remove_guards_readded_server_and_serializes_lifecycle() {
        use sikemux_calls::org_catalog::{
            BitbucketLocalMode, OrgCatalogResponse, ProjectCreationPolicy,
        };
        use sikemux_view::device::OrgRole;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let origin = "https://sikemux-api.readd.example";
        let ee_entry = ServerEntry::from_origin(origin, None, None, false).unwrap();
        let old_server = core
            .servers()
            .add_or_update(ee_entry.clone(), false)
            .unwrap();
        let ee_id = old_server.server_id.clone();
        let ee_org = old_server.canonical_org_id("org-readd");

        // Simulate a server detached by `remove()` and re-added with the exact same origin
        // before post-await cleanup resumes: `finish_detached_remove` must leave the live
        // re-added server's root_dir and cached catalog completely intact.
        let detached = match core.servers().detach_for_remove(&ee_id).unwrap() {
            RemovedServer::Detached(ctx) => ctx,
            _ => panic!("expected detached EE server"),
        };
        let readded = core.servers().add_or_update(ee_entry, false).unwrap();
        let live_marker = readded.root_dir.as_ref().unwrap().join("live.txt");
        std::fs::create_dir_all(live_marker.parent().unwrap()).unwrap();
        std::fs::write(&live_marker, b"keep-me").unwrap();
        core.org_catalog_sync().store_cached(
            ee_org.clone(),
            OrgCatalogResponse {
                org_id: ee_org.clone(),
                org_role: OrgRole::Member,
                can_create_projects: true,
                project_creation: ProjectCreationPolicy::EveryMember,
                bitbucket_local_mode: BitbucketLocalMode::Proxy,
                org_vcs_boundaries: Vec::new(),
                revocation_epoch: 1,
                projects: Vec::new(),
            },
            Some("\"etag-live\"".into()),
            1_000,
        );

        finish_detached_remove(&core, &detached).await;
        assert!(
            live_marker.exists(),
            "stale detached remove must not wipe root_dir of a re-added server"
        );
        assert!(
            core.org_catalog_sync().cached(&ee_org).is_some(),
            "stale detached remove must not wipe catalog cache of a re-added server"
        );

        // Per-server lifecycle lock must serialize `remove()` behind any active lifecycle owner.
        let hold = core.servers().lifecycle_lock(&ee_id).lock_owned().await;
        let core_clone = core.clone();
        let id_str = ee_id.as_str().to_owned();
        let remove_task = tokio::spawn(async move {
            remove(
                &core_clone,
                ServerIdParams { server_id: id_str },
                &Peer::Local,
            )
            .await
        });
        tokio::task::yield_now().await;
        assert!(
            core.servers().get(&ee_id).is_some(),
            "remove must wait for per-server lifecycle lock before detaching"
        );
        drop(hold);
        remove_task
            .await
            .unwrap()
            .expect("serialized remove must succeed");
        assert!(core.servers().get(&ee_id).is_none());
        assert!(
            !live_marker.exists(),
            "completed remove must delete root_dir when server is still detached"
        );
        assert!(core.org_catalog_sync().cached(&ee_org).is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn remove_sole_cloud_wipes_old_plane_before_inserting_fallback() {
        use sikemux_calls::org_catalog::{
            BitbucketLocalMode, OrgCatalogResponse, ProjectCreationPolicy,
        };
        use sikemux_view::device::OrgRole;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        assert_eq!(core.servers().list().len(), 1);
        let old_cloud = core.servers().primary();
        assert!(old_cloud.is_cloud());

        let old_marker = old_cloud.root_dir.as_ref().unwrap().join("stale.txt");
        std::fs::create_dir_all(old_marker.parent().unwrap()).unwrap();
        std::fs::write(&old_marker, b"stale").unwrap();
        core.org_catalog_sync().store_cached(
            "org-cloud".into(),
            OrgCatalogResponse {
                org_id: "org-cloud".into(),
                org_role: OrgRole::Member,
                can_create_projects: true,
                project_creation: ProjectCreationPolicy::EveryMember,
                bitbucket_local_mode: BitbucketLocalMode::Proxy,
                org_vcs_boundaries: Vec::new(),
                revocation_epoch: 1,
                projects: Vec::new(),
            },
            Some("\"etag-cloud\"".into()),
            1_000,
        );

        remove(
            &core,
            ServerIdParams {
                server_id: ServerId::cloud().as_str().to_owned(),
            },
            &Peer::Local,
        )
        .await
        .expect("removing sole cloud server must succeed");

        assert!(
            !old_marker.exists(),
            "sole cloud removal must wipe old plane files before fallback is active"
        );
        assert!(
            core.org_catalog_sync().cached("org-cloud").is_none(),
            "sole cloud removal must clear old cloud catalog cache"
        );
        let fallback = core
            .servers()
            .get(&ServerId::cloud())
            .expect("sole cloud removal keeps a fresh signed-out fallback cloud slot");
        assert!(
            !Arc::ptr_eq(&old_cloud, &fallback),
            "fallback cloud must be a fresh ServerContext distinct from the removed one"
        );
    }
}
