use super::*;
use crate::accounts::protocol::{OrgShareList, ShareMember, ShareRegistry, SharedProject};
use crate::server::workspace::{
    add_project, set_spaces, update_project, AddProjectParams, AddProjectParamsExt, SpacesParams,
    UpdateProjectParams,
};
use crate::server::ServerCore;
use sikemux_calls::org_catalog::{GitPermission, ProjectAccessSource, ProjectRole};
use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
use sikemux_view::org_catalog::{OrgProjectLink, OrgSyncState};
use sikemux_view::workspace::{org_project_identity, ProjectInfo, SpaceInfo};

#[test]
fn org_space_and_project_keys_isolate_non_cloud_servers_and_preserve_cloud_compatibility() {
    let raw_uuid = "550e8400-e29b-41d4-a716-446655440000";
    let upper_uuid = "550E8400-E29B-41D4-A716-446655440000";
    let expected_cloud_space = key(&format!("org-space:{raw_uuid}"));
    assert_eq!(org_space_key_str(raw_uuid), expected_cloud_space);
    assert_eq!(org_space_key_str(upper_uuid), expected_cloud_space);
    assert_eq!(
        org_space_key_str(&format!("cloud/{raw_uuid}")),
        expected_cloud_space
    );

    let raw = RawOrgId::parse(upper_uuid).unwrap();
    let ee_a = ServerId::parse_id("srv_2a722a2712da58dc").unwrap();
    let ee_b = ServerId::parse_id("srv_9b811c0034fe11ab").unwrap();

    // Non-Cloud EE servers include server_id in the SHA-256 preimage and normalize UUID case.
    let expected_ee_a_space = key(&format!("org-space:{}:{raw_uuid}", ee_a.as_str()));
    let expected_ee_b_space = key(&format!("org-space:{}:{raw_uuid}", ee_b.as_str()));
    assert_eq!(
        org_space_key_str(&format!("srv_2a722a2712da58dc/{raw_uuid}")),
        expected_ee_a_space
    );
    assert_eq!(
        org_space_key_str(&format!("srv_2a722a2712da58dc/{upper_uuid}")),
        expected_ee_a_space
    );
    assert_eq!(org_space_key(&raw, &ee_a), expected_ee_a_space);
    assert_eq!(
        org_space_key_for_canonical(&CanonicalOrgId::from_parts(&ee_a, &raw)),
        expected_ee_a_space
    );
    assert_eq!(org_space_key(&raw, &ee_b), expected_ee_b_space);

    // Two EE servers with identical raw org IDs MUST produce distinct org_space_key hashes,
    // and neither collides with Cloud.
    assert_ne!(expected_ee_a_space, expected_ee_b_space);
    assert_ne!(expected_ee_a_space, expected_cloud_space);
    assert_ne!(expected_ee_b_space, expected_cloud_space);

    // org_project_key stays pinned to the cross-repo server/protocol golden vector
    // (`sha256("orgproj:<normalized_raw_org>:<id>")`) so MIT TS, EE TS, and Rust derive
    // identical per-server vault entry IDs while local stores prefix canonical `ServerId`.
    let cloud_proj = org_project_key_str(raw_uuid, "op-shared");
    let ee_a_proj = org_project_key(&raw, &ee_a, "op-shared");
    assert_eq!(cloud_proj, key(&format!("orgproj:{raw_uuid}:op-shared")));
    assert_eq!(ee_a_proj, cloud_proj);

    // Non-UUID EE org IDs normalize case while Cloud Clerk org IDs stay case-sensitive.
    assert_eq!(
        org_project_key_str(&format!("{}/ORG_Mixed", ee_a.as_str()), "op-shared"),
        org_project_key_str(&format!("{}/org_mixed", ee_a.as_str()), "op-shared")
    );
    assert_ne!(
        org_project_key_str("ORG_Mixed", "op-shared"),
        org_project_key_str("org_mixed", "op-shared")
    );

    // Cloud Clerk org IDs preserve case for compatibility with existing Cloud peers.
    assert_ne!(
        org_space_key_str("org_2AbCdEf"),
        org_space_key_str("org_2abcdef")
    );
    assert_eq!(
        org_space_key_str("org_2AbCdEf"),
        key("org-space:org_2AbCdEf")
    );
}

fn make_org_link(org_id: &str, op_id: &str, state: OrgSyncState) -> OrgProjectLink {
    OrgProjectLink {
        org_id: org_id.into(),
        org_name: None,
        org_logo: None,
        org_project_id: op_id.into(),
        slug: op_id.into(),
        role: ProjectRole::Contributor,
        can_write: state == OrgSyncState::Active,
        can_manage: false,
        can_approve_production: false,
        git_permission: if state == OrgSyncState::Active {
            GitPermission::Write
        } else {
            GitPermission::Read
        },
        org_sync_state: state,
        execution_policy: None,
        access_source: Some(ProjectAccessSource::Direct),
        via_break_glass: false,
        vault_epoch: Some(1),
        last_synced_at: Some(100),
        paused: false,
        discoverable: false,
        pending_server_move: None,
    }
}

fn stand_in_org(core: &Core, org_id: &str, name: &str) {
    core.servers().primary().account.stand_in(AccountInfo {
        name: Some("Kishore".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
        orgs: vec![AccountOrg {
            id: org_id.into(),
            name: name.into(),
            role: OrgRole::Owner,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn uncataloged_revoked_and_archived_org_repos_never_auto_connect_or_share() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let uncataloged = dir.path().join("columbus");
    let revoked_dir = dir.path().join("revoked-proj");
    let archived_dir = dir.path().join("archived-proj");
    for p in [&data, &uncataloged, &revoked_dir, &archived_dir] {
        std::fs::create_dir_all(p).unwrap();
    }

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    stand_in_org(&core, "org-acme", "Acme");

    let uncat_proj = add_project(&core, AddProjectParams::at(uncataloged.clone()))
        .await
        .unwrap();
    let rev_proj = add_project(&core, AddProjectParams::at(revoked_dir.clone()))
        .await
        .unwrap();
    let arch_proj = add_project(&core, AddProjectParams::at(archived_dir.clone()))
        .await
        .unwrap();

    // Even if git identities match an org remote and a teammate shares that remote hash in
    // ShareRegistry, uncataloged repos (e.g. columbus) must NEVER auto-connect or emit share keys.
    let columbus_id = "github.com/acme/columbus".to_owned();
    set_identities(
        &core,
        &[(
            uncat_proj.path.clone(),
            Some(ProjectIdentities::Single(columbus_id.clone())),
        )],
    );
    // Even if a stale legacy `board.settings.shared_with` exists on disk, core ignores it.
    crate::server::board::person_share(
        &core,
        uncat_proj.path.to_string_lossy().into_owned(),
        Some("org-acme".into()),
    )
    .await
    .unwrap();

    core.workspaces()
        .mutate_projects(|projects, _, _| {
            for p in projects.iter_mut() {
                if p.id == rev_proj.id {
                    p.identity = Some(org_project_identity("org-acme", "op-revoked"));
                    p.org_project = Some(make_org_link(
                        "org-acme",
                        "op-revoked",
                        OrgSyncState::Revoked,
                    ));
                } else if p.id == arch_proj.id {
                    p.identity = Some(org_project_identity("org-acme", "op-archived"));
                    p.org_project = Some(make_org_link(
                        "org-acme",
                        "op-archived",
                        OrgSyncState::Archived,
                    ));
                }
            }
            Ok(())
        })
        .unwrap();

    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: "org-acme".into(),
            members: vec![ShareMember {
                id: "member-alex".into(),
                name: "Alex".into(),
                image_url: None,
                you: false,
                online: Some(true),
                hosts: None,
            }],
            shares: vec![
                SharedProject {
                    project: key(&columbus_id),
                    member: "member-alex".into(),
                    host: "host-alex".into(),
                },
                SharedProject {
                    project: org_project_key_str("org-acme", "op-revoked"),
                    member: "member-alex".into(),
                    host: "host-alex".into(),
                },
                SharedProject {
                    project: org_project_key_str("org-acme", "op-archived"),
                    member: "member-alex".into(),
                    host: "host-alex".into(),
                },
            ],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });

    for path in [&uncat_proj.path, &rev_proj.path, &arch_proj.path] {
        let folder = path.to_string_lossy();
        assert!(
            project_shared_org(&core, &folder).is_none(),
            "{folder} must not have a project org link"
        );
        assert!(
            share_keys(&core, path).is_empty(),
            "{folder} must not emit outbound share keys"
        );
        assert!(
            crate::server::peer::teammates_of(&core, &folder).is_empty(),
            "{folder} must not surface org teammates"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn boundary_org_and_project_org_link_stay_strictly_separated() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let local_in_org_space = dir.path().join("local-scratch");
    let active_org_dir = dir.path().join("studio");
    for p in [&data, &local_in_org_space, &active_org_dir] {
        std::fs::create_dir_all(p).unwrap();
    }

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    stand_in_org(&core, "org-acme", "Acme");

    set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "space-acme".into(),
                name: "Acme".into(),
                icon: "briefcase".into(),
                browser_profile: None,
                org_id: Some("org-acme".into()),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();

    let local = add_project(&core, AddProjectParams::at(local_in_org_space.clone()))
        .await
        .unwrap();
    let active = add_project(&core, AddProjectParams::at(active_org_dir.clone()))
        .await
        .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(local.id.clone(), Some("space-acme".into())),
    )
    .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(active.id.clone(), Some("space-acme".into())),
    )
    .unwrap();

    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == active.id) {
                p.identity = Some(org_project_identity("org-acme", "op-studio"));
                p.org_project = Some(make_org_link("org-acme", "op-studio", OrgSyncState::Active));
            }
            Ok(())
        })
        .unwrap();

    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: "org-acme".into(),
            members: vec![ShareMember {
                id: "member-alex".into(),
                name: "Alex".into(),
                image_url: None,
                you: false,
                online: Some(true),
                hosts: None,
            }],
            shares: vec![SharedProject {
                project: org_project_key_str("org-acme", "op-studio"),
                member: "member-alex".into(),
                host: "host-alex".into(),
            }],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });

    let local_folder = local.path.to_string_lossy().into_owned();
    let active_folder = active.path.to_string_lossy().into_owned();

    // Local-only project inside an Org Space:
    // (a) Boundary Org IS set (isolation/taint/GIFs/billing apply),
    assert_eq!(
        boundary_org_id(&core, &local_folder).as_deref(),
        Some("org-acme")
    );
    // (b) Project Org Link is NONE (never falsely reported as org-connected!).
    assert!(project_shared_org(&core, &local_folder).is_none());
    assert!(crate::server::peer::connected_org(&core, &local_folder).is_none());
    assert!(crate::server::peer::teammates_of(&core, &local_folder).is_empty());

    let local_req = |method: &str| sikemux_base::cli::protocol::HarnessRequest {
        id: "req-1".into(),
        project: local_folder.clone(),
        agent_id: Some("agent-chief".into()),
        method: method.into(),
        params: serde_json::json!({}),
    };
    let local_list = crate::server::roster::list(&core, &local_req("agent.list"))
        .await
        .unwrap();
    assert!(local_list.get("org").is_none());
    assert!(local_list.get("teammates").is_none());

    let local_inspect = crate::server::harness::call(
        &core,
        local_req("workspace.inspect"),
        None,
        "127.0.0.1:0".parse().unwrap(),
        0,
    )
    .await
    .unwrap();
    assert!(local_inspect.get("org").is_none());

    // Active Org Project inside the same Org Space: BOTH Boundary Org and Project Org Link are set.
    assert_eq!(
        boundary_org_id(&core, &active_folder).as_deref(),
        Some("org-acme")
    );
    assert_eq!(
        project_shared_org(&core, &active_folder)
            .map(|o| o.org)
            .as_deref(),
        Some("org-acme")
    );
    assert_eq!(
        crate::server::peer::connected_org(&core, &active_folder).as_deref(),
        Some("org-acme")
    );
    assert_eq!(
        crate::server::peer::teammates_of(&core, &active_folder).len(),
        1
    );

    let active_req = |method: &str| sikemux_base::cli::protocol::HarnessRequest {
        id: "req-2".into(),
        project: active_folder.clone(),
        agent_id: Some("agent-chief".into()),
        method: method.into(),
        params: serde_json::json!({}),
    };
    let active_list = crate::server::roster::list(&core, &active_req("agent.list"))
        .await
        .unwrap();
    assert_eq!(active_list["org"]["id"], "org-acme");
    let active_inspect = crate::server::harness::call(
        &core,
        active_req("workspace.inspect"),
        None,
        "127.0.0.1:0".parse().unwrap(),
        0,
    )
    .await
    .unwrap();
    assert_eq!(active_inspect["org"]["id"], "org-acme");
}

#[tokio::test(flavor = "multi_thread")]
async fn reaction_gifs_disabled_by_default_in_org_projects_and_overridable_in_settings() {
    use crate::server::chat::{Chat, ChatEventKind};
    use crate::server::preferences;
    use serde_json::json;
    use sikemux_view::prefs::{PreferenceChange, ReactionGifs};
    use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

    let core = Core::new(Default::default(), None).unwrap();
    set_spaces(
        &core,
        SpacesParams {
            spaces: vec![
                SpaceInfo {
                    id: "space-personal".into(),
                    name: "Personal".into(),
                    icon: "user".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: Vec::new(),
                },
                SpaceInfo {
                    id: "space-acme".into(),
                    name: "Acme".into(),
                    icon: "briefcase".into(),
                    browser_profile: None,
                    org_id: Some("org-acme".into()),
                    chief: Some("agent-acme-chief".into()),
                    overlap_spaces: Vec::new(),
                },
            ],
        },
    )
    .unwrap();

    let root = tempfile::tempdir().unwrap();
    let personal_dir = root.path().join("personal-app");
    let org_dir = root.path().join("acme-app");
    let shared_dir = root.path().join("shared-lib");
    let anywhere_dir = root.path().join("scratch");
    for dir in [&personal_dir, &org_dir, &shared_dir, &anywhere_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let personal = add_project(&core, AddProjectParams::at(personal_dir.clone()))
        .await
        .unwrap();
    let org_proj = add_project(&core, AddProjectParams::at(org_dir.clone()))
        .await
        .unwrap();
    let shared = add_project(&core, AddProjectParams::at(shared_dir.clone()))
        .await
        .unwrap();

    update_project(
        &core,
        UpdateProjectParams::space(personal.id.clone(), Some("space-personal".into())),
    )
    .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(org_proj.id.clone(), Some("space-acme".into())),
    )
    .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(shared.id.clone(), Some("space-personal".into())),
    )
    .unwrap();
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == shared.id) {
                p.identity = Some(org_project_identity("org-acme", "op-shared-lib"));
                p.org_project = Some(make_org_link(
                    "org-acme",
                    "op-shared-lib",
                    OrgSyncState::Active,
                ));
            }
            Ok(())
        })
        .unwrap();

    // Default preference is PersonalOnly: OFF in org projects/spaces/chiefs, ON in personal.
    assert_eq!(
        core.preferences().get().reaction_gifs,
        ReactionGifs::PersonalOnly
    );
    assert!(gifs_enabled(&core, "agent-personal", &personal_dir));
    assert!(!gifs_enabled(&core, "agent-org", &org_dir));
    assert!(!gifs_enabled(&core, "agent-acme-chief", &anywhere_dir));
    assert!(!gifs_enabled(&core, "agent-shared", &shared_dir));

    let make_chat = |agent_id: &str, cwd: &Path| {
        let launch = ChatLaunch {
            agent_id: agent_id.into(),
            provider: "claude".into(),
            program: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            cwd: cwd.to_path_buf(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            permission_mode: PermissionMode::Auto,
            resume_id: None,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let (chat, _rx) = Chat::for_core_test(Arc::downgrade(&core), launch, false);
        chat
    };

    let emit_chunk = |chat: &Chat, text: &str| {
        chat.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "s",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": text }
                }
            }),
        );
    };

    let org_chat = make_chat("agent-org", &org_dir);
    assert!(!org_chat.gifs_enabled());
    emit_chunk(&org_chat, "Deployed! [gif: celebration] All green.");
    emit_chunk(&org_chat, " [gi");
    emit_chunk(&org_chat, "f: thumbs up]");
    let org_text = org_chat.feed.folded_text();
    assert_eq!(org_text, "Deployed! All green.");
    assert!(!org_text.contains("[gif:"));
    assert_eq!(org_chat.feed.gif_ask_count(), 0);

    let personal_chat = make_chat("agent-personal", &personal_dir);
    assert!(personal_chat.gifs_enabled());
    emit_chunk(&personal_chat, "Deployed! [gif: celebration]");
    assert_eq!(personal_chat.feed.gif_ask_count(), 1);

    preferences::set(&core, PreferenceChange::ReactionGifs(ReactionGifs::Always)).unwrap();
    assert!(gifs_enabled(&core, "agent-personal", &personal_dir));
    assert!(gifs_enabled(&core, "agent-org", &org_dir));
    assert!(gifs_enabled(&core, "agent-acme-chief", &anywhere_dir));
    assert!(gifs_enabled(&core, "agent-shared", &shared_dir));
    assert!(org_chat.gifs_enabled());
    emit_chunk(&org_chat, "Back on! [gif: wave]");
    assert_eq!(org_chat.feed.gif_ask_count(), 1);

    preferences::set(&core, PreferenceChange::ReactionGifs(ReactionGifs::Off)).unwrap();
    assert!(!gifs_enabled(&core, "agent-personal", &personal_dir));
    assert!(!gifs_enabled(&core, "agent-org", &org_dir));
}

#[tokio::test(flavor = "multi_thread")]
async fn org_project_uses_orgproj_share_key_preserves_identity_and_purges_plaintext_on_revocation()
{
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let core = Core::new(Default::default(), Some(&data)).unwrap();

    // 0-repo managed org project under data_dir/projects/<id>.
    let managed = core.workspaces().project_dir("proj-launch");
    std::fs::create_dir_all(&managed).unwrap();
    let stable_id = org_project_identity("org-acme", "op-launch");
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            projects.push(ProjectInfo {
                id: "proj-launch".into(),
                name: "Launch Ops".into(),
                path: managed.clone(),
                identity: Some(stable_id.clone()),
                org_project: Some(make_org_link("org-acme", "op-launch", OrgSyncState::Active)),
                ..ProjectInfo::default()
            });
            Ok(())
        })
        .unwrap();

    // Even with 0 repos, share_keys emits the orgproj:<org>:<id> share key.
    let keys = share_keys(&core, &managed);
    assert_eq!(keys, vec![org_project_key_str("org-acme", "op-launch")]);
    assert_eq!(keys[0], key(&stable_id));

    // git::set_identities MUST NOT clobber orgproj:<org>:<id> back to a git remote identity.
    crate::server::git::set_identities(
        &core,
        vec![(
            managed.clone(),
            Some(ProjectIdentities::Single("github.com/acme/other".into())),
        )],
    );
    assert_eq!(
        core.workspaces()
            .project_info("proj-launch")
            .unwrap()
            .identity
            .as_deref(),
        Some(stable_id.as_str())
    );
    // Space, Share, and Peer MUST all resolve org_project_key FIRST (never hashing git_remote).
    let managed_str = managed.to_string_lossy();
    let space_key = crate::server::space::repo_key_for_project(&core, &managed_str);
    assert_eq!(space_key, keys[0]);
    assert_eq!(
        crate::server::peer::serve_folder_for_test(&core, "org-acme", &keys[0]),
        Some(managed.to_string_lossy().into_owned())
    );

    // Seed an org-vault plaintext store in memory + SQLite and verify purge_org_project_plaintext deletes both.
    let store_key = crate::server::memory::seed_org_store_for_test(&core, "org-acme", "op-launch");
    assert_eq!(
        crate::server::memory::has_org_store_for_test(&core, &store_key),
        (true, true)
    );
    crate::server::memory::purge_org_project_plaintext(&core, "org-acme", "op-launch");
    assert_eq!(
        crate::server::memory::has_org_store_for_test(&core, &store_key),
        (false, false),
        "revoked org project plaintext cache must be purged from memory and SQLite"
    );

    // Marking the org project Revoked stops outbound share_keys immediately.
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == "proj-launch") {
                if let Some(link) = p.org_project.as_mut() {
                    link.org_sync_state = OrgSyncState::Revoked;
                }
            }
            Ok(())
        })
        .unwrap();
    assert!(share_keys(&core, &managed).is_empty());
}

#[test]
fn shared_golden_vector_org_project_share_keys() {
    let raw = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../server/protocol/vectors/org-share-keys.json"
    ));
    let vec: serde_json::Value =
        serde_json::from_str(raw).expect("parse shared org-share-keys.json");
    for case in vec["projectShareKeys"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let org_id = case["orgId"].as_str().unwrap();
        let project_id = case["projectId"].as_str().unwrap();
        let expected_share_key = case["shareKey"].as_str().unwrap();
        assert_eq!(
            org_project_key_str(org_id, project_id),
            expected_share_key,
            "org_project_key drifted for {label}"
        );
    }
}
