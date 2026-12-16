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
#[path = "offer_match_tests.rs"]
mod tests;
