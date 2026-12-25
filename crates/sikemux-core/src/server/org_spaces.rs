//! Every org the account is in has a workspace of its own: one already holding only its
//! projects, else the person's "Work" while they are in a single org, else a new one.

use sikemux_calls::workspace::SpacesParams;
use sikemux_view::device::AccountOrg;
use sikemux_view::workspace::SpaceInfo;

use super::{peer, workspace, Core};
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;

const WORK: &str = "Work";

pub(crate) fn link(core: &Core) {
    let orgs: Vec<AccountOrg> = core.servers().shown_orgs();
    if orgs.is_empty() {
        return;
    }
    let org_of_space = |space: &SpaceInfo| -> Option<String> {
        let projects = core.workspaces().projects_in_space(&space.id);
        let first = projects.first()?;
        let org_of = |project: &sikemux_view::workspace::ProjectInfo| {
            project
                .org_project
                .as_ref()
                .filter(|link| link.is_active())
                .map(|link| link.org_id.clone())
                .or_else(|| peer::connected_org(core, &project.path.to_string_lossy()))
        };
        let org = org_of(first)?;
        (projects.iter())
            .all(|project| org_of(project).as_deref() == Some(&org))
            .then_some(org)
    };
    let mut spaces = core.workspaces().spaces();
    if !bind(&mut spaces, &orgs, org_of_space) {
        return;
    }
    if let Err(error) = workspace::set_spaces(core, SpacesParams { spaces }) {
        eprintln!("sikemux core: could not give each org a workspace: {error}");
        return;
    }
    super::memory::rekey(core, &[]);
}

/// Binds each org without a workspace to one, returning whether any changed.
fn bind(
    spaces: &mut Vec<SpaceInfo>,
    orgs: &[AccountOrg],
    org_of_space: impl Fn(&SpaceInfo) -> Option<String>,
) -> bool {
    let mut changed = false;
    for org in orgs {
        if spaces
            .iter()
            .any(|space| space.org_id.as_deref() == Some(&org.id))
        {
            continue;
        }
        let unbound = |space: &&mut SpaceInfo| space.org_id.is_none();
        let held = (spaces.iter_mut())
            .filter(unbound)
            .find(|space| org_of_space(space).as_deref() == Some(&org.id));
        let held = match held {
            Some(space) => Some(space),
            None if orgs.len() == 1 => (spaces.iter_mut())
                .filter(unbound)
                .find(|space| space.name.trim().eq_ignore_ascii_case(WORK)),
            None => None,
        };
        match held {
            Some(space) => space.org_id = Some(org.id.clone()),
            None => spaces.push(SpaceInfo {
                id: format!("space-org-{}", org.id),
                name: org.name.clone(),
                icon: "building".into(),
                browser_profile: None,
                org_id: Some(org.id.clone()),
                chief: None,
                overlap_spaces: Vec::new(),
            }),
        }
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
    use sikemux_git::remote::ProjectIdentities;
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use sikemux_view::workspace::SpaceInfo;

    use super::*;
    use crate::accounts::protocol::{OrgShareList, ShareMember, ShareRegistry, SharedProject};
    use crate::server::parts::Parts;
    use crate::server::workspace::AddProjectParamsExt;
    use crate::server::{board, shares, ServerCore};

    #[tokio::test(flavor = "multi_thread")]
    async fn org_child_repo_inside_personal_parent_resolves_cleanly_without_oscillation() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let pers = dir.path().join("pers");
        let child = pers.join("acme-web");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&child).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        core.account().stand_in(AccountInfo {
            name: Some("Me".into()),
            email: None,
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

        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-personal".into(),
                    name: "Personal".into(),
                    icon: "user".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        let pers_proj = workspace::add_project(&core, AddProjectParams::at(pers))
            .await
            .unwrap();
        workspace::update_project(
            &core,
            UpdateProjectParams::space(pers_proj.id.clone(), Some("space-personal".into())),
        )
        .unwrap();
        let child_proj = workspace::add_project(&core, AddProjectParams::at(child))
            .await
            .unwrap();

        let identity = "github.com/acme/acme-web".to_owned();
        let key = shares::key(&identity);
        shares::set_identities(
            &core,
            &[(
                child_proj.path.clone(),
                Some(ProjectIdentities::Single(identity)),
            )],
        );
        board::person_share(
            &core,
            child_proj.path.to_string_lossy().into_owned(),
            Some("org-acme".into()),
        )
        .await
        .unwrap();
        core.peer().set_registry_for_test(ShareRegistry {
            orgs: vec![OrgShareList {
                org: "org-acme".into(),
                members: vec![ShareMember {
                    id: "member-me".into(),
                    name: "Me".into(),
                    image_url: None,
                    you: true,
                    online: Some(true),
                }],
                shares: vec![SharedProject {
                    project: key,
                    member: "member-me".into(),
                    host: "host-me".into(),
                }],
                mine: vec![],
                allowed_repos: None,
                pending_repo_requests: None,
            }],
        });

        // Linking org spaces must NOT hijack Personal (since pers is not org-connected).
        link(&core);
        let spaces = core.workspaces().spaces();
        assert_eq!(spaces.len(), 2);
        let personal = spaces.iter().find(|s| s.id == "space-personal").unwrap();
        assert_eq!(personal.org_id, None);
        let org_space = spaces
            .iter()
            .find(|s| s.org_id.as_deref() == Some("org-acme"))
            .unwrap()
            .id
            .clone();

        // Explicitly moving the org-connected child to the org workspace sticks across repeated links.
        let moved = workspace::update_project(
            &core,
            UpdateProjectParams::space(child_proj.id.clone(), Some(org_space.clone())),
        )
        .unwrap();
        assert_eq!(moved.space.as_deref(), Some(org_space.as_str()));
        assert!(!moved.space_followed);

        link(&core);
        assert_eq!(
            core.workspaces()
                .space_of_path(&PathBuf::from(&child_proj.path))
                .map(|s| s.id),
            Some(org_space)
        );
        assert_eq!(
            core.workspaces()
                .space_of_path(&PathBuf::from(&pers_proj.path))
                .map(|s| s.id),
            Some("space-personal".into())
        );
    }
}
