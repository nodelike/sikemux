use super::*;
use serde_json::json;

const TAGS: [&str; 7] = [
    "v0.3.5",
    "v0.4.0-nightly.8",
    "v0.4.0-nightly.9",
    "v0.4.0-nightly.10",
    "v0.4.0",
    "v0.4.1-nightly.1",
    "nightly",
];

fn previous(version: &str) -> Option<String> {
    previous_release(&Version::parse(version).unwrap(), TAGS.into_iter())
}

#[test]
fn a_nightly_follows_whatever_shipped_last() {
    assert_eq!(
        previous("0.4.0-nightly.10").as_deref(),
        Some("v0.4.0-nightly.9")
    );
    assert_eq!(previous("0.4.1-nightly.1").as_deref(), Some("v0.4.0"));
}

#[test]
fn a_stable_release_follows_the_last_stable_one() {
    assert_eq!(previous("0.4.0").as_deref(), Some("v0.3.5"));
    assert_eq!(previous("0.3.5"), None);
}

fn commit(login: Option<(&str, &str)>, name: &str) -> ComparedCommit {
    serde_json::from_value(json!({
        "author": login.map(|(login, kind)| json!({
            "login": login,
            "avatar_url": format!("https://avatars.githubusercontent.com/{login}"),
            "type": kind
        })),
        "commit": { "author": { "name": name } }
    }))
    .unwrap()
}

#[test]
fn credits_people_by_commit_count_and_skips_bots_and_strangers() {
    let people = tally(vec![
        commit(Some(("octocat", "User")), "The Octocat"),
        commit(Some(("nodelike", "User")), "NØDE"),
        commit(Some(("nodelike", "User")), "nodelike"),
        commit(Some(("dependabot[bot]", "Bot")), "dependabot"),
        commit(None, "someone offline"),
    ]);
    assert_eq!(
        people,
        vec![
            Contributor {
                login: "nodelike".into(),
                name: "NØDE".into(),
                commits: 2,
                avatar: "https://avatars.githubusercontent.com/nodelike".into(),
            },
            Contributor {
                login: "octocat".into(),
                name: "The Octocat".into(),
                commits: 1,
                avatar: "https://avatars.githubusercontent.com/octocat".into(),
            },
        ]
    );
}

#[test]
fn keeps_only_repository_links_and_inline_avatars_from_a_manifest() {
    let avatar = "https://avatars.githubusercontent.com/u/1?v=4";
    let manifest = json!({
        "credits": {
            "commits": 3,
            "compare": "https://github.com/nodelike/sikemux/compare/v0.4.1...v0.4.2",
            "contributors": [
                { "login": "nodelike", "name": "NØDE", "commits": 2, "avatar": avatar },
                { "login": "stranger", "name": "Stranger", "commits": 1, "avatar": "https://example.com/a.png" }
            ],
            "avatars": {
                avatar: "data:image/png;base64,AAAA",
                "https://avatars.githubusercontent.com/u/2": "https://example.com/tracker.png"
            }
        }
    });
    let credits = bundled_credits(&manifest).expect("credits");
    assert_eq!(credits.commits, 3);
    assert_eq!(
        credits
            .contributors
            .iter()
            .map(|person| person.login.as_str())
            .collect::<Vec<_>>(),
        ["nodelike"]
    );
    assert_eq!(credits.avatars.keys().collect::<Vec<_>>(), [avatar]);

    let mut elsewhere = manifest;
    elsewhere["credits"]["compare"] = json!("https://example.com/compare/a...b");
    assert_eq!(bundled_credits(&elsewhere), None);
    assert_eq!(bundled_credits(&json!({ "version": "0.4.2" })), None);
}

const NOTES: &str = "# Sikemux v0.6.3-nightly.566\n\n## New since 0.6.3-nightly.557\n\n- open each call as its own page\n";
const CHANGES: &str = "# Changes since v0.6.2

## v0.6.3-nightly.12 · 40 commits

- one-sheet Settings

## v0.6.3-nightly.557 · 2 commits

- calls fold to a row

## v0.6.3-nightly.566 · 9 commits

- open each call as its own page
";

#[test]
fn whats_new_since_an_earlier_nightly_needs_no_network() {
    let since = |since| baked_notes(NOTES, CHANGES, "0.6.3-nightly.566", since);
    let read_557 = since(Some("0.6.3-nightly.557")).expect("held");
    assert_eq!(
        read_557.notes.as_deref(),
        Some("## New since 0.6.3-nightly.557\n\n- open each call as its own page\n")
    );
    assert_eq!(read_557.commits, Some(9));
    assert!(!read_557.complete);
    let read_stable = since(Some("0.6.2")).expect("held");
    assert_eq!(read_stable.commits, Some(51));
    assert_eq!(
        read_stable.compare.as_deref(),
        Some("https://github.com/nodelike/sikemux/compare/v0.6.2...v0.6.3-nightly.566")
    );
    assert_eq!(
        since(None).and_then(|own| own.notes).as_deref(),
        Some(NOTES)
    );
    assert!(since(Some("0.6.1")).is_none());
    assert!(baked_notes(NOTES, CHANGES, "0.6.3-nightly.570", None).is_none());
}

#[test]
fn fetched_notes_are_held_for_the_next_open() {
    let dir = tempfile::tempdir().unwrap();
    let mut fetched = baked_notes(NOTES, CHANGES, "0.6.3-nightly.566", None).unwrap();
    fetched.complete = true;
    remember_notes(dir.path(), "0.6.3-nightly.566", &fetched);
    let held = held_notes("0.6.3-nightly.566".into(), None, Some(dir.path())).unwrap();
    assert!(held.complete);
}

#[test]
fn asks_github_for_a_small_avatar() {
    assert_eq!(
        sized("https://avatars.githubusercontent.com/u/1?v=4"),
        "https://avatars.githubusercontent.com/u/1?v=4&s=64"
    );
    assert_eq!(
        sized("https://avatars.githubusercontent.com/u/1"),
        "https://avatars.githubusercontent.com/u/1?s=64"
    );
}
