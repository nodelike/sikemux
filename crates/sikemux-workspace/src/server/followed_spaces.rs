//! Nearest-ancestor path inheritance for workspace membership, with explicit child overrides.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;
use sikemux_view::workspace::ProjectInfo;

use super::workspace::{is_managed_project_segment, managed_projects_root};

const REACH_PATH_TTL: Duration = Duration::from_secs(45);
const REACH_MISSING_TTL: Duration = Duration::from_secs(5);
const MAX_REACH_CACHE_ENTRIES: usize = 4096;

#[derive(Clone)]
struct Placed {
    project_id: String,
    space: Option<String>,
}

#[derive(Clone)]
struct ReachEntry {
    path: PathBuf,
    expires_at: Instant,
}

#[derive(Default)]
struct ReachCache {
    generation: u64,
    entries: HashMap<PathBuf, ReachEntry>,
}

/// Caches canonicalized project paths so repeated view builds do not hit the disk.
#[derive(Default)]
pub struct Reaches {
    cache: Mutex<ReachCache>,
    data_dir: Option<PathBuf>,
}

impl Reaches {
    pub fn with_data_dir(data_dir: Option<&Path>) -> Self {
        Self {
            cache: Mutex::new(ReachCache::default()),
            data_dir: data_dir.map(Path::to_path_buf),
        }
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    pub fn invalidate(&self) {
        let mut cache = self.cache.locked();
        cache.generation = cache.generation.wrapping_add(1);
        cache.entries.clear();
    }

    /// Resolves `path` to its canonical (or lexically normalized) form using the shared cache,
    /// without holding the cache mutex across filesystem I/O.
    pub fn resolve_path(&self, path: &Path) -> PathBuf {
        let now = Instant::now();
        let generation = {
            let cache = self.cache.locked();
            if let Some(entry) = cache.entries.get(path) {
                if now < entry.expires_at {
                    return entry.path.clone();
                }
            }
            cache.generation
        };
        let entry = resolve_path_uncached_entry(path);
        let resolved = entry.path.clone();
        let mut cache = self.cache.locked();
        if cache.generation == generation {
            if cache.entries.len() >= MAX_REACH_CACHE_ENTRIES {
                cache.entries.clear();
            }
            cache.entries.insert(path.to_path_buf(), entry);
        }
        resolved
    }

    /// Resolves a batch of paths using the shared cache plus a stack-local memo table so
    /// repeated lookups avoid relocking and `self.cache` is never held across disk I/O.
    pub fn with_resolver<R>(&self, f: impl FnOnce(&mut dyn FnMut(&Path) -> PathBuf) -> R) -> R {
        let mut local: HashMap<PathBuf, PathBuf> = HashMap::new();
        let mut resolve = |path: &Path| {
            if let Some(cached) = local.get(path) {
                return cached.clone();
            }
            let resolved = self.resolve_path(path);
            local.insert(path.to_path_buf(), resolved.clone());
            resolved
        };
        f(&mut resolve)
    }

    fn resolve_batch(
        &self,
        projects: &[ProjectInfo],
        extra: Option<&Path>,
        prune: bool,
    ) -> HashMap<PathBuf, PathBuf> {
        let root = managed_projects_root(self.data_dir.as_deref());
        let now = Instant::now();
        let mut resolved = HashMap::with_capacity(projects.len() + 2);
        let mut misses: Vec<PathBuf> = Vec::new();
        let mut seen_misses: HashSet<PathBuf> = HashSet::new();

        let generation = {
            let mut cache = self.cache.locked();
            if prune {
                prune_cache(&mut cache.entries, projects, &root);
            }
            let mut probe = |path: &Path| {
                if resolved.contains_key(path) {
                    return;
                }
                if let Some(entry) = cache.entries.get(path) {
                    if now < entry.expires_at {
                        resolved.insert(path.to_path_buf(), entry.path.clone());
                        return;
                    }
                }
                let owned = path.to_path_buf();
                if seen_misses.insert(owned.clone()) {
                    misses.push(owned);
                }
            };
            probe(&root);
            if let Some(extra) = extra {
                probe(extra);
            }
            for project in projects {
                probe(&project.path);
            }
            cache.generation
        };

        if !misses.is_empty() {
            let computed: Vec<(PathBuf, ReachEntry)> = misses
                .into_iter()
                .map(|raw| {
                    let entry = resolve_path_uncached_entry(&raw);
                    resolved.insert(raw.clone(), entry.path.clone());
                    (raw, entry)
                })
                .collect();
            let mut cache = self.cache.locked();
            if cache.generation == generation {
                if cache.entries.len() + computed.len() >= MAX_REACH_CACHE_ENTRIES {
                    cache.entries.clear();
                }
                for (raw, entry) in computed {
                    cache.entries.insert(raw, entry);
                }
            }
        }

        resolved
    }

    /// Resolves effective workspace membership on `projects` in place.
    pub fn follow(&self, projects: &mut [ProjectInfo]) {
        let mut resolved = self.resolve_batch(projects, None, true);
        follow_with(projects, &mut resolved, self.data_dir.as_deref());
    }

    /// The workspace `path` inherits from its nearest strict ancestor project in `projects`,
    /// or `None` when no ancestor has a workspace or the nearest explicit ancestor is unassigned.
    pub fn inherited_space(&self, path: &Path, projects: &[ProjectInfo]) -> Option<String> {
        let mut resolved = self.resolve_batch(projects, Some(path), false);
        let target = lookup_or_resolve(path, &mut resolved);
        let placed = explicit_placements(projects, &mut resolved, self.data_dir.as_deref());
        nearest_placed(&target, &placed).and_then(|parent| parent.space.clone())
    }

    /// Clears `space_unassigned` on projects whose nearest explicit ancestor has no workspace,
    /// so stale unassigned overrides disappear once an ancestor leaves its workspace.
    pub fn prune_redundant_unassigned(&self, projects: &mut [ProjectInfo]) {
        let mut resolved = self.resolve_batch(projects, None, true);
        let managed = ManagedRoot::from_map(self.data_dir.as_deref(), &mut resolved);
        let mut indexed: Vec<(usize, PathBuf)> = projects
            .iter()
            .enumerate()
            .map(|(idx, project)| (idx, lookup_or_resolve(&project.path, &mut resolved)))
            .collect();
        sikemux_base::sort::by_key(&mut indexed, |(_, path)| path.components().count());

        let mut placed: HashMap<PathBuf, Option<String>> = HashMap::new();
        for (idx, path) in indexed {
            let Some(project) = projects.get_mut(idx) else {
                continue;
            };
            if project.space_home || managed.contains(&project.path, &path) {
                continue;
            }
            if project.space.is_some() && !project.space_followed {
                project.space_unassigned = false;
                placed.insert(path, project.space.clone());
            } else if project.space_unassigned {
                let ancestor_space = path
                    .ancestors()
                    .skip(1)
                    .find_map(|folder| placed.get(folder))
                    .and_then(|space| space.as_ref());
                if ancestor_space.is_some() {
                    placed.insert(path, None);
                } else {
                    project.space_unassigned = false;
                }
            }
        }
    }
}

pub struct ManagedRoot {
    raw: PathBuf,
    canonical: PathBuf,
}

impl ManagedRoot {
    pub fn new(data_dir: Option<&Path>, resolve_path: &mut dyn FnMut(&Path) -> PathBuf) -> Self {
        let raw = managed_projects_root(data_dir);
        let canonical = resolve_path(&raw);
        Self { raw, canonical }
    }

    fn from_map(data_dir: Option<&Path>, cache: &mut HashMap<PathBuf, PathBuf>) -> Self {
        let raw = managed_projects_root(data_dir);
        let canonical = lookup_or_resolve(&raw, cache);
        Self { raw, canonical }
    }

    pub fn contains(&self, raw_path: &Path, canonical_path: &Path) -> bool {
        (raw_path != self.raw && raw_path.starts_with(&self.raw))
            || (canonical_path != self.canonical && canonical_path.starts_with(&self.canonical))
            || is_managed_project_segment(raw_path)
    }
}

fn prune_cache(cache: &mut HashMap<PathBuf, ReachEntry>, projects: &[ProjectInfo], root: &Path) {
    if cache.len() <= projects.len() + 1 {
        return;
    }
    let live: HashSet<&Path> = projects
        .iter()
        .map(|p| p.path.as_path())
        .chain(std::iter::once(root))
        .collect();
    cache.retain(|raw, _| live.contains(raw.as_path()));
}

fn resolve_path_uncached_entry(path: &Path) -> ReachEntry {
    match sikemux_process::files::real_path(path) {
        Ok(real) => ReachEntry {
            path: real,
            expires_at: Instant::now() + REACH_PATH_TTL,
        },
        Err(_) => ReachEntry {
            path: normalize_lexical(path),
            expires_at: Instant::now() + REACH_MISSING_TTL,
        },
    }
}

pub fn resolve_path_uncached(path: &Path) -> PathBuf {
    sikemux_process::files::real_path(path).unwrap_or_else(|_| normalize_lexical(path))
}

fn lookup_or_resolve(path: &Path, cache: &mut HashMap<PathBuf, PathBuf>) -> PathBuf {
    if let Some(cached) = cache.get(path) {
        return cached.clone();
    }
    let resolved = resolve_path_uncached(path);
    cache.insert(path.to_path_buf(), resolved.clone());
    resolved
}

pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn explicit_placements(
    projects: &[ProjectInfo],
    cache: &mut HashMap<PathBuf, PathBuf>,
    data_dir: Option<&Path>,
) -> HashMap<PathBuf, Placed> {
    let managed = ManagedRoot::from_map(data_dir, cache);
    let mut placed = HashMap::new();
    for project in projects {
        if project.space_home {
            continue;
        }
        let explicit = project.space.as_ref().filter(|_| !project.space_followed);
        if explicit.is_none() && !project.space_unassigned {
            continue;
        }
        let path = lookup_or_resolve(&project.path, cache);
        if managed.contains(&project.path, &path) {
            continue;
        }
        if let Some(space) = explicit {
            placed.insert(
                path,
                Placed {
                    project_id: project.id.clone(),
                    space: Some(space.clone()),
                },
            );
        } else {
            placed.insert(
                path,
                Placed {
                    project_id: project.id.clone(),
                    space: None,
                },
            );
        }
    }
    placed
}

fn nearest_placed<'a>(path: &Path, placed: &'a HashMap<PathBuf, Placed>) -> Option<&'a Placed> {
    path.ancestors()
        .skip(1)
        .find_map(|folder| placed.get(folder))
}

fn follow_with(
    projects: &mut [ProjectInfo],
    cache: &mut HashMap<PathBuf, PathBuf>,
    data_dir: Option<&Path>,
) {
    let managed = ManagedRoot::from_map(data_dir, cache);
    let placed = explicit_placements(projects, cache, data_dir);
    for project in projects.iter_mut() {
        if project.space_home {
            project.space_followed = false;
            project.space_parent = None;
            continue;
        }
        let path = lookup_or_resolve(&project.path, cache);
        if managed.contains(&project.path, &path) {
            project.space_followed = false;
            project.space_parent = None;
            continue;
        }
        let nearest = nearest_placed(&path, &placed);
        let explicit_space = project.space.is_some() && !project.space_followed;
        if explicit_space {
            project.space_followed = false;
            project.space_parent = nearest
                .filter(|parent| parent.space.is_some())
                .map(|parent| parent.project_id.clone());
        } else if project.space_unassigned {
            project.space = None;
            project.space_followed = false;
            project.space_parent = nearest
                .filter(|parent| parent.space.is_some())
                .map(|parent| parent.project_id.clone());
        } else if let Some(parent) = nearest {
            match &parent.space {
                Some(space) => {
                    project.space = Some(space.clone());
                    project.space_followed = true;
                    project.space_parent = Some(parent.project_id.clone());
                }
                None => {
                    project.space = None;
                    project.space_followed = false;
                    project.space_parent = None;
                }
            }
        } else {
            project.space = None;
            project.space_followed = false;
            project.space_parent = None;
        }
    }
}
