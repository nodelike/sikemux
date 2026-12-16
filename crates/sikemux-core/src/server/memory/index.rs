//! What a search of the rules, notes and standing decisions agents may be told asks for, and
//! what it finds. The index itself is kept with them in `memory.sqlite3`.

use std::collections::HashSet;

const MAX_QUERY_TERMS: usize = 24;

const STOP_WORDS: [&str; 46] = [
    "a", "an", "the", "and", "or", "but", "for", "nor", "not", "so", "yet", "in", "on", "at", "to",
    "of", "by", "as", "is", "it", "be", "am", "are", "was", "were", "been", "this", "that",
    "these", "those", "with", "from", "into", "about", "after", "before", "under", "over", "where",
    "which", "while", "would", "could", "should", "have", "has",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EntryKind {
    Rule,
    Knowledge,
    Decision,
}

impl EntryKind {
    pub(super) fn tag(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Knowledge => "knowledge",
            Self::Decision => "decision",
        }
    }

    pub(super) fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "rule" => Some(Self::Rule),
            "knowledge" => Some(Self::Knowledge),
            "decision" => Some(Self::Decision),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SearchHit {
    pub kind: EntryKind,
    pub id: u64,
    pub score: f64,
}

/// Sanitizes arbitrary text (including URLs, file paths, `#id`, `@Chief`, punctuation) into a safe
/// FTS5 OR-query with prefix matching on 3+ char terms and exact matching on 2-char domain tokens
/// (`ui`, `ci`, `pr`).
pub(crate) fn build_fts_query(raw: &str) -> Option<String> {
    let mut seen = HashSet::new();
    let mut all_tokens = Vec::new();
    for piece in raw.split(|c: char| !c.is_alphanumeric()) {
        let lower = piece.to_lowercase();
        if lower.chars().count() < 2 {
            continue;
        }
        if seen.insert(lower.clone()) {
            all_tokens.push(lower);
        }
    }
    if all_tokens.is_empty() {
        return None;
    }
    let filtered: Vec<String> = all_tokens
        .iter()
        .filter(|tok| !STOP_WORDS.contains(&tok.as_str()))
        .cloned()
        .collect();
    let chosen = if filtered.is_empty() {
        all_tokens
    } else {
        filtered
    };
    let terms: Vec<String> = chosen
        .into_iter()
        .take(MAX_QUERY_TERMS)
        .map(|tok| {
            if tok.chars().count() >= 3 {
                format!("\"{tok}\"*")
            } else {
                format!("\"{tok}\"")
            }
        })
        .collect();
    Some(terms.join(" OR "))
}

#[cfg(test)]
mod tests {
    use super::super::db::Db;
    use super::super::Held;
    use super::*;
    use serde_json::json;
    use sikemux_view::memory::Store;

    fn kept(store: serde_json::Value) -> Db {
        let (mut db, _) = Db::open(None, "memory");
        let mut held: Held = serde_json::from_value(store).unwrap();
        db.save(&mut held, None).unwrap();
        db
    }

    #[test]
    fn fts5_bm25_recalls_older_relevant_decision_behind_50_newer_ones() {
        let mut decisions = vec![json!({
            "id": 180,
            "text": "Design consults, planning and research run on Gemini 4 Neon via Antigravity, never Fable.",
            "why": "The person said neon is superior and banned fable.",
            "learned": {"at": 1},
        })];
        for i in 181..=240 {
            decisions.push(json!({
                "id": i,
                "text": format!("Unrelated UI layout tweak #{i} for padding and border color."),
                "why": "Polish pass.",
                "learned": {"at": i},
            }));
        }
        let db = kept(json!({
            "key": "sikemux", "store": "project", "next": 241,
            "rules": [], "knowledge": [], "decisions": decisions,
        }));
        let hits = db.search(
            &["sikemux".to_owned()],
            Some(EntryKind::Decision),
            "should we use neon or fable for browser design review?",
            5,
        );
        assert!(!hits.is_empty());
        assert_eq!(hits[0].id, 180);
    }

    #[test]
    fn fts5_matches_short_domain_tokens_stems_and_punctuation_safely() {
        let db = kept(json!({
            "key": "sikemux", "store": Store::Project, "next": 3, "rules": [],
            "knowledge": [
                {
                    "id": 1,
                    "text": "MCP gateway exposes tools through sikemux-tools server.",
                    "about": ["crates/sikemux-core/src/server/memory/brief.rs", "mcp"],
                    "learned": {"at": 1},
                    "sensitive": false,
                },
                {
                    "id": 2,
                    "text": "CI workflow requires green checks before nightly release.",
                    "about": [".github/workflows/ci.yml", "ci"],
                    "learned": {"at": 2},
                    "sensitive": false,
                },
            ],
        }));
        let applying = ["sikemux".to_owned()];
        let mcp_hits = db.search(
            &applying,
            Some(EntryKind::Knowledge),
            "check @Chief sikemux://memory mcp server!",
            5,
        );
        assert_eq!(mcp_hits.first().map(|h| h.id), Some(1));

        let ci_hits = db.search(
            &applying,
            Some(EntryKind::Knowledge),
            "why is ci failing on #296?",
            5,
        );
        assert_eq!(ci_hits.first().map(|h| h.id), Some(2));
    }

    #[test]
    fn fts5_decision_search_covers_project_space_and_org_stores() {
        let (mut db, _) = Db::open(None, "memory");
        for store in [
            json!({
                "key": "proj-a", "store": Store::Project, "next": 2,
                "rules": [], "knowledge": [],
                "decisions": [{
                    "id": 10,
                    "text": "Project-local caching uses sqlite wal mode.",
                    "learned": {"at": 1},
                }],
            }),
            json!({
                "key": "space:sp-1", "store": Store::Space, "next": 2,
                "rules": [], "knowledge": [],
                "decisions": [{
                    "id": 20,
                    "text": "Space-wide deployment targets eu-central-1 kubernetes cluster.",
                    "learned": {"at": 2},
                }],
            }),
            json!({
                "key": "org:acme:repo", "store": Store::Org, "next": 2,
                "rules": [], "knowledge": [],
                "decisions": [{
                    "id": 30,
                    "text": "Org billing ledger enforces idempotent stripe webhooks.",
                    "learned": {"at": 3},
                }],
            }),
            json!({
                "key": "proj-other", "store": Store::Project, "next": 2,
                "rules": [], "knowledge": [],
                "decisions": [{
                    "id": 40,
                    "text": "Unrelated project also mentions idempotent stripe webhooks.",
                    "learned": {"at": 4},
                }],
            }),
        ] {
            let mut held: Held = serde_json::from_value(store).unwrap();
            db.save(&mut held, None).unwrap();
        }

        let applying = vec![
            "proj-a".to_owned(),
            "space:sp-1".to_owned(),
            "org:acme:repo".to_owned(),
        ];

        let space_hits = db.search(
            &applying,
            Some(EntryKind::Decision),
            "eu-central-1 kubernetes deployment",
            5,
        );
        assert_eq!(space_hits.first().map(|h| h.id), Some(20));

        let org_hits = db.search(
            &applying,
            Some(EntryKind::Decision),
            "idempotent stripe webhooks",
            5,
        );
        assert_eq!(
            org_hits.iter().map(|h| h.id).collect::<Vec<_>>(),
            vec![30],
            "must find org decision and exclude unrelated proj-other decision"
        );

        let project_hits = db.search(
            &applying,
            Some(EntryKind::Decision),
            "sqlite wal caching",
            5,
        );
        assert_eq!(project_hits.first().map(|h| h.id), Some(10));

        // Searching strictly within space scope must never leak project-local decisions.
        let space_only = db.search(
            &["space:sp-1".to_owned()],
            Some(EntryKind::Decision),
            "sqlite wal caching",
            5,
        );
        assert!(
            space_only.is_empty(),
            "space-only search must not leak proj-a decisions: {space_only:?}"
        );
    }

    #[test]
    fn fts5_weights_veracity_authority_and_excludes_superseded_retired_and_stale() {
        let db = kept(json!({
            "key": "sikemux", "store": Store::Project, "next": 20,
            "rules": [
                {
                    "id": 10,
                    "text": "Deployment pipeline uses bluegreen rollout strategy.",
                    "learned": {"agent": "agent-1", "at": 100},
                    "sensitive": false,
                    "pinned": false,
                    "supersededBy": 11,
                }
            ],
            "knowledge": [
                {
                    "id": 1,
                    "text": "Deployment pipeline uses bluegreen rollout strategy.",
                    "about": ["deploy"],
                    "learned": {"agent": "agent-1", "at": 100},
                    "sensitive": false,
                    "pinned": false,
                },
                {
                    "id": 2,
                    "text": "Deployment pipeline uses bluegreen rollout strategy.",
                    "about": ["deploy"],
                    "learned": {"at": 100},
                    "sensitive": false,
                    "pinned": false,
                },
                {
                    "id": 3,
                    "text": "Deployment pipeline uses bluegreen rollout strategy.",
                    "about": ["deploy"],
                    "learned": {"agent": "agent-1", "at": 100},
                    "checked": {"at": 200, "outcome": "passed"},
                    "sensitive": false,
                    "pinned": false,
                },
                {
                    "id": 4,
                    "text": "Deployment pipeline uses bluegreen rollout strategy.",
                    "about": ["deploy"],
                    "learned": {"agent": "agent-1", "at": 100},
                    "sensitive": false,
                    "pinned": true,
                },
                {
                    "id": 5,
                    "text": "Deployment pipeline uses bluegreen rollout strategy.",
                    "about": ["deploy"],
                    "learned": {"at": 500},
                    "stale": {"kind": "codeChanged", "since": 501, "paths": ["a/b.rs"], "sha": "abc"},
                    "sensitive": false,
                    "pinned": true,
                },
                {
                    "id": 6,
                    "text": "Deployment pipeline uses bluegreen rollout strategy.",
                    "about": ["deploy"],
                    "learned": {"at": 500},
                    "supersededBy": 4,
                    "sensitive": false,
                    "pinned": true,
                }
            ],
            "decisions": [
                {
                    "id": 12,
                    "text": "Deployment pipeline uses bluegreen rollout strategy.",
                    "learned": {"at": 500},
                    "retired": {"at": 501},
                }
            ],
        }));

        let applying = vec!["sikemux".to_owned()];
        let hits = db.search(&applying, None, "bluegreen rollout deployment", 10);
        let ids: Vec<u64> = hits.iter().map(|h| h.id).collect();
        assert_eq!(
            ids,
            vec![4, 3, 2, 1],
            "expected authority order pinned(4) > verified_check(3) > person(2) > inferred(1), excluding superseded/stale/retired: {hits:?}"
        );
    }
}
