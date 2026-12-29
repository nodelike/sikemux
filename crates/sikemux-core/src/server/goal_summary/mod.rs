//! Deterministic short titles for goal cards from chat titles or prompt first clauses.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;

use super::board;
use super::changed::{ChangedCore, Topic, What};
use super::parts::Parts;
use super::workspace_state::WorkspaceParts;
use super::Core;
use crate::text::{clipped, one_line};

const FOLDER: &str = "goal-summaries";
const TITLES: &str = "titles.json";
const MAX_FILES: usize = 128;
const MAX_TITLE_CHARS: usize = 72;

type Goal = (String, u64);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedTitle {
    title: String,
    source_title: String,
}

pub(crate) struct Summaries {
    folder: Option<PathBuf>,
    titles: Mutex<Vec<(Goal, CachedTitle)>>,
}

impl Summaries {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let folder = data_dir.map(|dir| dir.join(FOLDER));
        let titles = (folder.as_ref())
            .and_then(|folder| std::fs::read(folder.join(TITLES)).ok())
            .and_then(|bytes| sikemux_base::json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            folder,
            titles: Mutex::new(titles),
        }
    }

    pub(crate) fn title(&self, project: &str, card: u64, source_title: &str) -> Option<String> {
        (self.titles.locked().iter())
            .find(|((known, id), entry)| {
                *id == card && known == project && entry.source_title == source_title
            })
            .map(|(_, entry)| entry.title.clone())
    }

    pub(crate) fn forget(&self, project: &str, card: u64) {
        let mut titles = self.titles.locked();
        let before = titles.len();
        titles.retain(|((known, id), _)| !(*id == card && known == project));
        if titles.len() != before {
            if let Some(folder) = &self.folder {
                write_whole(&folder.join(TITLES), &*titles);
            }
        }
    }

    fn name(&self, goal: &Goal, title: String, source_title: String, overwrite: bool) -> bool {
        let mut titles = self.titles.locked();
        if let Some((_, existing)) = titles.iter_mut().find(|(named, _)| named == goal) {
            if existing.source_title == source_title && (!overwrite || existing.title == title) {
                return false;
            }
            existing.title = title;
            existing.source_title = source_title;
        } else {
            titles.push((
                goal.clone(),
                CachedTitle {
                    title,
                    source_title,
                },
            ));
            if titles.len() > MAX_FILES {
                titles.remove(0);
            }
        }
        if let Some(folder) = &self.folder {
            write_whole(&folder.join(TITLES), &*titles);
        }
        true
    }
}

fn write_whole(path: &Path, value: &impl Serialize) {
    let saved = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .map_err(|error| error.to_string())
        .and_then(|()| serde_json::to_vec(value).map_err(|error| error.to_string()))
        .and_then(|bytes| {
            let writing = path.with_extension("writing");
            std::fs::write(&writing, bytes).map_err(|error| error.to_string())?;
            std::fs::rename(writing, path).map_err(|error| error.to_string())
        });
    if let Err(error) = saved {
        eprintln!("sikemux core: a goal's title was not kept: {error}");
    }
}

fn keep(core: &Core, goal: &Goal, name: String, source_title: String, overwrite: bool) {
    if core
        .goal_summaries()
        .name(goal, name, source_title, overwrite)
    {
        core.changed(What::ReadIn(Topic::Boards, Some(&goal.0), None));
    }
}

/// Deterministic short title from the agent's chat title (for prompt-derived goals) or first clause.
pub(crate) fn name_new(core: &Arc<Core>, project: &str, card: u64, agent: &str) {
    if let Some(title) = core.workspaces().own_title(agent) {
        if chat_titled_goals(core, agent, &title)
            .iter()
            .any(|(known, id)| known == project && *id == card)
        {
            return;
        }
    }
    if let Some((source_title, asked)) = board::asked_for_name(core, project, card) {
        let clause = first_clause(&asked);
        if !clause.is_empty() {
            keep(
                core,
                &(project.to_owned(), card),
                clause,
                source_title,
                false,
            );
        }
    }
}

pub(crate) fn name_unnamed(core: &Arc<Core>) {
    for (project, card, agent) in board::unnamed_goals(core) {
        name_new(core, &project, card, &agent);
    }
}

pub(crate) fn chat_titled(core: &Core, agent: &str, title: &str) {
    let _ = chat_titled_goals(core, agent, title);
}

fn chat_titled_goals(core: &Core, agent: &str, title: &str) -> Vec<Goal> {
    let title = one_line(title);
    let mut named = Vec::new();
    for (project, card, source_title) in board::goals_to_name(core, agent, &title) {
        let goal = (project, card);
        keep(
            core,
            &goal,
            clipped(&title, MAX_TITLE_CHARS),
            source_title,
            true,
        );
        named.push(goal);
    }
    named
}

fn first_clause(text: &str) -> String {
    let line = one_line(text);
    let end = line.find(['.', '!', '?', '\n']).unwrap_or(line.len());
    clipped(line.get(..end).unwrap_or(&line).trim(), MAX_TITLE_CHARS)
}
