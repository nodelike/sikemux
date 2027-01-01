use std::collections::{HashMap, HashSet};

use sikemux_process::sync::Locked;

use super::{kept, Board, Card, Core, State};
use crate::server::board_state::BoardParts;
use crate::server::workspace_state::WorkspaceParts;

/// Keeps each board under its project's record: the repository's identity, else the folder
/// (ADR 0023). A board kept under an older key moves, and two clones' boards fold into one.
pub fn rekey(core: &Core) {
    let keys: HashMap<String, String> = (core.workspaces().projects().into_iter())
        .map(|project| {
            let folder = project.path.to_string_lossy().into_owned();
            let key = project.identity.unwrap_or_else(|| folder.clone());
            (folder, key)
        })
        .collect();
    let boards = core.boards();
    let mut state = boards.state.locked();
    let mut moved: Vec<(String, String)> = Vec::new();
    for (folder, key) in &keys {
        let old = state.key(folder);
        if old == *key || keys.values().any(|still| *still == old) {
            continue;
        }
        let Some(mut board) = state.boards.remove(&old) else {
            continue;
        };
        board.project = key.clone();
        match state.boards.get_mut(key) {
            Some(into) if into.is_empty_default() => {
                *into = board;
            }
            Some(into) => into.fold(board),
            None => {
                state.boards.insert(key.clone(), board);
            }
        }
        moved.push((old, key.clone()));
    }
    state.keys = keys;
    placed(core, &mut state);
    for (_, key) in &moved {
        boards.save_key(&mut state, key);
    }
    drop(state);
    if moved.is_empty() {
        return;
    }
    boards.writer.flush();
    let Some(folder) = &boards.folder else {
        return;
    };
    for (old, new_key) in moved {
        boards.runs.rekey(&old, &new_key);
        boards.working_state.rekey(&old, &new_key);
        let file = folder.join(kept::file_for(&old));
        if let Err(error) = std::fs::remove_file(&file) {
            eprintln!("sikemux core: {} was not removed: {error}", file.display());
        }
    }
}

/// Updates a project's board key and folder path after its directory moved on disk.
pub fn rename_project(core: &Core, old_folder: &str, new_folder: &str) {
    let boards = core.boards();
    let mut removed_file: Option<String> = None;
    let mut save_keys: Vec<String> = Vec::new();
    {
        let mut state = boards.state.locked();
        let old_key = state.keys.remove(old_folder);
        let new_key = (core.workspaces().projects().into_iter())
            .find(|project| project.path.to_string_lossy() == new_folder)
            .and_then(|project| project.identity)
            .unwrap_or_else(|| new_folder.to_owned());
        state.keys.insert(new_folder.to_owned(), new_key.clone());

        if let Some(old_k) = old_key.filter(|k| k != &new_key) {
            if let Some(mut board) = state.boards.remove(&old_k) {
                board.project = new_key.clone();
                board.folder = new_folder.to_owned();
                match state.boards.get_mut(&new_key) {
                    Some(into) if into.is_empty_default() => {
                        *into = board;
                    }
                    Some(into) => into.fold(board),
                    None => {
                        state.boards.insert(new_key.clone(), board);
                    }
                }
                removed_file = Some(old_k);
                save_keys.push(new_key.clone());
            }
        } else if let Some(board) = state.boards.get_mut(&new_key) {
            if board.folder != new_folder {
                board.folder = new_folder.to_owned();
                save_keys.push(new_key.clone());
            }
        }
        // Also migrate any board that was still keyed directly by `old_folder`.
        if old_folder != new_key {
            if let Some(mut board) = state.boards.remove(old_folder) {
                board.project = new_key.clone();
                board.folder = new_folder.to_owned();
                match state.boards.get_mut(&new_key) {
                    Some(into) if into.is_empty_default() => {
                        *into = board;
                    }
                    Some(into) => into.fold(board),
                    None => {
                        state.boards.insert(new_key.clone(), board);
                    }
                }
                if removed_file.is_none() {
                    removed_file = Some(old_folder.to_owned());
                }
                if !save_keys.contains(&new_key) {
                    save_keys.push(new_key.clone());
                }
            }
        }
        for key in &save_keys {
            boards.save_key(&mut state, key);
        }
    }
    if !save_keys.is_empty() {
        boards.writer.flush();
    }
    if let (Some(folder), Some(old)) = (&boards.folder, removed_file) {
        if let Some(new_key) = save_keys.first() {
            boards.runs.rekey(&old, new_key);
            boards.working_state.rekey(&old, new_key);
        }
        let file = folder.join(kept::file_for(&old));
        let _ = std::fs::remove_file(&file);
    }
    rekey(core);
}

/// Points each board at its folder on this host.
fn placed(_core: &Core, state: &mut State) {
    let folders: HashMap<String, String> = (state.keys.iter())
        .map(|(folder, key)| (key.clone(), folder.clone()))
        .collect();
    let mut moved = Vec::new();
    for board in state.boards.values_mut() {
        let folder = folders.get(&board.project).unwrap_or(&board.project);
        if board.folder == *folder {
            continue;
        }
        moved.push((
            std::mem::replace(&mut board.folder, folder.clone()),
            folder.clone(),
        ));
    }
    for (old, new) in moved {
        state.dirty.remove(&old);
        state.dirty.insert(new);
    }
}

impl Board {
    fn is_empty_default(&self) -> bool {
        !self.has_content() && self.shared_children.is_none() && !self.share_paused
    }

    /// Takes in `other`'s cards, decisions, receipts, audits, and non-default settings, numbered
    /// after its own.
    pub(super) fn fold(&mut self, other: Board) {
        let offset = self.next.saturating_sub(1);
        let card = |id: u64| id + offset;
        for mut taken in other.cards {
            taken.id = card(taken.id);
            taken.parent = taken.parent.map(card);
            taken.depends_on = taken.depends_on.into_iter().map(card).collect();
            self.cards.push(taken);
        }
        self.next = self.next.max(other.next + offset);
        if self.settings == sikemux_calls::board::BoardSettings::default() {
            self.settings = other.settings;
        }
        self.decided.fold(other.decided, card);
        self.audits.fold(other.audits, card);
        self.receipts.fold(other.receipts, card);
        self.places.take();
    }

    /// Takes in the board `other` kept as the project's home, matching cards by id and when they
    /// were made: the one changed last wins, keeping the commits, pulls, recordings, arrivals and
    /// goal rules either had, and its cards this board lacks get new ids unless this board archived them. It
    /// removes nothing else, so a card `other` removed comes back. The board takes `other`'s share,
    /// since this host is the project's home now, and keeps its own only when `other` had none.
    pub(super) fn merge(&mut self, other: Board, archived: &HashSet<(u64, u64)>) {
        let shared_with = other.settings.shared_with.clone();
        if shared_with.is_some() {
            self.share_paused = other.share_paused;
        }
        self.settings.shared_with = shared_with.or(self.settings.shared_with.take());
        self.shared_children = other.shared_children.or(self.shared_children.take());
        let cards: Vec<Card> = (other.cards.into_iter())
            .filter(|card| !archived.contains(&(card.id, card.at)))
            .collect();
        let mut renumbered = HashMap::new();
        for card in &cards {
            if !(self.cards.iter()).any(|own| own.id == card.id && own.at == card.at) {
                renumbered.insert(card.id, self.next);
                self.next += 1;
            }
        }
        let card = |id: u64| renumbered.get(&id).copied().unwrap_or(id);
        for mut taken in cards {
            taken.parent = taken.parent.map(card);
            taken.depends_on = taken.depends_on.into_iter().map(card).collect();
            match (self.cards.iter_mut()).find(|own| own.id == taken.id && own.at == taken.at) {
                Some(own) => own.merge(taken),
                None => {
                    taken.id = card(taken.id);
                    self.cards.push(taken);
                }
            }
        }
        self.decided.merge(other.decided, card);
        self.receipts.merge(other.receipts, card);
        self.places.take();
    }
}

impl Card {
    fn merge(&mut self, mut other: Card) {
        if other.updated_at > self.updated_at {
            std::mem::swap(self, &mut other);
        }
        for commit in other.commits {
            if !(self.commits.iter()).any(|own| own.sha == commit.sha) {
                self.commits.push(commit);
            }
        }
        for pull in other.pulls {
            if !(self.pulls.iter()).any(|own| own.number == pull.number) {
                self.pulls.push(pull);
            }
        }
        for recording in other.recordings {
            if !(self.recordings.iter()).any(|own| own.path == recording.path) {
                self.recordings.push(recording);
            }
        }
        for arrival in other.arrivals {
            if !(self.arrivals.iter()).any(|own| own.at == arrival.at) {
                self.arrivals.push(arrival);
            }
        }
        sikemux_base::sort::by_key(&mut self.commits, |commit| commit.at);
        sikemux_base::sort::by_key(&mut self.recordings, |recording| recording.at);
        sikemux_base::sort::by_key(&mut self.arrivals, |arrival| arrival.at);
        self.checked = self.checked.take().or(other.checked);
        self.add_subject_keys(&other.subject_keys);
        self.goal.merge(other.goal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_home_keeps_a_share_the_departing_home_lacks() {
        let mut home = Board::default();
        home.settings.shared_with = Some("org".into());
        home.merge(Board::default(), &HashSet::new());
        assert_eq!(home.settings.shared_with.as_deref(), Some("org"));
    }

    #[test]
    fn fold_into_empty_stub_board_preserves_settings_and_audits() {
        let mut stub = Board::empty("orgproj:new/1", "/managed/stub");
        assert!(stub.is_empty_default());

        let mut real = Board::empty("orgproj:old/1", "/repo/real");
        real.settings.auto = true;
        real.settings.slots = 4;
        real.settings.spend_ceiling = Some(25);
        real.audits = serde_json::from_value(serde_json::json!({
            "every": { "kind": "every", "seconds": 3600 },
            "nextAt": 9_000,
            "runs": [{ "card": 1, "at": 1_000, "head": "abc", "commits": 2 }]
        }))
        .unwrap();

        stub.fold(real);
        assert!(stub.settings.auto);
        assert_eq!(stub.settings.slots, 4);
        assert_eq!(stub.settings.spend_ceiling, Some(25));
        assert!(!stub.audits.is_none());
        assert!(stub.audits.has_card(1));
    }
}
