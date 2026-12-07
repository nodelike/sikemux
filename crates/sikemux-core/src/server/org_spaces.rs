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
    let orgs: Vec<AccountOrg> =
        sikemux_corekit::accounts::shown_orgs(core.account().shown().as_ref())
            .cloned()
            .collect();
    if orgs.is_empty() {
        return;
    }
    let roots = core.preferences().get().project_roots;
    let org_of_space = |space: &SpaceInfo| -> Option<String> {
        let projects = core.workspaces().projects_in_space(&space.id, &roots);
        let first = projects.first()?;
        let org_of = |path: &std::path::Path| peer::connected_org(core, &path.to_string_lossy());
        let org = org_of(&first.path)?;
        (projects.iter())
            .all(|project| org_of(&project.path).as_deref() == Some(&org))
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
