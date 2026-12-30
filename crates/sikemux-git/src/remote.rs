use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use super::{default_remote, git_ok, open_repo, run_blocking};

/// A remote's address with its scheme, user, default port and `.git` left out, an SSH host
/// alias read as the host it stands for, and the code hosts' own SSH names read as the host, so
/// the same repository reads the same however it was cloned. A port that is not the default
/// stays, so two servers on one machine stay apart.
pub fn normalized_remote(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (Some(scheme.to_lowercase()), rest),
        None => (None, url),
    };
    let rest = match rest.split_once('@') {
        Some((user, host)) if !user.contains('/') => host,
        _ => rest,
    };
    let (host, path) = match scheme {
        Some(_) => rest.split_once('/').unwrap_or((rest, "")),
        None => match rest.split_once(':') {
            Some((host, path)) if !host.contains('/') => (host, path),
            _ => return rest.to_lowercase(),
        },
    };
    let (host, port) = match host.split_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok()),
        None => (host, None),
    };
    let path = path.trim_start_matches('/');
    let ssh = scheme
        .as_deref()
        .is_none_or(|scheme| scheme.contains("ssh"));
    let (host, port, default) = match (ssh, scheme.as_deref()) {
        (true, _) => {
            let (real, set) = ssh_target(host).unwrap_or_else(|| (host.to_lowercase(), 22));
            (real, port.or(Some(set)), 22)
        }
        (false, Some("http")) => (host.to_lowercase(), port, 80),
        (false, Some("git")) => (host.to_lowercase(), port, 9418),
        (false, _) => (host.to_lowercase(), port, 443),
    };
    let (host, port) = match code_host(&host) {
        Some(host) => (host.to_owned(), None),
        None => (host, port.filter(|port| *port != default)),
    };
    let host = match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    format!("{host}/{path}").to_lowercase()
}

/// The `(host, owner)` of a normalized repository identity, such as `("github.com", "acme")`
/// from `"github.com/acme/infra"` or `"github.com/acme/mono//pkg"`. Returns `None` for
/// root-commit identities or identities without both a host and an owner.
pub fn identity_git_org(identity: &str) -> Option<(String, String)> {
    let (host, owner, _) = identity_git_repo(identity)?;
    Some((host, owner))
}

/// The `(host, owner, repo)` of a normalized repository identity, such as
/// `("github.com", "acme", "infra")` from `"github.com/acme/infra"` or
/// `"github.com/acme/mono//pkg"`. Returns `None` for root-commit identities or
/// identities missing host, owner, or repository name.
pub fn identity_git_repo(identity: &str) -> Option<(String, String, String)> {
    let repo = identity.split("//").next().unwrap_or(identity);
    let mut parts = repo.splitn(3, '/');
    let host = parts.next()?.trim();
    let owner = parts.next()?.trim();
    let repo_name = parts.next()?.trim().trim_end_matches('/');
    if host.is_empty() || owner.is_empty() || repo_name.is_empty() || !host.contains('.') {
        return None;
    }
    Some((host.to_owned(), owner.to_owned(), repo_name.to_owned()))
}

/// The code host behind one of its own SSH names, such as GitHub's `ssh.github.com` on port 443.
fn code_host(host: &str) -> Option<&'static str> {
    match host {
        "github.com" | "ssh.github.com" => Some("github.com"),
        "bitbucket.org" | "ssh.bitbucket.org" | "altssh.bitbucket.org" => Some("bitbucket.org"),
        "gitlab.com" | "altssh.gitlab.com" => Some("gitlab.com"),
        _ => None,
    }
}

/// The host and port an SSH host name stands for in this host's ssh settings, as `ssh -G`
/// reads them, kept once found; none when ssh could not say.
fn ssh_target(alias: &str) -> Option<(String, u16)> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static KNOWN: OnceLock<Mutex<HashMap<String, (String, u16)>>> = OnceLock::new();
    let known = KNOWN.get_or_init(Mutex::default);
    let alias = alias.to_lowercase();
    if let Some(found) = known
        .lock()
        .ok()
        .and_then(|known| known.get(&alias).cloned())
    {
        return Some(found);
    }
    if alias.starts_with('-') {
        return None;
    }
    let mut command = sikemux_process::user_environment::command("ssh");
    command.args(["-G", &alias]);
    let output =
        sikemux_process::run(&mut command, None, GIT_TIMEOUT, GIT_OUTPUT_LIMIT, None).ok()?;
    if !output.status.success() {
        return None;
    }
    let settings = String::from_utf8_lossy(&output.stdout);
    let setting = |name: &str| {
        settings
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
            .map(|value| value.trim().to_lowercase())
    };
    let host = setting("hostname").filter(|host| !host.is_empty())?;
    let port = setting("port")
        .and_then(|port| port.parse().ok())
        .unwrap_or(22);
    if let Ok(mut known) = known.lock() {
        known.insert(alias, (host.clone(), port));
    }
    Some((host, port))
}

/// The address of the remote a repository is known by: `upstream`, else `origin`, else the first
/// remote by name.
pub fn identity_url(path: &str) -> Option<String> {
    if !Path::new(path).exists() {
        return None;
    }
    match git2::Repository::discover(path) {
        Ok(repo) => identity_url_in(&repo),
        Err(error) if error.code() == git2::ErrorCode::NotFound => None,
        Err(_) => identity_url_via_git(path),
    }
}

fn identity_url_in(repo: &git2::Repository) -> Option<String> {
    for preferred in ["upstream", "origin"] {
        if let Ok(remote) = repo.find_remote(preferred) {
            if let Some(url) = remote.url().ok().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(url.to_owned());
            }
        }
    }
    let remotes = repo.remotes().ok()?;
    let mut names: Vec<&str> = remotes.iter().flatten().collect();
    names.sort_unstable();
    for name in names {
        if matches!(name, "upstream" | "origin") {
            continue;
        }
        if let Ok(remote) = repo.find_remote(name) {
            if let Some(url) = remote.url().ok().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(url.to_owned());
            }
        }
    }
    None
}

fn identity_url_via_git(path: &str) -> Option<String> {
    identity_remote_via_git(path)
        .and_then(|remote| git_ok(path, &["remote", "get-url", &remote]).ok())
        .map(|url| url.trim().to_owned())
        .filter(|url| !url.is_empty())
}

/// Whether any remote of the repository at `path` is `wanted`, as [`normalized_remote`] reads
/// both.
pub fn has_remote(path: &str, wanted: &str) -> bool {
    let wanted = normalized_remote(wanted);
    git_ok(path, &["remote", "-v"]).is_ok_and(|listed| {
        listed
            .lines()
            .filter_map(|line| line.split_whitespace().nth(1))
            .any(|url| normalized_remote(url) == wanted)
    })
}

/// The remote a repository is known by: `upstream`, else `origin`, else the first by name.
fn identity_remote_via_git(path: &str) -> Option<String> {
    let mut names: Vec<String> = git_ok(path, &["remote"])
        .ok()?
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    names.sort();
    ["upstream", "origin"]
        .into_iter()
        .find(|wanted| names.iter().any(|name| name == wanted))
        .map(str::to_owned)
        .or_else(|| names.into_iter().next())
}

/// The URL of the repository's `origin`, or of the only remote it has.
pub fn main_remote(path: &str) -> Option<String> {
    if let Ok(origin) = open_repo(path).ok()?.find_remote("origin") {
        return origin.url().ok().map(str::to_owned);
    }
    let remote = default_remote(path).ok()?;
    git_ok(path, &["remote", "get-url", &remote]).ok()
}

/// Fast, zero-subprocess check that `repo_path` is a non-bare git repository root and lookup of
/// its primary remote URL (`origin`, else `upstream`, else the first remote by name).
/// Returns `None` if `repo_path` is not a valid non-bare repository, `Some(None)` if it has no
/// remotes, or `Some(Some(url))` if a primary remote URL is configured.
pub fn fast_repo_remote_url(repo_path: &Path) -> Option<Option<String>> {
    let repo = git2::Repository::open(repo_path).ok()?;
    if repo.is_bare() {
        return None;
    }
    for preferred in ["origin", "upstream"] {
        if let Ok(remote) = repo.find_remote(preferred) {
            if let Some(url) = remote.url().ok().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(Some(url.to_owned()));
            }
        }
    }
    if let Ok(remotes) = repo.remotes() {
        let mut names: Vec<&str> = remotes.iter().flatten().collect();
        names.sort_unstable();
        for name in names {
            if let Ok(remote) = repo.find_remote(name) {
                if let Some(url) = remote.url().ok().map(str::trim).filter(|s| !s.is_empty()) {
                    return Some(Some(url.to_owned()));
                }
            }
        }
    }
    Some(None)
}

/// Fast, zero-subprocess lookup of a non-bare git repository's default branch name from
/// `refs/remotes/origin/HEAD`, `refs/remotes/upstream/HEAD`, or the current local branch.
pub fn fast_repo_default_branch(repo_path: &Path) -> Option<String> {
    let repo = git2::Repository::open(repo_path).ok()?;
    if repo.is_bare() {
        return None;
    }
    for (ref_name, prefix) in [
        ("refs/remotes/origin/HEAD", "refs/remotes/origin/"),
        ("refs/remotes/upstream/HEAD", "refs/remotes/upstream/"),
        ("HEAD", "refs/heads/"),
    ] {
        if let Ok(reference) = repo.find_reference(ref_name) {
            if let Ok(Some(target)) = reference.symbolic_target() {
                if let Some(branch) = target.strip_prefix(prefix).filter(|b| !b.is_empty()) {
                    return Some(branch.to_owned());
                }
            }
        }
    }
    if let Ok(head) = repo.head() {
        if head.is_branch() {
            if let Some(branch) = head.shorthand().ok().filter(|b| !b.is_empty()) {
                return Some(branch.to_owned());
            }
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RootCommitCache {
    head: git2::Oid,
    shallow: Option<(u64, Option<SystemTime>)>,
    root: String,
}

fn shallow_signature(common_dir: &Path) -> Option<(u64, Option<SystemTime>)> {
    let meta = std::fs::metadata(common_dir.join("shallow")).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

fn root_commit_via_git(path: &str) -> Option<String> {
    git_ok(path, &["rev-list", "--max-parents=0", "HEAD"])
        .ok()?
        .lines()
        .map(str::trim)
        .filter(|root| !root.is_empty())
        .min()
        .map(str::to_owned)
}

/// The earliest root commit of the repository at `path`, shared across clones regardless of
/// remote URL spelling.
pub fn root_commit(path: &str) -> Option<String> {
    if !Path::new(path).exists() {
        return None;
    }
    let repo = match git2::Repository::discover(path) {
        Ok(repo) => repo,
        Err(error) if error.code() == git2::ErrorCode::NotFound => return None,
        Err(_) => return root_commit_via_git(path),
    };
    root_commit_in(path, &repo)
}

fn root_commit_in(path: &str, repo: &git2::Repository) -> Option<String> {
    let head_ref = match repo.head() {
        Ok(head) => head,
        Err(error)
            if matches!(
                error.code(),
                git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound
            ) =>
        {
            return None;
        }
        Err(_) => return root_commit_via_git(path),
    };
    let head_commit = match head_ref.peel_to_commit() {
        Ok(commit) => commit,
        Err(_) => return root_commit_via_git(path),
    };
    let git_dir = repo.path().to_path_buf();
    let head_oid = head_commit.id();
    let shallow = shallow_signature(repo.commondir());
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, RootCommitCache>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));

    if head_commit.parent_count() == 0 {
        let root = head_oid.to_string();
        if let Ok(mut known) = cache.lock() {
            if known.len() >= 1024 {
                known.clear();
            }
            known.insert(
                git_dir,
                RootCommitCache {
                    head: head_oid,
                    shallow,
                    root: root.clone(),
                },
            );
        }
        return Some(root);
    }

    let cached = cache
        .lock()
        .ok()
        .and_then(|known| known.get(&git_dir).cloned());
    if let Some(entry) = cached {
        if entry.shallow == shallow {
            if entry.head == head_oid {
                return Some(entry.root);
            }
            // A linear single-parent commit on top of the cached HEAD keeps the exact same root set.
            if head_commit.parent_count() == 1 && head_commit.parent_id(0) == Ok(entry.head) {
                if let Ok(mut known) = cache.lock() {
                    known.insert(
                        git_dir,
                        RootCommitCache {
                            head: head_oid,
                            shallow,
                            root: entry.root.clone(),
                        },
                    );
                }
                return Some(entry.root);
            }
        }
    }

    let root = root_commit_via_git(path)?;
    if let Ok(mut known) = cache.lock() {
        if known.len() >= 1024 {
            known.clear();
        }
        known.insert(
            git_dir,
            RootCommitCache {
                head: head_oid,
                shallow,
                root: root.clone(),
            },
        );
    }
    Some(root)
}

pub const MAX_CHILD_REPOS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ChildRepo {
    pub name: String,
    pub rel_path: String,
    pub identity: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectIdentities {
    Single(String),
    Children(Vec<ChildRepo>),
}

fn repo_subdir_prefix(repo: &git2::Repository, path: &str) -> Option<String> {
    let workdir = repo.workdir()?;
    let root = sikemux_process::files::real_path(workdir).ok()?;
    let target = sikemux_process::files::real_path(path).ok()?;
    if let Ok(git_dir) = sikemux_process::files::real_path(repo.path()) {
        if target.starts_with(&git_dir) {
            return None;
        }
    }
    let rel = target.strip_prefix(&root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn project_identity_via_git(path: &str) -> Option<String> {
    let repository = match identity_url_via_git(path) {
        Some(url) => normalized_remote(&url),
        None => root_commit_via_git(path)?,
    };
    let within = git_ok(path, &["rev-parse", "--show-prefix"]).unwrap_or_default();
    match within.trim().trim_end_matches('/') {
        "" => Some(repository),
        within => Some(format!("{repository}//{within}")),
    }
}

/// What a project is known by on every host (ADR 0023): its `upstream`, else
/// `origin`, else first remote, normalised, else its repository's first commit, which every copy shares,
/// then its folder within the repository when it is not the top, so one
/// package of a monorepo stays a project of its own. A folder outside git has
/// none.
pub fn project_identity(path: &str) -> Option<String> {
    if !Path::new(path).exists() {
        return None;
    }
    let repo = match git2::Repository::discover(path) {
        Ok(repo) => repo,
        Err(error) if error.code() == git2::ErrorCode::NotFound => return None,
        Err(_) => return project_identity_via_git(path),
    };
    let repository = match identity_url_in(&repo) {
        Some(url) => normalized_remote(&url),
        None => root_commit_in(path, &repo)?,
    };
    match repo_subdir_prefix(&repo, path) {
        Some(within) => Some(format!("{repository}//{within}")),
        None => Some(repository),
    }
}

/// Resolves a project folder to either a single git repository identity or up to
/// [`MAX_CHILD_REPOS`] immediate child repositories (skipping hidden folders and symlinks).
pub fn project_identities(path: &str) -> Option<ProjectIdentities> {
    if let Some(identity) = project_identity(path) {
        return Some(ProjectIdentities::Single(identity));
    }
    let entries = std::fs::read_dir(path).ok()?;
    let mut candidates: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if name.starts_with('.') {
                return None;
            }
            let child_path = entry.path();
            let meta = std::fs::symlink_metadata(&child_path).ok()?;
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return None;
            }
            if std::fs::symlink_metadata(child_path.join(".git")).is_err() {
                return None;
            }
            Some((name, child_path))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    candidates.truncate(MAX_CHILD_REPOS);
    let children: Vec<ChildRepo> = candidates
        .into_iter()
        .filter_map(|(name, child_path)| {
            let identity = project_identity(&child_path.to_string_lossy())?;
            Some(ChildRepo {
                rel_path: name.clone(),
                name,
                identity,
            })
        })
        .collect();
    (!children.is_empty()).then_some(ProjectIdentities::Children(children))
}

/// The repository's origin and its current branch, which a new pull request
/// comes from.
pub async fn origin_and_branch(repo: String) -> Result<(String, String), String> {
    run_blocking(move || -> Result<(String, String), String> {
        let r = open_repo(&repo)?;
        let remote_url = r
            .find_remote("origin")
            .map_err(|e| e.message().to_string())?
            .url()
            .map_err(|e| e.message().to_string())?
            .to_string();

        let branch = r
            .head()
            .ok()
            .and_then(|h| h.shorthand().ok().map(String::from))
            .ok_or("no current branch (detached HEAD?)")?;

        Ok((remote_url.trim().to_owned(), branch))
    })
    .await
}

/// Fetch a single remote when `remote` is set, otherwise `--all`. Always
/// passes `--prune` so stale remote-tracking branches get reaped — this
/// matches lazygit's default and avoids the "branch shows up after it was
/// deleted upstream" trap.
pub async fn git_fetch(repo: String, remote: Option<String>) -> Result<String, String> {
    run_blocking(move || -> Result<String, String> {
        let out = match remote {
            Some(r) if !r.is_empty() => {
                git_ok(&repo, &["fetch", "--prune", "--end-of-options", &r])?
            }
            _ => git_ok(&repo, &["fetch", "--all", "--prune"])?,
        };
        Ok(out)
    })
    .await
}

const GIT_TIMEOUT: Duration = Duration::from_secs(10);
const GIT_OUTPUT_LIMIT: usize = 1024 * 1024;

/// The URL of every remote of the repository `path` is in. A folder that is
/// not in one but holds repositories gets the remotes of those.
pub fn remote_urls(path: &Path) -> Vec<String> {
    if let Some(urls) = urls_of(path) {
        return urls;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    let mut urls: Vec<String> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|child| child.join(".git").exists())
        .filter_map(|child| urls_of(&child))
        .flatten()
        .collect();
    urls.sort();
    urls.dedup();
    urls
}

/// None when `repo` is not inside a repository.
fn urls_of(repo: &Path) -> Option<Vec<String>> {
    let listed = crate::Git::at(repo)
        .timeout(GIT_TIMEOUT)
        .limit(GIT_OUTPUT_LIMIT)
        .text(&["remote", "-v"])
        .ok()?;
    Some(
        listed
            .lines()
            .filter_map(|line| line.strip_suffix(" (fetch)")?.split_once('\t'))
            .map(|(_, url)| with_real_ssh_host(url, ssh_hostname))
            .collect(),
    )
}

/// A remote such as `git@github-work:org/repo` names a host alias from
/// ~/.ssh/config; this swaps in the host it stands for, so a plugin can tell
/// which service the remote lives on.
pub fn with_real_ssh_host(remote_url: &str, resolve: impl Fn(&str) -> Option<String>) -> String {
    if let Ok(mut parsed) = url::Url::parse(remote_url) {
        if !matches!(parsed.scheme(), "ssh" | "git+ssh") {
            return remote_url.to_owned();
        }
        let Some(real) = parsed.host_str().and_then(&resolve) else {
            return remote_url.to_owned();
        };
        return match parsed.set_host(Some(&real)) {
            Ok(()) => parsed.into(),
            Err(_) => remote_url.to_owned(),
        };
    }
    let Some((user_host, path)) = remote_url.split_once(':') else {
        return remote_url.to_owned();
    };
    if user_host.contains('/') {
        return remote_url.to_owned();
    }
    let (user, host) = match user_host.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, user_host),
    };
    let Some(real) = resolve(host) else {
        return remote_url.to_owned();
    };
    match user {
        Some(user) => format!("{user}@{real}:{path}"),
        None => format!("{real}:{path}"),
    }
}

/// `ssh -G` prints the settings ssh would use for a host without connecting.
fn ssh_hostname(host: &str) -> Option<String> {
    if host.starts_with('-') {
        return None;
    }
    let mut command = sikemux_process::user_environment::command("ssh");
    command.args(["-G", host]);
    let output =
        sikemux_process::run(&mut command, None, GIT_TIMEOUT, GIT_OUTPUT_LIMIT, None).ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("hostname "))
        .map(str::to_owned)
        .filter(|real| real != host)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_repository_on_bitbucket_is_the_same_project_over_its_new_ssh_host() {
        assert_eq!(
            super::normalized_remote("git@ssh.bitbucket.org:team/repo.git"),
            super::normalized_remote("git@bitbucket.org:team/repo.git"),
        );
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        let out = sikemux_process::user_environment::command("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn root_commit_handles_non_git_single_multi_and_replaced_repos() {
        let root = std::env::temp_dir().join(format!(
            "sikemux-root-commit-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path_str = root.to_string_lossy().into_owned();

        assert_eq!(super::root_commit(&path_str), None);

        git(&root, &["init", "-q"]);
        assert_eq!(super::root_commit(&path_str), None);

        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        git(&root, &["add", "a.txt"]);
        git(&root, &["commit", "-q", "-m", "first"]);
        let first = super::root_commit(&path_str).expect("single commit root");

        std::fs::write(root.join("b.txt"), "two\n").unwrap();
        git(&root, &["add", "b.txt"]);
        git(&root, &["commit", "-q", "-m", "second"]);
        assert_eq!(
            super::root_commit(&path_str).as_deref(),
            Some(first.as_str())
        );
        // Second call hits the validated cache.
        assert_eq!(
            super::root_commit(&path_str).as_deref(),
            Some(first.as_str())
        );

        // Replacing the directory with a brand-new repo invalidates the cached OID.
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        std::fs::write(root.join("c.txt"), "brand new\n").unwrap();
        git(&root, &["add", "c.txt"]);
        git(&root, &["commit", "-q", "-m", "fresh root"]);
        std::fs::write(root.join("d.txt"), "second\n").unwrap();
        git(&root, &["add", "d.txt"]);
        git(&root, &["commit", "-q", "-m", "fresh second"]);
        let fresh = super::root_commit(&path_str).expect("fresh repo root");
        assert_ne!(fresh, first);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn root_commit_distinguishes_orphan_worktrees_and_unrelated_merges() {
        let base = std::env::temp_dir().join(format!(
            "sikemux-root-commit-orphan-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let main_dir = base.join("repo");
        let orphan_wt = base.join("orphan-wt");
        std::fs::create_dir_all(&main_dir).unwrap();
        let main_str = main_dir.to_string_lossy().into_owned();
        let orphan_str = orphan_wt.to_string_lossy().into_owned();

        git(&main_dir, &["init", "-q", "-b", "main"]);
        std::fs::write(main_dir.join("main1.txt"), "m1\n").unwrap();
        git(&main_dir, &["add", "main1.txt"]);
        git(&main_dir, &["commit", "-q", "-m", "main root"]);
        std::fs::write(main_dir.join("main2.txt"), "m2\n").unwrap();
        git(&main_dir, &["add", "main2.txt"]);
        git(&main_dir, &["commit", "-q", "-m", "main second"]);
        let main_root = super::root_commit(&main_str).expect("main root");

        // Create a multi-commit orphan branch in a linked worktree sharing the same common_dir.
        git(
            &main_dir,
            &[
                "worktree",
                "add",
                "--orphan",
                "-b",
                "pr-assets",
                &orphan_str,
            ],
        );
        std::fs::write(orphan_wt.join("asset1.txt"), "a1\n").unwrap();
        git(&orphan_wt, &["add", "asset1.txt"]);
        git(&orphan_wt, &["commit", "-q", "-m", "orphan root"]);
        let orphan_root_1 = super::root_commit(&orphan_str).expect("orphan single commit root");
        std::fs::write(orphan_wt.join("asset2.txt"), "a2\n").unwrap();
        git(&orphan_wt, &["add", "asset2.txt"]);
        git(&orphan_wt, &["commit", "-q", "-m", "orphan second"]);
        let orphan_root = super::root_commit(&orphan_str).expect("orphan multi commit root");

        assert_eq!(orphan_root, orphan_root_1);
        assert_ne!(
            orphan_root, main_root,
            "orphan worktree must not return main's cached root"
        );
        assert_eq!(
            super::root_commit(&main_str).as_deref(),
            Some(main_root.as_str())
        );

        // Merging unrelated histories changes the root set and must invalidate the cache.
        git(
            &orphan_wt,
            &[
                "merge",
                "--allow-unrelated-histories",
                "-q",
                "-m",
                "merge main into orphan",
                "main",
            ],
        );
        let expected_min = main_root.min(orphan_root.clone());
        assert_eq!(
            super::root_commit(&orphan_str).as_deref(),
            Some(expected_min.as_str())
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn project_identity_resolves_remotes_subdirs_worktrees_and_non_git_in_process() {
        let base = std::env::temp_dir().join(format!(
            "sikemux-project-identity-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let plain = base.join("plain");
        let repo = base.join("mono");
        let pkg = repo.join("packages/web");
        let worktree = base.join("mono-wt");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(&pkg).unwrap();

        let plain_str = plain.to_string_lossy().into_owned();
        let missing_str = base.join("does-not-exist").to_string_lossy().into_owned();
        let repo_str = repo.to_string_lossy().into_owned();
        let pkg_str = pkg.to_string_lossy().into_owned();
        let git_dir_str = repo.join(".git").to_string_lossy().into_owned();

        assert_eq!(super::identity_url(&plain_str), None);
        assert_eq!(super::project_identity(&plain_str), None);
        assert_eq!(super::identity_url(&missing_str), None);
        assert_eq!(super::project_identity(&missing_str), None);

        git(&repo, &["init", "-q", "-b", "main"]);
        // Unborn repo with no remotes has no identity.
        assert_eq!(super::project_identity(&repo_str), None);

        std::fs::write(pkg.join("index.ts"), "export const x = 1;\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "initial"]);

        // Without remotes, falls back to root commit + subdir prefix.
        let root = super::root_commit(&repo_str).expect("root commit");
        assert_eq!(
            super::project_identity(&repo_str).as_deref(),
            Some(root.as_str())
        );
        assert_eq!(
            super::project_identity(&pkg_str),
            Some(format!("{root}//packages/web"))
        );

        // Alphabetically first remote when neither `upstream` nor `origin` exists.
        git(
            &repo,
            &[
                "remote",
                "add",
                "zebra",
                "https://github.com/acme/zebra.git",
            ],
        );
        git(
            &repo,
            &[
                "remote",
                "add",
                "alpha",
                "https://github.com/acme/alpha.git",
            ],
        );
        assert_eq!(
            super::identity_url(&repo_str).as_deref(),
            Some("https://github.com/acme/alpha.git")
        );
        assert_eq!(
            super::project_identity(&repo_str).as_deref(),
            Some("github.com/acme/alpha")
        );
        assert_eq!(
            super::project_identity(&pkg_str).as_deref(),
            Some("github.com/acme/alpha//packages/web")
        );

        // `origin` beats alphabetical remotes.
        git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/mono.git",
            ],
        );
        assert_eq!(
            super::identity_url(&repo_str).as_deref(),
            Some("https://github.com/acme/mono.git")
        );
        assert_eq!(
            super::project_identity(&repo_str).as_deref(),
            Some("github.com/acme/mono")
        );

        // `upstream` beats `origin`.
        git(
            &repo,
            &[
                "remote",
                "add",
                "upstream",
                "https://github.com/upstream-org/mono.git",
            ],
        );
        assert_eq!(
            super::identity_url(&repo_str).as_deref(),
            Some("https://github.com/upstream-org/mono.git")
        );
        assert_eq!(
            super::project_identity(&repo_str).as_deref(),
            Some("github.com/upstream-org/mono")
        );
        assert_eq!(
            super::project_identity(&pkg_str).as_deref(),
            Some("github.com/upstream-org/mono//packages/web")
        );
        // Inside `.git/` returns repository identity without a `//.git` prefix.
        assert_eq!(
            super::project_identity(&git_dir_str).as_deref(),
            Some("github.com/upstream-org/mono")
        );

        // Linked worktree and subdir inside linked worktree match main checkout identity.
        let wt_str = worktree.to_string_lossy().into_owned();
        git(
            &repo,
            &["worktree", "add", "-q", "-b", "wt-branch", &wt_str],
        );
        let wt_pkg_str = worktree.join("packages/web").to_string_lossy().into_owned();
        assert_eq!(
            super::identity_url(&wt_str).as_deref(),
            Some("https://github.com/upstream-org/mono.git")
        );
        assert_eq!(
            super::project_identity(&wt_str).as_deref(),
            Some("github.com/upstream-org/mono")
        );
        assert_eq!(
            super::project_identity(&wt_pkg_str).as_deref(),
            Some("github.com/upstream-org/mono//packages/web")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn project_identities_discovers_more_than_twenty_child_repos_without_truncation() {
        let base = std::env::temp_dir().join(format!(
            "sikemux-child-repos-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();

        let mut expected_names: Vec<String> = (0..23).map(|i| format!("svc-{i:02}")).collect();
        expected_names.push("user-service".into());
        expected_names.push("wallet-service".into());

        for name in &expected_names {
            let child = base.join(name);
            std::fs::create_dir_all(&child).unwrap();
            git(&child, &["init", "-q", "-b", "main"]);
            git(
                &child,
                &[
                    "remote",
                    "add",
                    "origin",
                    &format!("https://github.com/swishx/{name}.git"),
                ],
            );
        }

        let found = super::project_identities(&base.to_string_lossy());
        let Some(super::ProjectIdentities::Children(children)) = found else {
            panic!("expected ProjectIdentities::Children, got {found:?}");
        };
        assert_eq!(children.len(), expected_names.len());
        let found_names: Vec<&str> = children.iter().map(|c| c.name.as_str()).collect();
        assert!(found_names.contains(&"user-service"));
        assert!(found_names.contains(&"wallet-service"));
        assert_eq!(
            children
                .iter()
                .find(|c| c.name == "wallet-service")
                .map(|c| (c.rel_path.as_str(), c.identity.as_str())),
            Some(("wallet-service", "github.com/swishx/wallet-service"))
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
