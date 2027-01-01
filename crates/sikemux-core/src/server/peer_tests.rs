use sikemux_calls::org_catalog::{GitPermission, ProjectAccessSource, ProjectRole};
use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
use sikemux_view::org_catalog::{OrgProjectLink, OrgSyncState};
use sikemux_view::workspace::org_project_identity;

use crate::accounts::protocol::{OrgShareList, ShareMember, ShareRegistry, SharedProject};
use crate::server::remote_state::RemoteParts;
use crate::server::shares;
use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, ServerCore};

use super::{is_member_online, note_member_online, note_registry, teammates_of, TeammateStatus};

#[tokio::test(flavor = "multi_thread")]
async fn directory_reads_online_status_directly_from_share_registry() {
    let dir = tempfile::tempdir().expect("temp dir");
    let data = dir.path().join("data");
    let project_path = dir.path().join("ops");
    std::fs::create_dir_all(&data).expect("data dir");
    std::fs::create_dir_all(&project_path).expect("project dir");
    let core = Core::new(Default::default(), Some(&data)).expect("core");

    core.servers().primary().account.stand_in(AccountInfo {
        name: Some("Me".into()),
        email: Some("me@acme.example".into()),
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
        orgs: vec![AccountOrg {
            id: "org-acme".into(),
            name: "Acme".into(),
            role: OrgRole::Member,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });

    let proj = add_project(&core, AddProjectParams::at(project_path.clone()))
        .await
        .expect("add project");

    core.workspaces()
        .mutate_projects(|projects, _, _| {
            for p in projects.iter_mut() {
                if p.id == proj.id {
                    p.identity = Some(org_project_identity("org-acme", "op-1"));
                    p.org_project = Some(OrgProjectLink {
                        org_id: "org-acme".into(),
                        org_name: None,
                        org_logo: None,
                        org_project_id: "op-1".into(),
                        slug: "ops".into(),
                        role: ProjectRole::Contributor,
                        can_write: true,
                        can_manage: false,
                        can_approve_production: false,
                        git_permission: GitPermission::Write,
                        org_sync_state: OrgSyncState::Active,
                        execution_policy: None,
                        access_source: Some(ProjectAccessSource::Direct),
                        via_break_glass: false,
                        vault_epoch: Some(1),
                        last_synced_at: Some(100),
                        paused: false,
                        discoverable: false,
                        pending_server_move: None,
                    });
                }
            }
            Ok(())
        })
        .expect("bind org project");

    let folder = proj.path.to_string_lossy().into_owned();
    let share_key = shares::org_project_key_str("org-acme", "op-1");

    note_registry(
        &core,
        ShareRegistry {
            orgs: vec![OrgShareList {
                org: "org-acme".into(),
                members: vec![
                    ShareMember {
                        id: "mem-me".into(),
                        name: "Me".into(),
                        image_url: None,
                        you: true,
                        online: Some(true),
                        hosts: Some(vec!["host-me".into()]),
                    },
                    ShareMember {
                        id: "mem-alex".into(),
                        name: "Alex".into(),
                        image_url: None,
                        you: false,
                        online: Some(true),
                        hosts: Some(vec!["host-alex".into()]),
                    },
                ],
                shares: vec![SharedProject {
                    member: "mem-alex".into(),
                    host: "host-alex".into(),
                    project: share_key,
                }],
                mine: vec![],
                allowed_repos: None,
                pending_repo_requests: None,
            }],
        },
    );

    assert!(is_member_online(&core, "org-acme", "mem-alex"));
    let list = teammates_of(&core, &folder);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].person.name, "Alex");
    assert_eq!(list[0].status, TeammateStatus::Online);

    note_member_online(&core, "org-acme".into(), "mem-alex".into(), false);
    assert!(!is_member_online(&core, "org-acme", "mem-alex"));
}
