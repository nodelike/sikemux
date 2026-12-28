use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `bytes` to `path` through a rename, so a reader sees the old file or the
/// whole new one, never half of it. A `private` file is readable only by this user,
/// as is any folder this call creates for it.
pub fn write_atomic(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    write_whole(path, bytes, private, true)
}

/// [`write_atomic`] without waiting for the disk, for a file whose loss to a power cut
/// costs little: it is still whole or not there at all.
pub fn write_atomic_unsynced(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    write_whole(path, bytes, private, false)
}

/// Options that make a new file only its owner can open. Windows keeps Sikemux's folders to
/// their owner already.
pub fn private_options() -> OpenOptions {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// Makes `path` empty, or empties it, for its owner alone to open.
pub fn create_private(path: &Path) -> io::Result<fs::File> {
    private_options()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
}

/// Makes `path` and the folders above it that are missing, each for its owner alone.
pub fn private_folder(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Makes the SQLite database at `path` and its folder for their owner alone when they are
/// missing. SQLite gives the files it keeps beside a database the database's own mode. One
/// already there is not opened, since closing it here would drop the locks this process holds.
pub fn private_database(path: &Path) -> io::Result<()> {
    if let Some(folder) = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    {
        private_folder(folder)?;
    }
    match private_options().write(true).create_new(true).open(path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(()),
    }
}

/// Takes what is at and under `path` from every other user, following no link. What cannot be
/// changed is left as it is.
#[cfg(unix)]
pub fn make_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_symlink() {
        return;
    }
    let mode = meta.permissions().mode();
    if mode & 0o077 != 0 {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode & !0o077));
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            make_private(&entry.path());
        }
    }
}

fn write_whole(path: &Path, bytes: &[u8], private: bool, synced: bool) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if private {
        private_folder(parent)?;
    } else {
        fs::create_dir_all(parent)?;
    }
    let staging = staging_path(parent, path);
    let mut options = if private {
        private_options()
    } else {
        OpenOptions::new()
    };
    options.write(true).create_new(true);
    let written = options.open(&staging).and_then(|mut file| {
        file.write_all(bytes)?;
        if synced {
            file.sync_all()?;
        }
        Ok(())
    });
    let result = written.and_then(|()| fs::rename(&staging, path));
    if result.is_err() {
        let _ = fs::remove_file(&staging);
    }
    result
}

/// What `path` holds, by `parse`: `Ok(None)` when there is no file, and an error when there
/// is one that cannot be read or parsed, so the caller never writes over it as if empty.
pub fn read_parsed<T, E: std::fmt::Display>(
    path: &Path,
    parse: impl FnOnce(&[u8]) -> Result<T, E>,
) -> Result<Option<T>, String> {
    let unreadable =
        |error: &dyn std::fmt::Display| format!("{} cannot be read: {error}", path.display());
    match fs::read(path) {
        Ok(bytes) => parse(&bytes).map(Some).map_err(|error| unreadable(&error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unreadable(&error)),
    }
}

/// What a file only Sikemux writes holds, by `parse`, or `None` when there is none yet. One
/// that cannot be read is first moved aside to `<file>.unreadable-<when>`, so the next write
/// does not destroy what it held.
pub fn read_or_set_aside<T, E: std::fmt::Display>(
    path: &Path,
    parse: impl FnOnce(&[u8]) -> Result<T, E>,
) -> Option<T> {
    read_parsed(path, parse).unwrap_or_else(|why| {
        set_aside(path, &why);
        None
    })
}

/// Moves a file that cannot be used to `<file>.unreadable-<when>`, and says so.
pub fn set_aside(path: &Path, why: &str) {
    let mut aside = path.as_os_str().to_owned();
    aside.push(format!(".unreadable-{}", crate::clock::epoch_ms()));
    let aside = PathBuf::from(aside);
    match fs::rename(path, &aside) {
        Ok(()) => eprintln!("sikemux: {why}; it was kept as {}", aside.display()),
        Err(error) => eprintln!("sikemux: {why}; it could not be moved aside either: {error}"),
    }
}

/// The top of the git checkout `dir` is in: the nearest folder at or above it that holds
/// a `.git`, whether that is a folder or a linked worktree's file.
pub fn repo_root(dir: &Path) -> Option<&Path> {
    dir.ancestors()
        .find(|ancestor| ancestor.join(".git").exists())
}

/// `path` made absolute with links followed. On Windows this leaves off the `\\?\` prefix
/// std adds, which cmd.exe, git and node refuse in a working folder.
#[allow(clippy::disallowed_methods)]
pub fn real_path(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    #[cfg(windows)]
    return dunce::canonicalize(path);
    #[cfg(not(windows))]
    fs::canonicalize(path)
}

/// `path`, taken from `project` with links followed, or `None` when that leads
/// outside the project.
pub fn confine_to_project(project: &str, path: &str) -> std::io::Result<Option<PathBuf>> {
    let root = real_path(project)?;
    let target = real_path(root.join(path))?;
    Ok(target.starts_with(&root).then_some(target))
}

/// The folder under Sikemux's data directory where per-agent temporary files live.
pub const AGENT_TEMP_DIR: &str = "temp";

/// Short disk-backed parent on Linux (`/var/tmp/smx-<uid>`) so per-agent `TMPDIR` paths stay
/// well below Linux's 108-byte `SUN_LEN` Unix socket limit (needed by `sccache` and tests).
#[cfg(target_os = "linux")]
pub fn short_agent_temp_parent() -> Option<PathBuf> {
    if !crate::machine::var_tmp_on_disk() {
        return None;
    }
    // SAFETY: `geteuid` has no preconditions and always returns the process's effective UID.
    let uid = unsafe { libc::geteuid() };
    Some(PathBuf::from(format!("/var/tmp/smx-{uid}")))
}

#[cfg(not(target_os = "linux"))]
pub fn short_agent_temp_parent() -> Option<PathBuf> {
    None
}

#[cfg(target_os = "linux")]
fn is_owned_private_dir(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    // SAFETY: `geteuid` has no preconditions.
    let uid = unsafe { libc::geteuid() };
    meta.file_type().is_dir() && meta.uid() == uid && (meta.mode() & 0o077) == 0
}

#[cfg(target_os = "linux")]
fn ensure_owned_private_dir(path: &Path) -> bool {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    if let Err(err) = fs::DirBuilder::new().mode(0o700).create(path) {
        if err.kind() != io::ErrorKind::AlreadyExists {
            return false;
        }
        // Tighten an already-existing dir owned by this user (never following a symlink).
        if let Ok(meta) = fs::symlink_metadata(path) {
            // SAFETY: `geteuid` has no preconditions.
            let uid = unsafe { libc::geteuid() };
            if meta.file_type().is_dir() && meta.uid() == uid && (meta.mode() & 0o077) != 0 {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
            }
        }
    }
    is_owned_private_dir(path)
}

/// Creates a per-agent disk-backed temp folder, preferring `/var/tmp/smx-<uid>/<agent_id>` on
/// Linux to stay under `SUN_LEN`, and falling back to `<data_dir>/temp/<agent_id>`.
pub fn create_agent_temp_dir(data_dir: Option<&Path>, agent_id: &str) -> Option<PathBuf> {
    if !is_single_normal_component(agent_id) {
        return None;
    }
    #[cfg(target_os = "linux")]
    if let Some(parent) =
        short_agent_temp_parent().filter(|parent| ensure_owned_private_dir(parent))
    {
        let folder = parent.join(agent_id);
        if private_folder(&folder).is_ok() {
            return Some(folder);
        }
    }
    let folder = data_dir?.join(AGENT_TEMP_DIR).join(agent_id);
    fs::create_dir_all(&folder).ok()?;
    Some(folder)
}

/// Removes a closed agent's temporary folder from both the short Linux parent and `data_dir`.
pub fn remove_agent_temp_dir(data_dir: Option<&Path>, agent_id: &str) {
    if !is_single_normal_component(agent_id) {
        return;
    }
    #[cfg(target_os = "linux")]
    if let Some(parent) = short_agent_temp_parent().filter(|parent| is_owned_private_dir(parent)) {
        let _ = fs::remove_dir_all(parent.join(agent_id));
    }
    if let Some(data) = data_dir {
        let _ = fs::remove_dir_all(data.join(AGENT_TEMP_DIR).join(agent_id));
    }
}

/// The temporary roots Sikemux tools allow: `std::env::temp_dir()` when present, `/tmp` on Unix,
/// and the calling agent's own temp folder when `agent_id` is given.
pub fn temp_roots_for(agent_id: Option<&str>) -> Vec<PathBuf> {
    let env_temp = std::env::temp_dir();
    let data_dir = crate::paths::data_dir();
    temp_roots_with(&env_temp, data_dir.as_deref(), agent_id)
}

pub fn temp_roots_with(
    env_temp: &Path,
    data_dir: Option<&Path>,
    agent_id: Option<&str>,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_dir = |candidate: &Path| {
        if let Ok(real) = real_path(candidate) {
            if real.is_dir() && !roots.contains(&real) {
                roots.push(real);
            }
        }
    };
    push_dir(env_temp);
    #[cfg(unix)]
    push_dir(Path::new("/tmp"));
    if let Some(agent_id) = agent_id.filter(|id| is_single_normal_component(id)) {
        let mut push_agent_dir = |parent_path: PathBuf| {
            if let Ok(parent) = real_path(&parent_path) {
                if let Ok(agent_dir) = real_path(parent.join(agent_id)) {
                    if agent_dir.is_dir()
                        && agent_dir.starts_with(&parent)
                        && agent_dir != parent
                        && !roots.contains(&agent_dir)
                    {
                        roots.push(agent_dir);
                    }
                }
            }
        };
        if let Some(data) = data_dir {
            push_agent_dir(data.join(AGENT_TEMP_DIR));
        }
        #[cfg(target_os = "linux")]
        if let Some(parent) =
            short_agent_temp_parent().filter(|parent| is_owned_private_dir(parent))
        {
            push_agent_dir(parent);
        }
    }
    roots
}

/// A writable temp directory, falling back to `/tmp` on Unix when `TMPDIR` points somewhere gone.
pub fn usable_temp_dir() -> PathBuf {
    let temp = std::env::temp_dir();
    if temp.is_dir() {
        return temp;
    }
    #[cfg(unix)]
    {
        let fallback = PathBuf::from("/tmp");
        if fallback.is_dir() {
            return fallback;
        }
    }
    temp
}

/// Whether an inherited `TMPDIR` came from a Sikemux per-agent temp folder or points somewhere gone.
pub fn should_clear_inherited_tmpdir(tmpdir: &Path, data_dir: Option<&Path>) -> bool {
    if tmpdir.as_os_str().is_empty() || !tmpdir.is_dir() {
        return true;
    }
    let under_parent = |parent: &Path| {
        tmpdir.starts_with(parent)
            || matches!(
                (real_path(tmpdir), real_path(parent)),
                (Ok(real_tmpdir), Ok(real_parent)) if real_tmpdir.starts_with(&real_parent)
            )
    };
    if let Some(parent) = short_agent_temp_parent() {
        if under_parent(&parent) {
            return true;
        }
    }
    let Some(data) = data_dir else {
        return false;
    };
    under_parent(&data.join(AGENT_TEMP_DIR))
}

/// Clears `CLAUDE_CODE_TMPDIR` and any `TMPDIR` inherited from a Sikemux agent or a deleted folder,
/// while leaving a valid system `TMPDIR` (such as macOS's `/var/folders/...`) intact.
#[cfg(unix)]
pub fn forget_stale_tmpdir() {
    let data_dir = crate::paths::data_dir();
    if let Some(claude_tmp) = std::env::var_os("CLAUDE_CODE_TMPDIR") {
        if should_clear_inherited_tmpdir(Path::new(&claude_tmp), data_dir.as_deref()) {
            std::env::remove_var("CLAUDE_CODE_TMPDIR");
        }
    }
    if let Some(tmpdir) = std::env::var_os("TMPDIR") {
        if should_clear_inherited_tmpdir(Path::new(&tmpdir), data_dir.as_deref()) {
            std::env::remove_var("TMPDIR");
        }
    }
}

/// Lifts the open-file limit, which launchd sets to 256: windows, WebViews, sockets,
/// terminals, watchers and Metal libraries hold files, and past the limit system bundles,
/// git, new terminals and file reads fail with "Too many open files".
#[cfg(unix)]
pub fn raise_open_file_limit() {
    // SAFETY: `rlimit` is a plain C struct, valid as zeroes, and both calls only touch it.
    unsafe {
        let mut limit = std::mem::zeroed::<libc::rlimit>();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
            return;
        }
        // macOS refuses a limit above its per-process ceiling, so smaller ones are tried next.
        for wanted in [131_072, 65_536, 16_384, 10_240] {
            let wanted = match limit.rlim_max {
                libc::RLIM_INFINITY => wanted,
                hard => wanted.min(hard),
            };
            if wanted <= limit.rlim_cur {
                return;
            }
            let raised = libc::rlimit {
                rlim_cur: wanted,
                rlim_max: limit.rlim_max,
            };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &raised) == 0 {
                return;
            }
        }
    }
}

fn is_single_normal_component(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_none()
}

/// An output file path the agent gave, which may not exist yet and must resolve inside its project
/// or the system temp folder.
pub fn confine_output_path(project: &str, path: &str) -> Result<PathBuf, String> {
    confine_output_path_for(project, path, "screenshot")
}

/// Confines an agent-provided output file path inside the project or system temp folder,
/// rejecting `..` traversal, directories, outside paths, and symlink targets (existing or dangling).
pub fn confine_output_path_for(project: &str, path: &str, label: &str) -> Result<PathBuf, String> {
    use std::path::Component;
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.ends_with('/')
        || trimmed.ends_with('\\')
    {
        return Err(format!(
            "{label} path must name a file inside the project or temp folder"
        ));
    }
    let project_root =
        real_path(project).map_err(|error| format!("project path is unavailable: {error}"))?;
    let expanded = crate::paths::expand_home(trimmed);
    if expanded
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!(
            "{label} path must be inside the project or temp folder"
        ));
    }
    let (candidate, allowed_roots) = if expanded.is_absolute() {
        let mut roots = vec![project_root];
        for temp_root in temp_roots_for(None) {
            if !roots.contains(&temp_root) {
                roots.push(temp_root);
            }
        }
        (expanded, roots)
    } else {
        let candidate = project_root.join(&expanded);
        (candidate, vec![project_root])
    };
    let in_allowed_root = |path: &Path| {
        allowed_roots.iter().all(|root| path != root)
            && allowed_roots.iter().any(|root| path.starts_with(root))
    };
    let in_or_eq_allowed_root =
        |path: &Path| allowed_roots.iter().any(|root| path.starts_with(root));
    if let Ok(meta) = fs::symlink_metadata(&candidate) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "{label} path must not target a symlink ({})",
                candidate.display()
            ));
        }
        if meta.is_dir() {
            return Err(format!("{} is a directory", candidate.display()));
        }
        let real =
            real_path(&candidate).map_err(|error| format!("invalid {label} path: {error}"))?;
        if real.is_dir() {
            return Err(format!("{} is a directory", candidate.display()));
        }
        if !in_allowed_root(&real) {
            return Err(format!(
                "{label} path must be inside the project or temp folder"
            ));
        }
        return Ok(real);
    }
    let Some(existing) = candidate
        .ancestors()
        .skip(1)
        .find(|ancestor| fs::symlink_metadata(ancestor).is_ok())
    else {
        return Err(format!(
            "{label} path must be inside the project or temp folder"
        ));
    };
    let real_existing =
        real_path(existing).map_err(|error| format!("invalid {label} path: {error}"))?;
    if !in_or_eq_allowed_root(&real_existing) {
        return Err(format!(
            "{label} path must be inside the project or temp folder"
        ));
    }
    let tail = candidate
        .strip_prefix(existing)
        .map_err(|_| format!("{label} path must be inside the project or temp folder"))?;
    let mut target = real_existing;
    let mut saw_normal = false;
    for component in tail.components() {
        match component {
            Component::Normal(part) => {
                target.push(part);
                saw_normal = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "{label} path must be inside the project or temp folder"
                ));
            }
        }
    }
    if !saw_normal || !in_allowed_root(&target) {
        return Err(format!(
            "{label} path must name a file inside the project or temp folder"
        ));
    }
    Ok(target)
}

fn staging_path(parent: &Path, path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

pub fn rebase_path(path: &Path, old_root: &Path, new_root: &Path) -> Option<PathBuf> {
    let suffix = path.strip_prefix(old_root).ok()?;
    if suffix.as_os_str().is_empty() {
        Some(new_root.to_path_buf())
    } else {
        Some(new_root.join(suffix))
    }
}

pub fn rebase_path_str(path: &str, old_root: &Path, new_root: &Path) -> Option<String> {
    rebase_path(Path::new(path), old_root, new_root)
        .map(|rebased| rebased.to_string_lossy().into_owned())
}

pub fn rebase_project_path(
    path: &Path,
    old_root: &Path,
    new_root: &Path,
    old_worktrees: &Path,
    new_worktrees: &Path,
) -> Option<PathBuf> {
    rebase_path(path, old_root, new_root)
        .or_else(|| rebase_path(path, old_worktrees, new_worktrees))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_roots_keep_unix_tmp_when_env_tmpdir_is_elsewhere_or_deleted() {
        let separate = tempfile::tempdir().unwrap();
        let separate_real = real_path(separate.path()).unwrap();
        let roots = temp_roots_with(separate.path(), None, None);
        assert!(roots.contains(&separate_real), "{roots:?}");
        #[cfg(unix)]
        {
            let tmp_real = real_path("/tmp").unwrap();
            assert!(roots.contains(&tmp_real), "{roots:?}");
        }

        let deleted = separate.path().join("gone-agent-tmpdir");
        let roots = temp_roots_with(&deleted, None, None);
        #[cfg(unix)]
        {
            let tmp_real = real_path("/tmp").unwrap();
            assert!(roots.contains(&tmp_real), "{roots:?}");
        }
        assert!(!roots.iter().any(|root| root == &deleted), "{roots:?}");
    }

    #[test]
    fn temp_roots_include_only_calling_agent_temp_dir_and_reject_traversal() {
        let data = tempfile::tempdir().unwrap();
        let own = data.path().join(AGENT_TEMP_DIR).join("agent-a");
        let other = data.path().join(AGENT_TEMP_DIR).join("agent-b");
        fs::create_dir_all(&own).unwrap();
        fs::create_dir_all(&other).unwrap();
        let own_real = real_path(&own).unwrap();
        let other_real = real_path(&other).unwrap();

        let roots = temp_roots_with(
            &data.path().join("missing"),
            Some(data.path()),
            Some("agent-a"),
        );
        assert!(roots.contains(&own_real), "{roots:?}");
        assert!(!roots.contains(&other_real), "{roots:?}");

        for bad in ["", ".", "..", "../agent-b", "agent-a/nested"] {
            let roots = temp_roots_with(&data.path().join("missing"), Some(data.path()), Some(bad));
            assert!(!roots.contains(&own_real), "bad={bad} roots={roots:?}");
            assert!(!roots.contains(&other_real), "bad={bad} roots={roots:?}");
        }
    }

    #[test]
    fn inherited_tmpdir_check_scrubs_agent_and_deleted_dirs_but_preserves_system_tmpdir() {
        let data = tempfile::tempdir().unwrap();
        let agent_tmp = data.path().join(AGENT_TEMP_DIR).join("agent-old");
        fs::create_dir_all(&agent_tmp).unwrap();
        #[cfg(unix)]
        let system_tmp = tempfile::tempdir_in("/tmp").unwrap();
        #[cfg(not(unix))]
        let system_tmp = tempfile::tempdir().unwrap();
        let deleted_tmp = system_tmp.path().join("removed");

        assert!(should_clear_inherited_tmpdir(&agent_tmp, Some(data.path())));
        assert!(should_clear_inherited_tmpdir(
            &deleted_tmp,
            Some(data.path())
        ));
        assert!(!should_clear_inherited_tmpdir(
            system_tmp.path(),
            Some(data.path())
        ));
    }

    #[test]
    fn confine_output_path_for_blocks_traversal_outside_and_symlinks() {
        let project = tempfile::tempdir().unwrap();
        let project_str = project.path().to_str().unwrap();

        let ok = confine_output_path_for(project_str, "out/report.pdf", "PDF export").unwrap();
        assert!(ok.ends_with("out/report.pdf"));

        assert!(confine_output_path_for(project_str, "../escape.pdf", "PDF export").is_err());

        #[cfg(unix)]
        {
            assert!(
                confine_output_path_for(project_str, "/etc/sikemux-nope.pdf", "PDF export")
                    .is_err()
            );

            let outside = tempfile::tempdir().unwrap();
            let outside_file = outside.path().join("secret.pdf");
            fs::write(&outside_file, b"x").unwrap();
            let link = project.path().join("link.pdf");
            std::os::unix::fs::symlink(&outside_file, &link).unwrap();
            assert!(confine_output_path_for(project_str, "link.pdf", "PDF export").is_err());

            let dangling = project.path().join("dangling.pdf");
            std::os::unix::fs::symlink(Path::new("/etc/sikemux-missing.pdf"), &dangling).unwrap();
            assert!(confine_output_path_for(project_str, "dangling.pdf", "PDF export").is_err());

            let dir_link = project.path().join("dir_link");
            std::os::unix::fs::symlink(Path::new("/etc"), &dir_link).unwrap();
            assert!(
                confine_output_path_for(project_str, "dir_link/escape.pdf", "PDF export").is_err()
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_agent_temp_dir_stays_short_for_unix_sockets_and_cleans_up() {
        let data = tempfile::tempdir().unwrap();
        let agent_id = format!("agent-{:032x}", std::process::id());
        let created = create_agent_temp_dir(Some(data.path()), &agent_id).unwrap();
        assert!(created.is_dir());
        if let Some(parent) = short_agent_temp_parent() {
            assert!(
                created.starts_with(&parent),
                "expected {} under {}",
                created.display(),
                parent.display()
            );
            assert!(
                created.as_os_str().len() <= 64,
                "expected short Linux TMPDIR under SUN_LEN headroom, got {} ({} bytes)",
                created.display(),
                created.as_os_str().len()
            );
            assert!(should_clear_inherited_tmpdir(&created, None));
            let roots = temp_roots_with(&data.path().join("missing"), None, Some(&agent_id));
            let created_real = real_path(&created).unwrap();
            assert!(roots.contains(&created_real), "{roots:?}");
        }
        remove_agent_temp_dir(Some(data.path()), &agent_id);
        assert!(!created.exists());
    }
}
