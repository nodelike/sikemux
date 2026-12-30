//! What a card keeps when the person asked for it: what they sent and to which agent, the agents
//! that took it on, and how far their work got, from the project's branch to the build they run.
//! It is listed once an agent took it on as work; until then the turn it came in may still answer
//! it.

use serde::{Deserialize, Serialize};
use sikemux_view::goals::DeskPage;
use sikemux_view::now::AskSaid;
use sikemux_view::turn::WorkAt;

use super::{Board, Card, CardStatus};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asked {
    /// The agent the person sent it to.
    pub to: String,
    /// What the first agent it went to with a task called it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// What the person sent under it, the ask itself first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub said: Vec<AskSaid>,
    /// Still in the turn of `to` it came in, whose starts and messages hand it on as work.
    #[serde(default)]
    pub in_turn: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<Holder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_owners: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nobody_since: Option<u64>,
    /// The `nobody_since` its project's chief was last told of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told_since: Option<u64>,
    /// The commit its holder made for it, on the project's branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The holder that let go of it once its own commit for it landed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_build_at: Option<u64>,
    /// When the ask completed via an explicit outcome (no git commit required; Rule #134).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<u64>,
    /// Actor that completed the ask by outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_by: Option<String>,
    /// Outcome summary recorded when closing without a commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// What opened on the desk of `to` while it answered this or the person had it open.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<DeskPage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Holder {
    pub agent: String,
    /// Where its work stood as it took the ask, so only work done since counts for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Stood>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stood {
    pub changes: WorkAt,
    pub head: Option<String>,
}

impl Asked {
    fn waits_on_its_turn(&self) -> bool {
        self.in_turn && self.owners.is_empty() && !self.is_completed()
    }

    pub fn is_completed(&self) -> bool {
        self.commit.is_some() || self.completed_at.is_some()
    }

    pub fn status(&self) -> CardStatus {
        if self.is_completed() {
            CardStatus::Done
        } else if self.owners.is_empty() && !self.in_turn {
            CardStatus::Open
        } else {
            CardStatus::Progress
        }
    }
}

impl Card {
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn at(&self) -> u64 {
        self.at
    }

    pub fn updated_at(&self) -> u64 {
        self.updated_at
    }

    pub fn asked(&self) -> Option<&Asked> {
        self.asked.as_ref()
    }

    pub fn is_closed(&self) -> bool {
        self.status == CardStatus::Done || self.dropped.is_some()
    }

    pub fn is_dropped(&self) -> bool {
        self.dropped.is_some()
    }

    #[doc(hidden)]
    pub fn set_timestamps_for_test(&mut self, updated_at: u64, acted_at: u64) {
        self.updated_at = updated_at;
        self.acted_at = acted_at;
    }

    /// Whether the card originated from a person request rather than an agent or automated source
    /// (triggers, CI failures, or drift audits).
    pub fn is_person_requested(&self, board: &Board) -> bool {
        self.asked.is_some()
            || (self.created_by.is_none()
                && self.trigger.is_none()
                && self.ci.is_empty()
                && !board.audits.has_card(self.id))
    }

    /// The short title shown for this card: the named ask title when present, else `card.title`.
    pub fn display_title(&self) -> &str {
        self.asked
            .as_ref()
            .and_then(|asked| asked.name.as_deref())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&self.title)
    }

    /// When it was done or dropped, else when it last changed.
    pub fn ended_at(&self) -> u64 {
        (self.dropped.as_ref()).map_or(self.updated_at, |dropped| dropped.at)
    }

    /// Whether lists show it: a card the person asked for shows once an agent took it on.
    pub fn listed(&self) -> bool {
        self.asked
            .as_ref()
            .is_none_or(|asked| !asked.waits_on_its_turn())
    }

    /// Changes what it keeps of the person's ask, and moves its status to where that work stands.
    pub fn change_asked<T>(&mut self, at: u64, change: impl FnOnce(&mut Asked) -> T) -> Option<T> {
        let asked = self.asked.as_mut()?;
        let changed = change(asked);
        let status = asked.status();
        if status == CardStatus::Done {
            self.active_asks.clear();
            self.status_before_ask = None;
        }
        if status != self.status {
            self.status = status;
            self.updated_at = at;
        }
        Some(changed)
    }

    pub fn set_result(&mut self, result: Option<String>) {
        self.result = result;
    }
}

impl Board {
    /// The folder of its project on this host.
    pub fn folder(&self) -> &str {
        &self.folder
    }

    pub fn is_mirrored(&self) -> bool {
        self.mirrored
    }

    /// Adds a card for what the person asked, titled `title`; its number.
    pub fn ask(&mut self, title: String, at: u64, asked: Asked) -> u64 {
        let id = self.next.max(1);
        self.next = id + 1;
        let status = asked.status();
        self.cards.push(Card {
            id,
            title,
            details: String::new(),
            acceptance: String::new(),
            status,
            owner: None,
            parent: None,
            depends_on: Vec::new(),
            created_by: None,
            team: None,
            result: None,
            ticket: None,
            trigger: None,
            fired_on: None,
            about: None,
            ci: Vec::new(),
            thought_dump: None,
            arrivals: Vec::new(),
            recordings: Vec::new(),
            goal: super::goal::Goal::default(),
            at,
            updated_at: at,
            acted_at: at,
            dropped: None,
            opened_at: None,
            checked: None,
            commits: Vec::new(),
            pulls: Vec::new(),
            asked: Some(asked),
            group: None,
            stage: None,
            trust_tier: sikemux_view::work::WorkTrustTier::Internal,
            external_blocker: None,
            external_blockers: Vec::new(),
            wait_barriers: Vec::new(),
            baton_history: Vec::new(),
            active_asks: Vec::new(),
            status_before_ask: None,
            lifecycle: sikemux_view::work::WorkLifecycle::Finite,
            standing: None,
            subject_keys: Vec::new(),
            quiet_noop: false,
        });
        self.places.take();
        id
    }

    /// Takes off the cards the person asked for that `answered` picks, which needed no work.
    pub fn forget_answered(&mut self, mut answered: impl FnMut(&Card) -> bool) -> bool {
        let before = self.cards.len();
        self.cards
            .retain(|card| card.asked.is_none() || !answered(card));
        self.places.take();
        self.cards.len() != before
    }

    /// Folds an unbound or duplicate `Asked` card `from_id` into an existing `Asked` card
    /// `into_id`, merging its person messages, attachments, opened desk items, and subject keys,
    /// then removes `from_id` and rewrites any `parent`/`depends_on` references.
    pub fn fold_asked_into(
        &mut self,
        from_id: u64,
        into_id: u64,
        at: u64,
        most_said: usize,
        most_opened: usize,
    ) -> bool {
        if from_id == into_id {
            return false;
        }
        let Some(from_idx) = self
            .cards
            .iter()
            .position(|card| card.id == from_id && card.asked.is_some())
        else {
            return false;
        };
        if !self
            .cards
            .iter()
            .any(|card| card.id == into_id && card.asked.is_some())
        {
            return false;
        }
        let from_card = self.cards.remove(from_idx);
        let Some(from_asked) = from_card.asked else {
            return false;
        };
        let Some(into_card) = self.cards.iter_mut().find(|card| card.id == into_id) else {
            return false;
        };
        into_card.add_subject_keys(&from_card.subject_keys);
        into_card.updated_at = into_card.updated_at.max(at).max(from_card.updated_at);
        if let Some(into_asked) = into_card.asked.as_mut() {
            if into_asked.name.is_none() {
                into_asked.name = from_asked.name;
            }
            for image in from_asked.images {
                if !into_asked.images.contains(&image) {
                    into_asked.images.push(image);
                }
            }
            for entry in from_asked.said {
                if !into_asked
                    .said
                    .iter()
                    .any(|kept| kept.at == entry.at && kept.text == entry.text)
                {
                    into_asked.said.push(entry);
                }
            }
            sikemux_base::sort::by_key(&mut into_asked.said, |entry| entry.at);
            while into_asked.said.len() > most_said && into_asked.said.len() > 1 {
                into_asked.said.remove(1);
            }
            for page in from_asked.pages {
                if !into_asked.pages.iter().any(|kept| kept.id == page.id) {
                    into_asked.pages.push(page);
                }
            }
            let over_pages = into_asked.pages.len().saturating_sub(most_opened);
            into_asked.pages.drain(..over_pages);
            for file in from_asked.files {
                if !into_asked.files.contains(&file) {
                    into_asked.files.push(file);
                }
            }
            let over_files = into_asked.files.len().saturating_sub(most_opened);
            into_asked.files.drain(..over_files);
            if !into_asked.is_completed() {
                for holder in from_asked.owners {
                    if !into_asked
                        .owners
                        .iter()
                        .any(|kept| kept.agent == holder.agent)
                    {
                        into_asked.owners.push(holder);
                    }
                }
            } else {
                for holder in from_asked.owners {
                    if !into_asked
                        .last_owners
                        .iter()
                        .any(|prev| prev == &holder.agent)
                    {
                        into_asked.last_owners.push(holder.agent);
                    }
                }
            }
            for prev in from_asked.last_owners {
                if !into_asked.last_owners.iter().any(|kept| kept == &prev) {
                    into_asked.last_owners.push(prev);
                }
            }
        }
        for card in &mut self.cards {
            if card.parent == Some(from_id) {
                card.parent = (card.id != into_id).then_some(into_id);
            }
            if card.depends_on.contains(&from_id) {
                for dep in &mut card.depends_on {
                    if *dep == from_id {
                        *dep = into_id;
                    }
                }
                let card_id = card.id;
                let mut seen = Vec::new();
                card.depends_on.retain(|dep| {
                    if *dep == card_id || seen.contains(dep) {
                        false
                    } else {
                        seen.push(*dep);
                        true
                    }
                });
            }
        }
        self.places.take();
        true
    }
}
