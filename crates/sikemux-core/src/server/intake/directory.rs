//! Incremental, in-memory cached Metadata-Only Routing Directory.
//!
//! Contains strictly workspace metadata (spaces, org labels, project cards, active work titles,
//! open ask nonces/trust tiers, standing chief/role names) sorted deterministically for >85%
//! prompt/KV cache hit rate and bounded under 1,500 tokens (~6,000 chars). Zero private chat
//! transcripts, files, secrets, PII, or cross-org bodies ever enter this directory.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use sikemux_process::sync::Locked;
use sikemux_view::intake::{
    ThoughtScopeLock, ThoughtScopeOption, ThoughtTargetKind, ThoughtTargetOption, ThoughtTrustTier,
};
use sikemux_view::work::{WorkLifecycle, WorkState};

use crate::server::pii_scrub::scrub_pii;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{chief, person_calls, project_cards, shares, work, Core};
use sikemux_remote::server::remote_state::RemoteParts;

pub(crate) const MAX_DIRECTORY_TOKENS: usize = 1_500;
pub(crate) const MAX_DIRECTORY_CHARS: usize = MAX_DIRECTORY_TOKENS * 4;
pub(crate) const MAX_MISSION_CHARS: usize = 72;
pub(crate) const MAX_OWNS_PER_PROJECT: usize = 5;
pub(crate) const MAX_ACTIVE_WORKS_PER_SPACE: usize = 8;
const MAX_TITLE_CHARS: usize = 72;
const MAX_OWN_ITEM_CHARS: usize = 36;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirectorySpace {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) slug: String,
    pub(crate) org_id: Option<String>,
    pub(crate) org_label: Option<String>,
    pub(crate) chief_name: Option<String>,
    pub(crate) chief_cli: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirectoryProject {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) slug: String,
    pub(crate) space_id: Option<String>,
    pub(crate) org_id: Option<String>,
    pub(crate) org_label: Option<String>,
    pub(crate) mission: String,
    pub(crate) owns: Vec<String>,
    pub(crate) chief_name: Option<String>,
    pub(crate) chief_cli: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirectoryWork {
    pub(crate) id: u64,
    pub(crate) title: String,
    pub(crate) project: String,
    pub(crate) space_id: Option<String>,
    pub(crate) org_id: Option<String>,
    pub(crate) state: String,
    pub(crate) lifecycle: WorkLifecycle,
    pub(crate) trust_tier: ThoughtTrustTier,
    pub(crate) updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirectoryAsk {
    pub(crate) id: String,
    pub(crate) nonce: String,
    pub(crate) title: String,
    pub(crate) project: String,
    pub(crate) space_id: Option<String>,
    pub(crate) org_id: Option<String>,
    pub(crate) trust_tier: ThoughtTrustTier,
    pub(crate) raised_at: u64,
    pub(crate) cannot_undo: bool,
    pub(crate) outbound_hold: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoutingDirectory {
    pub(crate) spaces: Vec<DirectorySpace>,
    pub(crate) projects: Vec<DirectoryProject>,
    pub(crate) works: Vec<DirectoryWork>,
    pub(crate) asks: Vec<DirectoryAsk>,
    pub(crate) rendered_prompt: String,
    pub(crate) estimated_tokens: usize,
    pub(crate) version: String,
}

impl RoutingDirectory {
    pub(crate) fn is_multi_org(&self) -> bool {
        let mut ids = std::collections::HashSet::new();
        for org_id in self
            .spaces
            .iter()
            .filter_map(|s| s.org_id.as_deref())
            .chain(self.projects.iter().filter_map(|p| p.org_id.as_deref()))
        {
            let key = crate::server::space::taint::canonical_org_key(org_id);
            if !key.is_empty() {
                ids.insert(key);
                if ids.len() > 1 {
                    return true;
                }
            }
        }
        false
    }

    pub(crate) fn space_by_id(&self, id: &str) -> Option<&DirectorySpace> {
        self.spaces.iter().find(|space| space.id == id)
    }

    pub(crate) fn space_by_slug_or_name(&self, query: &str) -> Option<&DirectorySpace> {
        let needle = normalize_slug(query);
        if needle.is_empty() {
            return None;
        }
        self.spaces.iter().find(|space| {
            space.id.eq_ignore_ascii_case(query)
                || space.slug == needle
                || normalize_slug(&space.name) == needle
                || space
                    .chief_name
                    .as_deref()
                    .is_some_and(|name| normalize_slug(name) == needle)
        })
    }

    pub(crate) fn project_by_path(&self, path: &str) -> Option<&DirectoryProject> {
        self.projects.iter().find(|project| project.path == path)
    }

    pub(crate) fn project_by_slug_or_name(&self, query: &str) -> Option<&DirectoryProject> {
        let needle = normalize_slug(query);
        if needle.is_empty() {
            return None;
        }
        self.projects.iter().find(|project| {
            project.path == query
                || project.slug == needle
                || normalize_slug(&project.name) == needle
                || project
                    .chief_name
                    .as_deref()
                    .is_some_and(|name| normalize_slug(name) == needle)
        })
    }

    pub(crate) fn ask_by_id_or_nonce(&self, query: &str) -> Option<&DirectoryAsk> {
        let trimmed = query.trim();
        let trimmed_lower = trimmed.to_ascii_lowercase();
        let stripped = trimmed_lower
            .strip_prefix("ask:")
            .or_else(|| trimmed_lower.strip_prefix("ask-"))
            .unwrap_or(&trimmed_lower);
        self.asks.iter().find(|ask| {
            ask.id.eq_ignore_ascii_case(trimmed)
                || ask.nonce.eq_ignore_ascii_case(trimmed)
                || ask.nonce.eq_ignore_ascii_case(stripped)
                || ask.id.to_ascii_lowercase().starts_with(stripped) && stripped.len() >= 6
        })
    }

    pub(crate) fn works_by_id(&self, work_id: u64) -> Vec<&DirectoryWork> {
        self.works
            .iter()
            .filter(|work| work.id == work_id)
            .collect()
    }

    pub(crate) fn work_by_id_and_project(
        &self,
        work_id: u64,
        project: Option<&str>,
    ) -> Option<&DirectoryWork> {
        self.works
            .iter()
            .find(|work| work.id == work_id && project.is_none_or(|p| work.project == p))
    }

    /// Returns a directory filtered to match a composer `ThoughtScopeLock`.
    pub(crate) fn filter_by_scope(&self, scope: &ThoughtScopeLock) -> Self {
        let matches_org = |org_id: Option<&str>| match scope {
            ThoughtScopeLock::All => true,
            ThoughtScopeLock::PersonalOnly => org_id.is_none(),
            ThoughtScopeLock::Org { org_id: wanted } => org_id == Some(wanted.as_str()),
        };
        if scope.is_all() {
            return self.clone();
        }
        let spaces = self
            .spaces
            .iter()
            .filter(|s| matches_org(s.org_id.as_deref()))
            .cloned()
            .collect();
        let projects = self
            .projects
            .iter()
            .filter(|p| matches_org(p.org_id.as_deref()))
            .cloned()
            .collect();
        let works = self
            .works
            .iter()
            .filter(|w| matches_org(w.org_id.as_deref()))
            .cloned()
            .collect();
        let asks = self
            .asks
            .iter()
            .filter(|a| matches_org(a.org_id.as_deref()))
            .cloned()
            .collect();
        build_routing_directory(spaces, projects, works, asks)
    }

    /// Lists live routing destinations for Move / Forward / Send-note pickers in Dedicated Space.
    pub(crate) fn target_options(&self) -> Vec<ThoughtTargetOption> {
        let mut out =
            Vec::with_capacity(self.projects.len() + self.spaces.len() + self.works.len());
        for project in &self.projects {
            let space_label = project
                .space_id
                .as_deref()
                .and_then(|sid| self.space_by_id(sid))
                .map(|s| s.name.clone());
            out.push(ThoughtTargetOption {
                kind: ThoughtTargetKind::ProjectChief,
                label: project.name.clone(),
                org_id: project.org_id.clone(),
                org_label: project.org_label.clone(),
                space_id: project.space_id.clone(),
                space_label,
                project: Some(project.path.clone()),
                work_id: None,
                agent_cli: project.chief_cli.clone(),
                chief_name: project.chief_name.clone(),
            });
        }
        for space in &self.spaces {
            out.push(ThoughtTargetOption {
                kind: ThoughtTargetKind::SpaceChief,
                label: space.name.clone(),
                org_id: space.org_id.clone(),
                org_label: space.org_label.clone(),
                space_id: Some(space.id.clone()),
                space_label: Some(space.name.clone()),
                project: None,
                work_id: None,
                agent_cli: space.chief_cli.clone(),
                chief_name: space.chief_name.clone(),
            });
        }
        for work in &self.works {
            let project_entry = self.project_by_path(&work.project);
            let space_label = work
                .space_id
                .as_deref()
                .and_then(|sid| self.space_by_id(sid))
                .map(|s| s.name.clone());
            let org_label = work
                .org_id
                .as_deref()
                .and_then(|oid| self.org_label_for(oid))
                .map(str::to_owned);
            out.push(ThoughtTargetOption {
                kind: ThoughtTargetKind::Work,
                label: format!("#{} {}", work.id, work.title),
                org_id: work.org_id.clone(),
                org_label,
                space_id: work.space_id.clone(),
                space_label,
                project: Some(work.project.clone()),
                work_id: Some(work.id),
                agent_cli: project_entry.and_then(|p| p.chief_cli.clone()),
                chief_name: project_entry.and_then(|p| p.chief_name.clone()),
            });
        }
        out
    }

    /// Lists dynamic composer scope-lock options without hardcoding any organization names.
    pub(crate) fn scope_options(&self) -> Vec<ThoughtScopeOption> {
        let mut out = vec![
            ThoughtScopeOption {
                scope: ThoughtScopeLock::All,
                label: "All projects".to_owned(),
            },
            ThoughtScopeOption {
                scope: ThoughtScopeLock::PersonalOnly,
                label: "Personal only".to_owned(),
            },
        ];
        for org_id in self.org_ids() {
            let display = self.org_label_for(&org_id).unwrap_or(&org_id);
            out.push(ThoughtScopeOption {
                scope: ThoughtScopeLock::Org {
                    org_id: org_id.clone(),
                },
                label: format!("{display} only"),
            });
        }
        out
    }

    pub(crate) fn org_label_for(&self, org_id: &str) -> Option<&str> {
        self.spaces
            .iter()
            .find(|space| space.org_id.as_deref() == Some(org_id))
            .and_then(|space| space.org_label.as_deref())
            .or_else(|| {
                self.projects
                    .iter()
                    .find(|project| project.org_id.as_deref() == Some(org_id))
                    .and_then(|project| project.org_label.as_deref())
            })
    }

    pub(crate) fn org_ids(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        for space in &self.spaces {
            if let Some(org_id) = &space.org_id {
                set.insert(org_id.clone());
            }
        }
        for project in &self.projects {
            if let Some(org_id) = &project.org_id {
                set.insert(org_id.clone());
            }
        }
        set.into_iter().collect()
    }
}

pub(crate) fn normalize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = true;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && (ch == '-' || ch == '_' || ch == ' ' || ch == '/') {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub(crate) fn ask_nonce(ask_id: &str) -> String {
    let compact: String = ask_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    if compact.is_empty() {
        "ask-0000".to_owned()
    } else {
        format!("ask-{compact}")
    }
}

fn clean_meta(raw: &str, max_chars: usize) -> String {
    let scrubbed = scrub_pii(raw).text;
    let collapsed = scrubbed.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&collapsed, max_chars)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    if max_chars > 0 {
        out.push('…');
    }
    out
}

pub(crate) fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// Builds a deterministically sorted, PII-scrubbed, token-budgeted metadata-only directory.
pub(crate) fn build_routing_directory(
    mut spaces: Vec<DirectorySpace>,
    mut projects: Vec<DirectoryProject>,
    works: Vec<DirectoryWork>,
    mut asks: Vec<DirectoryAsk>,
) -> RoutingDirectory {
    for space in &mut spaces {
        space.name = clean_meta(&space.name, MAX_TITLE_CHARS);
        space.slug = if space.slug.trim().is_empty() {
            normalize_slug(&space.name)
        } else {
            normalize_slug(&space.slug)
        };
        space.org_label = space
            .org_label
            .as_deref()
            .map(|label| clean_meta(label, 48))
            .filter(|label| !label.is_empty());
        space.chief_name = space
            .chief_name
            .as_deref()
            .map(|name| clean_meta(name, 32))
            .filter(|name| !name.is_empty());
    }
    sikemux_base::sort::by(&mut spaces, |a, b| {
        a.org_id
            .cmp(&b.org_id)
            .then_with(|| a.slug.cmp(&b.slug))
            .then_with(|| a.id.cmp(&b.id))
    });

    for project in &mut projects {
        project.name = clean_meta(&project.name, MAX_TITLE_CHARS);
        project.slug = if project.slug.trim().is_empty() {
            normalize_slug(&project.name)
        } else {
            normalize_slug(&project.slug)
        };
        project.org_label = project
            .org_label
            .as_deref()
            .map(|label| clean_meta(label, 48))
            .filter(|label| !label.is_empty());
        project.mission = clean_meta(&project.mission, MAX_MISSION_CHARS);
        project.owns = project
            .owns
            .iter()
            .map(|item| clean_meta(item, MAX_OWN_ITEM_CHARS))
            .filter(|item| !item.is_empty())
            .take(MAX_OWNS_PER_PROJECT)
            .collect();
        project.owns.sort();
        project.owns.dedup();
        project.chief_name = project
            .chief_name
            .as_deref()
            .map(|name| clean_meta(name, 32))
            .filter(|name| !name.is_empty());
    }
    sikemux_base::sort::by(&mut projects, |a, b| {
        a.org_id
            .cmp(&b.org_id)
            .then_with(|| a.space_id.cmp(&b.space_id))
            .then_with(|| a.slug.cmp(&b.slug))
            .then_with(|| a.path.cmp(&b.path))
    });

    // Cap active works to the 8 most recently updated per Space (or personal bucket),
    // then sort deterministically by (org_id, space_id, id) for KV cache stability.
    let mut works_by_bucket: BTreeMap<String, Vec<DirectoryWork>> = BTreeMap::new();
    for mut item in works {
        item.title = clean_meta(&item.title, MAX_TITLE_CHARS);
        item.state = clean_meta(&item.state, 24);
        let bucket = item
            .space_id
            .clone()
            .unwrap_or_else(|| format!("project:{}", item.project));
        works_by_bucket.entry(bucket).or_default().push(item);
    }
    let mut kept_works = Vec::new();
    for (_, mut bucket) in works_by_bucket {
        sikemux_base::sort::by(&mut bucket, |a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        bucket.truncate(MAX_ACTIVE_WORKS_PER_SPACE);
        kept_works.extend(bucket);
    }
    sikemux_base::sort::by(&mut kept_works, |a, b| {
        a.org_id
            .cmp(&b.org_id)
            .then_with(|| a.space_id.cmp(&b.space_id))
            .then_with(|| a.project.cmp(&b.project))
            .then_with(|| a.id.cmp(&b.id))
    });

    for ask in &mut asks {
        ask.title = clean_meta(&ask.title, MAX_TITLE_CHARS);
        if ask.nonce.trim().is_empty() {
            ask.nonce = ask_nonce(&ask.id);
        }
    }
    sikemux_base::sort::by(&mut asks, |a, b| {
        a.org_id
            .cmp(&b.org_id)
            .then_with(|| a.space_id.cmp(&b.space_id))
            .then_with(|| a.id.cmp(&b.id))
    });

    let rendered_prompt = render_directory_within_budget(&spaces, &projects, &kept_works, &asks);
    let estimated_tokens = estimate_tokens(&rendered_prompt);
    let version = hex::encode(Sha256::digest(rendered_prompt.as_bytes()))
        .chars()
        .take(16)
        .collect();

    RoutingDirectory {
        spaces,
        projects,
        works: kept_works,
        asks,
        rendered_prompt,
        estimated_tokens,
        version,
    }
}

fn render_directory_within_budget(
    spaces: &[DirectorySpace],
    projects: &[DirectoryProject],
    works: &[DirectoryWork],
    asks: &[DirectoryAsk],
) -> String {
    let full = render_directory(spaces, projects, works, asks, true);
    if full.chars().count() <= MAX_DIRECTORY_CHARS {
        return full;
    }

    // Trim oldest works first so spaces, projects, and open asks stay intact.
    let mut ranked_works: Vec<&DirectoryWork> = works.iter().collect();
    sikemux_base::sort::by(&mut ranked_works, |a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut limit = ranked_works.len();
    while limit > 0 {
        limit /= 2;
        let mut subset: Vec<DirectoryWork> = ranked_works
            .iter()
            .take(limit)
            .map(|w| (*w).clone())
            .collect();
        sikemux_base::sort::by(&mut subset, |a, b| {
            a.org_id
                .cmp(&b.org_id)
                .then_with(|| a.space_id.cmp(&b.space_id))
                .then_with(|| a.project.cmp(&b.project))
                .then_with(|| a.id.cmp(&b.id))
        });
        let candidate = render_directory(spaces, projects, &subset, asks, true);
        if candidate.chars().count() <= MAX_DIRECTORY_CHARS {
            return candidate;
        }
    }

    let compact = render_directory(spaces, projects, &[], asks, false);
    if compact.chars().count() <= MAX_DIRECTORY_CHARS {
        return compact;
    }
    truncate_chars(&compact, MAX_DIRECTORY_CHARS)
}

fn render_directory(
    spaces: &[DirectorySpace],
    projects: &[DirectoryProject],
    works: &[DirectoryWork],
    asks: &[DirectoryAsk],
    include_owns: bool,
) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("# ROUTING DIRECTORY (METADATA ONLY)\n");

    out.push_str("SPACES:\n");
    for space in spaces {
        let org = space.org_id.as_deref().unwrap_or("personal");
        let org_lbl = space
            .org_label
            .as_deref()
            .map(|l| format!(" ({l})"))
            .unwrap_or_default();
        let chief = space
            .chief_name
            .as_deref()
            .map(|c| format!(" chief=@{c}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "- id={} slug={} name=\"{}\" org={}{}{}\n",
            space.id, space.slug, space.name, org, org_lbl, chief
        ));
    }

    out.push_str("PROJECTS:\n");
    for project in projects {
        let org = project.org_id.as_deref().unwrap_or("personal");
        let space = project.space_id.as_deref().unwrap_or("-");
        let chief = project
            .chief_name
            .as_deref()
            .map(|c| format!(" chief=@{c}"))
            .unwrap_or_default();
        let mission = if project.mission.is_empty() {
            String::new()
        } else {
            format!(" mission=\"{}\"", project.mission)
        };
        let owns = if include_owns && !project.owns.is_empty() {
            format!(" owns=[{}]", project.owns.join(", "))
        } else {
            String::new()
        };
        out.push_str(&format!(
            "- slug={} name=\"{}\" space={} org={}{}{}{}\n",
            project.slug, project.name, space, org, chief, mission, owns
        ));
    }

    out.push_str("ACTIVE_WORKS:\n");
    for item in works {
        let org = item.org_id.as_deref().unwrap_or("personal");
        let space = item.space_id.as_deref().unwrap_or("-");
        let tier = if item.trust_tier.is_production() {
            "production"
        } else {
            "internal"
        };
        out.push_str(&format!(
            "- #{} \"{}\" space={} org={} state={} lifecycle={} tier={}\n",
            item.id,
            item.title,
            space,
            org,
            item.state,
            item.lifecycle.as_str(),
            tier
        ));
    }

    out.push_str("OPEN_ASKS:\n");
    for ask in asks {
        let org = ask.org_id.as_deref().unwrap_or("personal");
        let space = ask.space_id.as_deref().unwrap_or("-");
        let tier = if ask.trust_tier.is_production() {
            "production"
        } else {
            "internal"
        };
        out.push_str(&format!(
            "- nonce={} id={} \"{}\" space={} org={} tier={}\n",
            ask.nonce, ask.id, ask.title, space, org, tier
        ));
    }

    out
}

#[derive(Default)]
pub(crate) struct RoutingDirectoryCache {
    cached: Mutex<Option<(u64, Arc<RoutingDirectory>)>>,
}

impl RoutingDirectoryCache {
    pub(crate) fn snapshot_from_core(&self, core: &Core) -> Arc<RoutingDirectory> {
        let ws_spaces = core.workspaces().spaces();
        let ws_projects = core.workspaces().projects();
        let open_asks: Vec<_> = person_calls::shown(core)
            .into_iter()
            .filter(|call| call.waits_on_person())
            .collect();
        let seated = chief::seated(core);
        let mut org_names: HashMap<String, String> = HashMap::new();
        for server in core.servers().all() {
            if let Some(acct) = server.account.shown() {
                for org in acct.orgs {
                    if let Some(raw) = sikemux_accounts::RawOrgId::parse(&org.id) {
                        let canonical = server.canonical_org(&raw).into_inner();
                        org_names.insert(canonical, org.name.clone());
                    }
                    org_names.entry(org.id).or_insert(org.name);
                }
            }
        }

        // Compute fast metadata fingerprint before rebuilding.
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ws_spaces.len().hash(&mut hasher);
        for space in &ws_spaces {
            space.id.hash(&mut hasher);
            space.name.hash(&mut hasher);
            space.org_id.hash(&mut hasher);
            space.chief.hash(&mut hasher);
            if let Some(chief_id) = space.chief.as_deref() {
                core.workspaces()
                    .agent(chief_id)
                    .map(|a| a.provider)
                    .hash(&mut hasher);
            }
        }
        ws_projects.len().hash(&mut hasher);
        for project in &ws_projects {
            project.id.hash(&mut hasher);
            project.path.hash(&mut hasher);
            project.name.hash(&mut hasher);
            project.chief.hash(&mut hasher);
            if let Some(chief_id) = seated
                .get(&project.id)
                .map(String::as_str)
                .or(project.chief.as_deref())
            {
                core.workspaces()
                    .agent(chief_id)
                    .map(|a| a.provider)
                    .hash(&mut hasher);
            }
        }
        org_names.len().hash(&mut hasher);
        open_asks.len().hash(&mut hasher);
        for ask in &open_asks {
            ask.id.hash(&mut hasher);
            ask.raised_at.hash(&mut hasher);
            ask.outbound_hold.hash(&mut hasher);
        }
        seated.len().hash(&mut hasher);

        let mut work_items_by_project: HashMap<String, Vec<sikemux_view::work::WorkStreamItem>> =
            HashMap::new();
        for project in &ws_projects {
            let folder = project.path.to_string_lossy().into_owned();
            let stream = work::of_folder(core, &folder);
            let active: Vec<_> = stream
                .items
                .into_iter()
                .filter(|item| item.state != WorkState::Done)
                .collect();
            for item in &active {
                item.id.hash(&mut hasher);
                item.title.hash(&mut hasher);
                item.updated_at.hash(&mut hasher);
            }
            work_items_by_project.insert(folder, active);
        }

        let fingerprint = hasher.finish();
        if let Some((cached_fp, dir)) = self.cached.locked().as_ref() {
            if *cached_fp == fingerprint {
                return dir.clone();
            }
        }

        let mut dir_spaces = Vec::with_capacity(ws_spaces.len());
        let mut space_by_id = HashMap::new();
        for space in &ws_spaces {
            let chief_name = space
                .chief
                .as_deref()
                .and_then(|agent_id| core.names().get(agent_id))
                .map(|named| named.name);
            let chief_cli = space
                .chief
                .as_deref()
                .and_then(|agent_id| core.workspaces().agent(agent_id))
                .map(|agent| agent.provider);
            let org_label = space.org_id.as_deref().map(|oid| {
                org_names
                    .get(oid)
                    .cloned()
                    .unwrap_or_else(|| oid.to_owned())
            });
            let entry = DirectorySpace {
                id: space.id.clone(),
                name: space.name.clone(),
                slug: normalize_slug(&space.name),
                org_id: space.org_id.clone(),
                org_label,
                chief_name,
                chief_cli,
            };
            space_by_id.insert(space.id.clone(), entry.clone());
            dir_spaces.push(entry);
        }

        let mut dir_projects = Vec::with_capacity(ws_projects.len());
        let mut project_meta: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
        for project in &ws_projects {
            let path_str = project.path.to_string_lossy().into_owned();
            let card = project_cards::card_for(core, project);
            let space = core.workspaces().space_of_path(Path::new(&path_str));
            let space_id = space.as_ref().map(|s| s.id.clone());
            let org_id = shares::boundary_org_id(core, &path_str);
            let org_label = org_id.as_deref().map(|oid| {
                org_names
                    .get(oid)
                    .cloned()
                    .unwrap_or_else(|| oid.to_owned())
            });
            let chief_agent_id = seated
                .get(&project.id)
                .or_else(|| seated.get(&path_str))
                .map(String::as_str)
                .or(project.chief.as_deref());
            let chief_name = chief_agent_id
                .and_then(|agent_id| core.names().get(agent_id))
                .map(|named| named.name);
            let chief_cli = chief_agent_id
                .and_then(|agent_id| core.workspaces().agent(agent_id))
                .map(|agent| agent.provider);
            project_meta.insert(path_str.clone(), (space_id.clone(), org_id.clone()));
            dir_projects.push(DirectoryProject {
                path: path_str,
                name: if card.name.is_empty() {
                    project.name.clone()
                } else {
                    card.name
                },
                slug: if card.slug.is_empty() {
                    project_cards::slug_of(&project.name)
                } else {
                    card.slug
                },
                space_id,
                org_id,
                org_label,
                mission: card.mission,
                owns: card.owns,
                chief_name,
                chief_cli,
            });
        }

        let mut dir_works = Vec::new();
        let mut work_tiers: HashMap<(String, u64), ThoughtTrustTier> = HashMap::new();
        for (folder, items) in work_items_by_project {
            let (space_id, org_id) = project_meta.get(&folder).cloned().unwrap_or((None, None));
            for item in items {
                let Some(task_id) = item.task_id else {
                    continue;
                };
                let trust_tier = if item.trust_tier.is_production() {
                    ThoughtTrustTier::Production
                } else {
                    ThoughtTrustTier::Internal
                };
                work_tiers.insert((folder.clone(), task_id), trust_tier);
                dir_works.push(DirectoryWork {
                    id: task_id,
                    title: item.title,
                    project: folder.clone(),
                    space_id: space_id.clone(),
                    org_id: org_id.clone(),
                    state: format!("{:?}", item.state),
                    lifecycle: item.lifecycle,
                    trust_tier,
                    updated_at: item.updated_at,
                });
            }
        }

        let mut dir_asks = Vec::with_capacity(open_asks.len());
        for ask in open_asks {
            let (space_id, org_id) = project_meta.get(&ask.project).cloned().unwrap_or_else(|| {
                let space = core.workspaces().space_of_path(Path::new(&ask.project));
                let sid = space.as_ref().map(|s| s.id.clone());
                let oid = space.and_then(|s| s.org_id);
                (sid, oid)
            });
            let cannot_undo = ask
                .brief
                .as_ref()
                .is_some_and(|brief| !brief.cannot_undo.trim().is_empty());
            let linked_prod = ask.task_id.is_some_and(|tid| {
                work_tiers
                    .get(&(ask.project.clone(), tid))
                    .is_some_and(|tier| tier.is_production())
            });
            let trust_tier = if ask.outbound_hold || cannot_undo || linked_prod {
                ThoughtTrustTier::Production
            } else {
                ThoughtTrustTier::Internal
            };
            let title = ask
                .title
                .filter(|t| !t.trim().is_empty())
                .or_else(|| {
                    if ask.headline.trim().is_empty() {
                        None
                    } else {
                        Some(ask.headline)
                    }
                })
                .unwrap_or(ask.question);
            dir_asks.push(DirectoryAsk {
                nonce: ask_nonce(&ask.id),
                id: ask.id,
                title,
                project: ask.project,
                space_id,
                org_id,
                trust_tier,
                raised_at: ask.raised_at,
                cannot_undo,
                outbound_hold: ask.outbound_hold,
            });
        }

        let built = Arc::new(build_routing_directory(
            dir_spaces,
            dir_projects,
            dir_works,
            dir_asks,
        ));
        *self.cached.locked() = Some((fingerprint, built.clone()));
        built
    }
}
