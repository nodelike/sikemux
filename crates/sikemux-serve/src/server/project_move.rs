use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// What moves from one project to another as they merge, and back as the merge is undone. A
/// store lists what it holds for `from`, or moves the listed items to `into`; folders things
/// ran in are never touched, only the project they belong to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMove {
    pub from: ProjectAt,
    pub into: ProjectAt,
    /// The numbers its cards take.
    pub cards: Span,
    /// The numbers its settled decisions take.
    pub decisions: Span,
    /// The chief of `from` that stepped down, and the one its work now answers to.
    #[serde(default)]
    pub chief: Option<(String, String)>,
    /// Whether this puts a merge back.
    #[serde(default)]
    pub back: bool,
}

/// How stores know a project.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAt {
    pub id: String,
    pub name: String,
    pub folder: String,
    /// What its board and memory are kept under.
    pub key: String,
}

/// Numbers one to `count` that go up by `by`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub by: u64,
    pub count: u64,
}

impl Span {
    /// Whether `id` is one of the numbers after they went up.
    #[must_use]
    pub fn took(self, id: u64) -> bool {
        id > self.by && id - self.by <= self.count
    }

    fn shifted(self, id: u64, back: bool) -> u64 {
        match back {
            false => id + self.by,
            true if self.took(id) => id - self.by,
            true => id,
        }
    }
}

impl ProjectMove {
    #[must_use]
    pub fn reversed(&self) -> Self {
        Self {
            from: self.into.clone(),
            into: self.from.clone(),
            cards: self.cards,
            decisions: self.decisions,
            chief: self.chief.clone().map(|(left, sits)| (sits, left)),
            back: !self.back,
        }
    }

    /// The number a card has once moved.
    #[must_use]
    pub fn card(&self, id: u64) -> u64 {
        self.cards.shifted(id, self.back)
    }

    /// The number a settled decision has once moved.
    #[must_use]
    pub fn decision(&self, id: u64) -> u64 {
        self.decisions.shifted(id, self.back)
    }

    /// The number a card has once moved, unless it is not one of those that move.
    #[must_use]
    pub fn moved_card(&self, id: u64) -> Option<u64> {
        (!self.back || self.cards.took(id)).then(|| self.card(id))
    }

    /// The number a settled decision has once moved, unless it is not one of those that move.
    #[must_use]
    pub fn moved_decision(&self, id: u64) -> Option<u64> {
        (!self.back || self.decisions.took(id)).then(|| self.decision(id))
    }

    /// Two clones of one repository already share their board and memory.
    #[must_use]
    pub fn shares_record(&self) -> bool {
        self.from.key == self.into.key
    }

    /// Whether the item `id` of `project` moves now. Everything `from` holds goes into a merge,
    /// and only what came with it goes back.
    pub fn takes(&self, items: &mut Items, project: &str, id: &str) -> bool {
        if project != self.from.folder {
            return false;
        }
        if self.back {
            return items.ids.contains(id);
        }
        items.ids.insert(id.to_owned());
        !items.looking
    }

    /// Whether `item`, which answers to `agent`, goes from the chief that stepped down to the
    /// one that sits, and that one.
    pub fn answers_to(&self, items: &mut Items, agent: &str, item: &str) -> Option<&str> {
        let (left, sits) = self.chief.as_ref()?;
        if agent != left {
            return None;
        }
        let item = format!("{item}/chief");
        if self.back {
            return items.ids.contains(&item).then_some(sits.as_str());
        }
        items.ids.insert(item);
        (!items.looking).then_some(sits.as_str())
    }

    /// Moves `project` to the other folder where it is exactly the one left.
    pub fn repoint(&self, project: &mut String) -> bool {
        let left = *project == self.from.folder;
        if left {
            project.clone_from(&self.into.folder);
        }
        left
    }
}

/// The items of a store that move, by their ids there. They are listed before anything moves,
/// so a merge cut short knows what to put back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Items {
    pub ids: HashSet<String>,
    #[serde(skip)]
    looking: bool,
}

impl Items {
    /// Lists what would move, moving nothing.
    #[must_use]
    pub fn look() -> Self {
        Self {
            ids: HashSet::new(),
            looking: true,
        }
    }

    #[must_use]
    pub const fn looking(&self) -> bool {
        self.looking
    }
}
