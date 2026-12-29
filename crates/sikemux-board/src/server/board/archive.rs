//! Finished and dropped cards move to a file beside the boards a few days after they finish, and a full
//! board moves its oldest ones there at once, so a large reservoir keeps taking cards without
//! the person clearing any.

use crate::server::board_state::BoardParts;
use crate::server::project_move::ProjectMove;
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
        .filter_map(|line| sikemux_base::json::from_str::<Archived>(line).ok())
        .map(|card| (card.id, card.at))
        .collect()
}

fn file(data: &Path, project: &str) -> PathBuf {
    (data.join(FOLDER))
        .join(kept::file_for(project))
        .with_extension("jsonl")
}

/// Adds the archived cards of a project that merges to the other's file, under their new
/// numbers. An undo takes them out of it again; the first file is never changed by a merge.
pub(super) fn move_project(boards: &Boards, moving: &ProjectMove) -> Result<(), String> {
    let Some(data) = boards.folder.as_deref().and_then(Path::parent) else {
        return Ok(());
    };
    let (from, into) = (
        file(data, &moving.from.folder),
        file(data, &moving.into.folder),
    );
    let read = |path: &Path| match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("The finished cards could not be read: {error}")),
    };
    let leaving = read(&from)?;
    if leaving.is_empty() {
        return Ok(());
    }
    let mut own: HashSet<(u64, u64)> = (read(&into)?.lines())
        .filter_map(|line| sikemux_base::json::from_str::<Card>(line).ok())
        .map(|card| (card.id, card.at))
        .collect();
    let mut stays = String::new();
    let mut cards = Vec::new();
    for line in leaving.lines() {
        let card = sikemux_base::json::from_str::<Card>(line).ok();
        let Some(mut card) = card.filter(|card| !moving.back || moving.cards.took(card.id)) else {
            stays.push_str(line);
            stays.push('\n');
            continue;
        };
        card.id = moving.card(card.id);
        card.parent = card.parent.map(|id| moving.card(id));
        for id in &mut card.depends_on {
            *id = moving.card(*id);
        }
        if own.insert((card.id, card.at)) {
            cards.push(card);
        }
    }
    let unkept = |error: std::io::Error| format!("The finished cards could not be kept: {error}");
    write(&into, &cards).map_err(unkept)?;
    if moving.back && stays.len() != leaving.len() {
        sikemux_process::files::write_atomic(&from, stays.as_bytes(), false).map_err(unkept)?;
    }
    Ok(())
}

fn write(path: &Path, cards: &[Card]) -> std::io::Result<()> {
    if cards.is_empty() {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    for card in cards {
        writeln!(file, "{}", serde_json::to_string(card)?)?;
    }
    Ok(())
}

/// Adds the cards to their board's file, off the thread that holds the boards.
fn append(path: PathBuf, cards: Vec<Card>) {
    let spawned = std::thread::Builder::new()
        .name("sikemux-board-archive".into())
        .spawn(move || {
            if let Err(error) = write(&path, &cards) {
                eprintln!("sikemux core: finished cards were not archived: {error}");
            }
        });
    if let Err(error) = spawned {
        eprintln!("sikemux core: finished cards were not archived: {error}");
    }
}
