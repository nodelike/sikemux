//! Keeps a board to the work still on it, with nobody asked: a card whose cards under it are all
//! done is done too, a card whose owner's landed commit passed the project's check is done once
//! the owner leaves it or waits on the person, finished and dropped cards leave a few days after
//! they end, and an open card nobody has touched for a week is dropped until someone takes it up.

use super::*;
use crate::server::board_state::BoardParts;

/// How long an open card nobody holds sits untouched before it is dropped.
const UNTOUCHED_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const UNTOUCHED_WHY: &str = "nobody touched it for a week";
const CLOSED_RESULT: &str = "Every card under it is done.";

/// Tidies every board, and answers when the next card comes due to leave or move.
pub fn settle(core: &Arc<Core>) -> Option<u64> {
    let now = epoch_ms();
    let elsewhere = (core.board_above().records_elsewhere)(core);
    let projects: Vec<String> = core
        .boards()
        .state
        .locked()
        .boards
        .values()
        .map(|board| board.folder.clone())
        .filter(|folder| !elsewhere.contains(folder))
        .collect();
    let mut next = None;
    for project in projects {
        close_parents(core, &project);
        close_checked(core, &project);
        let mut state = core.boards().state.locked();
        let kept_until = archive::finished_long_ago(core, &mut state, &project, now);
        if let Some(board) = state.of_mut(&project) {
            let live: HashSet<u64> = board.cards.iter().map(|card| card.id).collect();
            if board.decided.decouple_goals(&live) > 0 {
                core.boards().save(&mut state, &project);
            }
        }
        next = sooner(next, kept_until);
        let (drop_next, cancelled_triggers) = drop_untouched(core, &mut state, &project, now);
        next = sooner(next, drop_next);
        drop(state);
        if !cancelled_triggers.is_empty() {
            (core.board_above().triggers_cancel_ids)(core, &cancelled_triggers);
        }
    }
    next
}

/// Whether `card` is done because every card under it is: it has no ticket of its own and
/// nobody works it.
fn finished_under(core: &Core, card: &Card, under: &[&Card]) -> bool {
    !card.is_standing()
        && card.status != CardStatus::Done
        && card.ticket.is_none()
        && holder(core, card).is_none()
        && !under.is_empty()
        && under
            .iter()
            .all(|card| card.status == CardStatus::Done || card.dropped.is_some())
        && under.iter().any(|card| card.status == CardStatus::Done)
}

fn close_parents(core: &Arc<Core>, project: &str) {
    let mut state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return;
    };
    let mut under: HashMap<u64, Vec<&Card>> = HashMap::new();
    for card in &board.cards {
        if let Some(parent) = card.parent {
            under.entry(parent).or_default().push(card);
        }
    }
    let closing: Vec<u64> = (board.cards.iter())
        .filter(|card| {
            let under = under.get(&card.id).map_or(&[][..], Vec::as_slice);
            finished_under(core, card, under)
        })
        .map(|card| card.id)
        .collect();
    if closing.is_empty() {
        return;
    }
    let mut notices = Vec::new();
    let mut cancelled_triggers = Vec::new();
    for id in closing {
        let changes = Changes {
            status: Some(CardStatus::Done),
            result: Some(CLOSED_RESULT.to_owned()),
            ..Changes::default()
        };
        let by = By::Auto("Board");
        match change_in(core, &mut state, project, &by, id, changes) {
            Ok((_, sent, cancelled)) => {
                notices.extend(sent);
                cancelled_triggers.extend(cancelled);
            }
            Err(error) => eprintln!("sikemux core: the board did not close #{id}: {error}"),
        }
    }
    core.boards().save(&mut state, project);
    drop(state);
    if !cancelled_triggers.is_empty() {
        (core.board_above().triggers_cancel_ids)(core, &cancelled_triggers);
    }
    send_notices(core, notices);
}

/// Closes each card being worked whose owner's landed commit passed the project's check, once the
/// owner has left it or waits on the person. The chief's chat says so, with Undo.
fn close_checked(core: &Arc<Core>, project: &str) {
    let mut state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return;
    };
    let closing: Vec<(u64, String, String)> = (board.cards.iter())
        .filter(|card| !card.is_standing() && card.status == CardStatus::Progress)
        .filter(|card| holder(core, card).is_none() || waits_on_person(core, board, card))
        .filter_map(|card| Some((card.id, card.title.clone(), card.checked.clone()?)))
        .collect();
    if closing.is_empty() {
        return;
    }
    let mut notices = Vec::new();
    let mut closed = Vec::new();
    let mut cancelled_triggers = Vec::new();
    for (id, title, commit) in closing {
        let changes = Changes {
            status: Some(CardStatus::Done),
            result: Some(format!(
                "The project's check passed on {}, its landed work.",
                crate::git::short(&commit)
            )),
            ..Changes::default()
        };
        match change_in(core, &mut state, project, &By::Auto("Board"), id, changes) {
            Ok((_, sent, cancelled)) => {
                notices.extend(sent);
                cancelled_triggers.extend(cancelled);
                closed.push((id, title, commit));
            }
            Err(error) => eprintln!("sikemux core: the board did not close #{id}: {error}"),
        }
    }
    core.boards().save(&mut state, project);
    drop(state);
    if !cancelled_triggers.is_empty() {
        (core.board_above().triggers_cancel_ids)(core, &cancelled_triggers);
    }
    send_notices(core, notices);
    for (id, title, commit) in closed {
        (core.board_above().chief_card_closed)(core, project, id, &title, &commit);
    }
}

/// The cards that stay on the board though nobody holds them: what a card being worked waits
/// on, and a card with an unfinished card under it still on the board.
fn wanted(board: &Board) -> HashSet<u64> {
    let mut wanted = HashSet::new();
    for card in &board.cards {
        let worked = card.status == CardStatus::Progress
            || (card.status == CardStatus::Open && card.owner.is_some());
        if worked {
            wanted.extend(card.depends_on.iter().copied());
        }
        if card.status != CardStatus::Done && card.dropped.is_none() {
            wanted.extend(card.parent);
        }
    }
    wanted
}

/// Drops the open cards nobody has touched for long, and brings back each one the board dropped
/// that was taken up, changed or is wanted again. Answers when the next card comes due to drop
/// along with any wait-barrier chaser trigger IDs that must be cancelled after releasing board state.
fn drop_untouched(
    core: &Core,
    state: &mut State,
    project: &str,
    now: u64,
) -> (Option<u64>, Vec<u64>) {
    let Some(board) = state.of(project) else {
        return (None, Vec::new());
    };
    let wanted = wanted(board);
    let idle: HashSet<u64> = (board.cards.iter())
        .filter(|card| {
            !card.is_standing()
                && card.status == CardStatus::Open
                && card.owner.is_none()
                && !wanted.contains(&card.id)
        })
        .map(|card| card.id)
        .collect();
    let Some(board) = state.of_mut(project) else {
        return (None, Vec::new());
    };
    let mut changed = false;
    let mut next = None;
    let mut cancelled_triggers = Vec::new();
    for card in &mut board.cards {
        let touched = card.updated_at.max(card.acted_at);
        let idle = idle.contains(&card.id);
        match &card.dropped {
            Some(dropped) if dropped.by == DroppedBy::Board && (!idle || touched > dropped.at) => {
                card.dropped = None;
                card.updated_at = now;
                changed = true;
            }
            Some(_) => {}
            None if idle && touched + UNTOUCHED_MS <= now => {
                card.dropped = Some(CardDropped {
                    at: now,
                    by: DroppedBy::Board,
                    why: UNTOUCHED_WHY.to_owned(),
                    instead: None,
                });
                cancelled_triggers.extend(barriers::collect_card_chaser_triggers(card));
                changed = true;
            }
            None if idle => next = sooner(next, Some(touched + UNTOUCHED_MS)),
            None => {}
        }
    }
    if changed {
        core.boards().save(state, project);
    }
    (next, cancelled_triggers)
}
