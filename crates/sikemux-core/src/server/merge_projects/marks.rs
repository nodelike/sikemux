use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use sikemux_view::workspace::ProjectInfo;

use crate::server::parts::Parts;
use crate::server::project_move::{Items, ProjectMove};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{board, memory, pins, Core, CoreResult};

use super::project_at;

/// How many triggers run in a project or report to it.
pub(super) fn trigger_count(core: &Core, project: &ProjectInfo) -> usize {
    let looking = ProjectMove {
        from: project_at(project),
        ..ProjectMove::default()
    };
    let mut items = Items::look();
    core.triggers().move_project(&looking, &mut items);
    (items.ids.iter())
        .map(|item| item.split('/').next())
        .collect::<HashSet<_>>()
        .len()
}

/// All that a project holds, by number or id, to tell whether something was made in it since.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Marks {
    /// The last card and the last settled decision.
    pub numbers: (u64, u64),
    notes: BTreeSet<u64>,
    triggers: HashSet<String>,
    asks: HashSet<String>,
    batons: HashSet<String>,
    pages: HashSet<String>,
    pins: HashSet<String>,
    agents: HashSet<String>,
}

impl Marks {
    pub fn of(core: &Core, project: &ProjectInfo) -> CoreResult<Self> {
        let at = project_at(project);
        let looking = ProjectMove {
            from: at.clone(),
            ..ProjectMove::default()
        };
        let look = |list: &dyn Fn(&mut Items)| {
            let mut items = Items::look();
            list(&mut items);
            items.ids
        };
        let mut pages = Items::look();
        core.harness().page_index.held_by(&at.folder, &mut pages)?;
        let mut pinned = Items::look();
        pins::move_project(core, &looking, &mut pinned)?;
        Ok(Self {
            numbers: board::merge::last_numbers(core, &at.key),
            notes: memory::merging::ids(core, &at.key),
            triggers: look(&|items| core.triggers().move_project(&looking, items)),
            asks: look(&|items| {
                (core.harness().questions).move_project(&looking, items, |_| None);
            }),
            batons: look(&|items| core.batons().move_project(&looking, items, None)),
            pages: pages.ids,
            pins: pinned.ids,
            agents: core
                .workspaces()
                .agents_of(&project.id)
                .into_iter()
                .collect(),
        })
    }

    /// What `now` has that this did not, said as what the project has since `merged_at`.
    pub fn new_in(&self, core: &Core, now: &Self, merged_at: u64) -> Option<&'static str> {
        let made = |agent: &String| {
            let workspaces = core.workspaces();
            let agent = (workspaces.agent(agent)).or_else(|| workspaces.closed_agent(agent));
            // A chat from before that was opened again is not new.
            agent.is_some_and(|agent| agent.created_at == 0 || agent.created_at > merged_at)
        };
        let added = |old: &HashSet<String>, now: &HashSet<String>| !now.is_subset(old);
        [
            (now.numbers.0 > self.numbers.0, "a new task"),
            (now.numbers.1 > self.numbers.1, "a new decision"),
            (!now.notes.is_subset(&self.notes), "a new note"),
            (added(&self.triggers, &now.triggers), "a new trigger"),
            (added(&self.asks, &now.asks), "a new ask"),
            (added(&self.batons, &now.batons), "a new handover"),
            (added(&self.pages, &now.pages), "a new page"),
            (added(&self.pins, &now.pins), "a new pin"),
            (now.agents.difference(&self.agents).any(made), "a new chat"),
        ]
        .into_iter()
        .find_map(|(is_new, what)| is_new.then_some(what))
    }
}
