use super::*;

#[test]
fn only_complete_lines_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    fs::write(&path, "one\ntwo\nthr").unwrap();
    let (text, next) = read_complete_lines(&path, 4).unwrap();
    assert_eq!(text, "two\n");
    assert_eq!(next, 8);
}

#[test]
fn a_resumed_session_is_found_in_its_launch_arguments() {
    let args = |items: &[&str]| {
        items
            .iter()
            .map(|item| item.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        crate::launch::terminal::resumed_session(
            "claude",
            &args(&["--model", "opus", "--resume", "abc"])
        ),
        Some("abc")
    );
    assert_eq!(
        crate::launch::terminal::resumed_session(
            "codex",
            &args(&["resume", "--sandbox", "x", "abc"])
        ),
        Some("abc")
    );
    assert_eq!(
        crate::launch::terminal::resumed_session("pi", &args(&["--session", "s1"])),
        Some("s1")
    );
    assert_eq!(
        crate::launch::terminal::resumed_session("claude", &args(&["--model", "opus"])),
        None
    );
}

#[test]
fn the_summary_buckets_events_on_local_days_and_ranks_by_agent_time() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("a.sqlite3")).unwrap();
    let day = 20_000 * DAY_MS;
    db.execute_batch(&format!(
        "INSERT INTO launches VALUES ({day}, 'claude', '/p/a', 'chat', 0);
             INSERT INTO launches VALUES ({day}, 'codex', '/p/b', 'terminal', 1);
             INSERT INTO turns VALUES ({day}, {}, 'codex', '/p/b');
             INSERT INTO commits VALUES ('s1', {day}, '/p/b', 'codex');
             INSERT INTO commits VALUES ('s2', {day}, '/p/b', NULL);
             INSERT INTO tokens (at_ms, agent, project, input, output, cache_read, cache_write)
                 VALUES ({day}, 'claude', '/p/a', 1, 2, 50, 3);",
        day + 60_000
    ))
    .unwrap();
    let prices = Prices::new(&Default::default(), &HashMap::new());
    let summary = summarize(&db, -60_000, day + DAY_MS, None, None, &prices).unwrap();
    assert_eq!(summary.totals.sessions, 2);
    assert_eq!(summary.totals.resumed, 1);
    assert_eq!(summary.totals.agent_ms, 60_000);
    assert_eq!(summary.totals.commits, 2);
    assert_eq!(summary.totals.agent_commits, 1);
    assert_eq!(summary.days.len(), 1);
    assert_eq!(summary.days[0].day, 19_999);
    assert_eq!(summary.days[0].tokens, 6);
    assert_eq!(summary.agents[0].name, "codex");
    assert_eq!(summary.projects[0].name, "/p/b");
    assert_eq!(summary.projects[0].commits, 2);

    let only_a = summarize(&db, -60_000, day + DAY_MS, Some("/p/a"), None, &prices).unwrap();
    assert_eq!(only_a.totals.sessions, 1);
    assert_eq!(only_a.totals.commits, 0);
    assert_eq!(only_a.days[0].tokens, 6);
    assert_eq!(only_a.days[0].commits, 0);
    assert_eq!(only_a.projects.len(), 1);
}

fn active(days: &[i64]) -> Vec<ActivityDay> {
    days.iter()
        .map(|&day| ActivityDay {
            day,
            sessions: 1,
            ..ActivityDay::default()
        })
        .collect()
}

#[test]
fn days_are_graded_by_the_quartiles_of_active_days() {
    let mut days: Vec<ActivityDay> = [0, 1, 2, 3, 4, 100]
        .into_iter()
        .enumerate()
        .map(|(day, tokens)| ActivityDay {
            day: day as i64,
            tokens,
            ..ActivityDay::default()
        })
        .collect();
    level(
        &mut days,
        |day| day.tokens as f64,
        |levels| &mut levels.tokens,
    );
    let levels: Vec<u8> = days.iter().map(|day| day.levels.tokens).collect();
    assert_eq!(levels[0], 0);
    assert_eq!(levels[1], 1);
    assert_eq!(levels[5], 4);
}

#[test]
fn a_streak_stays_alive_until_today_is_over() {
    let run = streaks(&active(&[90, 91, 92, 98, 99]), 100);
    assert_eq!((run.active_days, run.current, run.longest), (5, 2, 3));
    assert_eq!(streaks(&active(&[97, 98]), 100).current, 0);
}

#[test]
fn migration_strips_sikemux_routing_prefix_from_existing_token_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join(DATABASE);
    let db = open(&db_path).unwrap();
    let day = 20_000 * DAY_MS;
    db.execute_batch(&format!(
        "PRAGMA user_version = 6;
             INSERT INTO tokens (at_ms, agent, project, input, output, cache_read, cache_write, model)
                 VALUES ({day}, 'omp', '/repo', 10, 5, 0, 0, 'sikemux-local-3425/workbuddy/hy4flash-free'),
                        ({day}, 'omp', '/repo', 20, 10, 0, 0, 'workbuddy/hy4flash-free'),
                        ({day}, 'omp', '/repo', 30, 15, 0, 0, 'anthropic/claude-sonnet-4');"
    ))
    .unwrap();
    drop(db);

    let log = ActivityLog::new(Some(dir.path()));
    let days = log.reported_days(20_000, 20_001);
    assert_eq!(days.len(), 1);
    let rows: Vec<(&str, i64, i64)> = days[0]
        .tokens
        .iter()
        .map(|entry| (entry.model.as_str(), entry.input, entry.output))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("anthropic/claude-sonnet-4", 30, 15),
            ("workbuddy/hy4flash-free", 30, 15),
        ]
    );
}

#[test]
fn codex_resume_keeps_and_seeds_transcript_model_before_next_turn_context() {
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollout-codex.jsonl");
    let turn_context =
        r#"{"type":"turn_context","payload":{"model":"gpt-5.4","service_tier":"priority"}}"#;
    let token_count = |total: u64, input: u64, output: u64| {
        format!(
            r#"{{"type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"total_tokens":{total}}},"last_token_usage":{{"input_tokens":{input},"cached_input_tokens":0,"output_tokens":{output}}}}}}}}}"#
        )
    };
    let mut file = fs::File::create(&path).unwrap();
    writeln!(file, "{turn_context}").unwrap();
    writeln!(file, "{}", token_count(100, 80, 20)).unwrap();
    file.flush().unwrap();

    let log = ActivityLog::new(Some(dir.path()));
    let place = Place {
        agent: "codex".into(),
        cwd: "/repo".into(),
        transcript: Some(Transcript {
            kind: AgentKind::Codex,
            session: "s-codex".into(),
            path: path.clone(),
        }),
        chat: "chat-1".into(),
        account: String::new(),
    };
    let day = 20_000 * DAY_MS;
    log.record_new_tokens(&place, "/repo", day);

    // Resume on a transcript whose tail lacks turn_context must keep the stored model/speed.
    let empty_path = dir.path().join("rollout-empty.jsonl");
    fs::write(&empty_path, "{\"type\":\"session_meta\"}\n").unwrap();
    let resumed_empty = Place {
        agent: "codex".into(),
        cwd: "/repo".into(),
        transcript: Some(Transcript {
            kind: AgentKind::Codex,
            session: "s-codex".into(),
            path: empty_path,
        }),
        chat: "chat-1".into(),
        account: String::new(),
    };
    log.record_launched(&resumed_empty, "chat", true, day + 1);
    let kept: (String, String) = log
        .with_database(|db| {
            db.query_row(
                "SELECT model, speed FROM transcripts WHERE session = 'codex:s-codex'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .unwrap();
    assert_eq!(kept, ("gpt-5.4".into(), "fast".into()));

    // Resuming an untracked Codex transcript seeds model/speed from prior turn_context
    // so a token_count emitted before the next turn_context does not log model = "".
    let resumed = Place {
        agent: "codex".into(),
        cwd: "/repo".into(),
        transcript: Some(Transcript {
            kind: AgentKind::Codex,
            session: "s-resumed".into(),
            path: path.clone(),
        }),
        chat: "chat-2".into(),
        account: String::new(),
    };
    log.record_launched(&resumed, "chat", true, day + 2);
    let mut append = fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(append, "{}", token_count(250, 120, 30)).unwrap();
    append.flush().unwrap();
    log.record_new_tokens(&resumed, "/repo", day + 3);

    let days = log.reported_days(20_000, 20_001);
    assert_eq!(days.len(), 1);
    assert_eq!(days[0].tokens.len(), 1);
    assert_eq!(days[0].tokens[0].agent, "codex");
    assert_eq!(days[0].tokens[0].model, "gpt-5.4");
    assert_eq!(days[0].tokens[0].speed, "fast");
    assert_eq!(days[0].tokens[0].input, 200);
    assert_eq!(days[0].tokens[0].output, 50);

    // A tracked Codex row already at a non-zero offset with blank model also heals on read.
    let offset = fs::metadata(&path).unwrap().len() as i64;
    log.with_database(|db| {
        db.execute(
            "UPDATE transcripts SET offset = ?1, model = '', speed = 'standard' WHERE session = 'codex:s-resumed'",
            params![offset],
        )
    });
    writeln!(append, "{}", token_count(300, 40, 10)).unwrap();
    append.flush().unwrap();
    log.record_new_tokens(&resumed, "/repo", day + 4);

    let days = log.reported_days(20_000, 20_001);
    assert_eq!(days[0].tokens.len(), 1);
    assert_eq!(days[0].tokens[0].model, "gpt-5.4");
    assert_eq!(days[0].tokens[0].speed, "fast");
    assert_eq!(days[0].tokens[0].input, 240);
    assert_eq!(days[0].tokens[0].output, 60);
}

#[test]
fn activity_queries_use_indexes_and_checkpoint_truncates_wal() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join(DATABASE);
    let db = open(&db_path).unwrap();
    let day = 20_000 * DAY_MS;
    db.execute_batch(&format!(
        "INSERT INTO launches VALUES ({day}, 'claude', '/p/a', 'chat', 0);
             INSERT INTO turns VALUES ({day}, {}, 'claude', '/p/a');
             INSERT INTO commits VALUES ('sha-1', {day}, '/p/a', 'claude');
             INSERT INTO tokens (at_ms, agent, project, input, output, cache_read, cache_write)
                 VALUES ({day}, 'claude', '/p/a', 10, 5, 0, 0);",
        day + 1_000
    ))
    .unwrap();

    let plan_of = |sql: &str, bound: &[&dyn rusqlite::ToSql]| -> Vec<String> {
        let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        stmt.query_map(bound, |row| row.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };

    let tables = [
        ("SELECT at_ms, agent, project, resumed FROM launches", "at_ms"),
        (
            "SELECT started_ms, agent, project, ended_ms - started_ms FROM turns",
            "started_ms",
        ),
        ("SELECT at_ms, agent, project FROM commits", "at_ms"),
        (
            "SELECT at_ms, agent, project, model, speed, input, output, cache_read, cache_write FROM tokens",
            "at_ms",
        ),
    ];
    let project_name = "/p/a";
    for (select, time_col) in tables {
        for (project, since) in [
            (Some(project_name), None),
            (Some(project_name), Some(day)),
            (None, Some(day)),
        ] {
            let sql = format!("{select}{}", filter_clause(project, since, time_col));
            let plan = match (project, since) {
                (Some(project), Some(since)) => plan_of(&sql, &[&project, &since]),
                (Some(project), None) => plan_of(&sql, &[&project]),
                (None, Some(since)) => plan_of(&sql, &[&since]),
                (None, None) => plan_of(&sql, &[]),
            };
            assert!(
                plan.iter()
                    .any(|line| line.contains("USING INDEX")
                        || line.contains("USING COVERING INDEX")),
                "expected index usage for `{sql}`, got {plan:?}"
            );
            assert!(
                !plan.iter().any(|line| line.starts_with("SCAN ")),
                "unexpected full table scan for `{sql}`, got {plan:?}"
            );
        }
    }

    let end_day = day + DAY_MS;
    for sql in [
        "SELECT at_ms, transport, resumed, agent FROM launches WHERE at_ms >= ?1 AND at_ms < ?2",
        "SELECT started_ms, ended_ms, agent FROM turns WHERE started_ms >= ?1 AND started_ms < ?2",
        "SELECT at_ms, agent IS NOT NULL FROM commits WHERE at_ms >= ?1 AND at_ms < ?2",
        "SELECT at_ms, agent, model, speed, input, output, cache_read, cache_write FROM tokens WHERE at_ms >= ?1 AND at_ms < ?2",
    ] {
        let plan = plan_of(sql, &[&day, &end_day]);
        assert!(
            plan.iter()
                .any(|line| line.contains("USING INDEX") || line.contains("USING COVERING INDEX")),
            "expected index usage for `{sql}`, got {plan:?}"
        );
        assert!(
            !plan.iter().any(|line| line.starts_with("SCAN ")),
            "unexpected full table scan for `{sql}`, got {plan:?}"
        );
    }

    let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
    assert!(
        fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0) > 0,
        "expected non-empty WAL after inserts before checkpoint"
    );
    checkpoint_truncate(&db);
    assert_eq!(
        fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0),
        0,
        "expected checkpoint_truncate to shrink WAL to 0 bytes"
    );
}
