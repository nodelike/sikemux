//! What changes a host's workspaces: make, name, mark, order, link and delete them, and which
//! one the rail shows. Settings → Workspaces is where the person does it.

use gpui_kit::{Context, SharedString};
use sikemux_view::workspace::{ProjectInfo, SpaceInfo, Workspace};

use crate::workbench::{Workbench, MAX_SPACE_NAME};
use sikemux_calls::call;
use sikemux_calls::workspace::SpacesParams;
use sikemux_calls::workspace::UpdateProjectParams;

/// The icons a workspace can wear, as the Mac offers them.
pub const SPACE_ICONS: [&str; 18] = [
    n!("folder"),
    n!("user"),
    n!("globe"),
    n!("laptop"),
    n!("building"),
    n!("home"),
    n!("briefcase"),
    n!("code"),
    n!("flask"),
    n!("rocket"),
    n!("star"),
    n!("heart"),
    n!("book"),
    n!("bolt"),
    n!("leaf"),
    n!("cube"),
    n!("terminal"),
    n!("music"),
];

/// What having no workspace of its own means for a project whose copies on one host are
/// `copies`: its parent's where it follows one, so nobody is offered a No Workspace that does nothing.
pub fn unchosen_label<'a>(
    workspace: &Workspace,
    mut copies: impl Iterator<Item = &'a ProjectInfo>,
) -> SharedString {
    let followed = copies
        .find_map(|copy| copy.space_parent.as_ref())
        .and_then(|id| workspace.projects.iter().find(|project| project.id == *id))
        .and_then(|parent| {
            let id = parent.space.as_ref()?;
            let space = workspace.spaces.iter().find(|space| space.id == *id)?;
            Some(t!(
                "Same as {parent} ({space})",
                parent = parent.name,
                space = space.name
            ))
        });
    followed.unwrap_or_else(|| t!("No Workspace").into()).into()
}

impl Workbench {
    /// The workspace the rail shows, while it still exists.
    pub fn space(&self) -> Option<&SpaceInfo> {
        let spaces = &self.this_view()?.workspace.spaces;
        spaces
            .iter()
            .find(|space| Some(&space.id) == self.space.as_ref())
    }

    /// Makes a workspace called `name` at the end of the list, and gives its id.
    pub fn add_space(&self, name: &str) -> String {
        let made = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let id = format!("space-{made:x}");
        let name: String = name.trim().chars().take(MAX_SPACE_NAME).collect();
        let space = SpaceInfo {
            id: id.clone(),
            name,
            icon: "folder".into(),
            browser_profile: None,
            org_id: None,
            chief: None,
            overlap_spaces: Vec::new(),
        };
        self.edit_spaces(|spaces| spaces.push(space));
        id
    }

    /// Asks for a name and makes a workspace with it, then moves the project `into` it.
    pub fn new_space_for(&mut self, into: String, cx: &mut Context<Self>) {
        self.prompt(
            t!("Create workspace"),
            "",
            move |bench, name, _, _| {
                if name.trim().is_empty() {
                    return;
                }
                let id = bench.add_space(&name);
                crate::core::Target::here(&bench.asks).call_typed::<call::UpdateProject>(
                    UpdateProjectParams::space(into.clone(), Some(id)),
                );
            },
            cx,
        );
        cx.notify();
    }

    /// Sets the workspaces of the host in front to what `edit` makes of them.
    pub(crate) fn edit_spaces(&self, edit: impl FnOnce(&mut Vec<SpaceInfo>)) {
        let mut spaces = self
            .this_view()
            .map_or_else(Vec::new, |view| view.workspace.spaces.clone());
        edit(&mut spaces);
        crate::core::Target::here(&self.asks)
            .call_typed::<call::SetSpaces>(SpacesParams { spaces });
    }

    /// Names the workspace; an empty name keeps the old one.
    pub fn name_space(&self, id: &str, name: &str) {
        let name: String = name.trim().chars().take(MAX_SPACE_NAME).collect();
        if name.is_empty() {
            return;
        }
        self.edit_spaces(|spaces| {
            if let Some(space) = spaces.iter_mut().find(|space| space.id == id) {
                space.name = name;
            }
        });
    }

    pub fn move_space_to(&self, id: &str, to: usize) {
        self.edit_spaces(|spaces| {
            let Some(at) = spaces.iter().position(|space| space.id == id) else {
                return;
            };
            let space = spaces.remove(at);
            spaces.insert(to.min(spaces.len()), space);
        });
    }

    /// Marks the workspace with `icon`, or with none when it is empty.
    pub fn set_space_icon(&self, id: &str, icon: &str) {
        self.edit_spaces(|spaces| {
            if let Some(space) = spaces.iter_mut().find(|space| space.id == id) {
                space.icon = icon.to_owned();
            }
        });
    }

    /// Links a workspace to an org, or unlinks it when `org_id` is None.
    pub fn set_space_org(&mut self, id: &str, org_id: Option<String>, cx: &mut Context<Self>) {
        let space_name = self
            .this_view()
            .and_then(|view| view.workspace.spaces.iter().find(|space| space.id == id))
            .map(|space| space.name.clone())
            .unwrap_or_default();
        let org_name = org_id.as_deref().and_then(|wanted| {
            sikemux_corekit::accounts::shown_orgs(
                self.this_view().and_then(|view| view.account.as_deref()),
            )
            .find(|org| org.id == wanted)
            .map(|org| org.name.clone())
        });
        self.edit_spaces(|spaces| {
            if let Some(space) = spaces.iter_mut().find(|space| space.id == id) {
                space.org_id = org_id.clone();
            }
        });
        let note = match org_name {
            Some(org) => t!(
                "Workspace {space} linked to {org}",
                space = space_name,
                org = org
            ),
            None => t!("Cleared org for {space}", space = space_name),
        };
        self.notify(crate::toast::success(note), cx);
    }

    /// Turns read-only overlap from `source_id`, a workspace with no org, into `id` on or off.
    pub fn toggle_space_overlap(&mut self, id: &str, source_id: &str, cx: &mut Context<Self>) {
        let (space_name, source_name, added) = {
            let spaces = self
                .this_view()
                .map_or(&[][..], |view| view.workspace.spaces.as_slice());
            let target = spaces.iter().find(|s| s.id == id);
            let source = spaces.iter().find(|s| s.id == source_id);
            let (Some(target), Some(source)) = (target, source) else {
                return;
            };
            if source.org_id.is_some() {
                self.notify(
                    crate::toast::error(t!(
                        "Workspaces linked to an org cannot be shared via overlap."
                    )),
                    cx,
                );
                return;
            }
            let will_add = !target
                .overlap_spaces
                .iter()
                .any(|existing| existing == source_id);
            (target.name.clone(), source.name.clone(), will_add)
        };
        self.edit_spaces(|spaces| {
            if let Some(space) = spaces.iter_mut().find(|space| space.id == id) {
                space
                    .overlap_spaces
                    .retain(|existing| existing != source_id);
                if added {
                    space.overlap_spaces.push(source_id.to_owned());
                }
            }
        });
        let note = if added {
            t!(
                "{space} now reads {source} context (read-only)",
                space = space_name,
                source = source_name
            )
        } else {
            t!(
                "Removed {source} overlap from {space}",
                source = source_name,
                space = space_name
            )
        };
        self.notify(crate::toast::success(note), cx);
    }

    /// Deletes the workspace; its projects stay open and show under All workspaces.
    pub fn delete_space(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(space) = self
            .this_view()
            .and_then(|view| view.workspace.spaces.iter().find(|space| space.id == id))
            .cloned()
        else {
            return;
        };
        let kept_profile = (space.browser_profile.as_deref())
            .and_then(|pid| self.browser_profile_by_id(pid))
            .map(|profile| profile.name);
        let note = match kept_profile {
            Some(profile) => t!(
                "Workspace {name} deleted, profile {profile} kept",
                name = space.name,
                profile = profile
            ),
            None => t!("Workspace {name} deleted", name = space.name),
        };
        self.edit_spaces(|spaces| spaces.retain(|space| space.id != id));
        if self.space.as_ref() == Some(&id) {
            self.show_space(None, cx);
        }
        self.notify(crate::toast::success(note), cx);
    }

    /// Shows one workspace's projects, or every project, and leaves a project it hides
    /// for the first one it shows.
    pub(crate) fn set_space(&mut self, space: Option<String>) {
        self.space = space;
        let shown = |project: &ProjectInfo| {
            self.space.is_none() || project.space.as_ref() == self.space.as_ref()
        };
        if !self.project().is_some_and(shown) {
            if let Some(first) = self.projects().iter().find(|project| shown(project)) {
                self.activate_project(&first.id);
            }
        }
    }
}
