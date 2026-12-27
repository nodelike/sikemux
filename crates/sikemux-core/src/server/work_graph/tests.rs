use super::*;
use rusqlite::Connection;
use serde_json::Value;

const FORBIDDEN_KEYS: &[&str] = &[
    "prompt",
    "prompts",
    "body",
    "text",
    "message",
    "messages",
    "transcript",
    "code",
    "diff",
    "content",
    "email",
    "file_path",
    "filepath",
    "url",
    "query",
    "title",
    "summary",
    "secret",
    "token",
    "password",
];

fn assert_no_forbidden_keys(value: &Value, path: &str) {
    match value {
        Value::Object(map) => {
            for (key, val) in map {
                let lower = key.to_ascii_lowercase();
                assert!(
                    !FORBIDDEN_KEYS.contains(&lower.as_str()),
                    "forbidden prompt/body/PII key `{key}` found at {path}"
                );
                assert_no_forbidden_keys(val, &format!("{path}.{key}"));
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                assert_no_forbidden_keys(item, &format!("{path}[{idx}]"));
            }
        }
        _ => {}
    }
}

#[test]
fn work_graph_schema_and_events_contain_zero_prompt_body_or_pii_fields() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = WorkGraphStore::open(dir.path()).expect("open store");

    // Attempt to smuggle URL paths/queries, emails, file paths, and prose into string fields.
    let dirty_event = WorkGraphEvent {
        event_id: Uuid::now_v7().to_string(),
        ts_ms: 1_750_000_000_000,
        edge_kind: EdgeKind::BrowserTakeover,
        friction_signal: Some(FrictionSignal::BrowserTakeover),
        actor_kind: ActorKind::Human,
        actor_hash: Some("alice@company.com".to_owned()),
        work_id: Some(42),
        harness: Some("/Users/alice/secret prompt with spaces".to_owned()),
        group_hash: Some("Engineering Secret Team".to_owned()),
        objects: vec![
            WorkGraphObjectRef {
                kind: ObjectKind::BrowserTab,
                id_hash: stable_hash_short("tab", "tab-1"),
            },
            WorkGraphObjectRef {
                kind: ObjectKind::Draft,
                id_hash: "not-a-hex-hash-with-secret-body".to_owned(),
            },
        ],
        metrics: WorkGraphMetrics {
            dwell_ms: Some(12_345),
            takeover_reason: Some(TakeoverReason::AuthOrLogin),
            from_model: Some("claude-sonnet-4-6".to_owned()),
            to_model: Some("secret?token=abc123&user=alice@example.com".to_owned()),
            ..WorkGraphMetrics::default()
        },
        host_domain: Some(
            "https://alice:hunter2@Console.Cloud.Google.com:8443/billing/secret?api_key=sk-12345#frag"
                .to_owned(),
        ),
        org_hash: Some("org-secret-name".to_owned()),
    };

    let clean = dirty_event.sanitized();
    let serialized = serde_json::to_value(&clean).expect("serialize event");
    assert_no_forbidden_keys(&serialized, "event");

    // Host-only extraction must strip userinfo, port, path, query, fragment.
    assert_eq!(
        clean.host_domain.as_deref(),
        Some("console.cloud.google.com")
    );
    // Unsafe / non-hash / prose / PII values must be stripped to None.
    assert_eq!(clean.actor_hash, None);
    assert_eq!(clean.harness, None);
    assert_eq!(clean.group_hash, None);
    assert_eq!(clean.org_hash, None);
    assert_eq!(clean.objects.len(), 1);
    assert_eq!(
        clean.metrics.from_model.as_deref(),
        Some("claude-sonnet-4-6")
    );
    assert_eq!(clean.metrics.to_model, None);

    store.insert_event(&dirty_event).expect("insert sanitized");

    // Inspect SQLite schema & raw stored row directly to prove zero prompt/body/PII columns or values exist.
    let conn = Connection::open(WorkGraphStore::db_path(dir.path())).expect("open sqlite");
    let mut pragma = conn
        .prepare("PRAGMA table_info(work_graph_events)")
        .expect("pragma");
    let columns: Vec<String> = pragma
        .query_map([], |row| row.get::<_, String>(1))
        .expect("query columns")
        .map(|r| r.expect("col"))
        .collect();
    for col in &columns {
        let lower = col.to_ascii_lowercase();
        assert!(
            !FORBIDDEN_KEYS.contains(&lower.as_str()),
            "forbidden column `{col}` in work_graph_events"
        );
    }

    let raw_row: String = conn
        .query_row(
            "SELECT COALESCE(actor_hash,'') || '|' || COALESCE(harness,'') || '|' || \
             COALESCE(group_hash,'') || '|' || objects_json || '|' || metrics_json || '|' || \
             COALESCE(host_domain,'') || '|' || COALESCE(org_hash,'') \
             FROM work_graph_events LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("read row");
    for leaked in [
        "alice@company.com",
        "hunter2",
        "billing/secret",
        "sk-12345",
        "frag",
        "secret prompt",
        "Engineering Secret Team",
        "org-secret-name",
    ] {
        assert!(
            !raw_row.contains(leaked),
            "leaked sensitive substring `{leaked}` in persisted row: {raw_row}"
        );
    }
    assert!(raw_row.contains("console.cloud.google.com"));
}

#[test]
fn extract_host_only_strips_paths_queries_userinfo_and_rejects_garbage() {
    assert_eq!(
        extract_host_only("https://user:pass@GitHub.COM:443/org/repo/pull/1?token=xyz#top"),
        Some("github.com".to_owned())
    );
    assert_eq!(
        extract_host_only("app.linear.app/nodelike/issue/ENG-1"),
        Some("app.linear.app".to_owned())
    );
    assert_eq!(extract_host_only("/local/path/to/file.rs"), None);
    assert_eq!(extract_host_only("not a url at all"), None);
    assert_eq!(extract_host_only(""), None);
}

#[test]
fn local_sqlite_sink_writes_async_prunes_bounded_and_computes_digest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sink = LocalSqliteWorkGraphSink::open_with_limits(dir.path(), 7, 100);
    let now = epoch_ms();

    let events = vec![
        WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now - 10_000,
            edge_kind: EdgeKind::WorkReopened,
            friction_signal: Some(FrictionSignal::WorkReopened),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: Some(1),
            harness: Some("claude".to_owned()),
            group_hash: None,
            objects: vec![],
            metrics: WorkGraphMetrics::default(),
            host_domain: None,
            org_hash: None,
        },
        WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now - 9_000,
            edge_kind: EdgeKind::CheckOverride,
            friction_signal: Some(FrictionSignal::CheckOverride),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: Some(1),
            harness: Some("codex".to_owned()),
            group_hash: None,
            objects: vec![],
            metrics: WorkGraphMetrics::default(),
            host_domain: None,
            org_hash: None,
        },
        WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now - 8_000,
            edge_kind: EdgeKind::AskAnswered,
            friction_signal: Some(FrictionSignal::AskLowScrutiny),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: Some(2),
            harness: Some("claude".to_owned()),
            group_hash: None,
            objects: vec![],
            metrics: WorkGraphMetrics {
                waited_ms: Some(800),
                low_scrutiny: Some(true),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: None,
        },
        WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now - 7_000,
            edge_kind: EdgeKind::AskAnswered,
            friction_signal: None,
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: Some(2),
            harness: Some("claude".to_owned()),
            group_hash: None,
            objects: vec![],
            metrics: WorkGraphMetrics {
                waited_ms: Some(4_200),
                low_scrutiny: Some(false),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: None,
        },
        WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now - 6_000,
            edge_kind: EdgeKind::BrowserTakeover,
            friction_signal: Some(FrictionSignal::BrowserTakeover),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: Some(3),
            harness: Some("antigravity".to_owned()),
            group_hash: None,
            objects: vec![],
            metrics: WorkGraphMetrics {
                dwell_ms: Some(15_000),
                takeover_reason: Some(TakeoverReason::CaptchaOr2fa),
                ..WorkGraphMetrics::default()
            },
            host_domain: Some("https://play.google.com/console/u/0/secret".to_owned()),
            org_hash: None,
        },
        WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now - 5_000,
            edge_kind: EdgeKind::ExecutorSwitched,
            friction_signal: Some(FrictionSignal::ExecutorSwitched),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: None,
            harness: Some("claude".to_owned()),
            group_hash: None,
            objects: vec![],
            metrics: WorkGraphMetrics {
                switch_kind: Some(ExecutorSwitchKind::Model),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: None,
        },
        WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now - 4_000,
            edge_kind: EdgeKind::BatonHop,
            friction_signal: Some(FrictionSignal::BatonHop),
            actor_kind: ActorKind::Agent,
            actor_hash: None,
            work_id: Some(1),
            harness: Some("claude".to_owned()),
            group_hash: None,
            objects: vec![],
            metrics: WorkGraphMetrics {
                baton_hop_kind: Some(BatonHopKind::ReturnedForRework),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: None,
        },
        WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now - 3_000,
            edge_kind: EdgeKind::WorkToChatBounce,
            friction_signal: Some(FrictionSignal::WorkToChatBounce),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: Some(4),
            harness: Some("claude".to_owned()),
            group_hash: None,
            objects: vec![],
            metrics: WorkGraphMetrics {
                dwell_ms: Some(6_500),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: None,
        },
        WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now - 2_000,
            edge_kind: EdgeKind::DraftAbandoned,
            friction_signal: Some(FrictionSignal::DraftAbandoned),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: None,
            harness: None,
            group_hash: None,
            objects: vec![],
            metrics: WorkGraphMetrics {
                dwell_ms: Some(9_000),
                draft_kind: Some(DraftKind::Chat),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: None,
        },
    ];

    for ev in &events {
        sink.emit(ev).expect("emit");
    }
    sink.flush();

    let digest = digest_for_data_dir(dir.path(), 7).expect("digest");
    assert_eq!(digest.total_events, 9);
    assert_eq!(digest.work_reopened, 1);
    assert_eq!(digest.check_overrides, 1);
    assert_eq!(digest.ask_total, 2);
    assert_eq!(digest.ask_low_scrutiny, 1);
    assert_eq!(digest.ask_median_dwell_ms, Some(2_500));
    assert_eq!(digest.ask_avg_dwell_ms, Some(2_500));
    assert_eq!(digest.browser_takeovers, 1);
    assert_eq!(digest.browser_takeover_avg_dwell_ms, Some(15_000));
    assert_eq!(
        digest.browser_takeover_domains,
        vec![NamedCount {
            name: "play.google.com".to_owned(),
            count: 1
        }]
    );
    assert_eq!(
        digest.browser_takeover_reasons,
        vec![NamedCount {
            name: "captcha_or_2fa".to_owned(),
            count: 1
        }]
    );
    assert_eq!(digest.executor_switches, 1);
    assert_eq!(digest.baton_hops, 1);
    assert_eq!(
        digest.baton_hops_by_kind,
        vec![NamedCount {
            name: "returned_for_rework".to_owned(),
            count: 1
        }]
    );
    assert_eq!(digest.work_to_chat_bounces, 1);
    assert_eq!(digest.drafts_abandoned, 1);

    // Verify bounded retention prunes by max_events cap and TTL.
    let store = WorkGraphStore::open(dir.path()).expect("open store");
    let deleted = store.prune_bounded(now, 7, 5).expect("prune cap");
    assert_eq!(deleted, 4);
    assert_eq!(store.event_count().expect("count"), 5);
}

#[test]
fn evolution_ledger_propose_apply_rollback_preserves_preimage() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = WorkGraphStore::open(dir.path()).expect("open store");
    let preimage = br#"{"rule":"require check before land","threshold":0.95}"#.to_vec();

    let proposed = store
        .propose_evolution(&EvolutionProposal {
            scope_key: "project:alpha".to_owned(),
            org_id: Some("org_nodelike".to_owned()),
            surface: EvolutionSurface::Rule,
            preimage_ref: Some("memory:rule:42".to_owned()),
            preimage_bytes: Some(preimage.clone()),
            rollback_handle_json: Some(r#"{"kind":"rule_restore","id":42}"#.to_owned()),
            metrics_before_json: Some(r#"{"reopen_rate":0.18}"#.to_owned()),
            cooldown_until: Some(1_800_000_000_000),
        })
        .expect("propose");
    assert_eq!(proposed.status, EvolutionStatus::Proposed);
    assert!(proposed.has_preimage_snapshot);
    assert_eq!(
        store
            .read_preimage(&proposed.evolution_id)
            .expect("read preimage"),
        Some(preimage)
    );

    let applied = store
        .apply_evolution(&proposed.evolution_id, Some(r#"{"reopen_rate":0.06}"#))
        .expect("apply");
    assert_eq!(applied.status, EvolutionStatus::Applied);
    assert!(applied.applied_at.is_some());

    let rolled = store
        .rollback_evolution(
            &proposed.evolution_id,
            RollbackReason::MetricRegression,
            Some(r#"{"reopen_rate":0.25}"#),
        )
        .expect("rollback");
    assert_eq!(rolled.status, EvolutionStatus::RolledBack);
    assert_eq!(
        rolled.rollback_reason,
        Some(RollbackReason::MetricRegression)
    );
    assert!(rolled.rolled_back_at.is_some());

    let listed = store.list_evolutions(10).expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].evolution_id, proposed.evolution_id);

    let digest = store.query_digest(7, epoch_ms()).expect("digest");
    assert_eq!(digest.evolution_summary.rolled_back, 1);
}
