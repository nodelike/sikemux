//! Host-local registry of main repository roots where Sikemux has created worktrees or opened
//! projects, so disk-reclamation sweeps still reach closed projects' `<repo>.worktrees/` folders.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sikemux_process::files::real_path;
use sikemux_process::sync::Locked;

use super::worktrees_folder;
use crate::git::main_checkout;

const FILE: &str = "worktree-roots.json";

static IO_LOCK: Mutex<()> = Mutex::new(());

fn registry_path(data_dir: Option<&Path>) -> Option<PathBuf> {
    data_dir.map(|dir| dir.join(FILE))
}

fn normalize_root(repo: &Path) -> Option<PathBuf> {
    if !repo.is_absolute() {
        return None;
    }
    let main = main_checkout(repo).unwrap_or_else(|| repo.to_path_buf());
    Some(real_path(&main).unwrap_or(main))
}

fn still_relevant(repo: &Path) -> bool {
    repo.exists() || worktrees_folder(repo).exists()
}

fn read_entries(file: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    sikemux_base::json::from_str::<Vec<PathBuf>>(&text).unwrap_or_default()
}

fn write_entries(file: &Path, roots: &BTreeSet<PathBuf>) {
    let Some(parent) = file.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let list: Vec<&PathBuf> = roots.iter().collect();
    let Ok(json) = sikemux_base::json::to_vec_pretty(&list) else {
        return;
    };
    let tmp = parent.join(format!(
        ".{FILE}.{}.tmp",
        sikemux_process::clock::epoch_ms()
    ));
    if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, file).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

pub fn record(data_dir: Option<&Path>, repo: &Path) {
    let Some(file) = registry_path(data_dir) else {
        return;
    };
    record_in(&file, std::slice::from_ref(&repo.to_path_buf()));
}

pub fn record_many(data_dir: Option<&Path>, repos: &[PathBuf]) {
    let Some(file) = registry_path(data_dir) else {
        return;
    };
    record_in(&file, repos);
}

pub fn list(data_dir: Option<&Path>) -> Vec<PathBuf> {
    let Some(file) = registry_path(data_dir) else {
        return Vec::new();
    };
    list_in(&file)
}

pub fn record_in(file: &Path, repos: &[PathBuf]) {
    let incoming: Vec<PathBuf> = repos
        .iter()
        .filter_map(|repo| normalize_root(repo))
        .filter(|repo| still_relevant(repo))
        .collect();
    if incoming.is_empty() {
        return;
    }
    let _guard = IO_LOCK.locked();
    let existing = read_entries(file);
    let mut kept: BTreeSet<PathBuf> = existing
        .iter()
        .filter(|repo| still_relevant(repo))
        .cloned()
        .collect();
    let mut changed = kept.len() != existing.len();
    for repo in incoming {
        changed |= kept.insert(repo);
    }
    if changed {
        write_entries(file, &kept);
    }
}

pub fn list_in(file: &Path) -> Vec<PathBuf> {
    let _guard = IO_LOCK.locked();
    let existing = read_entries(file);
    if existing.is_empty() {
        return Vec::new();
    }
    let kept: BTreeSet<PathBuf> = existing
        .iter()
        .filter(|repo| still_relevant(repo))
        .cloned()
        .collect();
    if kept.len() != existing.len() {
        write_entries(file, &kept);
    }
    kept.into_iter().collect()
}
