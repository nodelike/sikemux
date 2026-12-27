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

#[test]
fn calibration_daily_migration_upserts_and_computes_all_seven_kpis() {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = open(&dir.path().join(DATABASE)).expect("open migrated activity db");

    let day = 20_500i64;
    let mut ag_delta = CalibrationDelta {
        asks_opened: 4,
        asks_withdrawn: 1,
        asks_taste_answered: 4,
        asks_taste_picked_first: 3,
        completed_works: 2,
        work_reopened: 1,
        grader_revisions: 1,
        tool_calls: 20,
        tool_failures: 4,
        tool_retries_after_error: 2,
        guard_blocks: 5,
        guard_false_blocks: 1,
        chief_wakes: 6,
        workers_done: 4,
        ..CalibrationDelta::default()
    };
    // Turn 1 (>10K, 0 cache_read): excluded from cache_eligible_turns.
    ag_delta.add_turn_tokens(1, 20_000, 0, 0, 1_000);
    // Turn 2 (>10K, 90% cache hit): eligible, not a cliff.
    ag_delta.add_turn_tokens(2, 2_000, 18_000, 0, 500);
    // Turn 3 (>100K, 20% cache_read): eligible + cliff + cold rewrite.
    ag_delta.add_turn_tokens(3, 96_000, 24_000, 0, 1_000);
    // Turn 4 (<=10K, 0 cache_read): too small to be eligible.
    ag_delta.add_turn_tokens(4, 5_000, 0, 0, 200);

    calibration::upsert(&db, day, "antigravity", &ag_delta).expect("insert calibration row");
    calibration::upsert(
        &db,
        day,
        "antigravity",
        &CalibrationDelta {
            completed_works: 2,
            ..CalibrationDelta::default()
        },
    )
    .expect("upsert calibration increment");

    let rows = calibration::reported(&db, day, day + 1).expect("read calibration rows");
    let row = rows
        .get(&day)
        .and_then(|map| map.get("antigravity"))
        .expect("antigravity calibration row present");

    assert_eq!(row.completed_works, 4);
    assert_eq!(row.cache_eligible_turns, 2);
    assert_eq!(row.cache_cliff_turns, 1);
    assert_eq!(row.cold_rewrites, 1);
    assert_eq!(row.fresh_input_tokens, 123_000);
    assert_eq!(row.cache_read_tokens, 42_000);
    assert_eq!(row.output_tokens, 2_700);
    assert_eq!(row.chief_wakes, 6);
    assert_eq!(row.workers_done, 4);

    let kpis = row.kpis();
    assert!((kpis.ask_interruption_rate.unwrap() - 1.0).abs() < 1e-9);
    assert!((kpis.ask_rubber_stamp_rate.unwrap() - 0.75).abs() < 1e-9);
    assert!((kpis.ask_withdrawn_rate.unwrap() - 0.25).abs() < 1e-9);
    assert!((kpis.tool_failure_rate.unwrap() - 0.20).abs() < 1e-9);
    assert!((kpis.tool_retry_after_error_rate.unwrap() - 0.50).abs() < 1e-9);
    assert!((kpis.rework_rate.unwrap() - 0.50).abs() < 1e-9);
    assert!((kpis.cache_cliff_rate.unwrap() - 0.50).abs() < 1e-9);
    assert!((kpis.guard_false_block_rate.unwrap() - 0.20).abs() < 1e-9);
    assert!((kpis.chief_wakes_per_worker_done.unwrap() - 1.5).abs() < 1e-9);
    let expected_cache_hit = 42_000.0 / (123_000.0 + 42_000.0);
    assert!((kpis.cache_hit_ratio.unwrap() - expected_cache_hit).abs() < 1e-9);
    let expected_effective = (123_000.0 + 0.1 * 42_000.0 + 5.0 * 2_700.0) / 4.0;
    assert!((kpis.effective_tokens_per_work.unwrap() - expected_effective).abs() < 1e-6);

    let empty_kpis = ReportedCalibration::default().kpis();
    assert_eq!(empty_kpis.ask_interruption_rate, None);
    assert_eq!(empty_kpis.cache_cliff_rate, None);
    assert_eq!(empty_kpis.guard_false_block_rate, None);
    assert_eq!(empty_kpis.chief_wakes_per_worker_done, None);
    assert_eq!(empty_kpis.cache_hit_ratio, None);

    let mut tracker = calibration::ToolCallTracker::default();
    assert!(!tracker.observe("agent-1", "git.commit", false));
    assert!(!tracker.observe("agent-1", "task.list", true));
    assert!(
        tracker.observe("agent-1", "git.commit", true),
        "same tool within 2 calls after error must count as retry"
    );
    assert!(!tracker.observe("agent-1", "browser.click", false));
    assert!(!tracker.observe("agent-1", "task.list", true));
    assert!(!tracker.observe("agent-1", "memory.list", true));
    assert!(
        !tracker.observe("agent-1", "browser.click", true),
        "same tool after >2 intervening calls must not count as immediate retry"
    );

    drop(db);
    let log = ActivityLog::new(Some(dir.path()));
    let reported = log.reported_days(day, day + 1);
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].calibration.get("antigravity"), Some(row));
}

#[test]
fn rotation_triggers_record_and_roll_up_distinctly_from_vendor_compactions() {
    use sikemux_view::chat::RotationReason;

    assert_eq!(
        context::rotation_trigger(RotationReason::Away),
        context::TRIGGER_ROTATION_EXPIRED
    );
    assert_eq!(
        context::rotation_trigger(RotationReason::Full),
        context::TRIGGER_ROTATION_FULL
    );
    assert_eq!(
        context::rotation_trigger(RotationReason::Model),
        context::TRIGGER_ROTATION_MODEL
    );
    assert_eq!(
        context::rotation_trigger(RotationReason::Account),
        context::TRIGGER_ROTATION_ACCOUNT
    );
    assert_eq!(
        context::rotation_trigger(RotationReason::Unknown),
        context::TRIGGER_ROTATION_OTHER
    );

    let dir = tempfile::tempdir().unwrap();
    let log = ActivityLog::new(Some(dir.path()));
    let day = 20_400i64;
    let at = (day * DAY_MS) as u64 + 60_000;

    let entry = |offset_ms: u64, trigger: &str, before: u64, after: u64| Compaction {
        at_ms: at + offset_ms,
        trigger: trigger.to_owned(),
        before,
        after,
        ms: 120,
        cost: None,
    };

    log.record_session_used(
        "chief-1",
        "/repo/a",
        &[],
        &[
            entry(1, "auto", 120_000, 30_000),
            entry(2, "manual", 100_000, 20_000),
            entry(3, "idle", 90_000, 15_000),
            entry(4, context::TRIGGER_ROTATION_EXPIRED, 65_000, 5_000),
            entry(5, context::TRIGGER_ROTATION_EXPIRED, 70_000, 5_000),
            entry(6, context::TRIGGER_ROTATION_FULL, 88_000, 6_000),
            entry(7, context::TRIGGER_ROTATION_MODEL, 50_000, 4_000),
            entry(8, context::TRIGGER_ROTATION_ACCOUNT, 45_000, 4_000),
            entry(9, context::TRIGGER_ROTATION_OTHER, 40_000, 4_000),
        ],
        false,
    );

    let raw_triggers: Vec<String> = log
        .with_database(|db| {
            let mut stmt = db.prepare("SELECT trigger FROM compactions ORDER BY at_ms")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect()
        })
        .unwrap();
    assert_eq!(
        raw_triggers,
        vec![
            "auto",
            "manual",
            "idle",
            "rotation_expired",
            "rotation_expired",
            "rotation_full",
            "rotation_model",
            "rotation_account",
            "rotation_other",
        ]
    );

    let days = log.reported_days(day, day + 1);
    assert_eq!(days.len(), 1);
    assert_eq!(
        days[0].model_use,
        context::ReportedModelUse {
            calls: 0,
            cold_rewrites: 0,
            compacted_by_agent: 1,
            compacted_by_person: 1,
            compacted_idle: 1,
            rotated_expired: 2,
            rotated_full: 1,
            rotated_other: 3,
        }
    );

    let tokens: (i64, i64) = log
        .with_database(|db| {
            db.query_row(
                "SELECT compacted_tokens, rotated_tokens FROM session_days WHERE day = ?1 AND chat = 'chief-1'",
                params![day],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .unwrap();
    assert_eq!(
        tokens,
        (
            (120_000 - 30_000) + (100_000 - 20_000) + (90_000 - 15_000),
            (65_000 - 5_000)
                + (70_000 - 5_000)
                + (88_000 - 6_000)
                + (50_000 - 4_000)
                + (45_000 - 4_000)
                + (40_000 - 4_000),
        )
    );
}

#[test]
fn rotation_migration_upgrades_v10_session_days_without_breaking_existing_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join(DATABASE);
    let db = open(&db_path).unwrap();
    let day = 20_401i64;
    db.execute_batch(&format!(
        "DROP TABLE session_days;
         CREATE TABLE session_days (
             day INTEGER NOT NULL,
             chat TEXT NOT NULL,
             project TEXT NOT NULL,
             calls INTEGER NOT NULL,
             context_median INTEGER NOT NULL,
             context_p90 INTEGER NOT NULL,
             context_max INTEGER NOT NULL,
             cold_rewrites INTEGER NOT NULL,
             cold_tokens INTEGER NOT NULL,
             compacted_by_agent INTEGER NOT NULL,
             compacted_by_person INTEGER NOT NULL,
             compacted_idle INTEGER NOT NULL,
             compacted_tokens INTEGER NOT NULL,
             PRIMARY KEY (day, chat)
         );
         INSERT INTO session_days
             (day, chat, project, calls, context_median, context_p90, context_max,
              cold_rewrites, cold_tokens, compacted_by_agent, compacted_by_person,
              compacted_idle, compacted_tokens)
         VALUES ({day}, 'chief-legacy', '/repo/legacy', 12, 50000, 80000, 95000, 1, 50000, 2, 1, 0, 140000);
         PRAGMA user_version = 10;"
    ))
    .unwrap();
    drop(db);

    let log = ActivityLog::new(Some(dir.path()));
    let at = (day * DAY_MS) as u64 + 10_000;
    log.record_session_used(
        "chief-legacy",
        "/repo/legacy",
        &[],
        &[Compaction {
            at_ms: at,
            trigger: context::TRIGGER_ROTATION_FULL.to_owned(),
            before: 86_000,
            after: 5_000,
            ms: 80,
            cost: None,
        }],
        false,
    );

    let days = log.reported_days(day, day + 1);
    assert_eq!(days.len(), 1);
    assert_eq!(
        days[0].model_use,
        context::ReportedModelUse {
            calls: 12,
            cold_rewrites: 1,
            compacted_by_agent: 2,
            compacted_by_person: 1,
            compacted_idle: 0,
            rotated_expired: 0,
            rotated_full: 1,
            rotated_other: 0,
        }
    );
}

#[test]
fn calibration_v12_migration_upgrades_v11_table_and_is_idempotent_on_rewind() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join(DATABASE);
    let db = open(&db_path).unwrap();
    let day = 20_510i64;
    db.execute_batch(&format!(
        "DROP TABLE harness_calibration_daily;
         CREATE TABLE harness_calibration_daily (
             day INTEGER NOT NULL,
             harness TEXT NOT NULL,
             asks_opened INTEGER NOT NULL DEFAULT 0,
             asks_withdrawn INTEGER NOT NULL DEFAULT 0,
             asks_taste_answered INTEGER NOT NULL DEFAULT 0,
             asks_taste_picked_first INTEGER NOT NULL DEFAULT 0,
             completed_works INTEGER NOT NULL DEFAULT 0,
             work_reopened INTEGER NOT NULL DEFAULT 0,
             grader_revisions INTEGER NOT NULL DEFAULT 0,
             tool_calls INTEGER NOT NULL DEFAULT 0,
             tool_failures INTEGER NOT NULL DEFAULT 0,
             tool_retries_after_error INTEGER NOT NULL DEFAULT 0,
             fresh_input_tokens INTEGER NOT NULL DEFAULT 0,
             cache_read_tokens INTEGER NOT NULL DEFAULT 0,
             output_tokens INTEGER NOT NULL DEFAULT 0,
             cache_eligible_turns INTEGER NOT NULL DEFAULT 0,
             cache_cliff_turns INTEGER NOT NULL DEFAULT 0,
             cold_rewrites INTEGER NOT NULL DEFAULT 0,
             guard_blocks INTEGER NOT NULL DEFAULT 0,
             guard_false_blocks INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (day, harness)
         );
         INSERT INTO harness_calibration_daily
             (day, harness, fresh_input_tokens, cache_read_tokens, completed_works)
         VALUES ({day}, 'claude', 20000, 80000, 3);
         PRAGMA user_version = 11;"
    ))
    .unwrap();
    drop(db);

    // Reopen triggers v12 migration without losing legacy rows.
    let db = open(&db_path).unwrap();
    calibration::upsert(
        &db,
        day,
        "claude",
        &CalibrationDelta {
            chief_wakes: 5,
            workers_done: 2,
            ..CalibrationDelta::default()
        },
    )
    .unwrap();

    // Rewinding user_version and reopening must be idempotent (PRAGMA table_info guard).
    db.execute_batch("PRAGMA user_version = 6;").unwrap();
    drop(db);

    let log = ActivityLog::new(Some(dir.path()));
    let days = log.reported_days(day, day + 1);
    assert_eq!(days.len(), 1);
    let row = days[0]
        .calibration
        .get("claude")
        .expect("upgraded claude calibration row");
    assert_eq!(row.completed_works, 3);
    assert_eq!(row.fresh_input_tokens, 20_000);
    assert_eq!(row.cache_read_tokens, 80_000);
    assert_eq!(row.chief_wakes, 5);
    assert_eq!(row.workers_done, 2);
    let kpis = row.kpis();
    assert!((kpis.chief_wakes_per_worker_done.unwrap() - 2.5).abs() < 1e-9);
    assert!((kpis.cache_hit_ratio.unwrap() - 0.8).abs() < 1e-9);

    // Merging calibration rows sums chief_wakes & workers_done and recomputes ratios.
    let mut merged = row.clone();
    merged.merge(&ReportedCalibration {
        fresh_input_tokens: 10_000,
        cache_read_tokens: 90_000,
        chief_wakes: 1,
        workers_done: 2,
        ..ReportedCalibration::default()
    });
    assert_eq!(merged.chief_wakes, 6);
    assert_eq!(merged.workers_done, 4);
    assert!((merged.kpis().chief_wakes_per_worker_done.unwrap() - 1.5).abs() < 1e-9);
    assert!((merged.kpis().cache_hit_ratio.unwrap() - 0.85).abs() < 1e-9);
}
