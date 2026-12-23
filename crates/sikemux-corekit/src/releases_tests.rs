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
