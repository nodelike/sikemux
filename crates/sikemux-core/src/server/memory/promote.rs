//! The person moves a project's rule into the workspace playbook (`AGENTS.md`
//! in code repositories, or `PLAYBOOK.md` in non-git workspaces), where every
//! agent and person reads it alongside the work. The core then forgets it, so
//! it lives in one place.

use crate::server::parts::Parts;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sikemux_process::sync::Locked;
use sikemux_view::memory::{MemoryRule, MemoryView, Stays, Store};

use super::{project_at, run, tell_clients, view, Core, MemoryParams};
use crate::server::access::Peer;

const CODE_PLAYBOOK: &str = "AGENTS.md";
const WORKSPACE_PLAYBOOK: &str = "PLAYBOOK.md";
const HEADING: &str = "## Rules kept by Sikemux";

fn target_name(path: &Result<PathBuf, Stays>) -> &str {
    path.as_ref()
        .ok()
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .unwrap_or("the workspace playbook")
}

/// AGENTS.md with the rule added under Sikemux's heading, which goes at the
/// end when the file has none yet, in the file's own line endings. A rule
/// already under the heading is not added again.
fn with_rule(file: &str, rule: &str) -> String {
    let newline = if file.contains("\r\n") { "\r\n" } else { "\n" };
    let bullet = format!(
        "- {}",
        rule.split_whitespace().collect::<Vec<_>>().join(" ")
    );
    let bullet = bullet.as_str();
    let mut lines: Vec<&str> = file.lines().collect();
    match lines.iter().position(|line| line.trim_end() == HEADING) {
        None => {
            while lines.last().is_some_and(|line| line.trim().is_empty()) {
                lines.pop();
            }
            if !lines.is_empty() {
                lines.push("");
            }
            lines.extend([HEADING, "", bullet]);
        }
        Some(heading) => {
            let after = lines.get(heading + 1..).unwrap_or_default();
            let section = (after.split(|line| line.starts_with("## ")).next()).unwrap_or_default();
            if section.iter().any(|line| line.trim_end() == bullet) {
                return file.to_owned();
            }
            let end = heading + 1 + section.len();
            let last = (lines.get(..end).unwrap_or_default())
                .iter()
                .rposition(|line| !line.trim().is_empty())
                .unwrap_or(heading);
            let mut added = if last == heading {
                vec!["", bullet]
            } else {
                vec![bullet]
            };
            if end < lines.len() {
                added.push("");
            }
            lines.splice(last + 1..end, added);
        }
    }
    lines.join(newline) + newline
}

/// Moves every rule the person gave the project that can go into its workspace playbook.
pub(crate) async fn promote_all(
    core: &Arc<Core>,
    peer: Peer,
    params: MemoryParams,
) -> Result<MemoryView, String> {
    let project = project_at(core, &params.project)?;
    let core = core.clone();
    run(move || {
        let path = agents_file(&project);
        let ids: Vec<u64> = (core.memory().state.locked().own(&project))
            .map(|held| {
                (held.rules.iter())
                    .filter(|rule| rule.learned.agent.is_none())
                    .filter(|rule| stays(rule, held.store, &path).is_none())
                    .map(|rule| rule.id)
                    .collect()
            })
            .unwrap_or_default();
        if ids.is_empty() {
            return Err(format!(
                "No rule of this project's can go into {}",
                target_name(&path)
            ));
        }
        let moved = ids
            .into_iter()
            .try_for_each(|id| promote_one(&core, &project, id));
        tell_clients(&core, false);
        moved?;
        Ok(view(&core, &project, &peer))
    })
    .await
}

fn promote_one(core: &Core, project: &str, id: u64) -> Result<(), String> {
    let _one_at_a_time = core.memory().promotes.locked();
    let path = agents_file(project);
    let file_label = target_name(&path).to_owned();
    let (key, text, saved) = {
        let mut state = core.memory().state.locked();
        let held = (state.own(project)).ok_or_else(|| format!("#{id} is not this project's"))?;
        let rule = (held.rules.iter().find(|rule| rule.id == id)).ok_or_else(|| {
            format!("#{id} is not a rule of this project's, and only those go into {file_label}")
        })?;
        if let Some(stays) = stays(rule, held.store, &path) {
            return Err(refusal(id, project, stays));
        }
        let (key, text) = (held.key.clone(), rule.text.clone());
        state.promoting = Some(id);
        let saved = core.memory().saved(&mut state, &key);
        (key, text, saved)
    };
    let gone_on_disk = saved.map_err(|error| {
        format!("Sikemux could not save that #{id} moved, so {file_label} was left alone: {error}")
    });
    let written = gone_on_disk.and_then(|()| match &path {
        Ok(path) => write(path, &text),
        Err(stays) => Err(refusal(id, project, *stays)),
    });
    let mut state = core.memory().state.locked();
    state.promoting = None;
    if written.is_ok() {
        if let Some(held) = state.held.get_mut(&key) {
            held.rules.retain(|rule| rule.id != id);
        }
    }
    core.memory().save(&mut state, &key);
    written
}

/// The workspace playbook file for `folder` (`AGENTS.md` in git repos unless only `PLAYBOOK.md`
/// exists; `PLAYBOOK.md` in non-git workspaces unless `AGENTS.md` already exists), or the target
/// it links to inside `folder`.
pub(super) fn agents_file(folder: &str) -> Result<PathBuf, Stays> {
    let folder = Path::new(folder);
    if !folder.is_dir() {
        return Err(Stays::NoCheckout);
    }
    let is_git = folder.join(".git").exists();
    let agents_path = folder.join(CODE_PLAYBOOK);
    let playbook_path = folder.join(WORKSPACE_PLAYBOOK);
    let path = if is_git {
        if !agents_path.exists() && playbook_path.exists() {
            playbook_path
        } else {
            agents_path
        }
    } else if agents_path.exists() {
        agents_path
    } else {
        playbook_path
    };
    let Ok(meta) = std::fs::symlink_metadata(&path) else {
        return Ok(path);
    };
    if !meta.file_type().is_symlink() {
        return Ok(path);
    }
    sikemux_process::files::real_path(&path)
        .ok()
        .filter(|target| target.starts_with(folder))
        .ok_or(Stays::LinkedAway)
}

/// Why `rule`, kept in `store` for a workspace whose playbook is `file`, cannot move there.
pub(super) fn stays(
    rule: &MemoryRule,
    store: Store,
    file: &Result<PathBuf, Stays>,
) -> Option<Stays> {
    if !store.is_project() {
        return Some(Stays::Yours);
    }
    if rule.sensitive {
        return Some(Stays::Sensitive);
    }
    file.as_ref().err().copied()
}

fn refusal(id: u64, folder: &str, stays: Stays) -> String {
    match stays {
        Stays::Sensitive => format!("#{id} is sensitive, so it stays out of workspace playbooks"),
        Stays::Yours => {
            format!("#{id} is the person's own, so it stays out of shared workspace playbooks")
        }
        Stays::NoCheckout => format!(
            "{folder} is not an accessible workspace directory, so rules cannot be written to a playbook file there"
        ),
        Stays::LinkedAway => format!(
            "{folder}'s playbook file links to nothing that can be read, or outside the workspace"
        ),
    }
}

/// Adds the rule to the file, keeping its permissions. Once the new file is
/// in place the rule is in the repository, so a permission that cannot be
/// put back is only reported.
fn write(path: &Path, rule: &str) -> Result<(), String> {
    let file = match std::fs::read_to_string(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{} cannot be read: {error}", path.display())),
    };
    let permissions = std::fs::metadata(path).ok().map(|meta| meta.permissions());
    sikemux_process::files::write_atomic(path, with_rule(&file, rule).as_bytes(), false)
        .map_err(|error| format!("{} cannot be written: {error}", path.display()))?;
    if let Some(Err(error)) =
        permissions.map(|permissions| std::fs::set_permissions(path, permissions))
    {
        eprintln!(
            "sikemux core: {} kept its new permissions: {error}",
            path.display()
        );
    }
    Ok(())
}
