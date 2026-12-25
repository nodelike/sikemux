//! A project's rules, knowledge and decisions joining another's as two projects merge, and
//! leaving again as that merge is undone.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use rusqlite::{params, params_from_iter, types::Value as Cell, Connection};
use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;
use sikemux_view::memory::{Knowledge, Learned, MemoryRule, Moved, Store};
use sikemux_view::slice::Decision;

use super::{moving, now_check::SetAside, spec, tell_clients, Core, Held, State};
use crate::server::parts::Parts;
use crate::server::project_move::ProjectMove;
use crate::server::CoreResult;

/// The tables kept beside the entries, by the column that says whose a row is.
const BESIDE: [(&str, &str, &str); 7] = [
    ("rule_candidates", "candidate_id", "store_key"),
    ("memory_edges", "edge_id", "store_key"),
    ("dream_preimages", "dream_run_id", "store_key"),
    ("dream_runs", "dream_run_id", "store_key"),
    ("detector_rules", "detector_id", "scope_key"),
    ("sources", "source_id", "store_key"),
    ("source_chunks", "chunk_id", "store_key"),
];

/// Both stores as they were, to take them apart again.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Before {
    from: Option<Held>,
    into: Option<Held>,
    /// Entries of `from` whose number `into` already has, and the one each takes.
    renumbered: BTreeMap<u64, u64>,
    /// Entries of other stores that go back to `from` if their own move is undone.
    absorbed: BTreeMap<String, BTreeSet<u64>>,
    rows: Vec<Vec<String>>,
    signals: Vec<Signal>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Signal {
    kind: String,
    id: u64,
    subtype: Option<String>,
    refs: Option<String>,
    topics: Option<String>,
    review_after: Option<i64>,
}

/// How many notes a project keeps: its rules and what is known of it.
pub(crate) fn notes(core: &Core, folder: &str) -> usize {
    let state = core.memory().state.locked();
    state.own(folder).map_or(0, Held::active_len)
}

/// The numbers of all a project keeps here, to tell later whether something was added.
pub(crate) fn ids(core: &Core, key: &str) -> BTreeSet<u64> {
    let state = core.memory().state.locked();
    (state.held.get(key)).map(own_ids).unwrap_or_default()
}

fn own_ids(held: &Held) -> BTreeSet<u64> {
    (held.rules.iter().map(|rule| rule.id))
        .chain(held.knowledge.iter().map(|known| known.id))
        .chain(held.set_aside.iter().map(|aside| aside.rule.id))
        .collect()
}

/// Why no store can move right now, said for the person.
pub(crate) fn refusal(core: &Core) -> Option<String> {
    promoting(&core.memory().state.locked())
}

fn promoting(state: &State) -> Option<String> {
    (state.promoting)
        .map(|id| format!("Rule #{id} is being written into a playbook. Try again in a moment."))
}

/// Reads both stores, setting aside a new number for each entry whose own is taken.
fn before(
    state: &mut State,
    connection: &Connection,
    moving: &ProjectMove,
) -> Result<Before, String> {
    let (from, into) = (&moving.from.key, &moving.into.key);
    let mut before = Before {
        from: state.held.get(from).cloned(),
        into: state.held.get(into).cloned(),
        renumbered: BTreeMap::new(),
        absorbed: BTreeMap::new(),
        rows: Vec::new(),
        signals: Vec::new(),
    };
    if moving.shares_record() {
        before.from = None;
        before.into = None;
        return Ok(before);
    }
    let taken = before.into.as_ref().map(own_ids).unwrap_or_default();
    let leaving = before.from.as_ref().map(own_ids).unwrap_or_default();
    for id in leaving.intersection(&taken) {
        let fresh = fresh_id(state, into);
        before.renumbered.insert(*id, fresh);
    }
    for held in state.held.values() {
        let going = moving::absorbed_from(held, from);
        if !going.is_empty() {
            before.absorbed.insert(held.key.clone(), going);
        }
    }
    let read =
        || -> rusqlite::Result<_> { Ok((rows(connection, from)?, signals(connection, from)?)) };
    (before.rows, before.signals) =
        read().map_err(|error| format!("Its memory could not be read: {error}"))?;
    Ok(before)
}

fn fresh_id(state: &mut State, key: &str) -> u64 {
    let fresh = state.next_id(key);
    // A project with nothing kept yet has no store to remember the number.
    state.free_elsewhere = state.free_elsewhere.max(fresh + 1);
    fresh
}

fn rows(connection: &Connection, key: &str) -> rusqlite::Result<Vec<Vec<String>>> {
    BESIDE
        .iter()
        .map(|(table, id, whose)| {
            connection
                .prepare(&format!("SELECT {id} FROM {table} WHERE {whose} = ?1"))?
                .query_map([key], |row| row.get(0))?
                .collect()
        })
        .collect()
}

fn signals(connection: &Connection, key: &str) -> rusqlite::Result<Vec<Signal>> {
    connection
        .prepare(
            "SELECT kind, id, entry_subtype, source_refs_json, topics_json, review_after
             FROM entries
             WHERE key = ?1 AND coalesce(entry_subtype, source_refs_json, topics_json,
                                         review_after) IS NOT NULL",
        )?
        .query_map([key], |row| {
            Ok(Signal {
                kind: row.get(0)?,
                id: row.get::<_, i64>(1)?.max(0) as u64,
                subtype: row.get(2)?,
                refs: row.get(3)?,
                topics: row.get(4)?,
                review_after: row.get(5)?,
            })
        })?
        .collect()
}

/// Moves all of one project's memory into the other's, after its board moved. `keep` is handed
/// how both stood before anything moves, and nothing is written to either in between.
pub(crate) fn join(
    core: &Core,
    moving: &ProjectMove,
    keep: impl FnOnce(&Before) -> CoreResult<()>,
) -> CoreResult<()> {
    let (from, into) = (&moving.from.key, &moving.into.key);
    let decisions = crate::server::board::merge::decisions(core, into);
    let by = crate::server::board::goal::learned(core, None);
    let memory = core.memory();
    let mut state = memory.state.locked();
    if let Some(refusal) = promoting(&state) {
        return Err(refusal.into());
    }
    let before = before(&mut state, memory.db.locked().connection(), moving)?;
    keep(&before)?;
    if let Some(mut leaving) = before.from.clone() {
        for (old, new) in &before.renumbered {
            renumber(&mut leaving, *old, *new);
        }
        mark(&mut leaving, from, &by);
        for removed in &mut leaving.removed {
            removed.follow(moving);
        }
        let mut held = (before.into.clone()).unwrap_or_else(|| Held::new(into, Store::Project));
        held.next = (state.held.get(into)).map_or(held.next, |now| now.next.max(held.next));
        held.was.insert(from.clone());
        held.take_in(leaving);
        settle(&mut held, decisions);
        state.held.insert(into.clone(), held);
        memory.saved(&mut state, into)?;
        state.held.remove(from);
        memory.forget(from);
    }
    for (key, going) in &before.absorbed {
        // Its own store has a new key by now when it is the one that moved.
        let key = if key == from { into } else { key };
        if let Some(held) = state.held.get_mut(key) {
            moving::absorbed_to(held, going, into);
            memory.save(&mut state, key);
        }
    }
    let signals = (before.signals.iter().cloned())
        .map(|mut signal| {
            signal.id = (before.renumbered.get(&signal.id).copied()).unwrap_or(signal.id);
            signal
        })
        .collect();
    let mut db = memory.db.locked();
    let carried = carry(db.connection_mut(), into, &before, signals, false);
    drop((db, state));
    tell_clients(core, true);
    carried.map_err(|error| format!("Its memory could not be moved: {error}").into())
}

/// Gives a project its memory back, with what was changed in it meanwhile, after its board
/// moved back.
pub(crate) fn part(core: &Core, moving: &ProjectMove, before: &Before) -> Result<(), String> {
    let (from, into) = (&moving.from.key, &moving.into.key);
    let (theirs, own) = (
        crate::server::board::merge::decisions(core, from),
        crate::server::board::merge::decisions(core, into),
    );
    let memory = core.memory();
    let mut state = memory.state.locked();
    let mut since = signals(memory.db.locked().connection(), into)
        .map_err(|error| format!("Its memory could not be read: {error}"))?;
    if let Some(first) = &before.from {
        let first_ids = first_ids(first, before);
        since.retain_mut(|signal| {
            let id = first_ids.get(&signal.id).copied();
            signal.id = id.unwrap_or(signal.id);
            id.is_some()
        });
        let mut taken = first.clone();
        if let Some(held) = (state.held.get_mut(into)).filter(|held| held.was.contains(from)) {
            take_back(&mut taken, held, before, from);
            settle(held, own);
            taken.next = taken.next.max(held.next);
        }
        // One that is there never left, or is back already with what changed in it since.
        let mut back = state.held.remove(from).unwrap_or(taken);
        settle(&mut back, theirs);
        state.held.insert(from.clone(), back);
        memory.saved(&mut state, from)?;
        memory.saved(&mut state, into)?;
        if before.into.is_none() && state.held.get(into).is_some_and(is_empty) {
            state.held.remove(into);
            memory.forget(into);
        }
    }
    for (key, going) in &before.absorbed {
        if let Some(held) = state.held.get_mut(key) {
            moving::absorbed_to(held, going, from);
            memory.save(&mut state, key);
        }
    }
    since.extend(before.signals.iter().cloned());
    let mut db = memory.db.locked();
    let carried = carry(db.connection_mut(), from, before, since, true);
    drop((db, state));
    tell_clients(core, true);
    carried.map_err(|error| format!("Its memory could not be moved back: {error}"))
}

fn is_empty(held: &Held) -> bool {
    held.len() == 0 && held.set_aside.is_empty() && held.decisions.is_empty()
}

fn settle(held: &mut Held, decisions: Vec<Decision>) {
    held.decisions = decisions;
    (held.spec).refresh_prefix_hash(&held.rules, &held.decisions);
}

/// Says which project each entry came from, unless it already says where it came from.
fn mark(held: &mut Held, from: &str, by: &Learned) {
    let moved = || {
        Some(Moved {
            by: by.clone(),
            from: from.to_owned(),
        })
    };
    for rule in held.rules.iter_mut().filter(|rule| rule.moved.is_none()) {
        rule.moved = moved();
    }
    for known in (held.knowledge.iter_mut()).filter(|known| known.moved.is_none()) {
        known.moved = moved();
    }
}

fn renumber(held: &mut Held, old: u64, new: u64) {
    let follow = |id: &mut u64| {
        if *id == old {
            *id = new;
        }
    };
    let set_aside = held.set_aside.iter_mut().map(|aside| &mut aside.rule);
    for rule in held.rules.iter_mut().chain(set_aside) {
        follow(&mut rule.id);
        rule.supersedes.iter_mut().for_each(follow);
        rule.superseded_by.iter_mut().for_each(follow);
    }
    for known in &mut held.knowledge {
        follow(&mut known.id);
        known.supersedes.iter_mut().for_each(follow);
        known.superseded_by.iter_mut().for_each(follow);
    }
    for removed in &mut held.removed {
        follow(removed.id_mut());
    }
    for receipt in (held.spec.receipts.iter_mut()).filter(|kept| kept.kind == spec::SpecKind::Rule)
    {
        follow(&mut receipt.entry_id);
    }
    if let Some(times) = held.said_again_log.remove(&old) {
        held.said_again_log.insert(new, times);
    }
    if held.graduation_prompted.remove(&old) {
        held.graduation_prompted.insert(new);
    }
    if let Some(child) = held.waiting_targets.remove(&old) {
        held.waiting_targets.insert(new, child);
    }
    moving::renumbered(held, old, new);
    // The old number stays with the entry of the other project that had it all along.
    held.renumbered.remove(&old);
}

/// The number each entry had before the merge, by the one it has in it.
fn first_ids(first: &Held, before: &Before) -> BTreeMap<u64, u64> {
    (own_ids(first).into_iter())
        .map(|id| (before.renumbered.get(&id).copied().unwrap_or(id), id))
        .collect()
}

/// Takes out of `held` what came from `back`, as each entry reads now. One that is gone was
/// removed since.
fn take_back(back: &mut Held, held: &mut Held, before: &Before, from: &str) {
    let first_ids = first_ids(back, before);
    let theirs = |id: u64| first_ids.contains_key(&id);
    let first = |id: &mut u64| {
        if let Some(old) = first_ids.get(id) {
            *id = *old;
        }
    };
    let unmark = |moved: &mut Option<Moved>, unmarked: &HashSet<u64>, id: u64| {
        if unmarked.contains(&id) && moved.as_ref().is_some_and(|moved| moved.from == from) {
            *moved = None;
        }
    };
    let unmarked: HashSet<u64> = (back.rules.iter())
        .filter(|rule| rule.moved.is_none())
        .map(|rule| rule.id)
        .chain(
            (back.knowledge.iter())
                .filter(|known| known.moved.is_none())
                .map(|known| known.id),
        )
        .collect();

    let restore = |rule: &mut MemoryRule| {
        first(&mut rule.id);
        rule.supersedes.iter_mut().for_each(first);
        rule.superseded_by.iter_mut().for_each(first);
        unmark(&mut rule.moved, &unmarked, rule.id);
    };
    back.rules = held.rules.extract_if(.., |rule| theirs(rule.id)).collect();
    back.rules.iter_mut().for_each(restore);
    back.set_aside = (held.set_aside)
        .extract_if(.., |aside: &mut SetAside| theirs(aside.rule.id))
        .collect();
    (back.set_aside.iter_mut()).for_each(|aside| restore(&mut aside.rule));
    let restore = |known: &mut Knowledge| {
        first(&mut known.id);
        known.supersedes.iter_mut().for_each(first);
        known.superseded_by.iter_mut().for_each(first);
        unmark(&mut known.moved, &unmarked, known.id);
    };
    back.knowledge = held
        .knowledge
        .extract_if(.., |known| theirs(known.id))
        .collect();
    back.knowledge.iter_mut().for_each(restore);

    held.removed
        .retain_mut(|removed| !theirs(*removed.id_mut()));
    for ids in [
        &mut held.not_now,
        &mut held.waiting,
        &mut held.graduation_prompted,
    ] {
        ids.retain(|id| !theirs(*id));
    }
    held.waiting_targets.retain(|id, _| !theirs(*id));
    held.dropped.retain(|id, _| !theirs(*id));
    held.refused.retain(|id, _| !theirs(*id));
    held.said_again_log.retain(|id, _| !theirs(*id));
    let into = before.into.as_ref();
    held.absorbed = into.map_or_else(Vec::new, |into| into.absorbed.clone());
    held.was = into.map_or_else(BTreeSet::new, |into| into.was.clone());
    held.renumbered = into.map_or_else(BTreeMap::new, |into| into.renumbered.clone());
    held.tombstones = into.map_or_else(BTreeMap::new, |into| into.tombstones.clone());
    held.seeding = into.and_then(|into| into.seeding.clone());
    let own = into.map(|into| into.spec.clone()).unwrap_or_default();
    if held.spec.receipts.len() == own.receipts.len() + back.spec.receipts.len() {
        held.spec = own;
    }
}

/// Points the rows kept beside the entries at the store under `key`, and writes the first of
/// `signals` for each entry that has none.
fn carry(
    connection: &mut Connection,
    key: &str,
    before: &Before,
    signals: Vec<Signal>,
    back: bool,
) -> rusqlite::Result<()> {
    let tx = connection.transaction()?;
    for ((table, id, whose), rows) in BESIDE.iter().zip(&before.rows) {
        for some in rows.chunks(500) {
            let places = vec!["?"; some.len()].join(", ");
            let values = std::iter::once(key.to_owned())
                .chain(some.iter().cloned())
                .map(Cell::from);
            // Something both projects read or were offered stays where it is.
            tx.execute(
                &format!("UPDATE OR IGNORE {table} SET {whose} = ? WHERE {id} IN ({places})"),
                params_from_iter(values),
            )?;
        }
    }
    let edges = (BESIDE.iter().zip(&before.rows)).find(|((table, ..), _)| *table == "memory_edges");
    for (old, new) in &before.renumbered {
        let (was, is) = if back { (new, old) } else { (old, new) };
        for edge in edges.iter().flat_map(|(_, edges)| *edges) {
            tx.execute(
                "UPDATE memory_edges
                 SET from_id = iif(from_id = ?2, ?3, from_id), to_id = iif(to_id = ?2, ?3, to_id)
                 WHERE edge_id = ?1",
                params![edge, *was as i64, *is as i64],
            )?;
        }
    }
    for signal in signals {
        tx.execute(
            "UPDATE entries
             SET entry_subtype = ?4, source_refs_json = ?5, topics_json = ?6, review_after = ?7
             WHERE key = ?1 AND kind = ?2 AND id = ?3
                   AND coalesce(entry_subtype, source_refs_json, topics_json, review_after) IS NULL",
            params![
                key,
                signal.kind,
                signal.id as i64,
                signal.subtype,
                signal.refs,
                signal.topics,
                signal.review_after,
            ],
        )?;
    }
    tx.commit()
}
