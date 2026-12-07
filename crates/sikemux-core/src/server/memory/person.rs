//! Person-initiated Playbook and Overrule memory operations.

use std::sync::Arc;

use sikemux_calls::memory::{MemoryAddParams, MemoryParams, MemoryUpdateParams, NewMemory};
use sikemux_process::sync::Locked;
use sikemux_view::memory::{MemoryView, Store};

use super::super::access::Peer;
use super::super::board::goal::learned;
use super::super::board::project_at;
use super::super::connection::blocking;
use super::super::parts::Parts;
use super::super::Core;
use super::mutate::{add, amend, change, keep};
use super::{now_check, view};

pub(super) async fn run<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    blocking(move || work().map_err(Into::into))
        .await
        .map_err(|error| error.to_string())
}

pub(crate) async fn person_view(
    core: &Arc<Core>,
    peer: Peer,
    params: MemoryParams,
) -> Result<MemoryView, String> {
    let project = project_at(core, &params.project)?;
    let core = core.clone();
    run(move || Ok(view(&core, &project, &peer))).await
}

/// Keeps a rule of the project's as the person's, as an Overrule makes one, and answers its id.
pub(crate) fn keep_persons_rule(core: &Core, project: &str, text: String) -> Result<u64, String> {
    let rule = NewMemory::Rule {
        text,
        goal: None,
        sensitive: false,
        store: Store::Project,
        pinned: false,
        supersedes: None,
    };
    add(core, project, rule, learned(core, None))
}

/// Retires a rule of the project's in the person's name, as undoing an Overrule does, when what
/// has its number now still has `words`.
pub(crate) fn retire_persons_rule(
    core: &Core,
    project: &str,
    id: u64,
    words: &str,
) -> Result<(), String> {
    let id = line_entry(core, project, id, Some(words))?;
    let update = MemoryUpdateParams {
        project: project.to_owned(),
        id,
        text: None,
        wrong: None,
        retire: true,
        about: None,
        check: None,
        drop_check: false,
        goal: None,
        store: None,
        not_now: false,
        kept: false,
        words: None,
        pinned: None,
        sensitive: None,
        supersedes: None,
        target_child: None,
    };
    change(core, project, update, learned(core, None))
}

/// Whether an entry applying to the project still has the number a chat line's entry `id` has now.
pub(crate) fn still_held(core: &Core, project: &str, id: u64) -> bool {
    let state = core.memory().state.locked();
    let id = state.kept_id(project, id);
    let held = state.applying(project).any(|held| held.holds(id));
    held
}

pub(crate) async fn person_add(
    core: &Arc<Core>,
    peer: Peer,
    params: MemoryAddParams,
) -> Result<MemoryView, String> {
    let project = project_at(core, &params.project)?;
    let core = core.clone();
    run(move || {
        let set_aside = match &params.entry {
            NewMemory::Rule {
                text,
                goal: None,
                sensitive,
                ..
            } => now_check::bring_back_words(&core, &project, text, *sensitive),
            _ => None,
        };
        match set_aside {
            Some(brought) => brought?,
            None if now_check::kept_again(&core, &project, &params.entry) => {}
            None => {
                keep(&core, &project, params.entry, learned(&core, None))?;
            }
        }
        Ok(view(&core, &project, &peer))
    })
    .await
}

/// The number a chat line's entry has now, past any renumbering since the line was written.
/// Refused when the line's `words` were sent and no entry under that number has them.
pub(crate) fn line_entry(
    core: &Core,
    project: &str,
    id: u64,
    words: Option<&str>,
) -> Result<u64, String> {
    let state = core.memory().state.locked();
    let id = state.kept_id(project, id);
    let Some(words) = words.map(crate::text::one_line) else {
        return Ok(id);
    };
    let same = !words.is_empty()
        && state.applying(project).any(|held| {
            (held.rules.iter().map(|rule| (rule.id, &rule.text)))
                .chain(held.knowledge.iter().map(|known| (known.id, &known.text)))
                .any(|(at, text)| at == id && crate::text::one_line(text) == words)
        });
    match same {
        true => Ok(id),
        false => Err("That has changed since, so nothing was undone".to_owned()),
    }
}

pub(crate) async fn person_update(
    core: &Arc<Core>,
    peer: Peer,
    mut params: MemoryUpdateParams,
) -> Result<MemoryView, String> {
    let project = project_at(core, &params.project)?;
    let core = core.clone();
    run(move || {
        if params.kept {
            params.id = line_entry(&core, &project, params.id, params.words.as_deref())?;
        }
        amend(&core, &project, params, learned(&core, None))?;
        Ok(view(&core, &project, &peer))
    })
    .await
}
