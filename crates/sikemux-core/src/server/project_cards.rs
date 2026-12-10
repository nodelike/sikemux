use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;
use sikemux_view::workspace::ProjectInfo;

use super::memory::CardMemorySignals;
use super::parts::Parts;
use super::Core;

const OVERRIDES_FILE: &str = "project-cards.json";
const MAX_FILE_BYTES: usize = 64 * 1024;
const MAX_OWNS: usize = 5;
const MAX_MISSION_CHARS: usize = 72;
const MAX_LINE_CHARS: usize = 160;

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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) mission: String,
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
    overrides: Mutex<CachedOverrides>,
    cache: Mutex<HashMap<PathBuf, CachedCard>>,
}

impl ProjectCards {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            overrides_path: data_dir.map(|dir| dir.join(OVERRIDES_FILE)),
            overrides: Mutex::default(),
            cache: Mutex::default(),
        }
    }

    fn override_for(&self, project: &ProjectInfo) -> (Mtime, Option<CardOverride>) {
        let Some(path) = &self.overrides_path else {
            return (None, None);
        };
        let mtime = file_mtime(path);
        let mut guard = self.overrides.locked();
        if guard.mtime != mtime {
            guard.overrides = mtime
                .and_then(|_| read_capped(path))
                .and_then(|raw| serde_json::from_str::<SavedOverrides>(&raw).ok())
                .map(|saved| saved.overrides)
                .unwrap_or_default();
            guard.mtime = mtime;
        }
        let path_key = project.path.to_string_lossy();
        let found = project
            .identity
            .as_deref()
            .and_then(|id| guard.overrides.get(id))
            .or_else(|| guard.overrides.get(path_key.as_ref()))
            .or_else(|| guard.overrides.get(&project.id))
            .or_else(|| guard.overrides.get(&slug_of(&project.name)))
            .cloned();
        (mtime, found)
    }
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
    let (overrides_mtime, manual_override) = cards.override_for(project);
    let file_mtimes = tracked_mtimes(&project.path);
    let fingerprint = Fingerprint {
        name: project.name.clone(),
        repo_slug: repo_slug.clone(),
        memory_rev,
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
    let mut seen_owns: HashSet<String> = HashSet::new();
    let mut push_own = |raw: &str| {
        let cleaned = crate::text::one_line(raw).trim_matches(',').to_owned();
        if cleaned.is_empty() || owns.len() >= MAX_OWNS {
            return;
        }
        let key = cleaned.to_ascii_lowercase();
        if seen_owns.insert(key) {
            owns.push(cleaned);
        }
    };

    let mem_override = parse_memory_overrides(name, &slug, signals);

    // 1. Hosting / framework configs for custom domains.
    let mut config_domains = Vec::new();
    for rel in CONFIG_FILES {
        let full = path.join(rel);
        let Some(text) = read_capped(&full) else {
            continue;
        };
        if *rel == "CNAME" {
            for line in text.lines() {
                if let Some(host) = normalize_custom_domain(line.trim()) {
                    config_domains.push(host);
                }
            }
        } else {
            extract_domains_from_text(&text, &mut config_domains);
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
    if let Some(override_owns) = manual_override.and_then(|ov| ov.owns.as_ref()) {
        for item in override_owns {
            push_own(item);
        }
    } else if let Some(override_owns) = mem_override.replace_owns {
        for item in override_owns {
            push_own(&item);
        }
    } else {
        for item in mem_override.extra_owns {
            push_own(&item);
        }
        for domain in config_domains {
            push_own(&domain);
        }
        for domain in manifest.homepages {
            push_own(&domain);
        }
        for domain in memory_domains {
            push_own(&domain);
        }
        if let Some(repo) = repo_slug {
            push_own(repo);
        }
        for pkg in manifest.packages {
            if !pkg.eq_ignore_ascii_case(name) && !pkg.eq_ignore_ascii_case(&slug) {
                push_own(&pkg);
            }
        }
    }

    // Assemble 1-line `mission`: manual override > memory override > manifest > README > AGENTS.
    let raw_mission = manual_override
        .and_then(|ov| ov.mission.clone())
        .or(mem_override.mission)
        .or(manifest.description)
        .or_else(|| extract_readme_summary(path))
        .or_else(|| extract_agents_summary(path))
        .unwrap_or_default();
    let mission = crate::text::clipped(&crate::text::one_line(&raw_mission), MAX_MISSION_CHARS);

    ProjectCard {
        name: name.to_owned(),
        slug,
        owns,
        mission,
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
    packages: Vec<String>,
    homepages: Vec<String>,
    description: Option<String>,
}

fn extract_manifests(path: &Path) -> ManifestInfo {
    let mut info = ManifestInfo::default();

    if let Some(raw) = read_capped(&path.join("package.json")) {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(name) = json.get("name").and_then(serde_json::Value::as_str) {
                let name = name.trim();
                if !name.is_empty() && !is_generic_package_name(name) {
                    info.packages.push(name.to_owned());
                }
            }
            if let Some(homepage) = json.get("homepage").and_then(serde_json::Value::as_str) {
                extract_domains_from_text(homepage, &mut info.homepages);
            }
            if let Some(desc) = json.get("description").and_then(serde_json::Value::as_str) {
                let desc = desc.trim();
                if !desc.is_empty() {
                    info.description = Some(desc.to_owned());
                }
            }
        }
    }

    if let Some(raw) = read_capped(&path.join("Cargo.toml")) {
        let fields = parse_toml_sections(&raw, &["package", "workspace.package"]);
        if let Some(name) = fields.get("name") {
            if !name.is_empty() && !is_generic_package_name(name) {
                info.packages.push(name.clone());
            }
        }
        if let Some(homepage) = fields.get("homepage") {
            extract_domains_from_text(homepage, &mut info.homepages);
        }
        if info.description.is_none() {
            if let Some(desc) = fields.get("description").filter(|d| !d.is_empty()) {
                info.description = Some(desc.clone());
            }
        }
    }

    if let Some(raw) = read_capped(&path.join("pyproject.toml")) {
        let fields = parse_toml_sections(&raw, &["project", "tool.poetry"]);
        if let Some(name) = fields.get("name") {
            if !name.is_empty() && !is_generic_package_name(name) {
                info.packages.push(name.clone());
            }
        }
        if let Some(homepage) = fields.get("homepage") {
            extract_domains_from_text(homepage, &mut info.homepages);
        }
        if info.description.is_none() {
            if let Some(desc) = fields.get("description").filter(|d| !d.is_empty()) {
                info.description = Some(desc.clone());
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
    }
}
