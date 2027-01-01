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

async fn serve_routes(
    routes: HashMap<String, (u16, String, String)>,
) -> (
    String,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let routes = Arc::new(routes);
    let hits_bg = Arc::clone(&hits);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let routes = Arc::clone(&routes);
            let hits = Arc::clone(&hits_bg);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                hits.fetch_add(1, Ordering::SeqCst);
                let (status, content_type, body) = routes.get(path).cloned().unwrap_or_else(|| {
                    (
                        404,
                        "text/plain".to_owned(),
                        format!("missing route {path}"),
                    )
                });
                let reason = match status {
                    200 => "OK",
                    403 => "Forbidden",
                    _ => "Not Found",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), hits, handle)
}

#[tokio::test]
async fn release_notes_reads_static_manifest_when_github_api_is_rate_limited() {
    use std::sync::atomic::Ordering;

    let avatar_node = "https://avatars.githubusercontent.com/u/108696612?v=4";
    let avatar_manerger = "https://avatars.githubusercontent.com/u/68994462?v=4";
    let avatar_femito = "https://avatars.githubusercontent.com/u/119756054?v=4";
    let manifest = json!({
        "version": "0.6.8-nightly.151",
        "notes": "# Sikemux v0.6.8-nightly.151\n\n## New since 0.6.8-nightly.38\n\n- fix something\n",
        "pub_date": "2026-12-23T20:05:24Z",
        "credits": {
            "commits": 113,
            "compare": "https://github.com/nodelike/sikemux/compare/v0.6.8-nightly.38...v0.6.8-nightly.151",
            "contributors": [
                { "login": "nodelike", "name": "nodelike", "commits": 108, "avatar": avatar_node },
                { "login": "Manerger", "name": "Manerger", "commits": 2, "avatar": avatar_manerger },
                { "login": "femito1", "name": "nand", "commits": 1, "avatar": avatar_femito }
            ],
            "avatars": {
                avatar_node: "data:image/png;base64,AAAA",
                avatar_manerger: "data:image/png;base64,BBBB",
                avatar_femito: "data:image/png;base64,CCCC"
            }
        }
    });
    let changes = "# Changes since v0.6.7\n\n## v0.6.8-nightly.38 · 1 commits\n\n- old\n\n## v0.6.8-nightly.151 · 113 commits\n\n- fix something\n";
    let web_routes = HashMap::from([
        (
            "/releases/download/v0.6.8-nightly.151/latest.json".to_owned(),
            (200, "application/json".to_owned(), manifest.to_string()),
        ),
        (
            "/releases/download/v0.6.8-nightly.151/RELEASE_CHANGES.md".to_owned(),
            (200, "text/plain".to_owned(), changes.to_owned()),
        ),
    ]);
    let api_routes = HashMap::from([(
        "/releases/tags/v0.6.8-nightly.151".to_owned(),
        (403, "application/json".to_owned(), "{}".to_owned()),
    )]);
    let (web, _, web_task) = serve_routes(web_routes).await;
    let (api, api_hits, api_task) = serve_routes(api_routes).await;

    let dir = tempfile::tempdir().unwrap();
    let notes = release_notes_from(
        "0.6.8-nightly.151".into(),
        Some("0.6.8-nightly.38".into()),
        Some(dir.path()),
        &web,
        &api,
    )
    .await
    .expect("static manifest must satisfy release_notes even when api.github.com is 403");

    assert!(notes.complete);
    assert_eq!(notes.commits, Some(113));
    assert_eq!(notes.date.as_deref(), Some("2026-12-23T20:05:24Z"));
    assert_eq!(
        notes
            .contributors
            .iter()
            .map(|person| (person.login.as_str(), person.commits))
            .collect::<Vec<_>>(),
        vec![("nodelike", 108), ("Manerger", 2), ("femito1", 1)]
    );
    assert_eq!(api_hits.load(Ordering::SeqCst), 0);
    assert_eq!(
        cached_avatar(avatar_node).as_deref(),
        Some("data:image/png;base64,AAAA")
    );
    let held = held_notes(
        "0.6.8-nightly.151".into(),
        Some("0.6.8-nightly.38".into()),
        Some(dir.path()),
    )
    .expect("cached on disk");
    assert!(held.complete);
    assert_eq!(held.contributors.len(), 3);

    web_task.abort();
    api_task.abort();
}

#[tokio::test]
async fn release_notes_merges_static_manifests_across_multiple_nightlies() {
    use std::sync::atomic::Ordering;

    let avatar_node = "https://avatars.githubusercontent.com/u/108696612?v=4";
    let avatar_sujal = "https://avatars.githubusercontent.com/u/200000001?v=4";
    let avatar_manerger = "https://avatars.githubusercontent.com/u/68994462?v=4";
    let m37 = json!({
        "version": "0.6.8-nightly.37",
        "pub_date": "2026-12-21T00:00:00Z",
        "credits": {
            "commits": 16,
            "compare": "https://github.com/nodelike/sikemux/compare/v0.6.8-nightly.21...v0.6.8-nightly.37",
            "contributors": [
                { "login": "nodelike", "name": "nodelike", "commits": 12, "avatar": avatar_node },
                { "login": "Sujal85526", "name": "Sujal", "commits": 4, "avatar": avatar_sujal }
            ],
            "avatars": {}
        }
    });
    let m38 = json!({
        "version": "0.6.8-nightly.38",
        "pub_date": "2026-12-22T00:00:00Z",
        "credits": {
            "commits": 1,
            "compare": "https://github.com/nodelike/sikemux/compare/v0.6.8-nightly.37...v0.6.8-nightly.38",
            "contributors": [
                { "login": "nodelike", "name": "nodelike", "commits": 1, "avatar": avatar_node }
            ],
            "avatars": {}
        }
    });
    let m151 = json!({
        "version": "0.6.8-nightly.151",
        "notes": "# Sikemux v0.6.8-nightly.151\n",
        "pub_date": "2026-12-23T20:05:24Z",
        "credits": {
            "commits": 113,
            "compare": "https://github.com/nodelike/sikemux/compare/v0.6.8-nightly.38...v0.6.8-nightly.151",
            "contributors": [
                { "login": "nodelike", "name": "nodelike", "commits": 108, "avatar": avatar_node },
                { "login": "Manerger", "name": "Manerger", "commits": 2, "avatar": avatar_manerger }
            ],
            "avatars": {}
        }
    });
    let changes = "# Changes since v0.6.7\n\n## v0.6.8-nightly.21 · 4 commits\n\n- a\n\n## v0.6.8-nightly.37 · 16 commits\n\n- b\n\n## v0.6.8-nightly.38 · 1 commits\n\n- c\n\n## v0.6.8-nightly.151 · 113 commits\n\n- d\n";
    let web_routes = HashMap::from([
        (
            "/releases/download/v0.6.8-nightly.37/latest.json".to_owned(),
            (200, "application/json".to_owned(), m37.to_string()),
        ),
        (
            "/releases/download/v0.6.8-nightly.38/latest.json".to_owned(),
            (200, "application/json".to_owned(), m38.to_string()),
        ),
        (
            "/releases/download/v0.6.8-nightly.151/latest.json".to_owned(),
            (200, "application/json".to_owned(), m151.to_string()),
        ),
        (
            "/releases/download/v0.6.8-nightly.151/RELEASE_CHANGES.md".to_owned(),
            (200, "text/plain".to_owned(), changes.to_owned()),
        ),
    ]);
    let (web, _, web_task) = serve_routes(web_routes).await;
    let (api, api_hits, api_task) = serve_routes(HashMap::new()).await;

    let notes = release_notes_from(
        "0.6.8-nightly.151".into(),
        Some("0.6.8-nightly.21".into()),
        None,
        &web,
        &api,
    )
    .await
    .expect("merged manifests");

    assert!(notes.complete);
    assert_eq!(notes.commits, Some(130));
    assert_eq!(
        notes.compare.as_deref(),
        Some("https://github.com/nodelike/sikemux/compare/v0.6.8-nightly.21...v0.6.8-nightly.151")
    );
    assert_eq!(
        notes
            .contributors
            .iter()
            .map(|person| (person.login.as_str(), person.commits))
            .collect::<Vec<_>>(),
        vec![("nodelike", 121), ("Sujal85526", 4), ("Manerger", 2)]
    );
    assert_eq!(api_hits.load(Ordering::SeqCst), 0);

    web_task.abort();
    api_task.abort();
}

#[tokio::test]
async fn missing_credits_preserves_range_without_caching_incomplete_notes() {
    let manifest = json!({
        "version": "0.6.8-nightly.151",
        "notes": "# Sikemux v0.6.8-nightly.151\n",
        "pub_date": "2026-12-23T20:05:24Z"
    });
    let changes = "# Changes since v0.6.7\n\n## v0.6.8-nightly.38 · 1 commits\n\n- a\n\n## v0.6.8-nightly.151 · 113 commits\n\n- b\n";
    let web_routes = HashMap::from([
        (
            "/releases/download/v0.6.8-nightly.151/latest.json".to_owned(),
            (200, "application/json".to_owned(), manifest.to_string()),
        ),
        (
            "/releases/download/v0.6.8-nightly.151/RELEASE_CHANGES.md".to_owned(),
            (200, "text/plain".to_owned(), changes.to_owned()),
        ),
    ]);
    let api_routes = HashMap::from([(
        "/compare/v0.6.8-nightly.38...v0.6.8-nightly.151?per_page=100&page=1".to_owned(),
        (403, "application/json".to_owned(), "{}".to_owned()),
    )]);
    let (web, _, web_task) = serve_routes(web_routes).await;
    let (api, _, api_task) = serve_routes(api_routes).await;

    let dir = tempfile::tempdir().unwrap();
    let notes = release_notes_from(
        "0.6.8-nightly.151".into(),
        Some("0.6.8-nightly.38".into()),
        Some(dir.path()),
        &web,
        &api,
    )
    .await
    .expect("manifest still provides date and notes");

    assert!(!notes.complete);
    assert_eq!(notes.date.as_deref(), Some("2026-12-23T20:05:24Z"));
    assert_eq!(notes.commits, Some(113));
    assert!(notes.contributors.is_empty());
    assert!(cached_notes(dir.path(), "0.6.8-nightly.38...0.6.8-nightly.151").is_none());

    web_task.abort();
    api_task.abort();
}

#[test]
fn merge_credits_chain_rejects_gaps() {
    let hop1 = ReleaseCredits {
        commits: 4,
        compare:
            "https://github.com/nodelike/sikemux/compare/v0.6.8-nightly.17...v0.6.8-nightly.21"
                .into(),
        contributors: Vec::new(),
        avatars: HashMap::new(),
    };
    let hop3 = ReleaseCredits {
        commits: 1,
        compare:
            "https://github.com/nodelike/sikemux/compare/v0.6.8-nightly.37...v0.6.8-nightly.38"
                .into(),
        contributors: Vec::new(),
        avatars: HashMap::new(),
    };
    assert_eq!(
        merge_credits_chain("v0.6.8-nightly.17", "v0.6.8-nightly.38", &[hop1, hop3]),
        None
    );
}

fn fixture_bundled_history() -> String {
    let av = |id: u32| format!("https://avatars.githubusercontent.com/u/{id}?v=4");
    let manifest = json!({
        "v": 1,
        "base": "v0.6.3",
        "baseAliases": ["v0.6.3-nightly.99"],
        "target": "v0.6.11-nightly.7",
        "creditsComplete": true,
        "people": [
            { "login": "nodelike", "name": "nodelike", "avatar": av(1) },
            { "login": "ankit-ml12", "name": "ankit-ml12", "avatar": av(2) },
            { "login": "vikasgoyal-io", "name": "Vikas Goyal", "avatar": av(3) },
            { "login": "Sujal85526", "name": "Sujal Rajput", "avatar": av(4) },
            { "login": "Manerger", "name": "Manerger", "avatar": av(5) },
            { "login": "LucenTTT", "name": "Oleksandr Kot", "avatar": av(6) },
            { "login": "femito1", "name": "nand", "avatar": av(7) }
        ],
        "avatars": {
            av(1): "data:image/png;base64,AAA1",
            av(2): "data:image/jpeg;base64,AAA2",
            av(3): "data:image/jpeg;base64,AAA3",
            av(4): "data:image/jpeg;base64,AAA4",
            av(5): "data:image/jpeg;base64,AAA5",
            av(6): "data:image/jpeg;base64,AAA6",
            av(7): "data:image/jpeg;base64,AAA7"
        },
        "releases": [
            {
                "tag": "v0.6.5-nightly.128",
                "date": "2026-12-05T10:00:00Z",
                "commits": 50,
                "contributors": [[0, 50]]
            },
            {
                "tag": "v0.6.5",
                "date": "2026-12-06T12:00:00Z",
                "stable": true,
                "commits": 120,
                "contributors": [[0, 100], [1, 14], [2, 6]]
            },
            {
                "tag": "v0.6.8",
                "date": "2026-12-15T12:00:00Z",
                "stable": true,
                "commits": 400,
                "contributors": [[0, 390], [2, 4], [4, 4], [6, 1]]
            },
            {
                "tag": "v0.6.9",
                "date": "2026-12-20T12:00:00Z",
                "stable": true,
                "commits": 350,
                "contributors": [[0, 342], [3, 5], [5, 3]]
            },
            {
                "tag": "v0.6.10-nightly.26",
                "date": "2026-12-26T12:00:00Z",
                "commits": 100,
                "contributors": [[0, 100]]
            },
            {
                "tag": "v0.6.10",
                "aliases": ["v0.6.10-nightly.126"],
                "date": "2026-12-27T12:00:00Z",
                "stable": true,
                "commits": 212,
                "contributors": [[0, 210]]
            },
            {
                "tag": "v0.6.11-nightly.7",
                "date": "2026-12-28T16:00:00Z",
                "commits": 7,
                "contributors": [[0, 7]]
            }
        ]
    });
    format!(
        "# Changes since v0.6.3\n\
        \n## v0.6.5-nightly.128 · 50 commits\n\n- Old pre-jump change\n\
        \n## v0.6.5 · 120 commits\n\n- Improved onboarding flow\n\
        \n## v0.6.8 · 400 commits\n\n- Faster terminal scrollback\n\
        \n## v0.6.9 · 350 commits\n\n- Unified Work OS triage view\n\
        \n## v0.6.10-nightly.26 · 100 commits\n\n- Background agent triggers\n\
        \n## v0.6.10 · 212 commits\n\n- Verified Entra ID single sign-on\n\
        \n## v0.6.11-nightly.7 · 7 commits\n\n- Terminal button beside the Desk toggle\n\
        \n<!-- sikemux-release-manifest\n{manifest}\n-->\n"
    )
}

#[test]
fn bundled_history_reproduces_and_fixes_kishore_multi_release_jump() {
    let changes = fixture_bundled_history();
    let own = "# Sikemux v0.6.11-nightly.7\n\n## New since 0.6.10-nightly.126\n\n- Terminal button beside the Desk toggle\n";

    // Kishore's exact jump: v0.6.5-nightly.128 -> v0.6.11-nightly.7 (zero network, instant, complete).
    let jump = baked_notes(own, &changes, "0.6.11-nightly.7", Some("0.6.5-nightly.128"))
        .expect("bundled multi-release jump must resolve locally");
    assert!(jump.complete);
    assert_eq!(jump.commits, Some(1189));
    assert_eq!(jump.date.as_deref(), Some("2026-12-28T16:00:00Z"));
    assert_eq!(
        jump.compare.as_deref(),
        Some("https://github.com/nodelike/sikemux/compare/v0.6.5-nightly.128...v0.6.11-nightly.7")
    );
    assert_eq!(
        jump.contributors
            .iter()
            .map(|p| (p.login.as_str(), p.commits))
            .collect::<Vec<_>>(),
        vec![
            ("nodelike", 1149),
            ("ankit-ml12", 14),
            ("vikasgoyal-io", 10),
            ("Sujal85526", 5),
            ("Manerger", 4),
            ("LucenTTT", 3),
            ("femito1", 1),
        ]
    );
    assert_eq!(jump.avatars.len(), 7);
    let body = jump.notes.as_deref().expect("grouped notes");
    assert!(body.contains("## v0.6.11-nightly.7"));
    assert!(body.contains("## v0.6.10"));
    assert!(body.contains("## v0.6.9"));
    assert!(body.contains("## v0.6.8"));
    assert!(body.contains("## v0.6.5 (since 0.6.5-nightly.128)"));
    assert!(!body.contains("Old pre-jump change"));
    // Ordered newest release first.
    assert!(body.find("## v0.6.11-nightly.7").unwrap() < body.find("## v0.6.10").unwrap());
    assert!(body.find("## v0.6.10").unwrap() < body.find("## v0.6.5").unwrap());

    // Single-hop stable -> nightly (v0.6.10 -> v0.6.11-nightly.7): only 7 commits & 1 contributor.
    let single = baked_notes(own, &changes, "0.6.11-nightly.7", Some("0.6.10")).unwrap();
    assert!(single.complete);
    assert_eq!(single.commits, Some(7));
    assert_eq!(single.contributors.len(), 1);
    assert_eq!(single.contributors[0].login, "nodelike");
    assert_eq!(single.avatars.len(), 1);
    assert_eq!(
        single.notes.as_deref(),
        Some("## New since 0.6.10\n\n- Terminal button beside the Desk toggle\n")
    );

    // Alias matching: v0.6.10-nightly.126 shares anchor with v0.6.10.
    let alias = baked_notes(
        own,
        &changes,
        "0.6.11-nightly.7",
        Some("0.6.10-nightly.126"),
    )
    .unwrap();
    assert_eq!(alias.commits, Some(7));
    assert_eq!(alias.contributors.len(), 1);

    // Clamping when installed version predates bundled base: ZERO split-brain between notes and credits.
    let clamped = baked_notes(own, &changes, "0.6.11-nightly.7", Some("0.5.0")).unwrap();
    assert!(clamped.complete);
    assert_eq!(clamped.commits, Some(1239));
    assert_eq!(
        clamped.compare.as_deref(),
        Some("https://github.com/nodelike/sikemux/compare/v0.6.3...v0.6.11-nightly.7")
    );
    assert!(clamped
        .notes
        .as_deref()
        .unwrap()
        .contains("Old pre-jump change"));
}

#[test]
fn bundled_history_handles_stable_transitions_and_curated_single_hop() {
    let av = "https://avatars.githubusercontent.com/u/1?v=4";
    let manifest = json!({
        "v": 1,
        "base": "v0.6.8",
        "target": "v0.6.10",
        "creditsComplete": true,
        "people": [{ "login": "nodelike", "name": "nodelike", "avatar": av }],
        "avatars": { av: "data:image/png;base64,AAA1" },
        "releases": [
            { "tag": "v0.6.9", "date": "2026-12-20T00:00:00Z", "stable": true, "commits": 30, "contributors": [[0, 30]] },
            { "tag": "v0.6.10-nightly.10", "date": "2026-12-24T00:00:00Z", "commits": 10, "contributors": [[0, 10]] },
            { "tag": "v0.6.10", "date": "2026-12-27T00:00:00Z", "stable": true, "commits": 15, "contributors": [[0, 15]] }
        ]
    });
    let changes = format!(
        "# Changes since v0.6.8\n\
        \n## v0.6.9 · 30 commits\n\n- Nine feature\n\
        \n## v0.6.10-nightly.10 · 10 commits\n\n- Ten nightly feature\n\
        \n## v0.6.10 · 15 commits\n\n- Ten final polish\n\
        \n<!-- sikemux-release-manifest\n{manifest}\n-->\n"
    );
    let curated = "# Sikemux v0.6.10\n\n## Highlights\n\n- Curated 0.6.10 highlights\n";

    // stable -> stable (1 hop, since = None or since = 0.6.9): uses curated notes, exact 25 commits.
    let single = baked_notes(curated, &changes, "0.6.10", Some("0.6.9")).unwrap();
    assert!(single.complete);
    assert_eq!(single.commits, Some(25));
    assert_eq!(single.notes.as_deref(), Some(curated));
    let own = baked_notes(curated, &changes, "0.6.10", None).unwrap();
    assert_eq!(own.commits, Some(25));
    assert_eq!(
        own.compare.as_deref(),
        Some("https://github.com/nodelike/sikemux/compare/v0.6.9...v0.6.10")
    );

    // stable -> stable (multi-hop 0.6.8 -> 0.6.10): aggregates both 0.6.10 and 0.6.9 newest-first.
    let multi = baked_notes(curated, &changes, "0.6.10", Some("0.6.8")).unwrap();
    assert!(multi.complete);
    assert_eq!(multi.commits, Some(55));
    let body = multi.notes.as_deref().unwrap();
    assert!(body.contains("## v0.6.10"));
    assert!(body.contains("## v0.6.9"));
    assert!(body.contains("Ten nightly feature"));
    assert!(body.contains("Nine feature"));

    // nightly -> stable (0.6.10-nightly.10 -> 0.6.10): only the 15 commits since nightly.10.
    let n2s = baked_notes(curated, &changes, "0.6.10", Some("0.6.10-nightly.10")).unwrap();
    assert!(n2s.complete);
    assert_eq!(n2s.commits, Some(15));
    assert_eq!(
        n2s.notes.as_deref(),
        Some("## New since 0.6.10-nightly.10\n\n- Ten final polish\n")
    );
}

#[tokio::test]
async fn remote_bundled_history_resolves_multi_release_pending_update_without_api_calls() {
    use std::sync::atomic::Ordering;

    let changes = fixture_bundled_history();
    let web_routes = HashMap::from([(
        "/releases/download/v0.6.11-nightly.7/RELEASE_CHANGES.md".to_owned(),
        (200, "text/plain".to_owned(), changes),
    )]);
    let (web, _, web_task) = serve_routes(web_routes).await;
    let (api, api_hits, api_task) = serve_routes(HashMap::new()).await;

    let dir = tempfile::tempdir().unwrap();
    let notes = release_notes_from(
        "0.6.11-nightly.7".into(),
        Some("0.6.5-nightly.128".into()),
        Some(dir.path()),
        &web,
        &api,
    )
    .await
    .expect("single static RELEASE_CHANGES.md resolves multi-release range");

    assert!(notes.complete);
    assert_eq!(notes.commits, Some(1189));
    assert_eq!(notes.contributors.len(), 7);
    assert_eq!(notes.avatars.len(), 7);
    assert_eq!(api_hits.load(Ordering::SeqCst), 0);

    // Subsequent open returns immediately from v2 disk cache with inline avatars preserved.
    let held = held_notes(
        "0.6.11-nightly.7".into(),
        Some("0.6.5-nightly.128".into()),
        Some(dir.path()),
    )
    .unwrap();
    assert!(held.complete);
    assert_eq!(held.avatars.len(), 7);

    web_task.abort();
    api_task.abort();
}

#[tokio::test]
async fn legacy_changes_clamps_credits_to_base_preventing_split_brain() {
    let avatar_node = "https://avatars.githubusercontent.com/u/108696612?v=4";
    let manifest = json!({
        "version": "0.6.11-nightly.7",
        "notes": "# Sikemux v0.6.11-nightly.7\n",
        "pub_date": "2026-12-28T16:00:00Z",
        "credits": {
            "commits": 7,
            "compare": "https://github.com/nodelike/sikemux/compare/v0.6.10...v0.6.11-nightly.7",
            "contributors": [
                { "login": "nodelike", "name": "nodelike", "commits": 7, "avatar": avatar_node }
            ],
            "avatars": { avatar_node: "data:image/png;base64,AAAA" }
        }
    });
    // Legacy RELEASE_CHANGES.md without embedded manifest: starts at v0.6.10.
    let legacy_changes =
        "# Changes since v0.6.10\n\n## v0.6.11-nightly.7 · 7 commits\n\n- Terminal button\n";
    let web_routes = HashMap::from([
        (
            "/releases/download/v0.6.11-nightly.7/latest.json".to_owned(),
            (200, "application/json".to_owned(), manifest.to_string()),
        ),
        (
            "/releases/download/v0.6.11-nightly.7/RELEASE_CHANGES.md".to_owned(),
            (200, "text/plain".to_owned(), legacy_changes.to_owned()),
        ),
    ]);
    let (web, _, web_task) = serve_routes(web_routes).await;
    let (api, api_hits, api_task) = serve_routes(HashMap::new()).await;

    // Requesting older since=0.6.5-nightly.128 against legacy 0.6.10-only changes must clamp
    // BOTH notes and credits/compare to v0.6.10 instead of hitting GitHub for 1189 commits.
    let notes = release_notes_from(
        "0.6.11-nightly.7".into(),
        Some("0.6.5-nightly.128".into()),
        None,
        &web,
        &api,
    )
    .await
    .unwrap();
    assert!(notes.complete);
    assert_eq!(notes.commits, Some(7));
    assert_eq!(
        notes.compare.as_deref(),
        Some("https://github.com/nodelike/sikemux/compare/v0.6.10...v0.6.11-nightly.7")
    );
    assert_eq!(notes.contributors.len(), 1);
    assert_eq!(api_hits.load(std::sync::atomic::Ordering::SeqCst), 0);

    web_task.abort();
    api_task.abort();
}

#[test]
fn ignores_poisoned_legacy_v1_disk_cache() {
    let dir = tempfile::tempdir().unwrap();
    let poisoned = json!({
        "0.6.5-nightly.128...0.6.11-nightly.7": {
            "version": "0.6.11-nightly.7",
            "notes": "## New since 0.6.10\n\n- split brain\n",
            "commits": 1189,
            "compare": "https://github.com/nodelike/sikemux/compare/v0.6.5-nightly.128...v0.6.11-nightly.7",
            "contributors": [],
            "complete": true
        }
    });
    std::fs::write(dir.path().join("release-notes.json"), poisoned.to_string()).unwrap();
    assert!(cached_notes(dir.path(), "0.6.5-nightly.128...0.6.11-nightly.7").is_none());
}

#[tokio::test]
async fn incomplete_bundled_credits_preserves_resolved_range_aliases_and_grouped_notes() {
    let incomplete_changes =
        fixture_bundled_history().replace("\"creditsComplete\":true", "\"creditsComplete\":false");
    let compare_alias = json!({
        "total_commits": 7,
        "commits": [
            {
                "author": {
                    "login": "nodelike",
                    "avatar_url": "https://avatars.githubusercontent.com/u/1?v=4",
                    "type": "User"
                },
                "commit": { "author": { "name": "nodelike" } }
            }
        ]
    });
    let web_routes = HashMap::from([(
        "/releases/download/v0.6.11-nightly.7/RELEASE_CHANGES.md".to_owned(),
        (200, "text/plain".to_owned(), incomplete_changes),
    )]);
    let api_routes = HashMap::from([
        (
            "/compare/v0.6.10-nightly.126...v0.6.11-nightly.7?per_page=100&page=1".to_owned(),
            (
                200,
                "application/json".to_owned(),
                compare_alias.to_string(),
            ),
        ),
        (
            "/compare/v0.6.5-nightly.128...v0.6.11-nightly.7?per_page=100&page=1".to_owned(),
            (403, "application/json".to_owned(), "{}".to_owned()),
        ),
    ]);
    let (web, _, web_task) = serve_routes(web_routes).await;
    let (api, _, api_task) = serve_routes(api_routes).await;

    // Alias match (v0.6.10-nightly.126 -> v0.6.10): must NOT fall back to legacy listed_since
    // and clamp to v0.6.3; must ask GitHub for v0.6.10-nightly.126...v0.6.11-nightly.7.
    let alias = release_notes_from(
        "0.6.11-nightly.7".into(),
        Some("0.6.10-nightly.126".into()),
        None,
        &web,
        &api,
    )
    .await
    .expect("alias fallback preserves effective_from");
    assert!(alias.complete);
    assert_eq!(alias.commits, Some(7));
    assert_eq!(
        alias.compare.as_deref(),
        Some("https://github.com/nodelike/sikemux/compare/v0.6.10-nightly.126...v0.6.11-nightly.7")
    );
    assert_eq!(alias.date.as_deref(), Some("2026-12-28T16:00:00Z"));
    assert_eq!(
        alias.notes.as_deref(),
        Some("## New since 0.6.10-nightly.126\n\n- Terminal button beside the Desk toggle\n")
    );

    // Multi-release jump when GitHub API returns 403: must keep grouped multi-release notes,
    // date, compare link, and commit total from resolve_from_history.
    let multi = release_notes_from(
        "0.6.11-nightly.7".into(),
        Some("0.6.5-nightly.128".into()),
        None,
        &web,
        &api,
    )
    .await
    .expect("partial bundled history degrades cleanly without API");
    assert!(!multi.complete);
    assert_eq!(multi.commits, Some(1189));
    assert_eq!(multi.date.as_deref(), Some("2026-12-28T16:00:00Z"));
    assert_eq!(
        multi.compare.as_deref(),
        Some("https://github.com/nodelike/sikemux/compare/v0.6.5-nightly.128...v0.6.11-nightly.7")
    );
    let body = multi.notes.as_deref().expect("grouped notes preserved");
    assert!(body.contains("## v0.6.11-nightly.7"));
    assert!(body.contains("## v0.6.10"));
    assert!(body.contains("## v0.6.5 (since 0.6.5-nightly.128)"));

    web_task.abort();
    api_task.abort();
}

#[test]
fn parse_bundled_history_enforces_bounds_validation_saturating_sum_and_comment_escaping() {
    let av = |id: usize| format!("https://avatars.githubusercontent.com/u/{id}?v=4");

    // Invalid manifest.base must be rejected before it can reach a compare URL.
    let bad_base = json!({
        "v": 1,
        "base": "v0.6.3/../../evil",
        "target": "v0.6.4",
        "creditsComplete": true,
        "releases": [{ "tag": "v0.6.4", "stable": true, "commits": 1 }]
    });
    let bad_doc = format!(
        "# Changes since v0.6.3\n\n## v0.6.4 · 1 commits\n\n- x\n\n<!-- sikemux-release-manifest\n{bad_base}\n-->\n"
    );
    assert!(parse_bundled_history(&bad_doc).is_none());

    // Oversized inline avatar (> MAX_AVATAR_BYTES), > MAX_INLINE_AVATARS entries, saturating
    // commit sum, empty base, and contributor name containing `-->` (both escaped & raw).
    let mut people = Vec::new();
    let mut avatars = serde_json::Map::new();
    let mut contribs = Vec::new();
    for i in 0..30 {
        let url = av(i + 1);
        people.push(json!({
            "login": format!("user{i}"),
            "name": if i == 0 { "Alice --> Bob".to_owned() } else { format!("User {i}") },
            "avatar": url,
        }));
        let payload = if i == 1 {
            format!("data:image/png;base64,{}", "A".repeat(MAX_AVATAR_BYTES + 1))
        } else {
            "data:image/png;base64,AAAA".to_owned()
        };
        avatars.insert(url, json!(payload));
        contribs.push(json!([i, 1]));
    }
    let manifest = json!({
        "v": 1,
        "base": "",
        "target": "v0.6.4",
        "creditsComplete": true,
        "people": people,
        "avatars": avatars,
        "releases": [
            { "tag": "v0.6.3", "stable": true, "commits": u32::MAX, "contributors": contribs },
            { "tag": "v0.6.4", "stable": true, "commits": 10, "contributors": [[0, 10]] }
        ]
    });
    let escaped_json = manifest.to_string().replace("-->", "--\\u003e");
    let escaped_doc = format!(
        "# Changes since start\n\n## v0.6.3 · 1 commits\n\n- a\n\n## v0.6.4 · 10 commits\n\n- b\n\n<!-- sikemux-release-manifest\n{escaped_json}\n-->\n"
    );
    let parsed = parse_bundled_history(&escaped_doc).expect("valid escaped manifest");
    assert_eq!(parsed.people[0].name, "Alice --> Bob");
    assert_eq!(parsed.avatars.len(), MAX_INLINE_AVATARS);
    assert!(!parsed.avatars.contains_key(&av(2)));

    // Raw unescaped `-->` inside JSON still parses via rsplit_once.
    let raw_doc = format!(
        "# Changes since start\n\n## v0.6.3 · 1 commits\n\n- a\n\n## v0.6.4 · 10 commits\n\n- b\n\n<!-- sikemux-release-manifest\n{manifest}\n-->\n"
    );
    let parsed_raw = parse_bundled_history(&raw_doc).expect("valid raw --> via rsplit_once");
    assert_eq!(parsed_raw.people[0].name, "Alice --> Bob");

    // Saturating total_commits (u32::MAX + 10 == u32::MAX) with empty base yields compare = None.
    let resolved = resolve_from_history(&parsed, None, "0.6.4", Some("0.5.0")).unwrap();
    assert_eq!(resolved.commits, Some(u32::MAX));
    assert_eq!(resolved.compare, None);

    // bundled_credits enforces the same per-avatar byte cap and count cap.
    let credits_manifest = json!({
        "credits": {
            "commits": 30,
            "compare": "https://github.com/nodelike/sikemux/compare/v0.6.3...v0.6.4",
            "contributors": (0..30).map(|i| json!({
                "login": format!("user{i}"),
                "name": format!("User {i}"),
                "commits": 1,
                "avatar": av(i + 1)
            })).collect::<Vec<_>>(),
            "avatars": avatars
        }
    });
    let credits = bundled_credits(&credits_manifest).expect("bounded credits");
    assert_eq!(credits.avatars.len(), MAX_INLINE_AVATARS);
    assert!(!credits.avatars.contains_key(&av(2)));
}

#[tokio::test]
async fn changes_of_rejects_oversized_remote_response() {
    let huge = "x".repeat(MAX_CHANGES_BYTES + 1);
    let web_routes = HashMap::from([(
        "/releases/download/v9.9.9/RELEASE_CHANGES.md".to_owned(),
        (200, "text/plain".to_owned(), huge),
    )]);
    let (web, _, web_task) = serve_routes(web_routes).await;
    let err = changes_of(&web, "v9.9.9").await.unwrap_err();
    assert!(err.contains("limit") || err.contains("fetched"));
    web_task.abort();
}

#[test]
fn max_version_is_commutative_across_semver_and_invalid_inputs() {
    let cases = [
        ("0.6.5-nightly.128", "0.6.11-nightly.7", "0.6.11-nightly.7"),
        ("0.6.10", "0.6.10-nightly.126", "0.6.10"),
        ("0.6.10", "not-semver", "0.6.10"),
        ("0.6.10", "", "0.6.10"),
        ("alpha", "beta", "beta"),
        ("alpha", "", "alpha"),
        ("", "", ""),
    ];
    for (a, b, expected) in cases {
        assert_eq!(max_version(a, b), expected, "max_version({a:?}, {b:?})");
        assert_eq!(max_version(b, a), expected, "max_version({b:?}, {a:?})");
    }
}
