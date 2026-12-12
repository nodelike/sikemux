use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use super::*;

fn session(id: &str, title: &str, mtime: u64) -> AgentSession {
    AgentSession {
        id: id.into(),
        title: title.into(),
        mtime,
    }
}

fn listed(project: &str, id: &str, title: &str, at_ms: u64) -> Listed<Found> {
    Listed {
        at_ms,
        key: id.into(),
        item: Found {
            project: project.into(),
            session: session(id, title, at_ms / 1000),
            place: None,
            stamp: None,
        },
    }
}

fn scan<'a>(
    projects: &'a HashSet<String>,
    exclude: &'a HashSet<(String, String)>,
    cursor: Option<&'a RecentCursor>,
    limit: usize,
    query: Option<&'a str>,
) -> PageScan<'a> {
    PageScan {
        agent: "claude",
        projects: Some(projects),
        cursor,
        limit,
        query,
        said: None,
        exclude,
        count: false,
    }
}

fn ids(hits: &[Hit]) -> Vec<&str> {
    hits.iter()
        .map(|hit| hit.found.session.id.as_str())
        .collect()
}

fn many() -> Vec<Listed<Found>> {
    (0..30)
        .map(|index| {
            listed(
                "/a",
                &format!("s{index:02}"),
                &format!("chat {index}"),
                1_000 * (index / 2 + 1),
            )
        })
        .collect()
}

#[test]
fn pages_follow_on_without_gaps_or_repeats_across_equal_times() {
    let projects = HashSet::from(["/a".to_string()]);
    let exclude = HashSet::new();
    let mut seen = Vec::new();
    let mut cursor: Option<RecentCursor> = None;
    loop {
        let page = scan(&projects, &exclude, cursor.as_ref(), 7, None)
            .collect(many(), |found| Some(found.clone()));
        if page.is_empty() {
            break;
        }
        seen.extend(ids(&page).into_iter().map(String::from));
        let last = page.last().unwrap();
        cursor = Some(RecentCursor {
            at_ms: last.at_ms,
            agent: "claude".into(),
            key: last.key.clone(),
        });
    }
    let mut expected: Vec<String> = (0..30).map(|index| format!("s{index:02}")).collect();
    expected.sort_by(|a, b| {
        let at = |id: &str| 1_000 * (id.strip_prefix('s').unwrap().parse::<u64>().unwrap() / 2 + 1);
        at(b).cmp(&at(a)).then_with(|| a.cmp(b))
    });
    assert_eq!(seen, expected);
}

#[test]
fn a_page_stops_opening_entries_once_it_is_full() {
    let projects = HashSet::from(["/a".to_string()]);
    let exclude = HashSet::new();
    let opened = AtomicUsize::new(0);
    let page = scan(&projects, &exclude, None, 5, None).collect(many(), |found| {
        opened.fetch_add(1, AtomicOrdering::Relaxed);
        Some(found.clone())
    });
    assert_eq!(page.len(), 5);
    assert_eq!(opened.load(AtomicOrdering::Relaxed), 5);
}

#[test]
fn other_projects_excluded_sessions_and_non_matches_are_skipped_without_shortening_the_page() {
    let projects = HashSet::from(["/a".to_string()]);
    let exclude = HashSet::from([("claude".to_string(), "s29".to_string())]);
    let mut entries = many();
    entries.push(listed("/b", "elsewhere", "chat 2 elsewhere", 99_000));
    let page = scan(&projects, &exclude, None, 3, Some("chat 2"))
        .collect(entries, |found| Some(found.clone()));
    assert_eq!(ids(&page), vec!["s28", "s26", "s27"]);
}

fn write_at(path: &std::path::Path, text: &str, secs: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
        .unwrap();
}

fn request(
    providers: Vec<RecentProvider>,
    projects: &[&str],
    limit: usize,
    cursor: Option<RecentCursor>,
) -> RecentRequest {
    RecentRequest {
        providers,
        projects: projects.iter().map(|project| project.to_string()).collect(),
        limit,
        cursor,
        query: None,
        exclude: vec![],
        count: false,
    }
}

#[test]
fn claude_and_codex_chats_from_several_projects_page_newest_first() {
    let claude = tempfile::tempdir().unwrap();
    let codex = tempfile::tempdir().unwrap();
    let prompt =
        |text: &str| format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{text}\"}}}}\n");
    write_at(
        &claude.path().join("projects/-a/c1.jsonl"),
        &prompt("claude in a"),
        400,
    );
    write_at(
        &claude.path().join("projects/-b/c2.jsonl"),
        &prompt("claude in b"),
        200,
    );
    write_at(
        &claude.path().join("projects/-c/c3.jsonl"),
        &prompt("claude in c"),
        500,
    );
    let rollout = |id: &str, cwd: &str| {
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{cwd}\"}}}}\n")
    };
    write_at(
        &codex.path().join("sessions/2026/09/30/x1.jsonl"),
        &rollout("x1", "/a"),
        300,
    );
    write_at(
        &codex.path().join("sessions/2026/09/30/x2.jsonl"),
        &rollout("x2", "/c"),
        600,
    );
    write_at(
        &codex.path().join("sessions/2026/09/29/x3.jsonl"),
        &rollout("x3", "/b"),
        100,
    );
    let providers = || {
        vec![
            RecentProvider {
                agent: AgentKind::Claude,
                config_path: claude.path().to_str().map(String::from),
            },
            RecentProvider {
                agent: AgentKind::Codex,
                config_path: codex.path().to_str().map(String::from),
            },
        ]
    };

    let first = recent_page(request(providers(), &["/a", "/b"], 2, None)).unwrap();
    fn listed(page: &RecentPage) -> Vec<(&str, &str, u64)> {
        page.sessions
            .iter()
            .map(|s| (s.agent, s.project.as_str(), s.mtime))
            .collect()
    }
    assert_eq!(
        listed(&first),
        vec![("claude", "/a", 400), ("codex", "/a", 300)]
    );
    let second = recent_page(request(providers(), &["/a", "/b"], 2, first.next)).unwrap();
    assert_eq!(
        listed(&second),
        vec![("claude", "/b", 200), ("codex", "/b", 100)]
    );
    let third = recent_page(request(providers(), &["/a", "/b"], 2, second.next)).unwrap();
    assert!(third.sessions.is_empty() && third.next.is_none());
}

#[test]
fn requests_outside_the_limits_are_refused() {
    let request = |limit| RecentRequest {
        providers: vec![],
        projects: vec![],
        limit,
        cursor: None,
        query: None,
        exclude: vec![],
        count: false,
    };
    assert!(recent_page(request(0)).is_err());
    assert!(recent_page(request(MAX_PAGE + 1)).is_err());
    let empty = recent_page(request(12)).unwrap();
    assert!(empty.sessions.is_empty() && empty.next.is_none());
}
