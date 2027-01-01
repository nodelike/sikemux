//! The person's asks: each message they send an agent waits through that agent's turn, and becomes
//! a task on its project's board only when the turn hands it on as work, a start or a message with
//! `work`, to the agents it reached. A turn that hands it on as no work answered it, and it goes.
//! A task is kept until its change is in the app the person runs, landed by the first commit of
//! its own one of its holders lands after taking it. It outlives the agents on it: once every one
//! has closed before its work reached the project's branch, nobody has it. An agent closes one
//! handled without a hand-off with `task_update`'s `asked`.

use super::*;
use crate::cli::protocol::HarnessRequest;
use crate::server::board::asked::{Asked, Holder, Stood};
use crate::server::board::{Board, Card};
use crate::server::board_state::BoardParts;
use crate::server::chat_state::ChatParts;
use crate::text::{clipped, clipped_line};
use serde_json::{json, Value};
use sikemux_markdown::paths::is_image_path;
use sikemux_repo::server::agent_now::AgentNowCore;
use sikemux_view::goals::{AgentDesk, DeskPage};
use sikemux_view::now::{AskCall, AskSaid, AskStand, NowAsk};
use std::collections::{BTreeMap, BTreeSet};

const TITLE_CHARS: usize = 160;
/// How long an ask stays on the Now card once its change is in the app the person runs.
const SHOWN_IN_BUILD_MS: u64 = 24 * 60 * 60 * 1000;
/// The same words to the same agent within this long are one ask, sent again.
const SAME_ASK_MS: u64 = 10 * 60 * 1000;
/// Rapid follow-up steering messages sent to the same agent while its unbound turn is still active
/// coalesce into that same ask instead of spawning duplicate standalone Work cards.
const STEERING_BURST_MS: u64 = 15_000;
/// The most pages, and the most files, an ask keeps of what was opened while it was answered.
const MOST_OPENED: usize = 24;
/// The most the person sent under one ask that it keeps, the ask itself and the latest.
const MOST_SAID: usize = 24;
const SAID_CHARS: usize = 4000;

/// An ask as an earlier core kept it in `now.json`, which moves onto its project's board.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Carried {
    project: String,
    title: String,
    at: u64,
    #[serde(flatten)]
    asked: Asked,
}

/// Puts the asks an earlier core kept in `now.json` on their projects' boards, once a copy of
/// that file as it was is kept beside it.
pub(super) fn carry_over(core: &Core) {
    if core.now().state.locked().asks.is_empty() {
        return;
    }
    if let Err(error) = core.now().kept.copy_once("before-tasks") {
        eprintln!("sikemux core: the asks stay in now.json, as it could not be copied: {error}");
        return;
    }
    let carried = std::mem::take(&mut core.now().state.locked().asks);
    let boards = core.boards();
    let mut state = boards.state.locked();
    let mut folders = BTreeSet::new();
    for ask in carried {
        let Some(folder) = folder_of(core, &ask.project) else {
            continue;
        };
        let board = state.made(&folder);
        let moved_before =
            asks(board).any(|(card, asked)| card.at() == ask.at && asked.to == ask.asked.to);
        if !moved_before {
            board.ask(ask.title, ask.at, ask.asked);
            folders.insert(folder);
        }
    }
    for folder in folders {
        boards.save(&mut state, &folder);
    }
    drop(state);
    let now = core.now();
    now.kept.save(&*now.state.locked());
    core.changed(What::View);
}

/// The folder of the workspace project `project`.
fn folder_of(core: &Core, project: &str) -> Option<String> {
    (core.workspaces().projects().into_iter())
        .find(|it| it.id == project)
        .map(|it| it.path.to_string_lossy().into_owned())
}

/// The folder of the project `agent` works in.
fn folder_of_agent(core: &Core, agent: &str) -> Option<String> {
    folder_of(core, &core.workspaces().agent(agent)?.project)
}

fn stood(core: &Core, agent: &str) -> Option<Stood> {
    let work = core.inbox().ending(agent)?.work?;
    Some(Stood {
        changes: work.changes,
        head: work.head,
    })
}

fn holder(core: &Core, agent: &str) -> Holder {
    Holder {
        agent: agent.to_owned(),
        before: stood(core, agent),
    }
}

/// Whether `holder`'s work, which stands at `now`, moved since it took the ask.
fn moved(now: Option<&Stood>, holder: &Holder) -> bool {
    now.is_some_and(|now| now.changes != WorkAt::None && holder.before.as_ref() != Some(now))
}

/// Changes the asks of every board, saving each board `change` says it changed.
fn change(core: &Core, mut change: impl FnMut(&mut Board, u64) -> bool) {
    let at = epoch_ms();
    let boards = core.boards();
    let mut state = boards.state.locked();
    let changed: Vec<String> = (state.boards.values_mut())
        .filter_map(|board| change(board, at).then(|| board.folder().to_owned()))
        .collect();
    for folder in &changed {
        boards.save(&mut state, folder);
    }
    drop(state);
    if !changed.is_empty() {
        core.changed(What::View);
    }
}

/// Changes the asks of the board of the project at `folder`, made when it has none.
fn change_in(core: &Core, folder: &str, change: impl FnOnce(&mut Board, u64) -> bool) {
    let at = epoch_ms();
    let boards = core.boards();
    let mut state = boards.state.locked();
    if !change(state.made(folder), at) {
        return;
    }
    boards.save(&mut state, folder);
    drop(state);
    core.changed(What::View);
}

/// Changes what each ask on `board` keeps; whether any changed.
fn each_ask(board: &mut Board, at: u64, mut change: impl FnMut(u64, &mut Asked) -> bool) -> bool {
    let mut changed = false;
    for card in &mut board.cards {
        let id = card.id;
        changed |= card
            .change_asked(at, |asked| change(id, asked))
            .unwrap_or(false);
    }
    changed
}

fn asks(board: &Board) -> impl Iterator<Item = (&Card, &Asked)> {
    (board.cards.iter()).filter_map(|card| Some((card, card.asked()?)))
}

/// The title of an ask the person sent as `text` with the files at `paths`.
pub(crate) fn title(text: &str, paths: &[String]) -> String {
    clipped_line(&sikemux_fold::person_wrote(text, paths), TITLE_CHARS)
}

fn images(paths: &[String]) -> Vec<String> {
    (paths.iter())
        .filter(|path| is_image_path(path))
        .cloned()
        .collect()
}

/// The person sent `text` to `agent`, with the files at `paths`, as a reply on the ask `filed`
/// when it names one. A reply, and an answer to a call of an agent on an ask, go under that ask.
/// The ask it is, by number.
pub(crate) fn asked(
    core: &Core,
    agent: &str,
    text: &str,
    paths: &[String],
    filed: Option<u64>,
) -> Option<u64> {
    let at = epoch_ms();
    if let Some(answer) = sikemux_fold::call_answered(text, paths) {
        let asker = Some(answer.agent_id.as_str())
            .filter(|asker| !asker.is_empty())
            .unwrap_or(agent);
        let said = AskSaid {
            at,
            images: images(&answer.attachments),
            text: clipped(&answer.text, SAID_CHARS),
            call: Some(AskCall {
                asker: asker.to_owned(),
                question: clipped(&answer.question, SAID_CHARS),
            }),
        };
        return said_under(core, filed, asker, said);
    }
    core.space().taint().clear_turn_taint(agent);
    core.space().taint().allow_origins_in_text(agent, text);
    if filed.is_some() {
        let said = AskSaid {
            at,
            images: images(paths),
            text: clipped(&sikemux_fold::person_wrote(text, paths), SAID_CHARS),
            call: None,
        };
        return said_under(core, filed, agent, said);
    }
    let title = title(text, paths);
    let images = images(paths);
    let folder = (!title.is_empty() || !images.is_empty())
        .then(|| folder_of_agent(core, agent))
        .flatten()?;
    let said = AskSaid {
        at,
        text: clipped(&sikemux_fold::person_wrote(text, paths), SAID_CHARS),
        images: images.clone(),
        call: None,
    };
    let subject_keys = crate::server::board::arrival::extract_keys_from_text(text);
    let mut id = None;
    change_in(core, &folder, |board, at| {
        if !subject_keys.is_empty() {
            if let Some(existing_id) = board.find_by_subject_at(&subject_keys, at).map(|c| c.id) {
                if let Ok(card) = board.card_mut(existing_id) {
                    card.add_subject_keys(&subject_keys);
                    if card.asked().is_some() {
                        card.change_asked(at, |asked| {
                            if asked.to == agent && !asked.is_completed() {
                                asked.in_turn = true;
                            }
                            asked.said.push(said);
                            if asked.said.len() > MOST_SAID {
                                asked.said.remove(1);
                            }
                        });
                    } else {
                        let adding = crate::server::board::Adding {
                            title: title.clone(),
                            details: said.text,
                            subject_keys: subject_keys.clone(),
                            ..crate::server::board::Adding::default()
                        };
                        crate::server::board::arrival::keep(card, &adding);
                        if card.status == crate::server::board::CardStatus::Done {
                            card.status = crate::server::board::CardStatus::Open;
                        }
                    }
                    id = Some(existing_id);
                    return true;
                }
            }
        }
        let again = asks(board).find(|(card, asked)| {
            asked.to == agent
                && card.title() == title
                && asked.images == images
                && at.saturating_sub(card.at()) < SAME_ASK_MS
        });
        if let Some((again, _)) = again {
            id = Some(again.id);
            return false;
        }
        // Coalesce rapid multi-message steering bursts sent while an unbound ask is still mid-turn,
        // unless the follow-up introduces a distinct explicit subject key.
        let burst_target = if subject_keys.is_empty() {
            asks(board)
                .filter(|(card, asked)| {
                    asked.to == agent
                        && asked.in_turn
                        && asked.owners.is_empty()
                        && !asked.is_completed()
                        && at.saturating_sub(asked.said.last().map(|s| s.at).unwrap_or(card.at()))
                            < STEERING_BURST_MS
                })
                .max_by_key(|(card, _)| (card.at(), card.id))
                .map(|(card, _)| card.id)
        } else {
            None
        };
        if let Some(target_id) = burst_target {
            if let Ok(card) = board.card_mut(target_id) {
                card.add_subject_keys(&subject_keys);
                card.change_asked(at, |asked| {
                    asked.said.push(said);
                    if asked.said.len() > MOST_SAID {
                        asked.said.remove(1);
                    }
                });
                id = Some(target_id);
                return true;
            }
        }
        let asked = Asked {
            to: agent.to_owned(),
            images,
            said: vec![said],
            in_turn: true,
            ..Asked::default()
        };
        let new_id = board.ask(title, at, asked);
        if !subject_keys.is_empty() {
            if let Ok(card) = board.card_mut(new_id) {
                card.add_subject_keys(&subject_keys);
            }
        }
        id = Some(new_id);
        true
    });
    id
}

/// Puts `said` under the ask `filed` of `agent`'s project, else the newest one `agent` is on that
/// is not yet in the person's build. The ask it went under.
fn said_under(core: &Core, filed: Option<u64>, agent: &str, said: AskSaid) -> Option<u64> {
    let on = |asked: &Asked| {
        asked.in_build_at.is_none()
            && (asked.to == agent || asked.owners.iter().any(|holder| holder.agent == agent))
    };
    let place = match filed {
        Some(filed) => folder_of_agent(core, agent).map(|folder| (folder, filed)),
        None => (core.boards().state.locked().boards.values())
            .flat_map(|board| asks(board).map(move |(card, asked)| (board, card, asked)))
            .filter(|(_, _, asked)| on(asked))
            .max_by_key(|(_, card, _)| card.at())
            .map(|(board, card, _)| (board.folder().to_owned(), card.id)),
    };
    let (folder, id) = place?;
    let mut went = None;
    change_in(core, &folder, |board, at| {
        let Ok(card) = board.card_mut(id) else {
            return false;
        };
        let pushed = card.change_asked(at, |asked| {
            asked.said.push(said);
            if asked.said.len() > MOST_SAID {
                asked.said.remove(1);
            }
        });
        went = pushed.map(|()| id);
        went.is_some()
    });
    went.or(filed)
}

/// What the person sent under the ask `id` of the workspace project `project`, the ask first.
pub(crate) fn said(core: &Core, folder: &str, id: u64) -> Vec<AskSaid> {
    let state = core.boards().state.locked();
    (state.of(folder))
        .and_then(|board| board.card(id).ok()?.asked())
        .map(|asked| asked.said.clone())
        .unwrap_or_default()
}

/// The window's desks moved from `before` to `after`. What opened on an agent's desk goes under
/// the ask the person has open there, else the ask the agent is answering; pages already kept
/// take their latest title and address.
pub(crate) fn desks_moved(
    core: &Core,
    before: &BTreeMap<String, AgentDesk>,
    after: &BTreeMap<String, AgentDesk>,
) {
    let opened: Vec<(String, u64, Vec<DeskPage>, Vec<String>)> = (after.iter())
        .filter_map(|(agent, desk)| {
            let held = before.get(agent);
            let pages: Vec<DeskPage> = (desk.pages.iter())
                .filter(|page| {
                    held.is_none_or(|held| !held.pages.iter().any(|it| it.id == page.id))
                })
                .cloned()
                .collect();
            let files: Vec<String> = (desk.files.iter())
                .filter(|file| held.is_none_or(|held| !held.files.contains(file)))
                .cloned()
                .collect();
            if pages.is_empty() && files.is_empty() {
                return None;
            }
            let ask = desk.ask.or_else(|| core.chats().get(agent)?.answering())?;
            Some((folder_of_agent(core, agent)?, ask, pages, files))
        })
        .collect();
    let shown: Vec<&DeskPage> = after.values().flat_map(|desk| &desk.pages).collect();
    let moved = |kept: &DeskPage| shown.iter().any(|page| page.id == kept.id && *page != kept);
    let retitled = (core.boards().state.locked().boards.values())
        .flat_map(asks)
        .any(|(_, asked)| asked.pages.iter().any(&moved));
    if opened.is_empty() && !retitled {
        return;
    }
    change(core, |board, at| {
        let folder = board.folder().to_owned();
        each_ask(board, at, |id, asked| {
            let mut changed = false;
            let here = (opened.iter()).filter(|(on, ask, ..)| *on == folder && *ask == id);
            for (_, _, pages, files) in here {
                for page in pages {
                    if !asked.pages.iter().any(|kept| kept.id == page.id) {
                        asked.pages.push(page.clone());
                        changed = true;
                    }
                }
                for file in files {
                    if !asked.files.contains(file) {
                        asked.files.push(file.clone());
                        changed = true;
                    }
                }
                let over = asked.pages.len().saturating_sub(MOST_OPENED);
                asked.pages.drain(..over);
                let over = asked.files.len().saturating_sub(MOST_OPENED);
                asked.files.drain(..over);
            }
            for kept in asked.pages.iter_mut() {
                if let Some(now) = shown
                    .iter()
                    .find(|page| page.id == kept.id && **page != kept)
                {
                    *kept = (*now).clone();
                    changed = true;
                }
            }
            changed
        })
    });
}

fn normalize_work_name(name: &str) -> Option<String> {
    let norm = clipped_line(name, TITLE_CHARS)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    (!norm.is_empty()).then_some(norm)
}

fn is_live_agent(core: &Core, agent: &str) -> bool {
    core.agent_now(agent).open() || core.hosts().team.get(agent).is_some()
}

/// `from` started or messaged `to`:
/// - When `named` specifies explicit task id(s), binds ONLY those exact card(s) (never broadcasts
///   to sibling `in_turn` cards).
/// - When `work` is true without `named`, binds ONLY the single latest unbound `in_turn` card for
///   `from` (falling back to the single latest active `in_turn` card if none is unbound), never
///   broadcast-stamping unrelated `in_turn` cards. If that unbound `in_turn` card is a follow-up
///   for an already-active Work item (matching normalized `task` name, or steering an already-bound
///   worker without introducing a different title), it folds into that existing Work item instead
///   of creating a duplicate row.
/// - When `spawn` is true (without `named` or matching `in_turn` work), propagates non-completed
///   asks currently owned by `from` transitively to spawned children.
pub(crate) fn handed(
    core: &Core,
    from: &str,
    to: &[String],
    named: &[u64],
    task: Option<&str>,
    work: bool,
    spawn: bool,
) {
    if to.is_empty() {
        return;
    }
    let holders: Vec<Holder> = to.iter().map(|agent| holder(core, agent)).collect();
    let home = folder_of_agent(core, from);
    let norm_task = task.and_then(normalize_work_name);

    // Pick at most ONE target `in_turn` ask when `work` is true and no explicit `named` task was
    // passed so sibling `in_turn` cards are never broadcast-stamped with the same title/owner.
    let single_in_turn: Option<(String, u64, bool)> = if named.is_empty() && work {
        let state = core.boards().state.locked();
        let candidates: Vec<(String, u64, u64, bool)> = state
            .boards
            .values()
            .filter(|board| home.as_deref().is_none_or(|h| h == board.folder()))
            .flat_map(|board| {
                let folder = board.folder().to_owned();
                asks(board)
                    .filter(|(card, asked)| {
                        !card.is_dropped()
                            && asked.to == from
                            && asked.in_turn
                            && !asked.is_completed()
                    })
                    .map(move |(card, asked)| {
                        (folder.clone(), card.id, card.at(), asked.owners.is_empty())
                    })
            })
            .collect();
        candidates
            .iter()
            .filter(|(_, _, _, unbound)| *unbound)
            .max_by_key(|(_, id, at, _)| (*at, *id))
            .or_else(|| candidates.iter().max_by_key(|(_, id, at, _)| (*at, *id)))
            .map(|(folder, id, _, unbound)| (folder.clone(), *id, *unbound))
    } else {
        None
    };

    // If the selected `in_turn` card is unbound (`owners.is_empty()`), check whether it is a
    // cross-turn or multi-message follow-up for an already-active Work item on the same board.
    let fold_target: Option<(String, u64, u64)> = match &single_in_turn {
        Some((target_folder, target_id, true)) => {
            let state = core.boards().state.locked();
            state.of(target_folder).and_then(|board| {
                asks(board)
                    .filter(|(card, asked)| {
                        if card.id == *target_id
                            || card.is_dropped()
                            || asked.is_completed()
                            || !card.listed()
                        {
                            return false;
                        }
                        let existing_name = asked.name.as_deref().and_then(normalize_work_name);
                        let name_matches = norm_task.is_some() && existing_name == norm_task;
                        let same_workers = !asked.owners.is_empty()
                            && to
                                .iter()
                                .all(|agent| asked.owners.iter().any(|h| h.agent == *agent));
                        let title_compatible = norm_task.is_none()
                            || existing_name.is_none()
                            || existing_name == norm_task;
                        name_matches
                            || ((!spawn || norm_task.is_none()) && same_workers && title_compatible)
                    })
                    .max_by_key(|(card, asked)| {
                        let shares_worker = to
                            .iter()
                            .any(|agent| asked.owners.iter().any(|h| h.agent == *agent));
                        (shares_worker, card.updated_at(), card.id)
                    })
                    .map(|(card, _)| (target_folder.clone(), *target_id, card.id))
            })
        }
        _ => None,
    };

    let propagate_owned = named.is_empty() && spawn && single_in_turn.is_none();
    let owned_count = if propagate_owned {
        let state = core.boards().state.locked();
        state
            .boards
            .values()
            .flat_map(asks)
            .filter(|(_, asked)| {
                !asked.is_completed() && asked.owners.iter().any(|owner| owner.agent == from)
            })
            .count()
    } else {
        0
    };

    let mut marked = Vec::new();
    change(core, |board, at| {
        let names_here = home.as_deref() == Some(board.folder());
        let folder = board.folder().to_owned();
        let mut folded = false;
        let effective_in_turn = if let Some((ref target_folder, from_id, into_id)) = fold_target {
            if folder == *target_folder {
                folded = board.fold_asked_into(from_id, into_id, at, MOST_SAID, MOST_OPENED);
                Some((target_folder.clone(), into_id))
            } else {
                None
            }
        } else {
            single_in_turn
                .as_ref()
                .map(|(target_folder, target_id, _)| (target_folder.clone(), *target_id))
        };
        let updated = each_ask(board, at, |id, asked| {
            let selected = if !named.is_empty() {
                names_here && named.contains(&id)
            } else if let Some((ref target_folder, target_id)) = effective_in_turn {
                folder == *target_folder && id == target_id
            } else if propagate_owned {
                !asked.is_completed() && asked.owners.iter().any(|owner| owner.agent == from)
            } else {
                false
            };
            if !selected {
                return false;
            }
            let mut changed = false;
            for holder in &holders {
                marked.push(holder.agent.clone());
                if !asked.owners.iter().any(|kept| kept.agent == holder.agent) {
                    asked.owners.push(holder.clone());
                    changed = true;
                }
            }
            changed |= asked.nobody_since.take().is_some();
            if !asked.last_owners.is_empty() {
                asked.last_owners.clear();
                changed = true;
            }
            let may_name = !propagate_owned || owned_count == 1;
            if may_name {
                if let Some(task) = task.filter(|_| asked.name.is_none()) {
                    asked.name = Some(clipped_line(task, TITLE_CHARS));
                    changed = true;
                }
            }
            changed
        });
        folded || updated
    });
    for agent in marked {
        core.names().mark_for_person(&agent, true);
    }
}

/// `agent`'s turn ended by itself: its asks it handed on as work to nobody were answered.
pub(crate) fn turn_ended(core: &Core, agent: &str) {
    change(core, |board, at| {
        let mut answered = Vec::new();
        let changed = each_ask(board, at, |id, asked| {
            if asked.to != agent || !asked.in_turn {
                return false;
            }
            asked.in_turn = false;
            if asked.owners.is_empty() {
                answered.push(id);
            }
            true
        });
        board.forget_answered(|card| answered.contains(&card.id)) || changed
    });
}

/// Where `agent`'s work is was read again: an ask it holds reaches the branch with the commit of
/// its own it landed since taking it, and it lets go of the ask, so its later work lands no other.
pub(crate) fn work_read(core: &Core, agent: &str) {
    let fix = super::fix_now(core, agent);
    let now = stood(core, agent);
    let mut in_build = false;
    change(core, |board, at| {
        each_ask(board, at, |_, asked| {
            let Some(held) = asked.owners.iter().find(|holder| holder.agent == agent) else {
                return false;
            };
            if asked.in_turn || asked.is_completed() || !moved(now.as_ref(), held) {
                return false;
            }
            let Some(fix) = fix.as_ref() else {
                return false;
            };
            if !reached(asked, fix, at) && asked.commit.as_deref() != Some(&fix.commit) {
                return false;
            }
            asked.owners.retain(|holder| holder.agent != agent);
            asked.landed_by = Some(agent.to_owned());
            in_build |= asked.in_build_at.is_some();
            true
        })
    });
    if in_build {
        finish_person_work(core, agent, false);
    }
}

fn has_open_ask(core: &Core, agent: &str) -> bool {
    let state = core.boards().state.locked();
    state.boards.values().any(|board| {
        asks(board).any(|(_, asked)| {
            if asked.completed_at.is_some() && asked.commit.is_none() {
                return false;
            }
            asked.owners.iter().any(|holder| holder.agent == agent)
                || (asked.commit.is_some()
                    && asked.in_build_at.is_none()
                    && asked.landed_by.as_deref() == Some(agent))
        })
    })
}

/// Whether the person waits on `agent`'s work: it was handed their work, holds an ask of theirs,
/// or landed one that is not yet in the build they run.
pub(crate) fn person_waits_on(core: &Core, agent: &str) -> bool {
    core.names().for_person(agent) || has_open_ask(core, agent)
}

pub(crate) fn finish_person_work(core: &Core, agent: &str, by_self: bool) {
    if has_open_ask(core, agent) {
        return;
    }
    task_closed(core, agent, by_self);
}

pub(crate) fn task_closed(core: &Core, agent: &str, by_self: bool) {
    let keep = by_self
        || core.agent_now(agent).mid_turn()
        || core.agent_now(agent).in_background()
        || super::super::edits::queue::in_line(core, agent).is_some();
    core.names().finish_for_person(agent, keep);
}

pub(crate) fn turn_reported(core: &Core, agent: &str) {
    if !core.agent_now(agent).mid_turn()
        && !core.agent_now(agent).in_background()
        && super::super::edits::queue::in_line(core, agent).is_none()
    {
        core.names().clear_finishing_for_person(agent);
    }
}

/// Takes `fix` as how far `asked` has gone, when it is a commit of the holder's own; whether that
/// moved it.
fn reached(asked: &mut Asked, fix: &Fix, at: u64) -> bool {
    if fix.at < FixAt::Landed || !fix.own {
        return false;
    }
    let mut changed = asked.commit.as_deref() != Some(&fix.commit);
    asked.commit = Some(fix.commit.clone());
    asked.nobody_since = None;
    changed |= asked.landed_at.is_none();
    asked.landed_at.get_or_insert(at);
    if fix.at == FixAt::Running && asked.in_build_at.is_none() {
        asked.in_build_at = Some(at);
        changed = true;
    }
    changed
}

/// `agent` is closing: it lets go of its asks, and an ask nobody else holds whose work is not on
/// the branch has nobody, unless its work never moved, which answered it.
pub(crate) fn closing(core: &Core, agent: &str) {
    let fix = super::fix_now(core, agent);
    let now = stood(core, agent);
    let mut done = false;
    change(core, |board, at| {
        let mut answered = Vec::new();
        let changed = each_ask(board, at, |id, asked| {
            let mid_turn = asked.to == agent && asked.in_turn;
            let held = asked.owners.iter().find(|holder| holder.agent == agent);
            if asked.is_completed() {
                asked.owners.retain(|holder| holder.agent != agent);
                asked.in_turn &= !mid_turn;
                done = true;
                return true;
            }
            let Some(moved) = held.map(|held| moved(now.as_ref(), held)) else {
                if mid_turn && asked.owners.is_empty() {
                    asked.in_turn = false;
                    asked.nobody_since = Some(at);
                    return true;
                }
                return false;
            };
            if let Some(fix) = fix.as_ref().filter(|_| moved) {
                reached(asked, fix, at);
            }
            done |= asked.in_build_at.is_some() || asked.is_completed();
            asked.owners.retain(|holder| holder.agent != agent);
            if !asked.last_owners.iter().any(|prev| prev == agent) {
                asked.last_owners.push(agent.to_owned());
            }
            asked.in_turn &= !mid_turn;
            if !asked.owners.is_empty() || asked.is_completed() {
                return true;
            }
            if !moved && !mid_turn {
                if asked.name.is_some() {
                    asked.completed_at = Some(at);
                    asked.completed_by = Some(agent.to_owned());
                    asked.nobody_since = None;
                    done = true;
                    return true;
                }
                answered.push(id);
                done = true;
                return true;
            }
            asked.nobody_since = Some(at);
            true
        });
        board.forget_answered(|card| answered.contains(&card.id)) || changed
    });
    if done {
        finish_person_work(core, agent, false);
    }
}

/// Reconciles persisted non-mirrored `Asked` cards whose recorded owners have all closed (such as
/// remote workers closed before remote-close hooks existed), preserving each card's `updated_at`
/// so recent completions surface in Done while stale historical cards retire out of Running.
pub(crate) fn reconcile_closed_owners(core: &Core) {
    struct DeadOwners {
        card_id: u64,
        agents: Vec<String>,
    }
    let mut dead_by_board: Vec<(String, Vec<DeadOwners>)> = Vec::new();
    {
        let state = core.boards().state.locked();
        for board in state.boards.values() {
            if board.is_mirrored() {
                continue;
            }
            let mut entries = Vec::new();
            for (card, asked) in asks(board) {
                if card.is_dropped()
                    || asked.is_completed()
                    || asked.in_turn
                    || asked.owners.is_empty()
                {
                    continue;
                }
                let dead: Vec<String> = asked
                    .owners
                    .iter()
                    .map(|holder| holder.agent.clone())
                    .filter(|agent| !is_live_agent(core, agent))
                    .collect();
                if !dead.is_empty() {
                    entries.push(DeadOwners {
                        card_id: card.id,
                        agents: dead,
                    });
                }
            }
            if !entries.is_empty() {
                dead_by_board.push((board.folder().to_owned(), entries));
            }
        }
    }
    if dead_by_board.is_empty() {
        return;
    }
    let boards = core.boards();
    let mut state = boards.state.locked();
    let mut changed_folders = Vec::new();
    for (folder, entries) in dead_by_board {
        let Some(board) = state.of_mut(&folder) else {
            continue;
        };
        let mut answered = Vec::new();
        let mut changed = false;
        for DeadOwners {
            card_id,
            agents: dead_agents,
        } in entries
        {
            let Ok(card) = board.card_mut(card_id) else {
                continue;
            };
            let prev_updated = card.updated_at();
            let touched = card
                .change_asked(prev_updated, |asked| {
                    if asked.is_completed() || asked.in_turn {
                        return false;
                    }
                    let before = asked.owners.len();
                    asked
                        .owners
                        .retain(|holder| !dead_agents.iter().any(|dead| dead == &holder.agent));
                    if asked.owners.len() == before {
                        return false;
                    }
                    for dead in &dead_agents {
                        if !asked.last_owners.iter().any(|prev| prev == dead) {
                            asked.last_owners.push(dead.clone());
                        }
                    }
                    if asked.owners.is_empty() {
                        if asked.name.is_some() {
                            asked.completed_at = Some(prev_updated);
                            asked.completed_by = dead_agents.last().cloned();
                            asked.nobody_since = None;
                        } else {
                            answered.push(card_id);
                        }
                    }
                    true
                })
                .unwrap_or(false);
            changed |= touched;
        }
        changed |= board.forget_answered(|card| answered.contains(&card.id));
        if changed {
            changed_folders.push(folder);
        }
    }
    for folder in &changed_folders {
        boards.save(&mut state, folder);
    }
    drop(state);
    if !changed_folders.is_empty() {
        core.changed(What::View);
    }
}

/// The build the person runs, or the project's tags, moved: asks of the project at `repo` whose
/// commit is now in that build say so.
pub(crate) fn build_moved(core: &Core, repo: &Path) {
    let Some(build) = running_build(core, repo) else {
        return;
    };
    let folder = repo.to_string_lossy().into_owned();
    let waiting: Vec<(u64, String)> = (core.boards().state.locked().of(&folder))
        .into_iter()
        .flat_map(asks)
        .filter(|(_, asked)| asked.in_build_at.is_none())
        .filter_map(|(card, asked)| Some((card.id, asked.commit.clone()?)))
        .collect();
    let built: Vec<u64> = (waiting.into_iter())
        .filter(|(_, commit)| {
            Git::quick(repo)
                .output(&["merge-base", "--is-ancestor", commit, &build])
                .is_ok_and(|output| output.status.success())
        })
        .map(|(id, _)| id)
        .collect();
    if built.is_empty() {
        return;
    }
    let mut finished = BTreeSet::new();
    change_in(core, &folder, |board, at| {
        each_ask(board, at, |id, asked| {
            if !built.contains(&id) || asked.in_build_at.is_some() {
                return false;
            }
            asked.in_build_at = Some(at);
            finished.extend(asked.owners.iter().map(|holder| holder.agent.clone()));
            if let Some(landed_by) = &asked.landed_by {
                finished.insert(landed_by.clone());
            }
            true
        })
    });
    for agent in finished {
        finish_person_work(core, &agent, false);
    }
}

/// The asks of the project at `folder` as the Now card lists them.
pub(super) fn of_project(core: &Core, folder: &str, at: u64) -> Vec<NowAsk> {
    let state = core.boards().state.locked();
    let Some(board) = state.of(folder) else {
        return Vec::new();
    };
    let mut shown: Vec<NowAsk> = asks(board)
        .filter(|(_, asked)| {
            !(asked.completed_at.is_some() && asked.commit.is_none())
                && asked
                    .in_build_at
                    .is_none_or(|since| at.saturating_sub(since) < SHOWN_IN_BUILD_MS)
        })
        .map(|(card, asked)| {
            let (stand, since) = match (asked.in_build_at, &asked.commit, asked.nobody_since) {
                (Some(since), _, _) => (AskStand::InYourBuild, since),
                (None, Some(_), _) => (AskStand::OnBranch, asked.landed_at.unwrap_or(card.at())),
                (None, None, Some(since)) => (AskStand::Nobody, since),
                (None, None, None) => {
                    let agents = match asked.owners.is_empty() {
                        true => vec![asked.to.clone()],
                        false => (asked.owners.iter())
                            .map(|holder| holder.agent.clone())
                            .collect(),
                    };
                    (AskStand::Working { agents }, card.at())
                }
            };
            NowAsk {
                id: card.id,
                title: card.title().to_owned(),
                name: asked.name.clone(),
                more: asked.said.len().saturating_sub(1) as u32,
                stand,
                since,
                images: asked.images.clone(),
                to: asked.to.clone(),
                at: card.at(),
                pages: asked.pages.clone(),
                files: asked.files.clone(),
            }
        })
        .collect();
    sikemux_base::sort::by_key(&mut shown, |ask| (rank(&ask.stand), ask.since));
    shown
}

fn rank(stand: &AskStand) -> u8 {
    match stand {
        AskStand::Nobody => 0,
        AskStand::Working { .. } => 1,
        AskStand::OnBranch => 2,
        AskStand::InYourBuild => 3,
        AskStand::Unknown => 4,
    }
}

/// An ask nobody has whose chief was not told of it yet.
pub(crate) struct Untold {
    pub id: u64,
    /// The project's folder.
    pub folder: String,
    pub title: String,
    /// Since when nobody has it.
    pub since: u64,
    pub last_owners: Vec<String>,
}

pub(crate) fn with_nobody_untold(core: &Core) -> Vec<Untold> {
    let state = core.boards().state.locked();
    (state.boards.values())
        .flat_map(|board| asks(board).map(move |(card, asked)| (board, card, asked)))
        .filter(|(_, _, asked)| !asked.is_completed() && asked.in_build_at.is_none())
        .filter_map(|(board, card, asked)| {
            let since = asked.nobody_since?;
            (asked.told_since != Some(since)).then(|| Untold {
                id: card.id,
                folder: board.folder().to_owned(),
                title: card.title().to_owned(),
                since,
                last_owners: asked.last_owners.clone(),
            })
        })
        .collect()
}

/// The chiefs were told the asks `told`, each by folder and number, have nobody.
pub(crate) fn told(core: &Core, told: &[(String, u64)]) {
    change(core, |board, at| {
        let folder = board.folder().to_owned();
        each_ask(board, at, |id, asked| {
            if !told.iter().any(|(on, told)| *on == folder && *told == id) {
                return false;
            }
            let changed = asked.told_since != asked.nobody_since;
            asked.told_since = asked.nobody_since;
            changed
        })
    });
}

/// The full id of the commit `named` in the project at `folder`, or in a repository the folder holds.
fn commit_in(folder: &Path, named: &str) -> Option<String> {
    let held = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let held = held
        .map(|entry| entry.path())
        .filter(|child| child.join(".git").exists());
    std::iter::once(folder.to_path_buf())
        .chain(held)
        .find_map(|repo| {
            Git::quick(&repo)
                .trimmed(&[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    &format!("{named}^{{commit}}"),
                ])
                .ok()
                .filter(|commit| !commit.is_empty())
        })
}

/// `task_update` with `asked`: the caller closes one of its project's asks that was handled: in the commit it
/// names, which then stands for the ask's work, or with nothing to change, which answered it.
pub(crate) fn done(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let agent = (request.agent_id.as_deref())
        .ok_or("work(action: \"update\") needs the calling agent's id")?;
    let id = (request.params.get("asked"))
        .and_then(Value::as_u64)
        .ok_or("work(action: \"update\") needs the number of what the person asked for")?;
    let project = (core.workspaces().agent(agent))
        .ok_or("work(action: \"update\") answers only an agent Sikemux started")?
        .project;
    let folder = folder_of(core, &project).ok_or("this project has no folder")?;
    let affected: Option<BTreeSet<String>> = (core.boards().state.locked().of(&folder))
        .and_then(|board| board.card(id).ok()?.asked())
        .map(|asked| {
            let mut agents: BTreeSet<String> = (asked.owners.iter())
                .map(|holder| holder.agent.clone())
                .collect();
            if let Some(landed_by) = &asked.landed_by {
                agents.insert(landed_by.clone());
            }
            if asked.to != agent {
                agents.insert(agent.to_owned());
            }
            agents
        });
    let Some(affected) = affected else {
        return Err(format!("task #{id} is not an open task of this project"));
    };
    let named = (request.params.get("commit").and_then(Value::as_str))
        .map(str::trim)
        .filter(|it| !it.is_empty());
    let outcome = (request.params.get("result").and_then(Value::as_str))
        .map(str::trim)
        .filter(|it| !it.is_empty());
    let Some(named) = named else {
        if let Some(result) = outcome {
            change_in(core, &folder, |board, at| {
                let Ok(card) = board.card_mut(id) else {
                    return false;
                };
                card.set_result(Some(result.to_owned()));
                card.change_asked(at, |asked| {
                    asked.completed_at = Some(at);
                    asked.completed_by = Some(agent.to_owned());
                    asked.outcome = Some(result.to_owned());
                    asked.landed_by = None;
                    asked.nobody_since = None;
                    asked.in_turn = false;
                    asked.owners.clear();
                })
                .is_some()
            });
            for who in affected {
                finish_person_work(core, &who, who == agent);
            }
            return Ok(json!({ "closed": id, "result": result }));
        }
        change_in(core, &folder, |board, _| {
            board.forget_answered(|card| card.id == id)
        });
        for who in affected {
            finish_person_work(core, &who, who == agent);
        }
        return Ok(json!({ "closed": id, "answered": "no change" }));
    };
    let repo = PathBuf::from(&folder);
    let commit = commit_in(&repo, named)
        .ok_or_else(|| format!("{named} is not a commit of this project"))?;
    change_in(core, &folder, |board, at| {
        let Ok(card) = board.card_mut(id) else {
            return false;
        };
        if let Some(result) = outcome {
            card.set_result(Some(result.to_owned()));
        }
        card.change_asked(at, |asked| {
            asked.commit = Some(commit.clone());
            asked.landed_at.get_or_insert(at);
            asked.completed_at.get_or_insert(at);
            asked.completed_by = Some(agent.to_owned());
            if let Some(result) = outcome {
                asked.outcome = Some(result.to_owned());
            }
            asked.landed_by = None;
            asked.nobody_since = None;
            asked.in_turn = false;
            asked.owners.clear();
        })
        .is_some()
    });
    build_moved(core, &repo);
    for who in affected {
        finish_person_work(core, &who, who == agent);
    }
    Ok(json!({ "closed": id, "commit": commit }))
}

#[cfg(test)]
#[path = "asks_tests.rs"]
mod tests;
