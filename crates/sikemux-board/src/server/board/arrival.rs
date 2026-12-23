//! What identifies work arriving on the board, so the same work never
//! starts twice: a ticket by its key, a trigger by its id, CI failing on the
//! project's branch by its checks and tests. The person's or an agent's own
//! words carry none. Work that arrives with a key an open card
//! already holds is kept on that card instead, the newest few times, and
//! whoever answers for the card hears.

use serde::{Deserialize, Serialize};
pub use sikemux_calls::board::Arrival;
use sikemux_process::clock::epoch_ms;

use super::failing::Broke;
use super::{Adding, Board, Card, CardStatus, Notice};
use crate::text::clipped;

/// Arrivals a card keeps; the oldest go first.
pub(super) const MAX_ARRIVALS: usize = 8;
const MAX_DETAILS_CHARS: usize = 4000;

/// Stored arrival identity for a routed part of a global thought dump.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThoughtDumpKey {
    pub dump_id: String,
    pub part_idx: u16,
}

pub enum Key<'a> {
    Ticket(&'a str),
    /// A trigger, by its id on the host it is on, and what its firing is about.
    Trigger(u64, Option<&'a str>, Option<&'a str>),
    /// Any of what CI failed on.
    Ci(&'a Broke),
    /// A routed part of a global thought dump, idempotent across offline replays and reconnects.
    ThoughtDump {
        dump_id: String,
        part_idx: u16,
    },
}

impl<'a> Key<'a> {
    pub fn of(adding: &'a Adding) -> Option<Self> {
        match (
            &adding.ticket,
            adding.trigger,
            &adding.ci,
            &adding.thought_dump,
        ) {
            (Some(ticket), _, _, _) => Some(Key::Ticket(&ticket.key)),
            (None, Some(trigger), _, _) => Some(Key::Trigger(
                trigger,
                adding.fired_on.as_deref(),
                adding.about.as_deref(),
            )),
            (None, None, Some(broke), _) => Some(Key::Ci(broke)),
            (None, None, None, Some(dump)) => Some(Key::ThoughtDump {
                dump_id: dump.dump_id.clone(),
                part_idx: dump.part_idx,
            }),
            (None, None, None, None) => None,
        }
    }

    pub fn held_by(&self, card: &Card) -> bool {
        match self {
            Key::Ticket(key) => card
                .ticket
                .as_ref()
                .is_some_and(|ticket| ticket.key.eq_ignore_ascii_case(key)),
            Key::Trigger(trigger, host, about) => {
                card.trigger == Some(*trigger)
                    && card.fired_on.as_deref() == *host
                    && card.about.as_deref() == *about
            }
            Key::Ci(broke) => broke.held_by(&card.ci),
            Key::ThoughtDump { dump_id, part_idx } => card
                .thought_dump
                .as_ref()
                .is_some_and(|held| held.dump_id == *dump_id && held.part_idx == *part_idx),
        }
    }
}

pub fn holder(board: &Board, key: &Key) -> Option<u64> {
    board
        .cards
        .iter()
        .find(|card| card.status != CardStatus::Done && key.held_by(card))
        .map(|card| card.id)
}

/// Keeps `adding` on `card`, which held its key already, and answers what the
/// agent answering for the card is told: its owner, else the lead of the
/// team it was last in.
pub fn arrived_again(card: &mut Card, adding: &Adding) -> Option<Notice> {
    keep(card, adding);
    let to = card
        .owner_id()
        .map(str::to_owned)
        .or_else(|| card.team.as_ref().map(|team| team.lead.clone()))?;
    let what = match Key::of(adding)? {
        Key::Ticket(key) => format!("Ticket {key} was put on the board again"),
        Key::Trigger(..) => format!("The trigger \"{}\" fired again", adding.title),
        Key::Ci(broke) => broke.said(),
        Key::ThoughtDump { dump_id, part_idx } => {
            format!("Thought dump {dump_id} part {part_idx} arrived again")
        }
    };
    Some(Notice {
        to,
        text: format!(
            "{what}, and it went to {}, which already holds it, rather than a new task. task_list with task {} shows what arrived, under arrivals.",
            card.label(),
            card.id
        ),
    })
}

/// Keeps `adding` on `card`, which held its key already, among its newest arrivals.
pub fn keep(card: &mut Card, adding: &Adding) {
    if card.arrivals.len() >= MAX_ARRIVALS {
        card.arrivals.remove(0);
    }
    let at = epoch_ms();
    let details = adding
        .ci
        .as_ref()
        .map_or(&adding.details, |broke| &broke.output);
    card.arrivals.push(Arrival {
        title: adding.title.clone(),
        details: clipped(details, MAX_DETAILS_CHARS),
        at,
    });
    if let Some(broke) = &adding.ci {
        broke.hold(&mut card.ci);
    }
    card.updated_at = at;
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::work::{WorkLifecycle, WorkTrustTier};

    fn card_with_dump(id: u64, dump_id: &str, part_idx: u16, status: CardStatus) -> Card {
        Card {
            id,
            title: format!("Part {part_idx}"),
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
            thought_dump: Some(ThoughtDumpKey {
                dump_id: dump_id.to_owned(),
                part_idx,
            }),
            arrivals: Vec::new(),
            recordings: Vec::new(),
            goal: super::super::goal::Goal::default(),
            at: 1,
            updated_at: 1,
            acted_at: 1,
            dropped: None,
            opened_at: None,
            checked: None,
            commits: Vec::new(),
            pulls: Vec::new(),
            asked: None,
            group: None,
            stage: None,
            trust_tier: WorkTrustTier::Internal,
            external_blocker: None,
            baton_history: Vec::new(),
            active_asks: Vec::new(),
            status_before_ask: None,
            lifecycle: WorkLifecycle::Finite,
            standing: None,
        }
    }

    #[test]
    fn thought_dump_key_dedupes_same_dump_and_part_only() {
        let mut board = Board::default();
        board
            .cards
            .push(card_with_dump(7, "dump-abc", 0, CardStatus::Open));
        board
            .cards
            .push(card_with_dump(8, "dump-abc", 1, CardStatus::Done));

        let same_part = Adding {
            title: "Replay part 0".into(),
            thought_dump: Some(ThoughtDumpKey {
                dump_id: "dump-abc".into(),
                part_idx: 0,
            }),
            ..Adding::default()
        };
        let key_same = Key::of(&same_part).expect("thought dump key");
        assert_eq!(holder(&board, &key_same), Some(7));

        let other_part = Adding {
            title: "Part 2".into(),
            thought_dump: Some(ThoughtDumpKey {
                dump_id: "dump-abc".into(),
                part_idx: 2,
            }),
            ..Adding::default()
        };
        let key_other = Key::of(&other_part).expect("thought dump key");
        assert_eq!(holder(&board, &key_other), None);

        // Done card no longer holds the key for future replays if reopened/new
        let done_part = Adding {
            title: "Done part 1".into(),
            thought_dump: Some(ThoughtDumpKey {
                dump_id: "dump-abc".into(),
                part_idx: 1,
            }),
            ..Adding::default()
        };
        let key_done = Key::of(&done_part).expect("thought dump key");
        assert_eq!(holder(&board, &key_done), None);
    }
}
