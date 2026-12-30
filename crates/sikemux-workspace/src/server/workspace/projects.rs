use super::*;

impl Workspaces {
    pub(super) fn add_project(
        &self,
        path: PathBuf,
        name: Option<String>,
        id: Option<String>,
        space: Option<String>,
    ) -> CoreResult<ProjectInfo> {
        let path = canonical_path(&path);
        let (path, name) = normalize_project_input(path, name);
        let path = canonical_path(&path);
        let still = self.standing_still();
        let project = self.change(|saved| {
            if let Some(project) = saved
                .projects
                .iter()
                .find(|project| canonical_path(&project.path) == path)
            {
                return Ok(project.clone());
            }
            let merged = |merged: &MergedFolder| canonical_path(&merged.from) == path;
            let _still = match saved.merged.iter().any(merged) {
                true => Some(still?),
                false => None,
            };
            if saved.projects.len() >= MAX_PROJECTS {
                return Err("this host already keeps as many projects as it can".into());
            }
            let id = id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            if saved.project(&id).is_some() {
                return Err("a project with that id is already on this host".into());
            }
            let name = name
                .map(|name| {
                    name.trim()
                        .chars()
                        .take(MAX_TITLE_CHARS)
                        .collect::<String>()
                })
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| path.display().to_string());
            let name = sikemux_view::workspace::canonical_project_name(&name, &path, None);
            let repos = if crate::git::is_git_repo(&path) {
                vec![make_project_repo(path.clone(), None, true, None)]
            } else {
                Vec::new()
            };
            let project = ProjectInfo {
                id,
                name,
                path,
                pinned: false,
                added_at: epoch_ms(),
                space,
                space_parent: None,
                space_followed: false,
                space_unassigned: false,
                code_hosts: Default::default(),
                identity: Some(sikemux_view::workspace::new_workspace_identity(
                    &uuid::Uuid::new_v4().to_string(),
                )),
                copies: Vec::new(),
                git: None,
                repos,
                attached_folders: Vec::new(),
                launcher: None,
                code_host: None,
                worktree_default: false,
                saved_chats: BTreeMap::new(),
                chief: None,
                chief_count: 0,
                chief_home: None,
                agents: 0,
                standing: Default::default(),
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
            };
            check_project(&project, saved)?;
            saved
                .merged
                .retain(|merged| canonical_path(&merged.from) != project.path);
            saved.projects.push(project.clone());
            Ok(project)
        })?;
        self.invalidate_canonical_paths();
        self.recent_stale();
        Ok(project)
    }

    /// Makes `agent_id` the project's chief, its `count`th.
    pub fn set_chief(&self, project_id: &str, agent_id: &str, count: u32) -> CoreResult<()> {
        self.change(|saved| {
            let project = (saved.projects.iter_mut())
                .find(|project| project.id == project_id)
                .ok_or_else(|| CoreError::from("that project is not on this host"))?;
            project.chief = Some(agent_id.to_owned());
            project.chief_count = count;
            if project.space_home {
                if let Some(space_id) = project.space.as_deref() {
                    if let Some(space) = saved.spaces.iter_mut().find(|s| s.id == space_id) {
                        space.chief = Some(agent_id.to_owned());
                    }
                }
            }
            Ok(())
        })
    }

    /// Root folder for managed project homes (`data_dir/projects/`).
    pub fn projects_dir(&self) -> PathBuf {
        managed_projects_root(self.data_dir.as_deref())
    }

    /// Managed directory for a 0-repo or org-materialized project (`data_dir/projects/<project_id>`).
    pub fn project_dir(&self, project_id: &str) -> PathBuf {
        let safe: String = project_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let slug = if safe.is_empty() {
            "project".to_owned()
        } else {
            safe
        };
        self.projects_dir().join(slug)
    }

    /// Whether `path` lies inside this host's managed project homes (`data_dir/projects/`).
    pub fn is_managed_project(&self, path: &Path) -> bool {
        let root = managed_projects_root(self.data_dir.as_deref());
        if (path != root && path.starts_with(&root)) || is_managed_project_segment(path) {
            return true;
        }
        let canonical_root = self.canonical_path(&root);
        let canonical_target = self.canonical_path(path);
        canonical_target != canonical_root && canonical_target.starts_with(&canonical_root)
    }

    /// Atomically mutates the persisted projects list (used by org catalog sync and linking).
    pub fn mutate_projects<R>(
        &self,
        f: impl FnOnce(&mut Vec<ProjectInfo>, &[SpaceInfo], &Path) -> CoreResult<R>,
    ) -> CoreResult<R> {
        let projects_root = self.projects_dir();
        let result = self.change(|saved| {
            let spaces = saved.spaces.clone();
            let out = f(&mut saved.projects, &spaces, &projects_root)?;
            for project in &saved.projects {
                check_project(project, saved)?;
            }
            Ok(out)
        })?;
        self.invalidate_canonical_paths();
        self.recent_stale();
        Ok(result)
    }

    /// Managed directory for a Space entourage (`data_dir/spaces/<space_id>`).
    pub fn space_dir(&self, space_id: &str) -> PathBuf {
        let safe: String = space_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let slug = if safe.is_empty() {
            "space".to_owned()
        } else {
            safe
        };
        match &self.data_dir {
            Some(dir) => dir.join("spaces").join(slug),
            None => std::env::temp_dir().join("sikemux-spaces").join(slug),
        }
    }

    /// Ensures the managed non-git entourage home folder and backing `ProjectInfo` exist for
    /// `space_id`, returning the Space's managed `ProjectInfo`.
    pub fn ensure_space_home(&self, space_id: &str) -> CoreResult<ProjectInfo> {
        let space = self
            .space_info(space_id)
            .ok_or_else(|| CoreError::from("that space is not on this host"))?;
        let dir = self.space_dir(space_id);
        std::fs::create_dir_all(&dir)
            .map_err(|error| CoreError::from(format!("could not create space folder: {error}")))?;
        let path = sikemux_process::files::real_path(&dir).unwrap_or(dir);
        let project_id = sikemux_view::workspace::space_home_project_id(space_id);
        let identity = sikemux_view::workspace::space_home_identity(space_id);
        let project = self.change(|saved| {
            if let Some(existing) = saved
                .projects
                .iter_mut()
                .find(|project| project.id == project_id || project.path == path)
            {
                existing.name = space.name.clone();
                existing.space = Some(space.id.clone());
                existing.space_home = true;
                existing.identity = Some(identity.clone());
                if existing.chief.is_none() && space.chief.is_some() {
                    existing.chief = space.chief.clone();
                }
                return Ok(existing.clone());
            }
            let project = ProjectInfo {
                id: project_id,
                name: space.name.clone(),
                path,
                pinned: false,
                added_at: epoch_ms(),
                space: Some(space.id.clone()),
                space_parent: None,
                space_followed: false,
                space_unassigned: false,
                code_hosts: Default::default(),
                identity: Some(identity),
                copies: Vec::new(),
                git: None,
                repos: Vec::new(),
                attached_folders: Vec::new(),
                launcher: None,
                code_host: None,
                worktree_default: false,
                saved_chats: BTreeMap::new(),
                chief: space.chief.clone(),
                chief_count: 0,
                chief_home: None,
                agents: 0,
                standing: Default::default(),
                calls: 0,
                cloning: None,
                shared: None,
                browser_profile: None,
                space_home: true,
                execution_lease: None,
                work_badge: None,
                org_project: None,
                org_match_hint: None,
                org_affinity: None,
                permission_policy: None,
                kept_separate: Vec::new(),
            };
            saved.projects.push(project.clone());
            Ok(project)
        })?;
        self.invalidate_canonical_paths();
        Ok(project)
    }

    pub fn spaces(&self) -> Vec<SpaceInfo> {
        self.published.locked().saved.spaces.clone()
    }

    pub fn space_info(&self, id: &str) -> Option<SpaceInfo> {
        self.published
            .locked()
            .saved
            .spaces
            .iter()
            .find(|space| space.id == id)
            .cloned()
    }

    pub fn space_of_chief(&self, agent_id: &str) -> Option<SpaceInfo> {
        let published = self.published.locked();
        if let Some(space) = published
            .saved
            .spaces
            .iter()
            .find(|space| space.chief.as_deref() == Some(agent_id))
        {
            return Some(space.clone());
        }
        let project = published
            .saved
            .projects
            .iter()
            .find(|project| project.space_home && project.chief.as_deref() == Some(agent_id))?;
        let space_id = project.space.as_deref()?;
        published
            .saved
            .spaces
            .iter()
            .find(|space| space.id == space_id)
            .cloned()
    }

    pub(super) fn inherited_space(&self, path: &Path) -> Option<String> {
        let projects = self.projects();
        self.reaches.inherited_space(path, &projects)
    }

    /// Resolves the effective Space for a project folder path, accounting for inherited spaces.
    pub fn space_of_path(&self, path: &Path) -> Option<SpaceInfo> {
        let mut projects = self.projects();
        self.reaches.follow(&mut projects);
        let canonical = self.canonical_path(path);
        let resolved = self.project_of(&canonical);
        let project = projects.iter().find(|p| {
            let known = self.canonical_path(&p.path);
            p.path == path
                || known == canonical
                || p.path.to_string_lossy() == resolved
                || known.to_string_lossy() == resolved
                || p.id == resolved
        })?;
        let space_id = project.space.as_deref()?;
        self.space_info(space_id)
    }

    /// Every non-space-home project belonging to `space_id` (including inherited spaces).
    pub fn projects_in_space(&self, space_id: &str) -> Vec<ProjectInfo> {
        let mut projects = self.projects();
        self.reaches.follow(&mut projects);
        projects
            .into_iter()
            .filter(|project| !project.space_home && project.space.as_deref() == Some(space_id))
            .collect()
    }

    /// The project no longer has a chief of its own, because another host's outranks it. Its
    /// count stays, so the next chief made here comes after it.
    pub fn stand_down(&self, project_id: &str) -> CoreResult<()> {
        self.change(|saved| {
            if let Some(project) =
                (saved.projects.iter_mut()).find(|project| project.id == project_id)
            {
                project.chief = None;
            }
            Ok(())
        })
    }

    /// The project `cwd` is in, added when it is in none, for an agent that
    /// started there.
    pub fn project_for(&self, cwd: &Path) -> CoreResult<String> {
        let path = PathBuf::from(self.project_of(cwd));
        if is_managed_host_mirror(cwd) || is_managed_host_mirror(&path) {
            return Err("managed host mirrors are not standalone projects".into());
        }
        Ok(self.add_project(path, None, None, None)?.id)
    }

    /// Stops offering a project, and forgets the agents in it, answering its id, path, and
    /// locally attached repository paths. Resolves by `project_id` first when provided.
    pub(super) fn remove_project(
        &self,
        path: &Path,
        project_id: Option<&str>,
    ) -> CoreResult<(String, PathBuf, Vec<PathBuf>)> {
        let removed = self.change(|saved| {
            let target = project_id
                .and_then(|wanted| saved.projects.iter().find(|project| project.id == wanted))
                .or_else(|| {
                    let canonical = canonical_path(path);
                    saved.projects.iter().find(|project| {
                        project.path == path || canonical_path(&project.path) == canonical
                    })
                })
                .ok_or_else(|| CoreError::from("that folder is not a project on this host"))?;
            let id = target.id.clone();
            let removed_path = target.path.clone();
            let mut released: Vec<PathBuf> = target
                .local_repos()
                .map(|(_, repo_path)| repo_path.to_path_buf())
                .collect();
            if !target.space_home && !self.is_managed_project(&removed_path) {
                released.push(removed_path.clone());
            }
            saved.projects.retain(|project| project.id != id);
            saved.agents.retain(|kept| kept.agent.project != id);
            saved.merged.retain(|merged| merged.into != id);
            self.reaches.prune_redundant_unassigned(&mut saved.projects);
            Ok((id, removed_path, released))
        })?;
        self.invalidate_canonical_paths();
        self.recent_stale();
        Ok(removed)
    }

    pub(super) fn update_project(
        &self,
        id: &str,
        patch: Map<String, Value>,
    ) -> CoreResult<ProjectInfo> {
        let space_patched = patch.contains_key("space");
        let saved_projects = self.change(|saved| {
            let current = (saved.projects.iter())
                .find(|project| project.id == id)
                .ok_or_else(|| CoreError::from("that project is not on this host"))?;
            let mut project = patched(
                current,
                patch,
                &[
                    "id",
                    "path",
                    "identity",
                    "copies",
                    "repos",
                    "attachedFolders",
                    "chief",
                    "agents",
                    "standing",
                    "calls",
                    "spaceParent",
                    "spaceFollowed",
                    "spaceUnassigned",
                    "orgProject",
                    "orgMatchHint",
                ],
            )?;
            check_project(&project, saved)?;
            if space_patched {
                let inherited = self.reaches.inherited_space(&project.path, &saved.projects);
                match project.space.as_deref() {
                    Some(wanted) if inherited.as_deref() == Some(wanted) => {
                        project.space = None;
                        project.space_unassigned = false;
                    }
                    Some(_) => {
                        project.space_unassigned = false;
                    }
                    None => {
                        project.space_unassigned = inherited.is_some();
                    }
                }
            }
            if let Some(kept) = saved.projects.iter_mut().find(|known| known.id == id) {
                *kept = project;
            }
            if space_patched {
                self.reaches.prune_redundant_unassigned(&mut saved.projects);
            }
            Ok(saved.projects.clone())
        })?;
        let mut resolved = saved_projects;
        self.reaches.follow(&mut resolved);
        resolved
            .into_iter()
            .find(|project| project.id == id)
            .ok_or_else(|| CoreError::from("that project is not on this host"))
    }

    /// Lists the repositories attached to `project_id`.
    pub fn project_repos(&self, project_id: &str) -> CoreResult<Vec<AttachedRepo>> {
        self.published
            .locked()
            .saved
            .project(project_id)
            .map(|project| project.repos.clone())
            .ok_or_else(|| CoreError::from("that project is not on this host"))
    }

    /// Attaches a git repository at `path` to `project_id`, maintaining the single-primary
    /// invariant whenever `repos` is non-empty. Idempotent when `path` is already attached.
    pub fn attach_project_repo(
        &self,
        project_id: &str,
        path: PathBuf,
        name: Option<String>,
        primary: bool,
    ) -> CoreResult<ProjectInfo> {
        let path = canonical_path(&path);
        let (path, name) = normalize_project_input(path, name);
        let path = canonical_path(&path);
        let updated = self.change(|saved| {
            let duplicate = saved
                .projects
                .iter()
                .find(|other| {
                    other.id != project_id
                        && !other.space_home
                        && !self.is_managed_project(&other.path)
                        && canonical_path(&other.path) == path
                })
                .map(|other| sikemux_view::workspace::DuplicateProjectHint {
                    project_id: other.id.clone(),
                    project_name: other.name.clone(),
                    path: other.path.clone(),
                });
            let mut updated = {
                let project = saved
                    .projects
                    .iter_mut()
                    .find(|project| project.id == project_id)
                    .ok_or_else(|| CoreError::from("that project is not on this host"))?;
                if project.space_home {
                    return Err(
                        "a space home cannot attach repositories directly; attach repositories to a project in the space"
                            .into(),
                    );
                }
                if let Some(pos) = project.repos.iter().position(|repo| {
                    repo.path
                        .as_deref()
                        .is_some_and(|existing| canonical_path(existing) == path)
                }) {
                    if let Some(alias) = name
                        .as_deref()
                        .map(str::trim)
                        .filter(|alias| !alias.is_empty())
                    {
                        if let Some(repo) = project.repos.get_mut(pos) {
                            repo.name = alias.chars().take(MAX_TITLE_CHARS).collect();
                        }
                    }
                    if primary {
                        for (i, repo) in project.repos.iter_mut().enumerate() {
                            repo.primary = i == pos;
                        }
                    }
                    ensure_single_primary(&mut project.repos);
                    project.clone()
                } else {
                    if project.repos.len() >= MAX_PROJECT_REPOS {
                        return Err(
                            "this project already has as many attached repositories as it can"
                                .into(),
                        );
                    }
                    let make_primary = primary || project.repos.is_empty();
                    if make_primary {
                        for repo in &mut project.repos {
                            repo.primary = false;
                        }
                    }
                    let repo = make_project_repo(path.clone(), name, make_primary, None);
                    project.repos.push(repo);
                    ensure_single_primary(&mut project.repos);
                    project.clone()
                }
            };
            check_project(&updated, saved)?;
            for repo in &mut updated.repos {
                if repo
                    .path
                    .as_deref()
                    .is_some_and(|existing| canonical_path(existing) == path)
                {
                    repo.existing_project = duplicate.clone();
                }
            }
            Ok(updated)
        })?;
        self.invalidate_canonical_paths();
        Ok(updated)
    }

    /// Detaches `repo_id` from `project_id`. If the detached repo was primary and other repos
    /// remain, promotes the first remaining repo to primary.
    pub fn detach_project_repo(&self, project_id: &str, repo_id: &str) -> CoreResult<ProjectInfo> {
        self.detach_project_repo_with_path(project_id, repo_id)
            .map(|(project, _)| project)
    }

    pub(super) fn detach_project_repo_with_path(
        &self,
        project_id: &str,
        repo_id: &str,
    ) -> CoreResult<(ProjectInfo, Option<PathBuf>)> {
        let result = self.change(|saved| {
            let project = saved
                .projects
                .iter_mut()
                .find(|project| project.id == project_id)
                .ok_or_else(|| CoreError::from("that project is not on this host"))?;
            let pos = project
                .repos
                .iter()
                .position(|repo| repo.id == repo_id || repo.org_repo_id.as_deref() == Some(repo_id))
                .ok_or_else(|| {
                    CoreError::from("that repository is not attached to this project")
                })?;
            let (detached_path, is_org_repo) = match project.repos.get(pos) {
                Some(repo) => (repo.path.clone(), repo.org_repo_id.is_some()),
                None => {
                    return Err(CoreError::from(
                        "that repository is not attached to this project",
                    ));
                }
            };
            if is_org_repo && detached_path.is_some() {
                // Unlink local checkout while retaining the org catalog repo entry.
                let was_primary = if let Some(repo) = project.repos.get_mut(pos) {
                    repo.path = None;
                    repo.git = None;
                    repo.code_host = None;
                    repo.primary
                } else {
                    false
                };
                if was_primary {
                    if let Some(local_idx) = project.repos.iter().position(|r| r.path.is_some()) {
                        for (i, repo) in project.repos.iter_mut().enumerate() {
                            repo.primary = i == local_idx;
                        }
                    }
                }
            } else {
                let was_primary = project.repos.remove(pos).primary;
                if was_primary {
                    if let Some(first) = project.repos.first_mut() {
                        first.primary = true;
                    }
                }
            }
            ensure_single_primary(&mut project.repos);
            Ok((project.clone(), detached_path))
        })?;
        self.invalidate_canonical_paths();
        Ok(result)
    }

    /// Marks `repo_id` as the primary repository of `project_id`.
    pub fn set_primary_project_repo(
        &self,
        project_id: &str,
        repo_id: &str,
    ) -> CoreResult<ProjectInfo> {
        self.change(|saved| {
            let project = saved
                .projects
                .iter_mut()
                .find(|project| project.id == project_id)
                .ok_or_else(|| CoreError::from("that project is not on this host"))?;
            if !project.repos.iter().any(|repo| repo.id == repo_id) {
                return Err("that repository is not attached to this project".into());
            }
            for repo in &mut project.repos {
                repo.primary = repo.id == repo_id;
            }
            Ok(project.clone())
        })
    }

    /// Attaches an existing local folder at `path` to `project_id`. Idempotent when `path` is
    /// already attached (updates alias if provided).
    pub fn attach_project_folder(
        &self,
        project_id: &str,
        path: PathBuf,
        name: Option<String>,
    ) -> CoreResult<ProjectInfo> {
        let path = canonical_path(&path);
        let updated = self.change(|saved| {
            let updated = {
                let project = saved
                    .projects
                    .iter_mut()
                    .find(|project| project.id == project_id)
                    .ok_or_else(|| CoreError::from("that project is not on this host"))?;
                if project.space_home {
                    return Err(
                        "a space home cannot attach folders directly; attach folders to a project in the space"
                            .into(),
                    );
                }
                if let Some(existing) = project
                    .attached_folders
                    .iter_mut()
                    .find(|folder| canonical_path(&folder.path) == path)
                {
                    if let Some(alias) = name
                        .as_deref()
                        .map(str::trim)
                        .filter(|alias| !alias.is_empty())
                    {
                        existing.name = alias.chars().take(MAX_TITLE_CHARS).collect();
                    }
                    project.clone()
                } else {
                    if project.attached_folders.len() >= MAX_PROJECT_FOLDERS {
                        return Err(
                            "this project already has as many attached folders as it can".into(),
                        );
                    }
                    let folder = make_project_folder(path.clone(), name);
                    project.attached_folders.push(folder);
                    project.clone()
                }
            };
            check_project(&updated, saved)?;
            Ok(updated)
        })?;
        self.invalidate_canonical_paths();
        Ok(updated)
    }

    /// Detaches an attached folder (by `folder_id` or exact/canonical path) from `project_id`
    /// without touching files on disk.
    pub fn detach_project_folder(
        &self,
        project_id: &str,
        folder_spec: &str,
    ) -> CoreResult<ProjectInfo> {
        let spec_path = canonical_path(Path::new(folder_spec));
        let updated = self.change(|saved| {
            let project = saved
                .projects
                .iter_mut()
                .find(|project| project.id == project_id)
                .ok_or_else(|| CoreError::from("that project is not on this host"))?;
            let pos = project
                .attached_folders
                .iter()
                .position(|folder| {
                    folder.id == folder_spec
                        || folder.path == Path::new(folder_spec)
                        || canonical_path(&folder.path) == spec_path
                })
                .ok_or_else(|| CoreError::from("that folder is not attached to this project"))?;
            project.attached_folders.remove(pos);
            Ok(project.clone())
        })?;
        self.invalidate_canonical_paths();
        Ok(updated)
    }

    /// Keeps what each project and attached repository is known by.
    pub fn set_identities(&self, identities: Vec<(PathBuf, Option<String>)>) {
        self.set_project_and_repo_identities(identities.clone(), identities);
    }

    /// Keeps what each project and each attached repository is known by separately, so a
    /// detached 0-repo project whose folder happens to be attached elsewhere never collides.
    pub fn set_project_and_repo_identities(
        &self,
        project_identities: Vec<(PathBuf, Option<String>)>,
        repo_identities: Vec<(PathBuf, Option<String>)>,
    ) {
        let project_lookup = |target: &Path| -> Option<&Option<String>> {
            project_identities
                .iter()
                .find(|(path, _)| path == target)
                .map(|(_, identity)| identity)
        };
        let repo_identity_for = |target: &Path| -> Option<Option<String>> {
            repo_identities
                .iter()
                .find(|(path, _)| path == target)
                .map(|(_, found)| {
                    found
                        .as_deref()
                        .filter(|id| {
                            !sikemux_view::workspace::is_workspace_identity(id)
                                && !sikemux_view::workspace::is_org_project_identity(id)
                        })
                        .map(str::to_owned)
                })
        };
        let changed = |saved: &Saved| {
            saved.projects.iter().any(|project| {
                let org_locked = project.org_project.is_some()
                    || project
                        .identity
                        .as_deref()
                        .is_some_and(sikemux_view::workspace::is_org_project_identity);
                let project_changed = !org_locked
                    && project_lookup(&project.path)
                        .is_some_and(|identity| &project.identity != identity);
                let repo_changed = project.repos.iter().any(|repo| {
                    repo.path
                        .as_deref()
                        .and_then(repo_identity_for)
                        .is_some_and(|identity| repo.identity != identity)
                });
                project_changed || repo_changed
            })
        };
        if !changed(&self.published.locked().saved) {
            return;
        }
        let _ = self.change(|saved| {
            for project in &mut saved.projects {
                let org_locked = project.org_project.is_some()
                    || project
                        .identity
                        .as_deref()
                        .is_some_and(sikemux_view::workspace::is_org_project_identity);
                if !org_locked {
                    if let Some(identity) = project_lookup(&project.path) {
                        project.identity = identity.clone();
                    }
                }
                for repo in &mut project.repos {
                    if let Some(identity) = repo.path.as_deref().and_then(repo_identity_for) {
                        repo.identity = identity;
                    }
                }
            }
            Ok(())
        });
    }

    /// When each project was last worked in, by id: its newest saved chat or the last discrete
    /// turn boundary of any of its agents. An agent's chat counts for the agent's project, even
    /// when it ran in a checkout of another project.
    pub fn last_active(&self, seen: &crate::server::seen::Seen) -> HashMap<String, u64> {
        let published = self.published.locked();
        let saved = &published.saved;
        let mut last: HashMap<String, u64> = HashMap::new();
        let mut note = |project: &str, at: u64| {
            let kept = last.entry(project.to_owned()).or_default();
            *kept = (*kept).max(at);
        };
        for chat in &published.recent {
            let held_by = saved.agents.iter().find(|kept| {
                kept.agent.provider == chat.provider
                    && kept.agent.resume_id.as_deref() == Some(chat.session_id.as_str())
            });
            match held_by {
                Some(kept) => {
                    // Once seen tracks this agent's discrete boundaries, ignore disk mtime polls
                    // so mid-turn session writes cannot reorder concurrently working projects.
                    if seen.boundary_at(&kept.agent.id).is_none() {
                        note(&kept.agent.project, chat.active_at);
                    }
                }
                None => {
                    if let Some(project) = saved
                        .projects
                        .iter()
                        .find(|project| project.path == chat.project)
                    {
                        note(&project.id, chat.active_at);
                    }
                }
            }
        }
        for kept in &saved.agents {
            let boundary_at = seen.boundary_at(&kept.agent.id).unwrap_or(0);
            note(&kept.agent.project, kept.agent.created_at.max(boundary_at));
        }
        last
    }

    /// Saved-chat `active_at` timestamp (Unix ms) by agent id for held agents whose session
    /// appears in the last saved-chat scan. Used only as an idle fallback when `Seen` has no
    /// discrete boundary yet.
    pub fn saved_active_times(&self) -> HashMap<String, u64> {
        let published = self.published.locked();
        let mut by_session: HashMap<(&str, &str), u64> = HashMap::new();
        for chat in &published.recent {
            let entry = by_session
                .entry((chat.provider.as_str(), chat.session_id.as_str()))
                .or_default();
            *entry = (*entry).max(chat.active_at);
        }
        let mut out = HashMap::new();
        for kept in &published.saved.agents {
            let Some(resume_id) = kept.agent.resume_id.as_deref() else {
                continue;
            };
            if let Some(&at) = by_session.get(&(kept.agent.provider.as_str(), resume_id)) {
                if at > 0 {
                    out.insert(kept.agent.id.clone(), at);
                }
            }
        }
        out
    }

    /// Lists the projects in the order of `ids`, leaving any it misses after them.
    pub(super) fn order_projects(&self, ids: &[String]) -> CoreResult<()> {
        self.change(|saved| {
            sikemux_base::sort::by_key(&mut saved.projects, |project| {
                ids.iter()
                    .position(|id| *id == project.id)
                    .unwrap_or(usize::MAX)
            });
            Ok(())
        })
    }

    pub(super) fn move_project(&self, id: &str, index: usize) -> CoreResult<()> {
        self.change(|saved| {
            let from = saved
                .projects
                .iter()
                .position(|project| project.id == id)
                .ok_or_else(|| CoreError::from("that project is not on this host"))?;
            let project = saved.projects.remove(from);
            let index = index.min(saved.projects.len());
            saved.projects.insert(index, project);
            Ok(())
        })
    }

    pub fn rename_project(
        &self,
        project_id: &str,
        old_path: &Path,
        new_path: &Path,
        old_worktrees: &Path,
        new_worktrees: &Path,
        clear_resume_ids: &HashSet<String>,
    ) -> CoreResult<ProjectInfo> {
        let rebase = |path: &Path| {
            sikemux_process::files::rebase_project_path(
                path,
                old_path,
                new_path,
                old_worktrees,
                new_worktrees,
            )
        };
        let old_folder_name = old_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let new_folder_name = new_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let mut published = self.published.locked();
        let updated = {
            let project = published
                .saved
                .projects
                .iter_mut()
                .find(|project| project.id == project_id)
                .ok_or_else(|| CoreError::from("that project is not on this host"))?;
            project.path = new_path.to_path_buf();
            for repo in &mut project.repos {
                if let Some(existing) = repo.path.as_deref() {
                    if let Some(rebased) = rebase(existing) {
                        repo.path = Some(rebased);
                    }
                }
            }
            if let (Some(old_name), Some(new_name)) =
                (old_folder_name.as_deref(), new_folder_name.as_deref())
            {
                if project.name == old_name {
                    project.name = new_name.to_owned();
                }
            }
            project.clone()
        };
        for kept in &mut published.saved.agents {
            if let Some(rebased) = rebase(&kept.agent.cwd) {
                kept.agent.cwd = rebased;
            }
            if let Some(worktree) = kept.agent.worktree.as_mut() {
                if let Some(rebased) = rebase(&worktree.path) {
                    worktree.path = rebased;
                }
            }
            if clear_resume_ids.contains(&kept.agent.id) {
                kept.agent.resume_id = None;
            }
        }
        for closed in &mut published.saved.closed {
            if let Some(rebased) = rebase(&closed.cwd) {
                closed.cwd = rebased;
            }
            if let Some(worktree) = closed.worktree.as_mut() {
                if let Some(rebased) = rebase(&worktree.path) {
                    worktree.path = rebased;
                }
            }
        }
        for pinned in &mut published.saved.pinned {
            if let Some(rebased) = rebase(&pinned.project) {
                pinned.project = rebased;
            }
        }
        for recent in &mut published.recent {
            if let Some(rebased) = rebase(&recent.project) {
                recent.project = rebased;
            }
            if let Some(rebased) = rebase(&recent.cwd) {
                recent.cwd = rebased;
            }
        }
        for found in &mut published.found {
            if let Some(rebased) = rebase(&found.project) {
                found.project = rebased;
            }
            if let Some(rebased) = rebase(&found.cwd) {
                found.cwd = rebased;
            }
        }
        let saved_chats = std::mem::take(&mut published.saved_chats);
        published.saved_chats = saved_chats
            .into_iter()
            .map(|(path, ids)| (rebase(&path).unwrap_or(path), ids))
            .collect();
        let pin_homes = std::mem::take(&mut published.pin_homes);
        published.pin_homes = pin_homes
            .into_iter()
            .map(|(cwd, home)| (rebase(&cwd).unwrap_or(cwd), rebase(&home).unwrap_or(home)))
            .collect();
        self.file.save_soon(&published.saved);
        drop(published);
        self.invalidate_canonical_paths();
        self.file.flush();
        self.wake.now();
        self.recent_stale();
        Ok(updated)
    }

    /// Replaces the spaces; a project in one that is gone has none of its own.
    pub(super) fn set_spaces(&self, mut spaces: Vec<SpaceInfo>) -> CoreResult<()> {
        let oversized = spaces.iter().any(|space| {
            too_long(&space.id, MAX_FIELD_CHARS)
                || too_long(&space.name, MAX_TITLE_CHARS)
                || too_long(&space.icon, MAX_FIELD_CHARS)
                || space
                    .browser_profile
                    .as_deref()
                    .is_some_and(|id| too_long(id, MAX_FIELD_CHARS))
                || space.overlap_spaces.len() > MAX_SPACES
        });
        if spaces.len() > MAX_SPACES || oversized {
            return Err("more spaces than the core keeps".into());
        }
        let non_org_ids: HashSet<String> = spaces
            .iter()
            .filter(|space| space.org_id.is_none())
            .map(|space| space.id.clone())
            .collect();
        self.change(|saved| {
            let existing_chiefs: HashMap<String, Option<String>> = saved
                .spaces
                .iter()
                .map(|space| (space.id.clone(), space.chief.clone()))
                .collect();
            for space in &mut spaces {
                if space.chief.is_none() {
                    if let Some(chief) = existing_chiefs.get(&space.id).cloned().flatten() {
                        space.chief = Some(chief);
                    }
                }
                let self_id = space.id.clone();
                let mut seen = HashSet::new();
                space.overlap_spaces.retain(|other| {
                    *other != self_id && non_org_ids.contains(other) && seen.insert(other.clone())
                });
            }
            let gone_homes: HashSet<String> = saved
                .projects
                .iter()
                .filter(|project| {
                    project.space_home
                        && project
                            .space
                            .as_ref()
                            .is_some_and(|space| !spaces.iter().any(|kept| &kept.id == space))
                })
                .map(|project| project.id.clone())
                .collect();
            saved
                .projects
                .retain(|project| !gone_homes.contains(&project.id));
            saved
                .agents
                .retain(|kept| !gone_homes.contains(&kept.agent.project));
            for project in &mut saved.projects {
                if project.space_home {
                    if let Some(space) = project
                        .space
                        .as_deref()
                        .and_then(|id| spaces.iter().find(|kept| kept.id == id))
                    {
                        project.name = space.name.clone();
                    }
                    continue;
                }
                let gone = project
                    .space
                    .as_ref()
                    .is_some_and(|space| !spaces.iter().any(|kept| &kept.id == space));
                if gone {
                    project.space = None;
                }
            }
            self.reaches.prune_redundant_unassigned(&mut saved.projects);
            saved.spaces = spaces;
            Ok(())
        })?;
        self.invalidate_canonical_paths();
        Ok(())
    }

    /// Keeps the mode agents start in, and says whether it changed.
    pub(super) fn set_permission_mode(&self, mode: PermissionMode) -> CoreResult<bool> {
        self.change(|saved| {
            let changed = saved.permission_mode != Some(mode);
            saved.permission_mode = Some(mode);
            Ok(changed)
        })
    }

    pub fn project_names(&self) -> HashMap<String, String> {
        let published = self.published.locked();
        (published.saved.projects.iter())
            .flat_map(|project| {
                [
                    (project.id.clone(), project.name.clone()),
                    (
                        project.path.to_string_lossy().into_owned(),
                        project.name.clone(),
                    ),
                ]
            })
            .collect()
    }

    pub fn project_info(&self, id: &str) -> Option<ProjectInfo> {
        self.published.locked().saved.project(id).cloned()
    }

    /// Finds a project by its id or canonical workspace folder path.
    pub fn project_by_path_or_id(&self, key: &str) -> Option<ProjectInfo> {
        let projects =
            {
                let published = self.published.locked();
                if let Some(project) = published.saved.project(key) {
                    return Some(project.clone());
                }
                let key_path = Path::new(key);
                if let Some(project) = published.saved.projects.iter().find(|project| {
                    project.path == key_path || project.path.to_string_lossy() == key
                }) {
                    return Some(project.clone());
                }
                published.saved.projects.clone()
            };
        let canonical = self.canonical_path(Path::new(key));
        projects
            .into_iter()
            .find(|project| self.canonical_path(&project.path) == canonical)
    }

    pub fn project_path(&self, id: &str) -> CoreResult<PathBuf> {
        self.published
            .locked()
            .saved
            .project(id)
            .map(|project| project.path.clone())
            .ok_or_else(|| CoreError::from("that project is not on this host"))
    }

    pub fn chiefs(&self) -> HashSet<String> {
        let published = self.published.locked();
        (published.saved.projects.iter())
            .filter_map(|project| project.chief.clone())
            .chain(
                published
                    .saved
                    .spaces
                    .iter()
                    .filter_map(|space| space.chief.clone()),
            )
            .collect()
    }

    pub fn is_chief(&self, agent_id: &str) -> bool {
        let published = self.published.locked();
        (published.saved.projects.iter()).any(|project| project.chief.as_deref() == Some(agent_id))
            || (published.saved.spaces.iter()).any(|space| space.chief.as_deref() == Some(agent_id))
    }

    /// This host's projects, as kept.
    pub fn projects(&self) -> Vec<ProjectInfo> {
        self.published.locked().saved.projects.clone()
    }

    pub fn project_paths(&self) -> Vec<PathBuf> {
        self.published
            .locked()
            .saved
            .projects
            .iter()
            .map(|project| project.path.clone())
            .collect()
    }

    /// Every open project's workspace path plus every locally attached repository path,
    /// deduplicated by canonical path.
    pub fn project_and_repo_paths(&self) -> Vec<PathBuf> {
        let raw: Vec<PathBuf> = {
            let published = self.published.locked();
            published
                .saved
                .projects
                .iter()
                .flat_map(|project| {
                    std::iter::once(project.path.clone()).chain(
                        project
                            .local_repos()
                            .map(|(_, repo_path)| repo_path.to_path_buf()),
                    )
                })
                .collect()
        };
        let mut seen = HashSet::with_capacity(raw.len());
        let mut paths = Vec::with_capacity(raw.len());
        for path in raw {
            let canonical = self.canonical_path(&path);
            if seen.insert(canonical.clone()) {
                paths.push(canonical);
            }
        }
        paths
    }

    /// Every unique non-managed project workspace path and locally attached repository path on
    /// this host. Managed 0-repo homes (`data_dir/projects/<id>`) and Space homes are excluded
    /// so they never spawn git watchers or git subprocesses.
    pub fn tracked_paths(&self) -> Vec<PathBuf> {
        let snapshot: Vec<(bool, PathBuf, Vec<PathBuf>)> = {
            let published = self.published.locked();
            published
                .saved
                .projects
                .iter()
                .map(|project| {
                    (
                        project.space_home,
                        project.path.clone(),
                        project
                            .local_repos()
                            .map(|(_, repo_path)| repo_path.to_path_buf())
                            .collect(),
                    )
                })
                .collect()
        };
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for (space_home, project_path, repos) in snapshot {
            if !space_home && !self.is_managed_project(&project_path) {
                let key = self.canonical_path(&project_path);
                if seen.insert(key) {
                    paths.push(project_path);
                }
            }
            for repo_path in repos {
                let key = self.canonical_path(&repo_path);
                if seen.insert(key) {
                    paths.push(repo_path);
                }
            }
        }
        paths
    }

    /// Every unique local path to watch for file changes across projects: all `tracked_paths()`
    /// plus every non-git folder attached via `attached_folders`.
    pub fn watched_paths(&self) -> Vec<PathBuf> {
        let snapshot: Vec<(bool, PathBuf, Vec<PathBuf>, Vec<PathBuf>)> = {
            let published = self.published.locked();
            published
                .saved
                .projects
                .iter()
                .map(|project| {
                    (
                        project.space_home,
                        project.path.clone(),
                        project
                            .local_repos()
                            .map(|(_, repo_path)| repo_path.to_path_buf())
                            .collect(),
                        project
                            .attached_folders
                            .iter()
                            .map(|folder| folder.path.clone())
                            .collect(),
                    )
                })
                .collect()
        };
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for (space_home, project_path, repos, folders) in snapshot {
            if !space_home && !self.is_managed_project(&project_path) {
                let key = self.canonical_path(&project_path);
                if seen.insert(key) {
                    paths.push(project_path);
                }
            }
            for repo_path in repos {
                let key = self.canonical_path(&repo_path);
                if seen.insert(key) {
                    paths.push(repo_path);
                }
            }
            for folder_path in folders {
                let key = self.canonical_path(&folder_path);
                if seen.insert(key) {
                    paths.push(folder_path);
                }
            }
        }
        paths
    }

    /// How many open projects on this host currently reference the canonical checkout at
    /// `repo_path` (either as a locally attached repo or as a non-managed project folder).
    pub fn repo_refcount(&self, repo_path: &Path) -> usize {
        let target = self.canonical_path(repo_path);
        let snapshot: Vec<(PathBuf, Vec<PathBuf>)> = {
            let published = self.published.locked();
            published
                .saved
                .projects
                .iter()
                .filter(|project| !project.space_home)
                .map(|project| {
                    (
                        project.path.clone(),
                        project
                            .local_repos()
                            .map(|(_, p)| p.to_path_buf())
                            .collect(),
                    )
                })
                .collect()
        };
        let mut count = 0usize;
        for (project_path, repos) in snapshot {
            let in_attached = repos.iter().any(|p| self.canonical_path(p) == target);
            let is_direct = !self.is_managed_project(&project_path)
                && self.canonical_path(&project_path) == target;
            if in_attached || is_direct {
                count += 1;
            }
        }
        count
    }

    /// Whether the canonical checkout at `repo_path` is shared across more than one open project.
    pub fn is_shared_repo(&self, repo_path: &Path) -> bool {
        self.repo_refcount(repo_path) > 1
    }

    /// Project ids in `projects` that attach or sit on a repository shared with another open
    /// project, computed in a single pass with cached canonical paths and no workspace lock.
    pub fn shared_repo_project_ids(&self, projects: &[ProjectInfo]) -> HashSet<String> {
        let mut refcounts: HashMap<PathBuf, usize> = HashMap::new();
        let mut per_project: Vec<(&str, Vec<PathBuf>)> = Vec::with_capacity(projects.len());
        for project in projects {
            let mut paths: Vec<PathBuf> = project
                .local_repos()
                .map(|(_, p)| self.canonical_path(p))
                .collect();
            if !project.space_home && !self.is_managed_project(&project.path) {
                paths.push(self.canonical_path(&project.path));
            }
            if !project.space_home {
                let mut counted: HashSet<&Path> = HashSet::with_capacity(paths.len());
                for path in &paths {
                    if counted.insert(path.as_path()) {
                        *refcounts.entry(path.clone()).or_insert(0) += 1;
                    }
                }
            }
            per_project.push((project.id.as_str(), paths));
        }
        per_project
            .into_iter()
            .filter(|(_, paths)| {
                paths
                    .iter()
                    .any(|path| refcounts.get(path).copied().unwrap_or(0) > 1)
            })
            .map(|(id, _)| id.to_owned())
            .collect()
    }

    /// Whether `project_id` attaches or sits on any repository shared with another open project.
    pub fn project_has_shared_repo(&self, project_id: &str) -> bool {
        let projects = self.projects();
        if !projects.iter().any(|project| project.id == project_id) {
            return false;
        }
        self.shared_repo_project_ids(&projects).contains(project_id)
    }

    /// Canonical repo paths still referenced by at least one open project (`tracked_paths()`).
    pub fn tracked_canonical_set(&self) -> HashSet<PathBuf> {
        self.tracked_paths()
            .into_iter()
            .map(|p| self.canonical_path(&p))
            .collect()
    }

    /// The project an agent working in `cwd` belongs to, checking project workspace folders first
    /// and falling back to an unambiguously attached repository.
    pub fn project_of(&self, cwd: &Path) -> String {
        let projects = self.projects();
        let paths: Vec<PathBuf> = projects
            .iter()
            .map(|project| project.path.clone())
            .collect();
        let canonical_cwd = self.canonical_path(cwd);
        let resolved = in_main_checkout(&canonical_cwd).unwrap_or(canonical_cwd);
        let merged = self.merged_homes();
        if let Some((_, home)) = (merged.iter().map(|(from, home)| (from, home)))
            .chain(paths.iter().map(|path| (path, path)))
            .map(|(folder, home)| (self.canonical_path(folder), home))
            .filter(|(folder, _)| resolved.starts_with(folder))
            .max_by_key(|(folder, _)| folder.as_os_str().len())
        {
            return self.canonical_path(home).to_string_lossy().into_owned();
        }
        // Check attached repositories and attached folders when `cwd` sits inside an external
        // root attached to a single project.
        let mut matching_projects: Vec<(usize, PathBuf)> = Vec::new();
        for project in &projects {
            if let Some(best_len) = project
                .local_repos()
                .map(|(_, path)| self.canonical_path(path))
                .chain(
                    project
                        .attached_folders
                        .iter()
                        .map(|folder| self.canonical_path(&folder.path)),
                )
                .filter(|root_path| resolved.starts_with(root_path))
                .map(|root_path| root_path.as_os_str().len())
                .max()
            {
                matching_projects.push((best_len, self.canonical_path(&project.path)));
            }
        }
        if let Some(max_len) = matching_projects.iter().map(|(len, _)| *len).max() {
            let best: Vec<PathBuf> = matching_projects
                .into_iter()
                .filter(|(len, _)| *len == max_len)
                .map(|(_, path)| path)
                .collect();
            if let [only] = best.as_slice() {
                return only.to_string_lossy().into_owned();
            }
        }
        resolved.to_string_lossy().into_owned()
    }

    /// The project the checkout at `top` belongs to, and whether it is that
    /// project's own main checkout (including any attached local repository), rather than an
    /// agent's worktree checkout of its own.
    pub fn project_checkout(&self, top: &Path) -> (String, bool) {
        let project = self.project_of(top);
        let canonical_top = self.canonical_path(top);
        if Path::new(&project).starts_with(top)
            || self
                .canonical_path(Path::new(&project))
                .starts_with(&canonical_top)
        {
            return (project, true);
        }
        let own = self.projects().iter().any(|info| {
            info.local_repos()
                .any(|(_, repo_path)| self.canonical_path(repo_path).starts_with(&canonical_top))
        });
        (project, own)
    }
}

pub(crate) fn managed_projects_root(data_dir: Option<&Path>) -> PathBuf {
    match data_dir {
        Some(dir) => dir.join("projects"),
        None => std::env::temp_dir().join("sikemux-projects"),
    }
}

/// Whether `path` lies inside the managed project homes root for `data_dir`.
pub fn is_managed_project_in(data_dir: Option<&Path>, path: &Path) -> bool {
    let root = managed_projects_root(data_dir);
    if path != root && path.starts_with(&root) {
        return true;
    }
    let canonical_root = canonical_path(&root);
    let canonical_target = canonical_path(path);
    if canonical_target != canonical_root && canonical_target.starts_with(&canonical_root) {
        return true;
    }
    is_managed_project_segment(path)
}

/// Whether `path` lies inside Sikemux's managed project homes directory (`data_dir/projects/`).
pub fn is_managed_project(path: &Path) -> bool {
    let default_data = sikemux_process::paths::data_dir();
    if is_managed_project_in(default_data.as_deref(), path) {
        return true;
    }
    let temp_root = std::env::temp_dir().join("sikemux-projects");
    if path != temp_root && path.starts_with(&temp_root) {
        return true;
    }
    let canonical_temp = canonical_path(&temp_root);
    let canonical_target = canonical_path(path);
    canonical_target != canonical_temp && canonical_target.starts_with(&canonical_temp)
}

/// Recognizes managed project paths serialized from another OS or host where `data_dir`
/// differs (e.g. `.../com.nodelike.sikemux/projects/<id>`).
pub(crate) fn is_managed_project_segment(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let parts: Vec<&str> = raw
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    for window in parts.windows(3) {
        if let [root, seg, id] = window {
            if matches!(*root, "com.nodelike.sikemux" | "sikemux-projects")
                && *seg == "projects"
                && !id.is_empty()
            {
                return true;
            }
        }
    }
    parts
        .windows(2)
        .any(|w| matches!(w, ["sikemux-projects", id] if !id.is_empty()))
}

/// The project an agent working in `cwd` belongs to: the app's project that
/// holds it, else `cwd` itself. A folder in a git worktree counts as the same
/// folder in the main checkout.
/// Whether `name` matches `<slug>-<12-lowercase-hex>` (or its `.worktrees` sibling),
/// the directory shape created for managed remote mirrors under `host-projects/` and
/// `host-workspaces/`.
fn is_managed_mirror_folder(name: &str) -> bool {
    let stem = name.strip_suffix(".worktrees").unwrap_or(name);
    let Some((prefix, hash)) = stem.rsplit_once('-') else {
        return false;
    };
    !prefix.is_empty()
        && hash.len() == 12
        && hash
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `path` points to or inside a managed remote host mirror under
/// `host-projects/<slug>-<12-hex>` or `host-workspaces/<slug>-<12-hex>`.
pub fn is_managed_host_mirror(path: &Path) -> bool {
    // Split on both separators so remote Windows paths match on Unix peers and vice versa.
    let raw = path.to_string_lossy();
    let mut prev: Option<&str> = None;
    for part in raw.split(['/', '\\']).filter(|part| !part.is_empty()) {
        if matches!(prev, Some("host-projects" | "host-workspaces"))
            && is_managed_mirror_folder(part)
        {
            return true;
        }
        prev = Some(part);
    }
    false
}

fn canonical_path(path: &Path) -> PathBuf {
    sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn project_of(cwd: &Path, projects: &[PathBuf]) -> String {
    let cwd = canonical_path(cwd);
    let path = in_main_checkout(&cwd).unwrap_or(cwd);
    projects
        .iter()
        .map(|project| canonical_path(project))
        .filter(|project| path.starts_with(project))
        .max_by_key(|project| project.as_os_str().len())
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// The folder in the main checkout matching `cwd` in a linked git worktree.
pub(super) fn in_main_checkout(cwd: &Path) -> Option<PathBuf> {
    if let Some(root) = sikemux_process::files::repo_root(cwd) {
        if let Some(main) = crate::git::main_checkout(root) {
            if let Ok(inside) = cwd.strip_prefix(root) {
                return Some(if inside.as_os_str().is_empty() {
                    main
                } else {
                    main.join(inside)
                });
            }
        }
    }
    sikemux_view::workspace::worktree_main_path(cwd).filter(|main| main.is_dir())
}

/// Resolves a linked git worktree path back to its main checkout so a worktree is never
/// registered as a project of its own or allowed to name a project after its branch folder.
fn normalize_project_input(path: PathBuf, name: Option<String>) -> (PathBuf, Option<String>) {
    let Some(main) = in_main_checkout(&path).filter(|main| *main != path && main.is_dir()) else {
        return (path, name);
    };
    let wt_basename = path
        .file_name()
        .map(|file| file.to_string_lossy().into_owned());
    let name = name.filter(|given| wt_basename.as_deref() != Some(given.trim()));
    (main, name)
}

/// Reconciles any linked git worktree entries already persisted in `workspace.json`: merges
/// duplicates into the main checkout project (re-homing their agents) or repoints solo entries
/// to the main checkout so worktree branch slugs never replace the repository's name.
pub(super) fn reconcile_worktree_projects(saved: &mut Saved) -> bool {
    let canonical_path =
        |path: &Path| sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_owned());
    fn non_ws_identity(identity: Option<&str>) -> Option<&str> {
        identity.filter(|id| {
            !sikemux_view::workspace::is_workspace_identity(id)
                && !sikemux_view::workspace::is_org_project_identity(id)
        })
    }

    let resolved: Vec<Option<PathBuf>> = saved
        .projects
        .iter()
        .map(|project| {
            if project.space_home {
                return None;
            }
            in_main_checkout(&project.path)
                .filter(|main| *main != project.path)
                .or_else(|| sikemux_view::workspace::worktree_main_path(&project.path))
        })
        .collect();

    if resolved.iter().all(Option::is_none) {
        return false;
    }

    let mut by_path: HashMap<PathBuf, String> = HashMap::new();
    let mut by_identity: HashMap<String, String> = HashMap::new();
    for (project, main) in saved.projects.iter().zip(&resolved) {
        if project.space_home || main.is_some() {
            continue;
        }
        by_path.insert(canonical_path(&project.path), project.id.clone());
        if let Some(identity) = non_ws_identity(project.identity.as_deref()) {
            by_identity
                .entry(identity.to_owned())
                .or_insert_with(|| project.id.clone());
        }
    }

    struct WorktreeMerge {
        from: String,
        to: String,
        chief: Option<(String, u32)>,
    }

    let mut changed = false;
    let mut merges: Vec<WorktreeMerge> = Vec::new();
    for (project, main) in saved.projects.iter_mut().zip(resolved) {
        let Some(main_path) = main else {
            continue;
        };
        let main_key = canonical_path(&main_path);
        let identity = non_ws_identity(project.identity.as_deref()).map(str::to_owned);
        let target = by_path
            .get(&main_key)
            .or_else(|| identity.as_deref().and_then(|id| by_identity.get(id)))
            .cloned();
        if let Some(target_id) = target {
            let chief = project
                .chief
                .as_ref()
                .map(|id| (id.clone(), project.chief_count));
            merges.push(WorktreeMerge {
                from: project.id.clone(),
                to: target_id,
                chief,
            });
            changed = true;
            continue;
        }
        if main_path.is_dir() {
            let old_path = project.path.clone();
            let old_basename = project
                .path
                .file_name()
                .map(|file| file.to_string_lossy().into_owned());
            let canonical_name = sikemux_view::workspace::canonical_project_name(
                &project.name,
                &project.path,
                project.identity.as_deref(),
            );
            project.path = main_path.clone();
            for repo in &mut project.repos {
                if repo.path.as_deref() == Some(old_path.as_path()) {
                    repo.path = Some(main_path.clone());
                }
            }
            if project.name.trim().is_empty()
                || old_basename.as_deref() == Some(project.name.trim())
            {
                if let Some(main_name) = project
                    .path
                    .file_name()
                    .map(|file| file.to_string_lossy().into_owned())
                    .filter(|name| !name.is_empty())
                {
                    project.name = main_name;
                } else {
                    project.name = canonical_name;
                }
            }
            by_path.insert(main_key, project.id.clone());
            if let Some(id) = identity {
                by_identity.entry(id).or_insert_with(|| project.id.clone());
            }
            changed = true;
        } else {
            let normalized = sikemux_view::workspace::canonical_project_name(
                &project.name,
                &project.path,
                project.identity.as_deref(),
            );
            if normalized != project.name {
                project.name = normalized;
                changed = true;
            }
        }
    }

    if !merges.is_empty() {
        let remap: HashMap<String, String> = merges
            .iter()
            .map(|merge| (merge.from.clone(), merge.to.clone()))
            .collect();
        for kept in &mut saved.agents {
            if let Some(target) = remap.get(&kept.agent.project) {
                kept.agent.project = target.clone();
            }
        }
        for closed in &mut saved.closed {
            if let Some(target) = remap.get(&closed.project) {
                closed.project = target.clone();
            }
        }
        for merge in &merges {
            if let Some((chief_id, chief_count)) = &merge.chief {
                if let Some(target) = saved
                    .projects
                    .iter_mut()
                    .find(|project| project.id == merge.to)
                {
                    if target.chief.is_none() {
                        target.chief = Some(chief_id.clone());
                        target.chief_count = target.chief_count.max(*chief_count);
                    }
                }
            }
        }
        saved
            .projects
            .retain(|project| !remap.contains_key(&project.id));
    }

    changed
}

pub(super) fn check_project(project: &ProjectInfo, saved: &Saved) -> CoreResult<()> {
    if too_long(&project.name, MAX_TITLE_CHARS) || too_long(&project.id, MAX_FIELD_CHARS) {
        return Err("the project has a field longer than the core keeps".into());
    }
    if !project.path.is_absolute() {
        return Err(format!("project {} has no absolute path", project.name).into());
    }
    if let Some(space) = &project.space {
        if !saved.spaces.iter().any(|known| &known.id == space) {
            return Err("that space is not on this host".into());
        }
    }
    if project.repos.len() > MAX_PROJECT_REPOS {
        return Err("the project has more attached repositories than the core keeps".into());
    }
    if project.attached_folders.len() > MAX_PROJECT_FOLDERS {
        return Err("the project has more attached folders than the core keeps".into());
    }
    for folder in &project.attached_folders {
        if folder.id.is_empty()
            || folder.name.is_empty()
            || too_long(&folder.id, MAX_FIELD_CHARS)
            || too_long(&folder.name, MAX_TITLE_CHARS)
        {
            return Err("an attached folder has a field outside the core's limits".into());
        }
        if !folder.path.is_absolute() {
            return Err(format!("folder {} has no absolute path", folder.name).into());
        }
    }
    if project.kept_separate.len() > MAX_PROJECTS
        || (project.kept_separate.iter()).any(|id| id.is_empty() || too_long(id, MAX_FIELD_CHARS))
    {
        return Err("the projects it is kept apart from are outside the core's limits".into());
    }
    for repo in &project.repos {
        if repo.id.is_empty()
            || repo.name.is_empty()
            || too_long(&repo.id, MAX_FIELD_CHARS)
            || too_long(&repo.name, MAX_TITLE_CHARS)
        {
            return Err("an attached repository has a field outside the core's limits".into());
        }
        if let Some(repo_path) = repo.path.as_deref() {
            if !repo_path.is_absolute() {
                return Err(format!("repository {} has no absolute path", repo.name).into());
            }
        }
    }
    Ok(())
}

pub(super) fn make_project_repo(
    path: PathBuf,
    name: Option<String>,
    primary: bool,
    identity: Option<String>,
) -> AttachedRepo {
    let raw_name = name
        .map(|name| {
            name.trim()
                .chars()
                .take(MAX_TITLE_CHARS)
                .collect::<String>()
        })
        .filter(|name| !name.is_empty())
        .or_else(|| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| path.display().to_string());
    let name =
        sikemux_view::workspace::canonical_project_name(&raw_name, &path, identity.as_deref());
    AttachedRepo {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        path: Some(path),
        primary,
        identity,
        git: None,
        code_host: None,
        org_repo_id: None,
        remote_url: None,
        repo_slug: None,
        provider: None,
        default_branch: None,
        suggested_local_path: None,
        existing_project: None,
    }
}

pub(super) fn make_project_folder(path: PathBuf, name: Option<String>) -> AttachedFolder {
    let name = name
        .map(|name| {
            name.trim()
                .chars()
                .take(MAX_TITLE_CHARS)
                .collect::<String>()
        })
        .filter(|name| !name.is_empty())
        .or_else(|| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_else(|| path.display().to_string());
    AttachedFolder {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        path,
    }
}

pub(super) fn ensure_single_primary(repos: &mut [AttachedRepo]) {
    if repos.is_empty() {
        return;
    }
    let first_primary = repos.iter().position(|repo| repo.primary).unwrap_or(0);
    for (index, repo) in repos.iter_mut().enumerate() {
        repo.primary = index == first_primary;
    }
}

/// The project among `projects` that `folder` lies in, a worktree of one counting as in it.
pub(super) fn home_of(folder: &Path, projects: &[PathBuf]) -> Option<PathBuf> {
    let home = PathBuf::from(project_of(folder, projects));
    projects
        .iter()
        .find(|project| {
            sikemux_process::files::real_path(project)
                .as_deref()
                .unwrap_or(project)
                == home
        })
        .cloned()
}

pub trait AddProjectParamsExt: Sized {
    fn at(path: PathBuf) -> Self;

    fn named(path: PathBuf, name: String) -> Self;
}

impl AddProjectParamsExt for AddProjectParams {
    fn at(path: PathBuf) -> Self {
        Self {
            path,
            name: None,
            id: None,
            space: None,
        }
    }

    fn named(path: PathBuf, name: String) -> Self {
        Self {
            path,
            name: Some(name),
            id: None,
            space: None,
        }
    }
}

/// Makes a folder on this host a project, so agents can be started in it from
/// any device, with or without the app.
pub async fn add_project(core: &Arc<Core>, params: AddProjectParams) -> CoreResult<ProjectInfo> {
    if !params.path.is_absolute() {
        return Err("a project's folder must be an absolute path".into());
    }
    let path = params.path;
    let name = params.name;
    let (path, name) = blocking(move || {
        let path = sikemux_process::files::real_path(&path)
            .map_err(|error| CoreError::from(format!("{}: {error}", path.display())))?;
        if !path.is_dir() {
            return Err(format!("{} is not a folder", path.display()).into());
        }
        Ok(normalize_project_input(path, name))
    })
    .await?;
    let space = params.space.filter(|wanted| {
        core.workspaces().inherited_space(&path).as_deref() != Some(wanted.as_str())
    });
    let project = core
        .workspaces()
        .add_project(path, name, params.id, space)?;
    let mut projects = core.workspaces().projects();
    core.workspaces().reaches.follow(&mut projects);
    let project = projects
        .into_iter()
        .find(|known| known.id == project.id)
        .unwrap_or(project);
    (core.workspace_above().projects_changed)(core);
    Ok(project)
}

fn resolve_project_id(core: &Core, id_or_path: &str) -> CoreResult<String> {
    core.workspaces()
        .project_by_path_or_id(id_or_path)
        .map(|project| project.id)
        .ok_or_else(|| CoreError::from("that project is not on this host"))
}

fn resolve_repo_id(core: &Core, project_id: &str, repo_spec: &str) -> CoreResult<String> {
    let project = core
        .workspaces()
        .project_info(project_id)
        .ok_or_else(|| CoreError::from("that project is not on this host"))?;
    if project.repos.iter().any(|repo| repo.id == repo_spec) {
        return Ok(repo_spec.to_owned());
    }
    project
        .resolve_repo(repo_spec)
        .map(|repo| repo.id.clone())
        .map_err(CoreError::from)
}

/// Lists the repositories attached to a project.
pub fn project_repos(core: &Core, params: ProjectReposParams) -> CoreResult<Vec<AttachedRepo>> {
    let project_id = resolve_project_id(core, &params.project_id)?;
    core.workspaces().project_repos(&project_id)
}

/// Attaches an existing git repository on this host to a project.
pub async fn attach_project_repo(
    core: &Arc<Core>,
    params: AttachProjectRepoParams,
) -> CoreResult<ProjectInfo> {
    if !params.path.is_absolute() {
        return Err("a repository's folder must be an absolute path".into());
    }
    let project_id = resolve_project_id(core, &params.project_id)?;
    let path = params.path;
    let name = params.name;
    let (path, name) = blocking(move || {
        let path = sikemux_process::files::real_path(&path)
            .map_err(|error| CoreError::from(format!("{}: {error}", path.display())))?;
        if !path.is_dir() {
            return Err(format!("{} is not a folder", path.display()).into());
        }
        let (path, name) = normalize_project_input(path, name);
        if !crate::git::is_git_repo(&path) {
            return Err(format!("{} is not a git repository", path.display()).into());
        }
        Ok((path, name))
    })
    .await?;
    let project = core
        .workspaces()
        .attach_project_repo(&project_id, path, name, params.primary)?;
    (core.workspace_above().projects_changed)(core);
    core.changed(What::View);
    Ok(project)
}

/// Detaches a repository from a project without touching files on disk.
pub fn detach_project_repo(
    core: &Core,
    params: DetachProjectRepoParams,
) -> CoreResult<ProjectInfo> {
    let project_id = resolve_project_id(core, &params.project_id)?;
    let repo_id = resolve_repo_id(core, &project_id, &params.repo_id)?;
    let (project, detached_path) = core
        .workspaces()
        .detach_project_repo_with_path(&project_id, &repo_id)?;
    if let Some(path) = detached_path {
        (core.workspace_above().repo_paths_released)(core, vec![path]);
    }
    (core.workspace_above().projects_changed)(core);
    core.changed(What::View);
    Ok(project)
}

/// Marks one of a project's attached repositories as primary.
pub fn set_primary_project_repo(
    core: &Core,
    params: SetPrimaryProjectRepoParams,
) -> CoreResult<ProjectInfo> {
    let project_id = resolve_project_id(core, &params.project_id)?;
    let repo_id = resolve_repo_id(core, &project_id, &params.repo_id)?;
    let project = core
        .workspaces()
        .set_primary_project_repo(&project_id, &repo_id)?;
    (core.workspace_above().projects_changed)(core);
    core.changed(What::View);
    Ok(project)
}

/// Attaches an existing local folder on this host to a project.
pub async fn attach_project_folder(
    core: &Arc<Core>,
    params: AttachProjectFolderParams,
) -> CoreResult<ProjectInfo> {
    if !params.path.is_absolute() {
        return Err("a folder must be an absolute path".into());
    }
    let project_id = resolve_project_id(core, &params.project_id)?;
    let path = params.path;
    let path = blocking(move || {
        let path = sikemux_process::files::real_path(&path)
            .map_err(|error| CoreError::from(format!("{}: {error}", path.display())))?;
        if !path.is_dir() {
            return Err(format!("{} is not a folder", path.display()).into());
        }
        Ok(path)
    })
    .await?;
    let project = core
        .workspaces()
        .attach_project_folder(&project_id, path, params.name)?;
    (core.workspace_above().projects_changed)(core);
    core.changed(What::View);
    Ok(project)
}

/// Detaches a folder from a project without touching files on disk.
pub fn detach_project_folder(
    core: &Core,
    params: DetachProjectFolderParams,
) -> CoreResult<ProjectInfo> {
    let project_id = resolve_project_id(core, &params.project_id)?;
    let project = core
        .workspaces()
        .detach_project_folder(&project_id, &params.folder_id)?;
    (core.workspace_above().projects_changed)(core);
    core.changed(What::View);
    Ok(project)
}

/// Stops offering a project, and closes its agents.
pub fn remove_project(core: &Core, params: RemoveProjectParams) -> CoreResult<()> {
    let _still = core.workspaces().standing_still()?;
    drop_project(core, params)
}

/// As [`remove_project`], for a project too new to be part of a merge.
pub(crate) fn drop_project(core: &Core, params: RemoveProjectParams) -> CoreResult<()> {
    let before = core.workspaces().agent_ids();
    let (id, removed_path, released_repos) = core
        .workspaces()
        .remove_project(&params.path, params.project_id.as_deref())?;
    crate::server::new_project::forget(core, &id, &removed_path);
    agents_closed(core, before);
    (core.workspace_above().repo_paths_released)(core, released_repos);
    (core.workspace_above().project_removed)(core, &removed_path.to_string_lossy());
    (core.workspace_above().projects_changed)(core);
    Ok(())
}

/// Renames, pins or moves a project to a space.
pub fn update_project(core: &Core, params: UpdateProjectParams) -> CoreResult<ProjectInfo> {
    let picks_changed = params.patch.contains_key("codeHosts");
    let space_changed = params.patch.contains_key("space");
    let project = core.workspaces().update_project(&params.id, params.patch)?;
    if space_changed {
        (core.workspace_above().projects_changed)(core);
    }
    if let (true, Some(core)) = (picks_changed, core.arc()) {
        (core.workspace_above().code_hosts_picked)(&core, &project.path.to_string_lossy());
    }
    Ok(project)
}

/// Moves a project to `index` of the list as clients show it. A list sorted by recency or by
/// when projects were added becomes the order the person drags from then on.
pub fn move_project(core: &Core, params: MoveProjectParams) -> CoreResult<()> {
    if core.preferences().get().project_sort != ProjectSort::Manual {
        let shown: Vec<String> = ((core.workspace_above().workspace_view)(core)
            .projects
            .into_iter())
        .map(|project| project.id)
        .collect();
        core.workspaces().order_projects(&shown)?;
        crate::server::preferences::set(core, PreferenceChange::ProjectSort(ProjectSort::Manual))?;
    }
    core.workspaces().move_project(&params.id, params.index)
}

/// Puts `projects` in the order the person chose: the one worked in last first, the first
/// added first, or as they dragged them, the order they are kept in.
pub fn sort_projects(
    projects: &mut [ProjectInfo],
    sort: ProjectSort,
    last_active: &HashMap<String, u64>,
) {
    match sort {
        ProjectSort::Manual => {}
        ProjectSort::Created => {
            projects.sort_by(|a, b| a.added_at.cmp(&b.added_at).then_with(|| a.id.cmp(&b.id)))
        }
        ProjectSort::Recent => projects.sort_by(|a, b| {
            let a_at = last_active.get(&a.id).copied().unwrap_or(0);
            let b_at = last_active.get(&b.id).copied().unwrap_or(0);
            b_at.cmp(&a_at)
                .then_with(|| b.added_at.cmp(&a.added_at))
                .then_with(|| a.id.cmp(&b.id))
        }),
    }
}

pub fn set_spaces(core: &Core, params: SpacesParams) -> CoreResult<()> {
    core.workspaces().set_spaces(params.spaces)?;
    (core.workspace_above().projects_changed)(core);
    Ok(())
}

/// Keeps the mode agents start in, and offers the launchers in it.
pub async fn set_defaults(core: &Arc<Core>, params: DefaultsParams) -> CoreResult<()> {
    if core
        .workspaces()
        .set_permission_mode(params.permission_mode)?
    {
        refresh_launchers(core.clone()).await;
    }
    core.changed(What::View);
    Ok(())
}
