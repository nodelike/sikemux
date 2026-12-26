use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use sikemux_fold::{ChatEvent, ChatEventKind};
use sikemux_remote::server::cloud_state::client::mock::MockCloudStateServer;
use sikemux_remote::server::cloud_state::{
    chat_archive_object_id, enroll_first_host, unlock_with_recovery_key, CloudStateTier,
    HostDeviceKey, MemorySecretStore, ScopeKeyManager, SecretStore,
};
use tempfile::TempDir;

use super::{
    capture_brain, is_forbidden_cloud_path, ArchiveSyncOutcome, BrainSyncOutcome,
    CloudStateSyncEngine, DeltaSyncOutcome, RecordKind, Redactor, Scope, SearchIndex, SyncPolicy,
    SEARCH_INDEX_FILE,
};

fn device_key(seed: u8) -> HostDeviceKey {
    let secret = iroh::SecretKey::from_bytes(&[seed; 32]);
    HostDeviceKey::from_iroh(&secret)
}

fn seed_memory_sqlite(data_dir: &Path, include_sensitive: bool) {
    let conn = Connection::open(data_dir.join("memory.sqlite3")).expect("open memory.sqlite3");
    conn.execute_batch(
        "CREATE TABLE stores (key TEXT PRIMARY KEY, meta TEXT NOT NULL);
         CREATE TABLE entries (
            key TEXT NOT NULL,
            kind TEXT NOT NULL,
            id INTEGER NOT NULL,
            nth INTEGER NOT NULL,
            pos INTEGER NOT NULL,
            body TEXT NOT NULL,
            entry_subtype TEXT,
            source_refs_json TEXT,
            topics_json TEXT,
            review_after TEXT,
            deleted_at_ms INTEGER,
            updated_at_ms INTEGER,
            PRIMARY KEY (key, kind, id, nth)
         );
         CREATE TABLE memory_edges (
            edge_id TEXT PRIMARY KEY,
            store_key TEXT NOT NULL,
            org_id TEXT,
            from_kind TEXT NOT NULL,
            from_id INTEGER NOT NULL,
            to_kind TEXT NOT NULL,
            to_id INTEGER NOT NULL,
            relation TEXT NOT NULL,
            valid_at INTEGER NOT NULL,
            invalid_at INTEGER,
            reason TEXT,
            created_by TEXT NOT NULL
         );
         CREATE TABLE sources (
            source_id TEXT PRIMARY KEY,
            store_key TEXT NOT NULL,
            org_id TEXT,
            kind TEXT NOT NULL,
            title TEXT NOT NULL,
            author TEXT,
            canonical_url TEXT,
            published_at INTEGER,
            ingested_at INTEGER NOT NULL,
            content_sha256 TEXT NOT NULL,
            trust_class TEXT NOT NULL DEFAULT 'primary',
            raw_text_zstd BLOB NOT NULL,
            raw_chars INTEGER NOT NULL,
            raw_bytes INTEGER NOT NULL,
            metadata_json TEXT NOT NULL DEFAULT '{}',
            topics_json TEXT NOT NULL DEFAULT '[]',
            distill_status TEXT NOT NULL DEFAULT 'distilled',
            last_mined_at INTEGER,
            archived_at INTEGER,
            deleted_at_ms INTEGER
         );
         CREATE TABLE source_chunks (
            chunk_id TEXT PRIMARY KEY,
            source_id TEXT NOT NULL,
            store_key TEXT NOT NULL,
            org_id TEXT,
            chunk_index INTEGER NOT NULL,
            char_start INTEGER NOT NULL,
            char_end INTEGER NOT NULL,
            anchor_label TEXT,
            context_header TEXT NOT NULL,
            body TEXT NOT NULL
         );",
    )
    .expect("create memory schema");

    conn.execute(
        "INSERT INTO stores (key, meta) VALUES (?1, ?2), (?3, ?4)",
        params![
            "global",
            r#"{"next_id":10}"#,
            "project:atlas",
            r#"{"next_id":20}"#
        ],
    )
    .expect("insert stores");

    conn.execute(
        "INSERT INTO entries (key, kind, id, nth, pos, body, entry_subtype, topics_json, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            "global",
            "rule",
            1,
            0,
            0,
            json!({"id": 1, "text": "Never upload VaultKey to cloud state", "pinned": true}).to_string(),
            Option::<String>::None,
            "[\"security\"]",
            1_735_000_000_000i64,
        ],
    )
    .expect("insert rule");

    conn.execute(
        "INSERT INTO entries (key, kind, id, nth, pos, body, entry_subtype, topics_json, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            "project:atlas",
            "decision",
            2,
            0,
            0,
            json!({"id": 2, "text": "Use AAD-bound chunked AssetSeal envelopes for cloud state"}).to_string(),
            Option::<String>::None,
            "[\"architecture\"]",
            1_735_000_100_000i64,
        ],
    )
    .expect("insert decision");

    conn.execute(
        "INSERT INTO entries (key, kind, id, nth, pos, body, entry_subtype, source_refs_json, topics_json, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            "project:atlas",
            "topic_card",
            3,
            0,
            0,
            json!({
                "id": 3,
                "cardId": "card-e2ee-wave2",
                "title": "Living Research: Zero-Knowledge Sync Engine",
                "text": "Hosts hydrate Tier-1 Brain immediately and pull Tier-2 folded archives on demand."
            })
            .to_string(),
            Some("living_topic_card"),
            r#"[{"sourceId":"src-rfc-9180"}]"#,
            "[\"research\",\"crypto\"]",
            1_735_000_200_000i64,
        ],
    )
    .expect("insert topic_card");

    if include_sensitive {
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                "global",
                "note",
                4,
                0,
                0,
                json!({"id": 4, "text": "Private personal tax note", "sensitive": true})
                    .to_string(),
                1_735_000_300_000i64,
            ],
        )
        .expect("insert sensitive entry");
    }

    let raw_source = b"Primary RFC 9180 HPKE and XChaCha20-Poly1305 specification notes.";
    let raw_zst = zstd::stream::encode_all(raw_source.as_slice(), 3).expect("zstd source");
    conn.execute(
        "INSERT INTO sources (
            source_id, store_key, kind, title, canonical_url, ingested_at,
            content_sha256, trust_class, raw_text_zstd, raw_chars, raw_bytes
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            "src-rfc-9180",
            "project:atlas",
            "paper",
            "RFC 9180 HPKE Spec",
            "https://datatracker.ietf.org/doc/html/rfc9180",
            1_735_000_050_000i64,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "primary",
            raw_zst,
            raw_source.len() as i64,
            raw_source.len() as i64,
        ],
    )
    .expect("insert source");

    conn.execute(
        "INSERT INTO source_chunks (
            chunk_id, source_id, store_key, chunk_index, char_start, char_end,
            anchor_label, context_header, body
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            "chk-1",
            "src-rfc-9180",
            "project:atlas",
            0,
            0,
            raw_source.len() as i64,
            Some("Section 5"),
            "RFC 9180 > Key Schedule",
            "Primary RFC 9180 HPKE and XChaCha20-Poly1305 specification notes.",
        ],
    )
    .expect("insert source_chunk");

    conn.execute(
        "INSERT INTO memory_edges (
            edge_id, store_key, from_kind, from_id, to_kind, to_id,
            relation, valid_at, reason, created_by
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            "edge-1",
            "project:atlas",
            "topic_card",
            3i64,
            "decision",
            2i64,
            "supports",
            1_735_000_200_000i64,
            Some("Grounded in primary HPKE spec"),
            "@Chief",
        ],
    )
    .expect("insert memory_edge");
}

fn seed_sessions_and_pages(data_dir: &Path) {
    let sessions = Connection::open(data_dir.join("sessions.sqlite3")).expect("sessions db");
    sessions
        .execute_batch(
            "CREATE TABLE sessions (
                agent TEXT NOT NULL,
                id TEXT NOT NULL,
                title TEXT,
                cwd TEXT,
                modified_ns INTEGER NOT NULL,
                PRIMARY KEY (agent, id)
            );",
        )
        .expect("sessions schema");
    sessions
        .execute(
            "INSERT INTO sessions (agent, id, title, cwd, modified_ns)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                "antigravity",
                "chat-42",
                "Cloud State Wave 2 Architecture",
                "/proj/atlas",
                1_735_000_500_000_000_000i64,
            ],
        )
        .expect("insert session");

    let pages = Connection::open(data_dir.join("pages.sqlite3")).expect("pages db");
    pages
        .execute_batch(
            "CREATE TABLE pages (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                project TEXT NOT NULL,
                at INTEGER NOT NULL,
                name TEXT NOT NULL
            );",
        )
        .expect("pages schema");
    pages
        .execute(
            "INSERT INTO pages (id, title, project, at, name)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                "page-spec-01",
                "Wave 2 Sync Protocol Spec",
                "atlas",
                1_735_000_600_000i64,
                "wave2-spec.md",
            ],
        )
        .expect("insert page");
}

fn seed_boards_and_workspace(data_dir: &Path) {
    let boards_dir = data_dir.join("boards");
    std::fs::create_dir_all(&boards_dir).expect("create boards dir");
    std::fs::write(
        boards_dir.join("work.json"),
        serde_json::to_vec_pretty(&json!({
            "tasks": [
                {"id": 3758, "title": "board-task-alpha: Cloud State Wave 2", "status": "open"}
            ]
        }))
        .unwrap(),
    )
    .expect("write board");
    std::fs::write(
        data_dir.join("chat-goals.json"),
        serde_json::to_vec_pretty(&json!({"chat-42": {"goal": "Ship Wave 2 E2EE sync"}})).unwrap(),
    )
    .expect("write chat-goals");
    std::fs::write(
        data_dir.join("workspace.json"),
        serde_json::to_vec_pretty(&json!({"spaces": [{"id": "space:eng", "name": "Engineering"}]}))
            .unwrap(),
    )
    .expect("write workspace");
}

fn write_chat_log(path: &Path, user_png: &[u8], screenshot_png: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).expect("create chat-history");
    let mut file = std::fs::File::create(path).expect("create chat log");

    let events = vec![
        ChatEvent {
            kind: ChatEventKind::Prompt,
            payload: json!({
                "person": true,
                "at": 1_735_000_700_000i64,
                "text": "hello from host A: please inspect zenith-sync-protocol and patch lib.rs"
            }),
        },
        // Non-localOnly user-attached image blob
        ChatEvent {
            kind: ChatEventKind::SessionUpdate,
            payload: json!({
                "update": {
                    "sessionUpdate": "user_message_chunk",
                    "content": {
                        "type": "image",
                        "mimeType": "image/png",
                        "data": STANDARD.encode(user_png)
                    }
                }
            }),
        },
        // Streamed agent chunks containing a leaked GitHub token + Vault literal
        ChatEvent {
            kind: ChatEventKind::SessionUpdate,
            payload: json!({
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {
                        "type": "text",
                        "text": "Patching file now. Leak check: ghp_abcdefghijklmnopqrstuvwxyz0123456789 "
                    }
                }
            }),
        },
        ChatEvent {
            kind: ChatEventKind::SessionUpdate,
            payload: json!({
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {
                        "type": "text",
                        "text": "and super-secret-prod-password-999 done."
                    }
                }
            }),
        },
        // Tool call with a diff block (Wave 1C compacts oldText/newText -> unifiedDiff)
        ChatEvent {
            kind: ChatEventKind::SessionUpdate,
            payload: json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-edit-1",
                    "title": "Edit src/lib.rs",
                    "kind": "edit",
                    "name": "edit_file",
                    "content": [{
                        "type": "diff",
                        "path": "src/lib.rs",
                        "oldText": "fn greet() {\n    println!(\"old line\");\n}\n",
                        "newText": "fn greet() {\n    println!(\"reconstructed line\");\n}\n"
                    }]
                }
            }),
        },
        // Browser screenshot tool call (Wave 1C marks image localOnly: true)
        ChatEvent {
            kind: ChatEventKind::SessionUpdate,
            payload: json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-shot-1",
                    "title": "Take browser screenshot",
                    "kind": "other",
                    "name": "browser_screenshot"
                }
            }),
        },
        ChatEvent {
            kind: ChatEventKind::SessionUpdate,
            payload: json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call-shot-1",
                    "status": "completed",
                    "content": [{
                        "type": "content",
                        "content": {
                            "type": "image",
                            "mimeType": "image/png",
                            "data": STANDARD.encode(screenshot_png)
                        }
                    }]
                }
            }),
        },
    ];

    for event in events {
        let line = serde_json::to_vec(&event).unwrap();
        file.write_all(&line).unwrap();
        file.write_all(b"\n").unwrap();
    }
}

#[tokio::test]
async fn two_host_brain_archive_deltas_compaction_unified_diff_redaction_and_crypto_shred() {
    let server = MockCloudStateServer::new();
    let api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_alice"));

    let host_a_dir = TempDir::new().unwrap();
    let host_b_dir = TempDir::new().unwrap();
    let host_a_secrets = MemorySecretStore::new();
    let host_b_secrets = MemorySecretStore::new();

    // 1. Host A enrolls Keybag (Recovery Kit + Passphrase).
    let enrolled = enroll_first_host(
        api.as_ref(),
        &host_a_secrets,
        "cloud",
        "usr_alice",
        &device_key(0x11),
        Some("orbit-amber-cedar-42"),
    )
    .await
    .expect("host A enroll");
    let recovery_kit = enrolled.recovery_key.text();
    let scope_id = enrolled.session.personal_scope_id();

    // 2. Seed durable Brain state + chat log on Host A.
    seed_memory_sqlite(host_a_dir.path(), false);
    seed_sessions_and_pages(host_a_dir.path());
    seed_boards_and_workspace(host_a_dir.path());

    let user_png = b"\x89PNG\r\n\x1a\nUSER-ATTACHED-IMAGE-BYTES-123456";
    let screenshot_png = b"\x89PNG\r\n\x1a\nEPHEMERAL-BROWSER-SCREENSHOT-999";
    let chat_log = host_a_dir.path().join("chat-history/chat-42.jsonl");
    write_chat_log(&chat_log, user_png, screenshot_png);

    let policy = SyncPolicy {
        redaction_override: Some(true),
        vault_literals: vec!["super-secret-prod-password-999".to_owned()],
        ..SyncPolicy::default()
    };
    let engine_a = CloudStateSyncEngine::new(
        api.clone(),
        ScopeKeyManager::new(enrolled.session.clone()),
        host_a_dir.path().to_path_buf(),
        policy.clone(),
    );

    // 3. Host A syncs Tier-1 Brain (and skips when unchanged).
    let brain_res = engine_a.sync_brain(&scope_id).await.expect("sync brain");
    match brain_res {
        BrainSyncOutcome::Uploaded {
            manifest_records, ..
        } => {
            assert!(
                manifest_records >= 4,
                "expected sessions+pages+memory+prompt in manifest"
            );
        }
        other => panic!("expected Uploaded, got {other:?}"),
    }
    assert!(matches!(
        engine_a
            .sync_brain(&scope_id)
            .await
            .expect("second sync brain"),
        BrainSyncOutcome::SkippedUnchanged { .. }
    ));

    // 4. Host A appends hot turn delta seq=1, compacts full archive (pruning seq=1), then
    //    appends a post-compaction hot turn delta seq=2.
    let delta1_event = ChatEvent {
        kind: ChatEventKind::SessionUpdate,
        payload: json!({
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Hot delta 1 before compaction" }
            }
        }),
    };
    let d1 = engine_a
        .append_chat_turn_delta(&scope_id, "chat-42", 1, &[delta1_event])
        .await
        .expect("append delta 1");
    assert!(matches!(d1, DeltaSyncOutcome::Appended { seq: 1, .. }));

    let compacted = engine_a
        .sync_chat_archive(&scope_id, "chat-42", &chat_log, 1)
        .await
        .expect("compact archive");
    match compacted {
        ArchiveSyncOutcome::Uploaded {
            media_uploaded,
            local_only_skipped,
            compacted_up_to_seq,
            deltas_pruned,
            ..
        } => {
            assert_eq!(media_uploaded, 1, "user-attached PNG must upload");
            assert_eq!(
                local_only_skipped, 1,
                "browser screenshot must stay localOnly"
            );
            assert_eq!(compacted_up_to_seq, 1);
            assert_eq!(deltas_pruned, 1);
        }
        other => panic!("expected Uploaded, got {other:?}"),
    }

    let delta2_event = ChatEvent {
        kind: ChatEventKind::SessionUpdate,
        payload: json!({
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Post-compaction hot delta 2 survived!" }
            }
        }),
    };
    let d2 = engine_a
        .append_chat_turn_delta(&scope_id, "chat-42", 2, &[delta2_event])
        .await
        .expect("append delta 2");
    assert!(matches!(d2, DeltaSyncOutcome::Appended { seq: 2, .. }));

    // 5. Zero-knowledge check: server raw R2 blobs must contain zero plaintext or secrets.
    let forbidden_plaintexts: &[&[u8]] = &[
        b"Living Research",
        b"super-secret-prod-password-999",
        b"ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        b"zenith-sync-protocol",
        b"reconstructed line",
        b"board-task-alpha",
        b"EPHEMERAL-BROWSER-SCREENSHOT",
        b"USER-ATTACHED-IMAGE-BYTES",
    ];
    let raw_blobs = server.raw_blobs();
    assert!(!raw_blobs.is_empty());
    for (r2_key, bytes) in &raw_blobs {
        for needle in forbidden_plaintexts {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == *needle),
                "server blob {r2_key} leaked plaintext {:?}",
                String::from_utf8_lossy(needle)
            );
        }
    }

    // 6. Fresh-reinstall Host B unlocks via Recovery Kit & hydrates Tier-1 Brain automatically.
    let recovered = unlock_with_recovery_key(
        api.as_ref(),
        &host_b_secrets,
        "cloud",
        "usr_alice",
        &recovery_kit,
        Some(&device_key(0x22)),
    )
    .await
    .expect("host B unlock");
    assert_eq!(recovered.ark_fingerprint, enrolled.session.ark_fingerprint);

    let engine_b = CloudStateSyncEngine::new(
        api.clone(),
        ScopeKeyManager::new(recovered),
        host_b_dir.path().to_path_buf(),
        policy,
    );
    let report = engine_b
        .hydrate_fresh_host(&scope_id)
        .await
        .expect("hydrate host B")
        .expect("brain present");
    assert_eq!(report.memory_stores, 2);
    assert_eq!(report.memory_entries, 3);
    assert_eq!(report.research_topic_cards, 1);
    assert_eq!(report.sources, 1);
    assert_eq!(report.source_chunks, 1);
    assert_eq!(report.memory_edges, 1);
    assert_eq!(report.boards, 1);
    assert_eq!(report.sessions, 1);
    assert_eq!(report.pages, 1);
    assert!(report.manifest_records >= 4);

    // Verify hydrated memory.sqlite3 FTS5 + topic_card + sources work immediately on Host B.
    let mem_b = Connection::open(host_b_dir.path().join("memory.sqlite3")).unwrap();
    let topic_count: i64 = mem_b
        .query_row(
            "SELECT count(*) FROM entries WHERE kind = 'topic_card'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(topic_count, 1);
    let fts_hits: i64 = mem_b
        .query_row(
            "SELECT count(*) FROM entries_fts WHERE entries_fts MATCH 'AssetSeal'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fts_hits, 1);

    // Verify hydrated E2EE SearchIndex (`cloud-search.sqlite3`) finds historical prompt & artifact!
    let search_b = SearchIndex::open(&host_b_dir.path().join(SEARCH_INDEX_FILE)).unwrap();
    let prompt_hits = search_b.search("zenith", 10).unwrap();
    assert!(
        prompt_hits.iter().any(|h| h.kind == RecordKind::Prompt),
        "expected Prompt hit in hydrated cloud-search.sqlite3, got {prompt_hits:?}"
    );
    let page_hits = search_b.search("Protocol Spec", 10).unwrap();
    assert!(
        page_hits.iter().any(|h| h.kind == RecordKind::Artifact),
        "expected Artifact hit in hydrated cloud-search.sqlite3, got {page_hits:?}"
    );

    // 7. On-demand Tier-2 chat restore on Host B: unifiedDiff -> oldText/newText, redaction,
    //    re-attached non-localOnly PNG, localOnly marker, uncompacted delta seq=2, local cache.
    let restored = engine_b
        .restore_chat_on_demand(&scope_id, "chat-42", true)
        .await
        .expect("restore chat")
        .expect("archive present");
    assert_eq!(restored.uncompacted_deltas_applied, 1);
    assert_eq!(restored.local_only_blobs.len(), 1);

    let full_dump = serde_json::to_string(&restored.events).unwrap();
    assert!(!full_dump.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
    assert!(!full_dump.contains("super-secret-prod-password-999"));
    assert!(full_dump.contains("<redacted>"));
    assert!(full_dump.contains("Post-compaction hot delta 2 survived!"));

    // Check reconstructed diff block explicitly has unifiedDiff + oldText + newText.
    let mut found_diff = false;
    let mut found_user_png = false;
    for event in &restored.events {
        if let Some(content) = event.payload.pointer("/update/content") {
            let blocks: Vec<&Value> = match content {
                Value::Array(items) => items.iter().collect(),
                single => vec![single],
            };
            for block in blocks {
                if block.get("type").and_then(Value::as_str) == Some("diff") {
                    found_diff = true;
                    assert!(block.get("unifiedDiff").and_then(Value::as_str).is_some());
                    let old_text = block
                        .get("oldText")
                        .and_then(Value::as_str)
                        .expect("reconstructed oldText");
                    let new_text = block
                        .get("newText")
                        .and_then(Value::as_str)
                        .expect("reconstructed newText");
                    assert!(old_text.contains("old line"));
                    assert!(new_text.contains("reconstructed line"));
                }
                let inner = block.get("content").unwrap_or(block);
                if inner.get("mimeType").and_then(Value::as_str) == Some("image/png")
                    && inner.get("localOnly") != Some(&Value::Bool(true))
                {
                    let data = inner
                        .get("data")
                        .and_then(Value::as_str)
                        .expect("re-attached user PNG data");
                    assert_eq!(STANDARD.decode(data).unwrap(), user_png);
                    found_user_png = true;
                }
            }
        }
    }
    assert!(
        found_diff,
        "expected diff block with reconstructed oldText/newText"
    );
    assert!(found_user_png, "expected re-attached user PNG blob");
    assert!(host_b_dir
        .path()
        .join("chat-history/chat-42.jsonl.zst")
        .is_file());

    // 8. Instant crypto-shredding DELETE.
    let del = engine_a
        .delete_chat_archive(&scope_id, "chat-42")
        .await
        .expect("delete chat archive");
    assert!(del.shredded);
    let obj_id = chat_archive_object_id(&scope_id, "chat-42");
    assert!(server
        .raw_object_meta(&obj_id)
        .and_then(|m| m.wrapped_dek)
        .is_none());
    assert!(engine_b
        .restore_chat_on_demand(&scope_id, "chat-42", false)
        .await
        .expect("restore after delete")
        .is_none());
}

#[tokio::test]
async fn vault_key_and_forbidden_files_never_leave_local_host() {
    let server = MockCloudStateServer::new();
    let api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_alice"));
    let host_a = TempDir::new().unwrap();
    let host_b = TempDir::new().unwrap();
    let secrets_a = MemorySecretStore::new();
    let secrets_b = MemorySecretStore::new();

    // Keychain boundary check: VaultKey services must always be rejected.
    assert!(secrets_a.read("sikemux-vault-key", "default").is_err());
    assert!(secrets_a
        .write("sikemux-vault-pq", "default", "secret")
        .is_err());

    // Path filter boundary checks.
    for forbidden in [
        "vault.json",
        "vault-kept.json",
        "vaultkey.bin",
        ".git/config",
        "target/debug/sikemux",
        "node_modules/pkg/index.js",
        "pty-logs/session-1.pty",
        "terminals/raw.pty.log",
        "boards/vault-secrets.json",
    ] {
        assert!(
            is_forbidden_cloud_path(Path::new(forbidden)),
            "expected forbidden: {forbidden}"
        );
    }
    assert!(!is_forbidden_cloud_path(Path::new("boards/work.json")));
    assert!(!is_forbidden_cloud_path(Path::new("memory.sqlite3")));

    // Write forbidden files + one valid board into Host A.
    std::fs::write(
        host_a.path().join("vault.json"),
        b"TOP_SECRET_VAULT_KEY_MATERIAL",
    )
    .unwrap();
    std::fs::write(host_a.path().join("vault-kept.json"), b"VAULT_KEPT_SECRET").unwrap();
    std::fs::create_dir_all(host_a.path().join(".git")).unwrap();
    std::fs::write(
        host_a.path().join(".git/config"),
        b"[core]\nrepositoryformatversion = 0",
    )
    .unwrap();
    std::fs::create_dir_all(host_a.path().join("target/debug")).unwrap();
    std::fs::write(host_a.path().join("target/debug/bin"), b"ELF").unwrap();
    std::fs::create_dir_all(host_a.path().join("node_modules/foo")).unwrap();
    std::fs::write(
        host_a.path().join("node_modules/foo/index.js"),
        b"module.exports=1",
    )
    .unwrap();
    std::fs::create_dir_all(host_a.path().join("pty-logs")).unwrap();
    let pty_path = host_a.path().join("pty-logs/raw.pty");
    std::fs::write(&pty_path, b"RAW_UNREDACTED_PTY_OUTPUT").unwrap();
    std::fs::create_dir_all(host_a.path().join("boards")).unwrap();
    std::fs::write(
        host_a.path().join("boards/vault-secrets.json"),
        b"{\"secret\":\"NEVER_UPLOAD\"}",
    )
    .unwrap();
    std::fs::write(
        host_a.path().join("boards/work.json"),
        b"{\"tasks\":[{\"id\":1,\"title\":\"safe\"}]}",
    )
    .unwrap();

    // Direct capture check: forbidden files never appear in BrainSnapshot.
    let snap = capture_brain(
        host_a.path(),
        "personal:usr_alice",
        Scope::Personal,
        &Redactor::new(Scope::Personal, None, Vec::new()),
    )
    .expect("capture brain");
    assert!(snap.boards.contains_key("work.json"));
    assert!(!snap.boards.contains_key("vault-secrets.json"));
    let snap_json = serde_json::to_string(&snap).unwrap();
    assert!(!snap_json.contains("TOP_SECRET_VAULT_KEY_MATERIAL"));
    assert!(!snap_json.contains("VAULT_KEPT_SECRET"));
    assert!(!snap_json.contains("RAW_UNREDACTED_PTY_OUTPUT"));
    assert!(!snap_json.contains("NEVER_UPLOAD"));

    // End-to-end sync + hydrate confirms Host B only receives `boards/work.json` and archiving a
    // `.pty` file is explicitly rejected.
    let enrolled = enroll_first_host(
        api.as_ref(),
        &secrets_a,
        "cloud",
        "usr_alice",
        &device_key(0x31),
        None,
    )
    .await
    .unwrap();
    let scope_id = enrolled.session.personal_scope_id();
    let engine_a = CloudStateSyncEngine::new(
        api.clone(),
        ScopeKeyManager::new(enrolled.session),
        host_a.path().to_path_buf(),
        SyncPolicy::default(),
    );
    engine_a.sync_brain(&scope_id).await.unwrap();
    assert!(engine_a
        .sync_chat_archive(&scope_id, "pty-test", &pty_path, 0)
        .await
        .is_err());

    let recovered = unlock_with_recovery_key(
        api.as_ref(),
        &secrets_b,
        "cloud",
        "usr_alice",
        &enrolled.recovery_key.text(),
        None,
    )
    .await
    .unwrap();
    let engine_b = CloudStateSyncEngine::new(
        api,
        ScopeKeyManager::new(recovered),
        host_b.path().to_path_buf(),
        SyncPolicy::default(),
    );
    engine_b.hydrate_fresh_host(&scope_id).await.unwrap();
    assert!(host_b.path().join("boards/work.json").is_file());
    assert!(!host_b.path().join("vault.json").exists());
    assert!(!host_b.path().join("boards/vault-secrets.json").exists());
    assert!(!host_b.path().join("pty-logs").exists());
}

#[tokio::test]
async fn local_only_transcripts_blocks_archive_and_deltas_while_syncing_brain() {
    let server = MockCloudStateServer::new();
    let api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_alice"));
    let host_a = TempDir::new().unwrap();
    let secrets = MemorySecretStore::new();

    let enrolled = enroll_first_host(
        api.as_ref(),
        &secrets,
        "cloud",
        "usr_alice",
        &device_key(0x41),
        None,
    )
    .await
    .unwrap();
    let scope_id = enrolled.session.personal_scope_id();
    seed_boards_and_workspace(host_a.path());
    let chat_log = host_a.path().join("chat-history/chat-private.jsonl");
    write_chat_log(&chat_log, b"png", b"shot");

    let engine = CloudStateSyncEngine::new(
        api.clone(),
        ScopeKeyManager::new(enrolled.session),
        host_a.path().to_path_buf(),
        SyncPolicy {
            local_only_transcripts: true,
            ..SyncPolicy::default()
        },
    );

    assert!(matches!(
        engine.sync_brain(&scope_id).await.unwrap(),
        BrainSyncOutcome::Uploaded { .. }
    ));
    assert_eq!(
        engine
            .append_chat_turn_delta(&scope_id, "chat-private", 1, &[])
            .await
            .unwrap(),
        DeltaSyncOutcome::SkippedLocalOnly
    );
    assert_eq!(
        engine
            .sync_chat_archive(&scope_id, "chat-private", &chat_log, 0)
            .await
            .unwrap(),
        ArchiveSyncOutcome::SkippedLocalOnly
    );

    let archives = api
        .list_objects(&scope_id, Some(CloudStateTier::Archive))
        .await
        .unwrap();
    assert!(archives.objects.is_empty());
    let media = api
        .list_objects(&scope_id, Some(CloudStateTier::Media))
        .await
        .unwrap();
    assert!(media.objects.is_empty());
}

#[tokio::test]
async fn shared_org_scope_sync_filters_sensitive_entries_and_rotates_on_revoke() {
    let server = MockCloudStateServer::new();
    let alice_api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_alice"));
    let bob_api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_bob"));

    let alice_dir = TempDir::new().unwrap();
    let bob_dir = TempDir::new().unwrap();
    let alice_secrets = MemorySecretStore::new();
    let bob_secrets = MemorySecretStore::new();

    let alice_enrolled = enroll_first_host(
        alice_api.as_ref(),
        &alice_secrets,
        "cloud",
        "usr_alice",
        &device_key(0x51),
        None,
    )
    .await
    .unwrap();
    let bob_enrolled = enroll_first_host(
        bob_api.as_ref(),
        &bob_secrets,
        "cloud",
        "usr_bob",
        &device_key(0x52),
        None,
    )
    .await
    .unwrap();

    // Alice initializes shared scope `org:acme` (Rule #134 generic org scope) with Alice + Bob.
    server.record_scope_kt_bind("org:acme", "usr_alice", "usr_alice");
    server.record_scope_kt_bind("org:acme", "usr_bob", "usr_alice");
    let mut alice_scopes = ScopeKeyManager::new(alice_enrolled.session);
    alice_scopes
        .create_initial_shared_epoch(
            alice_api.as_ref(),
            "org:acme",
            &["usr_alice".to_owned(), "usr_bob".to_owned()],
            None,
        )
        .await
        .expect("create org:acme epoch 1");

    seed_memory_sqlite(alice_dir.path(), true);
    let alice_engine = CloudStateSyncEngine::new(
        alice_api.clone(),
        alice_scopes,
        alice_dir.path().to_path_buf(),
        SyncPolicy::default(),
    );
    let synced = alice_engine
        .sync_brain("org:acme")
        .await
        .expect("alice sync org brain");
    assert!(matches!(
        synced,
        BrainSyncOutcome::Uploaded { epoch: 1, .. }
    ));

    // Bob hydrates `org:acme` Brain: gets decisions + topic card, NEVER gets Alice's sensitive note!
    let bob_engine = CloudStateSyncEngine::new(
        bob_api.clone(),
        ScopeKeyManager::new(bob_enrolled.session),
        bob_dir.path().to_path_buf(),
        SyncPolicy::default(),
    );
    let report = bob_engine
        .hydrate_fresh_host("org:acme")
        .await
        .expect("bob hydrate org")
        .expect("org brain exists");
    assert_eq!(
        report.memory_entries, 3,
        "sensitive personal entry must be excluded from shared org scope"
    );

    // Alice revokes Bob (`rotate_required = true`), adds a new board, and syncs `org:acme`:
    // active_write_key automatically rotates `org:acme` to epoch 2!
    alice_api
        .revoke_scope_member(
            "org:acme",
            &sikemux_remote::server::cloud_state::ScopeMemberRevoke {
                member_user_id: "usr_bob".to_owned(),
                reason: Some("left team".to_owned()),
            },
        )
        .await
        .expect("revoke bob");
    seed_boards_and_workspace(alice_dir.path());
    let rotated = alice_engine
        .sync_brain("org:acme")
        .await
        .expect("alice sync triggers epoch 2 rotation");
    assert!(matches!(
        rotated,
        BrainSyncOutcome::Uploaded { epoch: 2, .. }
    ));

    // Bob cannot decrypt epoch 2 Brain after revocation.
    assert!(bob_engine.hydrate_fresh_host("org:acme").await.is_err());
}
