//! Active-session glossary extractor shared by dictation STT and contextual polish.
//!
//! Pulls compact, deduplicated keyterms from the current workspace or project name, active Work
//! titles, open file basenames, and teammate `@Names` so cloud STT and polish never mangle names
//! or domain vocabulary. Works for any kind of org or folderless work (Rule #134).

use std::collections::HashSet;
use std::path::Path;

use sikemux_view::voice::VoiceGlossaryView;

use crate::server::workspace_state::WorkspaceParts;
use crate::server::{roster, work, Core};

/// Deepgram Nova-3 accepts up to ~100 keyterms per request; keep a tight budget for speed.
pub const MAX_KEYTERMS: usize = 80;
const MAX_TEAMMATES: usize = 24;
const MAX_FILES: usize = 24;
const MAX_WORKS: usize = 16;
const MAX_TERM_CHARS: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionGlossary {
    pub project: Option<String>,
    pub project_folder: Option<String>,
    pub keyterms: Vec<String>,
    pub teammates: Vec<String>,
    pub files: Vec<String>,
    pub works: Vec<String>,
}

impl SessionGlossary {
    /// Extracts live session vocabulary from `core` for `project` / `agent_id`.
    pub(crate) fn extract(
        core: &Core,
        project: Option<&str>,
        agent_id: Option<&str>,
        extra_terms: &[String],
    ) -> Self {
        let (project_name, project_folder) = resolve_project_context(core, project, agent_id);
        let teammates = collect_teammates(core, project_folder.as_deref());
        let files = collect_open_file_basenames(core, project_folder.as_deref());
        let works = project_folder
            .as_deref()
            .map(|folder| collect_active_work_titles(core, folder))
            .unwrap_or_default();

        Self::from_parts(
            project_name,
            project_folder,
            teammates,
            files,
            works,
            extra_terms,
        )
    }

    /// Builds a bounded, deduplicated glossary from explicit components (used by `extract` and tests).
    pub(crate) fn from_parts(
        project: Option<String>,
        project_folder: Option<String>,
        teammates: Vec<String>,
        files: Vec<String>,
        works: Vec<String>,
        extra_terms: &[String],
    ) -> Self {
        let teammates = dedup_capped(
            teammates.into_iter().filter_map(normalize_at_name),
            MAX_TEAMMATES,
        );
        let files = dedup_capped(files.into_iter().filter_map(normalize_term), MAX_FILES);
        let works = dedup_capped(works.into_iter().filter_map(normalize_term), MAX_WORKS);

        let mut merged = Vec::new();
        let mut seen = HashSet::new();
        let mut push_term = |candidate: String| {
            if merged.len() >= MAX_KEYTERMS {
                return;
            }
            let Some(clean) = normalize_term(candidate) else {
                return;
            };
            let key = clean.to_lowercase();
            if seen.insert(key) {
                merged.push(clean);
            }
        };

        if let Some(name) = project.as_deref() {
            push_term(name.to_owned());
        }
        for extra in extra_terms {
            push_term(extra.clone());
        }
        for name in &teammates {
            push_term(name.clone());
            if let Some(bare) = name.strip_prefix('@') {
                push_term(bare.to_owned());
            }
        }
        for file in &files {
            push_term(file.clone());
            if let Some(stem) = Path::new(file).file_stem().and_then(|s| s.to_str()) {
                if stem.len() >= 3 && stem != file {
                    push_term(stem.to_owned());
                }
            }
        }
        for title in &works {
            for token in extract_distinctive_tokens(title) {
                push_term(token);
            }
        }

        Self {
            project,
            project_folder,
            keyterms: merged,
            teammates,
            files,
            works,
        }
    }

    pub(crate) fn to_view(&self) -> VoiceGlossaryView {
        VoiceGlossaryView {
            project: self.project.clone(),
            keyterms: self.keyterms.clone(),
            teammates: self.teammates.clone(),
            files: self.files.clone(),
            works: self.works.clone(),
        }
    }

    /// Keyterms list sized for cloud STT keyterm boosting (Deepgram Nova-3 / ElevenLabs Scribe).
    pub(crate) fn stt_keyterms(&self, limit: usize) -> Vec<String> {
        self.keyterms
            .iter()
            .take(limit.min(MAX_KEYTERMS))
            .cloned()
            .collect()
    }

    /// Compact domain vocabulary block seeded into the fast (<150 ms) polish pass prompt.
    pub(crate) fn polish_prompt_block(&self) -> String {
        let mut lines = Vec::new();
        if let Some(project) = self.project.as_deref() {
            lines.push(format!("Workspace: {project}"));
        }
        if !self.teammates.is_empty() {
            lines.push(format!("Teammates: {}", self.teammates.join(", ")));
        }
        if !self.files.is_empty() {
            lines.push(format!("Open files: {}", self.files.join(", ")));
        }
        if !self.works.is_empty() {
            lines.push(format!("Active work: {}", self.works.join(" | ")));
        }
        if !self.keyterms.is_empty() {
            let terms: Vec<&str> = self.keyterms.iter().take(40).map(String::as_str).collect();
            lines.push(format!("Keyterms: {}", terms.join(", ")));
        }
        lines.join("\n")
    }
}

fn resolve_project_context(
    core: &Core,
    project: Option<&str>,
    agent_id: Option<&str>,
) -> (Option<String>, Option<String>) {
    let projects = core.workspaces().projects();

    let requested = project
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            agent_id.and_then(|id| {
                core.workspaces()
                    .agent(id)
                    .map(|agent| agent.project)
                    .or_else(|| core.names().get(id).map(|named| named.project))
            })
        });

    if let Some(target) = requested {
        if let Some(found) = projects.iter().find(|info| {
            info.id == target
                || info.name.eq_ignore_ascii_case(&target)
                || info.path.to_string_lossy() == target
        }) {
            return (
                normalize_term(found.name.clone()),
                Some(found.path.to_string_lossy().into_owned()),
            );
        }
        let fallback_name = Path::new(&target)
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| target.clone());
        return (normalize_term(fallback_name), Some(target));
    }

    if let Some(first) = projects.first() {
        return (
            normalize_term(first.name.clone()),
            Some(first.path.to_string_lossy().into_owned()),
        );
    }

    (None, None)
}

fn collect_teammates(core: &Core, project_folder: Option<&str>) -> Vec<String> {
    let mut names = vec!["@Chief".to_owned()];
    let agents = roster::listed(core);
    for agent in &agents {
        let same_project = project_folder
            .map(|folder| agent.project == folder)
            .unwrap_or(true);
        if same_project {
            if let Some(name) = agent.name.as_deref() {
                names.push(name.to_owned());
            }
        }
    }
    if names.len() <= 1 {
        for agent in agents {
            if let Some(name) = agent.name {
                names.push(name);
            }
        }
    }
    names
}

fn collect_open_file_basenames(core: &Core, project_folder: Option<&str>) -> Vec<String> {
    let paths = core.open_files().open_paths();
    let mut in_project = Vec::new();
    let mut other = Vec::new();
    for raw in paths {
        let path = Path::new(&raw);
        let Some(base) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if project_folder.is_some_and(|folder| raw.starts_with(folder)) {
            in_project.push(base.to_owned());
        } else {
            other.push(base.to_owned());
        }
    }
    in_project.extend(other);
    in_project
}

fn collect_active_work_titles(core: &Core, folder: &str) -> Vec<String> {
    let view = work::of_folder(core, folder);
    view.items
        .into_iter()
        .filter(|item| item.state.is_active())
        .map(|item| item.title)
        .collect()
}

fn normalize_at_name(raw: String) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('@').trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned = collapse_whitespace(trimmed);
    if cleaned.is_empty() || cleaned.len() > MAX_TERM_CHARS {
        return None;
    }
    Some(format!("@{cleaned}"))
}

fn normalize_term(raw: String) -> Option<String> {
    let cleaned = collapse_whitespace(raw.trim());
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.chars().count() <= MAX_TERM_CHARS {
        Some(cleaned)
    } else {
        Some(cleaned.chars().take(MAX_TERM_CHARS).collect())
    }
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn dedup_capped(iter: impl Iterator<Item = String>, cap: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in iter {
        if out.len() >= cap {
            break;
        }
        let key = item.to_lowercase();
        if seen.insert(key) {
            out.push(item);
        }
    }
    out
}

/// Pulls distinctive identifiers and proper nouns out of a Work title for STT keyterm boosting.
fn extract_distinctive_tokens(title: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "from", "that", "this", "into", "over", "under", "about",
        "work", "task", "update", "fix", "add", "build", "make", "check", "review", "create",
        "remove", "clean", "new", "all",
    ];
    let mut out = Vec::new();
    for raw in title.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '@' | '.'))) {
        let token = raw.trim_matches(|c: char| matches!(c, '.' | '-'));
        if token.len() < 3 {
            continue;
        }
        let lower = token.to_lowercase();
        if STOP.contains(&lower.as_str()) {
            continue;
        }
        let distinctive = token.starts_with('@')
            || token.contains('_')
            || token.contains('.')
            || token.contains('-')
            || token
                .chars()
                .skip(1)
                .any(|ch| ch.is_uppercase() || ch.is_ascii_digit())
            || token.chars().next().is_some_and(|ch| ch.is_uppercase());
        if distinctive {
            out.push(token.to_owned());
        }
    }
    out
}
