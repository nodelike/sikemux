//! Finished and dropped cards move to a file beside the boards a few days after they finish, and a full
//! board moves its oldest ones there at once, so a large reservoir keeps taking cards without
//! the person clearing any.

use crate::server::board_state::BoardParts;
use std::io::Write;

use super::*;

const FOLDER: &str = "board-archive";
/// Archiving starts this far below the limit and frees as many again, so it
/// does not run for every card added and the board keeps room for fix cards.
pub const ROOM_KEPT: usize = 100;
/// How long a finished card stays on its board.
const KEPT_MS: u64 = 3 * 24 * 60 * 60 * 1000;

fn may_archive(state: &State, project: &str, parents: &HashSet<u64>, card: &Card) -> bool {
    !card.is_standing()
        && (card.status == CardStatus::Done || card.dropped.is_some())
        && !parents.contains(&card.id)
        && !state.work.contains_key(&(project.to_owned(), card.id))
        && (card.ticket.as_ref()).is_none_or(|ticket| ticket.synced == Some(CardStatus::Done))
}

/// Moves finished cards off a full board, the oldest first. A finished card
/// with cards under it stays until they have gone.
pub fn make_room(boards: &Boards, state: &mut State, project: &str) {
    let Some(board) = state.of(project) else {
        return;
    };
    if board.cards.len() + ROOM_KEPT < MAX_CARDS {
        return;
    }
    let mut oldest: Vec<(u64, u64)> = (finished(state, project).into_iter())
        .map(|card| (card.ended_at(), card.id))
        .collect();
    oldest.sort_unstable();
    oldest.truncate(board.cards.len() + 2 * ROOM_KEPT - MAX_CARDS);
    move_off(
        boards,
        state,
        project,
        oldest.into_iter().map(|(_, id)| id).collect(),
    );
}

/// Moves off the board the cards that finished long enough ago, and answers when the next one
/// that may go will have.
pub fn finished_long_ago(core: &Core, state: &mut State, project: &str, now: u64) -> Option<u64> {
    let (old, young): (Vec<&Card>, Vec<&Card>) =
        (finished(state, project).into_iter()).partition(|card| card.ended_at() + KEPT_MS <= now);
    let next = young.iter().map(|card| card.ended_at() + KEPT_MS).min();
    let going = old.iter().map(|card| card.id).collect();
    move_off(core.boards(), state, project, going);
    next
}

/// The finished cards that may leave the board: none under them, none being worked, and their
/// ticket told they are done.
fn finished<'a>(state: &'a State, project: &str) -> Vec<&'a Card> {
    let Some(board) = state.of(project) else {
        return Vec::new();
    };
    let parents: HashSet<u64> = board.cards.iter().filter_map(|card| card.parent).collect();
    (board.cards.iter())
        .filter(|card| may_archive(state, project, &parents, card))
        .collect()
}

fn move_off(boards: &Boards, state: &mut State, project: &str, going: HashSet<u64>) {
    if going.is_empty() {
        return;
    }
    let Some(board) = state.of_mut(project) else {
        return;
    };
    let (gone, kept): (Vec<Card>, Vec<Card>) = std::mem::take(&mut board.cards)
        .into_iter()
        .partition(|card| going.contains(&card.id));
    board.cards = kept;
    for card in &mut board.cards {
        card.depends_on.retain(|other| !going.contains(other));
    }
    board.decided.decouple_goal_ids(&going);
    for card in &gone {
        board.ci_failing.forget(&card.ci);
    }
    boards.save(state, project);
    if let Some(data) = boards.folder.as_deref().and_then(Path::parent) {
        append(file(data, project), gone);
    }
}

/// The cards of the project at `folder` that moved off its board, by id and when they were made.
pub fn archived(boards: &Boards, folder: &str) -> HashSet<(u64, u64)> {
    #[derive(Deserialize)]
    struct Archived {
        id: u64,
        at: u64,
    }
    let Some(data) = boards.folder.as_deref().and_then(Path::parent) else {
        return HashSet::new();
    };
    let Ok(text) = std::fs::read_to_string(file(data, folder)) else {
        return HashSet::new();
    };
    (text.lines())
        .filter_map(|line| serde_json::from_str::<Archived>(line).ok())
        .map(|card| (card.id, card.at))
        .collect()
}

fn file(data: &Path, project: &str) -> PathBuf {
    (data.join(FOLDER))
        .join(kept::file_for(project))
        .with_extension("jsonl")
}

/// Adds the cards to their board's file, off the thread that holds the boards.
fn append(path: PathBuf, cards: Vec<Card>) {
    let written = move || -> std::io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        for card in &cards {
            writeln!(file, "{}", serde_json::to_string(card)?)?;
        }
        Ok(())
    };
    let spawned = std::thread::Builder::new()
        .name("sikemux-board-archive".into())
        .spawn(move || {
            if let Err(error) = written() {
                eprintln!("sikemux core: finished cards were not archived: {error}");
            }
        });
    if let Err(error) = spawned {
        eprintln!("sikemux core: finished cards were not archived: {error}");
    }
}
