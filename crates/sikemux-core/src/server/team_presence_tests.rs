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
use crate::server::{board, workspace, ServerCore};

fn org(id: &str, name: &str) -> AccountOrg {
    AccountOrg {
        id: id.into(),
        name: name.into(),
        role: OrgRole::User,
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
            },
            ShareMember {
                id: format!("member-{teammate}"),
                name: teammate.into(),
                image_url: None,
                you: false,
                online: None,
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
        let folder = added.path.to_string_lossy().into_owned();
        board::person_share(core, folder, Some(org.to_owned()))
            .await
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
    core.account().stand_in(AccountInfo {
        name: Some("Me".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        orgs: vec![org("org-swishx", "SwishX"), org("org-acme", "Acme")],
    });
    let marketing = project(&core, dir.path(), "marketingiq", Some("org-swishx")).await;
    let acme = project(&core, dir.path(), "acme-api", Some("org-acme")).await;
    let personal = project(&core, dir.path(), "sikemux", None).await;
    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![members("org-swishx", "Vikas"), members("org-acme", "Ada")],
    });
    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "space-work".into(),
                name: "Work".into(),
                icon: String::new(),
                browser_profile: None,
                org_id: Some("org-swishx".into()),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();

    assert_eq!(shown(&core, Some(&personal), None), None);
    assert_eq!(shown(&core, Some(&personal), Some("space-work")), None);
    assert_eq!(
        shown(&core, Some(&marketing), None).as_deref(),
        Some("org-swishx")
    );
    assert_eq!(shown(&core, Some(&acme), None).as_deref(), Some("org-acme"));
    assert_eq!(
        shown(&core, None, Some("space-work")).as_deref(),
        Some("org-swishx")
    );
    assert_eq!(shown(&core, None, None), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn live_host_presence_marks_teammate_active_without_shared_repos_and_flips_away() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let core = Core::new(Default::default(), Some(&data)).unwrap();
    core.account().stand_in(AccountInfo {
        name: Some("Me".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        orgs: vec![org("org-swishx", "SwishX")],
    });
    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "space-work".into(),
                name: "Work".into(),
                icon: String::new(),
                browser_profile: None,
                org_id: Some("org-swishx".into()),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();

    let legacy_member: ShareMember =
        serde_json::from_str(r#"{"id":"member-Sujal","name":"Sujal","imageUrl":null,"you":false}"#)
            .unwrap();
    assert_eq!(legacy_member.online, None);

    let params = TeamPresenceParams {
        project: None,
        space: Some("space-work".into()),
    };

    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: "org-swishx".into(),
            members: vec![
                ShareMember {
                    id: "member-me".into(),
                    name: "Me".into(),
                    image_url: None,
                    you: true,
                    online: Some(true),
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
            org: "org-swishx".into(),
            online: 0
        }]
    );

    peer::note_member_online(&core, "org-swishx".into(), "member-Sujal".into(), true);
    let active = team_presence(&core, params.clone()).unwrap();
    assert_eq!(active.people[0].state, PresenceState::Active);
    assert!(active.people[0].work.is_empty());
    assert_eq!(
        online(&core),
        vec![OrgOnline {
            org: "org-swishx".into(),
            online: 1
        }]
    );

    peer::note_member_online(&core, "org-swishx".into(), "member-Sujal".into(), false);
    let away = team_presence(&core, params).unwrap();
    assert_eq!(away.people[0].state, PresenceState::Away);
    assert!(away.people[0].work.is_empty());
    assert_eq!(
        online(&core),
        vec![OrgOnline {
            org: "org-swishx".into(),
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
    let parent = dir.path().join("marketingiq");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(parent.join("marketingiq-web")).unwrap();
    let core = Core::new(Default::default(), Some(&data)).unwrap();
    core.account().stand_in(AccountInfo {
        name: Some("Sujal".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        orgs: vec![org("org-swishx", "SwishX")],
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

    let child_identity = "bitbucket.org/benplat/marketingiq-web".to_owned();
    let child_key = shares::key(&child_identity);
    shares::set_identities(
        &core,
        &[(
            added.path.clone(),
            Some(ProjectIdentities::Children(vec![ChildRepo {
                name: "marketingiq-web".into(),
                rel_path: "marketingiq-web".into(),
                identity: child_identity,
            }])),
        )],
    );
    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: "org-swishx".into(),
            members: vec![
                ShareMember {
                    id: "member-sujal".into(),
                    name: "Sujal".into(),
                    image_url: None,
                    you: true,
                    online: Some(true),
                },
                ShareMember {
                    id: "member-kishore".into(),
                    name: "Kishore".into(),
                    image_url: None,
                    you: false,
                    online: Some(true),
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
    assert_eq!(
        peer::connected_org(&core, &folder).as_deref(),
        Some("org-swishx")
    );
    let presence = team_presence(
        &core,
        TeamPresenceParams {
            project: Some(added.id),
            space: None,
        },
    )
    .unwrap();
    assert_eq!(presence.org, "org-swishx");
    assert_eq!(presence.people.len(), 1);
    assert_eq!(presence.people[0].person.name, "Kishore");
    assert_eq!(presence.people[0].state, PresenceState::Active);

    crate::server::org_spaces::link(&core);
    let spaces = core.workspaces().spaces();
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0].id, "space-client");
    assert_eq!(spaces[0].org_id.as_deref(), Some("org-swishx"));
}
