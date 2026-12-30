use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::server::memory::merging::Before as MemoryBefore;
use crate::server::names::merging::NamesBefore;
use crate::server::parts::Parts;
use crate::server::project_move::{Items, ProjectMove};
use crate::server::workspace::{ProjectsAdded, ProjectsBefore};
use crate::server::{Core, CoreResult};

use super::docs::Docs;
use super::marks::Marks;

const FOLDER: &str = "merges";
const FILE: &str = "journal.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Phase {
    /// Projects are on their way in. One found so as the core starts is put back.
    #[default]
    Merging,
    /// All of it is saved, and can be undone until its time is up.
    Done,
    /// On its way back out.
    Undoing,
}

/// What a merge moves, and how all of it stood before, written before each step so that a merge
/// cut short can always be put back.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Journal {
    pub id: String,
    pub phase: Phase,
    pub merged_at: u64,
    pub undo_until: u64,
    pub before: ProjectsBefore,
    pub added: ProjectsAdded,
    pub names: NamesBefore,
    pub sources: Vec<SourceMove>,
    /// What the project held before the merge, and after it.
    pub had: Marks,
    pub marks: Marks,
}

/// How one project's own things move.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SourceMove {
    pub moving: ProjectMove,
    pub identity: Option<String>,
    pub memory: Option<MemoryBefore>,
    pub docs: Docs,
    pub items: StoreItems,
}

/// The items that move in each store that keeps things of several projects together.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct StoreItems {
    pub layouts: Items,
    pub goals: Items,
    pub triggers: Items,
    pub questions: Items,
    pub calls: Items,
    pub batons: Items,
    pub pins: Items,
    pub now: Items,
    pub mods: Items,
    /// Its agents on other hosts.
    pub team: Items,
}

impl Journal {
    pub fn target(&self) -> &str {
        &self.before.target.id
    }

    pub fn source_names(&self) -> Vec<String> {
        (self.before.sources.iter())
            .map(|(_, source)| source.name.clone())
            .collect()
    }

    pub fn write(&self, core: &Core) -> CoreResult<()> {
        let folder = folder(core, &self.id)?;
        std::fs::create_dir_all(&folder)?;
        let bytes = serde_json::to_vec(self)?;
        sikemux_process::files::write_atomic(&folder.join(FILE), &bytes, true)?;
        Ok(())
    }

    pub fn write_source(&mut self, core: &Core, at: usize, source: &SourceMove) -> CoreResult<()> {
        if let Some(kept) = self.sources.get_mut(at) {
            kept.clone_from(source);
        }
        self.write(core)
    }

    pub fn delete(&self, core: &Core) -> CoreResult<()> {
        match std::fs::remove_dir_all(folder(core, &self.id)?) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

fn root(core: &Core) -> Option<PathBuf> {
    Some(core.config().data_dir.as_deref()?.join(FOLDER))
}

fn folder(core: &Core, id: &str) -> CoreResult<PathBuf> {
    let root = root(core).ok_or("this host keeps nothing on disk, so it can't merge projects")?;
    Ok(root.join(id))
}

/// The merges that can still be undone or have to be put back, the latest first.
pub(super) fn all(core: &Core) -> Vec<Journal> {
    let Some(entries) = root(core).and_then(|root| std::fs::read_dir(root).ok()) else {
        return Vec::new();
    };
    let mut found: Vec<Journal> = (entries.flatten())
        .filter_map(|entry| read(&entry.path()))
        .collect();
    sikemux_base::sort::by_key(&mut found, |journal| std::cmp::Reverse(journal.merged_at));
    found
}

fn read(folder: &Path) -> Option<Journal> {
    let bytes = std::fs::read(folder.join(FILE)).ok()?;
    match sikemux_base::json::from_slice(&bytes) {
        Ok(journal) => Some(journal),
        Err(error) => {
            eprintln!(
                "sikemux core: the merge kept in {} could not be read: {error}",
                folder.display()
            );
            None
        }
    }
}
