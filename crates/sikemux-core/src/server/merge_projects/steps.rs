use std::collections::HashSet;

use sikemux_view::workspace::ProjectInfo;

use crate::server::parts::Parts;
use crate::server::project_move::{Items, ProjectMove, Span};
use crate::server::rename_project::agent_is_busy;
use crate::server::repo_state::RepoParts;
use crate::server::workspace::ProjectsBefore;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{board, chief, memory, now, pins, Core, CoreResult};

use super::docs::{self, Docs};
use super::journal::{Journal, Phase, SourceMove, StoreItems};
use super::marks::Marks;
use super::{project_at, Seats};

/// Reads how all of it stands, moving nothing.
pub(super) fn prepare(
    core: &Core,
    target: &ProjectInfo,
    sources: &[ProjectInfo],
) -> CoreResult<Journal> {
    let ids: Vec<String> = sources.iter().map(|source| source.id.clone()).collect();
    let folders: Vec<String> = (sources.iter())
        .map(|source| project_at(source).folder)
        .collect();
    let seats = Seats::between(core, target, sources);
    let before = core.workspaces().before_merge(&target.id, &ids)?;
    let mut added = before.attach()?;
    added.sitting.clone_from(&seats.sitting);
    added.chief = seats.takes;
    added.stood_down = (seats.stand_down.iter())
        .map(|(chief, project)| (chief.clone(), format!("Was @Chief of {}", project.name)))
        .collect();
    let stood_down: HashSet<String> = added.stood_down.keys().cloned().collect();
    let into = project_at(target);
    let docs_into = docs::place(core, &into.folder);
    let sources = (sources.iter())
        .map(|source| {
            let from = project_at(source);
            let left = (seats.stand_down.iter()).find(|(_, project)| project.id == source.id);
            let mut moving = SourceMove {
                docs: Docs::between(docs::place(core, &from.folder), docs_into.clone()),
                identity: source.identity.clone(),
                moving: ProjectMove {
                    from,
                    into: into.clone(),
                    chief: left
                        .map(|(chief, _)| chief.clone())
                        .zip(seats.sitting.clone()),
                    ..ProjectMove::default()
                },
                ..SourceMove::default()
            };
            let mut found = StoreItems::look();
            found.shift(core, &moving.moving, None)?;
            moving.items.add(found);
            Ok(moving)
        })
        .collect::<CoreResult<_>>()?;
    Ok(Journal {
        id: uuid::Uuid::new_v4().to_string(),
        names: core.names().before_merge(&folders, &stood_down),
        had: Marks::of(core, target)?,
        before,
        added,
        sources,
        ..Journal::default()
    })
}

impl StoreItems {
    fn look() -> Self {
        Self {
            layouts: Items::look(),
            goals: Items::look(),
            triggers: Items::look(),
            questions: Items::look(),
            calls: Items::look(),
            batons: Items::look(),
            pins: Items::look(),
            now: Items::look(),
            mods: Items::look(),
            team: Items::look(),
        }
    }

    fn shift(
        &mut self,
        core: &Core,
        moving: &ProjectMove,
        identity: Option<&str>,
    ) -> CoreResult<()> {
        let name_of = |agent: &str| core.names().name(agent);
        core.layouts().move_project(moving, &mut self.layouts);
        board::chat_goal::move_project(core, moving, &mut self.goals);
        core.triggers().move_project(moving, &mut self.triggers);
        (core.harness().questions).move_project(moving, &mut self.questions, name_of);
        core.person_calls().move_project(moving, &mut self.calls);
        core.batons()
            .move_project(moving, &mut self.batons, identity);
        now::move_project(core, moving, &mut self.now);
        core.mods().move_project(moving, &mut self.mods);
        core.hosts().team.move_project(moving, &mut self.team);
        pins::move_project(core, moving, &mut self.pins)?;
        Ok(())
    }

    fn add(&mut self, other: Self) {
        for (own, more) in [
            (&mut self.layouts, other.layouts),
            (&mut self.goals, other.goals),
            (&mut self.triggers, other.triggers),
            (&mut self.questions, other.questions),
            (&mut self.calls, other.calls),
            (&mut self.batons, other.batons),
            (&mut self.pins, other.pins),
            (&mut self.now, other.now),
            (&mut self.mods, other.mods),
            (&mut self.team, other.team),
        ] {
            own.ids.extend(more.ids);
        }
    }
}

/// Moves everything the projects hold, once the workspace has folded them.
pub(super) fn forward(core: &Core, journal: &mut Journal) -> CoreResult<()> {
    let target = &journal.before.target;
    let into = project_at(target);
    let folders: Vec<String> = (journal.sources.iter())
        .map(|source| source.moving.from.folder.clone())
        .collect();
    let stood_down: HashSet<String> = journal.added.stood_down.keys().cloned().collect();
    core.names().merge_projects(
        &folders,
        &into.folder,
        &stood_down,
        journal.added.sitting.as_deref(),
        core.workspaces().agent_ids(),
    );
    let took_seat = journal.added.chief.clone().map(|(chief, _)| chief);
    let identity = target.identity.clone();
    for (at, mut source) in journal.sources.clone().into_iter().enumerate() {
        // Written ahead of each step, so what it moves is known however far it gets.
        let (from, into) = (&source.moving.from, &source.moving.into);
        let (cards, decisions) = board::merge::reserve(core, &from.key, &into.key, &into.folder);
        source.moving.cards = cards;
        source.moving.decisions = decisions;
        journal.write_source(core, at, &source)?;

        let moving = source.moving.clone();
        if let Some(text) = new_numbers(&moving) {
            warn_mid_turn(core, &journal.before, &source, &text);
        }
        board::merge::move_project(core, &moving)?;
        source.docs.plan(core, &moving.from.name)?;
        memory::merging::join(core, &moving, |before| {
            source.memory = Some(before.clone());
            journal.write_source(core, at, &source)
        })?;
        source.docs.write(core)?;
        let mut moved = StoreItems::default();
        moved.shift(core, &moving, identity.as_deref())?;
        source.items.add(moved);
        core.harness().page_index.move_project(&moving)?;
        core.activity_log().move_project(&moving)?;
        chief::move_project(core, &moving, took_seat.as_deref());
        journal.write_source(core, at, &source)?;
    }
    Ok(())
}

/// Puts everything back, whatever of it had moved.
pub(super) fn back(core: &Core, journal: &mut Journal) -> CoreResult<()> {
    let target = core.workspaces().project_info(journal.target());
    let into = project_at(target.as_ref().unwrap_or(&journal.before.target));
    (core.workspaces()).unmerge_projects(&journal.before, &journal.added)?;
    core.names().unmerge_projects(&journal.names, &into.folder);
    let took_seat = journal.added.chief.as_ref().map(|(chief, _)| chief);
    for source in journal.sources.iter_mut().rev() {
        source.moving.into = into.clone();
        let back = source.moving.reversed();
        if let Some(text) = old_numbers(&source.moving) {
            warn_mid_turn(core, &journal.before, source, &text);
        }
        board::merge::move_project(core, &back)?;
        if let Some(before) = &source.memory {
            memory::merging::part(core, &source.moving, before)?;
        }
        source.docs.take_back(core)?;
        (source.items).shift(core, &back, source.identity.as_deref())?;
        core.harness().page_index.move_project(&back)?;
        core.activity_log().move_project(&back)?;
        let left = (journal.before.sources.iter())
            .find(|(_, project)| project.id == back.into.id)
            .and_then(|(_, project)| project.chief.as_ref());
        let its_seat = took_seat.filter(|chief| left == Some(chief));
        chief::move_project(core, &back, its_seat.map(String::as_str));
    }
    Ok(())
}

/// Numbers set aside for a merge are not given out again, so they do not count as new in the
/// merges before it.
pub(super) fn keep_older_undoable(
    core: &Core,
    undone: &Journal,
    all: Vec<Journal>,
) -> CoreResult<()> {
    let into = &undone.before.target;
    let key = core.workspaces().project_info(&into.id);
    let now = board::merge::last_numbers(core, &project_at(key.as_ref().unwrap_or(into)).key);
    for mut older in all {
        let same = older.id != undone.id
            && older.phase == Phase::Done
            && older.target() == undone.target()
            && older.marks.numbers == undone.had.numbers;
        if same {
            older.marks.numbers = now;
            older.write(core)?;
        }
    }
    Ok(())
}

/// Tells the sitting chief once, and each chat whose tasks have new numbers.
pub(super) fn tell_merged(core: &Core, journal: &Journal) {
    let into = &journal.before.target.name;
    let names = journal.source_names().join(", ");
    let mut told = vec![format!(
        "{names} merged into {into}. Its chats, tasks, notes, decisions and triggers are yours now, \
         and nothing moved on disk."
    )];
    for source in &journal.sources {
        let name = &source.moving.from.name;
        let cards = source.moving.cards;
        if cards.by > 0 && cards.count > 0 {
            let numbers = renumbered(cards);
            told.push(format!("Tasks of {name} have new numbers: {numbers}."));
        }
        if let Some(text) = new_numbers(&source.moving) {
            let agents = journal.before.agents_of(&source.moving.from.id);
            board::chat_goal::note(core, &agents, "Projects merged", &text);
        }
        if let Some((left, _)) = &source.moving.chief {
            let called = core.names().name_or_id(left);
            told.push(format!(
                "@{called} led {name} and is a normal chat now; its agents, asks and triggers report to you."
            ));
        }
    }
    if let Some(chief) = &journal.added.sitting {
        chief::note(core, chief, told.join(" "));
    }
}

pub(super) fn tell_undone(core: &Core, journal: &Journal) {
    let into = &journal.before.target.name;
    for source in &journal.sources {
        if let Some(text) = old_numbers(&source.moving) {
            let agents = journal.before.agents_of(&source.moving.from.id);
            board::chat_goal::note(core, &agents, "Merge undone", &text);
        }
    }
    if let Some(chief) = &journal.added.sitting {
        let names = journal.source_names().join(", ");
        let text = format!(
            "The merge of {names} into {into} was undone, so each is a project of its own again."
        );
        chief::note(core, chief, text);
    }
}

/// What a project's agents are told once its tasks have the numbers they got in the other one.
fn new_numbers(moving: &ProjectMove) -> Option<String> {
    let cards = moving.cards;
    (cards.by > 0 && cards.count > 0).then(|| {
        let (name, into, numbers) = (&moving.from.name, &moving.into.name, renumbered(cards));
        format!("{name} is now part of {into}. Its tasks have new numbers: {numbers}.")
    })
}

fn old_numbers(moving: &ProjectMove) -> Option<String> {
    let cards = moving.cards;
    (cards.by > 0 && cards.count > 0).then(|| {
        let (name, into) = (&moving.from.name, &moving.into.name);
        format!("The merge into {into} was undone. Tasks of {name} have their old numbers again.")
    })
}

/// Has the next call that names a task refused once, for each agent that may still be using the
/// numbers from before. One between turns reads the note first, except on another host.
fn warn_mid_turn(core: &Core, before: &ProjectsBefore, source: &SourceMove, text: &str) {
    let here = (before.agents_of(&source.moving.from.id).into_iter()).filter(|agent| {
        (core.workspaces().agent(agent)).is_some_and(|agent| agent_is_busy(core, &agent))
    });
    for agent in here.chain(source.items.team.ids.iter().cloned()) {
        core.harness().tasks_renumbered(agent, text.to_owned());
    }
}

fn renumbered(cards: Span) -> String {
    match cards.count {
        1 => format!("#1 is #{}", cards.by + 1),
        last => format!(
            "#1 to #{last} are #{} to #{}",
            cards.by + 1,
            cards.by + last
        ),
    }
}
