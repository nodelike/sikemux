//! A new checkout's build and package folders start as copy-on-write clones
//! of the main checkout's, so its first build redoes only what differs. A
//! clone costs no disk until one side changes a file, and goes when the
//! checkout does. Where there is no cheap clone, installed packages are linked
//! to the main checkout's instead.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};

use super::included;
use crate::git::Git;

#[cfg(any(target_os = "macos", target_os = "linux"))]
use clone::bring;

pub const CLONING_PREFIX: &str = ".sikemux-cloning-";
const ROOTED_IN_PLACE: [&str; 2] = ["pyvenv.cfg", "CMakeCache.txt"];
const CARGO_OUTPUT: &str = ".rustc_info.json";
const NODE_MODULES: &str = "node_modules";
const LOCKFILES: [&str; 5] = [
    "pnpm-lock.yaml",
    "package-lock.json",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
];

pub fn seed_in_background(main: &Path, tree: &Path) {
    let (main, tree) = (main.to_path_buf(), tree.to_path_buf());
    let _ = std::thread::Builder::new()
        .name("sikemux-warm".into())
        .spawn(move || seed(&main, &tree));
}

pub fn seed(main: &Path, tree: &Path) {
    let (Some(ignored), Some(staging)) = (ignored_folders(main), staging_of(tree)) else {
        return;
    };
    let folders: Vec<PathBuf> = chosen(main, tree, &ignored, &included(main))
        .into_iter()
        .filter(|folder| tree.join(folder).symlink_metadata().is_err())
        .collect();
    if folders.is_empty() {
        return;
    }
    if folders
        .iter()
        .any(|folder| is_cargo_output(&main.join(folder)))
    {
        match_times(main, tree);
    }
    for folder in folders {
        let staged = staged_at(&staging, &folder);
        if let Err(error) = bring(&main.join(&folder), &tree.join(&folder), &staged) {
            eprintln!(
                "sikemux core: {} was not brought into the worktree: {error}",
                folder.display()
            );
        }
    }
    let _ = std::fs::remove_dir(&staging);
}

// Stage outside `<main>/.git/` so cloning does not trigger repo FSEvents or show up in `tree`.
fn staging_of(tree: &Path) -> Option<PathBuf> {
    let parent = tree.parent()?;
    let name = tree.file_name()?.to_string_lossy();
    Some(parent.join(format!("{CLONING_PREFIX}{name}")))
}

fn staged_at(staging: &Path, folder: &Path) -> PathBuf {
    staging.join(folder.to_string_lossy().replace(['/', '\\'], "+"))
}

/// Gives each file `tree` holds unchanged from `main` the time `main`'s copy last
/// changed. Cargo rebuilds a crate whose sources are newer than its last build, and a
/// new checkout's files are all new, so the build output cloned from `main` would
/// otherwise be rebuilt crate by crate.
fn match_times(main: &Path, tree: &Path) {
    let edited = Git::quick(main).trimmed(&["diff", "--name-only", "-z"]);
    let (Some(ours), Some(theirs), Ok(edited)) = (indexed(main), indexed(tree), edited) else {
        return;
    };
    let edited: HashSet<&str> = edited.split('\0').collect();
    for (path, entry) in &theirs {
        if ours.get(path) != Some(entry) || edited.contains(path.as_str()) {
            continue;
        }
        let Ok(changed) = main.join(path).metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if let Ok(file) = File::open(tree.join(path)) {
            let _ = file.set_modified(changed);
        }
    }
}

/// Each regular file in `checkout`'s index, with its mode and content id.
fn indexed(checkout: &Path) -> Option<HashMap<String, String>> {
    let listed = Git::quick(checkout)
        .trimmed(&["ls-files", "-s", "-z"])
        .ok()?;
    Some(
        listed
            .split('\0')
            .filter_map(|line| line.split_once('\t'))
            .filter(|(entry, _)| entry.starts_with("100"))
            .map(|(entry, path)| (path.to_owned(), entry.to_owned()))
            .collect(),
    )
}

/// The folders Git ignores in `checkout`, each by its topmost ignored folder.
pub fn ignored_folders(checkout: &Path) -> Option<Vec<PathBuf>> {
    let listed = Git::quick(checkout)
        .trimmed(&[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ])
        .ok()?;
    Some(
        listed
            .split('\0')
            .filter_map(|path| path.strip_suffix('/'))
            .map(PathBuf::from)
            .collect(),
    )
}

/// Whether Cargo builds in `folder`.
pub fn is_cargo_output(folder: &Path) -> bool {
    folder.join(CARGO_OUTPUT).is_file()
}

pub fn hold_builds(folder: &Path) -> Option<Vec<File>> {
    lock_builds(folder, true)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn hold_builds_shared(folder: &Path) -> Option<Vec<File>> {
    lock_builds(folder, false)
}

fn lock_builds(folder: &Path, exclusive: bool) -> Option<Vec<File>> {
    if !is_cargo_output(folder) {
        return Some(Vec::new());
    }
    let mut held = Vec::new();
    for profile in subfolders(folder).flat_map(|dir| {
        let inner: Vec<PathBuf> = subfolders(&dir).collect();
        std::iter::once(dir).chain(inner)
    }) {
        let Ok(lock) = File::open(profile.join(".cargo-lock")) else {
            continue;
        };
        let locked = if exclusive {
            lock.try_lock()
        } else {
            lock.try_lock_shared()
        };
        locked.ok()?;
        held.push(lock);
    }
    Some(held)
}

fn chosen(main: &Path, tree: &Path, ignored: &[PathBuf], listed: &[PathBuf]) -> Vec<PathBuf> {
    let opted_in = listed.iter().filter(|folder| {
        main.join(folder).is_dir() && ignored.iter().any(|above| folder.starts_with(above))
    });
    let mut folders: Vec<PathBuf> = ignored
        .iter()
        .filter(|folder| builds_from(main, tree, folder))
        .chain(opted_in)
        .filter(|folder| {
            !folder.components().any(|part| part.as_os_str() == ".git")
                && !rooted_in_place(&main.join(folder))
        })
        .cloned()
        .collect();
    folders.sort();
    folders.dedup_by(|inner, outer| inner.starts_with(outer));
    folders
}

fn builds_from(main: &Path, tree: &Path, folder: &Path) -> bool {
    if is_cargo_output(&main.join(folder)) {
        return true;
    }
    folder.file_name() == Some(NODE_MODULES.as_ref())
        && folder.parent().is_some_and(|project| {
            main.join(project).join("package.json").is_file() && same_lockfile(main, tree, project)
        })
}

/// Whether `folder` resolves its packages from the same lockfile in `main` and
/// `tree`: the nearest one in it or a folder above it. A checkout of a branch
/// with other packages would otherwise run against `main`'s.
fn same_lockfile(main: &Path, tree: &Path, folder: &Path) -> bool {
    let lockfile = folder.ancestors().find_map(|dir| {
        LOCKFILES
            .iter()
            .map(|name| dir.join(name))
            .find(|path| main.join(path).is_file())
    });
    lockfile.is_none_or(|path| {
        matches!(
            (std::fs::read(main.join(&path)), std::fs::read(tree.join(&path))),
            (Ok(ours), Ok(theirs)) if ours == theirs
        )
    })
}

fn rooted_in_place(folder: &Path) -> bool {
    std::iter::once(folder.to_path_buf())
        .chain(subfolders(folder))
        .any(|dir| ROOTED_IN_PLACE.iter().any(|mark| dir.join(mark).is_file()))
}

fn subfolders(folder: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
}

/// Links installed packages to the main checkout's, since copying them would
/// be slow and fill the disk.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn bring(from: &Path, to: &Path, _staged: &Path) -> std::io::Result<()> {
    if to.file_name() != Some(NODE_MODULES.as_ref())
        || to.symlink_metadata().is_ok()
        || !to.parent().is_some_and(Path::is_dir)
    {
        return Ok(());
    }
    sikemux_agents::os::symlink(from, to)
}

#[cfg(target_os = "linux")]
mod clone {
    use std::fs::{self, File};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    use super::{hold_builds_shared, NODE_MODULES};

    const FICLONE: libc::c_ulong = 0x4004_9409;

    pub fn bring(from: &Path, to: &Path, staged: &Path) -> io::Result<()> {
        let (Some(parent), Some(staging)) = (to.parent(), staged.parent()) else {
            return Ok(());
        };
        let source = from.symlink_metadata()?;
        if !source.is_dir() || to.symlink_metadata().is_ok() {
            return Ok(());
        }
        let same_dev = parent
            .metadata()
            .is_ok_and(|parent| parent.dev() == source.dev());
        if !same_dev {
            return fallback_link(from, to);
        }
        fs::create_dir_all(staging)?;
        if staged.symlink_metadata().is_ok() {
            let _ = fs::remove_dir_all(staged);
        }
        let cloned = {
            let Some(_held) = hold_builds_shared(from) else {
                return Ok(());
            };
            if to.symlink_metadata().is_ok() {
                return Ok(());
            }
            reflink_tree(from, staged, to)
        };
        match cloned {
            Ok(()) => {
                if to.symlink_metadata().is_ok() {
                    let _ = fs::remove_dir_all(staged);
                    return Ok(());
                }
                if let Err(error) = fs::rename(staged, to) {
                    let _ = fs::remove_dir_all(staged);
                    if error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(error);
                    }
                }
                Ok(())
            }
            Err(error) if is_unsupported(&error) => {
                let _ = fs::remove_dir_all(staged);
                fallback_link(from, to)
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_dir_all(staged);
                Ok(())
            }
            Err(error) => {
                let _ = fs::remove_dir_all(staged);
                Err(error)
            }
        }
    }

    fn fallback_link(from: &Path, to: &Path) -> io::Result<()> {
        if to.file_name() != Some(NODE_MODULES.as_ref())
            || to.symlink_metadata().is_ok()
            || !to.parent().is_some_and(Path::is_dir)
        {
            return Ok(());
        }
        sikemux_agents::os::symlink(from, to)
    }

    fn is_unsupported(error: &io::Error) -> bool {
        matches!(
            error.raw_os_error(),
            Some(libc::EOPNOTSUPP | libc::EXDEV | libc::EINVAL | libc::ENOSYS)
        )
    }

    fn reflink_tree(from: &Path, to: &Path, target: &Path) -> io::Result<()> {
        if target.symlink_metadata().is_ok() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            if target.symlink_metadata().is_ok() {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            let entry = entry?;
            let name = entry.file_name();
            if name == ".cargo-lock" || name == ".git" {
                continue;
            }
            let src = entry.path();
            let dst = to.join(&name);
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if kind.is_dir() {
                reflink_tree(&src, &dst, target)?;
            } else if kind.is_symlink() {
                if let Ok(link_target) = fs::read_link(&src) {
                    let _ = std::os::unix::fs::symlink(link_target, &dst);
                }
            } else if kind.is_file() {
                if let Err(error) = reflink_file(&src, &dst) {
                    if error.kind() != io::ErrorKind::NotFound {
                        return Err(error);
                    }
                }
            }
        }
        if let Ok(meta) = from.metadata() {
            let _ = fs::set_permissions(to, meta.permissions());
        }
        Ok(())
    }

    fn reflink_file(src: &Path, dst: &Path) -> io::Result<()> {
        let src_file = File::open(src)?;
        let dst_file = File::create(dst)?;
        // SAFETY: FICLONE takes the source fd by value on Linux filesystems.
        let status = unsafe { libc::ioctl(dst_file.as_raw_fd(), FICLONE, src_file.as_raw_fd()) };
        if status != 0 {
            let error = io::Error::last_os_error();
            let _ = fs::remove_file(dst);
            return Err(error);
        }
        if let Ok(meta) = src_file.metadata() {
            let _ = dst_file.set_permissions(meta.permissions());
            if let Ok(modified) = meta.modified() {
                let _ = dst_file.set_modified(modified);
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod clone {
    use std::ffi::CString;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    use super::hold_builds_shared;

    const SHALLOW_CLONE_LEVELS: usize = 2;
    const CLONE_NOFOLLOW: u32 = 0x0001;

    pub fn bring(from: &Path, to: &Path, staged: &Path) -> io::Result<()> {
        let (Some(parent), Some(staging)) = (to.parent(), staged.parent()) else {
            return Ok(());
        };
        let source = from.symlink_metadata()?;
        if !source.is_dir()
            || to.symlink_metadata().is_ok()
            || !parent
                .metadata()
                .is_ok_and(|parent| parent.dev() == source.dev())
        {
            return Ok(());
        }
        std::fs::create_dir_all(staging)?;
        if staged.symlink_metadata().is_ok() {
            let _ = std::fs::remove_dir_all(staged);
        }
        let cloned = {
            let Some(_held) = hold_builds_shared(from) else {
                return Ok(());
            };
            if to.symlink_metadata().is_ok() {
                return Ok(());
            }
            // Top-level APFS clonefile is O(1); fall back to shallow selective clone if open locks prevent it.
            match clone_entry(from, staged) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let _ = std::fs::remove_dir_all(staged);
                    if to.symlink_metadata().is_ok() {
                        return Ok(());
                    }
                    clone_folder(from, staged, to, SHALLOW_CLONE_LEVELS)
                }
            }
        };
        let placed = cloned.and_then(|()| rename_new(staged, to));
        if placed.is_err() {
            let _ = std::fs::remove_dir_all(staged);
        }
        match placed {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            placed => placed,
        }
    }

    fn clone_folder(from: &Path, to: &Path, target: &Path, levels: usize) -> io::Result<()> {
        if target.symlink_metadata().is_ok() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            if target.symlink_metadata().is_ok() {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            let entry = entry?;
            let name = entry.file_name();
            if name == ".cargo-lock" || name == ".git" {
                continue;
            }
            let inside = to.join(&name);
            let cloned = if levels > 1 && entry.file_type()?.is_dir() {
                clone_folder(&entry.path(), &inside, target, levels - 1)
            } else {
                clone_entry(&entry.path(), &inside)
            };
            match cloned {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        std::fs::set_permissions(to, from.metadata()?.permissions())
    }

    fn clone_entry(from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (c_path(from)?, c_path(to)?);
        // SAFETY: both are NUL-terminated paths that live through the call.
        if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), CLONE_NOFOLLOW) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (c_path(from)?, c_path(to)?);
        // SAFETY: both are NUL-terminated paths that live through the call.
        if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn c_path(path: &Path) -> io::Result<CString> {
        CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_checkout_whose_lockfile_differs_from_main_gets_no_installed_packages() {
        let main = tempfile::tempdir().unwrap();
        let same = tempfile::tempdir().unwrap();
        let moved = tempfile::tempdir().unwrap();
        for dir in [main.path(), same.path(), moved.path()] {
            std::fs::write(dir.join("package.json"), "{}").unwrap();
        }
        std::fs::create_dir(main.path().join("node_modules")).unwrap();
        std::fs::write(main.path().join("pnpm-lock.yaml"), "a: 1\n").unwrap();
        std::fs::write(same.path().join("pnpm-lock.yaml"), "a: 1\n").unwrap();
        std::fs::write(moved.path().join("pnpm-lock.yaml"), "a: 2\n").unwrap();
        let ignored = [PathBuf::from("node_modules")];
        assert_eq!(
            chosen(main.path(), same.path(), &ignored, &[]),
            ignored.to_vec()
        );
        assert!(chosen(main.path(), moved.path(), &ignored, &[]).is_empty());
    }

    /// A new agent's checkout listed every file of its packages as new while they were
    /// cloned beside it, so `agent_spawn` said the agent was changing
    /// `.node_modules.cloning/.pnpm/…/AGENTS.md`.
    #[test]
    fn packages_still_being_cloned_are_not_new_files_of_the_checkout() {
        use crate::server::edits::tests_git::git_in;

        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let tree = dir.path().join("tree");
        std::fs::create_dir_all(main.join("node_modules/pkg")).unwrap();
        std::fs::write(main.join("node_modules/pkg/AGENTS.md"), "").unwrap();
        std::fs::write(main.join(".gitignore"), "node_modules\n").unwrap();
        std::fs::write(main.join("package.json"), "{}").unwrap();
        git_in(&main, &["init", "-q", "-b", "main"]);
        git_in(&main, &["add", "."]);
        git_in(&main, &["commit", "-q", "-m", "first"]);
        git_in(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "work",
                tree.to_str().unwrap(),
            ],
        );
        let new_files = || git_in(&tree, &["ls-files", "--others", "--exclude-standard"]);

        let staged = staged_at(&staging_of(&tree).unwrap(), Path::new("node_modules"));
        std::fs::create_dir_all(staged.join("pkg")).unwrap();
        std::fs::write(staged.join("pkg/AGENTS.md"), "").unwrap();
        assert_eq!(new_files(), "");
        std::fs::remove_dir_all(&staged).unwrap();

        seed(&main, &tree);
        assert_eq!(new_files(), "");
        #[cfg(target_os = "macos")]
        {
            assert!(tree.join("node_modules/pkg/AGENTS.md").is_file());
            assert!(!staged.exists());
        }
    }
}
