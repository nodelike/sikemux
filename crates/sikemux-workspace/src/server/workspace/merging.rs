use super::*;

/// The folder of a project merged into another. Its chats and agents still run there, so work
/// in it counts as the other project's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedFolder {
    pub from: PathBuf,
    pub into: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct AgentBefore {
    project: String,
    title: String,
    renamed: bool,
    lead: Option<String>,
}

/// How the workspace stood before a merge, to put back by.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectsBefore {
    pub target: ProjectInfo,
    /// The projects merged in, with where each stood in the list.
    pub sources: Vec<(usize, ProjectInfo)>,
    agents: BTreeMap<String, AgentBefore>,
    folders: Vec<MergedFolder>,
}

/// What a merge gives the project it merges into.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectsAdded {
    pub repos: Vec<AttachedRepo>,
    /// Folders of merged projects for repositories it lists but had not cloned, by repository.
    pub cloned: BTreeMap<String, PathBuf>,
    /// The projects those merged in were kept apart from, which the target now is too.
    #[serde(default)]
    pub kept_separate: Vec<String>,
    /// The chief of the merged project, whom those the others led report to.
    pub sitting: Option<String>,
    /// The chief that takes its empty seat, and which one it is.
    pub chief: Option<(String, u32)>,
    /// The chiefs that become normal chats, each with its new title.
    pub stood_down: BTreeMap<String, String>,
}

impl ProjectsBefore {
    /// The chats and agents the project with `id` had, open or closed.
    pub fn agents_of(&self, id: &str) -> Vec<String> {
        (self.agents.iter())
            .filter(|(_, agent)| agent.project == id)
            .map(|(agent, _)| agent.clone())
            .collect()
    }

    /// The repositories the merge attaches to the target, each folder once.
    pub fn attach(&self) -> CoreResult<ProjectsAdded> {
        let mut added = ProjectsAdded::default();
        let mut known: HashSet<PathBuf> = (self.target.repos.iter())
            .filter_map(|repo| repo.path.as_deref().map(canonical))
            .collect();
        for (_, source) in &self.sources {
            for repo in repos_of(source) {
                let listed = (self.target.repos.iter())
                    .filter(|own| own.path.is_none() && !added.cloned.contains_key(&own.id))
                    .find(|own| same_remote(own, &repo));
                match (&repo.path, listed) {
                    (Some(path), _) if !known.insert(canonical(path)) => {}
                    (Some(path), Some(listed)) => {
                        added.cloned.insert(listed.id.clone(), path.clone());
                    }
                    (None, _)
                        if (self.target.repos.iter().chain(&added.repos))
                            .any(|own| same_remote(own, &repo)) => {}
                    _ => added.repos.push(AttachedRepo {
                        id: uuid::Uuid::new_v4().to_string(),
                        primary: false,
                        org_repo_id: None,
                        existing_project: None,
                        ..repo
                    }),
                }
            }
        }
        let own_folder = canonical(&self.target.path);
        if self.target.repos.is_empty() && !added.repos.is_empty() && !known.contains(&own_folder) {
            if let Some(own) = folder_repo(&self.target) {
                added.repos.insert(0, own);
            }
        }
        if self.target.repos.len() + added.repos.len() > MAX_PROJECT_REPOS {
            return Err(format!(
                "{} would have more than {MAX_PROJECT_REPOS} repos, the most a project can have",
                self.target.name
            )
            .into());
        }
        added.kept_separate = self.kept_apart_from();
        Ok(added)
    }

    /// The projects a source is kept apart from, or was itself in its org, that the target is
    /// not yet. One of them coming back must not take the target for itself.
    fn kept_apart_from(&self) -> Vec<String> {
        let own = |key: &String| {
            let merging =
                std::iter::once(&self.target).chain(self.sources.iter().map(|(_, one)| one));
            self.target.identity.as_ref() == Some(key)
                || merging.into_iter().any(|one| one.id == *key)
        };
        let mut apart: Vec<String> = Vec::new();
        for (_, source) in &self.sources {
            let was = source.org_project.as_ref().map(|link| {
                sikemux_view::workspace::org_project_identity(&link.org_id, &link.org_project_id)
            });
            for key in source.kept_separate.iter().cloned().chain(was) {
                let known = self.target.kept_separate.contains(&key) || apart.contains(&key);
                if !known && !own(&key) {
                    apart.push(key);
                }
            }
        }
        apart.truncate(MAX_PROJECTS.saturating_sub(self.target.kept_separate.len()));
        apart
    }
}

fn canonical(path: &Path) -> PathBuf {
    sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_path_buf())
}

fn repos_of(project: &ProjectInfo) -> Vec<AttachedRepo> {
    if project.repos.is_empty() {
        return folder_repo(project).into_iter().collect();
    }
    project.repos.clone()
}

/// The project's own folder as a repository, when it is one.
fn folder_repo(project: &ProjectInfo) -> Option<AttachedRepo> {
    let identity = project.identity.clone().filter(|id| {
        !sikemux_view::workspace::is_workspace_identity(id)
            && !sikemux_view::workspace::is_org_project_identity(id)
    });
    crate::git::is_git_repo(&project.path).then(|| {
        projects::make_project_repo(
            project.path.clone(),
            Some(project.name.clone()),
            true,
            identity,
        )
    })
}

fn same_remote(one: &AttachedRepo, other: &AttachedRepo) -> bool {
    let same = |one: &Option<String>, other: &Option<String>| {
        (one.as_deref().zip(other.as_deref())).is_some_and(|(one, other)| {
            one.trim_end_matches('/')
                .eq_ignore_ascii_case(other.trim_end_matches('/'))
        })
    };
    same(&one.identity, &other.identity) || same(&one.remote_url, &other.remote_url)
}

impl Saved {
    /// The folder of the project that `folder`'s own project was merged into, else `folder`.
    pub(super) fn merged_home(&self, folder: &Path) -> PathBuf {
        (self.merged.iter())
            .find(|merged| merged.from == folder)
            .filter(|_| !self.projects.iter().any(|project| project.path == folder))
            .and_then(|merged| self.project(&merged.into))
            .map_or_else(|| folder.to_path_buf(), |project| project.path.clone())
    }

    /// The folders of projects merged into the one with `id`.
    pub(super) fn merged_folders<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Path> {
        (self.merged.iter())
            .filter(move |merged| merged.into == id)
            .map(|merged| merged.from.as_path())
    }

    fn before_merge(&self, target: &str, sources: &[String]) -> CoreResult<ProjectsBefore> {
        let missing = || CoreError::from("that project is not on this host");
        let target = self.project(target).ok_or_else(missing)?.clone();
        let sources = (sources.iter())
            .map(|id| {
                let at = (self.projects.iter()).position(|project| project.id == *id);
                at.and_then(|at| Some((at, self.projects.get(at)?.clone())))
                    .ok_or_else(missing)
            })
            .collect::<CoreResult<Vec<_>>>()?;
        let from = |id: &str| sources.iter().any(|(_, source)| source.id == id);
        let agents = (self.agents.iter().map(|kept| &kept.agent))
            .chain(&self.closed)
            .filter(|agent| from(&agent.project))
            .map(|agent| {
                let before = AgentBefore {
                    project: agent.project.clone(),
                    title: agent.title.clone(),
                    renamed: agent.renamed,
                    lead: agent.lead.clone(),
                };
                (agent.id.clone(), before)
            })
            .collect();
        let folders = (self.merged.iter())
            .filter(|merged| from(&merged.into))
            .cloned()
            .collect();
        Ok(ProjectsBefore {
            target,
            sources,
            agents,
            folders,
        })
    }

    fn every_agent(&mut self) -> impl Iterator<Item = &mut WorkspaceAgent> {
        (self.agents.iter_mut().map(|kept| &mut kept.agent)).chain(&mut self.closed)
    }
}

impl Workspaces {
    pub fn before_merge(&self, target: &str, sources: &[String]) -> CoreResult<ProjectsBefore> {
        (self.published.locked().saved).before_merge(target, sources)
    }

    /// Folds the projects in `before` into its target. Refused when any of them changed since,
    /// so what is put back is always what was there.
    pub fn merge_projects(&self, before: &ProjectsBefore, added: &ProjectsAdded) -> CoreResult<()> {
        self.change(|saved| {
            let sources: Vec<String> = (before.sources.iter())
                .map(|(_, source)| source.id.clone())
                .collect();
            if saved.before_merge(&before.target.id, &sources)? != *before {
                return Err("one of these projects just changed, so nothing was merged".into());
            }
            let into = before.target.id.clone();
            for agent in saved.every_agent() {
                if !sources.contains(&agent.project) {
                    continue;
                }
                agent.project.clone_from(&into);
                if let (Some(chief), Some(lead)) = (&added.sitting, &mut agent.lead) {
                    if added.stood_down.contains_key(lead) && agent.id != *chief {
                        lead.clone_from(chief);
                    }
                }
                if let Some(title) = added.stood_down.get(&agent.id) {
                    agent.title.clone_from(title);
                    agent.renamed = true;
                }
            }
            for merged in &mut saved.merged {
                if sources.contains(&merged.into) {
                    merged.into.clone_from(&into);
                }
            }
            let folders = before.sources.iter().map(|(_, source)| MergedFolder {
                from: source.path.clone(),
                into: into.clone(),
            });
            saved.merged.extend(folders);
            saved
                .projects
                .retain(|project| !sources.contains(&project.id));
            if let Some(target) = saved.projects.iter_mut().find(|known| known.id == into) {
                for repo in &mut target.repos {
                    if let Some(path) = added.cloned.get(&repo.id) {
                        repo.path = Some(path.clone());
                    }
                }
                target.repos.extend(added.repos.iter().cloned());
                (target.kept_separate).extend(added.kept_separate.iter().cloned());
                ensure_single_primary(&mut target.repos);
                if let Some((chief, count)) = &added.chief {
                    target.chief = Some(chief.clone());
                    target.chief_count = *count;
                }
            }
            Ok(())
        })?;
        self.invalidate_canonical_paths();
        self.home_merged_chats();
        Ok(())
    }

    /// Why a merge can no longer be undone here, in plain words.
    pub fn unmerge_refusal(&self, before: &ProjectsBefore) -> Option<String> {
        let published = self.published.locked();
        let projects = &published.saved.projects;
        let into = &before.target;
        let Some(target) = projects.iter().find(|known| known.id == into.id) else {
            return Some(format!("{} is no longer a project here", into.name));
        };
        let inside = |(_, source): &&(usize, ProjectInfo)| source.path.starts_with(&into.path);
        if target.path != into.path && before.sources.iter().any(|source| inside(&source)) {
            return Some(format!("the folder of {} was renamed", into.name));
        }
        (before.sources.iter())
            .find(|(_, source)| {
                let again =
                    |known: &ProjectInfo| known.path == source.path && known.id != source.id;
                projects.iter().any(again)
            })
            .map(|(_, source)| {
                format!(
                    "the folder of {} was opened as a project again",
                    source.name
                )
            })
    }

    /// Puts the projects in `before` back as they were. Does nothing to those already back.
    pub fn unmerge_projects(
        &self,
        before: &ProjectsBefore,
        added: &ProjectsAdded,
    ) -> CoreResult<()> {
        self.change(|saved| {
            let into = &before.target.id;
            for (at, source) in &before.sources {
                if saved.project(&source.id).is_none() {
                    let at = (*at).min(saved.projects.len());
                    saved.projects.insert(at, source.clone());
                }
                saved.merged.retain(|merged| merged.from != source.path);
            }
            for merged in &mut saved.merged {
                if let Some(old) = (before.folders.iter()).find(|old| old.from == merged.from) {
                    merged.into.clone_from(&old.into);
                }
            }
            for agent in saved.every_agent() {
                let Some(old) = before.agents.get(&agent.id) else {
                    continue;
                };
                if agent.project != *into {
                    continue;
                }
                agent.project.clone_from(&old.project);
                agent.lead.clone_from(&old.lead);
                if added.stood_down.get(&agent.id) == Some(&agent.title) {
                    agent.title.clone_from(&old.title);
                    agent.renamed = old.renamed;
                }
            }
            if let Some(target) = saved.projects.iter_mut().find(|known| known.id == *into) {
                (target.repos).retain(|repo| !added.repos.iter().any(|new| new.id == repo.id));
                for repo in &mut target.repos {
                    if repo.path.is_some() && repo.path.as_ref() == added.cloned.get(&repo.id) {
                        repo.path = None;
                    }
                }
                ensure_single_primary(&mut target.repos);
                (target.kept_separate).retain(|kept| !added.kept_separate.contains(kept));
                let seated = added.chief.as_ref().map(|(chief, _)| chief);
                if seated.is_some() && target.chief.as_ref() == seated {
                    target.chief.clone_from(&before.target.chief);
                    target.chief_count = before.target.chief_count;
                }
            }
            Ok(())
        })?;
        self.invalidate_canonical_paths();
        self.recent_stale();
        Ok(())
    }

    /// Lists the saved chats already found in merged folders under the project they are in now.
    fn home_merged_chats(&self) {
        let mut published = self.published.locked();
        let published = &mut *published;
        let saved = &published.saved;
        for chat in published.recent.iter_mut().chain(&mut published.found) {
            chat.project = saved.merged_home(&chat.project);
        }
        published.saved_chats = homed_chats(saved, std::mem::take(&mut published.saved_chats));
        for home in published.pin_homes.values_mut() {
            *home = saved.merged_home(home);
        }
        self.recent_stale();
    }

    /// The chats and agents of the project with `id`, open or closed.
    pub fn agents_of(&self, id: &str) -> Vec<String> {
        let published = self.published.locked();
        let saved = &published.saved;
        (saved.agents.iter().map(|kept| &kept.agent))
            .chain(&saved.closed)
            .filter(|agent| agent.project == id)
            .map(|agent| agent.id.clone())
            .collect()
    }

    /// The folders whose chats belong to this host's projects: the projects' own, and those of
    /// projects merged into them.
    pub fn chat_folders(&self) -> Vec<PathBuf> {
        let published = self.published.locked();
        let saved = &published.saved;
        (saved.projects.iter().map(|project| &project.path))
            .chain(saved.merged.iter().map(|merged| &merged.from))
            .cloned()
            .collect()
    }

    /// Each merged folder with the folder of the project it is in now.
    pub(super) fn merged_homes(&self) -> Vec<(PathBuf, PathBuf)> {
        let published = self.published.locked();
        let saved = &published.saved;
        (saved.merged.iter())
            .filter_map(|merged| {
                let project = saved.project(&merged.into)?;
                Some((merged.from.clone(), project.path.clone()))
            })
            .collect()
    }
}

pub(super) fn homed_chats(
    saved: &Saved,
    chats: HashMap<PathBuf, Vec<String>>,
) -> HashMap<PathBuf, Vec<String>> {
    let mut homed: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for (folder, ids) in chats {
        homed
            .entry(saved.merged_home(&folder))
            .or_default()
            .extend(ids);
    }
    homed
}
