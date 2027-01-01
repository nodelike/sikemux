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
use super::{Adding, Board, Card, CardStatus, Notice, Tracker};
use crate::text::clipped;

/// Arrivals a card keeps; the oldest go first.
pub(super) const MAX_ARRIVALS: usize = 8;
const MAX_DETAILS_CHARS: usize = 4000;
/// Maximum subject keys stored directly on one card.
pub(super) const MAX_SUBJECT_KEYS: usize = 32;
/// Recently closed Finite Work can still correlate follow-up events within 7 days.
pub const REOPEN_WINDOW_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Identical arrivals on the same card within this window coalesce instead of appending duplicates.
pub(super) const BURST_COALESCE_MS: u64 = 15_000;

/// Normalizes a domain-agnostic subject key into canonical form:
/// lowercases the namespace/kind prefix (`github:pr:`, `sentry:issue:`, `stripe:invoice:`, etc.)
/// while preserving case-sensitive opaque identifiers except where the namespace is case-insensitive.
pub fn normalize_subject_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 || trimmed.contains('\n') || trimmed.contains('\r')
    {
        return None;
    }
    let Some((prefix, rest)) = trimmed.split_once(':') else {
        return Some(trimmed.to_ascii_lowercase());
    };
    let prefix = prefix.trim().to_ascii_lowercase();
    let rest = rest.trim();
    if prefix.is_empty() || rest.is_empty() {
        return None;
    }
    match prefix.as_str() {
        "github" => {
            if let Some((kind, target)) = rest.split_once(':') {
                let kind = kind.trim().to_ascii_lowercase();
                let target = target.trim();
                if kind.is_empty() || target.is_empty() {
                    return None;
                }
                if let Some((repo, num)) = target.split_once('#') {
                    return Some(format!(
                        "github:{kind}:{}#{}",
                        repo.trim().to_ascii_lowercase(),
                        num.trim()
                    ));
                }
                return Some(format!("github:{kind}:{}", target.to_ascii_lowercase()));
            }
            Some(format!("github:{}", rest.to_ascii_lowercase()))
        }
        "git" => {
            if let Some((kind, val)) = rest.split_once(':') {
                Some(format!(
                    "git:{}:{}",
                    kind.trim().to_ascii_lowercase(),
                    val.trim().to_ascii_lowercase()
                ))
            } else {
                Some(format!("git:{}", rest.to_ascii_lowercase()))
            }
        }
        "linear" | "jira" => Some(format!("{prefix}:{}", rest.to_ascii_uppercase())),
        _ => {
            if let Some((kind, id)) = rest.split_once(':') {
                let kind = kind.trim().to_ascii_lowercase();
                let id = id.trim();
                if !kind.is_empty() && !id.is_empty() {
                    return Some(format!("{prefix}:{kind}:{id}"));
                }
            }
            Some(format!("{prefix}:{rest}"))
        }
    }
}

fn push_unique_key(out: &mut Vec<String>, raw: &str) {
    if let Some(norm) = normalize_subject_key(raw) {
        if !out.contains(&norm) {
            out.push(norm);
        }
    }
}

fn parse_repo_and_number(about: &str) -> Option<(&str, u64)> {
    let (repo, num) = about.trim().split_once('#')?;
    if !repo.contains('/') || repo.contains(char::is_whitespace) {
        return None;
    }
    let number = num.trim().parse::<u64>().ok()?;
    Some((repo.trim(), number))
}

fn pull_url_repo_and_number(url: &str, number: u64) -> Option<String> {
    let stripped = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let mut parts = stripped.split('/');
    let host = parts.next()?.to_ascii_lowercase();
    let owner = parts.next()?;
    let repo = parts.next()?;
    let kind = parts.next()?;
    if (host.contains("github") && kind == "pull") && !owner.is_empty() && !repo.is_empty() {
        return normalize_subject_key(&format!("github:pr:{owner}/{repo}#{number}"));
    }
    None
}

/// Derives all canonical subject keys for an existing card (explicit `subject_keys` plus
/// structured fields: `pulls`, `commits`, `ticket`, `thought_dump`, `about`).
pub fn keys_from_card(card: &Card) -> Vec<String> {
    let mut out = Vec::new();
    for key in &card.subject_keys {
        push_unique_key(&mut out, key);
    }
    for pull in &card.pulls {
        if let Some(key) = pull_url_repo_and_number(&pull.url, pull.number) {
            push_unique_key(&mut out, &key);
        }
    }
    for commit in &card.commits {
        if !commit.sha.trim().is_empty() {
            push_unique_key(&mut out, &format!("git:commit:{}", commit.sha.trim()));
        }
    }
    if let Some(ticket) = card.ticket.as_ref() {
        let provider = match ticket.provider {
            Tracker::Jira => "jira",
            Tracker::Linear => "linear",
        };
        push_unique_key(&mut out, &format!("{provider}:{}", ticket.key));
    }
    if let Some(dump) = card.thought_dump.as_ref() {
        push_unique_key(
            &mut out,
            &format!("thought_dump:{}:{}", dump.dump_id, dump.part_idx),
        );
    }
    if let Some(about) = card
        .about
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some((repo, num)) = parse_repo_and_number(about) {
            let pr_key = normalize_subject_key(&format!("github:pr:{repo}#{num}"));
            let issue_key = normalize_subject_key(&format!("github:issue:{repo}#{num}"));
            let has_explicit_gh = pr_key.as_ref().is_some_and(|k| out.contains(k))
                || issue_key.as_ref().is_some_and(|k| out.contains(k));
            if !has_explicit_gh {
                if let Some(k) = pr_key {
                    push_unique_key(&mut out, &k);
                }
                if let Some(k) = issue_key {
                    push_unique_key(&mut out, &k);
                }
            }
        }
    }
    out
}

/// Derives all canonical subject keys for an incoming `Adding` payload.
pub fn keys_from_adding(adding: &Adding) -> Vec<String> {
    let mut out = Vec::new();
    for key in &adding.subject_keys {
        push_unique_key(&mut out, key);
    }
    if let Some(ticket) = adding.ticket.as_ref() {
        let provider = match ticket.provider {
            Tracker::Jira => "jira",
            Tracker::Linear => "linear",
        };
        push_unique_key(&mut out, &format!("{provider}:{}", ticket.key));
    }
    if let Some(dump) = adding.thought_dump.as_ref() {
        push_unique_key(
            &mut out,
            &format!("thought_dump:{}:{}", dump.dump_id, dump.part_idx),
        );
    }
    if let Some(about) = adding
        .about
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some((repo, num)) = parse_repo_and_number(about) {
            let pr_key = normalize_subject_key(&format!("github:pr:{repo}#{num}"));
            let issue_key = normalize_subject_key(&format!("github:issue:{repo}#{num}"));
            let has_explicit_gh = pr_key.as_ref().is_some_and(|k| out.contains(k))
                || issue_key.as_ref().is_some_and(|k| out.contains(k));
            if !has_explicit_gh {
                if let Some(k) = pr_key {
                    push_unique_key(&mut out, &k);
                }
                if let Some(k) = issue_key {
                    push_unique_key(&mut out, &k);
                }
            }
        }
    }
    out
}

/// Extracts deterministic canonical subject keys embedded in free-form text (GitHub PR/issue URLs
/// or `owner/repo#number` references, or explicit namespaced keys such as `sentry:issue:...` or
/// `stripe:invoice:...`). Never performs fuzzy matching.
pub fn extract_keys_from_text(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw_token in text.split_whitespace() {
        let token = raw_token.trim_matches(|ch: char| {
            matches!(
                ch,
                '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';' | '"' | '\'' | '`'
            )
        });
        let token = token.trim_end_matches(['.', '!', '?']);
        if token.is_empty() {
            continue;
        }
        // GitHub PR / Issue URLs
        if let Some(rest) = token
            .strip_prefix("https://github.com/")
            .or_else(|| token.strip_prefix("http://github.com/"))
        {
            let parts: Vec<&str> = rest.split('/').collect();
            if let [owner, repo, kind, num_raw, ..] = parts.as_slice() {
                let num_part = num_raw.split(['#', '?', ')']).next().unwrap_or_default();
                if let Ok(number) = num_part.parse::<u64>() {
                    if *kind == "pull" {
                        push_unique_key(&mut out, &format!("github:pr:{owner}/{repo}#{number}"));
                        continue;
                    } else if *kind == "issues" {
                        push_unique_key(&mut out, &format!("github:issue:{owner}/{repo}#{number}"));
                        continue;
                    }
                }
            }
        }
        // Explicit namespaced keys like `sentry:issue:ID`, `stripe:invoice:in_123`, `linear:ENG-42`,
        // `mail:thread:abc`, `github:pr:owner/repo#42`
        let lower = token.to_ascii_lowercase();
        if lower.starts_with("github:pr:")
            || lower.starts_with("github:issue:")
            || lower.starts_with("sentry:issue:")
            || lower.starts_with("linear:")
            || lower.starts_with("jira:")
            || lower.starts_with("mail:thread:")
            || lower.starts_with("stripe:")
        {
            push_unique_key(&mut out, token);
            continue;
        }
        // Compact `owner/repo#number` reference
        if let Some((repo, num)) = parse_repo_and_number(token) {
            if !repo.starts_with("http") && !repo.starts_with('/') {
                push_unique_key(&mut out, &format!("github:pr:{repo}#{num}"));
                push_unique_key(&mut out, &format!("github:issue:{repo}#{num}"));
            }
        }
    }
    out
}

/// Domain-agnostic check for whether a result/summary represents a quiet no-op that should fold
/// without creating Done spam.
pub fn is_noop_outcome(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const EXACT: [&str; 8] = [
        "no-op",
        "noop",
        "no op",
        "unchanged",
        "skipped",
        "ignored",
        "not picked",
        "none",
    ];
    if EXACT.contains(&lower.as_str()) {
        return true;
    }
    const PREFIXES: [&str; 14] = [
        "not picked",
        "no-op",
        "noop",
        "no op",
        "no action needed",
        "no action required",
        "nothing to do",
        "nothing to act on",
        "nothing changed",
        "no changes needed",
        "unchanged",
        "skipped",
        "ignored",
        "already up to date",
    ];
    PREFIXES.iter().any(|prefix| {
        lower.strip_prefix(prefix).is_some_and(|rest| {
            rest.is_empty()
                || rest.starts_with(':')
                || rest.starts_with(' ')
                || rest.starts_with('-')
                || rest.starts_with('—')
                || rest.starts_with('.')
                || rest.starts_with('(')
        })
    })
}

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
        .find(|card| {
            !card.is_standing()
                && card.dropped.is_none()
                && card.status != CardStatus::Done
                && key.held_by(card)
        })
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
    let what = match Key::of(adding) {
        Some(Key::Ticket(key)) => format!("Ticket {key} was put on the board again"),
        Some(Key::Trigger(..)) => format!("The trigger \"{}\" fired again", adding.title),
        Some(Key::Ci(broke)) => broke.said(),
        Some(Key::ThoughtDump { dump_id, part_idx }) => {
            format!("Thought dump {dump_id} part {part_idx} arrived again")
        }
        None => format!(
            "A follow-up event (\"{}\") arrived on the same subject",
            adding.title
        ),
    };
    Some(Notice {
        to,
        text: format!(
            "{what}, and it went to {}, which already holds it, rather than new work. {} shows what arrived, under arrivals.",
            card.label(),
            sikemux_base::cli::tool_hints::work_read_id(card.id as i64),
        ),
    })
}

/// Keeps `adding` on `card`, which held its key already, among its newest arrivals.
/// Merges any new canonical `subject_keys` and coalesces identical burst arrivals.
pub fn keep(card: &mut Card, adding: &Adding) {
    let keys = keys_from_adding(adding);
    card.add_subject_keys(&keys);
    let at = epoch_ms();
    let details = adding
        .ci
        .as_ref()
        .map_or(&adding.details, |broke| &broke.output);
    let clipped_details = clipped(details, MAX_DETAILS_CHARS);
    let coalesced = card.arrivals.last_mut().is_some_and(|last| {
        last.title == adding.title
            && last.details == clipped_details
            && at.saturating_sub(last.at) <= BURST_COALESCE_MS
    });
    if coalesced {
        if let Some(last) = card.arrivals.last_mut() {
            last.at = at;
        }
    } else {
        if card.arrivals.len() >= MAX_ARRIVALS {
            card.arrivals.remove(0);
        }
        card.arrivals.push(Arrival {
            title: adding.title.clone(),
            details: clipped_details,
            at,
        });
    }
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
            external_blockers: Vec::new(),
            wait_barriers: Vec::new(),
            baton_history: Vec::new(),
            active_asks: Vec::new(),
            status_before_ask: None,
            lifecycle: WorkLifecycle::Finite,
            standing: None,
            subject_keys: Vec::new(),
            quiet_noop: false,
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

    #[test]
    fn subject_keys_correlate_active_and_recent_finite_only_never_hijacking_standing() {
        let mut board = Board::default();
        let now = 10 * REOPEN_WINDOW_MS;

        // 1. Standing work with the same subject key must NEVER be hijacked.
        let mut standing = card_with_dump(1, "stand", 0, CardStatus::Watching);
        standing.thought_dump = None;
        standing.lifecycle = WorkLifecycle::Standing;
        standing.subject_keys = vec!["stripe:invoice:in_123".into()];
        standing.updated_at = now - 1_000;
        board.cards.push(standing);

        // 2. Old closed Finite work beyond 7-day reopen window must NOT match.
        let mut old_done = card_with_dump(2, "old", 0, CardStatus::Done);
        old_done.thought_dump = None;
        old_done.subject_keys = vec!["sentry:issue:SIKEMUX-OLD".into()];
        old_done.updated_at = now - REOPEN_WINDOW_MS - 1;
        board.cards.push(old_done);

        // 3. Recently closed Finite work within 7-day reopen window matches when no active match exists.
        let mut recent_done = card_with_dump(3, "recent", 0, CardStatus::Done);
        recent_done.thought_dump = None;
        recent_done.subject_keys = vec!["sentry:issue:SIKEMUX-API-M".into()];
        recent_done.updated_at = now - 60_000;
        board.cards.push(recent_done);

        // 4. Active Finite work with structured PR pull metadata matches canonical GitHub key.
        let mut active_pr = card_with_dump(4, "pr", 0, CardStatus::Progress);
        active_pr.thought_dump = None;
        active_pr.pulls.push(super::super::CardPull {
            number: 455,
            title: "Harden auth".into(),
            url: "https://github.com/Nodelike/Sikemux/pull/455".into(),
            state: super::super::PullState::Open,
            checks: None,
            at: now,
        });
        active_pr.updated_at = now - 5_000;
        board.cards.push(active_pr);

        assert_eq!(
            board.find_by_subject_id_at(&["stripe:invoice:in_123".into()], now),
            None,
            "Standing Work must never be hijacked by finite subject_keys"
        );
        assert_eq!(
            board.find_by_subject_id_at(&["sentry:issue:SIKEMUX-OLD".into()], now),
            None,
            "Closed Finite Work outside the 7d reopen window must not correlate"
        );
        assert_eq!(
            board.find_by_subject_id_at(&["sentry:issue:SIKEMUX-API-M".into()], now),
            Some(3),
            "Closed Finite Work within the 7d reopen window correlates"
        );
        assert_eq!(
            board.find_by_subject_id_at(&["github:pr:nodelike/sikemux#455".into()], now),
            Some(4),
            "Structured CardPull correlates case-insensitively with canonical github:pr key"
        );

        // When an active Finite card also holds the same key, active wins over recently closed.
        let mut active_sentry = card_with_dump(5, "active-sentry", 0, CardStatus::Open);
        active_sentry.thought_dump = None;
        active_sentry.subject_keys = vec!["sentry:issue:SIKEMUX-API-M".into()];
        active_sentry.updated_at = now - 120_000;
        board.cards.push(active_sentry);
        assert_eq!(
            board.find_by_subject_id_at(&["sentry:issue:SIKEMUX-API-M".into()], now),
            Some(5),
            "Active Finite Work takes precedence over recently closed Finite Work"
        );
    }
}
