//! Account-level browser profiles: CRUD, Space/Playbook binding, and deterministic
//! Tab/Agent -> Playbook -> ParentProject -> Space -> Global resolution.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use sikemux_calls::browser_profiles::{
    BrowserProfileDeleteAnswer, BrowserProfileDeleteParams, BrowserProfileResolveAnswer,
    BrowserProfileResolveParams, BrowserProfileSetGlobalParams, BrowserProfileSetProjectParams,
    BrowserProfileSetSpaceAnswer, BrowserProfileSetSpaceParams, BrowserProfileUpsertAnswer,
    BrowserProfileUpsertParams, BrowserProfilesView,
};
use sikemux_process::clock::epoch_ms;
use sikemux_view::browser_profiles::{
    default_profile, ensure_profiles, global_default, unique_slug, BrowserProfile, ProfileAccess,
    ProfileSource, ResolvedBrowserProfile, MAX_BROWSER_PROFILES, MAX_PROFILE_DESCRIPTION_CHARS,
    MAX_PROFILE_NAME_CHARS,
};
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::workspace::{ProjectInfo, SpaceInfo};
use sikemux_workspace::server::followed_spaces::{resolve_path_uncached, ManagedRoot, Reaches};

use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{preferences, workspace, Core, CoreError, CoreResult};

pub fn list(core: &Core) -> BrowserProfilesView {
    let prefs = core.preferences().get();
    let profiles = ensure_profiles(&prefs.browser_profiles);
    let global_default_id = global_default(&profiles, prefs.default_browser_profile.as_deref())
        .map(|profile| profile.id.clone())
        .unwrap_or_else(|| default_profile().id);
    BrowserProfilesView {
        profiles,
        global_default_id,
    }
}

struct ProjectPinIndex<'a> {
    profiles: Vec<BrowserProfile>,
    default_id: Option<&'a str>,
    pins: HashMap<PathBuf, String>,
    pinned_projects: HashMap<PathBuf, (String, String)>,
}

impl<'a> ProjectPinIndex<'a> {
    fn new(
        profiles: &[BrowserProfile],
        default_id: Option<&'a str>,
        project_pins: &BTreeMap<String, String>,
        projects: &[ProjectInfo],
        managed: &ManagedRoot,
        resolve_path: &mut dyn FnMut(&Path) -> PathBuf,
    ) -> Self {
        let profiles = ensure_profiles(profiles);
        let mut pins = HashMap::with_capacity(project_pins.len());
        for (folder, id) in project_pins {
            if profiles.iter().any(|profile| profile.id == *id) {
                pins.insert(resolve_path(Path::new(folder)), id.clone());
            }
        }
        let mut pinned_projects = HashMap::new();
        for project in projects {
            if project.space_home {
                continue;
            }
            let normalized = resolve_path(&project.path);
            if managed.contains(&project.path, &normalized) {
                continue;
            }
            if let Some(pinned_id) = pins.get(&normalized) {
                pinned_projects.insert(normalized, (project.name.clone(), pinned_id.clone()));
            }
        }
        Self {
            profiles,
            default_id,
            pins,
            pinned_projects,
        }
    }

    fn find(&self, id: &str) -> Option<BrowserProfile> {
        self.profiles
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
    }

    fn resolve_normalized(
        &self,
        spaces: &[SpaceInfo],
        normalized_path: Option<&Path>,
        project_name: Option<&str>,
        project_space_id: Option<&str>,
        project_is_space_home: bool,
    ) -> ResolvedBrowserProfile {
        if let Some(normalized) = normalized_path {
            if let Some(pinned_id) = self.pins.get(normalized) {
                if let Some(profile) = self.find(pinned_id) {
                    return ResolvedBrowserProfile {
                        profile,
                        source: ProfileSource::Playbook,
                        source_label: project_name.map(str::to_owned),
                    };
                }
            }
            if !project_is_space_home {
                for ancestor in normalized.ancestors().skip(1) {
                    if let Some((parent_name, pinned_id)) = self.pinned_projects.get(ancestor) {
                        if let Some(profile) = self.find(pinned_id) {
                            return ResolvedBrowserProfile {
                                profile,
                                source: ProfileSource::ParentProject,
                                source_label: Some(parent_name.clone()),
                            };
                        }
                    }
                }
            }
        }

        if let Some(space_id) = project_space_id {
            if let Some(space) = spaces.iter().find(|space| space.id == space_id) {
                if let Some(profile_id) = space.browser_profile.as_deref() {
                    if let Some(profile) = self.find(profile_id) {
                        return ResolvedBrowserProfile {
                            profile,
                            source: ProfileSource::Space,
                            source_label: Some(space.name.clone()),
                        };
                    }
                }
            }
        }

        let profile = global_default(&self.profiles, self.default_id)
            .cloned()
            .unwrap_or_else(default_profile);
        ResolvedBrowserProfile {
            profile,
            source: ProfileSource::Global,
            source_label: None,
        }
    }
}

pub fn apply_to_projects(
    profiles: &[BrowserProfile],
    default_id: Option<&str>,
    project_pins: &BTreeMap<String, String>,
    spaces: &[SpaceInfo],
    projects: &mut [ProjectInfo],
    reaches: &Reaches,
) {
    reaches.with_resolver(|resolve_path| {
        let managed = ManagedRoot::new(reaches.data_dir(), resolve_path);
        let index = ProjectPinIndex::new(
            profiles,
            default_id,
            project_pins,
            projects,
            &managed,
            resolve_path,
        );
        for project in projects.iter_mut() {
            let normalized = resolve_path(&project.path);
            let skip_parent = project.space_home || managed.contains(&project.path, &normalized);
            project.browser_profile = Some(index.resolve_normalized(
                spaces,
                Some(&normalized),
                Some(project.name.as_str()),
                project.space.as_deref(),
                skip_parent,
            ));
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_for_project(
    profiles: &[BrowserProfile],
    default_id: Option<&str>,
    project_pins: &BTreeMap<String, String>,
    spaces: &[SpaceInfo],
    projects: &[ProjectInfo],
    project_path: Option<&str>,
    project_name: Option<&str>,
    project_space_id: Option<&str>,
    reaches: Option<&Reaches>,
) -> ResolvedBrowserProfile {
    let data_dir = reaches.and_then(Reaches::data_dir);
    let run = |resolve_path: &mut dyn FnMut(&Path) -> PathBuf| {
        let managed = ManagedRoot::new(data_dir, resolve_path);
        let index = ProjectPinIndex::new(
            profiles,
            default_id,
            project_pins,
            projects,
            &managed,
            resolve_path,
        );
        let path = project_path.map(Path::new);
        let normalized = path.map(&mut *resolve_path);
        let is_space_home = match (path, normalized.as_deref()) {
            (Some(folder), Some(target)) => {
                managed.contains(folder, target)
                    || projects
                        .iter()
                        .any(|project| project.space_home && resolve_path(&project.path) == target)
            }
            _ => false,
        };
        index.resolve_normalized(
            spaces,
            normalized.as_deref(),
            project_name,
            project_space_id,
            is_space_home,
        )
    };
    match reaches {
        Some(reaches) => reaches.with_resolver(run),
        None => {
            let mut resolve = resolve_path_uncached;
            run(&mut resolve)
        }
    }
}

pub fn upsert(
    core: &Core,
    params: BrowserProfileUpsertParams,
) -> CoreResult<BrowserProfileUpsertAnswer> {
    core.host_mode()
        .forbid_personal_scope("browser profiles")
        .map_err(CoreError::from)?;
    let name: String = params
        .name
        .trim()
        .chars()
        .take(MAX_PROFILE_NAME_CHARS)
        .collect();
    if name.is_empty() {
        return Err("profile name cannot be empty".into());
    }
    let prefs = core.preferences().get();
    let mut profiles = ensure_profiles(&prefs.browser_profiles);
    let saved = if let Some(id) = params.id.as_deref().filter(|id| !id.trim().is_empty()) {
        let Some(index) = profiles.iter().position(|profile| profile.id == id) else {
            return Err("that browser profile does not exist".into());
        };
        let existing_slug = profiles
            .get(index)
            .map(|profile| profile.slug.as_str())
            .unwrap_or_default();
        let desired_slug = params
            .slug
            .as_deref()
            .filter(|slug| !slug.trim().is_empty())
            .unwrap_or(existing_slug);
        let slug = unique_slug(desired_slug, &profiles, Some(id));
        let Some(entry) = profiles.get_mut(index) else {
            return Err("that browser profile does not exist".into());
        };
        entry.name = name;
        entry.slug = slug;
        if let Some(description) = params.description {
            entry.description = description
                .trim()
                .chars()
                .take(MAX_PROFILE_DESCRIPTION_CHARS)
                .collect();
        }
        if let Some(access) = params.access {
            entry.access = access;
        }
        entry.clone()
    } else {
        if profiles.len() >= MAX_BROWSER_PROFILES {
            return Err("this host already keeps as many browser profiles as it can".into());
        }
        let desired_slug = params
            .slug
            .as_deref()
            .filter(|slug| !slug.trim().is_empty())
            .unwrap_or(name.as_str());
        let slug = unique_slug(desired_slug, &profiles, None);
        let profile = BrowserProfile {
            id: uuid::Uuid::new_v4().to_string(),
            slug,
            name,
            description: params
                .description
                .unwrap_or_default()
                .trim()
                .chars()
                .take(MAX_PROFILE_DESCRIPTION_CHARS)
                .collect(),
            access: params.access.unwrap_or_default(),
            is_default_store: false,
            created_at: epoch_ms(),
        };
        profiles.push(profile.clone());
        profile
    };

    preferences::set(core, PreferenceChange::BrowserProfiles(profiles.clone()))?;

    if let Some(space_id) = params.link_space_id.as_deref().filter(|id| !id.is_empty()) {
        link_space(core, space_id, Some(saved.id.clone()))?;
    }

    let view = list(core);
    Ok(BrowserProfileUpsertAnswer {
        profile: saved,
        profiles: view.profiles,
        global_default_id: view.global_default_id,
    })
}

pub fn delete(
    core: &Core,
    params: BrowserProfileDeleteParams,
) -> CoreResult<BrowserProfileDeleteAnswer> {
    core.host_mode()
        .forbid_personal_scope("browser profiles")
        .map_err(CoreError::from)?;
    let prefs = core.preferences().get();
    let mut profiles = ensure_profiles(&prefs.browser_profiles);
    let Some(index) = profiles.iter().position(|profile| profile.id == params.id) else {
        return Err("that browser profile does not exist".into());
    };
    if profiles
        .get(index)
        .is_some_and(|profile| profile.is_default_store)
    {
        return Err(
            "the default browser profile cannot be deleted; clear its site data instead".into(),
        );
    }
    if profiles.len() <= 1 {
        return Err("at least one browser profile must remain".into());
    }
    profiles.remove(index);

    let next_default = if prefs.default_browser_profile.as_deref() == Some(params.id.as_str()) {
        global_default(&profiles, None).map(|profile| profile.id.clone())
    } else {
        prefs.default_browser_profile.clone()
    };

    let mut project_pins = prefs.project_browser_profiles.clone();
    project_pins.retain(|_, id| id != &params.id);

    preferences::set(core, PreferenceChange::BrowserProfiles(profiles.clone()))?;
    if next_default != prefs.default_browser_profile {
        preferences::set(core, PreferenceChange::DefaultBrowserProfile(next_default))?;
    }
    if project_pins != prefs.project_browser_profiles {
        preferences::set(core, PreferenceChange::ProjectBrowserProfiles(project_pins))?;
    }

    let mut spaces = core.workspaces().view().spaces;
    let mut spaces_changed = false;
    for space in &mut spaces {
        if space.browser_profile.as_deref() == Some(params.id.as_str()) {
            space.browser_profile = None;
            spaces_changed = true;
        }
    }
    if spaces_changed {
        workspace::set_spaces(core, sikemux_calls::workspace::SpacesParams { spaces })?;
        core.changed(What::ViewNow);
    }

    let view = list(core);
    Ok(BrowserProfileDeleteAnswer {
        deleted_id: params.id,
        profiles: view.profiles,
        global_default_id: view.global_default_id,
    })
}

pub fn set_global(
    core: &Core,
    params: BrowserProfileSetGlobalParams,
) -> CoreResult<BrowserProfilesView> {
    core.host_mode()
        .forbid_personal_scope("browser profiles")
        .map_err(CoreError::from)?;
    let prefs = core.preferences().get();
    let profiles = ensure_profiles(&prefs.browser_profiles);
    if !profiles.iter().any(|profile| profile.id == params.id) {
        return Err("that browser profile does not exist".into());
    }
    preferences::set(
        core,
        PreferenceChange::DefaultBrowserProfile(Some(params.id)),
    )?;
    Ok(list(core))
}

pub fn set_space(
    core: &Core,
    params: BrowserProfileSetSpaceParams,
) -> CoreResult<BrowserProfileSetSpaceAnswer> {
    let spaces = core.workspaces().view().spaces;
    let Some(space) = spaces.iter().find(|space| space.id == params.space_id) else {
        return Err("that space does not exist".into());
    };
    let space_name = space.name.clone();
    let prefs = core.preferences().get();
    let profiles = ensure_profiles(&prefs.browser_profiles);

    if params.create_matching {
        if let Some(existing) = profiles
            .iter()
            .find(|profile| profile.name.eq_ignore_ascii_case(&space_name))
            .cloned()
        {
            link_space(core, &params.space_id, Some(existing.id.clone()))?;
            return Ok(BrowserProfileSetSpaceAnswer {
                space_id: params.space_id,
                profile: Some(existing),
                created: false,
            });
        }
        let created = upsert(
            core,
            BrowserProfileUpsertParams {
                id: None,
                name: space_name,
                slug: None,
                description: None,
                access: None,
                link_space_id: Some(params.space_id.clone()),
            },
        )?;
        return Ok(BrowserProfileSetSpaceAnswer {
            space_id: params.space_id,
            profile: Some(created.profile),
            created: true,
        });
    }

    let profile = match params.profile_id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => {
            let found = profiles
                .iter()
                .find(|profile| profile.id == id)
                .cloned()
                .ok_or_else(|| CoreError::from("that browser profile does not exist"))?;
            link_space(core, &params.space_id, Some(found.id.clone()))?;
            Some(found)
        }
        None => {
            link_space(core, &params.space_id, None)?;
            None
        }
    };

    Ok(BrowserProfileSetSpaceAnswer {
        space_id: params.space_id,
        profile,
        created: false,
    })
}

pub fn set_project(core: &Core, params: BrowserProfileSetProjectParams) -> CoreResult<()> {
    let prefs = core.preferences().get();
    let profiles = ensure_profiles(&prefs.browser_profiles);
    let next_id = params.profile_id.as_deref().filter(|id| !id.is_empty());
    if let Some(id) = next_id {
        if !profiles.iter().any(|profile| profile.id == id) {
            return Err("that browser profile does not exist".into());
        }
    }
    let mut pins = prefs.project_browser_profiles.clone();
    core.workspaces().reaches.with_resolver(|resolve_path| {
        let target = resolve_path(Path::new(&params.project));
        pins.retain(|folder, _| resolve_path(Path::new(folder)) != target);
    });
    if let Some(id) = next_id {
        pins.insert(params.project, id.to_owned());
    }
    preferences::set(core, PreferenceChange::ProjectBrowserProfiles(pins))?;
    Ok(())
}

pub fn resolve(
    core: &Core,
    params: BrowserProfileResolveParams,
) -> CoreResult<BrowserProfileResolveAnswer> {
    let prefs = core.preferences().get();
    let profiles = ensure_profiles(&prefs.browser_profiles);
    let global_default_id = global_default(&profiles, prefs.default_browser_profile.as_deref())
        .map(|profile| profile.id.clone())
        .unwrap_or_else(|| default_profile().id);

    let mut workspace = core.workspaces().view();
    let reaches = &core.workspaces().reaches;
    reaches.follow(&mut workspace.projects);

    let project_info = params
        .project
        .as_deref()
        .filter(|path| !path.is_empty())
        .and_then(|folder| {
            reaches.with_resolver(|resolve_path| {
                let target = resolve_path(Path::new(folder));
                workspace
                    .projects
                    .iter()
                    .find(|project| resolve_path(&project.path) == target)
            })
        });

    let inherited = resolve_for_project(
        &profiles,
        prefs.default_browser_profile.as_deref(),
        &prefs.project_browser_profiles,
        &workspace.spaces,
        &workspace.projects,
        params
            .project
            .as_deref()
            .filter(|path| !path.is_empty())
            .or_else(|| project_info.map(|project| project.path.to_str().unwrap_or_default())),
        project_info.map(|project| project.name.as_str()),
        project_info.and_then(|project| project.space.as_deref()),
        Some(reaches),
    );

    let find_by_handle = |handle: &str| {
        profiles
            .iter()
            .find(|profile| {
                profile.id == handle
                    || profile.slug.eq_ignore_ascii_case(handle)
                    || profile.name.eq_ignore_ascii_case(handle)
            })
            .cloned()
    };

    let agent_name = params.agent_id.as_deref().and_then(|agent_id| {
        core.names()
            .get(agent_id)
            .map(|entry| format!("@{}", entry.name))
    });

    let resolved = if let Some(explicit) = params
        .explicit_profile
        .as_deref()
        .map(str::trim)
        .filter(|handle| !handle.is_empty())
    {
        let Some(profile) = find_by_handle(explicit) else {
            let valid: Vec<&str> = profiles
                .iter()
                .map(|profile| profile.slug.as_str())
                .collect();
            return Err(format!(
                "unknown browser profile \"{explicit}\"; available profiles: {}",
                valid.join(", ")
            )
            .into());
        };
        if params.agent_id.is_some() {
            ResolvedBrowserProfile {
                profile,
                source: ProfileSource::AgentOverride,
                source_label: agent_name.clone(),
            }
        } else {
            ResolvedBrowserProfile {
                profile,
                source: ProfileSource::TabOverride,
                source_label: None,
            }
        }
    } else if let Some(override_id) = params.tab_override.as_deref().filter(|id| !id.is_empty()) {
        if let Some(profile) = find_by_handle(override_id) {
            if let Some(by) = params.tab_override_by.filter(|by| !by.is_empty()) {
                ResolvedBrowserProfile {
                    profile,
                    source: ProfileSource::AgentOverride,
                    source_label: Some(by),
                }
            } else {
                ResolvedBrowserProfile {
                    profile,
                    source: ProfileSource::TabOverride,
                    source_label: None,
                }
            }
        } else {
            inherited.clone()
        }
    } else {
        inherited.clone()
    };

    if params.agent_id.is_some() {
        match resolved.profile.access {
            ProfileAccess::Standard => {}
            ProfileAccess::ManualOnly => {
                return Err(format!(
                    "browser profile \"{}\" ({}) is set to manual only; ask the person to open or take over this page directly",
                    resolved.profile.name, resolved.profile.slug
                )
                .into());
            }
            ProfileAccess::AskOutsideProject => {
                if resolved.profile.id != inherited.profile.id {
                    let target = params
                        .url
                        .as_deref()
                        .filter(|url| !url.is_empty())
                        .unwrap_or("this page");
                    return Err(format!(
                        "browser profile \"{}\" ({}) is protected outside its assigned Space/Playbook (this project defaults to \"{}\"). Ask the person before opening {} in it.",
                        resolved.profile.name, resolved.profile.slug, inherited.profile.name, target
                    )
                    .into());
                }
            }
        }
    }

    Ok(BrowserProfileResolveAnswer {
        resolved,
        inherited,
        profiles,
        global_default_id,
    })
}

pub fn brief_line(core: &Core, project: &str) -> Option<String> {
    let prefs = core.preferences().get();
    let profiles = ensure_profiles(&prefs.browser_profiles);
    if profiles.len() <= 1 {
        return None;
    }
    let mut workspace = core.workspaces().view();
    let reaches = &core.workspaces().reaches;
    reaches.follow(&mut workspace.projects);
    let project_info = reaches.with_resolver(|resolve_path| {
        let target = resolve_path(Path::new(project));
        workspace
            .projects
            .iter()
            .find(|entry| resolve_path(&entry.path) == target)
    });
    let default = resolve_for_project(
        &profiles,
        prefs.default_browser_profile.as_deref(),
        &prefs.project_browser_profiles,
        &workspace.spaces,
        &workspace.projects,
        Some(project),
        project_info.map(|entry| entry.name.as_str()),
        project_info.and_then(|entry| entry.space.as_deref()),
        Some(reaches),
    );
    let mut ordered: Vec<_> = profiles.iter().collect();
    sikemux_base::sort::by(&mut ordered, |a, b| {
        (b.id == default.profile.id)
            .cmp(&(a.id == default.profile.id))
            .then_with(|| a.slug.cmp(&b.slug))
            .then_with(|| a.id.cmp(&b.id))
    });
    let entries: Vec<String> = ordered
        .into_iter()
        .map(|profile| {
            let mut tags = Vec::new();
            if profile.id == default.profile.id {
                tags.push("default");
            }
            match profile.access {
                ProfileAccess::Standard => {}
                ProfileAccess::AskOutsideProject => tags.push("ask outside project"),
                ProfileAccess::ManualOnly => tags.push("manual only"),
            }
            let detail = match (tags.is_empty(), profile.description.trim().is_empty()) {
                (true, true) => String::new(),
                (false, true) => format!(" ({})", tags.join(", ")),
                (true, false) => format!(" ({})", crate::text::one_line(&profile.description)),
                (false, false) => format!(
                    " ({}: {})",
                    tags.join(", "),
                    crate::text::one_line(&profile.description)
                ),
            };
            format!("{}{detail}", profile.slug)
        })
        .collect();
    Some(format!(
        "Browser profiles: {}. Pass profile to browser_navigate when another account is needed.",
        entries.join("; ")
    ))
}

fn link_space(core: &Core, space_id: &str, profile_id: Option<String>) -> CoreResult<()> {
    let mut spaces = core.workspaces().view().spaces;
    let Some(space) = spaces.iter_mut().find(|space| space.id == space_id) else {
        return Err("that space does not exist".into());
    };
    space.browser_profile = profile_id;
    workspace::set_spaces(core, sikemux_calls::workspace::SpacesParams { spaces })?;
    core.changed(What::ViewNow);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::browser_profiles::DEFAULT_PROFILE_ID;
    use sikemux_view::workspace::ProjectStanding;

    fn make_profile(id: &str, name: &str) -> BrowserProfile {
        BrowserProfile {
            id: id.to_owned(),
            slug: unique_slug(name, &[], None),
            name: name.to_owned(),
            description: String::new(),
            access: ProfileAccess::Standard,
            is_default_store: false,
            created_at: 0,
        }
    }

    fn make_project(name: &str, path: &str, space: Option<&str>) -> ProjectInfo {
        ProjectInfo {
            id: format!("proj-{name}"),
            name: name.to_owned(),
            path: PathBuf::from(path),
            pinned: false,
            added_at: 0,
            space: space.map(str::to_owned),
            space_parent: None,
            space_followed: false,
            space_unassigned: false,
            code_hosts: BTreeMap::new(),
            identity: None,
            repos: Vec::new(),
            attached_folders: Vec::new(),
            copies: Vec::new(),
            git: None,
            launcher: None,
            worktree_default: false,
            code_host: None,
            saved_chats: BTreeMap::new(),
            chief: None,
            chief_count: 0,
            chief_home: None,
            agents: 0,
            standing: ProjectStanding::AtRest,
            calls: 0,
            cloning: None,
            shared: None,
            browser_profile: None,
            space_home: false,
            execution_lease: None,
            work_badge: None,
            org_project: None,
            org_match_hint: None,
            org_affinity: None,
            permission_policy: None,
            kept_separate: Vec::new(),
        }
    }

    fn make_space(id: &str, name: &str, browser_profile: Option<&str>) -> SpaceInfo {
        SpaceInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            icon: String::new(),
            browser_profile: browser_profile.map(str::to_owned),
            org_id: None,
            chief: None,
            overlap_spaces: Vec::new(),
        }
    }

    #[test]
    fn parent_pinned_child_inherits() {
        let profiles = vec![default_profile(), make_profile("prof-acme", "Acme")];
        let mut projects = vec![
            make_project("acme", "/proj/acme", None),
            make_project("ai-service", "/proj/acme/ai-service", None),
        ];
        let pins = BTreeMap::from([("/proj/acme".to_owned(), "prof-acme".to_owned())]);

        let resolved = resolve_for_project(
            &profiles,
            None,
            &pins,
            &[],
            &projects,
            Some("/proj/acme/ai-service"),
            Some("ai-service"),
            None,
            None,
        );
        assert_eq!(resolved.profile.id, "prof-acme");
        assert_eq!(resolved.source, ProfileSource::ParentProject);
        assert_eq!(resolved.source_label.as_deref(), Some("acme"));

        let reaches = Reaches::default();
        apply_to_projects(&profiles, None, &pins, &[], &mut projects, &reaches);
        let parent_view = projects[0].browser_profile.as_ref().unwrap();
        assert_eq!(parent_view.profile.id, "prof-acme");
        assert_eq!(parent_view.source, ProfileSource::Playbook);
        let child_view = projects[1].browser_profile.as_ref().unwrap();
        assert_eq!(child_view.profile.id, "prof-acme");
        assert_eq!(child_view.source, ProfileSource::ParentProject);
        assert_eq!(child_view.source_label.as_deref(), Some("acme"));
    }

    #[test]
    fn nested_grandparent_and_parent_nearest_ancestor_wins() {
        let profiles = vec![
            default_profile(),
            make_profile("prof-org", "Org"),
            make_profile("prof-acme", "Acme"),
        ];
        let projects = vec![
            make_project("org", "/proj/org", None),
            make_project("acme", "/proj/org/acme", None),
            make_project("ai-service", "/proj/org/acme/ai-service", None),
        ];
        let mut pins = BTreeMap::from([
            ("/proj/org".to_owned(), "prof-org".to_owned()),
            ("/proj/org/acme".to_owned(), "prof-acme".to_owned()),
        ]);

        let nearest = resolve_for_project(
            &profiles,
            None,
            &pins,
            &[],
            &projects,
            Some("/proj/org/acme/ai-service"),
            Some("ai-service"),
            None,
            None,
        );
        assert_eq!(nearest.profile.id, "prof-acme");
        assert_eq!(nearest.source, ProfileSource::ParentProject);
        assert_eq!(nearest.source_label.as_deref(), Some("acme"));

        pins.remove("/proj/org/acme");
        let grandparent = resolve_for_project(
            &profiles,
            None,
            &pins,
            &[],
            &projects,
            Some("/proj/org/acme/ai-service"),
            Some("ai-service"),
            None,
            None,
        );
        assert_eq!(grandparent.profile.id, "prof-org");
        assert_eq!(grandparent.source, ProfileSource::ParentProject);
        assert_eq!(grandparent.source_label.as_deref(), Some("org"));
    }

    #[test]
    fn child_explicit_override_beats_parent_and_clear_restores_inheritance() {
        let profiles = vec![
            default_profile(),
            make_profile("prof-acme", "Acme"),
            make_profile("prof-staging", "Staging"),
        ];
        let projects = vec![
            make_project("acme", "/proj/acme", None),
            make_project("ai-service", "/proj/acme/ai-service", None),
        ];
        let mut pins = BTreeMap::from([
            ("/proj/acme".to_owned(), "prof-acme".to_owned()),
            (
                "/proj/acme/ai-service".to_owned(),
                "prof-staging".to_owned(),
            ),
        ]);

        let named_override = resolve_for_project(
            &profiles,
            None,
            &pins,
            &[],
            &projects,
            Some("/proj/acme/ai-service"),
            Some("ai-service"),
            None,
            None,
        );
        assert_eq!(named_override.profile.id, "prof-staging");
        assert_eq!(named_override.source, ProfileSource::Playbook);

        pins.insert(
            "/proj/acme/ai-service".to_owned(),
            DEFAULT_PROFILE_ID.to_owned(),
        );
        let default_override = resolve_for_project(
            &profiles,
            None,
            &pins,
            &[],
            &projects,
            Some("/proj/acme/ai-service"),
            Some("ai-service"),
            None,
            None,
        );
        assert_eq!(default_override.profile.id, DEFAULT_PROFILE_ID);
        assert_eq!(default_override.source, ProfileSource::Playbook);

        pins.remove("/proj/acme/ai-service");
        let inherited = resolve_for_project(
            &profiles,
            None,
            &pins,
            &[],
            &projects,
            Some("/proj/acme/ai-service"),
            Some("ai-service"),
            None,
            None,
        );
        assert_eq!(inherited.profile.id, "prof-acme");
        assert_eq!(inherited.source, ProfileSource::ParentProject);
        assert_eq!(inherited.source_label.as_deref(), Some("acme"));
    }

    #[test]
    fn sibling_prefix_does_not_inherit_from_parent() {
        let profiles = vec![default_profile(), make_profile("prof-acme", "Acme")];
        let projects = vec![
            make_project("acme", "/proj/acme", None),
            make_project("acme-other", "/proj/acme-other", None),
        ];
        let pins = BTreeMap::from([("/proj/acme".to_owned(), "prof-acme".to_owned())]);

        let sibling = resolve_for_project(
            &profiles,
            None,
            &pins,
            &[],
            &projects,
            Some("/proj/acme-other"),
            Some("acme-other"),
            None,
            None,
        );
        assert_eq!(sibling.profile.id, DEFAULT_PROFILE_ID);
        assert_eq!(sibling.source, ProfileSource::Global);
        assert_eq!(sibling.source_label, None);
    }

    #[test]
    fn parent_pin_beats_space_and_space_home_never_participates() {
        let profiles = vec![
            default_profile(),
            make_profile("prof-acme", "Acme"),
            make_profile("prof-space", "Work"),
        ];
        let spaces = vec![make_space("space-work", "Work", Some("prof-space"))];
        let mut space_home = make_project("Work", "/proj/space-root", Some("space-work"));
        space_home.space_home = true;
        let projects = vec![
            make_project("acme", "/proj/acme", Some("space-work")),
            make_project("ai-service", "/proj/acme/ai-service", Some("space-work")),
            space_home,
            make_project("nested-under-home", "/proj/space-root/app", None),
        ];
        let pins = BTreeMap::from([
            ("/proj/acme".to_owned(), "prof-acme".to_owned()),
            ("/proj/space-root".to_owned(), "prof-acme".to_owned()),
        ]);

        let child = resolve_for_project(
            &profiles,
            None,
            &pins,
            &spaces,
            &projects,
            Some("/proj/acme/ai-service"),
            Some("ai-service"),
            Some("space-work"),
            None,
        );
        assert_eq!(child.profile.id, "prof-acme");
        assert_eq!(child.source, ProfileSource::ParentProject);

        let under_home = resolve_for_project(
            &profiles,
            None,
            &pins,
            &spaces,
            &projects,
            Some("/proj/space-root/app"),
            Some("nested-under-home"),
            None,
            None,
        );
        assert_eq!(under_home.profile.id, DEFAULT_PROFILE_ID);
        assert_eq!(under_home.source, ProfileSource::Global);
    }

    #[tokio::test]
    async fn mcp_resolve_inherits_parent_profile_and_honors_ask_outside_project() {
        use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
        use crate::server::ServerCore;

        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let parent_dir = root.path().join("acme");
        let child_dir = parent_dir.join("ai-service");
        let sibling_dir = root.path().join("acme-other");
        std::fs::create_dir_all(&child_dir).unwrap();
        std::fs::create_dir_all(&sibling_dir).unwrap();

        let core = Core::new(Default::default(), Some(data.path())).unwrap();
        let parent = workspace::add_project(&core, AddProjectParams::at(parent_dir.clone()))
            .await
            .unwrap();
        let child = workspace::add_project(&core, AddProjectParams::at(child_dir.clone()))
            .await
            .unwrap();
        let sibling = workspace::add_project(&core, AddProjectParams::at(sibling_dir.clone()))
            .await
            .unwrap();

        let created = upsert(
            &core,
            BrowserProfileUpsertParams {
                id: None,
                name: "Acme".into(),
                slug: Some("acme".into()),
                description: None,
                access: Some(ProfileAccess::AskOutsideProject),
                link_space_id: None,
            },
        )
        .unwrap();
        let acme_id = created.profile.id.clone();

        set_project(
            &core,
            BrowserProfileSetProjectParams {
                project: parent.path.to_string_lossy().into_owned(),
                profile_id: Some(acme_id.clone()),
            },
        )
        .unwrap();

        let child_path = child.path.to_string_lossy().into_owned();
        let child_answer = resolve(
            &core,
            BrowserProfileResolveParams {
                project: Some(child_path.clone()),
                agent_id: Some("agent-child".into()),
                explicit_profile: None,
                tab_override: None,
                tab_override_by: None,
                url: Some("https://app.example.com".into()),
            },
        )
        .unwrap();
        assert_eq!(child_answer.resolved.profile.id, acme_id);
        assert_eq!(child_answer.resolved.source, ProfileSource::ParentProject);
        assert_eq!(
            child_answer.resolved.source_label.as_deref(),
            Some(parent.name.as_str())
        );

        let brief = brief_line(&core, &child_path).unwrap();
        assert!(
            brief.contains("acme (default, ask outside project)"),
            "expected inherited default in brief line, got: {brief}"
        );

        let sibling_path = sibling.path.to_string_lossy().into_owned();
        let sibling_answer = resolve(
            &core,
            BrowserProfileResolveParams {
                project: Some(sibling_path.clone()),
                agent_id: Some("agent-sibling".into()),
                explicit_profile: None,
                tab_override: None,
                tab_override_by: None,
                url: Some("https://example.com".into()),
            },
        )
        .unwrap();
        assert_eq!(sibling_answer.resolved.profile.id, DEFAULT_PROFILE_ID);
        assert_eq!(sibling_answer.resolved.source, ProfileSource::Global);

        // Explicit child override to Default beats parent, and clearing restores inheritance.
        set_project(
            &core,
            BrowserProfileSetProjectParams {
                project: child_path.clone(),
                profile_id: Some(DEFAULT_PROFILE_ID.to_owned()),
            },
        )
        .unwrap();
        let overridden = resolve(
            &core,
            BrowserProfileResolveParams {
                project: Some(child_path.clone()),
                agent_id: None,
                explicit_profile: None,
                tab_override: None,
                tab_override_by: None,
                url: None,
            },
        )
        .unwrap();
        assert_eq!(overridden.resolved.profile.id, DEFAULT_PROFILE_ID);
        assert_eq!(overridden.resolved.source, ProfileSource::Playbook);

        set_project(
            &core,
            BrowserProfileSetProjectParams {
                project: child_path.clone(),
                profile_id: None,
            },
        )
        .unwrap();
        let restored = resolve(
            &core,
            BrowserProfileResolveParams {
                project: Some(child_path),
                agent_id: None,
                explicit_profile: None,
                tab_override: None,
                tab_override_by: None,
                url: None,
            },
        )
        .unwrap();
        assert_eq!(restored.resolved.profile.id, acme_id);
        assert_eq!(restored.resolved.source, ProfileSource::ParentProject);
    }

    #[test]
    fn apply_to_projects_caches_managed_root_without_holding_reaches_lock() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let reaches = Reaches::with_data_dir(Some(data.path()));

        let parent_dir = root.path().join("parent");
        let child_dir = parent_dir.join("child");
        let managed_dir = data.path().join("projects").join("proj-managed");
        for dir in [&parent_dir, &child_dir, &managed_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }

        let work = make_profile("work", "Work");
        let profiles = vec![default_profile(), work.clone()];

        // Pin both parent_dir and data.path() so a managed project under data/projects/ would
        // inherit ParentProject if managed-root detection broke.
        let mut project_pins = BTreeMap::new();
        project_pins.insert(parent_dir.to_string_lossy().into_owned(), work.id.clone());
        project_pins.insert(data.path().to_string_lossy().into_owned(), work.id.clone());

        let mut projects = vec![
            ProjectInfo {
                id: "p-data".into(),
                name: "Data".into(),
                path: data.path().to_path_buf(),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "p-parent".into(),
                name: "Parent".into(),
                path: parent_dir.clone(),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "p-child".into(),
                name: "Child".into(),
                path: child_dir.clone(),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "proj-managed".into(),
                name: "Managed".into(),
                path: managed_dir.clone(),
                ..ProjectInfo::default()
            },
        ];

        apply_to_projects(&profiles, None, &project_pins, &[], &mut projects, &reaches);

        let by_id = |id: &str| {
            projects
                .iter()
                .find(|p| p.id == id)
                .and_then(|p| p.browser_profile.as_ref())
                .expect("resolved profile")
        };
        assert_eq!(by_id("p-child").profile.id, work.id);
        assert_eq!(by_id("p-child").source, ProfileSource::ParentProject);
        assert_eq!(by_id("proj-managed").profile.id, DEFAULT_PROFILE_ID);
        assert_eq!(by_id("proj-managed").source, ProfileSource::Global);

        // Verify with_resolver never holds Reaches.cache across caller work (re-entry succeeds).
        let direct = reaches.with_resolver(|resolve| {
            let a = resolve(&child_dir);
            let b = reaches.resolve_path(&child_dir);
            (a, b)
        });
        assert_eq!(direct.0, direct.1);
    }
}
