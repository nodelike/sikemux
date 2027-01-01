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
    /// Additional trusted remote URLs for this repo (e.g. catalog `remote_url`
    /// when local `origin` points to a fork or SSH endpoint).
    pub trusted_remotes: Vec<String>,
    /// Lowercased canonical hostname without port (bracketed for IPv6, e.g. `[::1]`).
    pub host: Option<String>,
    /// Non-default HTTP/HTTPS port for `host` (80 for http and 443 for https normalize to `None`).
    pub port: Option<u16>,
    /// Allowed `owner/repo` (or nested GitLab `group/sub/repo`) slugs for this repo.
    pub slugs: Vec<String>,
    pub is_primary: bool,
}

impl ProjectRepo {
    pub fn display_slug(&self) -> Option<&str> {
        self.slugs.first().map(String::as_str)
    }

    pub fn matches_url(&self, host: Option<&str>, port: Option<u16>, slug: &str) -> bool {
        let slug_ok = self
            .slugs
            .iter()
            .any(|known| known.eq_ignore_ascii_case(slug));
        if !slug_ok {
            return false;
        }
        match (host, self.host.as_deref()) {
            (Some(want), Some(have)) => want.eq_ignore_ascii_case(have) && port == self.port,
            (Some(_), None) => false,
            (None, _) => port.is_none(),
        }
    }

    /// Returns a trusted remote URL for `slug` derived only from local git `origin`,
    /// catalog `remote_url`, or validated `(host, port, slug)` fields -- never from
    /// raw caller-supplied URLs.
    pub fn trusted_remote_for(&self, slug: &str) -> Option<String> {
        for remote in self.origin.iter().chain(self.trusted_remotes.iter()) {
            if let Some((_, _, _, remote_slug)) = parse_remote_host_port_slug(remote) {
                if remote_slug.eq_ignore_ascii_case(slug) {
                    return Some(remote.clone());
                }
            }
        }
        let canonical_slug = self
            .slugs
            .iter()
            .find(|known| known.eq_ignore_ascii_case(slug))
            .map(String::as_str)
            .unwrap_or(slug);
        if let Some(host) = self.host.as_deref() {
            let authority = match self.port {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            };
            return Some(format!("https://{authority}/{canonical_slug}"));
        }
        self.origin.clone()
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
    pub port: Option<u16>,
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
            let mut trusted_remotes = Vec::new();
            if let Some(ref cr) = catalog_remote {
                if origin.as_deref() != Some(cr.as_str()) {
                    trusted_remotes.push(cr.clone());
                }
            }

            let mut host: Option<String> = None;
            let mut port: Option<u16> = None;
            let mut has_http_port = false;
            let mut slugs: Vec<String> = Vec::new();
            for remote in [local_origin.as_deref(), catalog_remote.as_deref()]
                .into_iter()
                .flatten()
            {
                if let Some((h, p, is_http, s)) = parse_remote_host_port_slug(remote) {
                    if host.is_none() {
                        host = Some(h);
                        port = p;
                        has_http_port = is_http;
                    } else if !has_http_port
                        && is_http
                        && host
                            .as_deref()
                            .is_some_and(|have| have.eq_ignore_ascii_case(&h))
                    {
                        port = p;
                        has_http_port = true;
                    }
                    push_slug(&mut slugs, &s);
                }
            }
            if let Some(identity) = attached.identity.as_deref() {
                if let Some((h, p, s)) = host_and_slug_from_identity(identity) {
                    if host.is_none() {
                        host = Some(h);
                        port = p;
                    } else if !has_http_port
                        && port.is_none()
                        && p.is_some()
                        && host
                            .as_deref()
                            .is_some_and(|have| have.eq_ignore_ascii_case(&h))
                    {
                        port = p;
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
            if host.is_none() {
                host = match attached.provider {
                    Some(GitProvider::Github) => Some("github.com".to_owned()),
                    Some(GitProvider::BitbucketCloud) => Some("bitbucket.org".to_owned()),
                    _ => None,
                };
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
                trusted_remotes,
                host,
                port,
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
        let mut port = None;
        let mut slugs = Vec::new();
        if let Some(ref remote) = origin {
            if let Some((h, p, _, s)) = parse_remote_host_port_slug(remote) {
                host = Some(h);
                port = p;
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
            trusted_remotes: Vec::new(),
            host,
            port,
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
            let (host, port, slugs) = match origin.as_deref().and_then(parse_remote_host_port_slug)
            {
                Some((h, p, _, s)) => (Some(h), p, vec![s]),
                None => (None, None, Vec::new()),
            };
            let name = top.file_name().and_then(|n| n.to_str()).map(str::to_owned);
            repos.push(ProjectRepo {
                name,
                top: Some(top),
                origin,
                trusted_remotes: Vec::new(),
                host,
                port,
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
        let clean_path = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
        for run_path in effective_run_paths {
            let Some((prefix, rest)) = clean_path.split_once(run_path) else {
                continue;
            };
            let Some(slug) = valid_repo_slug(prefix) else {
                continue;
            };
            let id_segment = rest.split('/').next().unwrap_or_default();
            if id_segment.is_empty() || !id_segment.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let job_id = extract_job_id(clean_path, effective_job_paths);
            return Ok(Some(ParsedUrl {
                host: None,
                port: None,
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

enum MarkerMatch<'a> {
    Run { slug: &'a str, rest: &'a str },
    PullCommit { slug: &'a str, sha: &'a str },
    Commit { slug: &'a str, sha: &'a str },
    Pull { slug: &'a str, number: u64 },
    File { slug: &'a str, rest: &'a str },
}

fn update_best<'a>(
    best: &mut Option<(usize, u8, MarkerMatch<'a>)>,
    pos: usize,
    prio: u8,
    matched: MarkerMatch<'a>,
) {
    if best
        .as_ref()
        .is_none_or(|(best_pos, best_prio, _)| (pos, prio) < (*best_pos, *best_prio))
    {
        *best = Some((pos, prio, matched));
    }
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
    let port = parsed.port();
    if is_public_code_host(&host) && port.is_some() {
        return Err(invalid());
    }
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
    let make_url = |slug: &str, kind: UrlKind| ParsedUrl {
        host: Some(host.clone()),
        port,
        slug: slug.to_owned(),
        kind,
    };

    // Pick the earliest marker in `raw_path` so file paths containing `/pull/<n>`,
    // `/commit/<sha>`, or `/actions/runs/<n>` stay parsed as blob URLs.
    let mut best: Option<(usize, u8, MarkerMatch<'_>)> = None;

    for run_path in run_paths {
        let Some(pos) = raw_path.find(run_path) else {
            continue;
        };
        let (Some(repo_path), Some(rest)) =
            (raw_path.get(..pos), raw_path.get(pos + run_path.len()..))
        else {
            continue;
        };
        if let Some(slug) = valid_repo_slug(repo_path) {
            update_best(&mut best, pos, 0, MarkerMatch::Run { slug, rest });
        }
    }

    for marker in PULL_MARKERS {
        let Some(pos) = raw_path.find(marker) else {
            continue;
        };
        let (Some(repo_path), Some(rest)) =
            (raw_path.get(..pos), raw_path.get(pos + marker.len()..))
        else {
            continue;
        };
        let Some(slug) = valid_repo_slug(repo_path) else {
            continue;
        };
        let mut parts = rest.split('/');
        let first = parts.next().unwrap_or_default();
        let Ok(number) = first.parse::<u64>() else {
            continue;
        };
        if number == 0 {
            continue;
        }
        if matches!(parts.next(), Some("commits")) {
            if let Some(sha) = parts.next().filter(|sha| is_hash(sha)) {
                update_best(&mut best, pos, 1, MarkerMatch::PullCommit { slug, sha });
                continue;
            }
        }
        update_best(&mut best, pos, 3, MarkerMatch::Pull { slug, number });
    }

    for marker in COMMIT_MARKERS {
        let Some(pos) = raw_path.find(marker) else {
            continue;
        };
        let (Some(repo_path), Some(rest)) =
            (raw_path.get(..pos), raw_path.get(pos + marker.len()..))
        else {
            continue;
        };
        let sha = rest.split('/').next().unwrap_or_default();
        if !is_hash(sha) {
            continue;
        }
        if let Some(slug) = valid_repo_slug(repo_path) {
            update_best(&mut best, pos, 2, MarkerMatch::Commit { slug, sha });
        }
    }

    for marker in FILE_MARKERS {
        let Some(pos) = raw_path.find(marker) else {
            continue;
        };
        let (Some(repo_path), Some(rest)) =
            (raw_path.get(..pos), raw_path.get(pos + marker.len()..))
        else {
            continue;
        };
        let rest = rest.trim_matches('/');
        if rest.is_empty() {
            continue;
        }
        if let Some(slug) = valid_repo_slug(repo_path) {
            update_best(&mut best, pos, 4, MarkerMatch::File { slug, rest });
        }
    }

    if let Some((_, _, matched)) = best {
        return match matched {
            MarkerMatch::Run { slug, rest } => {
                let id_segment = rest.split('/').next().unwrap_or_default();
                if id_segment.is_empty() || !id_segment.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(invalid());
                }
                let job_id = extract_job_id(raw_path, job_paths);
                Ok(make_url(
                    slug,
                    UrlKind::Run {
                        run_id: Value::String(id_segment.to_owned()),
                        job_id,
                    },
                ))
            }
            MarkerMatch::PullCommit { slug, sha } | MarkerMatch::Commit { slug, sha } => {
                Ok(make_url(
                    slug,
                    UrlKind::Commit {
                        sha: sha.to_owned(),
                    },
                ))
            }
            MarkerMatch::Pull { slug, number } => Ok(make_url(slug, UrlKind::Pull { number })),
            MarkerMatch::File { slug, rest } => {
                let range = parsed.fragment().and_then(parse_url_line_range);
                Ok(make_url(
                    slug,
                    UrlKind::File {
                        rest: rest.to_owned(),
                        range,
                    },
                ))
            }
        };
    }

    // Any other repository URL (still enforce project repo boundary).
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
        .filter(|repo| repo.matches_url(parsed.host.as_deref(), parsed.port, &parsed.slug))
        .max_by_key(|repo| (repo.top.is_some(), repo.is_primary));

    let Some(repo) = matched else {
        return Err(reject_foreign_repo(repos, parsed));
    };

    let display = repo
        .slugs
        .iter()
        .find(|known| known.eq_ignore_ascii_case(&parsed.slug))
        .cloned()
        .or_else(|| repo.display_slug().map(str::to_owned))
        .unwrap_or_else(|| parsed.slug.clone());
    let Some(top) = repo.top.as_ref() else {
        return Err(format!(
            "{display} is attached to this project, but is not cloned locally on this host"
        ));
    };

    let remote_url = repo.trusted_remote_for(&display);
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
    let same_slug_elsewhere = allowed
        .iter()
        .any(|slug| slug.eq_ignore_ascii_case(&parsed.slug));
    let target_label = match (&parsed.host, parsed.port) {
        (Some(host), Some(port)) if same_slug_elsewhere => format!("{host}:{port}/{}", parsed.slug),
        (Some(host), None) if same_slug_elsewhere => format!("{host}/{}", parsed.slug),
        _ => parsed.slug.clone(),
    };
    let noun = parsed.kind.noun();
    match allowed.as_slice() {
        [] => format!(
            "{noun} is in {target_label}, which does not match any repository attached to this project"
        ),
        [only] => format!(
            "{noun} is in {target_label}, which is not in this project's repository ({only})"
        ),
        many => format!(
            "{noun} is in {target_label}, which is not in this project's repositories ({})",
            many.join(", ")
        ),
    }
}

/// Resolves the path portion of a blob URL (`<ref>/<file_path>`) inside `top`, handling
/// branch names that themselves contain `/` (e.g. `feat/fix/src/lib.rs`) only when the
/// multi-segment prefix resolves to an actual git ref or commit.
pub(super) fn resolve_blob_file(top: &Path, rest: &str) -> Option<String> {
    let trimmed = rest.trim_matches('/');
    for (idx, _) in trimmed.match_indices('/') {
        let ref_prefix = trimmed.get(..idx)?;
        let tail = trimmed.get(idx + 1..)?;
        if ref_prefix.is_empty() || tail.is_empty() {
            continue;
        }
        if ref_prefix.contains('/') && !is_git_ref(top, ref_prefix) {
            continue;
        }
        if let Some(found) = file_in(top, top, tail) {
            return Some(found);
        }
    }
    None
}

fn is_git_ref(top: &Path, candidate: &str) -> bool {
    let direct = format!("{candidate}^{{commit}}");
    if git(
        top,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &direct,
        ],
    )
    .is_ok()
    {
        return true;
    }
    let remote = format!("refs/remotes/origin/{candidate}^{{commit}}");
    git(
        top,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &remote,
        ],
    )
    .is_ok()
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

fn is_public_code_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "github.com" | "bitbucket.org" | "gitlab.com"
    )
}

fn is_valid_host(host: &str) -> bool {
    !host.is_empty()
        && (host.contains('.')
            || host == "localhost"
            || (host.starts_with('[') && host.ends_with(']')))
}

/// Parses `(host, http_port, is_http, slug)` from a git remote URL.
/// HTTP/HTTPS remotes preserve non-default ports (80/443 normalize to `None`);
/// SSH/git remotes ignore SSH ports so they do not masquerade as web ports.
fn parse_remote_host_port_slug(remote: &str) -> Option<(String, Option<u16>, bool, String)> {
    let trimmed = remote.trim();
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if matches!(parsed.scheme(), "http" | "https") {
            let host = parsed.host_str()?.to_ascii_lowercase();
            if !is_valid_host(&host) {
                return None;
            }
            let port = parsed.port();
            if is_public_code_host(&host) && port.is_some() {
                return None;
            }
            let slug = clean_slug(parsed.path())?;
            return Some((host, port, true, slug));
        }
    }

    let normalized = sikemux_git::remote::normalized_remote(trimmed);
    let (raw_host, norm_path) = normalized.split_once('/')?;
    let host = strip_port(raw_host).to_ascii_lowercase();
    if !is_valid_host(&host) {
        return None;
    }
    let norm_slug = clean_slug(norm_path)?;
    let display_slug = split_remote(trimmed)
        .and_then(|(_, path)| clean_slug(path))
        .filter(|display| display.eq_ignore_ascii_case(&norm_slug))
        .unwrap_or(norm_slug);
    Some((host, None, false, display_slug))
}

fn host_and_slug_from_identity(identity: &str) -> Option<(String, Option<u16>, String)> {
    let repo_part = identity.split("//").next().unwrap_or(identity);
    let (raw_host, rest) = repo_part.split_once('/')?;
    let (host, port) = split_host_and_port(raw_host)?;
    if !is_valid_host(&host) || (is_public_code_host(&host) && port.is_some()) {
        return None;
    }
    let slug = clean_slug(rest)?;
    Some((host, port, slug))
}

fn split_host_and_port(raw_host: &str) -> Option<(String, Option<u16>)> {
    if raw_host.starts_with('[') {
        let end = raw_host.find(']')?;
        let host = raw_host.get(..=end)?.to_ascii_lowercase();
        let rest = raw_host.get(end + 1..).unwrap_or_default();
        if rest.is_empty() {
            return Some((host, None));
        }
        let port = rest.strip_prefix(':')?.parse::<u16>().ok()?;
        return Some((host, Some(port)));
    }
    if let Some((host, port_str)) = raw_host.rsplit_once(':') {
        if host.contains(':') {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        return Some((host.to_ascii_lowercase(), Some(port)));
    }
    Some((raw_host.to_ascii_lowercase(), None))
}

fn strip_port(raw_host: &str) -> &str {
    if raw_host.starts_with('[') {
        match raw_host.find(']') {
            Some(end) => raw_host.get(..=end).unwrap_or(raw_host),
            None => raw_host,
        }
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
            Some("git@github.com:nodelike/sikemux.git")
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
            Some("git@github.com:nodelike/sikemux-ee.git")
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

        // Blob file resolution works with real multi-segment branch names,
        // and does not strip nonexistent directories to match a root file.
        std::fs::write(sibling_top.join("Cargo.toml"), "[package]\n").unwrap();
        git(
            &sibling_top,
            &[
                "-c",
                "user.name=tester",
                "-c",
                "user.email=tester@example.com",
                "-c",
                "commit.gpgsign=false",
                "add",
                "Cargo.toml",
            ],
        )
        .unwrap();
        git(
            &sibling_top,
            &[
                "-c",
                "user.name=tester",
                "-c",
                "user.email=tester@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "add cargo",
            ],
        )
        .unwrap();
        git(&sibling_top, &["branch", "feat/my-branch"]).unwrap();
        assert_eq!(
            resolve_blob_file(&sibling_top, "feat/my-branch/src/ee.rs").as_deref(),
            Some("src/ee.rs")
        );
        assert_eq!(
            resolve_blob_file(&sibling_top, "main/deleted_dir/Cargo.toml"),
            None
        );
        assert_eq!(
            resolve_blob_file(&sibling_top, "feat/my-branch/deleted_dir/Cargo.toml"),
            None
        );
    }

    #[test]
    fn fails_closed_on_missing_host_defaults_github_and_enforces_ports() {
        let tmp = tempfile::tempdir().unwrap();
        let (no_origin_top, _) = init_repo(&tmp.path().join("no-origin"), "a.rs", None);
        let (local_http_top, _) = init_repo(
            &tmp.path().join("local-http"),
            "b.rs",
            Some("http://localhost:3000/org/app.git"),
        );
        let (local_default_top, _) = init_repo(
            &tmp.path().join("local-default"),
            "c.rs",
            Some("http://localhost:80/org/web.git"),
        );
        let (ssh_port_top, _) = init_repo(
            &tmp.path().join("ssh-port"),
            "d.rs",
            Some("ssh://git@git.corp.internal:2222/team/svc.git"),
        );
        let (ipv6_top, _) = init_repo(
            &tmp.path().join("ipv6"),
            "e.rs",
            Some("https://[::1]:8443/team/v6.git"),
        );

        // 1. ProjectRepo with host: None fails closed for full URLs, allows schemeless slug runs.
        let hostless = vec![ProjectRepo {
            name: Some("hostless".to_owned()),
            top: Some(no_origin_top.clone()),
            origin: None,
            trusted_remotes: Vec::new(),
            host: None,
            port: None,
            slugs: vec!["nodelike/sikemux".to_owned()],
            is_primary: true,
        }];
        let evil_url = parse_target_url(
            "https://evil.example/nodelike/sikemux/actions/runs/1",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert!(resolve_url_repo(&hostless, &evil_url).is_err());
        let schemeless = parse_target_url("nodelike/sikemux/actions/runs/1", &[], &[])
            .unwrap()
            .unwrap();
        assert_eq!(
            resolve_url_repo(&hostless, &schemeless).unwrap().top,
            no_origin_top
        );

        // 2. Catalog repo with provider: Github and no origin/remote_url defaults host to github.com.
        let gh_info = ProjectInfo {
            id: "proj-gh".to_owned(),
            name: "GH".to_owned(),
            path: no_origin_top.clone(),
            repos: vec![AttachedRepo {
                id: "r-gh".to_owned(),
                name: "sikemux-ee".to_owned(),
                path: Some(no_origin_top.clone()),
                primary: true,
                identity: None,
                git: None,
                code_host: None,
                org_repo_id: None,
                remote_url: None,
                repo_slug: Some("nodelike/sikemux-ee".to_owned()),
                provider: Some(GitProvider::Github),
                default_branch: None,
                suggested_local_path: None,
                existing_project: None,
            }],
            ..Default::default()
        };
        let gh_repos = collect_from(Some(&gh_info), &no_origin_top, &no_origin_top);
        assert_eq!(gh_repos[0].host.as_deref(), Some("github.com"));
        let gh_ok = parse_target_url(
            "https://github.com:443/nodelike/sikemux-ee/actions/runs/10",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        let matched = resolve_url_repo(&gh_repos, &gh_ok).unwrap();
        assert_eq!(
            matched.remote_url.as_deref(),
            Some("https://github.com/nodelike/sikemux-ee")
        );
        let gh_evil = parse_target_url(
            "https://evil.example/nodelike/sikemux-ee/actions/runs/10",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert!(resolve_url_repo(&gh_repos, &gh_evil).is_err());

        // Non-default port on standard public host is rejected outright.
        assert!(parse_target_url(
            "https://github.com:9999/nodelike/sikemux-ee/actions/runs/10",
            &[],
            &[],
        )
        .is_err());

        // 3. Self-hosted HTTP/HTTPS port matching + trusted remote forwarding.
        let self_hosted_repos = vec![
            collect_from(None, &local_http_top, &local_http_top)
                .into_iter()
                .next()
                .unwrap(),
            collect_from(None, &local_default_top, &local_default_top)
                .into_iter()
                .next()
                .unwrap(),
            collect_from(None, &ssh_port_top, &ssh_port_top)
                .into_iter()
                .next()
                .unwrap(),
            collect_from(None, &ipv6_top, &ipv6_top)
                .into_iter()
                .next()
                .unwrap(),
        ];

        // Exact non-default port matches and keeps trusted origin (never caller's scheme).
        let ok_3000 = parse_target_url("https://localhost:3000/org/app/actions/runs/1", &[], &[])
            .unwrap()
            .unwrap();
        let matched_3000 = resolve_url_repo(&self_hosted_repos, &ok_3000).unwrap();
        assert_eq!(matched_3000.top, local_http_top);
        assert_eq!(
            matched_3000.remote_url.as_deref(),
            Some("http://localhost:3000/org/app.git")
        );
        // Wrong port or missing port rejected.
        for wrong in [
            "http://localhost:4000/org/app/actions/runs/1",
            "http://localhost/org/app/actions/runs/1",
        ] {
            let parsed = parse_target_url(wrong, &[], &[]).unwrap().unwrap();
            assert!(
                resolve_url_repo(&self_hosted_repos, &parsed).is_err(),
                "expected port mismatch rejection for {wrong}"
            );
        }

        // Default HTTP port 80 normalizes away.
        let ok_default = parse_target_url("http://localhost/org/web/actions/runs/2", &[], &[])
            .unwrap()
            .unwrap();
        assert_eq!(
            resolve_url_repo(&self_hosted_repos, &ok_default)
                .unwrap()
                .top,
            local_default_top
        );

        // SSH port 2222 is ignored (not treated as an HTTP port).
        let ok_ssh = parse_target_url(
            "https://git.corp.internal/team/svc/actions/runs/3",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            resolve_url_repo(&self_hosted_repos, &ok_ssh).unwrap().top,
            ssh_port_top
        );
        for wrong in [
            "https://git.corp.internal:2222/team/svc/actions/runs/3",
            "https://git.corp.internal:9999/team/svc/actions/runs/3",
        ] {
            let parsed = parse_target_url(wrong, &[], &[]).unwrap().unwrap();
            assert!(
                resolve_url_repo(&self_hosted_repos, &parsed).is_err(),
                "expected SSH port mismatch rejection for {wrong}"
            );
        }

        // Bracketed IPv6 host + port matching & strip_port preserves closing ']'.
        assert_eq!(strip_port("[::1]:8080"), "[::1]");
        assert_eq!(strip_port("[::1]"), "[::1]");
        let ok_v6 = parse_target_url("https://[::1]:8443/team/v6/actions/runs/4", &[], &[])
            .unwrap()
            .unwrap();
        assert_eq!(
            resolve_url_repo(&self_hosted_repos, &ok_v6).unwrap().top,
            ipv6_top
        );
        let wrong_v6 = parse_target_url("https://[::1]:9443/team/v6/actions/runs/4", &[], &[])
            .unwrap()
            .unwrap();
        assert!(resolve_url_repo(&self_hosted_repos, &wrong_v6).is_err());
    }

    #[test]
    fn earliest_marker_precedence_and_schemeless_query_strip() {
        // Blob URLs whose file paths contain `/pull/<n>`, `/commit/<sha>`, or `/actions/runs/<n>`
        // stay parsed as File URLs rather than PR/Commit/Run URLs.
        let blob_pull = parse_target_url(
            "https://github.com/nodelike/sikemux/blob/main/fixtures/pull/42/sample.json#L3",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(blob_pull.slug, "nodelike/sikemux");
        assert_eq!(
            blob_pull.kind,
            UrlKind::File {
                rest: "main/fixtures/pull/42/sample.json".to_owned(),
                range: Some((3, 3)),
            }
        );

        let blob_run = parse_target_url(
            "https://github.com/nodelike/sikemux/blob/main/tests/actions/runs/123/log.txt",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(blob_run.slug, "nodelike/sikemux");
        assert_eq!(
            blob_run.kind,
            UrlKind::File {
                rest: "main/tests/actions/runs/123/log.txt".to_owned(),
                range: None,
            }
        );

        let blob_commit = parse_target_url(
            "https://github.com/nodelike/sikemux/blob/main/docs/commit/abcdef1234567/note.md",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(blob_commit.slug, "nodelike/sikemux");
        assert_eq!(
            blob_commit.kind,
            UrlKind::File {
                rest: "main/docs/commit/abcdef1234567/note.md".to_owned(),
                range: None,
            }
        );

        // Schemeless run path strips `?` / `#` before extracting job_id.
        let schemeless_qs = parse_target_url(
            "nodelike/sikemux-ee/actions/runs/123?redirect=/job/999#frag/job/888",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            schemeless_qs.kind,
            UrlKind::Run {
                run_id: Value::String("123".to_owned()),
                job_id: None,
            }
        );
    }
}
