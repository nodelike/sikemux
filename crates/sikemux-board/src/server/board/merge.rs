//! A project's board joining another's as two projects merge, and leaving it again.

use sikemux_process::sync::Locked;

use super::*;
use crate::server::board_state::BoardParts;
use crate::server::project_move::{ProjectMove, Span};

/// How much a project's board holds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Holds {
    pub cards: usize,
    pub decisions: usize,
}

pub fn holds(core: &Core, folder: &str) -> Holds {
    let state = core.boards().state.locked();
    state.of(folder).map_or_else(Holds::default, |board| Holds {
        cards: board.cards.len(),
        decisions: board.decided.kept(),
    })
}

/// Whether another computer keeps the project's board, and this one only has a copy.
pub fn kept_elsewhere(core: &Core, folder: &str) -> bool {
    let state = core.boards().state.locked();
    state.of(folder).is_some_and(|board| board.mirrored)
}

/// The last card and decision numbers the board kept under `key` gave out.
pub fn last_numbers(core: &Core, key: &str) -> (u64, u64) {
    let state = core.boards().state.locked();
    (state.boards.get(key)).map_or((0, 0), |board| {
        (board.next.saturating_sub(1), board.decided.last())
    })
}

/// All the settled decisions of the board kept under `key`.
pub fn decisions(core: &Core, key: &str) -> Vec<sikemux_view::slice::Decision> {
    let state = core.boards().state.locked();
    (state.boards.get(key)).map_or_else(Vec::new, |board| board.decided.all().to_vec())
}

/// Sets aside numbers on the board `into` for all that `from` holds, so nothing made meanwhile
/// takes them. Decisions made since keep their own.
pub fn reserve(core: &Core, from: &str, into: &str, into_folder: &str) -> (Span, Span) {
    if from == into {
        return Default::default();
    }
    let boards = core.boards();
    let mut state = boards.state.locked();
    let Some((cards, decisions)) =
        (state.boards.get(from)).map(|board| (board.next.saturating_sub(1), board.decided.last()))
    else {
        return Default::default();
    };
    let board =
        (state.boards.entry(into.to_owned())).or_insert_with(|| Board::empty(into, into_folder));
    let taken = (
        Span {
            by: board.next.saturating_sub(1),
            count: cards,
        },
        Span {
            by: board.decided.last(),
            count: decisions,
        },
    );
    board.next = taken.0.by + cards + 1;
    board.decided.skip_to(taken.1.by + decisions);
    boards.save_key(&mut state, into);
    taken
}

/// Moves the cards, decisions, checks, runs and archive of one project to the other's board. A
/// merge leaves the board they came from, with its settings, for an undo to fill again.
pub fn move_project(core: &Core, moving: &ProjectMove) -> Result<(), String> {
    if moving.shares_record() {
        return Ok(());
    }
    let (from, into) = (&moving.from.key, &moving.into.key);
    let boards = core.boards();
    let mut state = boards.state.locked();
    let goes = |span: Span, id: u64| !moving.back || span.took(id);
    let Some(leaving) = state.boards.get_mut(from) else {
        return Ok(());
    };
    let (cards, kept): (Vec<Card>, Vec<Card>) = std::mem::take(&mut leaving.cards)
        .into_iter()
        .partition(|card| goes(moving.cards, card.id));
    leaving.cards = kept;
    let gone: HashSet<u64> = cards.iter().map(|card| card.id).collect();
    for card in &mut leaving.cards {
        card.depends_on.retain(|other| !gone.contains(other));
        if card.parent.is_some_and(|parent| gone.contains(&parent)) {
            card.parent = None;
        }
    }
    let decisions = (leaving.decided).split_off(|decision| goes(moving.decisions, decision.id));
    leaving.decided.decouple_goal_ids(&gone);
    let receipts = (leaving.receipts).leaving(moving.back.then_some(moving.cards));
    leaving.places.take();

    let folder = moving.into.folder.clone();
    let board = (state.boards.entry(into.clone())).or_insert_with(|| Board::empty(into, &folder));
    for mut card in cards {
        card.parent = (card.parent.filter(|id| gone.contains(id))).map(|id| moving.card(id));
        card.depends_on.retain(|id| gone.contains(id));
        for id in card.depends_on.iter_mut().chain([&mut card.id]) {
            *id = moving.card(*id);
        }
        if !board.cards.iter().any(|own| own.id == card.id) {
            board.cards.push(card);
        }
    }
    for mut decision in decisions {
        decision.goal = (decision.goal)
            .filter(|goal| goes(moving.cards, *goal))
            .map(|goal| moving.card(goal));
        for id in [&mut decision.supersedes, &mut decision.superseded_by] {
            *id = id.map(|id| moving.decision(id));
        }
        decision.id = moving.decision(decision.id);
        board.decided.take(decision);
    }
    (board.receipts).take(receipts, |id| moving.card(id));
    board.places.take();
    if moving.back {
        let restored = board.receipts.clone();
        if let Some(leaving) = state.boards.get_mut(from) {
            leaving.receipts.forget_copies(&restored);
        }
    }

    // Kept twice for a moment rather than not at all, should the core stop between the two.
    boards.save_key(&mut state, into);
    boards.writer.flush();
    boards.save_key(&mut state, from);
    boards.writer.flush();
    (state.work).retain(|(project, _), _| *project != moving.from.folder);
    drop(state);

    move_runs(boards, moving);
    move_working_state(boards, moving)?;
    archive::move_project(boards, moving)
}

fn move_runs(boards: &Boards, moving: &ProjectMove) {
    let mut runs = boards.runs.export_deltas(&moving.from.key);
    runs.retain(|run| !moving.back || moving.cards.took(run.work_id));
    for run in &mut runs {
        run.work_id = moving.card(run.work_id);
        run.promoted_work_id = run.promoted_work_id.map(|id| moving.card(id));
    }
    boards.runs.merge_deltas(&moving.into.key, runs);
    boards.runs.follow(moving);
}

fn move_working_state(boards: &Boards, moving: &ProjectMove) -> Result<(), String> {
    let mut states = boards.working_state.export_project(&moving.from.key);
    states.retain(|state| !moving.back || moving.cards.took(state.work_id));
    for state in &mut states {
        state.work_id = moving.card(state.work_id);
    }
    (boards.working_state)
        .merge_project(&moving.into.key, states, epoch_ms())
        .map(drop)
}
