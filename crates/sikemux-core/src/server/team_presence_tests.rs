use std::path::Path;
use std::sync::Arc;

use sikemux_calls::workspace::SpacesParams;
use sikemux_git::remote::ProjectIdentities;
use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
use sikemux_view::workspace::SpaceInfo;

use super::*;
use crate::accounts::protocol::{OrgShareList, ShareMember, ShareRegistry};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::server::{workspace, ServerCore};

fn org(id: &str, name: &str) -> AccountOrg {
    AccountOrg {
        id: id.into(),
        name: name.into(),
        role: OrgRole::Member,
        active: true,
        preview: false,
        hidden: false,
        logo: None,
    }
}

fn members(org: &str, teammate: &str) -> OrgShareList {
    OrgShareList {
        org: org.into(),
        members: vec![
            ShareMember {
                id: "member-me".into(),
                name: "Me".into(),
                image_url: None,
                you: true,
                online: None,
                hosts: None,
            },
            ShareMember {
                id: format!("member-{teammate}"),
                name: teammate.into(),
                image_url: None,
                you: false,
                online: None,
                hosts: None,
            },
        ],
        shares: vec![],
        mine: vec![],
        allowed_repos: None,
        pending_repo_requests: None,
    }
}

async fn project(core: &Arc<Core>, root: &Path, name: &str, org: Option<&str>) -> String {
    let path = root.join(name);
    std::fs::create_dir_all(&path).unwrap();
    let added = workspace::add_project(core, AddProjectParams::at(path))
        .await
        .unwrap();
    if let Some(org) = org {
        shares::set_identities(
            core,
            &[(
                added.path.clone(),
                Some(ProjectIdentities::Single(format!(
                    "github.com/{org}/{name}"
                ))),
            )],
        );
        let id = added.id.clone();
        let org_id = org.to_owned();
        let slug = name.to_owned();
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(project) = projects.iter_mut().find(|p| p.id == id) {
                    project.org_project = Some(sikemux_view::org_catalog::OrgProjectLink {
                        org_id: org_id.clone(),
                        org_name: None,
                        org_logo: None,
                        org_project_id: format!("op-{slug}"),
                        slug: slug.clone(),
                        role: sikemux_view::org_catalog::ProjectRole::Contributor,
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
    }
    added.id
}

fn shown(core: &Core, project: Option<&str>, space: Option<&str>) -> Option<String> {
    let params = TeamPresenceParams {
        project: project.map(str::to_owned),
        space: space.map(str::to_owned),
    };
    team_presence(core, params).map(|team| team.org)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bar_shows_only_the_front_projects_org() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let core = Core::new(Default::default(), Some(&data)).unwrap();
    core.servers().primary().account.stand_in(AccountInfo {
        name: Some("Me".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
        orgs: vec![org("org-northstar", "Northstar"), org("org-acme", "Acme")],
    });
    let northstar = project(&core, dir.path(), "northstar-web", Some("org-northstar")).await;
    let acme = project(&core, dir.path(), "acme-api", Some("org-acme")).await;
    let personal = project(&core, dir.path(), "sikemux", None).await;
    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![members("org-northstar", "Alex"), members("org-acme", "Ada")],
    });
    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "space-work".into(),
                name: "Work".into(),
                icon: String::new(),
                browser_profile: None,
                org_id: Some("org-northstar".into()),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();

    assert_eq!(shown(&core, Some(&personal), None), None);
    assert_eq!(shown(&core, Some(&personal), Some("space-work")), None);
    assert_eq!(
        shown(&core, Some(&northstar), None).as_deref(),
        Some("org-northstar")
    );
    assert_eq!(shown(&core, Some(&acme), None).as_deref(), Some("org-acme"));
    assert_eq!(
        shown(&core, None, Some("space-work")).as_deref(),
        Some("org-northstar")
    );
    assert_eq!(shown(&core, None, None), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn live_host_presence_marks_teammate_active_without_shared_repos_and_flips_away() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let core = Core::new(Default::default(), Some(&data)).unwrap();
    core.servers().primary().account.stand_in(AccountInfo {
        name: Some("Me".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
        orgs: vec![org("org-northstar", "Northstar")],
    });
    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "space-work".into(),
                name: "Work".into(),
                icon: String::new(),
                browser_profile: None,
                org_id: Some("org-northstar".into()),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();

    let legacy_member: ShareMember =
        serde_json::from_str(r#"{"id":"member-Sam","name":"Sam","imageUrl":null,"you":false}"#)
            .unwrap();
    assert_eq!(legacy_member.online, None);
    assert_eq!(legacy_member.hosts, None);

    let params = TeamPresenceParams {
        project: None,
        space: Some("space-work".into()),
    };

    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: "org-northstar".into(),
            members: vec![
                ShareMember {
                    id: "member-me".into(),
                    name: "Me".into(),
                    image_url: None,
                    you: true,
                    online: Some(true),
                    hosts: None,
                },
                legacy_member,
            ],
            shares: vec![],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });

    let initial = team_presence(&core, params.clone()).unwrap();
    assert_eq!(initial.people.len(), 1);
    assert_eq!(initial.people[0].state, PresenceState::Away);
    assert!(initial.people[0].work.is_empty());
    assert_eq!(
        online(&core),
        vec![OrgOnline {
            org: "org-northstar".into(),
            online: 0
        }]
    );

    peer::note_member_online(&core, "org-northstar".into(), "member-Sam".into(), true);
    let active = team_presence(&core, params.clone()).unwrap();
    assert_eq!(active.people[0].state, PresenceState::Active);
    assert!(active.people[0].work.is_empty());
    assert_eq!(
        online(&core),
        vec![OrgOnline {
            org: "org-northstar".into(),
            online: 1
        }]
    );

    peer::note_member_online(&core, "org-northstar".into(), "member-Sam".into(), false);
    let away = team_presence(&core, params).unwrap();
    assert_eq!(away.people[0].state, PresenceState::Away);
    assert!(away.people[0].work.is_empty());
    assert_eq!(
        online(&core),
        vec![OrgOnline {
            org: "org-northstar".into(),
            online: 0
        }]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unshared_polyrepo_with_teammate_child_share_connects_presence_and_org_space() {
    use crate::accounts::protocol::SharedProject;
    use sikemux_calls::workspace::UpdateProjectParams;
    use sikemux_git::remote::ChildRepo;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let parent = dir.path().join("northstar");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(parent.join("northstar-web")).unwrap();
    let core = Core::new(Default::default(), Some(&data)).unwrap();
    core.servers().primary().account.stand_in(AccountInfo {
        name: Some("Sam".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
        orgs: vec![org("org-northstar", "Northstar")],
    });
    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "space-client".into(),
                name: "Client".into(),
                icon: String::new(),
                browser_profile: None,
                org_id: None,
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();

    let added = workspace::add_project(&core, AddProjectParams::at(parent.clone()))
        .await
        .unwrap();
    workspace::update_project(
        &core,
        UpdateProjectParams::space(added.id.clone(), Some("space-client".into())),
    )
    .unwrap();

    let child_identity = "bitbucket.org/northstar/northstar-web".to_owned();
    let child_key = shares::key(&child_identity);
    shares::set_identities(
        &core,
        &[(
            added.path.clone(),
            Some(ProjectIdentities::Children(vec![ChildRepo {
                name: "northstar-web".into(),
                rel_path: "northstar-web".into(),
                identity: child_identity,
            }])),
        )],
    );
    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: "org-northstar".into(),
            members: vec![
                ShareMember {
                    id: "member-sam".into(),
                    name: "Sam".into(),
                    image_url: None,
                    you: true,
                    online: Some(true),
                    hosts: None,
                },
                ShareMember {
                    id: "member-kishore".into(),
                    name: "Kishore".into(),
                    image_url: None,
                    you: false,
                    online: Some(true),
                    hosts: None,
                },
            ],
            shares: vec![SharedProject {
                project: child_key,
                member: "member-kishore".into(),
                host: "host-kishore".into(),
            }],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });

    let folder = added.path.to_string_lossy().into_owned();
    // Unshared local polyrepo must NEVER shadow-connect via a teammate's child-repo share.
    assert_eq!(peer::connected_org(&core, &folder), None);
    assert!(team_presence(
        &core,
        TeamPresenceParams {
            project: Some(added.id.clone()),
            space: None,
        },
    )
    .is_none());
    assert_eq!(core.workspaces().spaces()[0].org_id, None);

    // Once explicitly linked as an active org catalog project, presence and org space connect.
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(project) = projects.iter_mut().find(|p| p.id == added.id) {
                project.org_project = Some(sikemux_view::org_catalog::OrgProjectLink {
                    org_id: "org-northstar".into(),
                    org_name: None,
                    org_logo: None,
                    org_project_id: "op-northstar".into(),
                    slug: "northstar".into(),
                    role: sikemux_view::org_catalog::ProjectRole::Contributor,
                    can_write: true,
                    can_manage: false,
                    can_approve_production: false,
                    git_permission: sikemux_calls::org_catalog::GitPermission::Write,
                    org_sync_state: sikemux_view::org_catalog::OrgSyncState::Active,
                    execution_policy: None,
                    access_source: Some(sikemux_calls::org_catalog::ProjectAccessSource::Direct),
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
    assert_eq!(
        peer::connected_org(&core, &folder).as_deref(),
        Some("org-northstar")
    );
    let presence = team_presence(
        &core,
        TeamPresenceParams {
            project: Some(added.id),
            space: None,
        },
    )
    .unwrap();
    assert_eq!(presence.org, "org-northstar");
    assert_eq!(presence.people.len(), 1);
    assert_eq!(presence.people[0].person.name, "Kishore");
    assert_eq!(presence.people[0].state, PresenceState::Active);

    crate::server::org_spaces::link(&core);
    let spaces = core.workspaces().spaces();
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0].id, "space-client");
    assert_eq!(spaces[0].org_id.as_deref(), Some("org-northstar"));
}
