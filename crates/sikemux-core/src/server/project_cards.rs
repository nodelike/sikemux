use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sikemux_calls::space_context::{SetProjectCardParams, SpaceContextParams};
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::space_context::{ProjectCardView, SetProjectCardResult, SpaceContextView};
use sikemux_view::workspace::{ProjectInfo, SpaceInfo};

use super::changed::{ChangedCore, What};
use super::connection::blocking;
use super::memory::CardMemorySignals;
use super::parts::Parts;
use super::workspace_state::WorkspaceParts;
use super::Core;

const OVERRIDES_FILE: &str = "project-cards.json";
const MAX_FILE_BYTES: usize = 64 * 1024;
const MAX_OWNS: usize = 5;
const MAX_MISSION_CHARS: usize = 72;
const MAX_LINE_CHARS: usize = 160;
const SOURCE_PINNED: &str = "pinned";
const SOURCE_MEMORY: &str = "memory";
const SOURCE_GIT_REMOTE: &str = "git remote";
const SOURCE_NONE_FOUND: &str = "none found";

const CONFIG_FILES: &[&str] = &[
    "CNAME",
    "vercel.json",
    "wrangler.toml",
    "wrangler.json",
    "wrangler.jsonc",
    "netlify.toml",
    "fly.toml",
    "next.config.mjs",
    "next.config.js",
    "next.config.ts",
    "next.config.cjs",
    "astro.config.mjs",
    "astro.config.js",
    "astro.config.ts",
    "astro.config.cjs",
    "vite.config.ts",
    "vite.config.js",
    "vite.config.mjs",
    "vite.config.cjs",
    "src/lib/metadata.js",
    "src/lib/metadata.ts",
    "src/lib/metadata.mjs",
    "src/lib/metadata.jsx",
    "src/lib/metadata.tsx",
    "app/lib/metadata.ts",
    "app/lib/metadata.js",
    "lib/metadata.ts",
    "lib/metadata.js",
];

const MANIFEST_FILES: &[&str] = &["package.json", "Cargo.toml", "pyproject.toml"];
const DOC_FILES: &[&str] = &["README.md", "AGENTS.md"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectCard {
    pub(crate) name: String,
    pub(crate) slug: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) owns: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) owned_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) owned_item_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) owned_pinned: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) mission: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) mission_source: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) mission_pinned: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CardOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owns: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) mission: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedOverrides {
    #[serde(default)]
    overrides: HashMap<String, CardOverride>,
}

type Mtime = Option<(u64, u32)>;

#[derive(Clone, PartialEq, Eq)]
struct Fingerprint {
    name: String,
    repo_slug: Option<String>,
    memory_rev: u64,
    overrides_rev: u64,
    overrides_mtime: Mtime,
    file_mtimes: Vec<Mtime>,
}

struct CachedCard {
    fingerprint: Fingerprint,
    card: ProjectCard,
}

#[derive(Default)]
struct CachedOverrides {
    mtime: Mtime,
    overrides: HashMap<String, CardOverride>,
}

pub(crate) struct ProjectCards {
    overrides_path: Option<PathBuf>,
    overrides_rev: AtomicU64,
    overrides: Mutex<CachedOverrides>,
    cache: Mutex<HashMap<PathBuf, CachedCard>>,
}

impl ProjectCards {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            overrides_path: data_dir.map(|dir| dir.join(OVERRIDES_FILE)),
            overrides_rev: AtomicU64::new(0),
            overrides: Mutex::default(),
            cache: Mutex::default(),
        }
    }

    fn reload_overrides_locked(&self, guard: &mut CachedOverrides) -> Mtime {
        let Some(path) = &self.overrides_path else {
            return None;
        };
        let mtime = file_mtime(path);
        if guard.mtime != mtime {
            guard.overrides = mtime
                .and_then(|_| read_capped(path))
                .and_then(|raw| serde_json::from_str::<SavedOverrides>(&raw).ok())
                .map(|saved| saved.overrides)
                .unwrap_or_default();
            guard.mtime = mtime;
        }
        mtime
    }

    fn lookup_override_key(
        overrides: &HashMap<String, CardOverride>,
        project: &ProjectInfo,
    ) -> Option<String> {
        let path_key = project.path.to_string_lossy();
        if let Some(id) = project.identity.as_deref().filter(|id| !id.is_empty()) {
            if overrides.contains_key(id) {
                return Some(id.to_owned());
            }
        }
        if overrides.contains_key(path_key.as_ref()) {
            return Some(path_key.into_owned());
        }
        if overrides.contains_key(&project.id) {
            return Some(project.id.clone());
        }
        let slug = slug_of(&project.name);
        if overrides.contains_key(&slug) {
            return Some(slug);
        }
        None
    }

    fn override_for(&self, project: &ProjectInfo) -> (Mtime, Option<CardOverride>) {
        let mut guard = self.overrides.locked();
        let mtime = self.reload_overrides_locked(&mut guard);
        let found = Self::lookup_override_key(&guard.overrides, project)
            .and_then(|key| guard.overrides.get(&key))
            .cloned();
        (mtime, found)
    }

    pub(crate) fn set_override(
        &self,
        project: &ProjectInfo,
        mission: Option<Option<String>>,
        owned_names: Option<Option<Vec<String>>>,
    ) -> Result<(), String> {
        let mut guard = self.overrides.locked();
        let _ = self.reload_overrides_locked(&mut guard);

        let matched_key = Self::lookup_override_key(&guard.overrides, project);
        let mut entry = matched_key
            .as_deref()
            .and_then(|key| guard.overrides.get(key))
            .cloned()
            .unwrap_or_default();

        if let Some(mission_patch) = mission {
            entry.mission = mission_patch.and_then(|raw| {
                let cleaned = crate::text::one_line(&raw);
                (!cleaned.is_empty()).then(|| crate::text::clipped(&cleaned, MAX_MISSION_CHARS))
            });
        }
        if let Some(owns_patch) = owned_names {
            entry.owns = owns_patch.map(|items| normalize_owned_list(&items));
        }

        let path_key = project.path.to_string_lossy().into_owned();
        if let Some(id) = project.identity.as_deref().filter(|id| !id.is_empty()) {
            guard.overrides.remove(id);
        }
        guard.overrides.remove(&path_key);
        guard.overrides.remove(&project.id);
        if let Some(key) = matched_key {
            guard.overrides.remove(&key);
        }

        if entry.mission.is_some() || entry.owns.is_some() {
            let canonical_key = project
                .identity
                .as_deref()
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .unwrap_or(path_key);
            guard.overrides.insert(canonical_key, entry);
        }

        if let Some(path) = &self.overrides_path {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("failed to prepare overrides directory: {error}"))?;
            }
            let payload = SavedOverrides {
                overrides: guard.overrides.clone(),
            };
            let bytes = serde_json::to_vec_pretty(&payload)
                .map_err(|error| format!("failed to serialize project card overrides: {error}"))?;
            sikemux_process::files::write_atomic(path, &bytes, false)
                .map_err(|error| format!("failed to write {OVERRIDES_FILE}: {error}"))?;
            guard.mtime = file_mtime(path);
        }

        self.overrides_rev.fetch_add(1, Ordering::AcqRel);
        drop(guard);
        self.cache.locked().remove(&project.path);
        Ok(())
    }

    pub(crate) fn rename_project(&self, old_root: &Path, new_root: &Path) {
        self.cache.locked().remove(old_root);
        let old_key = old_root.to_string_lossy().into_owned();
        let new_key = new_root.to_string_lossy().into_owned();
        let mut guard = self.overrides.locked();
        let _ = self.reload_overrides_locked(&mut guard);
        if let Some(entry) = guard.overrides.remove(&old_key) {
            guard.overrides.entry(new_key).or_insert(entry);
            if let Some(path) = &self.overrides_path {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let payload = SavedOverrides {
                    overrides: guard.overrides.clone(),
                };
                if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
                    if sikemux_process::files::write_atomic(path, &bytes, false).is_ok() {
                        guard.mtime = file_mtime(path);
                    }
                }
            }
            self.overrides_rev.fetch_add(1, Ordering::AcqRel);
        }
    }
}

fn normalize_owned_list(items: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in items {
        let cleaned = crate::text::one_line(raw).trim_matches(',').to_owned();
        if cleaned.is_empty() || out.len() >= MAX_OWNS {
            continue;
        }
        let key = cleaned.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(cleaned);
        }
    }
    out
}

impl super::part::Part for ProjectCards {}

pub(crate) fn slug_of(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "project".to_owned()
    } else {
        out
    }
}

pub(crate) fn repo_slug_of(project: &ProjectInfo) -> Option<String> {
    if let Some(code_host) = &project.code_host {
        let repo = code_host.repo.trim().trim_matches('/');
        if !repo.is_empty() {
            let host_lower = code_host.host.to_ascii_lowercase();
            let domain = match host_lower.as_str() {
                "github" => Some("github.com"),
                "gitlab" => Some("gitlab.com"),
                "bitbucket" => Some("bitbucket.org"),
                other if other.contains('.') => Some(other),
                _ => None,
            };
            return Some(match domain {
                Some(host) => format!("{host}/{repo}"),
                None => repo.to_owned(),
            });
        }
    }
    let identity = project.identity.as_deref()?.trim();
    if identity.is_empty() || identity.starts_with("ws:") {
        return None;
    }
    let cleaned = identity
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches(".git");
    if cleaned.contains('/') && cleaned.contains('.') {
        Some(cleaned.to_owned())
    } else {
        None
    }
}

pub(crate) fn card_for(core: &Core, project: &ProjectInfo) -> ProjectCard {
    let cards = core.project_cards();
    let repo_slug = repo_slug_of(project);
    let memory_rev = core.memory().revision();
    let overrides_rev = cards.overrides_rev.load(Ordering::Acquire);
    let (overrides_mtime, manual_override) = cards.override_for(project);
    let file_mtimes = tracked_mtimes(&project.path);
    let fingerprint = Fingerprint {
        name: project.name.clone(),
        repo_slug: repo_slug.clone(),
        memory_rev,
        overrides_rev,
        overrides_mtime,
        file_mtimes,
    };
    {
        let cache = cards.cache.locked();
        if let Some(cached) = cache.get(&project.path) {
            if cached.fingerprint == fingerprint {
                return cached.card.clone();
            }
        }
    }
    let path_str = project.path.to_string_lossy();
    let signals = super::memory::card_memory_signals(core, &path_str, project.space.as_deref());
    let card = extract_card(
        &project.path,
        &project.name,
        repo_slug.as_deref(),
        &signals,
        manual_override.as_ref(),
    );
    cards.cache.locked().insert(
        project.path.clone(),
        CachedCard {
            fingerprint,
            card: card.clone(),
        },
    );
    card
}

pub(crate) fn card_view_for(core: &Core, project: &ProjectInfo) -> ProjectCardView {
    let card = card_for(core, project);
    ProjectCardView {
        project_id: project.id.clone(),
        name: card.name,
        slug: card.slug,
        path: project.path.to_string_lossy().into_owned(),
        mission: card.mission,
        mission_source: card.mission_source,
        mission_pinned: card.mission_pinned,
        owned_names: card.owns,
        owned_sources: card.owned_sources,
        owned_item_sources: card.owned_item_sources,
        owned_pinned: card.owned_pinned,
    }
}

pub(crate) fn build_space_context(
    core: &Core,
    space: &SpaceInfo,
    active_project: Option<&ProjectInfo>,
) -> SpaceContextView {
    let all_spaces = core.workspaces().spaces();
    let is_org_fenced = space.org_id.is_some();

    let fenced_spaces: Vec<String> = all_spaces
        .iter()
        .filter(|other| other.id != space.id && (is_org_fenced || other.org_id.is_some()))
        .map(|other| other.name.clone())
        .collect();

    let overlap_spaces: Vec<String> = if is_org_fenced {
        Vec::new()
    } else {
        space
            .overlap_spaces
            .iter()
            .filter(|other_id| *other_id != &space.id)
            .filter_map(|other_id| {
                let other = all_spaces.iter().find(|s| &s.id == other_id)?;
                other.org_id.is_none().then(|| other.name.clone())
            })
            .collect()
    };

    let mut members = core.workspaces().projects_in_space(&space.id);
    members.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });

    let projects: Vec<ProjectCardView> = members
        .iter()
        .map(|member| card_view_for(core, member))
        .collect();

    let exclude_project = active_project.filter(|p| !p.space_home);
    let preview_for_project = exclude_project.map(|p| p.name.clone());

    let dir_preview = super::chief::format_workspace_directory(core, space, exclude_project);
    let memory_preview = super::memory::space_brief_preview(core, space);
    let chief_preview = match (dir_preview, memory_preview) {
        (Some(dir), Some(mem)) => format!("{dir}\n\n{mem}"),
        (Some(dir), None) => dir,
        (None, Some(mem)) => mem,
        (None, None) => String::new(),
    };
    let preview_tokens = chief_preview.chars().count().div_ceil(4) as u32;

    SpaceContextView {
        space_id: space.id.clone(),
        name: space.name.clone(),
        is_org_fenced,
        org_id: space.org_id.clone(),
        fenced_spaces,
        overlap_spaces,
        projects,
        preview_for_project,
        chief_preview,
        preview_tokens,
    }
}

fn resolve_project(core: &Core, reference: &str) -> Option<ProjectInfo> {
    let trimmed = reference.trim();
    if trimmed.is_empty() {
        return None;
    }
    let projects = core.workspaces().projects();
    if let Some(found) = projects.iter().find(|p| !p.space_home && p.id == trimmed) {
        return Some(found.clone());
    }
    if let Some(found) = projects
        .iter()
        .find(|p| !p.space_home && p.path.to_string_lossy() == trimmed)
    {
        return Some(found.clone());
    }
    let resolved = core.workspaces().project_of(Path::new(trimmed));
    if let Some(found) = projects
        .iter()
        .find(|p| !p.space_home && (p.path.to_string_lossy() == resolved || p.id == resolved))
    {
        return Some(found.clone());
    }
    if let Some(found) = projects
        .iter()
        .find(|p| p.id == trimmed || p.path.to_string_lossy() == trimmed)
    {
        return Some(found.clone());
    }
    let wanted_slug = slug_of(trimmed);
    let mut slug_matches = projects
        .into_iter()
        .filter(|p| !p.space_home && slug_of(&p.name) == wanted_slug);
    let first = slug_matches.next()?;
    if slug_matches.next().is_some() {
        return None;
    }
    Some(first)
}

pub(crate) async fn read_space_context(
    core: &Arc<Core>,
    params: SpaceContextParams,
) -> Result<Option<SpaceContextView>, String> {
    let core = core.clone();
    blocking(move || {
        let active_project = params
            .project
            .as_deref()
            .and_then(|reference| resolve_project(&core, reference));

        let space = if let Some(space_id) = params
            .space_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let Some(space) = core.workspaces().space_info(space_id) else {
                return Err(format!("workspace not found: {space_id}").into());
            };
            space
        } else if let Some(project) = &active_project {
            let space = core.workspaces().space_of_path(&project.path).or_else(|| {
                project
                    .space
                    .as_deref()
                    .and_then(|sid| core.workspaces().space_info(sid))
            });
            let Some(space) = space else {
                return Ok(None);
            };
            space
        } else if let Some(raw_project) = params
            .project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let Some(space) = core.workspaces().space_of_path(Path::new(raw_project)) else {
                return Ok(None);
            };
            space
        } else {
            return Err("spaceId or project is required".into());
        };

        let framed_project = active_project.as_ref().filter(|project| {
            !project.space_home
                && core
                    .workspaces()
                    .space_of_path(&project.path)
                    .is_some_and(|proj_space| proj_space.id == space.id)
        });

        Ok(Some(build_space_context(&core, &space, framed_project)))
    })
    .await
    .map_err(|error| error.to_string())
}

pub(crate) async fn set_project_card(
    core: &Arc<Core>,
    params: SetProjectCardParams,
) -> Result<SetProjectCardResult, String> {
    let core = core.clone();
    blocking(move || {
        let Some(project) = resolve_project(&core, &params.project) else {
            return Err(format!("project not found: {}", params.project).into());
        };
        if project.space_home {
            return Err("cannot set a project card on a workspace home".into());
        }

        core.project_cards()
            .set_override(&project, params.mission, params.owned_names)
            .map_err(super::CoreError::from)?;

        core.changed(What::Read(Topic::Playbook));
        core.changed(What::Read(Topic::Memory));

        let card = card_view_for(&core, &project);

        let space = if let Some(space_id) = params
            .space_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            core.workspaces().space_info(space_id)
        } else {
            core.workspaces().space_of_path(&project.path).or_else(|| {
                project
                    .space
                    .as_deref()
                    .and_then(|sid| core.workspaces().space_info(sid))
            })
        };

        let space_context = space.map(|space| {
            let preview_project = params
                .preview_project
                .as_deref()
                .and_then(|reference| resolve_project(&core, reference))
                .filter(|p| {
                    !p.space_home
                        && core
                            .workspaces()
                            .space_of_path(&p.path)
                            .is_some_and(|proj_space| proj_space.id == space.id)
                });
            build_space_context(&core, &space, preview_project.as_ref())
        });

        Ok(SetProjectCardResult {
            card,
            space_context,
        })
    })
    .await
    .map_err(|error| error.to_string())
}

pub(crate) fn format_directory_line(
    card: &ProjectCard,
    is_self: bool,
    overlap_space: Option<&str>,
) -> String {
    let name = crate::text::one_line(&card.name);
    let mut line = if is_self {
        format!("- {name} (this project)")
    } else {
        format!("- {name} (chief:{})", card.slug)
    };
    if let Some(space_name) = overlap_space {
        line.push_str(&format!(" [{}]", crate::text::one_line(space_name)));
    }
    if !card.owns.is_empty() {
        line.push_str(" | owns: ");
        line.push_str(&card.owns.join(", "));
    }
    if !card.mission.is_empty() {
        line.push_str(" | ");
        line.push_str(&card.mission);
    }
    crate::text::clipped(&line, MAX_LINE_CHARS)
}

pub(crate) fn extract_card(
    path: &Path,
    name: &str,
    repo_slug: Option<&str>,
    signals: &CardMemorySignals,
    manual_override: Option<&CardOverride>,
) -> ProjectCard {
    let slug = slug_of(name);
    let mut owns: Vec<String> = Vec::new();
    let mut owned_item_sources: Vec<String> = Vec::new();
    let mut owned_sources: Vec<String> = Vec::new();
    let mut seen_owns: HashSet<String> = HashSet::new();
    let mut seen_sources: HashSet<String> = HashSet::new();
    let mut push_own = |raw: &str, source: &str| {
        let cleaned = crate::text::one_line(raw).trim_matches(',').to_owned();
        if cleaned.is_empty() || owns.len() >= MAX_OWNS {
            return;
        }
        let key = cleaned.to_ascii_lowercase();
        if seen_owns.insert(key) {
            owns.push(cleaned);
            owned_item_sources.push(source.to_owned());
            if seen_sources.insert(source.to_owned()) {
                owned_sources.push(source.to_owned());
            }
        }
    };

    let mem_override = parse_memory_overrides(name, &slug, signals);

    // 1. Hosting / framework configs for custom domains.
    let mut config_domains: Vec<(String, &'static str)> = Vec::new();
    for rel in CONFIG_FILES {
        let full = path.join(rel);
        let Some(text) = read_capped(&full) else {
            continue;
        };
        let mut found = Vec::new();
        if *rel == "CNAME" {
            for line in text.lines() {
                if let Some(host) = normalize_custom_domain(line.trim()) {
                    found.push(host);
                }
            }
        } else {
            extract_domains_from_text(&text, &mut found);
        }
        for host in found {
            config_domains.push((host, *rel));
        }
    }

    // 2. Package manifests for homepage, package name, and description.
    let manifest = extract_manifests(path);

    // 3. Memory domain enrichment (project pinned knowledge/decisions + space facts naming this project).
    let mut memory_domains = Vec::new();
    for text in signals
        .project_texts
        .iter()
        .chain(signals.project_decisions.iter())
    {
        extract_domains_from_text(text, &mut memory_domains);
    }
    for text in &signals.space_texts {
        if mentions_project(text, name, &slug) {
            extract_domains_from_text(text, &mut memory_domains);
        }
    }

    // Assemble `owns` honoring priority: manual file override > explicit memory override > auto-extracted.
    let owned_pinned;
    if let Some(override_owns) = manual_override.and_then(|ov| ov.owns.as_ref()) {
        owned_pinned = true;
        for item in override_owns {
            push_own(item, SOURCE_PINNED);
        }
        if owned_sources.is_empty() {
            owned_sources.push(SOURCE_PINNED.to_owned());
        }
    } else if let Some(override_owns) = mem_override.replace_owns {
        owned_pinned = false;
        for item in override_owns {
            push_own(&item, SOURCE_MEMORY);
        }
    } else {
        owned_pinned = false;
        for item in mem_override.extra_owns {
            push_own(&item, SOURCE_MEMORY);
        }
        for (domain, source) in config_domains {
            push_own(&domain, source);
        }
        for (domain, source) in manifest.homepages {
            push_own(&domain, source);
        }
        for domain in memory_domains {
            push_own(&domain, SOURCE_MEMORY);
        }
        if let Some(repo) = repo_slug {
            push_own(repo, SOURCE_GIT_REMOTE);
        }
        for (pkg, source) in manifest.packages {
            if !pkg.eq_ignore_ascii_case(name) && !pkg.eq_ignore_ascii_case(&slug) {
                push_own(&pkg, source);
            }
        }
    }

    // Assemble 1-line `mission`: manual override > memory override > manifest > README > AGENTS.
    let manual_mission = manual_override
        .and_then(|ov| ov.mission.as_deref())
        .map(crate::text::one_line)
        .filter(|m| !m.is_empty());
    let mem_mission = mem_override
        .mission
        .as_deref()
        .map(crate::text::one_line)
        .filter(|m| !m.is_empty());

    let (raw_mission, mission_source, mission_pinned) = if let Some(m) = manual_mission {
        (m, SOURCE_PINNED, true)
    } else if let Some(m) = mem_mission {
        (m, SOURCE_MEMORY, false)
    } else if let Some((m, source)) = manifest.description {
        (m, source, false)
    } else if let Some(m) = extract_readme_summary(path) {
        (m, "README.md", false)
    } else if let Some(m) = extract_agents_summary(path) {
        (m, "AGENTS.md", false)
    } else {
        (String::new(), SOURCE_NONE_FOUND, false)
    };
    let mission = crate::text::clipped(&crate::text::one_line(&raw_mission), MAX_MISSION_CHARS);

    ProjectCard {
        name: name.to_owned(),
        slug,
        owns,
        owned_sources,
        owned_item_sources,
        owned_pinned,
        mission,
        mission_source: mission_source.to_owned(),
        mission_pinned,
    }
}

#[derive(Default)]
struct MemoryOverride {
    replace_owns: Option<Vec<String>>,
    extra_owns: Vec<String>,
    mission: Option<String>,
}

fn parse_memory_overrides(name: &str, slug: &str, signals: &CardMemorySignals) -> MemoryOverride {
    let mut out = MemoryOverride::default();
    for text in &signals.project_texts {
        parse_override_line(text, true, name, slug, &mut out);
    }
    for text in &signals.space_texts {
        parse_override_line(text, false, name, slug, &mut out);
    }
    out
}

fn parse_override_line(
    raw: &str,
    is_project_scope: bool,
    name: &str,
    slug: &str,
    out: &mut MemoryOverride,
) {
    let line = crate::text::one_line(raw);
    let lower = line.to_ascii_lowercase();

    // Explicit `project-card:` / `card:` directive (in project scope) or `project-card <slug>:` (in space scope).
    if let Some(rest) = strip_prefix_ci(&line, "project-card").or_else(|| {
        is_project_scope
            .then(|| strip_prefix_ci(&line, "card"))
            .flatten()
    }) {
        let rest = rest.trim_start();
        let body = if let Some(after_colon) = rest.strip_prefix(':') {
            is_project_scope.then_some(after_colon.trim())
        } else if let Some((target, after_colon)) = rest.split_once(':') {
            let target = target.trim().trim_start_matches("chief:");
            let matches = target.eq_ignore_ascii_case(name)
                || target.eq_ignore_ascii_case(slug)
                || slug_of(target) == slug;
            matches.then_some(after_colon.trim())
        } else {
            None
        };
        if let Some(body) = body {
            for part in body.split('|').map(str::trim) {
                if let Some(items) = strip_prefix_ci(part, "owns:") {
                    let parsed = split_owns(items);
                    if !parsed.is_empty() && out.replace_owns.is_none() {
                        out.replace_owns = Some(parsed);
                    }
                } else if let Some(mission) =
                    strip_prefix_ci(part, "mission:").or_else(|| strip_prefix_ci(part, "summary:"))
                {
                    let mission = mission.trim();
                    if !mission.is_empty() && out.mission.is_none() {
                        out.mission = Some(mission.to_owned());
                    }
                }
            }
            return;
        }
    }

    if is_project_scope {
        if let Some(items) = strip_prefix_ci(&line, "owns:") {
            out.extra_owns.extend(split_owns(items));
            return;
        }
        if let Some(mission) = strip_prefix_ci(&line, "mission:") {
            let mission = mission.trim();
            if !mission.is_empty() && out.mission.is_none() {
                out.mission = Some(mission.to_owned());
            }
            return;
        }
    }

    // Space-level shorthand: `<project> owns: a.com, b.com` or `<project> mission: ...`
    for prefix in [name, slug, &format!("chief:{slug}")] {
        let p_lower = prefix.to_ascii_lowercase();
        if let Some(after) = lower.strip_prefix(&p_lower) {
            let orig_after = line.get(prefix.len()..).unwrap_or_default().trim_start();
            if after.starts_with(char::is_whitespace) || after.starts_with(':') {
                let orig_after = orig_after.trim_start_matches(':').trim_start();
                if let Some(items) = strip_prefix_ci(orig_after, "owns:") {
                    out.extra_owns.extend(split_owns(items));
                    return;
                }
                if let Some(mission) = strip_prefix_ci(orig_after, "mission:") {
                    let mission = mission.trim();
                    if !mission.is_empty() && out.mission.is_none() {
                        out.mission = Some(mission.to_owned());
                    }
                    return;
                }
            }
        }
    }
}

fn split_owns(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(|item| item.trim().trim_matches(['`', '"', '\'']))
        .filter(|item| !item.is_empty())
        .map(|item| normalize_custom_domain(item).unwrap_or_else(|| item.to_owned()))
        .collect()
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| text.get(prefix.len()..).unwrap_or_default())
}

fn mentions_project(text: &str, name: &str, slug: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    for needle in [name.to_ascii_lowercase(), slug.to_owned()] {
        if needle.len() < 2 {
            continue;
        }
        let found = lower.match_indices(&needle).any(|(at, _)| {
            let before = lower.get(..at).and_then(|s| s.chars().next_back());
            let after = lower
                .get(at + needle.len()..)
                .and_then(|s| s.chars().next());
            let is_word = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
            !before.is_some_and(is_word) && !after.is_some_and(is_word)
        });
        if found {
            return true;
        }
    }
    false
}

#[derive(Default)]
struct ManifestInfo {
    packages: Vec<(String, &'static str)>,
    homepages: Vec<(String, &'static str)>,
    description: Option<(String, &'static str)>,
}

fn extract_manifests(path: &Path) -> ManifestInfo {
    let mut info = ManifestInfo::default();

    if let Some(raw) = read_capped(&path.join("package.json")) {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(name) = json.get("name").and_then(serde_json::Value::as_str) {
                let name = name.trim();
                if !name.is_empty() && !is_generic_package_name(name) {
                    info.packages.push((name.to_owned(), "package.json"));
                }
            }
            if let Some(homepage) = json.get("homepage").and_then(serde_json::Value::as_str) {
                let mut found = Vec::new();
                extract_domains_from_text(homepage, &mut found);
                for domain in found {
                    info.homepages.push((domain, "package.json"));
                }
            }
            if let Some(desc) = json.get("description").and_then(serde_json::Value::as_str) {
                let desc = desc.trim();
                if !desc.is_empty() {
                    info.description = Some((desc.to_owned(), "package.json"));
                }
            }
        }
    }

    if let Some(raw) = read_capped(&path.join("Cargo.toml")) {
        let fields = parse_toml_sections(&raw, &["package", "workspace.package"]);
        if let Some(name) = fields.get("name") {
            if !name.is_empty() && !is_generic_package_name(name) {
                info.packages.push((name.clone(), "Cargo.toml"));
            }
        }
        if let Some(homepage) = fields.get("homepage") {
            let mut found = Vec::new();
            extract_domains_from_text(homepage, &mut found);
            for domain in found {
                info.homepages.push((domain, "Cargo.toml"));
            }
        }
        if info.description.is_none() {
            if let Some(desc) = fields.get("description").filter(|d| !d.is_empty()) {
                info.description = Some((desc.clone(), "Cargo.toml"));
            }
        }
    }

    if let Some(raw) = read_capped(&path.join("pyproject.toml")) {
        let fields = parse_toml_sections(&raw, &["project", "tool.poetry"]);
        if let Some(name) = fields.get("name") {
            if !name.is_empty() && !is_generic_package_name(name) {
                info.packages.push((name.clone(), "pyproject.toml"));
            }
        }
        if let Some(homepage) = fields.get("homepage") {
            let mut found = Vec::new();
            extract_domains_from_text(homepage, &mut found);
            for domain in found {
                info.homepages.push((domain, "pyproject.toml"));
            }
        }
        if info.description.is_none() {
            if let Some(desc) = fields.get("description").filter(|d| !d.is_empty()) {
                info.description = Some((desc.clone(), "pyproject.toml"));
            }
        }
    }

    info
}

fn is_generic_package_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "app" | "web" | "client" | "server" | "frontend" | "backend" | "site" | "my-app" | "root"
    )
}

fn parse_toml_sections(raw: &str, wanted_sections: &[&str]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut current = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(section) = trimmed
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .filter(|s| !s.starts_with('['))
        {
            current = section.trim().to_owned();
            continue;
        }
        if !wanted_sections.iter().any(|wanted| *wanted == current) {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !matches!(key, "name" | "homepage" | "description") {
            continue;
        }
        let value = value.trim();
        if let Some(quoted) = unquote_toml_string(value) {
            out.entry(key.to_owned()).or_insert(quoted);
        }
    }
    out
}

fn unquote_toml_string(raw: &str) -> Option<String> {
    let mut chars = raw.chars();
    let quote = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for ch in chars {
        if escaped {
            out.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote == '"' {
            escaped = true;
            continue;
        }
        if ch == quote {
            return Some(out);
        }
        out.push(ch);
    }
    None
}

fn extract_readme_summary(path: &Path) -> Option<String> {
    let raw = read_capped(&path.join("README.md"))?;
    first_summary_line(&raw, false)
}

fn extract_agents_summary(path: &Path) -> Option<String> {
    let raw = read_capped(&path.join("AGENTS.md"))?;
    first_summary_line(&raw, true)
}

fn first_summary_line(raw: &str, skip_agent_boilerplate: bool) -> Option<String> {
    let mut in_code_fence = false;
    let mut in_frontmatter = false;
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if idx == 0 && trimmed == "---" {
            in_frontmatter = true;
            continue;
        }
        if in_frontmatter {
            if trimmed == "---" {
                in_frontmatter = false;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            in_code_fence = !in_code_fence;
            continue;
        }
        if in_code_fence
            || trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("![")
            || trimmed.starts_with("[![")
            || trimmed.starts_with('<')
            || trimmed.starts_with("<!--")
            || trimmed.starts_with("---")
            || trimmed.starts_with("===")
            || trimmed.starts_with('|')
        {
            continue;
        }
        let cleaned = strip_markdown_inline(trimmed);
        let lower = cleaned.to_ascii_lowercase();
        if cleaned.len() < 8
            || lower.starts_with("this is a [next.js]")
            || lower.starts_with("this is a next.js project bootstrapped")
            || lower.starts_with("getting started")
            || lower.starts_with("table of contents")
        {
            continue;
        }
        if skip_agent_boilerplate
            && (lower.starts_with("you are the owner")
                || lower.starts_with("you are an ")
                || lower.starts_with("work directly on ")
                || lower.starts_with("repository instructions"))
        {
            continue;
        }
        let first_sentence = cleaned
            .split_once(". ")
            .map(|(head, _)| head)
            .unwrap_or(&cleaned)
            .trim_end_matches('.')
            .trim();
        if first_sentence.len() >= 8 {
            return Some(first_sentence.to_owned());
        }
    }
    None
}

fn strip_markdown_inline(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while let Some(&ch) = chars.get(i) {
        if ch == '[' {
            if let Some(after_open) = chars.get(i + 1..) {
                if let Some(close_bracket) = after_open.iter().position(|c| *c == ']') {
                    let label_end = i + 1 + close_bracket;
                    if chars.get(label_end + 1) == Some(&'(') {
                        if let Some(after_paren) = chars.get(label_end + 2..) {
                            if let Some(close_paren) = after_paren.iter().position(|c| *c == ')') {
                                if let Some(label) = chars.get(i + 1..label_end) {
                                    for c in label {
                                        out.push(*c);
                                    }
                                }
                                i = label_end + 2 + close_paren + 1;
                                continue;
                            }
                        }
                    }
                }
            }
        }
        if !matches!(ch, '*' | '`') {
            out.push(ch);
        }
        i += 1;
    }
    out.trim().to_owned()
}

pub(crate) fn extract_domains_from_text(text: &str, out: &mut Vec<String>) {
    // 1. Scan explicit http(s):// URLs first.
    for scheme in ["https://", "http://"] {
        for (idx, _) in text.match_indices(scheme) {
            let Some(tail) = text.get(idx + scheme.len()..) else {
                continue;
            };
            let end = tail
                .find(|ch: char| {
                    ch.is_whitespace()
                        || matches!(
                            ch,
                            '/' | '?'
                                | '#'
                                | ':'
                                | '"'
                                | '\''
                                | '`'
                                | '<'
                                | '>'
                                | '('
                                | ')'
                                | '['
                                | ']'
                                | '{'
                                | '}'
                                | ','
                                | ';'
                        )
                })
                .unwrap_or(tail.len());
            if let Some(raw_host) = tail.get(..end) {
                if let Some(host) = normalize_custom_domain(raw_host) {
                    out.push(host);
                }
            }
        }
    }

    // 2. Scan domain-like tokens (handles quoted domains in JS/TS/JSON/TOML configs and prose).
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if is_domain_char(b) {
            let start = i;
            while let Some(&next) = bytes.get(i) {
                if is_domain_char(next) || next == b'.' {
                    i += 1;
                } else {
                    break;
                }
            }
            // Skip email addresses (`user@domain.com`) and URL paths (`foo/bar.com`).
            let prev = start.checked_sub(1).and_then(|p| bytes.get(p).copied());
            if matches!(prev, Some(b'@' | b'/' | b'\\')) {
                continue;
            }
            if let Some(token) = text.get(start..i).filter(|t| t.contains('.')) {
                if let Some(host) = normalize_custom_domain(token) {
                    out.push(host);
                }
            }
        } else {
            i += 1;
        }
    }
}

fn is_domain_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-'
}

fn normalize_custom_domain(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_matches(|ch: char| matches!(ch, '"' | '\'' | '`' | '.' | ',' | ';' | '(' | ')' | '*'))
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = trimmed
        .split(['/', '?', '#', ':'])
        .next()
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    if host.len() < 4 || host.len() > 120 || !host.contains('.') || host.contains("..") {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.len() > 5 {
        return None;
    }
    for label in &labels {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return None;
        }
    }
    let tld = *labels.last()?;
    if !is_known_web_tld(tld) {
        return None;
    }
    // Reject purely numeric hosts or version-like strings.
    if labels
        .iter()
        .all(|label| label.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    if is_blocklisted_host(&host) {
        return None;
    }
    Some(host)
}

fn is_known_web_tld(tld: &str) -> bool {
    matches!(
        tld,
        "com"
            | "org"
            | "net"
            | "io"
            | "dev"
            | "app"
            | "ai"
            | "co"
            | "xyz"
            | "me"
            | "gg"
            | "fm"
            | "tv"
            | "so"
            | "cc"
            | "in"
            | "uk"
            | "de"
            | "fr"
            | "jp"
            | "au"
            | "ca"
            | "eu"
            | "us"
            | "cloud"
            | "site"
            | "tech"
            | "tools"
            | "design"
            | "studio"
            | "page"
            | "run"
            | "link"
            | "blog"
            | "pro"
            | "info"
            | "edu"
            | "gov"
            | "nl"
            | "ch"
            | "se"
            | "no"
            | "fi"
            | "es"
            | "it"
            | "br"
            | "sg"
            | "kr"
            | "tw"
            | "hk"
            | "nz"
            | "ae"
            | "il"
            | "pl"
            | "cz"
            | "at"
            | "be"
            | "dk"
            | "ie"
            | "pt"
            | "ly"
            | "im"
            | "vc"
            | "la"
            | "fyi"
            | "lol"
            | "one"
            | "art"
            | "ink"
            | "live"
            | "world"
            | "space"
            | "zone"
            | "works"
            | "systems"
            | "digital"
            | "network"
            | "software"
            | "solutions"
            | "academy"
            | "agency"
            | "ventures"
            | "labs"
            | "shop"
            | "store"
            | "pub"
            | "build"
    )
}

fn is_blocklisted_host(host: &str) -> bool {
    const EXACT_OR_SUFFIX: &[&str] = &[
        "localhost",
        "example.com",
        "example.org",
        "example.net",
        "yourdomain.com",
        "yoursite.com",
        "mydomain.com",
        "domain.com",
        "acme.com",
        "test.com",
        "github.com",
        "githubusercontent.com",
        "gitlab.com",
        "bitbucket.org",
        "npmjs.org",
        "npmjs.com",
        "crates.io",
        "pypi.org",
        "unpkg.com",
        "jsdelivr.net",
        "cloudflare.com",
        "cloudflareinsights.com",
        "vercel.com",
        "vercel.app",
        "netlify.app",
        "netlify.com",
        "fly.dev",
        "fly.io",
        "heroku.com",
        "herokuapp.com",
        "amazonaws.com",
        "googleapis.com",
        "gstatic.com",
        "google.com",
        "googletagmanager.com",
        "google-analytics.com",
        "unsplash.com",
        "pexels.com",
        "cloudinary.com",
        "imgur.com",
        "gravatar.com",
        "twimg.com",
        "twitter.com",
        "x.com",
        "linkedin.com",
        "instagram.com",
        "facebook.com",
        "youtube.com",
        "discord.com",
        "discord.gg",
        "reddit.com",
        "medium.com",
        "substack.com",
        "notion.so",
        "figma.com",
        "stripe.com",
        "sentry.io",
        "posthog.com",
        "schema.org",
        "w3.org",
        "json-schema.org",
        "spdx.org",
        "opensource.org",
        "creativecommons.org",
        "nextjs.org",
        "reactjs.org",
        "react.dev",
        "astro.build",
        "vitejs.dev",
        "tailwindcss.com",
        "typescriptlang.org",
        "mozilla.org",
        "apple.com",
        "microsoft.com",
        "openai.com",
        "anthropic.com",
        "wikipedia.org",
        "shields.io",
        "badgen.net",
        "codecov.io",
        "coveralls.io",
    ];
    EXACT_OR_SUFFIX
        .iter()
        .any(|blocked| host == *blocked || host.ends_with(&format!(".{blocked}")))
}

fn tracked_mtimes(root: &Path) -> Vec<Mtime> {
    CONFIG_FILES
        .iter()
        .chain(MANIFEST_FILES.iter())
        .chain(DOC_FILES.iter())
        .map(|rel| file_mtime(&root.join(rel)))
        .collect()
}

fn file_mtime(path: &Path) -> Mtime {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    Some((dur.as_secs(), dur.subsec_nanos()))
}

fn read_capped(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_FILE_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_react_portfolio_domains_from_next_config_and_metadata() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            r#"{"name":"react-portfolio","private":true}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("README.md"),
            "# react-portfolio\n\nThis is a [Next.js](https://nextjs.org) project bootstrapped with create-next-app.\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("next.config.mjs"),
            r#"export default {
  images: {
    remotePatterns: [
      { protocol: 'https', hostname: 'images.unsplash.com' },
      { protocol: 'https', hostname: 'cdn.nodelike.com' },
    ],
  },
  async redirects() {
    return [
      {
        source: '/:path*',
        has: [{ type: 'host', value: 'kishorely.com' }],
        destination: 'https://nodelike.com/:path*',
        permanent: true,
      },
    ];
  },
};"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("src/lib")).unwrap();
        std::fs::write(
            dir.path().join("src/lib/metadata.js"),
            r#"export const SITE_URL = 'https://www.nodelike.com';
export const ALT_URL = 'https://kishorely.com';
export const metadata = {
  metadataBase: new URL(SITE_URL),
  openGraph: { url: 'https://nodelike.com', images: ['https://res.cloudinary.com/demo/image.png'] },
};"#,
        )
        .unwrap();

        let card = extract_card(
            dir.path(),
            "react-portfolio",
            Some("github.com/nodelike/react-portfolio"),
            &CardMemorySignals::default(),
            None,
        );
        assert_eq!(card.slug, "react-portfolio");
        assert!(
            card.owns.contains(&"nodelike.com".to_owned()),
            "missing nodelike.com: {:?}",
            card.owns
        );
        assert!(
            card.owns.contains(&"kishorely.com".to_owned()),
            "missing kishorely.com: {:?}",
            card.owns
        );
        assert!(
            !card
                .owns
                .iter()
                .any(|d| d.contains("unsplash") || d.contains("cloudinary")),
            "CDN hosts must be excluded: {:?}",
            card.owns
        );
    }

    #[test]
    fn extracts_cname_vercel_cargo_and_memory_overrides() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("CNAME"), "docs.sikemux.com\n").unwrap();
        std::fs::write(
            dir.path().join("vercel.json"),
            r#"{"redirects":[{"source":"/","destination":"https://sikemux.com"}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"sikemux-core\"\ndescription = \"Multi-agent engineering workbench\"\n",
        )
        .unwrap();

        let auto = extract_card(
            dir.path(),
            "sikemux",
            Some("github.com/nodelike/sikemux"),
            &CardMemorySignals::default(),
            None,
        );
        assert!(auto.owns.contains(&"docs.sikemux.com".to_owned()));
        assert!(auto.owns.contains(&"sikemux.com".to_owned()));
        assert_eq!(auto.mission, "Multi-agent engineering workbench");

        // Space memory override enriches or overrides cleanly.
        let space_signals = CardMemorySignals {
            space_texts: vec![
                "project-card sikemux: owns: sikemux.com, docs.sikemux.com | mission: Agent workbench"
                    .to_owned(),
            ],
            ..CardMemorySignals::default()
        };
        let from_mem = extract_card(
            dir.path(),
            "sikemux",
            Some("github.com/nodelike/sikemux"),
            &space_signals,
            None,
        );
        assert_eq!(
            from_mem.owns,
            vec!["sikemux.com".to_owned(), "docs.sikemux.com".to_owned()]
        );
        assert_eq!(from_mem.mission, "Agent workbench");

        // Explicit manual file override takes top priority.
        let manual = CardOverride {
            owns: Some(vec!["custom.sikemux.dev".to_owned()]),
            mission: Some("Manual mission override".to_owned()),
        };
        let overridden = extract_card(
            dir.path(),
            "sikemux",
            Some("github.com/nodelike/sikemux"),
            &space_signals,
            Some(&manual),
        );
        assert_eq!(overridden.owns, vec!["custom.sikemux.dev".to_owned()]);
        assert_eq!(overridden.mission, "Manual mission override");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn extracts_package_homepage_pyproject_and_invalidates_lazily() {
        use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
        use crate::server::ServerCore;

        let data = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(data.path())).unwrap();
        std::fs::write(
            repo.path().join("package.json"),
            r#"{"name":"@nodelike/bench","homepage":"https://bench.nodelike.com","description":"Local inference benchmarks"}"#,
        )
        .unwrap();
        std::fs::write(
            repo.path().join("pyproject.toml"),
            "[project]\nname = \"quantcliff\"\nhomepage = \"https://quantcliff.ai\"\n",
        )
        .unwrap();

        let project = add_project(&core, AddProjectParams::at(repo.path().to_owned()))
            .await
            .unwrap();
        let first = card_for(&core, &project);
        assert!(first.owns.contains(&"bench.nodelike.com".to_owned()));
        assert!(first.owns.contains(&"quantcliff.ai".to_owned()));
        assert_eq!(first.mission, "Local inference benchmarks");

        // Writing a manual override file lazily invalidates on mtime without polling.
        std::fs::write(
            data.path().join(OVERRIDES_FILE),
            serde_json::to_string(&SavedOverrides {
                overrides: HashMap::from([(
                    project.path.to_string_lossy().into_owned(),
                    CardOverride {
                        owns: Some(vec!["override.nodelike.com".to_owned()]),
                        mission: Some("Pinned lab mission".to_owned()),
                    },
                )]),
            })
            .unwrap(),
        )
        .unwrap();
        let updated = card_for(&core, &project);
        assert_eq!(updated.owns, vec!["override.nodelike.com".to_owned()]);
        assert_eq!(updated.mission, "Pinned lab mission");
        assert!(updated.owned_pinned);
        assert_eq!(updated.owned_sources, vec!["pinned".to_owned()]);
        assert!(updated.mission_pinned);
        assert_eq!(updated.mission_source, "pinned");
    }

    #[test]
    fn tracks_per_signal_provenance_for_configs_manifests_docs_git_memory_and_none() {
        // 1. next.config.mjs + git remote + README.md
        let portfolio = tempfile::tempdir().unwrap();
        std::fs::write(
            portfolio.path().join("next.config.mjs"),
            r#"export default {
  async redirects() {
    return [{ has: [{ type: 'host', value: 'kishorely.com' }], destination: 'https://nodelike.com/' }];
  },
};"#,
        )
        .unwrap();
        std::fs::write(
            portfolio.path().join("README.md"),
            "# react-portfolio\n\nA modern, clean portfolio website built with Next.js 15.\n",
        )
        .unwrap();
        let card = extract_card(
            portfolio.path(),
            "react-portfolio",
            Some("github.com/nodelike/react-portfolio"),
            &CardMemorySignals::default(),
            None,
        );
        assert_eq!(card.mission_source, "README.md");
        assert!(!card.mission_pinned);
        assert!(!card.owned_pinned);
        assert_eq!(
            card.owns,
            vec![
                "nodelike.com".to_owned(),
                "kishorely.com".to_owned(),
                "github.com/nodelike/react-portfolio".to_owned(),
            ]
        );
        assert_eq!(
            card.owned_sources,
            vec!["next.config.mjs".to_owned(), "git remote".to_owned()]
        );
        assert_eq!(
            card.owned_item_sources,
            vec![
                "next.config.mjs".to_owned(),
                "next.config.mjs".to_owned(),
                "git remote".to_owned(),
            ]
        );

        // 2. No mission found, git remote only
        let gotrade = tempfile::tempdir().unwrap();
        let bare = extract_card(
            gotrade.path(),
            "gotrade",
            Some("github.com/nodelike/gotrade"),
            &CardMemorySignals::default(),
            None,
        );
        assert_eq!(bare.mission, "");
        assert_eq!(bare.mission_source, "none found");
        assert!(!bare.mission_pinned);
        assert_eq!(bare.owns, vec!["github.com/nodelike/gotrade".to_owned()]);
        assert_eq!(bare.owned_sources, vec!["git remote".to_owned()]);
        assert_eq!(bare.owned_item_sources, vec!["git remote".to_owned()]);

        // 3. Cargo.toml mission + memory domain enrichment + git remote
        let sikemux = tempfile::tempdir().unwrap();
        std::fs::write(
            sikemux.path().join("Cargo.toml"),
            "[package]\nname = \"sikemux\"\ndescription = \"Multi-agent workbench\"\n",
        )
        .unwrap();
        let signals = CardMemorySignals {
            space_texts: vec!["sikemux owns sikemux.com and docs.sikemux.com".to_owned()],
            ..CardMemorySignals::default()
        };
        let from_cargo_and_mem = extract_card(
            sikemux.path(),
            "sikemux",
            Some("github.com/nodelike/sikemux"),
            &signals,
            None,
        );
        assert_eq!(from_cargo_and_mem.mission, "Multi-agent workbench");
        assert_eq!(from_cargo_and_mem.mission_source, "Cargo.toml");
        assert!(!from_cargo_and_mem.mission_pinned);
        assert_eq!(
            from_cargo_and_mem.owned_sources,
            vec!["memory".to_owned(), "git remote".to_owned()]
        );
        assert_eq!(
            from_cargo_and_mem.owned_item_sources,
            vec![
                "memory".to_owned(),
                "memory".to_owned(),
                "git remote".to_owned(),
            ]
        );

        // 4. package.json mission beats README.md
        let pkg = tempfile::tempdir().unwrap();
        std::fs::write(
            pkg.path().join("package.json"),
            r#"{"name":"@nodelike/sdk","description":"Client SDK for Sikemux"}"#,
        )
        .unwrap();
        std::fs::write(
            pkg.path().join("README.md"),
            "# sdk\n\nFallback readme description.\n",
        )
        .unwrap();
        let from_pkg = extract_card(pkg.path(), "sdk", None, &CardMemorySignals::default(), None);
        assert_eq!(from_pkg.mission, "Client SDK for Sikemux");
        assert_eq!(from_pkg.mission_source, "package.json");
        assert_eq!(from_pkg.owns, vec!["@nodelike/sdk".to_owned()]);
        assert_eq!(from_pkg.owned_sources, vec!["package.json".to_owned()]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn space_context_overrides_pinning_org_fence_and_live_chief_preview() {
        use crate::server::access::Peer;
        use crate::server::memory::{person_add, rekey};
        use crate::server::workspace::{
            add_project, set_spaces, update_project, AddProjectParams, AddProjectParamsExt,
            SpacesParams, UpdateProjectParams,
        };
        use crate::server::ServerCore;
        use sikemux_calls::memory::{MemoryAddParams, NewMemory};
        use sikemux_view::memory::Store;
        use sikemux_view::workspace::SpaceInfo;

        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(Default::default(), Some(data.path())).unwrap());

        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: "space-personal".into(),
                        name: "Personal".into(),
                        icon: "home".into(),
                        browser_profile: None,
                        org_id: None,
                        chief: None,
                        // Even if a fenced org space is listed in overlap_spaces, it must be ignored.
                        overlap_spaces: vec!["space-swishx".into()],
                    },
                    SpaceInfo {
                        id: "space-swishx".into(),
                        name: "SwishX".into(),
                        icon: "briefcase".into(),
                        browser_profile: None,
                        org_id: Some("org-swishx".into()),
                        chief: None,
                        overlap_spaces: vec!["space-personal".into()],
                    },
                ],
            },
        )
        .unwrap();

        let make_proj = |name: &str| {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };

        let sikemux_dir = make_proj("sikemux");
        let benchnode_dir = make_proj("benchnode");
        std::fs::write(
            benchnode_dir.join("README.md"),
            "# benchnode\n\nOpen local-AI inference lab and workbench.\n",
        )
        .unwrap();
        let portfolio_dir = make_proj("react-portfolio");
        std::fs::write(
            portfolio_dir.join("next.config.mjs"),
            "export default { async redirects() { return [{ destination: 'https://nodelike.com', has: [{ type: 'host', value: 'kishorely.com' }] }]; } };",
        )
        .unwrap();
        let swishx_dir = make_proj("swishx-secret-api");
        std::fs::write(swishx_dir.join("CNAME"), "secret.swishx.internal.com\n").unwrap();
        std::fs::write(
            swishx_dir.join("README.md"),
            "# swishx-secret-api\n\nConfidential org backend.\n",
        )
        .unwrap();

        let sikemux = add_project(&core, AddProjectParams::at(sikemux_dir.clone()))
            .await
            .unwrap();
        let benchnode = add_project(&core, AddProjectParams::at(benchnode_dir.clone()))
            .await
            .unwrap();
        let portfolio = add_project(&core, AddProjectParams::at(portfolio_dir.clone()))
            .await
            .unwrap();
        let swishx = add_project(&core, AddProjectParams::at(swishx_dir.clone()))
            .await
            .unwrap();

        for (proj, space_id) in [
            (&sikemux, "space-personal"),
            (&benchnode, "space-personal"),
            (&portfolio, "space-personal"),
            (&swishx, "space-swishx"),
        ] {
            update_project(
                &core,
                UpdateProjectParams::space(proj.id.clone(), Some(space_id.into())),
            )
            .unwrap();
        }
        rekey(&core, &[]);

        core.workspaces()
            .set_chief(&sikemux.id, "chief-sikemux", 1)
            .unwrap();

        // Add Personal space memory and SwishX org space memory.
        person_add(
            &core,
            Peer::App,
            MemoryAddParams {
                project: sikemux.path.to_string_lossy().into_owned(),
                entry: NewMemory::Rule {
                    text: "Ask before buying a domain.".into(),
                    goal: None,
                    sensitive: false,
                    store: Store::Space,
                    pinned: false,
                    supersedes: None,
                },
            },
        )
        .await
        .unwrap();
        person_add(
            &core,
            Peer::App,
            MemoryAddParams {
                project: sikemux.path.to_string_lossy().into_owned(),
                entry: NewMemory::Knowledge {
                    text: "nodelike.com belongs to react-portfolio.".into(),
                    about: Vec::new(),
                    sensitive: false,
                    check: None,
                    store: Store::Space,
                    pinned: true,
                    supersedes: None,
                },
            },
        )
        .await
        .unwrap();
        person_add(
            &core,
            Peer::App,
            MemoryAddParams {
                project: swishx.path.to_string_lossy().into_owned(),
                entry: NewMemory::Knowledge {
                    text: "SwishX internal production secret policy.".into(),
                    about: Vec::new(),
                    sensitive: false,
                    check: None,
                    store: Store::Space,
                    pinned: true,
                    supersedes: None,
                },
            },
        )
        .await
        .unwrap();

        // Read Personal space context framed for sikemux's @Chief.
        let ctx = read_space_context(
            &core,
            SpaceContextParams {
                space_id: None,
                project: Some(sikemux.path.to_string_lossy().into_owned()),
            },
        )
        .await
        .unwrap()
        .expect("sikemux belongs to Personal space");

        assert_eq!(ctx.space_id, "space-personal");
        assert_eq!(ctx.name, "Personal");
        assert!(!ctx.is_org_fenced);
        assert_eq!(ctx.fenced_spaces, vec!["SwishX".to_owned()]);
        assert!(ctx.overlap_spaces.is_empty());
        assert_eq!(ctx.preview_for_project.as_deref(), Some("sikemux"));
        assert_eq!(
            ctx.projects
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            vec!["benchnode", "react-portfolio", "sikemux"]
        );

        let bench_card = ctx.projects.iter().find(|p| p.name == "benchnode").unwrap();
        assert_eq!(
            bench_card.mission,
            "Open local-AI inference lab and workbench"
        );
        assert_eq!(bench_card.mission_source, "README.md");
        assert!(!bench_card.mission_pinned);

        let portfolio_card = ctx
            .projects
            .iter()
            .find(|p| p.name == "react-portfolio")
            .unwrap();
        assert!(portfolio_card
            .owned_names
            .contains(&"nodelike.com".to_owned()));
        assert!(portfolio_card
            .owned_names
            .contains(&"kishorely.com".to_owned()));
        assert_eq!(
            portfolio_card.owned_sources,
            vec!["next.config.mjs".to_owned()]
        );

        // Verify chief_preview contains exact workspace_directory_untold text + Space (Personal): block,
        // omits sikemux itself, and excludes all fenced SwishX details.
        let untold = super::super::chief::workspace_directory_untold(&core, "chief-sikemux")
            .expect("first chief turn receives workspace directory");
        assert!(ctx.chief_preview.starts_with(&untold.text));
        assert!(ctx.chief_preview.contains("Space (Personal):"));
        assert!(ctx.chief_preview.contains("Ask before buying a domain."));
        assert!(ctx
            .chief_preview
            .contains("nodelike.com belongs to react-portfolio."));
        assert!(!ctx.chief_preview.contains("(chief:sikemux)"));
        assert!(!ctx.chief_preview.contains("swishx-secret-api"));
        assert!(!ctx.chief_preview.contains("secret.swishx.internal.com"));
        assert!(!ctx.chief_preview.contains("Confidential org backend"));
        assert!(!ctx
            .chief_preview
            .contains("SwishX internal production secret policy"));
        assert_eq!(
            ctx.preview_tokens,
            ctx.chief_preview.chars().count().div_ceil(4) as u32
        );

        // Pin mission (>72 chars clipped) and owned_names (>5 capped, deduped) on benchnode.
        let long_mission = "A".repeat(90);
        let updated = set_project_card(
            &core,
            SetProjectCardParams {
                project: benchnode.id.clone(),
                space_id: None,
                preview_project: Some(sikemux.path.to_string_lossy().into_owned()),
                mission: Some(Some(long_mission)),
                owned_names: Some(Some(vec![
                    "anumana.ai".into(),
                    "ANUMANA.AI".into(),
                    "bench.nodelike.com".into(),
                    "hf.co/nodelike".into(),
                    "four.dev".into(),
                    "five.dev".into(),
                    "six-dropped.dev".into(),
                ])),
            },
        )
        .await
        .unwrap();

        assert!(updated.card.mission_pinned);
        assert_eq!(updated.card.mission_source, "pinned");
        assert!(updated.card.mission.chars().count() <= MAX_MISSION_CHARS);
        assert!(updated.card.owned_pinned);
        assert_eq!(updated.card.owned_sources, vec!["pinned".to_owned()]);
        assert_eq!(
            updated.card.owned_names,
            vec![
                "anumana.ai".to_owned(),
                "bench.nodelike.com".to_owned(),
                "hf.co/nodelike".to_owned(),
                "four.dev".to_owned(),
                "five.dev".to_owned(),
            ]
        );
        assert_eq!(
            updated.card.owned_item_sources,
            vec!["pinned".to_owned(); 5]
        );

        // Live preview and next @Chief turn immediately see the edit!
        let refreshed = updated.space_context.expect("refreshed space context");
        assert!(refreshed.chief_preview.contains("anumana.ai"));
        assert!(refreshed.chief_preview.contains("bench.nodelike.com"));
        assert!(!refreshed.chief_preview.contains("six-dropped.dev"));
        assert_eq!(
            refreshed.preview_tokens,
            refreshed.chief_preview.chars().count().div_ceil(4) as u32
        );

        let next_turn_dir = super::super::chief::workspace_directory_untold(&core, "chief-sikemux")
            .expect("chief turn immediately sees updated workspace directory after override");
        assert!(next_turn_dir.text.contains("anumana.ai"));

        // Pinning freezes auto-detection even when README.md changes on disk.
        std::fs::write(
            benchnode_dir.join("README.md"),
            "# benchnode\n\nUpdated README mission after pin.\n",
        )
        .unwrap();
        let still_pinned = card_view_for(&core, &benchnode);
        assert!(still_pinned.mission_pinned);
        assert_eq!(still_pinned.mission_source, "pinned");
        assert!(!still_pinned.mission.contains("Updated README"));

        // Clearing ONLY mission (null) restores auto-detection for mission (reading updated README.md)
        // while keeping owned_names pinned!
        let mission_reset = set_project_card(
            &core,
            SetProjectCardParams {
                project: benchnode.id.clone(),
                space_id: None,
                preview_project: Some(sikemux.path.to_string_lossy().into_owned()),
                mission: Some(None),
                owned_names: None,
            },
        )
        .await
        .unwrap();
        assert!(!mission_reset.card.mission_pinned);
        assert_eq!(mission_reset.card.mission_source, "README.md");
        assert_eq!(
            mission_reset.card.mission,
            "Updated README mission after pin"
        );
        assert!(mission_reset.card.owned_pinned);
        assert_eq!(mission_reset.card.owned_sources, vec!["pinned".to_owned()]);

        // Pinning owned_names to empty vec freezes owned_names as empty (not auto-detected).
        let empty_pinned = set_project_card(
            &core,
            SetProjectCardParams {
                project: portfolio.id.clone(),
                space_id: None,
                preview_project: None,
                mission: None,
                owned_names: Some(Some(Vec::new())),
            },
        )
        .await
        .unwrap();
        assert!(empty_pinned.card.owned_pinned);
        assert!(empty_pinned.card.owned_names.is_empty());
        assert_eq!(empty_pinned.card.owned_sources, vec!["pinned".to_owned()]);

        // Clearing owned_names (null) restores auto-detection from next.config.mjs and cleans project-cards.json.
        let owns_reset = set_project_card(
            &core,
            SetProjectCardParams {
                project: portfolio.id.clone(),
                space_id: None,
                preview_project: None,
                mission: None,
                owned_names: Some(None),
            },
        )
        .await
        .unwrap();
        assert!(!owns_reset.card.owned_pinned);
        assert!(owns_reset
            .card
            .owned_names
            .contains(&"nodelike.com".to_owned()));
        assert_eq!(
            owns_reset.card.owned_sources,
            vec!["next.config.mjs".to_owned()]
        );

        // Verify SwishX org-fenced context stays isolated from Personal.
        let org_ctx = read_space_context(
            &core,
            SpaceContextParams {
                space_id: Some("space-swishx".into()),
                project: None,
            },
        )
        .await
        .unwrap()
        .expect("SwishX space exists");
        assert!(org_ctx.is_org_fenced);
        assert_eq!(org_ctx.org_id.as_deref(), Some("org-swishx"));
        assert_eq!(org_ctx.fenced_spaces, vec!["Personal".to_owned()]);
        assert!(org_ctx
            .chief_preview
            .contains("SwishX internal production secret policy"));
        assert!(!org_ctx.chief_preview.contains("benchnode"));
        assert!(!org_ctx.chief_preview.contains("Ask before buying a domain"));

        // Verify overrides persisted atomically to project-cards.json on disk.
        let saved_raw = std::fs::read_to_string(data.path().join(OVERRIDES_FILE)).unwrap();
        let saved: SavedOverrides = serde_json::from_str(&saved_raw).unwrap();
        assert!(
            saved.overrides.values().any(|ov| ov.owns.is_some()),
            "benchnode pinned owns should persist in project-cards.json"
        );
        assert!(
            !saved.overrides.values().any(|ov| ov.mission.is_some()),
            "cleared mission overrides should not remain in project-cards.json"
        );

        // Verify JSON RPC patch semantics: omitted leaves field untouched, null clears it.
        let clear_owns_json: SetProjectCardParams = serde_json::from_value(serde_json::json!({
            "project": benchnode.id,
            "ownedNames": null
        }))
        .unwrap();
        assert_eq!(clear_owns_json.mission, None);
        assert_eq!(clear_owns_json.owned_names, Some(None));
        let cleared = set_project_card(&core, clear_owns_json).await.unwrap();
        assert!(!cleared.card.owned_pinned);
        assert!(!cleared.card.mission_pinned);
        let saved_after: SavedOverrides = serde_json::from_str(
            &std::fs::read_to_string(data.path().join(OVERRIDES_FILE)).unwrap(),
        )
        .unwrap();
        assert!(
            saved_after.overrides.is_empty(),
            "clearing both overrides should prune empty project entry from project-cards.json"
        );
    }
}
