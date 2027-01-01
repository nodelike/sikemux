use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::json;
use sikemux_process::sync::Locked;
use sikemux_view::inbox::InboxHandoff;

use crate::git::Git;
use crate::server::changed::{ChangedCore, What};
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::text::clipped;

use super::super::{questions, turn_state, Core};
use super::{turn, Turn};

const MAX_FILES: usize = 20;
const MAX_ANSWER_CHARS: usize = 600;
const MAX_STATUS_FILES: usize = 256;

pub(crate) fn handoff(core: &Core, agent_id: &str) -> InboxHandoff {
    handoff_with(core, agent_id, false)
}

pub(crate) fn handoff_sync(core: &Core, agent_id: &str) -> InboxHandoff {
    handoff_with(core, agent_id, true)
}

fn handoff_with(core: &Core, agent_id: &str, sync: bool) -> InboxHandoff {
    let kept = |turn: Option<&Turn>| turn.map(|turn| (turn.ended_at, turn.let_go));
    let before = {
        let turns = core.inbox().turns.locked();
        let turn = turns.get(agent_id);
        let refreshing = sync && core.inbox().handoff_refreshing.locked().contains(agent_id);
        if !refreshing {
            if let Some(handoff) = turn.and_then(|turn| turn.handoff.clone()) {
                return handoff;
            }
        }
        kept(turn)
    };
    let mut handoff = InboxHandoff::default();
    let mut check_git: Option<(String, PathBuf)> = None;
    if let Some(chat) = core.chats().get(agent_id) {
        let reply = chat.feed.last_answer();
        handoff.offer = reply.as_deref().and_then(questions::offer_in);
        handoff.answer = reply.map(|answer| clipped(&answer, MAX_ANSWER_CHARS));
        let project = core.names().get(agent_id).map(|named| named.project);
        let filter = serde_json::from_value(json!({
            "project": project.clone().unwrap_or_default(),
            "agentId": agent_id,
            "feed": chat.feed.id(),
            "turn": chat.feed.turn_start(),
        }));
        if let (Some(project), Ok(filter)) = (project, filter) {
            let mut seen = HashSet::new();
            for edit in core.edits().read(&project, &filter) {
                if seen.insert(edit.path.clone()) && handoff.files.len() < MAX_FILES {
                    handoff.files.push(edit.path);
                }
            }
            handoff.edited = seen.len();
            if ever_edited(core, &project, agent_id) {
                check_git = Some((project, chat.launch.cwd.clone()));
            }
        }
    }
    if let Some((project, cwd)) = check_git {
        if !sync {
            if let (Some(arc), Ok(handle)) = (core.arc(), tokio::runtime::Handle::try_current()) {
                {
                    let mut turns = core.inbox().turns.locked();
                    if kept(turns.get(agent_id)) == before {
                        turn(&mut turns, agent_id).handoff = Some(handoff.clone());
                    }
                }
                if core
                    .inbox()
                    .handoff_refreshing
                    .locked()
                    .insert(agent_id.to_owned())
                {
                    let agent = agent_id.to_owned();
                    handle.spawn(async move {
                        let is_uncommitted = {
                            let (arc, agent, project, cwd) =
                                (arc.clone(), agent.clone(), project.clone(), cwd.clone());
                            sikemux_base::runtime::spawn_blocking(move || {
                                uncommitted(&arc, &project, &agent, &cwd)
                            })
                            .await
                            .unwrap_or(false)
                        };
                        let changed = {
                            let mut turns = arc.inbox().turns.locked();
                            let updated = if kept(turns.get(&agent)) == before {
                                if let Some(cached) =
                                    turns.get_mut(&agent).and_then(|t| t.handoff.as_mut())
                                {
                                    let prev = cached.uncommitted;
                                    cached.uncommitted = is_uncommitted;
                                    prev != is_uncommitted
                                } else {
                                    false
                                }
                            } else {
                                false
                            };
                            arc.inbox().handoff_refreshing.locked().remove(&agent);
                            updated
                        };
                        if changed {
                            arc.changed(What::View);
                            turn_state::read_work(&arc, &agent);
                        }
                    });
                }
                return handoff;
            }
        }
        handoff.uncommitted = uncommitted(core, &project, agent_id, &cwd);
    }
    let mut turns = core.inbox().turns.locked();
    if kept(turns.get(agent_id)) == before {
        turn(&mut turns, agent_id).handoff = Some(handoff.clone());
    }
    handoff
}

pub(crate) fn ever_edited(core: &Core, project: &str, agent_id: &str) -> bool {
    let filter = serde_json::from_value(json!({ "project": project, "agentId": agent_id }));
    filter.is_ok_and(|filter| !core.edits().read(project, &filter).is_empty())
}

/// Checks across all turns so a later read-only turn does not hide earlier uncommitted edits.
pub(crate) fn uncommitted(core: &Core, project: &str, agent_id: &str, cwd: &Path) -> bool {
    !uncommitted_files(core, project, agent_id, cwd).is_empty()
}

pub(crate) fn uncommitted_files(
    core: &Core,
    project: &str,
    agent_id: &str,
    cwd: &Path,
) -> Vec<String> {
    let files = edited_files(core, project, agent_id);
    (checkouts_holding(&files, cwd).iter())
        .filter_map(|(checkout, files)| {
            let listed = uncommitted_in(checkout, files.get(..MAX_STATUS_FILES).unwrap_or(files))?;
            Some(listed.into_iter().map(|file| {
                let path = checkout.join(file);
                (path.strip_prefix(cwd).unwrap_or(&path))
                    .to_string_lossy()
                    .into_owned()
            }))
        })
        .flatten()
        .collect()
}

pub(crate) fn edited_checkouts(
    core: &Core,
    project: &str,
    agent_id: &str,
    cwd: &Path,
) -> Vec<PathBuf> {
    checkouts_holding(&edited_files(core, project, agent_id), cwd)
        .into_keys()
        .collect()
}

pub(crate) fn handoff_files(core: &Core, project: &str, agent_id: &str, cwd: &Path) -> Vec<String> {
    let uncommitted: HashSet<String> = uncommitted_files(core, project, agent_id, cwd)
        .into_iter()
        .collect();
    let mut files: Vec<String> = edited_files(core, project, agent_id)
        .into_iter()
        .map(|file| {
            let path = Path::new(&file);
            let rel = (path.strip_prefix(cwd).unwrap_or(path))
                .to_string_lossy()
                .into_owned();
            if uncommitted.contains(&rel) {
                format!("{rel} (uncommitted)")
            } else {
                rel
            }
        })
        .collect();
    files.sort_unstable();
    files.dedup();
    files
}

fn edited_files(core: &Core, project: &str, agent_id: &str) -> Vec<String> {
    let filter = serde_json::from_value(json!({ "project": project, "agentId": agent_id }));
    let Ok(filter) = filter else {
        return Vec::new();
    };
    let mut files: Vec<String> = (core.edits().read(project, &filter).into_iter())
        .map(|edit| edit.path)
        .collect();
    files.sort_unstable();
    files.dedup();
    files
}

fn uncommitted_in(checkout: &Path, files: &[String]) -> Option<Vec<String>> {
    let mut status = vec!["status", "--porcelain", "-z", "--"];
    status.extend(files.iter().map(String::as_str));
    let listed = Git::at(checkout).text(&status).ok()?;
    let mut out = Vec::new();
    let mut entries = listed.split('\0');
    while let Some(entry) = entries.next() {
        let Some(path) = entry.get(3..) else {
            continue;
        };
        let bytes = entry.as_bytes();
        let renamed_or_copied =
            matches!(bytes.first(), Some(b'R' | b'C')) || matches!(bytes.get(1), Some(b'R' | b'C'));
        if renamed_or_copied {
            let _ = entries.next();
        }
        out.push(path.to_owned());
    }
    Some(out)
}

/// Groups edited files by checkouts around or under `cwd`, ignoring edits in unrelated repos.
fn checkouts_holding(files: &[String], cwd: &Path) -> BTreeMap<PathBuf, Vec<String>> {
    let mut held: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    for file in files {
        let checkout = (Path::new(file).parent())
            .and_then(sikemux_process::files::repo_root)
            .filter(|checkout| checkout.starts_with(cwd) || cwd.starts_with(checkout));
        if let Some(checkout) = checkout {
            held.entry(checkout.to_path_buf())
                .or_default()
                .push(file.clone());
        }
    }
    held
}
