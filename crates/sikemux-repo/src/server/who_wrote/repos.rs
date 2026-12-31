//! Repository discovery and URL/target matching for `who_wrote` across the
//! active project's primary and catalog-attached sibling repositories.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use sikemux_plugin_api::codehost::answers::{split_remote, valid_name};
use sikemux_view::org_catalog::GitProvider;
use sikemux_view::workspace::ProjectInfo;

use super::{file_in, git, is_hash, line_range};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

const DEFAULT_RUN_PATHS: &[&str] = &["/actions/runs/", "/-/pipelines/", "/pipelines/results/"];
const DEFAULT_JOB_PATHS: &[&str] = &["/job/", "/-/jobs/"];
const PULL_MARKERS: &[&str] = &["/-/merge_requests/", "/pull-requests/", "/pulls/", "/pull/"];
const COMMIT_MARKERS: &[&str] = &["/-/commit/", "/commit/", "/commits/"];
const FILE_MARKERS: &[&str] = &["/-/blob/", "/blob/", "/src/"];

/// A repository belonging to the active project (primary checkout, locally
/// cloned catalog sibling, or uncloned catalog sibling).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProjectRepo {
    pub name: Option<String>,
    pub top: Option<PathBuf>,
    pub origin: Option<String>,
    /// Lowercased canonical hostname without port (e.g. `github.com`).
    pub host: Option<String>,
    /// Allowed `owner/repo` (or nested GitLab `group/sub/repo`) slugs for this repo.
    pub slugs: Vec<String>,
    pub is_primary: bool,
}

impl ProjectRepo {
    pub fn display_slug(&self) -> Option<&str> {
        self.slugs.first().map(String::as_str)
    }

    pub fn matches_url(&self, host: Option<&str>, slug: &str) -> bool {
        let slug_ok = self
            .slugs
            .iter()
            .any(|known| known.eq_ignore_ascii_case(slug));
        if !slug_ok {
            return false;
        }
        match (host, self.host.as_deref()) {
            (Some(want), Some(have)) => want.eq_ignore_ascii_case(have),
            _ => true,
        }
    }
}

/// What a code-host URL target names inside a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UrlKind {
    Run {
        run_id: Value,
        job_id: Option<Value>,
    },
    Commit {
        sha: String,
    },
    Pull {
        number: u64,
    },
    File {
        rest: String,
        range: Option<(u64, u64)>,
    },
    Other,
}

impl UrlKind {
    fn noun(&self) -> &'static str {
        match self {
            Self::Run { .. } => "that run",
            Self::Commit { .. } => "that commit",
            Self::Pull { .. } => "that pull request",
            Self::File { .. } => "that file",
            Self::Other => "that URL",
        }
    }
}

/// A parsed code-host URL (or repo-prefixed run path) with its target repo and item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ParsedUrl {
    pub host: Option<String>,
    pub repo_url: Option<String>,
    pub slug: String,
    pub kind: UrlKind,
}

/// A matched project repository with a local checkout ready to inspect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MatchedRepo {
    pub top: PathBuf,
    pub remote_url: Option<String>,
    pub slug: String,
    pub is_primary: bool,
}

pub(super) fn project_info_for(
    core: &Core,
    agent_id: Option<&str>,
    project: &Path,
) -> Option<ProjectInfo> {
    agent_id
        .and_then(|id| core.workspaces().agent(id))
        .and_then(|agent| core.workspaces().project_info(&agent.project))
        .or_else(|| {
            core.workspaces()
                .project_by_path_or_id(&project.to_string_lossy())
        })
        .or_else(|| {
            let root = core.workspaces().project_of(project);
            core.workspaces().project_by_path_or_id(&root)
        })
}

pub(super) fn collect(
    core: &Core,
    agent_id: Option<&str>,
    project: &Path,
    own: &Path,
) -> (Option<ProjectInfo>, Vec<ProjectRepo>) {
    let info = project_info_for(core, agent_id, project);
    let repos = collect_from(info.as_ref(), project, own);
    (info, repos)
}

pub(super) fn collect_from(
    project_info: Option<&ProjectInfo>,
    project: &Path,
    own: &Path,
) -> Vec<ProjectRepo> {
    let own_top = git_top(own);
    let own_common = own_top.as_deref().and_then(git_common_dir);
    let project_top = git_top(project);
    let mut repos: Vec<ProjectRepo> = Vec::new();
    let mut seen_tops: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();

    if let Some(info) = project_info {
        let primary_id = info.primary_repo().map(|repo| repo.id.as_str());
        let mut ordered: Vec<_> = info.repos.iter().collect();
        sikemux_base::sort::by_key(&mut ordered, |repo| {
            let is_primary = primary_id == Some(repo.id.as_str());
            (!is_primary, repo.path.is_none())
        });

        for attached in ordered {
            let is_primary = primary_id == Some(attached.id.as_str());
            let attached_top = attached.path.as_deref().and_then(git_top);
            let attached_common = attached_top.as_deref().and_then(git_common_dir);
            let top = match (&own_top, &attached_top) {
                (Some(own_t), Some(att_t))
                    if own_t == att_t
                        || (own_common.is_some() && own_common == attached_common) =>
                {
                    Some(own_t.clone())
                }
                _ => attached_top,
            };
            let top_common = top.as_deref().and_then(git_common_dir);
            if let Some(ref t) = top {
                if already_seen_top(&seen_tops, t, top_common.as_deref()) {
                    continue;
                }
                seen_tops.push((t.clone(), top_common));
            }
            let local_origin = top.as_deref().and_then(git_origin);
            let catalog_remote = attached
                .remote_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let origin = local_origin.clone().or_else(|| catalog_remote.clone());

            let mut host: Option<String> = None;
            let mut slugs: Vec<String> = Vec::new();
            for remote in [local_origin.as_deref(), catalog_remote.as_deref()]
                .into_iter()
                .flatten()
            {
                if let Some((h, s)) = host_and_slug_from_remote(remote) {
                    if host.is_none() {
                        host = Some(h);
                    }
                    push_slug(&mut slugs, &s);
                }
            }
            if let Some(identity) = attached.identity.as_deref() {
                if let Some((h, s)) = host_and_slug_from_identity(identity) {
                    if host.is_none() {
                        host = Some(h);
                    }
                    push_slug(&mut slugs, &s);
                }
            }
            if let Some(slug) = attached.repo_slug.as_deref() {
                push_slug(&mut slugs, slug);
            }
            if let Some(ch) = attached.code_host.as_ref() {
                push_slug(&mut slugs, &ch.repo);
            }
            if is_primary {
                add_project_level_slugs(info, &mut slugs);
            }
            if host.is_none() && attached.provider == Some(GitProvider::BitbucketCloud) {
                host = Some("bitbucket.org".to_owned());
            }
            let name = (!attached.name.trim().is_empty())
                .then(|| attached.name.trim().to_owned())
                .or_else(|| {
                    top.as_deref()
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        .map(str::to_owned)
                });
            repos.push(ProjectRepo {
                name,
                top,
                origin,
                host,
                slugs,
                is_primary,
            });
        }
    }

    for candidate in [own_top, project_top].into_iter().flatten() {
        let common = git_common_dir(&candidate);
        if already_seen_top(&seen_tops, &candidate, common.as_deref()) {
            continue;
        }
        seen_tops.push((candidate.clone(), common));
        let is_primary = !repos.iter().any(|r| r.is_primary);
        let origin = git_origin(&candidate);
        let mut host = None;
        let mut slugs = Vec::new();
        if let Some(ref remote) = origin {
            if let Some((h, s)) = host_and_slug_from_remote(remote) {
                host = Some(h);
                push_slug(&mut slugs, &s);
            }
        }
        if is_primary {
            if let Some(info) = project_info {
                add_project_level_slugs(info, &mut slugs);
            }
        }
        let name = candidate
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned);
        repos.push(ProjectRepo {
            name,
            top: Some(candidate),
            origin,
            host,
            slugs,
            is_primary,
        });
    }

    // Folder-of-repos layout (non-git root holding direct child checkouts).
    if git_top(project).is_none() {
        let mut children: Vec<PathBuf> = std::fs::read_dir(project)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && path.join(".git").exists())
            .collect();
        children.sort();
        for child in children {
            let Some(top) = git_top(&child) else {
                continue;
            };
            let common = git_common_dir(&top);
            if already_seen_top(&seen_tops, &top, common.as_deref()) {
                continue;
            }
            seen_tops.push((top.clone(), common));
            let origin = git_origin(&top);
            let (host, slugs) = match origin.as_deref().and_then(host_and_slug_from_remote) {
                Some((h, s)) => (Some(h), vec![s]),
                None => (None, Vec::new()),
            };
            let name = top.file_name().and_then(|n| n.to_str()).map(str::to_owned);
            repos.push(ProjectRepo {
                name,
                top: Some(top),
                origin,
                host,
                slugs,
                is_primary: false,
            });
        }
    }

    repos
}

/// Parses a code-host URL (or repo-prefixed run path) into its host, repo slug, and item kind.
/// Returns `Ok(None)` for non-URL targets, and `Err(...)` for malformed or unsupported-scheme URLs.
pub(super) fn parse_target_url(
    target: &str,
    run_paths: &[&str],
    job_paths: &[&str],
) -> Result<Option<ParsedUrl>, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let effective_run_paths = if run_paths.is_empty() {
        DEFAULT_RUN_PATHS
    } else {
        run_paths
    };
    let effective_job_paths = if job_paths.is_empty() {
        DEFAULT_JOB_PATHS
    } else {
        job_paths
    };

    if trimmed.contains("://") {
        return parse_full_url(trimmed, effective_run_paths, effective_job_paths).map(Some);
    }

    // Repo-prefixed run path without scheme, e.g. `nodelike/sikemux-ee/actions/runs/123`.
    if !trimmed.contains(char::is_whitespace) {
        for run_path in effective_run_paths {
            let Some((prefix, rest)) = trimmed.split_once(run_path) else {
                continue;
            };
            let Some(slug) = valid_repo_slug(prefix) else {
                continue;
            };
            let id_segment = rest.split(['/', '?', '#']).next().unwrap_or_default();
            if id_segment.is_empty() || !id_segment.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let job_id = extract_job_id(trimmed, effective_job_paths);
            return Ok(Some(ParsedUrl {
                host: None,
                repo_url: None,
                slug: slug.to_owned(),
                kind: UrlKind::Run {
                    run_id: Value::String(id_segment.to_owned()),
                    job_id,
                },
            }));
        }
    }

    Ok(None)
}

fn parse_full_url(
    trimmed: &str,
    run_paths: &[&str],
    job_paths: &[&str],
) -> Result<ParsedUrl, String> {
    let invalid = || format!("{trimmed} is not a valid repository URL");
    if trimmed
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(invalid());
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| invalid())?;
    if !matches!(parsed.scheme(), "https" | "http")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(invalid());
    }
    let host = parsed
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(invalid)?
        .to_ascii_lowercase();
    let after_scheme = trimmed.split_once("://").ok_or_else(invalid)?.1;
    let path_start = after_scheme.find('/').ok_or_else(invalid)?;
    let raw_path = after_scheme
        .get(path_start..)
        .ok_or_else(invalid)?
        .split(['?', '#'])
        .next()
        .ok_or_else(invalid)?;
    if raw_path.contains('\\') || raw_path.contains('%') || raw_path != parsed.path() {
        return Err(invalid());
    }
    let authority = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.clone(),
    };
    let make_url = |slug: &str, kind: UrlKind| ParsedUrl {
        host: Some(host.clone()),
        repo_url: Some(format!("{}://{authority}/{slug}", parsed.scheme())),
        slug: slug.to_owned(),
        kind,
    };

    // 1. CI Run URL
    for run_path in run_paths {
        let Some((repo_path, rest)) = raw_path.split_once(run_path) else {
            continue;
        };
        let Some(slug) = valid_repo_slug(repo_path) else {
            continue;
        };
        let id_segment = rest.split('/').next().unwrap_or_default();
        if id_segment.is_empty() || !id_segment.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        let job_id = extract_job_id(raw_path, job_paths);
        return Ok(make_url(
            slug,
            UrlKind::Run {
                run_id: Value::String(id_segment.to_owned()),
                job_id,
            },
        ));
    }

    // 2. Pull request commit URL, e.g. `/pull/42/commits/<sha>`
    for marker in PULL_MARKERS {
        let Some((repo_path, rest)) = raw_path.split_once(marker) else {
            continue;
        };
        let mut parts = rest.split('/');
        let (Some(num), Some("commits"), Some(sha)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if num.parse::<u64>().ok().is_some_and(|n| n > 0) && is_hash(sha) {
            if let Some(slug) = valid_repo_slug(repo_path) {
                return Ok(make_url(
                    slug,
                    UrlKind::Commit {
                        sha: sha.to_owned(),
                    },
                ));
            }
        }
    }

    // 3. Commit URL
    for marker in COMMIT_MARKERS {
        let Some((repo_path, rest)) = raw_path.split_once(marker) else {
            continue;
        };
        let sha = rest.split('/').next().unwrap_or_default();
        if !is_hash(sha) {
            continue;
        }
        if let Some(slug) = valid_repo_slug(repo_path) {
            return Ok(make_url(
                slug,
                UrlKind::Commit {
                    sha: sha.to_owned(),
                },
            ));
        }
    }

    // 4. Pull / Merge Request URL
    for marker in PULL_MARKERS {
        let Some((repo_path, rest)) = raw_path.split_once(marker) else {
            continue;
        };
        let num_str = rest.split('/').next().unwrap_or_default();
        if let Ok(number) = num_str.parse::<u64>() {
            if number > 0 {
                if let Some(slug) = valid_repo_slug(repo_path) {
                    return Ok(make_url(slug, UrlKind::Pull { number }));
                }
            }
        }
    }

    // 5. File / Blob URL
    for marker in FILE_MARKERS {
        let Some((repo_path, rest)) = raw_path.split_once(marker) else {
            continue;
        };
        let rest = rest.trim_matches('/');
        if rest.is_empty() {
            continue;
        }
        if let Some(slug) = valid_repo_slug(repo_path) {
            let range = parsed.fragment().and_then(parse_url_line_range);
            return Ok(make_url(
                slug,
                UrlKind::File {
                    rest: rest.to_owned(),
                    range,
                },
            ));
        }
    }

    // 6. Any other repository URL (still enforce project repo boundary).
    if let Some((repo_path, _)) = raw_path.split_once("/-/") {
        if let Some(slug) = valid_repo_slug(repo_path) {
            return Ok(make_url(slug, UrlKind::Other));
        }
    }
    if let Some(trimmed_path) = raw_path.strip_prefix('/') {
        let mut segments = trimmed_path.split('/').filter(|s| !s.is_empty());
        if let (Some(owner), Some(repo)) = (segments.next(), segments.next()) {
            let candidate = format!("{owner}/{repo}");
            if let Some(slug) = valid_repo_slug(&candidate) {
                return Ok(make_url(slug, UrlKind::Other));
            }
        }
    }

    Err(invalid())
}

/// Resolves a parsed URL strictly against the active project's attached repositories.
/// Never allows unattached / foreign repositories.
pub(super) fn resolve_url_repo(
    repos: &[ProjectRepo],
    parsed: &ParsedUrl,
) -> Result<MatchedRepo, String> {
    let matched = repos
        .iter()
        .filter(|repo| repo.matches_url(parsed.host.as_deref(), &parsed.slug))
        .max_by_key(|repo| (repo.top.is_some(), repo.is_primary));

    let Some(repo) = matched else {
        return Err(reject_foreign_repo(repos, parsed));
    };

    let display = repo.display_slug().unwrap_or(&parsed.slug).to_owned();
    let Some(top) = repo.top.as_ref() else {
        return Err(format!(
            "{display} is attached to this project, but is not cloned locally on this host"
        ));
    };

    let remote_url = parsed.repo_url.clone().or_else(|| repo.origin.clone());
    Ok(MatchedRepo {
        top: top.clone(),
        remote_url,
        slug: display,
        is_primary: repo.is_primary,
    })
}

fn reject_foreign_repo(repos: &[ProjectRepo], parsed: &ParsedUrl) -> String {
    let mut allowed: Vec<String> = Vec::new();
    for repo in repos {
        if let Some(slug) = repo.display_slug() {
            if !allowed.iter().any(|seen| seen.eq_ignore_ascii_case(slug)) {
                allowed.push(slug.to_owned());
            }
        }
    }
    let noun = parsed.kind.noun();
    match allowed.as_slice() {
        [] => format!(
            "{noun} is in {}, which does not match any repository attached to this project",
            parsed.slug
        ),
        [only] => format!(
            "{noun} is in {}, which is not in this project's repository ({only})",
            parsed.slug
        ),
        many => format!(
            "{noun} is in {}, which is not in this project's repositories ({})",
            parsed.slug,
            many.join(", ")
        ),
    }
}

/// Resolves the path portion of a blob URL (`<ref>/<file_path>`) inside `top`, handling
/// branch names that themselves contain `/` (e.g. `feat/fix/src/lib.rs`).
pub(super) fn resolve_blob_file(top: &Path, rest: &str) -> Option<String> {
    let mut remaining = rest.trim_matches('/');
    while let Some((_, tail)) = remaining.split_once('/') {
        if let Some(found) = file_in(top, top, tail) {
            return Some(found);
        }
        remaining = tail;
    }
    None
}

/// Matches a relative target starting with an attached local repo's alias name
/// (e.g. `sikemux-ee/src/lib.rs:10`) and returns `(repo, stripped_target)`.
pub(super) fn match_repo_alias<'a>(
    repos: &'a [ProjectRepo],
    target: &str,
) -> Option<(&'a ProjectRepo, String)> {
    let first_token = target.split(char::is_whitespace).next()?;
    let (raw_path, suffix_idx) = match super::split_path_and_range(first_token) {
        Some((p, _)) => (p, p.len()),
        None => (first_token, first_token.len()),
    };
    let clean = raw_path
        .trim()
        .trim_matches(['"', '\'', '`'])
        .strip_prefix("./")
        .unwrap_or(raw_path.trim().trim_matches(['"', '\'', '`']));
    let mut parts = Vec::new();
    for comp in Path::new(clean).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    let (&alias, rest_parts) = parts.split_first()?;
    if rest_parts.is_empty() {
        return None;
    }
    let rel_file = rest_parts.join("/");
    let mut matches = repos.iter().filter(|repo| {
        let Some(top) = repo.top.as_deref() else {
            return false;
        };
        let alias_matches = repo
            .name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case(alias))
            || top
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(alias));
        alias_matches && file_in(top, top, &rel_file).is_some()
    });
    let matched = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let trailing = target.get(suffix_idx..).unwrap_or_default();
    Some((matched, format!("{rel_file}{trailing}")))
}

/// Finds a unique local attached sibling repository containing commit `sha`.
pub(super) fn find_commit_repo<'a>(
    repos: &'a [ProjectRepo],
    skip_top: &Path,
    sha: &str,
) -> Option<&'a ProjectRepo> {
    if !is_hash(sha) {
        return None;
    }
    let spec = format!("{sha}^{{commit}}");
    let mut found = None;
    for repo in repos {
        let Some(top) = repo.top.as_deref() else {
            continue;
        };
        if top == skip_top {
            continue;
        }
        let ok = git(
            top,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &spec,
            ],
        )
        .is_ok();
        if ok {
            if found.is_some() {
                return None;
            }
            found = Some(repo);
        }
    }
    found
}

/// Finds the `ProjectRepo` entry matching local checkout `top`, if any.
pub(super) fn find_by_top<'a>(repos: &'a [ProjectRepo], top: &Path) -> Option<&'a ProjectRepo> {
    let real_top = sikemux_process::files::real_path(top).unwrap_or_else(|_| top.to_path_buf());
    let common = git_common_dir(&real_top);
    repos.iter().find(|repo| {
        let Some(repo_top) = repo.top.as_deref() else {
            return false;
        };
        repo_top == real_top || (common.is_some() && git_common_dir(repo_top) == common)
    })
}

fn parse_url_line_range(fragment: &str) -> Option<(u64, u64)> {
    let clean = fragment.trim();
    if let Some(rest) = clean.strip_prefix("lines-") {
        let normalized = rest.replace(':', "-");
        return line_range(&normalized);
    }
    line_range(clean)
}

fn extract_job_id(path: &str, job_paths: &[&str]) -> Option<Value> {
    job_paths
        .iter()
        .find_map(|marker| path.split_once(marker))
        .and_then(|(_, rest)| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            (!digits.is_empty()).then(|| Value::String(digits))
        })
}

fn valid_repo_slug(repo_path: &str) -> Option<&str> {
    let trimmed = repo_path.trim_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();
    if segments.len() < 2
        || segments
            .iter()
            .any(|segment| segment.starts_with('-') || !valid_name(segment, 100))
    {
        return None;
    }
    Some(trimmed)
}

fn clean_slug(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    valid_repo_slug(trimmed).map(str::to_owned)
}

fn push_slug(slugs: &mut Vec<String>, raw: &str) {
    let Some(cleaned) = clean_slug(raw) else {
        return;
    };
    if !slugs.iter().any(|seen| seen.eq_ignore_ascii_case(&cleaned)) {
        slugs.push(cleaned);
    }
}

fn add_project_level_slugs(info: &ProjectInfo, slugs: &mut Vec<String>) {
    if let Some(ch) = info.code_host.as_ref() {
        push_slug(slugs, &ch.repo);
    }
    for choice in info.code_hosts.values() {
        if let Some(repo) = choice.repo.as_deref() {
            push_slug(slugs, repo);
        }
    }
}

fn host_and_slug_from_remote(remote: &str) -> Option<(String, String)> {
    let normalized = sikemux_git::remote::normalized_remote(remote);
    let (raw_host, norm_path) = normalized.split_once('/')?;
    let host = strip_port(raw_host);
    if host.is_empty() || (!host.contains('.') && host != "localhost") {
        return None;
    }
    let norm_slug = clean_slug(norm_path)?;
    let display_slug = split_remote(remote)
        .and_then(|(_, path)| clean_slug(path))
        .filter(|display| display.eq_ignore_ascii_case(&norm_slug))
        .unwrap_or(norm_slug);
    Some((host.to_owned(), display_slug))
}

fn host_and_slug_from_identity(identity: &str) -> Option<(String, String)> {
    let repo_part = identity.split("//").next().unwrap_or(identity);
    let (raw_host, rest) = repo_part.split_once('/')?;
    let host = strip_port(raw_host).to_ascii_lowercase();
    if host.is_empty() || (!host.contains('.') && host != "localhost") {
        return None;
    }
    let slug = clean_slug(rest)?;
    Some((host, slug))
}

fn strip_port(raw_host: &str) -> &str {
    if raw_host.starts_with('[') {
        raw_host.rsplit_once("]:").map_or(raw_host, |(h, _)| h)
    } else {
        raw_host.split(':').next().unwrap_or(raw_host)
    }
}

fn git_top(dir: &Path) -> Option<PathBuf> {
    if !dir.exists() {
        return None;
    }
    let raw = git(dir, &["rev-parse", "--show-toplevel"]).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    Some(sikemux_process::files::real_path(&path).unwrap_or(path))
}

fn git_common_dir(dir: &Path) -> Option<PathBuf> {
    let raw = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    Some(sikemux_process::files::real_path(&path).unwrap_or(path))
}

fn git_origin(top: &Path) -> Option<String> {
    git(top, &["remote", "get-url", "origin"])
        .ok()
        .map(|url| url.trim().to_owned())
        .filter(|url| !url.is_empty())
}

fn already_seen_top(
    seen: &[(PathBuf, Option<PathBuf>)],
    top: &Path,
    common: Option<&Path>,
) -> bool {
    seen.iter().any(|(seen_top, seen_common)| {
        seen_top == top || (common.is_some() && seen_common.as_deref() == common)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::workspace::AttachedRepo;

    fn init_repo(dir: &Path, file: &str, origin: Option<&str>) -> (PathBuf, String) {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src").join(file), "hello\nworld\n").unwrap();
        let run = |args: &[&str]| {
            let mut all = vec![
                "-c",
                "user.name=tester",
                "-c",
                "user.email=tester@example.com",
                "-c",
                "commit.gpgsign=false",
            ];
            all.extend(args);
            git(dir, &all).unwrap()
        };
        run(&["init", "-q"]);
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init"]);
        if let Some(url) = origin {
            run(&["remote", "add", "origin", url]);
        }
        let sha = run(&["rev-parse", "HEAD"]).trim().to_owned();
        let real = sikemux_process::files::real_path(dir).unwrap();
        (real, sha)
    }

    fn attached(
        id: &str,
        name: &str,
        path: Option<PathBuf>,
        primary: bool,
        remote_url: &str,
        repo_slug: &str,
    ) -> AttachedRepo {
        AttachedRepo {
            id: id.to_owned(),
            name: name.to_owned(),
            path,
            primary,
            identity: None,
            git: None,
            code_host: None,
            org_repo_id: Some(format!("org-{id}")),
            remote_url: Some(remote_url.to_owned()),
            repo_slug: Some(repo_slug.to_owned()),
            provider: Some(GitProvider::Github),
            default_branch: Some("main".to_owned()),
            suggested_local_path: None,
            existing_project: None,
        }
    }

    #[test]
    fn primary_sibling_and_foreign_urls_resolve_within_project_boundary() {
        let tmp = tempfile::tempdir().unwrap();
        let (primary_top, _) = init_repo(
            &tmp.path().join("sikemux"),
            "app.rs",
            Some("git@github.com:nodelike/sikemux.git"),
        );
        let (sibling_top, _) = init_repo(
            &tmp.path().join("sikemux-ee"),
            "ee.rs",
            Some("git@github.com:nodelike/sikemux-ee.git"),
        );

        let info = ProjectInfo {
            id: "proj-1".to_owned(),
            name: "Sikemux".to_owned(),
            path: primary_top.clone(),
            repos: vec![
                attached(
                    "r1",
                    "sikemux",
                    Some(primary_top.clone()),
                    true,
                    "https://github.com/nodelike/sikemux.git",
                    "nodelike/sikemux",
                ),
                attached(
                    "r2",
                    "sikemux-ee",
                    Some(sibling_top.clone()),
                    false,
                    "https://github.com/nodelike/sikemux-ee.git",
                    "nodelike/sikemux-ee",
                ),
                attached(
                    "r3",
                    "sikemux-front",
                    None,
                    false,
                    "https://github.com/nodelike/sikemux-front.git",
                    "nodelike/sikemux-front",
                ),
            ],
            ..Default::default()
        };

        let repos = collect_from(Some(&info), &primary_top, &primary_top);

        // 1. Primary repo CI run URL -> accepted and resolved to primary repo.
        let primary_url = parse_target_url(
            "https://github.com/nodelike/sikemux/actions/runs/11111",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        let matched = resolve_url_repo(&repos, &primary_url).unwrap();
        assert_eq!(matched.top, primary_top);
        assert_eq!(matched.slug, "nodelike/sikemux");
        assert_eq!(
            matched.remote_url.as_deref(),
            Some("https://github.com/nodelike/sikemux")
        );
        assert!(matched.is_primary);

        // 2. Catalog-attached sibling repo URL (case-insensitive) -> resolved to sibling checkout & slug.
        let sibling_url = parse_target_url(
            "https://github.com/Nodelike/SIKEMUX-EE/actions/runs/22222/job/999",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            sibling_url.kind,
            UrlKind::Run {
                run_id: Value::String("22222".to_owned()),
                job_id: Some(Value::String("999".to_owned())),
            }
        );
        let matched_sibling = resolve_url_repo(&repos, &sibling_url).unwrap();
        assert_eq!(matched_sibling.top, sibling_top);
        assert_eq!(matched_sibling.slug, "nodelike/sikemux-ee");
        assert_eq!(
            matched_sibling.remote_url.as_deref(),
            Some("https://github.com/Nodelike/SIKEMUX-EE")
        );
        assert!(!matched_sibling.is_primary);

        // 3. Sibling commit URL and PR URL -> resolved to sibling checkout & slug.
        let sibling_commit = parse_target_url(
            "https://github.com/nodelike/sikemux-ee/commit/0123456789abcdef",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            sibling_commit.kind,
            UrlKind::Commit {
                sha: "0123456789abcdef".to_owned(),
            }
        );
        assert_eq!(
            resolve_url_repo(&repos, &sibling_commit).unwrap().top,
            sibling_top
        );

        let sibling_pr =
            parse_target_url("https://github.com/nodelike/sikemux-ee/pull/42", &[], &[])
                .unwrap()
                .unwrap();
        assert_eq!(sibling_pr.kind, UrlKind::Pull { number: 42 });
        assert_eq!(
            resolve_url_repo(&repos, &sibling_pr).unwrap().top,
            sibling_top
        );

        // 4. Attached catalog sibling not cloned locally -> clear error (not treated as foreign).
        let uncloned = parse_target_url(
            "https://github.com/nodelike/sikemux-front/actions/runs/33333",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        let uncloned_err = resolve_url_repo(&repos, &uncloned).unwrap_err();
        assert!(
            uncloned_err.contains("nodelike/sikemux-front")
                && uncloned_err.contains("not cloned locally"),
            "unexpected error: {uncloned_err}"
        );

        // 5. Unattached foreign repo URL -> rejected cleanly listing allowed repos.
        let foreign =
            parse_target_url("https://github.com/other/repo/actions/runs/44444", &[], &[])
                .unwrap()
                .unwrap();
        let foreign_err = resolve_url_repo(&repos, &foreign).unwrap_err();
        assert!(
            foreign_err.contains("other/repo")
                && foreign_err.contains("nodelike/sikemux")
                && foreign_err.contains("nodelike/sikemux-ee"),
            "unexpected foreign error: {foreign_err}"
        );

        // 6. Foreign host masquerading with an attached repo's slug -> rejected!
        let spoofed_host = parse_target_url(
            "https://evil.example/nodelike/sikemux-ee/actions/runs/55555",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert!(resolve_url_repo(&repos, &spoofed_host).is_err());
    }

    #[test]
    fn parses_gitlab_bitbucket_pr_commit_and_file_urls_and_rejects_malformed() {
        let gitlab_run = parse_target_url(
            "https://gitlab.acme.dev/platform/payments/billing-api/-/pipelines/987654",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(gitlab_run.host.as_deref(), Some("gitlab.acme.dev"));
        assert_eq!(gitlab_run.slug, "platform/payments/billing-api");
        assert_eq!(
            gitlab_run.kind,
            UrlKind::Run {
                run_id: Value::String("987654".to_owned()),
                job_id: None,
            }
        );

        let gitlab_mr = parse_target_url(
            "https://gitlab.acme.dev/platform/payments/billing-api/-/merge_requests/19/diffs",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(gitlab_mr.slug, "platform/payments/billing-api");
        assert_eq!(gitlab_mr.kind, UrlKind::Pull { number: 19 });

        let bb_commit = parse_target_url(
            "https://bitbucket.org/team/app/commits/abcdef1234567",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(bb_commit.slug, "team/app");
        assert_eq!(
            bb_commit.kind,
            UrlKind::Commit {
                sha: "abcdef1234567".to_owned(),
            }
        );

        let pr_commit = parse_target_url(
            "https://github.com/nodelike/sikemux-ee/pull/12/commits/abcdef1234567",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            pr_commit.kind,
            UrlKind::Commit {
                sha: "abcdef1234567".to_owned(),
            }
        );

        let blob = parse_target_url(
            "https://github.com/nodelike/sikemux-ee/blob/main/src/ee.rs#L1-L2",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            blob.kind,
            UrlKind::File {
                rest: "main/src/ee.rs".to_owned(),
                range: Some((1, 2)),
            }
        );

        // Non-URL returns Ok(None).
        assert_eq!(parse_target_url("src/lib.rs:10", &[], &[]).unwrap(), None);
        assert_eq!(parse_target_url("ci", &[], &[]).unwrap(), None);

        // Malformed / traversal / unsupported scheme URLs return Err.
        for bad in [
            "file:///nodelike/sikemux-ee/actions/runs/1",
            "https://user:pass@github.com/nodelike/sikemux-ee/actions/runs/1",
            "https://github.com/nodelike/../evil/actions/runs/1",
            "https://github.com/nodelike/%2e%2e/evil/actions/runs/1",
            "https://github.com/nodelike/sikemux-ee/actions/runs/123abc",
        ] {
            assert!(
                parse_target_url(bad, &[], &[]).is_err(),
                "expected err: {bad}"
            );
        }
    }

    #[test]
    fn non_url_alias_and_sibling_commit_lookup_and_worktree_caller() {
        let tmp = tempfile::tempdir().unwrap();
        let (primary_top, primary_sha) = init_repo(
            &tmp.path().join("sikemux"),
            "app.rs",
            Some("git@github.com:nodelike/sikemux.git"),
        );
        let (sibling_top, sibling_sha) = init_repo(
            &tmp.path().join("sikemux-ee"),
            "ee.rs",
            Some("git@github.com:nodelike/sikemux-ee.git"),
        );
        let wt_path = tmp.path().join("sikemux-wt");
        git(
            &primary_top,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat-wt",
                wt_path.to_str().unwrap(),
            ],
        )
        .unwrap();
        let wt_real = sikemux_process::files::real_path(&wt_path).unwrap();

        let info = ProjectInfo {
            id: "proj-1".to_owned(),
            name: "Sikemux".to_owned(),
            path: primary_top.clone(),
            repos: vec![
                attached(
                    "r1",
                    "sikemux",
                    Some(primary_top.clone()),
                    true,
                    "https://github.com/nodelike/sikemux.git",
                    "nodelike/sikemux",
                ),
                attached(
                    "r2",
                    "sikemux-ee",
                    Some(sibling_top.clone()),
                    false,
                    "https://github.com/nodelike/sikemux-ee.git",
                    "nodelike/sikemux-ee",
                ),
            ],
            ..Default::default()
        };

        // Caller running in a worktree of primary repo: primary URL resolves to worktree,
        // sibling URL resolves to sibling checkout.
        let repos = collect_from(Some(&info), &primary_top, &wt_real);
        let primary_url = parse_target_url(
            "https://github.com/nodelike/sikemux/actions/runs/1",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(resolve_url_repo(&repos, &primary_url).unwrap().top, wt_real);
        let sibling_url = parse_target_url(
            "https://github.com/nodelike/sikemux-ee/actions/runs/2",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            resolve_url_repo(&repos, &sibling_url).unwrap().top,
            sibling_top
        );

        // Alias lookup finds sibling file.
        let (alias_repo, stripped) = match_repo_alias(&repos, "sikemux-ee/src/ee.rs:1").unwrap();
        assert_eq!(alias_repo.top.as_deref(), Some(sibling_top.as_path()));
        assert_eq!(stripped, "src/ee.rs:1");

        // Bare commit SHA lookup finds sibling commit when absent from primary.
        assert!(find_commit_repo(&repos, &wt_real, &primary_sha).is_none());
        let commit_repo = find_commit_repo(&repos, &wt_real, &sibling_sha).unwrap();
        assert_eq!(commit_repo.top.as_deref(), Some(sibling_top.as_path()));

        // Blob file resolution works with multi-segment branch names.
        assert_eq!(
            resolve_blob_file(&sibling_top, "feat/my-branch/src/ee.rs").as_deref(),
            Some("src/ee.rs")
        );
    }
}
