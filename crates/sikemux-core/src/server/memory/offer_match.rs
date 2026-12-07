use std::cmp::Reverse;
use std::collections::HashSet;

use sikemux_view::memory::MemoryRule;

const SHORT_DOMAIN_TERMS: &[&str] = &["ui", "ux", "ci", "pr", "db"];

const STOP_WORDS: &[&str] = &[
    "a",
    "an",
    "the",
    "and",
    "or",
    "but",
    "for",
    "nor",
    "not",
    "so",
    "yet",
    "in",
    "on",
    "at",
    "to",
    "of",
    "by",
    "as",
    "with",
    "from",
    "into",
    "onto",
    "about",
    "after",
    "before",
    "under",
    "over",
    "between",
    "through",
    "during",
    "without",
    "within",
    "against",
    "across",
    "around",
    "upon",
    "via",
    "per",
    "than",
    "since",
    "until",
    "while",
    "whether",
    "is",
    "it",
    "its",
    "be",
    "am",
    "are",
    "was",
    "were",
    "been",
    "being",
    "this",
    "that",
    "these",
    "those",
    "they",
    "them",
    "their",
    "theirs",
    "there",
    "here",
    "where",
    "which",
    "when",
    "what",
    "who",
    "whom",
    "whose",
    "why",
    "how",
    "have",
    "has",
    "had",
    "will",
    "would",
    "could",
    "should",
    "shall",
    "may",
    "might",
    "must",
    "can",
    "you",
    "your",
    "yours",
    "our",
    "ours",
    "his",
    "her",
    "hers",
    "all",
    "any",
    "each",
    "every",
    "some",
    "many",
    "much",
    "more",
    "most",
    "other",
    "another",
    "such",
    "only",
    "just",
    "also",
    "now",
    "then",
    "too",
    "very",
    "still",
    "already",
    "first",
    "next",
    "last",
    "new",
    "old",
    "own",
    "same",
    "well",
    "out",
    "off",
    "back",
    "down",
    "away",
    "again",
    "once",
    "both",
    "few",
    "single",
    "whole",
    "right",
    "ahead",
    "one",
    "two",
    "three",
    "quick",
    "short",
    "small",
    "full",
    "exact",
    "want",
    "like",
    "need",
    "please",
    "let",
    "way",
    "thing",
    "anything",
    "something",
    "nothing",
    "everything",
    "someone",
    "anyone",
    "everyone",
    "always",
    "never",
    "ever",
    "dont",
    "wont",
    "cant",
    "isnt",
    "arent",
    "wasnt",
    "werent",
    "doesnt",
    "didnt",
    "hasnt",
    "havent",
    "shouldnt",
    "wouldnt",
    "couldn",
];

// Normalized stems of light verbs and generic dev words that must not trigger a rule match alone.
const GENERIC_TERMS: &[&str] = &[
    "run",
    "do",
    "mak",
    "make",
    "use",
    "using",
    "used",
    "keep",
    "show",
    "giv",
    "give",
    "tak",
    "take",
    "get",
    "set",
    "put",
    "add",
    "check",
    "find",
    "look",
    "try",
    "go",
    "start",
    "open",
    "read",
    "writ",
    "updat",
    "chang",
    "mov",
    "move",
    "fix",
    "work",
    "build",
    "test",
    "clean",
    "creat",
    "edit",
    "sav",
    "save",
    "load",
    "copy",
    "call",
    "send",
    "help",
    "ask",
    "tell",
    "leav",
    "bring",
    "pull",
    "cut",
    "drop",
    "trim",
    "split",
    "fold",
    "kick",
    "continu",
    "proceed",
    "handl",
    "apply",
    "verify",
    "inspect",
    "review",
    "list",
    "print",
    "pass",
    "pick",
    "choos",
    "select",
    "switch",
    "turn",
    "wait",
    "stop",
    "end",
    "finish",
    "clos",
    "clear",
    "reset",
    "sync",
    "fetch",
    "confirm",
    "rais",
    "captur",
    "expos",
    "prefix",
    "prefer",
    "follow",
    "avoid",
    "prevent",
    "ensur",
    "includ",
    "remov",
    "delet",
    "replac",
    "renam",
    "refactor",
    "implement",
    "report",
    "log",
    "note",
    "mark",
    "flag",
    "strip",
    "skip",
    "ignor",
    "touch",
    "see",
    "say",
    "said",
    "know",
    "known",
    "code",
    "file",
    "line",
    "item",
    "part",
    "case",
    "info",
    "data",
    "step",
    "task",
    "name",
    "text",
    "word",
    "user",
];

fn is_binding_rule(rule: &MemoryRule) -> bool {
    rule.superseded_by.is_none()
        && rule.stale.is_none()
        && !rule.sensitive
        && (rule.learned.agent.is_none() || rule.pinned)
}

pub(super) fn best_matching_rule<'a>(
    rules: impl Iterator<Item = (usize, &'a MemoryRule)>,
    work: &str,
) -> Option<String> {
    let lead_verb = work
        .split_whitespace()
        .next()
        .map(|token| token.trim_matches(|c: char| !c.is_alphabetic()))
        .filter(|token| !token.is_empty())
        .map(normalize_word)?;
    let offer_terms = content_terms(work);
    let specific_offer = specific_terms(&offer_terms);
    if specific_offer.is_empty() {
        return None;
    }

    rules
        .filter(|(_, rule)| is_binding_rule(rule))
        .filter_map(|(store_rank, rule)| {
            let (specific_hits, total_hits, rule_coverage_pct) =
                score_rule(&lead_verb, &offer_terms, &specific_offer, &rule.text)?;
            Some((
                (
                    specific_hits,
                    total_hits,
                    rule_coverage_pct,
                    Reverse(store_rank),
                ),
                rule.text.as_str(),
            ))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, text)| text.to_owned())
}

fn score_rule(
    lead_verb: &str,
    offer_terms: &HashSet<String>,
    specific_offer: &HashSet<String>,
    rule_text: &str,
) -> Option<(usize, usize, usize)> {
    let rule_terms = content_terms(rule_text);
    let specific_rule = specific_terms(&rule_terms);
    if specific_rule.is_empty() {
        return None;
    }

    let specific_hits = specific_offer
        .iter()
        .filter(|term| specific_rule.contains(*term))
        .count();
    if specific_hits == 0 {
        return None;
    }

    let passes = if specific_hits >= 2 {
        specific_hits * 3 >= specific_offer.len()
            && (specific_hits * 4 >= specific_rule.len() || specific_hits >= 3)
    } else {
        !is_generic(lead_verb)
            && specific_rule.contains(lead_verb)
            && (specific_offer.len() == 1 || specific_rule.len() == 1)
    };
    if !passes {
        return None;
    }

    let total_hits = offer_terms
        .iter()
        .filter(|term| rule_terms.contains(*term))
        .count();
    let rule_coverage_pct = (specific_hits * 100) / specific_rule.len();
    Some((specific_hits, total_hits, rule_coverage_pct))
}

fn content_terms(text: &str) -> HashSet<String> {
    let mut terms = HashSet::new();
    for piece in text.split(|c: char| !c.is_alphanumeric()) {
        let lower = piece.to_ascii_lowercase();
        let len = lower.chars().count();
        if len < 3 && !SHORT_DOMAIN_TERMS.contains(&lower.as_str()) {
            continue;
        }
        if STOP_WORDS.contains(&lower.as_str()) {
            continue;
        }
        let normalized = normalize_word(&lower);
        if normalized.chars().count() < 2 || STOP_WORDS.contains(&normalized.as_str()) {
            continue;
        }
        terms.insert(normalized);
    }
    terms
}

fn specific_terms(terms: &HashSet<String>) -> HashSet<String> {
    terms
        .iter()
        .filter(|term| !is_generic(term))
        .cloned()
        .collect()
}

fn is_generic(term: &str) -> bool {
    GENERIC_TERMS.contains(&term)
}

fn normalize_word(raw: &str) -> String {
    let mut word = raw.to_ascii_lowercase();
    if word.len() > 4 && word.ends_with("ies") {
        word.truncate(word.len() - 3);
        word.push('y');
        return word;
    }
    if word.len() > 4 && word.ends_with("ied") {
        word.truncate(word.len() - 3);
        word.push('y');
        return word;
    }
    if word.len() > 5 && word.ends_with("ing") {
        word.truncate(word.len() - 3);
        undouble_tail(&mut word);
        strip_silent_e(&mut word);
        return word;
    }
    if word.len() > 4 && word.ends_with("ed") {
        word.truncate(word.len() - 2);
        undouble_tail(&mut word);
        strip_silent_e(&mut word);
        return word;
    }
    if word.len() > 4
        && (word.ends_with("shes")
            || word.ends_with("ches")
            || word.ends_with("xes")
            || word.ends_with("zes")
            || word.ends_with("ses"))
    {
        word.truncate(word.len() - 2);
        return word;
    }
    if word.len() > 3
        && word.ends_with('s')
        && !word.ends_with("ss")
        && !word.ends_with("us")
        && !word.ends_with("is")
    {
        word.pop();
    }
    strip_silent_e(&mut word);
    word
}

fn undouble_tail(word: &mut String) {
    if let [.., _, prev, last] = word.as_bytes() {
        if prev == last && !matches!(last, b'l' | b's' | b'z') {
            word.pop();
        }
    }
}

fn strip_silent_e(word: &mut String) {
    if word.len() >= 5 && word.ends_with('e') && !word.ends_with("ee") {
        word.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::memory::{Learned, Stale};

    fn rule(id: u64, text: &str, agent: Option<&str>, pinned: bool) -> MemoryRule {
        MemoryRule {
            id,
            text: text.to_owned(),
            sensitive: false,
            learned: Learned {
                agent: agent.map(str::to_owned),
                name: agent.map(|_| "Chief".to_owned()),
                feed: None,
                turn: None,
                at: 1,
                with: None,
                person: None,
            },
            was: None,
            moved: None,
            pinned,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        }
    }

    const GROK_RULE: &str = "Use a new Grok chat (Expert or Auto, signed in, own tab in the Sikemux browser) for questions that need many live sources. Fetch a known doc page directly. Use the Grok bot only when Grok chat's limit has run out.";
    const GIORNO_WORK: &str = "run a quick read-only audit on track 1 (idb, fluidaudio, dead files/examples, and safe test cuts) and give you the exact zero-risk list before we touch a single file?";

    #[test]
    fn giorno_read_only_audit_does_not_match_grok_rule_even_when_binding() {
        let agent_note = rule(1, GROK_RULE, Some("agent-chief"), false);
        assert_eq!(
            best_matching_rule(std::iter::once((0, &agent_note)), GIORNO_WORK),
            None
        );

        let person_rule = rule(1, GROK_RULE, None, false);
        assert_eq!(
            best_matching_rule(std::iter::once((0, &person_rule)), GIORNO_WORK),
            None
        );

        let pinned_rule = rule(1, GROK_RULE, Some("agent-chief"), true);
        assert_eq!(
            best_matching_rule(std::iter::once((0, &pinned_rule)), GIORNO_WORK),
            None
        );
    }

    #[test]
    fn generic_verbs_and_unrelated_targets_do_not_false_positive() {
        let rules = [
            rule(
                2,
                "Show design mockups and let the user choose before implementing any UI redesign.",
                None,
                false,
            ),
            rule(
                6,
                "Do not restart Sikemux, since it stops running agents and interrupts the user's work.",
                None,
                false,
            ),
            rule(
                77,
                "Never use em dashes in blog posts, docs, site copy, or user-facing writing. Use commas, periods, parentheses, or colons instead.",
                None,
                false,
            ),
            rule(
                78,
                "Keep related work aligned to shared research: whenever a research artifact or architectural decision lands, update Shared Space with its artifact ID and cross-track touchpoints. Before briefing any new design or engineering worker, check Shared Space research and memory_list.",
                Some("agent-chief"),
                true,
            ),
            rule(
                83,
                "If you find any issue with Sikemux, raise it directly to Sikemux's chief via agent_send.",
                None,
                false,
            ),
        ];
        let match_work = |work: &str| best_matching_rule(rules.iter().map(|r| (0, r)), work);

        assert_eq!(match_work("show you the diff?"), None);
        assert_eq!(match_work("check the code and update the test?"), None);
        assert_eq!(match_work("update cargo.toml?"), None);
        assert_eq!(match_work("find where this function is called?"), None);
        assert_eq!(match_work("restart the postgres container?"), None);
        assert_eq!(match_work("write the blog post?"), None);
        assert_eq!(match_work(GIORNO_WORK), None);
    }

    #[test]
    fn inactive_sensitive_and_unpinned_agent_notes_never_match() {
        let mut superseded = rule(
            1,
            "Commit all dirty work before ending a turn.",
            None,
            false,
        );
        superseded.superseded_by = Some(2);

        let mut stale = rule(
            2,
            "Commit all dirty work before ending a turn.",
            Some("agent-a"),
            true,
        );
        stale.stale = Some(Stale::Failed {
            since: 1,
            why: "outdated".into(),
        });

        let mut sensitive = rule(
            3,
            "Commit all dirty work before ending a turn.",
            None,
            false,
        );
        sensitive.sensitive = true;

        let unpinned_note = rule(
            4,
            "Commit all dirty work before ending a turn.",
            Some("agent-a"),
            false,
        );

        let rules = [superseded, stale, sensitive, unpinned_note];
        assert_eq!(
            best_matching_rule(rules.iter().map(|r| (0, r)), "commit this?"),
            None
        );
    }

    #[test]
    fn genuine_binding_rules_still_match_offers() {
        let rules = [
            rule(
                2,
                "Show design mockups and let the user choose before implementing any UI redesign.",
                None,
                false,
            ),
            rule(
                4,
                "Commit all dirty or pending work, then push local commits and fix any pre-push hook failures.",
                None,
                false,
            ),
            rule(
                6,
                "Do not restart Sikemux, since it stops running agents and interrupts the user's work.",
                None,
                false,
            ),
            rule(
                14,
                "Confirm with the user before posting, replying or publishing anything externally.",
                None,
                false,
            ),
            rule(20, "Never push without asking.", None, false),
            rule(
                21,
                "Always run cargo clippy before landing.",
                None,
                false,
            ),
        ];
        let match_work = |work: &str| best_matching_rule(rules.iter().map(|r| (0, r)), work);

        assert_eq!(
            match_work("commit this?").as_deref(),
            Some(rules[1].text.as_str())
        );
        assert_eq!(
            match_work("commit the changes?").as_deref(),
            Some(rules[1].text.as_str())
        );
        assert_eq!(
            match_work("commit and push?").as_deref(),
            Some(rules[1].text.as_str())
        );
        assert_eq!(
            match_work("push these commits?").as_deref(),
            Some(rules[1].text.as_str())
        );
        assert_eq!(
            match_work("restart sikemux?").as_deref(),
            Some(rules[2].text.as_str())
        );
        assert_eq!(
            match_work("publish this blog post?").as_deref(),
            Some(rules[3].text.as_str())
        );
        assert_eq!(
            match_work("implement the ui redesign?").as_deref(),
            Some(rules[0].text.as_str())
        );
        assert_eq!(
            match_work("run cargo clippy?").as_deref(),
            Some(rules[5].text.as_str())
        );
        assert_eq!(
            best_matching_rule(std::iter::once((0, &rules[4])), "push these commits?").as_deref(),
            Some(rules[4].text.as_str())
        );
    }
}
