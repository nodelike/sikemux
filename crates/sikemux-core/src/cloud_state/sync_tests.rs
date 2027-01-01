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
    chat_archive_object_id, enroll_first_host, source_blob_object_id, unlock_with_recovery_key,
    CloudStateTier, HostDeviceKey, MemorySecretStore, ScopeKeyManager, SecretStore,
};
use tempfile::TempDir;

use super::{
    capture_brain, is_forbidden_cloud_path, ArchiveSyncOutcome, BrainSyncOutcome,
    CloudStateSyncEngine, DeltaSyncOutcome, RecordKind, Redactor, Scope, SearchIndex,
    SourceBlobCache, SyncPolicy, SEARCH_INDEX_FILE,
};

fn device_key(seed: u8) -> HostDeviceKey {
    let secret = iroh::SecretKey::from_bytes(&[seed; 32]);
    HostDeviceKey::from_iroh(&secret)
}

fn seed_memory_sqlite(data_dir: &Path, include_sensitive: bool) {
    let conn = Connection::open(data_dir.join("memory.sqlite3")).expect("open memory.sqlite3");
    crate::server::memory::db::create_schema(&conn).expect("create memory schema");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable foreign keys");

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
            "internal_authored",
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
    assert_eq!(report.source_chunks, 0);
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
    assert!(del.r2_deleted);
    assert!(!del.shredded_at.is_empty());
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
    // Seed org:acme entries (3 normal + 1 sensitive) alongside personal global/project:atlas rows
    // to prove BOTH sensitive org entries AND personal rows are strictly excluded from org:acme.
    {
        let conn = Connection::open(alice_dir.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO stores (key, meta) VALUES (?1, ?2)",
            params!["org:acme", r#"{"next_id":10}"#],
        )
        .unwrap();
        for (id, kind, body) in [
            (
                101i64,
                "rule",
                json!({"id": 101, "orgId": "acme", "text": "Shared org security baseline"}),
            ),
            (
                102i64,
                "decision",
                json!({"id": 102, "orgId": "acme", "text": "Use E2EE shared epochs for org scopes"}),
            ),
            (
                103i64,
                "topic_card",
                json!({"id": 103, "orgId": "acme", "title": "Org Architecture"}),
            ),
            (
                104i64,
                "note",
                json!({"id": 104, "orgId": "acme", "text": "Sensitive HR draft", "sensitive": true}),
            ),
        ] {
            conn.execute(
                "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
                 VALUES (?1, ?2, ?3, 0, 0, ?4, 1735000400000)",
                params!["org:acme", kind, id, body.to_string()],
            )
            .unwrap();
        }
    }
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

    // Bob hydrates `org:acme` Brain: gets strictly the 3 non-sensitive org:acme entries
    // (NEVER Alice's sensitive org note and NEVER Alice's personal global/project:atlas rows!).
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
        "sensitive entries and personal rows must be excluded from shared org scope"
    );

    // Alice revokes Bob (`rotate_required = true`), adds a new org:acme decision, and syncs
    // `org:acme`: active_write_key automatically rotates `org:acme` to epoch 2!
    alice_api
        .revoke_scope_member(
            "org:acme",
            &sikemux_remote::server::cloud_state::ScopeMemberRevoke {
                member_user_id: "usr_bob".to_owned(),
            },
        )
        .await
        .expect("revoke bob");
    {
        let conn = Connection::open(alice_dir.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES (?1, 'decision', 105, 0, 0, ?2, 1735000500000)",
            params![
                "org:acme",
                json!({"id": 105, "orgId": "acme", "text": "Post-revocation org decision"})
                    .to_string(),
            ],
        )
        .unwrap();
    }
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

#[tokio::test]
async fn tier2_source_blob_split_random_access_range_and_no_expiry() {
    let server = MockCloudStateServer::new();
    let api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_alice"));
    let host_a_dir = TempDir::new().unwrap();
    let host_b_dir = TempDir::new().unwrap();
    let cache_a = TempDir::new().unwrap();
    let cache_b = TempDir::new().unwrap();
    let secrets_a = MemorySecretStore::new();
    let secrets_b = MemorySecretStore::new();

    // Create a >2.2 MiB deterministic plaintext source (3x 1 MiB AssetSeal chunks).
    let mut big_text = String::with_capacity(2_350_000);
    for idx in 0..47_000usize {
        use std::fmt::Write as _;
        let _ = writeln!(
            big_text,
            "line-{idx:06}: research corpus record payload token-{:08x}",
            idx.wrapping_mul(2654435761)
        );
    }
    let big_bytes = big_text.as_bytes();
    assert!(big_bytes.len() > 2_200_000);
    let content_sha256 = hex::encode(blake3::hash(big_bytes).as_bytes());
    let zstd_blob =
        zstd::stream::encode_all(std::io::Cursor::new(big_bytes), 3).expect("compress big text");

    seed_memory_sqlite(host_a_dir.path(), false);
    {
        let conn = Connection::open(host_a_dir.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT INTO sources (
                source_id, store_key, org_id, kind, title, canonical_url, ingested_at,
                content_sha256, trust_class, raw_text_zstd, raw_chars, raw_bytes,
                metadata_json, topics_json, distill_status
             ) VALUES (?1, ?2, NULL, 'doc', 'Large Research Corpus', 'https://example.test/big',
                       1735000300000, ?3, 'internal_authored', ?4, ?5, ?6, '{}', '[\"sync\"]', 'distilled')",
            params![
                "src-big-corpus",
                "project:atlas",
                &content_sha256,
                &zstd_blob,
                big_text.chars().count() as i64,
                big_bytes.len() as i64,
            ],
        )
        .unwrap();
    }

    // Tier-1 BrainSnapshot must strip raw_text_zstd & source_chunks so it stays tiny.
    let snap = capture_brain(
        host_a_dir.path(),
        "personal:usr_alice",
        Scope::Personal,
        &Redactor::new(Scope::Personal, None, Vec::new()),
    )
    .expect("capture tier-1 brain");
    assert!(snap.memory.source_chunks.is_empty());
    assert!(snap
        .memory
        .sources
        .iter()
        .all(|s| s.raw_text_zstd_b64.is_empty()));
    let snap_bytes = serde_json::to_vec(&snap).unwrap();
    assert!(
        snap_bytes.len() < 32 * 1024,
        "Tier-1 brain snapshot should stay tiny without raw source blobs, got {} bytes",
        snap_bytes.len()
    );

    let enrolled = enroll_first_host(
        api.as_ref(),
        &secrets_a,
        "cloud",
        "usr_alice",
        &device_key(0x61),
        None,
    )
    .await
    .unwrap();
    let scope_id = enrolled.session.personal_scope_id();
    let engine_a = CloudStateSyncEngine::new(
        api.clone(),
        ScopeKeyManager::new(enrolled.session),
        host_a_dir.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_source_blob_cache(SourceBlobCache::new(cache_a.path()));

    engine_a.sync_brain(&scope_id).await.unwrap();
    let synced_blobs = engine_a
        .sync_source_blobs(&scope_id)
        .await
        .expect("sync Tier-2 source blobs");
    assert!(synced_blobs.uploaded >= 1);

    let object_id = source_blob_object_id(&scope_id, &content_sha256);
    assert_eq!(
        server.object_no_expiry(&object_id),
        Some(true),
        "promoted research source blobs must commit with noExpiry: true (ttl_expires_at = null)"
    );

    // Second pass skips already uploaded content-addressed blobs.
    let synced_again = engine_a.sync_source_blobs(&scope_id).await.unwrap();
    assert_eq!(synced_again.uploaded, 0);

    // Fresh Host B hydrates Tier-1 metadata only, then random-access reads a slice in chunk 2.
    let recovered = unlock_with_recovery_key(
        api.as_ref(),
        &secrets_b,
        "cloud",
        "usr_alice",
        &enrolled.recovery_key.text(),
        Some(&device_key(0x62)),
    )
    .await
    .unwrap();
    let engine_b = CloudStateSyncEngine::new(
        api.clone(),
        ScopeKeyManager::new(recovered),
        host_b_dir.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_source_blob_cache(SourceBlobCache::new(cache_b.path()));

    let report = engine_b
        .hydrate_fresh_host(&scope_id)
        .await
        .unwrap()
        .expect("brain present");
    assert_eq!(report.source_chunks, 0);
    assert!(report.sources >= 2);

    let range_start = 2_100_000u64;
    let range_end = 2_100_511u64;
    let slice = engine_b
        .read_source_blob_range(&scope_id, &content_sha256, range_start, range_end)
        .await
        .expect("range read chunk 2")
        .expect("blob present");
    assert_eq!(
        slice.as_slice(),
        &big_bytes[range_start as usize..=range_end as usize]
    );

    let (range_calls, range_bytes) = server.range_download_stats();
    assert_eq!(
        range_calls, 2,
        "expected exactly header probe + single chunk range request"
    );
    assert!(
        range_bytes < 1_500_000,
        "random-access range read downloaded too many bytes ({range_bytes}) for a >2.2 MiB blob"
    );

    // Full fetch populates the local LRU SourceBlobCache.
    let fetched = engine_b
        .fetch_source_blob(&scope_id, &content_sha256)
        .await
        .unwrap()
        .expect("full source blob");
    assert_eq!(fetched.as_slice(), big_bytes);
    let cached = SourceBlobCache::new(cache_b.path())
        .get(&scope_id, &content_sha256)
        .expect("cached locally");
    assert_eq!(cached.as_slice(), big_bytes);
}

#[tokio::test]
async fn pull_then_push_merges_concurrent_topic_cards_and_syncs_dirty_mirror() {
    use crate::server::memory::mirror::{load_or_create_host_salt, scope_dir_in};
    use crate::server::memory::research::{
        load_topic_card_by_id_conn, save_topic_card_conn, SaveCardRequest,
    };

    let server = MockCloudStateServer::new();
    let alice_api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_alice"));
    let bob_api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_bob"));

    let alice_dir = TempDir::new().unwrap();
    let bob_dir = TempDir::new().unwrap();
    let alice_mirror_base = TempDir::new().unwrap();
    let bob_mirror_base = TempDir::new().unwrap();
    let alice_secrets = MemorySecretStore::new();
    let bob_secrets = MemorySecretStore::new();

    let alice_enrolled = enroll_first_host(
        alice_api.as_ref(),
        &alice_secrets,
        "cloud",
        "usr_alice",
        &device_key(0x71),
        None,
    )
    .await
    .unwrap();
    let bob_enrolled = enroll_first_host(
        bob_api.as_ref(),
        &bob_secrets,
        "cloud",
        "usr_bob",
        &device_key(0x72),
        None,
    )
    .await
    .unwrap();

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
        .unwrap();

    // Seed initial shared org TopicCard v1 on Alice.
    seed_memory_sqlite(alice_dir.path(), false);
    let card_id = {
        let mut conn = Connection::open(alice_dir.path().join("memory.sqlite3")).unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts USING fts5(text, about, why, tokenize='porter unicode61');",
        )
        .unwrap();
        let saved = save_topic_card_conn(
            &mut conn,
            &SaveCardRequest {
                store_key: "org:acme".to_owned(),
                org_id: Some("acme".to_owned()),
                topic_key: Some("cloud-e2ee".to_owned()),
                title: Some("Cloud E2EE Split".to_owned()),
                add_claims: vec!["Initial baseline claim".to_owned()],
                triggers: vec!["e2ee".to_owned()],
                created_by: "alice".to_owned(),
                origin_host_id: Some("host-a".to_owned()),
                op_id: Some("op-init".to_owned()),
                ..Default::default()
            },
            10_000,
        )
        .unwrap();
        saved.card.card_id
    };

    let alice_engine = CloudStateSyncEngine::new(
        alice_api.clone(),
        alice_scopes,
        alice_dir.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id("cloud")
    .with_mirror_cache_base(alice_mirror_base.path().to_path_buf());

    let bob_engine = CloudStateSyncEngine::new(
        bob_api.clone(),
        ScopeKeyManager::new(bob_enrolled.session),
        bob_dir.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id("cloud")
    .with_mirror_cache_base(bob_mirror_base.path().to_path_buf());

    // Alice pushes v1, Bob hydrates v1.
    alice_engine.sync_brain("org:acme").await.unwrap();
    bob_engine.hydrate_fresh_host("org:acme").await.unwrap();

    // Concurrent edits: Alice adds claim A; Bob adds claim B independently!
    {
        let mut conn = Connection::open(alice_dir.path().join("memory.sqlite3")).unwrap();
        save_topic_card_conn(
            &mut conn,
            &SaveCardRequest {
                store_key: "org:acme".to_owned(),
                org_id: Some("acme".to_owned()),
                card_id: Some(card_id.clone()),
                topic_key: Some("cloud-e2ee".to_owned()),
                base_version: Some(1),
                add_claims: vec!["Claim from Host A".to_owned()],
                add_constraints: vec!["Zero plaintext in R2".to_owned()],
                created_by: "alice".to_owned(),
                origin_host_id: Some("host-a".to_owned()),
                op_id: Some("op-alice-2".to_owned()),
                ..Default::default()
            },
            11_000,
        )
        .unwrap();
    }
    {
        let mut conn = Connection::open(bob_dir.path().join("memory.sqlite3")).unwrap();
        save_topic_card_conn(
            &mut conn,
            &SaveCardRequest {
                store_key: "org:acme".to_owned(),
                org_id: Some("acme".to_owned()),
                card_id: Some(card_id.clone()),
                topic_key: Some("cloud-e2ee".to_owned()),
                base_version: Some(1),
                add_claims: vec!["Claim from Host B".to_owned()],
                add_constraints: vec!["1 MiB random-access chunks".to_owned()],
                created_by: "bob".to_owned(),
                origin_host_id: Some("host-b".to_owned()),
                op_id: Some("op-bob-2".to_owned()),
                ..Default::default()
            },
            12_000,
        )
        .unwrap();
    }

    // Alice pushes her edit first.
    alice_engine.sync_brain("org:acme").await.unwrap();

    // Bob runs pull-then-push: pulls Alice's v2, deterministically merges both claims, syncs Bob's
    // dirty Markdown mirror, and pushes merged v3.
    let (bob_pull, bob_push, _) = bob_engine
        .pull_then_push_brain("org:acme")
        .await
        .expect("bob pull_then_push");
    match bob_pull {
        super::PullMergeOutcome::Merged {
            dirty_scopes_synced,
            ..
        } => {
            assert!(dirty_scopes_synced >= 1);
        }
        other => panic!("expected Merged on bob pull, got {other:?}"),
    }
    assert!(matches!(bob_push, BrainSyncOutcome::Uploaded { .. }));

    // Verify Bob's SQLite card AND disposable Markdown mirror have BOTH concurrent claims.
    let bob_card = {
        let conn = Connection::open(bob_dir.path().join("memory.sqlite3")).unwrap();
        load_topic_card_by_id_conn(&conn, &card_id, &["org:acme".to_owned()])
            .unwrap()
            .expect("merged card on bob")
    };
    let bob_claim_texts: Vec<&str> = bob_card.claims.iter().map(|c| c.text.as_str()).collect();
    assert!(bob_claim_texts.contains(&"Claim from Host A"));
    assert!(bob_claim_texts.contains(&"Claim from Host B"));
    assert!(bob_card.version >= 3);

    // Check Bob's materialized mirror contains the merged topic file.
    let bob_salt =
        load_or_create_host_salt(&Connection::open(bob_dir.path().join("memory.sqlite3")).unwrap())
            .unwrap();
    let bob_topic_md = std::fs::read_to_string(
        scope_dir_in(bob_mirror_base.path(), &bob_salt, "cloud", "org:acme")
            .join("topics/cloud-e2ee.md"),
    )
    .expect("bob mirror topic markdown");
    assert!(bob_topic_md.contains("Claim from Host A"));
    assert!(bob_topic_md.contains("Claim from Host B"));

    // Alice pulls merged v3 -> converges cleanly; second pull is a no-op (zero ping-pong).
    let alice_pull = alice_engine
        .pull_and_merge_brain("org:acme")
        .await
        .expect("alice pull merged");
    match alice_pull {
        super::PullMergeOutcome::Merged {
            dirty_scopes_synced,
            ..
        } => {
            assert!(dirty_scopes_synced >= 1);
        }
        other => panic!("expected Merged on alice pull, got {other:?}"),
    }

    let alice_card = {
        let conn = Connection::open(alice_dir.path().join("memory.sqlite3")).unwrap();
        load_topic_card_by_id_conn(&conn, &card_id, &["org:acme".to_owned()])
            .unwrap()
            .expect("merged card on alice")
    };
    assert_eq!(alice_card.version, bob_card.version);
    assert_eq!(alice_card.claims.len(), bob_card.claims.len());

    let alice_noop = alice_engine
        .pull_and_merge_brain("org:acme")
        .await
        .expect("alice idempotent second pull");
    assert!(matches!(
        alice_noop,
        super::PullMergeOutcome::UpToDate { .. }
    ));
}

#[tokio::test]
async fn scope_revocation_403_evicts_source_blob_cache_and_mirror() {
    use crate::server::memory::mirror::{
        load_or_create_host_salt, scope_dir_in, sync_dirty_scopes_from_db_in,
    };

    let server = MockCloudStateServer::new();
    let alice_api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_alice"));
    let bob_api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_bob"));

    let alice_dir = TempDir::new().unwrap();
    let bob_dir = TempDir::new().unwrap();
    let bob_mirror_base = TempDir::new().unwrap();
    let bob_cache_dir = TempDir::new().unwrap();
    let alice_secrets = MemorySecretStore::new();
    let bob_secrets = MemorySecretStore::new();

    let alice_enrolled = enroll_first_host(
        alice_api.as_ref(),
        &alice_secrets,
        "cloud",
        "usr_alice",
        &device_key(0x81),
        None,
    )
    .await
    .unwrap();
    let bob_enrolled = enroll_first_host(
        bob_api.as_ref(),
        &bob_secrets,
        "cloud",
        "usr_bob",
        &device_key(0x82),
        None,
    )
    .await
    .unwrap();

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
        .unwrap();

    // Alice uploads an org:acme brain object first so Bob's subsequent pull hits a live org object.
    seed_memory_sqlite(alice_dir.path(), false);
    {
        let conn = Connection::open(alice_dir.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO stores (key, meta) VALUES (?1, ?2)",
            params!["org:acme", r#"{"next_id":2}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES (?1, 'decision', 1, 0, 0, ?2, 1735000400000)",
            params![
                "org:acme",
                json!({"id": 1, "orgId": "acme", "text": "Confidential org rule"}).to_string(),
            ],
        )
        .unwrap();
    }
    let alice_engine = CloudStateSyncEngine::new(
        alice_api.clone(),
        alice_scopes,
        alice_dir.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id("cloud");
    alice_engine
        .sync_brain("org:acme")
        .await
        .expect("alice uploads org:acme brain");

    // Seed Bob's local org:acme mirror & source blob cache.
    seed_memory_sqlite(bob_dir.path(), false);
    let bob_salt = {
        let conn = Connection::open(bob_dir.path().join("memory.sqlite3")).unwrap();
        load_or_create_host_salt(&conn).unwrap()
    };
    sync_dirty_scopes_from_db_in(
        bob_dir.path(),
        bob_mirror_base.path(),
        "cloud",
        &[("org:acme".to_owned(), Some("acme".to_owned()))],
    );
    let bob_scope_mirror = scope_dir_in(bob_mirror_base.path(), &bob_salt, "cloud", "org:acme");
    assert!(bob_scope_mirror.exists());

    let bob_blob_cache = SourceBlobCache::new(bob_cache_dir.path());
    bob_blob_cache
        .put("org:acme", "deadbeef", b"secret org source")
        .unwrap();
    assert!(bob_blob_cache.get("org:acme", "deadbeef").is_some());

    // Alice revokes Bob from org:acme so Bob's next API call receives 403.
    alice_api
        .revoke_scope_member(
            "org:acme",
            &sikemux_remote::server::cloud_state::ScopeMemberRevoke {
                member_user_id: "usr_bob".to_owned(),
            },
        )
        .await
        .unwrap();

    let bob_engine = CloudStateSyncEngine::new(
        bob_api,
        ScopeKeyManager::new(bob_enrolled.session),
        bob_dir.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id("cloud")
    .with_mirror_cache_base(bob_mirror_base.path().to_path_buf())
    .with_source_blob_cache(bob_blob_cache.clone());

    assert!(bob_engine.pull_and_merge_brain("org:acme").await.is_err());
    assert!(
        !bob_scope_mirror.exists(),
        "403 revocation must atomically wipe the scope mirror"
    );
    assert!(
        bob_blob_cache.get("org:acme", "deadbeef").is_none(),
        "403 revocation must evict cached Tier-2 source blobs for the scope"
    );
}

#[tokio::test]
async fn p0_1_cas_expected_version_and_409_fetch_merge_retry_preserves_concurrent_hosts() {
    let server = MockCloudStateServer::new();
    let api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_cas"));

    let host_a = TempDir::new().unwrap();
    let host_b = TempDir::new().unwrap();
    let host_c = TempDir::new().unwrap();
    let secrets_a = MemorySecretStore::new();

    let enrolled_a = enroll_first_host(
        api.as_ref(),
        &secrets_a,
        "cloud",
        "usr_cas",
        &device_key(0x91),
        None,
    )
    .await
    .unwrap();

    let scope_id = "personal:usr_cas".to_owned();
    seed_memory_sqlite(host_a.path(), false);

    let engine_a = CloudStateSyncEngine::new(
        api.clone(),
        ScopeKeyManager::new(enrolled_a.session.clone()),
        host_a.path().to_path_buf(),
        SyncPolicy::default(),
    );
    let engine_b = CloudStateSyncEngine::new(
        api.clone(),
        ScopeKeyManager::new(enrolled_a.session.clone()),
        host_b.path().to_path_buf(),
        SyncPolicy::default(),
    );
    let engine_c = CloudStateSyncEngine::new(
        api.clone(),
        ScopeKeyManager::new(enrolled_a.session),
        host_c.path().to_path_buf(),
        SyncPolicy::default(),
    );

    // 1. Host A uploads v1 with expectedVersion = 0.
    match engine_a.sync_brain(&scope_id).await.expect("host A v1") {
        BrainSyncOutcome::Uploaded {
            version,
            cas_retries,
            ..
        } => {
            assert_eq!(version, 1);
            assert_eq!(cas_retries, 0);
        }
        other => panic!("expected Uploaded v1, got {other:?}"),
    }

    // 2. Host B hydrates v1 (records object version = 1), adds a concurrent rule, uploads v2.
    engine_b
        .hydrate_fresh_host(&scope_id)
        .await
        .expect("host B hydrate v1")
        .expect("v1 exists");
    {
        let conn = Connection::open(host_b.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES ('personal', 'rule', 50, 0, 50, ?1, 1735000500000)",
            params![json!({
                "id": 50,
                "syncId": "sync-host-b",
                "text": "Host B concurrent CAS rule",
                "learned": { "at": 1735000500000i64 }
            })
            .to_string()],
        )
        .unwrap();
    }
    match engine_b.sync_brain(&scope_id).await.expect("host B v2") {
        BrainSyncOutcome::Uploaded {
            version,
            cas_retries,
            ..
        } => {
            assert_eq!(version, 2);
            assert_eq!(cas_retries, 0);
        }
        other => panic!("expected Uploaded v2, got {other:?}"),
    }

    // 3. Host A (still believing remote is v1) adds its own concurrent rule and syncs.
    {
        let conn = Connection::open(host_a.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES ('personal', 'rule', 50, 0, 50, ?1, 1735000600000)",
            params![json!({
                "id": 50,
                "syncId": "sync-host-a",
                "text": "Host A concurrent CAS rule",
                "learned": { "at": 1735000600000i64 }
            })
            .to_string()],
        )
        .unwrap();
    }
    match engine_a
        .sync_brain(&scope_id)
        .await
        .expect("host A resolves 409 conflict")
    {
        BrainSyncOutcome::Uploaded {
            version,
            cas_retries,
            merged_report,
            ..
        } => {
            assert_eq!(version, 3);
            assert_eq!(cas_retries, 1);
            assert!(merged_report.is_some());
        }
        other => panic!("expected Uploaded v3 after CAS retry, got {other:?}"),
    }

    assert!(
        server.conflict_409_count() >= 1,
        "stale expectedVersion must trigger HTTP 409"
    );
    let brain_id = sikemux_remote::server::cloud_state::brain_object_id(&scope_id);
    assert_eq!(server.raw_object_version(&brain_id), Some(3));
    let versions: Vec<Option<u32>> = server
        .commit_expected_versions()
        .into_iter()
        .filter(|(obj_id, _)| obj_id == &brain_id)
        .map(|(_, v)| v)
        .collect();
    assert_eq!(versions, vec![Some(0), Some(1), Some(2)]);

    // 4. Fresh Host C hydrates v3 and sees BOTH concurrent rules with zero data loss.
    engine_c
        .hydrate_fresh_host(&scope_id)
        .await
        .expect("host C hydrate v3")
        .expect("v3 exists");
    let conn_c = Connection::open(host_c.path().join("memory.sqlite3")).unwrap();
    let mut stmt = conn_c
        .prepare("SELECT body FROM entries WHERE key = 'personal' AND kind = 'rule'")
        .unwrap();
    let bodies: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        bodies
            .iter()
            .any(|b| b.contains("Host A concurrent CAS rule")),
        "merged v3 must keep Host A rule"
    );
    assert!(
        bodies
            .iter()
            .any(|b| b.contains("Host B concurrent CAS rule")),
        "merged v3 must keep Host B rule"
    );
}

#[test]
fn p0_2_hydrate_brain_preserves_host_local_paths_and_reloads_live_ram() {
    use crate::cloud_state::brain::{capture_brain, hydrate_brain, is_foreign_os_path_for};
    use crate::cloud_state::redact::Redactor;
    use crate::cloud_state::sync::reload_hydrated_core_state;
    use crate::server::{Core, ServerCore};
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_remote::server::workspace_state::WorkspaceParts;

    // Cross-OS foreign path classification check for both macOS and Linux targets.
    assert!(is_foreign_os_path_for(
        "/home/bob/repo",
        "macos",
        Some("/Users/alice")
    ));
    assert!(is_foreign_os_path_for(
        "C:\\Users\\carol\\repo",
        "macos",
        Some("/Users/alice")
    ));
    assert!(!is_foreign_os_path_for(
        "/Users/alice/repo",
        "macos",
        Some("/Users/alice")
    ));
    assert!(is_foreign_os_path_for(
        "/Users/alice/repo",
        "linux",
        Some("/home/bob")
    ));
    assert!(is_foreign_os_path_for(
        "/Applications/App.app",
        "linux",
        Some("/home/bob")
    ));
    assert!(!is_foreign_os_path_for(
        "/home/bob/repo",
        "linux",
        Some("/home/bob")
    ));

    let local_dir = TempDir::new().unwrap();
    let remote_dir = TempDir::new().unwrap();
    let local_repo = local_dir.path().join("local-repo");
    std::fs::create_dir_all(&local_repo).unwrap();
    let local_path = local_repo.to_string_lossy().into_owned();
    let foreign_path = if cfg!(target_os = "macos") {
        "/home/remote-linux/repo"
    } else {
        "/Users/remote-mac/repo"
    };

    // Seed local disk state BEFORE booting Core so Core loads local workspace, board, and memory.
    std::fs::create_dir_all(local_dir.path().join("boards")).unwrap();
    std::fs::write(
        local_dir.path().join("workspace.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "spaces": [{
                "id": "space-local",
                "name": "Local Space"
            }],
            "projects": [{
                "id": "proj-1",
                "name": "Atlas",
                "path": &local_path,
                "repos": [],
                "attachedFolders": []
            }],
            "modelPicks": {
                "claude": { "model": "local-pick" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        local_dir.path().join("boards/proj-1.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "project": "proj-1",
            "folder": &local_path,
            "next": 2,
            "cards": [{
                "id": 1,
                "title": "Newer local card",
                "status": "open",
                "at": 1000,
                "updatedAt": 5000
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        local_dir.path().join("chat-goals.json"),
        serde_json::to_vec_pretty(&json!({
            "agent-1": {
                "goal": {
                    "project": &local_path,
                    "card": 1,
                    "name": "Local Goal",
                    "undoable": false,
                    "unshown": false
                },
                "at": 5000
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Boot Core so Core creates/opens real production memory.sqlite3 and loads local state into RAM.
    let core = Core::new(Default::default(), Some(local_dir.path())).expect("boot core");
    let before_spaces = core.workspaces().spaces();
    assert!(before_spaces.iter().any(|s| s.id == "space-local"));
    assert!(!before_spaces.iter().any(|s| s.id == "space-cloud"));

    // Build a remote brain snapshot coming from a foreign OS host.
    std::fs::create_dir_all(remote_dir.path().join("boards")).unwrap();
    std::fs::write(
        remote_dir.path().join("workspace.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "spaces": [{
                "id": "space-cloud",
                "name": "Cloud Space"
            }],
            "projects": [{
                "id": "proj-1",
                "name": "Atlas",
                "path": foreign_path,
                "space": "space-cloud",
                "repos": [{ "id": "r-foreign", "name": "remote-repo", "path": foreign_path }],
                "attachedFolders": [{ "id": "f-foreign", "name": "remote-folder", "path": foreign_path }]
            }],
            "modelPicks": {
                "claude": { "model": "stale-remote-pick" },
                "gemini": { "model": "remote-gemini" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        remote_dir.path().join("boards/proj-1.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "project": "proj-1",
            "folder": foreign_path,
            "next": 3,
            "cards": [
                {
                    "id": 1,
                    "title": "Stale remote card overwrite",
                    "status": "open",
                    "at": 1000,
                    "updatedAt": 1000
                },
                {
                    "id": 2,
                    "title": "New remote board card",
                    "status": "open",
                    "at": 4000,
                    "updatedAt": 4000
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        remote_dir.path().join("chat-goals.json"),
        serde_json::to_vec_pretty(&json!({
            "agent-1": {
                "goal": {
                    "project": foreign_path,
                    "card": 99,
                    "name": "Stale Remote Goal",
                    "undoable": false,
                    "unshown": false
                },
                "at": 1000
            },
            "agent-2": {
                "goal": {
                    "project": foreign_path,
                    "card": 2,
                    "name": "Remote Cloud Goal",
                    "undoable": false,
                    "unshown": false
                },
                "at": 4000
            }
        }))
        .unwrap(),
    )
    .unwrap();
    // Seed remote memory.sqlite3 with real schema via a temporary Core, then insert a personal rule.
    {
        let _remote_core =
            Core::new(Default::default(), Some(remote_dir.path())).expect("boot remote core");
    }
    {
        let conn = Connection::open(remote_dir.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO stores (key, meta) VALUES ('personal', ?1)",
            params![json!({
                "key": "personal",
                "store": "personal",
                "next": 78,
                "rules": [],
                "knowledge": []
            })
            .to_string()],
        )
        .unwrap();
        let rule_json = serde_json::to_string(&sikemux_view::memory::MemoryRule {
            id: 77,
            text: "Hydrated rule visible in live RAM".into(),
            sensitive: false,
            learned: sikemux_view::memory::Learned {
                agent: None,
                name: None,
                feed: None,
                turn: None,
                at: 1_735_000_900_000,
                with: None,
                person: None,
            },
            was: None,
            moved: None,
            pinned: false,
            supersedes: None,
            superseded_by: None,
            sync_id: Some("sync-ram-reload".into()),
            updated_at: Some(1_735_000_900_000),
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        })
        .unwrap();
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES ('personal', 'rule', 77, 0, 77, ?1, 1735000900000)",
            params![rule_json],
        )
        .unwrap();
    }

    let remote_snap = capture_brain(
        remote_dir.path(),
        "personal:usr_alice",
        Scope::Personal,
        &Redactor::default(),
    )
    .expect("capture remote brain");

    let report = hydrate_brain(local_dir.path(), &remote_snap).expect("hydrate brain");
    assert!(report.hydrated_workspace);
    assert!(report.hydrated_chat_goals);
    assert!(report.hydrated_boards.contains(&"proj-1.json".to_owned()));

    // Verify workspace.json preserved local OS path and merged portable fields.
    let ws_disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(local_dir.path().join("workspace.json")).unwrap())
            .unwrap();
    assert_eq!(
        ws_disk["projects"][0]["path"].as_str(),
        Some(local_path.as_str())
    );
    assert_eq!(
        ws_disk["projects"][0]["space"].as_str(),
        Some("space-cloud")
    );
    assert_eq!(
        ws_disk["modelPicks"]["claude"]["model"].as_str(),
        Some("local-pick")
    );
    assert_eq!(
        ws_disk["modelPicks"]["gemini"]["model"].as_str(),
        Some("remote-gemini")
    );

    // Verify boards/proj-1.json kept newer local card 1, merged card 2, and preserved local folder.
    let board_disk: serde_json::Value = serde_json::from_slice(
        &std::fs::read(local_dir.path().join("boards/proj-1.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(board_disk["folder"].as_str(), Some(local_path.as_str()));
    let cards = board_disk["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 2);
    assert!(cards
        .iter()
        .any(|c| c["id"] == 1 && c["title"] == "Newer local card"));
    assert!(cards
        .iter()
        .any(|c| c["id"] == 2 && c["title"] == "New remote board card"));

    // Verify chat-goals.json kept newer local agent-1 (and local path), merged agent-2,
    // and stripped the foreign OS path from agent-2's goal.project.
    let goals_disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(local_dir.path().join("chat-goals.json")).unwrap())
            .unwrap();
    assert_eq!(goals_disk["agent-1"]["goal"]["card"], 1);
    assert_eq!(
        goals_disk["agent-1"]["goal"]["project"].as_str(),
        Some(local_path.as_str())
    );
    assert_eq!(goals_disk["agent-2"]["goal"]["card"], 2);
    assert_eq!(goals_disk["agent-2"]["goal"]["project"].as_str(), Some(""));

    // Live RAM reload without restarting Core.
    let reloaded = reload_hydrated_core_state(&core, local_dir.path(), &report);
    assert!(reloaded.memory_stores_reloaded >= 1);
    assert!(reloaded.boards_reloaded >= 1);
    assert!(reloaded.workspace_spaces_added >= 1);

    let (live_rules, _) =
        crate::server::memory::for_playbook(&core, "", &crate::server::access::Peer::App);
    assert!(
        live_rules
            .iter()
            .any(|e| e.text.contains("Hydrated rule visible in live RAM")),
        "live Core memory RAM must reflect hydrated rule immediately without restart"
    );

    let live_spaces = core.workspaces().spaces();
    assert!(
        live_spaces.iter().any(|s| s.id == "space-cloud"),
        "live Workspaces RAM must include hydrated space"
    );
    let live_proj = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|p| p.id == "proj-1")
        .expect("proj-1 still in RAM");
    assert_eq!(live_proj.path.to_string_lossy(), local_path.as_str());
    assert_eq!(live_proj.space.as_deref(), Some("space-cloud"));

    let live_boards = core.boards().state.lock().unwrap();
    let live_board = live_boards
        .boards
        .get("proj-1")
        .expect("hydrated board loaded in live RAM");
    assert_eq!(live_board.cards.len(), 2);
}

#[test]
fn p0_3_hydrate_memory_sqlite_guards_updated_at_and_remaps_colliding_integer_ids() {
    use crate::cloud_state::brain::{capture_brain, hydrate_brain};
    use crate::cloud_state::redact::Redactor;

    let local_dir = TempDir::new().unwrap();
    let remote_dir = TempDir::new().unwrap();

    // Local SQLite: store next=3, entry id=1 (sync-shared, newer updated_at=2000),
    // entry id=2 (Host A local rule, no syncId), entry id=9 (sync-tombstone, older updated_at=1000).
    let init_schema = |dir: &std::path::Path| {
        let conn = Connection::open(dir.join("memory.sqlite3")).unwrap();
        conn.execute_batch(
            "CREATE TABLE stores (key TEXT PRIMARY KEY, meta TEXT NOT NULL);
             CREATE TABLE entries (
                key TEXT NOT NULL, kind TEXT NOT NULL, id INTEGER NOT NULL,
                nth INTEGER NOT NULL, pos INTEGER NOT NULL, body TEXT NOT NULL,
                entry_subtype TEXT, source_refs_json TEXT, topics_json TEXT,
                review_after TEXT, deleted_at_ms INTEGER, updated_at_ms INTEGER,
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
        .unwrap();
        conn
    };

    let local_conn = init_schema(local_dir.path());
    local_conn
        .execute(
            "INSERT INTO stores (key, meta) VALUES ('personal', '{\"next\":3}')",
            [],
        )
        .unwrap();
    local_conn
        .execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms, deleted_at_ms)
             VALUES
               ('personal', 'rule', 1, 0, 0, ?1, 2000, NULL),
               ('personal', 'rule', 2, 0, 1, ?2, 1500, NULL),
               ('personal', 'rule', 9, 0, 2, ?3, 1000, NULL)",
            params![
                json!({"id": 1, "syncId": "sync-shared", "text": "Newer local rule", "learned": {"at": 2000}}).to_string(),
                json!({"id": 2, "text": "Host A local-id-2 rule", "learned": {"at": 1500}}).to_string(),
                json!({"id": 9, "syncId": "sync-tombstone", "text": "To be tombstoned", "learned": {"at": 1000}}).to_string(),
            ],
        )
        .unwrap();
    drop(local_conn);

    // Remote SQLite: stale id=1 (updated_at=1000), colliding id=2 with different logical identity,
    // edge referencing from_id=2 -> to_id=1, and newer tombstone for sync-tombstone (deleted_at=3000).
    let remote_conn = init_schema(remote_dir.path());
    remote_conn
        .execute(
            "INSERT INTO stores (key, meta) VALUES ('personal', '{\"next\":3}')",
            [],
        )
        .unwrap();
    remote_conn
        .execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms, deleted_at_ms)
             VALUES
               ('personal', 'rule', 1, 0, 0, ?1, 1000, NULL),
               ('personal', 'rule', 2, 0, 1, ?2, 1600, NULL),
               ('personal', 'rule', 9, 0, 2, ?3, 3000, 3000)",
            params![
                json!({"id": 1, "syncId": "sync-shared", "text": "Stale remote rule", "learned": {"at": 1000}}).to_string(),
                json!({"id": 2, "text": "Host B colliding-id-2 rule", "learned": {"at": 1600}}).to_string(),
                json!({"id": 9, "syncId": "sync-tombstone", "text": "To be tombstoned", "learned": {"at": 1000}}).to_string(),
            ],
        )
        .unwrap();
    remote_conn
        .execute(
            "INSERT INTO memory_edges (edge_id, store_key, org_id, from_kind, from_id, to_kind, to_id, relation, valid_at, invalid_at, reason, created_by)
             VALUES ('edge-1', 'personal', NULL, 'rule', 2, 'rule', 1, 'relates_to', 1600, NULL, NULL, 'host-b')",
            [],
        )
        .unwrap();
    drop(remote_conn);

    let snap = capture_brain(
        remote_dir.path(),
        "personal:usr_alice",
        Scope::Personal,
        &Redactor::default(),
    )
    .expect("capture remote memory");

    let report = hydrate_brain(local_dir.path(), &snap).expect("hydrate memory sqlite");
    assert!(
        report.memory_entries_skipped_stale >= 1,
        "stale remote entry must be skipped"
    );
    assert_eq!(
        report.memory_entries_remapped, 1,
        "colliding integer ID must be remapped to a fresh ID"
    );

    let conn = Connection::open(local_dir.path().join("memory.sqlite3")).unwrap();
    let id1_body: String = conn
        .query_row(
            "SELECT body FROM entries WHERE key='personal' AND kind='rule' AND id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        id1_body.contains("Newer local rule"),
        "stale remote row must never overwrite newer local row"
    );

    let id2_body: String = conn
        .query_row(
            "SELECT body FROM entries WHERE key='personal' AND kind='rule' AND id=2",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        id2_body.contains("Host A local-id-2 rule"),
        "local entry at id=2 must be preserved"
    );

    let (remapped_id, remapped_body): (i64, String) = conn
        .query_row(
            "SELECT id, body FROM entries WHERE key='personal' AND kind='rule' AND body LIKE '%Host B colliding-id-2 rule%'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(
        remapped_id >= 3 && remapped_id != 9,
        "colliding remote entry must receive a fresh non-colliding integer ID, got {remapped_id}"
    );
    let remapped_json: serde_json::Value = serde_json::from_str(&remapped_body).unwrap();
    assert_eq!(remapped_json["id"].as_i64(), Some(remapped_id));

    let meta_str: String = conn
        .query_row("SELECT meta FROM stores WHERE key='personal'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let meta_json: serde_json::Value = serde_json::from_str(&meta_str).unwrap();
    assert!(meta_json["next"].as_i64().unwrap_or(0) > remapped_id);

    let (edge_from, edge_to): (i64, i64) = conn
        .query_row(
            "SELECT from_id, to_id FROM memory_edges WHERE store_key='personal' AND relation='relates_to'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        edge_from, remapped_id,
        "memory_edges.from_id must be remapped alongside colliding entry ID"
    );
    assert_eq!(edge_to, 1);

    let tomb_deleted: Option<i64> = conn
        .query_row(
            "SELECT deleted_at_ms FROM entries WHERE key='personal' AND kind='rule' AND id=9",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tomb_deleted, Some(3000));
}

#[tokio::test]
async fn p0_4_ee_project_scope_classification_discovery_isolation_and_guest_403_no_wipe_loop() {
    use crate::cloud_state::brain::row_matches_cloud_scope;
    use crate::cloud_state::sync::discover_active_cloud_scopes;
    use crate::server::memory::mirror::{
        load_or_create_host_salt, scope_dir_in, sync_dirty_scopes_from_db_in,
    };
    use crate::server::parts::Parts;
    use crate::server::shares::org_project_key_str;
    use crate::server::{Core, ServerCore};
    use sikemux_calls::org_catalog::{
        BitbucketLocalMode, GitPermission, OrgCatalogProject, OrgCatalogResponse, OrgProjectStatus,
        ProjectAccessSource, ProjectCreationPolicy, ProjectDefaultAccess, ProjectExecutionPolicy,
        ProjectRole,
    };
    use sikemux_remote::server::cloud_state::{org_project_scope_id, ScopeMemberRole};
    use sikemux_remote::server::registry::{ServerContext, ServerEntry};
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};

    // Part A: Strict fail-closed scope classification (no personal leak, no `_ => true`).
    let proj_scope = org_project_scope_id("acme", "proj-secret");
    let proj_store_key = format!("org:acme:{}", org_project_key_str("acme", "proj-secret"));
    let other_proj_key = format!("org:acme:{}", org_project_key_str("acme", "proj-other"));

    assert!(row_matches_cloud_scope(&proj_scope, None, &proj_scope));
    assert!(row_matches_cloud_scope(
        &proj_store_key,
        Some("acme"),
        &proj_scope
    ));
    assert!(!row_matches_cloud_scope("personal", None, &proj_scope));
    assert!(!row_matches_cloud_scope("global", None, &proj_scope));
    assert!(!row_matches_cloud_scope("project:atlas", None, &proj_scope));
    assert!(!row_matches_cloud_scope(
        "org:acme",
        Some("acme"),
        &proj_scope
    ));
    assert!(!row_matches_cloud_scope(
        &other_proj_key,
        Some("acme"),
        &proj_scope
    ));

    assert!(row_matches_cloud_scope(
        "org:acme",
        Some("acme"),
        "org:acme"
    ));
    assert!(!row_matches_cloud_scope("personal", None, "org:acme"));
    assert!(!row_matches_cloud_scope(
        &proj_store_key,
        Some("acme"),
        "org:acme"
    ));
    assert!(!row_matches_cloud_scope(&proj_scope, None, "org:acme"));

    assert!(row_matches_cloud_scope(
        "personal",
        None,
        "personal:usr_alice"
    ));
    assert!(row_matches_cloud_scope(
        "project:atlas",
        None,
        "personal:usr_alice"
    ));
    assert!(!row_matches_cloud_scope(
        "org:acme",
        Some("acme"),
        "personal:usr_alice"
    ));
    assert!(!row_matches_cloud_scope(
        &proj_store_key,
        Some("acme"),
        "personal:usr_alice"
    ));
    assert!(!row_matches_cloud_scope(
        &proj_scope,
        None,
        "personal:usr_alice"
    ));

    for bad_scope in [
        "",
        "unknown:foo",
        "org:",
        "project:acme",
        "project::p1",
        "space:",
    ] {
        assert!(
            !row_matches_cloud_scope("personal", None, bad_scope),
            "malformed/unknown scope '{bad_scope}' must fail closed"
        );
    }

    // Part B: Track 2 ServerContext scope discovery (Guest skips org:<raw>, discovers project:<raw>:<proj>).
    let core_dir = TempDir::new().unwrap();
    let core = Core::new(Default::default(), Some(core_dir.path())).expect("core");
    let ee_entry = ServerEntry::from_origin("https://ee.acme.example", None, None, false)
        .expect("ee server entry");
    let server_ctx =
        ServerContext::new(ee_entry, Some(core_dir.path())).expect("ee server context");
    let canonical_org = server_ctx.canonical_org_id("acme");

    core.org_catalog_sync().store_cached(
        canonical_org.clone(),
        OrgCatalogResponse {
            org_id: "acme".into(),
            org_role: OrgRole::Guest,
            project_creation: ProjectCreationPolicy::AdminsOnly,
            can_create_projects: false,
            revocation_epoch: 1,
            bitbucket_local_mode: BitbucketLocalMode::Proxy,
            projects: vec![OrgCatalogProject {
                id: "proj-secret".into(),
                org_id: "acme".into(),
                slug: "proj-secret".into(),
                name: "Secret Project".into(),
                description: String::new(),
                default_access: ProjectDefaultAccess::AssignedOnly,
                default_project_role: ProjectRole::Contributor,
                execution_policy: ProjectExecutionPolicy::Any,
                production_approval_quorum: 1,
                discoverable: false,
                status: OrgProjectStatus::Active,
                created_by: "usr_alice".into(),
                created_at: "2026-12-30T00:00:00Z".into(),
                updated_at: "2026-12-30T00:00:00Z".into(),
                archived_at: None,
                repos: Vec::new(),
                effective_role: ProjectRole::Contributor,
                can_write: true,
                can_manage: false,
                can_approve_production: false,
                git_permission: GitPermission::Write,
                access_source: ProjectAccessSource::Direct,
                via_break_glass: false,
                vault_epoch: 1,
            }],
            org_vcs_boundaries: Vec::new(),
        },
        None,
        1_735_000_000,
    );

    server_ctx.account.stand_in(AccountInfo {
        name: Some("Guest".into()),
        email: Some("guest@example.com".into()),
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        orgs: vec![AccountOrg {
            id: canonical_org.clone(),
            name: "Acme".into(),
            role: OrgRole::Guest,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
    });
    let guest_scopes = discover_active_cloud_scopes(&core, &server_ctx, "personal:usr_guest");
    assert!(guest_scopes.contains(&"personal:usr_guest".to_owned()));
    assert!(guest_scopes.contains(&proj_scope));
    assert!(
        !guest_scopes.contains(&"org:acme".to_owned()),
        "Guest must NOT discover org:<raw> scope"
    );

    server_ctx.account.stand_in(AccountInfo {
        name: Some("Member".into()),
        email: Some("member@acme.com".into()),
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        orgs: vec![AccountOrg {
            id: canonical_org,
            name: "Acme".into(),
            role: OrgRole::Member,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
    });
    let member_scopes = discover_active_cloud_scopes(&core, &server_ctx, "personal:usr_member");
    assert!(member_scopes.contains(&"org:acme".to_owned()));
    assert!(member_scopes.contains(&proj_scope));

    // Part C: End-to-end project:<org>:<proj> sync (zero personal leak) + Guest 403 no-wipe-loop.
    let server = MockCloudStateServer::new();
    let alice_api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_alice"));
    let guest_api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_guest"));

    let alice_dir = TempDir::new().unwrap();
    let guest_dir = TempDir::new().unwrap();
    let guest_mirror_base = TempDir::new().unwrap();
    let alice_secrets = MemorySecretStore::new();
    let guest_secrets = MemorySecretStore::new();

    let alice_enrolled = enroll_first_host(
        alice_api.as_ref(),
        &alice_secrets,
        "ee",
        "usr_alice",
        &device_key(0xA1),
        None,
    )
    .await
    .unwrap();
    let guest_enrolled = enroll_first_host(
        guest_api.as_ref(),
        &guest_secrets,
        "ee",
        "usr_guest",
        &device_key(0xA2),
        None,
    )
    .await
    .unwrap();

    // org:acme ACL excludes guest; project:acme:proj-secret includes Alice and Guest.
    server.set_scope_members(
        "org:acme",
        vec![("usr_alice".into(), ScopeMemberRole::Owner)],
        "usr_alice",
    );
    server.set_scope_members(
        &proj_scope,
        vec![
            ("usr_alice".into(), ScopeMemberRole::Owner),
            ("usr_guest".into(), ScopeMemberRole::Member),
        ],
        "usr_alice",
    );

    let ee_proj_store_key = format!(
        "org:ee/acme:{}",
        crate::cloud_state::brain::org_project_key_for_server("acme", "ee", "proj-secret")
    );
    seed_memory_sqlite(alice_dir.path(), false);
    {
        let conn = Connection::open(alice_dir.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO stores (key, meta) VALUES (?1, '{\"next\":2}')",
            params![&ee_proj_store_key],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES (?1, 'rule', 1, 0, 0, ?2, 1735000700000)",
            params![
                &ee_proj_store_key,
                json!({"id": 1, "text": "Project secret shared rule"}).to_string(),
            ],
        )
        .unwrap();
    }

    let alice_engine = CloudStateSyncEngine::new(
        alice_api.clone(),
        ScopeKeyManager::new(alice_enrolled.session),
        alice_dir.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id("ee");

    alice_engine
        .sync_brain(&proj_scope)
        .await
        .expect("alice syncs project:<org>:<proj>");

    // Seed Guest local SQLite + project mirror before Guest pulls.
    seed_memory_sqlite(guest_dir.path(), false);
    let guest_engine = CloudStateSyncEngine::new(
        guest_api.clone(),
        ScopeKeyManager::new(guest_enrolled.session),
        guest_dir.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id("ee")
    .with_mirror_cache_base(guest_mirror_base.path().to_path_buf());

    match guest_engine
        .pull_and_merge_brain(&proj_scope)
        .await
        .expect("guest pulls granted project:<org>:<proj>")
    {
        super::PullMergeOutcome::Merged { .. } => {}
        other => panic!("expected Merged on guest project pull, got {other:?}"),
    }

    // Confirm Guest received project rule and ZERO Alice personal entries leaked into proj_scope.
    let guest_conn = Connection::open(guest_dir.path().join("memory.sqlite3")).unwrap();
    let proj_count: i64 = guest_conn
        .query_row(
            "SELECT COUNT(*) FROM entries WHERE key = ?1 AND body LIKE '%Project secret shared rule%'",
            params![&ee_proj_store_key],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(proj_count, 1);

    let guest_salt = load_or_create_host_salt(&guest_conn).unwrap();
    drop(guest_conn);
    sync_dirty_scopes_from_db_in(
        guest_dir.path(),
        guest_mirror_base.path(),
        "ee",
        &[(ee_proj_store_key.clone(), Some("ee/acme".to_owned()))],
    );
    let guest_proj_mirror = scope_dir_in(
        guest_mirror_base.path(),
        &guest_salt,
        "ee",
        &ee_proj_store_key,
    );
    assert!(guest_proj_mirror.exists());

    // Guest hits 403 on org:acme (not revoked, simply lacks org-wide permission).
    // Must NOT wipe the granted project mirror and must mark org:acme denied to stop retry loops.
    assert!(guest_engine.pull_and_merge_brain("org:acme").await.is_err());
    assert!(
        guest_engine.is_scope_denied("org:acme"),
        "403 on org:acme must record scope as denied"
    );
    assert!(
        guest_proj_mirror.exists(),
        "403 on org:acme must NEVER wipe guest's granted project mirror"
    );
    assert!(
        !guest_engine.is_scope_denied(&proj_scope),
        "project:<org>:<proj> must remain permitted"
    );
    // Subsequent call on org:acme short-circuits immediately via denied_scopes without looping.
    let err2 = guest_engine
        .pull_and_merge_brain("org:acme")
        .await
        .expect_err("denied org:acme short-circuits");
    assert!(err2.contains("denied"));
}

#[test]
fn audit_p0_2_cross_server_isolation_and_mixed_case_ee_project_hash() {
    use crate::cloud_state::brain::{
        capture_brain_for_server, org_project_key_for_server, row_matches_cloud_scope_for_server,
    };

    let srv_a = "srv_1111111111111111";
    let srv_b = "srv_2222222222222222";
    let cloud = sikemux_accounts::CLOUD_SERVER_ID;
    let raw_org = "AcmeCorp";
    let proj_id = "proj-alpha";

    let ee_hash = org_project_key_for_server(raw_org, srv_a, proj_id);
    let cloud_hash = org_project_key_for_server(raw_org, cloud, proj_id);
    assert_ne!(
        ee_hash, cloud_hash,
        "mixed-case EE org hash (lowercased) must differ from Cloud hash (case-preserving)"
    );

    let key_org_a = format!("org:{srv_a}/{raw_org}");
    let key_org_b = format!("org:{srv_b}/{raw_org}");
    let key_org_cloud = format!("org:{raw_org}");
    let key_proj_a = format!("org:{srv_a}/{raw_org}:{ee_hash}");
    let key_proj_b = format!("org:{srv_b}/{raw_org}:{ee_hash}");
    let key_proj_cloud = format!("org:{raw_org}:{cloud_hash}");

    // Cross-server org isolation: srv_a must NEVER match srv_b or Cloud rows for same slug.
    assert!(row_matches_cloud_scope_for_server(
        &key_org_a,
        Some(&format!("{srv_a}/{raw_org}")),
        "org:AcmeCorp",
        srv_a
    ));
    assert!(!row_matches_cloud_scope_for_server(
        &key_org_b,
        Some(&format!("{srv_b}/{raw_org}")),
        "org:AcmeCorp",
        srv_a
    ));
    assert!(!row_matches_cloud_scope_for_server(
        &key_org_cloud,
        Some(raw_org),
        "org:AcmeCorp",
        srv_a
    ));
    assert!(!row_matches_cloud_scope_for_server(
        &key_org_a,
        Some(&format!("{srv_a}/{raw_org}")),
        "org:AcmeCorp",
        cloud
    ));

    // Mixed-case EE project hash match + cross-server project isolation.
    let proj_scope = "project:AcmeCorp:proj-alpha";
    assert!(row_matches_cloud_scope_for_server(
        &key_proj_a,
        Some(&format!("{srv_a}/{raw_org}")),
        proj_scope,
        srv_a
    ));
    assert!(!row_matches_cloud_scope_for_server(
        &key_proj_b,
        Some(&format!("{srv_b}/{raw_org}")),
        proj_scope,
        srv_a
    ));
    assert!(!row_matches_cloud_scope_for_server(
        &key_proj_cloud,
        Some(raw_org),
        proj_scope,
        srv_a
    ));
    assert!(row_matches_cloud_scope_for_server(
        &key_proj_cloud,
        Some(raw_org),
        proj_scope,
        cloud
    ));

    // End-to-end capture_brain_for_server on a shared SQLite DB with all three servers seeded.
    let dir = TempDir::new().unwrap();
    let conn = Connection::open(dir.path().join("memory.sqlite3")).unwrap();
    crate::server::memory::db::create_schema(&conn).unwrap();
    for (store_key, text) in [
        (&key_org_a, "EE-A org secret"),
        (&key_org_b, "EE-B org secret"),
        (&key_org_cloud, "Cloud org secret"),
        (&key_proj_a, "EE-A mixed-case project secret"),
        (&key_proj_b, "EE-B mixed-case project secret"),
        (&key_proj_cloud, "Cloud mixed-case project secret"),
    ] {
        conn.execute(
            "INSERT INTO stores (key, meta) VALUES (?1, '{\"next\":2}')",
            params![store_key],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES (?1, 'rule', 1, 0, 0, ?2, 1735001000000)",
            params![store_key, json!({"id": 1, "text": text}).to_string()],
        )
        .unwrap();
    }
    drop(conn);

    let redactor = Redactor::new(Scope::SharedOrg, None, Vec::new());
    let snap_a_org = capture_brain_for_server(
        dir.path(),
        srv_a,
        "org:AcmeCorp",
        Scope::SharedOrg,
        &redactor,
    )
    .unwrap();
    assert_eq!(snap_a_org.memory.entries.len(), 1);
    assert!(snap_a_org.memory.entries[0]
        .body
        .contains("EE-A org secret"));

    let snap_a_proj =
        capture_brain_for_server(dir.path(), srv_a, proj_scope, Scope::SharedOrg, &redactor)
            .unwrap();
    assert_eq!(snap_a_proj.memory.entries.len(), 1);
    assert!(snap_a_proj.memory.entries[0]
        .body
        .contains("EE-A mixed-case project secret"));
}

#[test]
fn audit_p0_3_and_p0_4_reload_lock_order_and_schema_version_preserved() {
    use crate::cloud_state::brain::{hydrate_brain, BrainSnapshot, MemorySnapshot};
    use crate::server::memory::db::{create_schema, SCHEMA_VERSION};
    use crate::server::memory::Memory;
    use crate::server::{Core, ServerCore};

    let dir = TempDir::new().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).expect("core");
    let db_path = dir.path().join("memory.sqlite3");

    // Verify DB starts at SCHEMA_VERSION (6).
    {
        let conn = Connection::open(&db_path).unwrap();
        create_schema(&conn).unwrap();
        let ver: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(ver, SCHEMA_VERSION);
    }

    // Hydrate a remote entry into the live v6 DB.
    let rule_body = serde_json::to_string(&sikemux_view::memory::MemoryRule {
        id: 1,
        text: "Hydrated v6 rule".into(),
        sensitive: false,
        learned: sikemux_view::memory::Learned {
            agent: None,
            name: None,
            feed: None,
            turn: None,
            at: 1_735_002_000_000,
            with: None,
            person: None,
        },
        was: None,
        moved: None,
        pinned: false,
        supersedes: None,
        superseded_by: None,
        sync_id: Some("sync-v6-rule-1".into()),
        stale: None,
        updated_at: Some(1_735_002_000_000),
        anchored_paths: Vec::new(),
        anchored_sha: None,
    })
    .unwrap();
    let snap = BrainSnapshot {
        schema_version: crate::cloud_state::BRAIN_SCHEMA_VERSION,
        scope_id: "personal:usr_v6".into(),
        captured_at_ms: 1_735_002_000_000,
        memory: MemorySnapshot {
            stores: vec![crate::cloud_state::brain::MemoryStoreRow {
                key: "personal".into(),
                meta: json!({
                    "key": "personal",
                    "store": "personal",
                    "next": 2,
                    "rules": [],
                    "knowledge": []
                })
                .to_string(),
            }],
            entries: vec![crate::cloud_state::brain::MemoryEntryRow {
                key: "personal".into(),
                kind: "rule".into(),
                id: 1,
                nth: 0,
                pos: 0,
                body: rule_body,
                entry_subtype: None,
                source_refs_json: None,
                topics_json: None,
                review_after: None,
                deleted_at_ms: None,
                updated_at_ms: Some(1_735_002_000_000),
            }],
            memory_edges: Vec::new(),
            sources: Vec::new(),
            source_chunks: Vec::new(),
        },
        boards: Default::default(),
        chat_goals: None,
        workspace: None,
        sessions: Vec::new(),
        pages: Vec::new(),
        search_manifest_zstd_b64: String::new(),
        trigger_state: None,
    };
    hydrate_brain(dir.path(), &snap).expect("hydrate v6 db");

    // P0-4: PRAGMA user_version must remain at SCHEMA_VERSION (never downgraded to 4).
    {
        let conn = Connection::open(&db_path).unwrap();
        let ver: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(
            ver, SCHEMA_VERSION,
            "hydrate_brain must never downgrade PRAGMA user_version"
        );
        let has_acl: bool = conn
            .prepare("PRAGMA table_info(sources)")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .flatten()
            .any(|c| c == "acl_fingerprint");
        assert!(
            has_acl,
            "v6 sources.acl_fingerprint column must stay intact"
        );
    }

    // P0-3: Memory::reload_from_db atomically acquires state -> db and loads the hydrated rule.
    let reloaded_stores = Memory::reload_from_db(&core).expect("reload_from_db");
    assert!(reloaded_stores >= 1);
    let (live_rules, _) =
        crate::server::memory::for_playbook(&core, "", &crate::server::access::Peer::App);
    assert!(
        live_rules.iter().any(|r| r.text == "Hydrated v6 rule"),
        "reloaded live RAM must contain hydrated rule"
    );
}

#[tokio::test]
async fn audit_p0_5_real_403_wipes_org_wide_mirror_only_and_viewer_write_403_preserves_mirror() {
    use crate::cloud_state::brain::org_project_key_for_server;
    use crate::server::memory::mirror::{
        load_or_create_host_salt, scope_dir_in, sync_dirty_scopes_from_db_in,
    };
    use sikemux_remote::server::cloud_state::{org_project_scope_id, ScopeMemberRole};

    let server = MockCloudStateServer::new();
    let alice_api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_alice"));
    let bob_api: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server.client_for("usr_bob"));

    let alice_dir = TempDir::new().unwrap();
    let bob_dir = TempDir::new().unwrap();
    let bob_mirror_base = TempDir::new().unwrap();
    let bob_cache_dir = TempDir::new().unwrap();
    let alice_secrets = MemorySecretStore::new();
    let bob_secrets = MemorySecretStore::new();

    let alice_enrolled = enroll_first_host(
        alice_api.as_ref(),
        &alice_secrets,
        "srv_eeeeeeeeeeeeeeee",
        "usr_alice",
        &device_key(0xB1),
        None,
    )
    .await
    .unwrap();
    let bob_enrolled = enroll_first_host(
        bob_api.as_ref(),
        &bob_secrets,
        "srv_eeeeeeeeeeeeeeee",
        "usr_bob",
        &device_key(0xB2),
        None,
    )
    .await
    .unwrap();

    let srv = "srv_eeeeeeeeeeeeeeee";
    let proj_scope = org_project_scope_id("acme", "proj-ro");
    let org_store_key = format!("org:{srv}/acme");
    let proj_store_key = format!(
        "org:{srv}/acme:{}",
        org_project_key_for_server("acme", srv, "proj-ro")
    );

    // Bob is NOT an active member of org:acme (non-"revoked" 403) and is a read-only Viewer on proj-ro.
    server.set_scope_members(
        "org:acme",
        vec![("usr_alice".into(), ScopeMemberRole::Owner)],
        "usr_alice",
    );
    server.set_scope_members(
        &proj_scope,
        vec![
            ("usr_alice".into(), ScopeMemberRole::Owner),
            ("usr_bob".into(), ScopeMemberRole::Member),
        ],
        "usr_alice",
    );
    server.set_scope_read_only(&proj_scope, "usr_bob");

    // Alice pushes proj-ro brain.
    seed_memory_sqlite(alice_dir.path(), false);
    {
        let conn = Connection::open(alice_dir.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO stores (key, meta) VALUES (?1, '{\"next\":2}')",
            params![&proj_store_key],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES (?1, 'rule', 1, 0, 0, ?2, 1735003000000)",
            params![
                &proj_store_key,
                json!({"id": 1, "text": "Read-only project rule"}).to_string(),
            ],
        )
        .unwrap();
    }
    let alice_engine = CloudStateSyncEngine::new(
        alice_api.clone(),
        ScopeKeyManager::new(alice_enrolled.session),
        alice_dir.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id(srv);
    alice_engine
        .sync_brain(&proj_scope)
        .await
        .expect("alice syncs proj-ro");

    // Seed Bob's DB with stale org-wide mirror + granted project mirror + org blob cache.
    seed_memory_sqlite(bob_dir.path(), false);
    let bob_salt = {
        let conn = Connection::open(bob_dir.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO stores (key, meta) VALUES (?1, '{\"next\":2}'), (?2, '{\"next\":2}')",
            params![&org_store_key, &proj_store_key],
        )
        .unwrap();
        load_or_create_host_salt(&conn).unwrap()
    };
    sync_dirty_scopes_from_db_in(
        bob_dir.path(),
        bob_mirror_base.path(),
        srv,
        &[
            (org_store_key.clone(), Some(format!("{srv}/acme"))),
            (proj_store_key.clone(), Some(format!("{srv}/acme"))),
        ],
    );
    let bob_org_mirror = scope_dir_in(bob_mirror_base.path(), &bob_salt, srv, &org_store_key);
    let bob_proj_mirror = scope_dir_in(bob_mirror_base.path(), &bob_salt, srv, &proj_store_key);
    assert!(bob_org_mirror.exists() && bob_proj_mirror.exists());

    let bob_blob_cache = SourceBlobCache::new(bob_cache_dir.path());
    bob_blob_cache
        .put("org:acme", "blob-org-1", b"org wide secret")
        .unwrap();
    bob_blob_cache
        .put(&proj_scope, "blob-proj-1", b"project secret")
        .unwrap();

    let bob_engine = CloudStateSyncEngine::new(
        bob_api.clone(),
        ScopeKeyManager::new(bob_enrolled.session),
        bob_dir.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id(srv)
    .with_mirror_cache_base(bob_mirror_base.path().to_path_buf())
    .with_source_blob_cache(bob_blob_cache.clone());

    // Part A: Real non-"revoked" 403 on org:acme wipes org-wide mirror & org blob cache ONLY,
    // while strictly preserving Bob's granted project mirror & project blob cache.
    let err = bob_engine
        .pull_and_merge_brain("org:acme")
        .await
        .expect_err("non-member org:acme read must 403");
    assert!(err.contains("not an active member"));
    assert!(bob_engine.is_scope_denied("org:acme"));
    assert!(
        !bob_org_mirror.exists(),
        "real 403 on org:acme must wipe org-wide mirror"
    );
    assert!(
        bob_blob_cache.get("org:acme", "blob-org-1").is_none(),
        "real 403 on org:acme must evict org-wide blob cache"
    );
    assert!(
        bob_proj_mirror.exists(),
        "org-wide 403 wipe must NEVER touch granted project mirror"
    );
    assert!(
        bob_blob_cache.get(&proj_scope, "blob-proj-1").is_some(),
        "org-wide 403 must NEVER evict granted project blob cache"
    );

    // Part B: Read-only Viewer pulls proj-ro, tries to write, gets write-403 -> sets write_denied
    // without wiping project mirror or denying reads!
    match bob_engine
        .pull_and_merge_brain(&proj_scope)
        .await
        .expect("viewer pulls proj-ro")
    {
        super::PullMergeOutcome::Merged { .. } => {}
        other => panic!("expected Merged on viewer pull, got {other:?}"),
    }
    // Mutate local proj-ro entry so sync_brain attempts an upload.
    {
        let conn = Connection::open(bob_dir.path().join("memory.sqlite3")).unwrap();
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES (?1, 'rule', 2, 0, 1, ?2, 1735003100000)",
            params![
                &proj_store_key,
                json!({"id": 2, "text": "Viewer local edit"}).to_string(),
            ],
        )
        .unwrap();
    }
    let write_err = bob_engine
        .sync_brain(&proj_scope)
        .await
        .expect_err("viewer write must 403");
    assert!(write_err.contains("viewer") || write_err.contains("403"));
    assert!(
        bob_engine.is_write_denied(&proj_scope),
        "viewer write-403 must record write_denied cooldown"
    );
    assert!(
        !bob_engine.is_scope_denied(&proj_scope),
        "viewer write-403 must NOT block future reads"
    );
    assert!(
        bob_proj_mirror.exists(),
        "viewer write-403 must NOT wipe read-only project mirror"
    );
    // Second sync_brain short-circuits immediately without hitting the server.
    let err_short = bob_engine
        .sync_brain(&proj_scope)
        .await
        .expect_err("write-denied scope short-circuits");
    assert!(err_short.contains("read-only"));
}

#[test]
fn audit_p1_1_cross_kind_id_remap_same_ms_no_false_merge_and_source_chunks_fk() {
    use crate::cloud_state::brain::{
        hydrate_brain, BrainSnapshot, MemoryEntryRow, MemorySnapshot, MemorySourceChunkRow,
        MemorySourceRow, MemoryStoreRow,
    };

    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("memory.sqlite3");
    {
        let conn = Connection::open(&db_path).unwrap();
        crate::server::memory::db::create_schema(&conn).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute(
            "INSERT INTO stores (key, meta) VALUES ('personal', '{\"next\":3}')",
            [],
        )
        .unwrap();
        // Local rule at id=1 AND local entry at id=2 written at t=5000 by agent-a.
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES ('personal', 'rule', 1, 0, 0, ?1, 1000),
                    ('personal', 'rule', 2, 0, 1, ?2, 5000)",
            params![
                json!({"id": 1, "text": "Local rule one", "at": 1000}).to_string(),
                json!({"id": 2, "text": "First entry at exact ms", "at": 5000, "agent": "agent-a"})
                    .to_string(),
            ],
        )
        .unwrap();
        // Local source with content_sha256='hash-dup' and acl_fingerprint='acl-1'.
        let zst = zstd::stream::encode_all(b"Shared doc".as_slice(), 3).unwrap();
        conn.execute(
            "INSERT INTO sources (
                source_id, store_key, kind, title, ingested_at, content_sha256,
                acl_fingerprint, trust_class, raw_text_zstd, raw_chars, raw_bytes
             ) VALUES ('src-local-1', 'personal', 'note', 'Doc 1', 1000, 'hash-dup', 'acl-1', 'internal_authored', ?1, 10, 10)",
            params![zst],
        )
        .unwrap();
    }

    let snap = BrainSnapshot {
        schema_version: crate::cloud_state::BRAIN_SCHEMA_VERSION,
        scope_id: "personal:usr_p1_1".into(),
        captured_at_ms: 6000,
        memory: MemorySnapshot {
            stores: vec![MemoryStoreRow {
                key: "personal".into(),
                meta: r#"{"next":5}"#.into(),
            }],
            entries: vec![
                // Cross-kind collision: remote 'knowledge' id=1 (with sibling nth=0 and nth=1)
                // collides with local 'rule' id=1 in the same store's shared Held.next space.
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "knowledge".into(),
                    id: 1,
                    nth: 0,
                    pos: 0,
                    body: json!({"id": 1, "text": "Remote knowledge row 0", "at": 2000})
                        .to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(2000),
                },
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "knowledge".into(),
                    id: 1,
                    nth: 1,
                    pos: 1,
                    body: json!({"id": 1, "text": "Remote knowledge row 1", "at": 2000})
                        .to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(2000),
                },
                // Same-ms, same-agent, DIFFERENT text: must NOT falsely merge into local id=2!
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "rule".into(),
                    id: 3,
                    nth: 0,
                    pos: 2,
                    body: json!({
                        "id": 3,
                        "text": "Second distinct entry at same ms",
                        "at": 5000,
                        "agent": "agent-a"
                    })
                    .to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(5000),
                },
            ],
            memory_edges: Vec::new(),
            sources: vec![
                // Duplicate hash + same acl_fingerprint -> skipped, chunks must remap to src-local-1!
                MemorySourceRow {
                    source_id: "src-remote-dup".into(),
                    store_key: "personal".into(),
                    org_id: None,
                    kind: "note".into(),
                    title: "Doc 1 dup".into(),
                    author: None,
                    canonical_url: None,
                    published_at: None,
                    ingested_at: 2000,
                    content_sha256: "hash-dup".into(),
                    acl_fingerprint: "acl-1".into(),
                    trust_class: "internal_authored".into(),
                    raw_text_zstd_b64: String::new(),
                    raw_chars: 10,
                    raw_bytes: 10,
                    metadata_json: "{}".into(),
                    topics_json: "[]".into(),
                    distill_status: "distilled".into(),
                    last_mined_at: None,
                    archived_at: None,
                    deleted_at_ms: None,
                },
                // Same content_sha256 but DIFFERENT v6 acl_fingerprint -> MUST coexist!
                MemorySourceRow {
                    source_id: "src-remote-acl2".into(),
                    store_key: "personal".into(),
                    org_id: None,
                    kind: "note".into(),
                    title: "Doc 1 under acl-2".into(),
                    author: None,
                    canonical_url: None,
                    published_at: None,
                    ingested_at: 2000,
                    content_sha256: "hash-dup".into(),
                    acl_fingerprint: "acl-2".into(),
                    trust_class: "internal_authored".into(),
                    raw_text_zstd_b64: String::new(),
                    raw_chars: 10,
                    raw_bytes: 10,
                    metadata_json: "{}".into(),
                    topics_json: "[]".into(),
                    distill_status: "distilled".into(),
                    last_mined_at: None,
                    archived_at: None,
                    deleted_at_ms: None,
                },
            ],
            source_chunks: vec![MemorySourceChunkRow {
                chunk_id: "chk-remapped-1".into(),
                source_id: "src-remote-dup".into(),
                store_key: "personal".into(),
                org_id: None,
                chunk_index: 0,
                char_start: 0,
                char_end: 10,
                anchor_label: None,
                context_header: "Doc 1".into(),
                body: "Shared doc".into(),
            }],
        },
        boards: Default::default(),
        chat_goals: None,
        workspace: None,
        sessions: Vec::new(),
        pages: Vec::new(),
        search_manifest_zstd_b64: String::new(),
        trigger_state: None,
    };

    hydrate_brain(dir.path(), &snap).expect("hydrate without FK rollback");

    let conn = Connection::open(&db_path).unwrap();
    // 1. Both sibling rows of remote knowledge must share the SAME remapped ID != 1.
    let mut stmt = conn
        .prepare(
            "SELECT id, nth FROM entries WHERE key='personal' AND kind='knowledge' ORDER BY nth",
        )
        .unwrap();
    let k_rows: Vec<(i64, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(k_rows.len(), 2);
    assert_ne!(
        k_rows[0].0, 1,
        "remote knowledge must remap off ID 1 occupied by local rule"
    );
    assert_eq!(
        k_rows[0].0, k_rows[1].0,
        "sibling (id, nth) rows must remap together to the same ID"
    );
    assert_eq!((k_rows[0].1, k_rows[1].1), (0, 1));

    // 2. Same-ms distinct entries must BOTH exist (zero false identity merge).
    let same_ms_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entries WHERE key='personal' AND kind='rule' AND updated_at_ms=5000",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        same_ms_count, 2,
        "distinct entries written in same ms by same agent must not falsely merge"
    );

    // 3. Remapped source_chunk points to src-local-1 (no FK error) and acl-2 source coexists.
    let chunk_parent: String = conn
        .query_row(
            "SELECT source_id FROM source_chunks WHERE chunk_id='chk-remapped-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(chunk_parent, "src-local-1");

    let src_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        src_count, 2,
        "src-local-1 (acl-1) and src-remote-acl2 (acl-2) must both exist; dup skipped"
    );
}

#[test]
fn audit_p1_2_reload_hydrated_core_state_preserves_workspace_and_reloads_chat_goals() {
    use crate::cloud_state::brain::{hydrate_brain, BrainSnapshot, MemorySnapshot};
    use crate::cloud_state::sync::reload_hydrated_core_state;
    use crate::server::part::Part;
    use crate::server::{Core, ServerCore};
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_remote::server::workspace_state::WorkspaceParts;

    let dir = TempDir::new().unwrap();
    let local_proj_path = dir.path().join("my-repo");
    std::fs::create_dir_all(&local_proj_path).unwrap();
    let local_proj_str = local_proj_path.to_string_lossy().to_string();

    // Seed local workspace.json before constructing Core so Core loads it into RAM.
    std::fs::write(
        dir.path().join("workspace.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 8,
            "spaces": [{"id": "sp-local", "name": "Local"}],
            "projects": [{
                "id": "proj-my-repo",
                "name": "my-repo",
                "path": local_proj_str,
                "pinned": false
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    let core = Core::new(Default::default(), Some(dir.path())).expect("core");

    // Hydrate remote workspace.json (portable fields + foreign path) AND chat-goals.json.
    let snap = BrainSnapshot {
        schema_version: crate::cloud_state::BRAIN_SCHEMA_VERSION,
        scope_id: "personal:usr_p1_2".into(),
        captured_at_ms: 1_735_004_000_000,
        memory: MemorySnapshot::default(),
        boards: Default::default(),
        chat_goals: Some(json!({
            "agent-hydrated-1": {
                "goal": {
                    "project": "my-repo",
                    "card": 42,
                    "name": "Ship Wave 2 Track 3B cleanly",
                    "began": 1_735_004_000_000u64,
                    "stepsDone": 2,
                    "undoable": false,
                    "unshown": false
                },
                "at": 1_735_004_000_000u64
            }
        })),
        workspace: Some(json!({
            "version": 8,
            "permissionMode": "auto",
            "spaces": [
                {"id": "sp-local", "name": "Local"},
                {"id": "sp-remote", "name": "Remote Space"}
            ],
            "modelPicks": {"claude": {"model": "claude-opus-4-6"}},
            "recentModels": {"claude": [{"model": "claude-opus-4-6"}]},
            "projects": [{
                "id": "proj-my-repo",
                "name": "my-repo",
                "path": "/home/remote-linux/my-repo",
                "space": "sp-remote",
                "worktreeDefault": true,
                "pinned": true
            }]
        })),
        sessions: Vec::new(),
        pages: Vec::new(),
        search_manifest_zstd_b64: String::new(),
        trigger_state: None,
    };

    let report = hydrate_brain(dir.path(), &snap).expect("hydrate");
    assert!(report.hydrated_workspace);
    assert!(report.hydrated_chat_goals);

    let summary = reload_hydrated_core_state(&core, dir.path(), &report);
    assert!(summary.workspace_spaces_added >= 1);
    assert!(summary.workspace_projects_updated >= 1);
    assert_eq!(summary.chat_goals_reloaded, 1);

    // Flush workspace to disk and confirm hydrated portable fields were NOT clobbered by stale RAM!
    core.workspaces().flush();
    let disk_ws: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("workspace.json")).unwrap()).unwrap();
    assert_eq!(
        disk_ws.get("permissionMode").and_then(Value::as_str),
        Some("auto"),
        "hydrated permissionMode must survive reload + flush without clobber"
    );
    assert_eq!(
        disk_ws
            .get("modelPicks")
            .and_then(|v| v.get("claude"))
            .and_then(|v| v.get("model"))
            .and_then(Value::as_str),
        Some("claude-opus-4-6"),
        "hydrated modelPicks must survive reload + flush"
    );
    let projects = disk_ws.get("projects").and_then(Value::as_array).unwrap();
    let my_repo = projects
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some("my-repo"))
        .expect("my-repo present");
    assert_eq!(
        my_repo.get("path").and_then(Value::as_str),
        Some(local_proj_str.as_str()),
        "host-local project path must stay intact"
    );
    assert_eq!(
        my_repo.get("space").and_then(Value::as_str),
        Some("sp-remote"),
        "hydrated project space must be loaded in RAM and preserved on disk"
    );
    assert_eq!(
        my_repo.get("worktreeDefault").and_then(Value::as_bool),
        Some(true),
        "hydrated worktreeDefault must be preserved"
    );

    // Chat goals must be live in RAM immediately without restart.
    let goal = core
        .boards()
        .chat_goal_snapshot("agent-hydrated-1")
        .expect("hydrated chat goal in live RAM");
    assert_eq!(goal.0, "my-repo");
    assert_eq!(goal.1, 42);
    assert_eq!(goal.2, "Ship Wave 2 Track 3B cleanly");
}

#[tokio::test]
async fn audit_p1_3_multi_server_meta_isolation_and_no_post_pull_reupload() {
    use sikemux_remote::server::cloud_state::{LocalCloudStateMeta, ScopeMemberRole};

    let server_a = MockCloudStateServer::new();
    let server_b = MockCloudStateServer::new();
    let api_a: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server_a.client_for("usr_shared"));
    let api_b: Arc<dyn sikemux_remote::server::cloud_state::CloudStateApi> =
        Arc::new(server_b.client_for("usr_shared"));

    let host_src = TempDir::new().unwrap();
    let host_dst = TempDir::new().unwrap();
    let sec_a = MemorySecretStore::new();
    let sec_b = MemorySecretStore::new();

    let srv_a = "srv_aaaaaaaaaaaaaaaa";
    let srv_b = "srv_bbbbbbbbbbbbbbbb";

    let enrolled_a = enroll_first_host(
        api_a.as_ref(),
        &sec_a,
        srv_a,
        "usr_shared",
        &device_key(0xC1),
        None,
    )
    .await
    .unwrap();
    let enrolled_b = enroll_first_host(
        api_b.as_ref(),
        &sec_b,
        srv_b,
        "usr_shared",
        &device_key(0xC2),
        None,
    )
    .await
    .unwrap();

    server_a.set_scope_members(
        "org:acme",
        vec![("usr_shared".into(), ScopeMemberRole::Owner)],
        "usr_shared",
    );
    server_b.set_scope_members(
        "org:acme",
        vec![("usr_shared".into(), ScopeMemberRole::Owner)],
        "usr_shared",
    );

    // Seed host_src with distinct org:acme rows for srv_a and srv_b.
    seed_memory_sqlite(host_src.path(), false);
    {
        let conn = Connection::open(host_src.path().join("memory.sqlite3")).unwrap();
        for (srv, label) in [(srv_a, "Rule on Server A"), (srv_b, "Rule on Server B")] {
            let store = format!("org:{srv}/acme");
            conn.execute(
                "INSERT INTO stores (key, meta) VALUES (?1, '{\"next\":2}')",
                params![&store],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
                 VALUES (?1, 'rule', 1, 0, 0, ?2, 1735005000000)",
                params![&store, json!({"id": 1, "text": label}).to_string()],
            )
            .unwrap();
        }
    }

    let mut scopes_a = ScopeKeyManager::new(enrolled_a.session.clone());
    scopes_a
        .create_initial_shared_epoch(api_a.as_ref(), "org:acme", &["usr_shared".to_owned()], None)
        .await
        .unwrap();
    let mut scopes_b = ScopeKeyManager::new(enrolled_b.session.clone());
    scopes_b
        .create_initial_shared_epoch(api_b.as_ref(), "org:acme", &["usr_shared".to_owned()], None)
        .await
        .unwrap();

    let engine_a_src = CloudStateSyncEngine::new(
        api_a.clone(),
        scopes_a,
        host_src.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id(srv_a);
    let engine_b_src = CloudStateSyncEngine::new(
        api_b.clone(),
        scopes_b,
        host_src.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id(srv_b);

    // Push once to server A (v1) and twice to server B (v1 -> v2) from the SAME data_dir!
    engine_a_src.sync_brain("org:acme").await.unwrap();
    engine_b_src.sync_brain("org:acme").await.unwrap();
    {
        let conn = Connection::open(host_src.path().join("memory.sqlite3")).unwrap();
        let store_b = format!("org:{srv_b}/acme");
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES (?1, 'rule', 2, 0, 1, ?2, 1735005100000)",
            params![
                &store_b,
                json!({"id": 2, "text": "Second rule on Server B"}).to_string(),
            ],
        )
        .unwrap();
    }
    engine_b_src.sync_brain("org:acme").await.unwrap();

    // Verify LocalCloudStateMeta keeps srv_a (v1) and srv_b (v2) isolated under distinct keys.
    let meta = LocalCloudStateMeta::load(host_src.path());
    let obj_id = sikemux_remote::server::cloud_state::brain_object_id("org:acme");
    assert_eq!(
        meta.object_versions
            .get(&LocalCloudStateMeta::scoped_key(srv_a, &obj_id))
            .copied(),
        Some(1)
    );
    assert_eq!(
        meta.object_versions
            .get(&LocalCloudStateMeta::scoped_key(srv_b, &obj_id))
            .copied(),
        Some(2)
    );

    // Verify clean no-local-delta pull on host_dst followed by sync_brain skips redundant re-upload!
    let engine_a_dst = CloudStateSyncEngine::new(
        api_a.clone(),
        ScopeKeyManager::new(enrolled_a.session),
        host_dst.path().to_path_buf(),
        SyncPolicy::default(),
    )
    .with_server_id(srv_a);
    match engine_a_dst.pull_and_merge_brain("org:acme").await.unwrap() {
        super::PullMergeOutcome::Merged { .. } => {}
        other => panic!("expected Merged on clean pull, got {other:?}"),
    }
    match engine_a_dst.sync_brain("org:acme").await.unwrap() {
        BrainSyncOutcome::SkippedUnchanged { .. } => {}
        other => panic!(
            "clean pull with zero local edits must NOT re-upload on next sync_brain; got {other:?}"
        ),
    }
}

#[test]
fn audit_p1_4_and_p2_board_renumber_dedup_foreign_paths_fts_and_mail_trigger_gate() {
    use crate::cloud_state::brain::{
        capture_brain_for_server, hydrate_brain, is_foreign_os_path_for, merge_board_json,
        BrainSnapshot, MemoryEntryRow, MemorySnapshot, MemoryStoreRow,
    };

    // P1-4: Renumbered card dedup (match by cardId before integer id) + foreign path sanitization
    // on newly inserted cards AND fresh boards (local = None).
    let local_board = json!({
        "cards": [
            {
                "id": 42,
                "cardId": "card-stable-uuid-1",
                "title": "Old title",
                "updatedAt": 1000,
                "cwd": "/Users/local/my-repo"
            }
        ]
    });
    let remote_board = json!({
        "cards": [
            {
                "id": 7,
                "cardId": "card-stable-uuid-1",
                "title": "Updated title from remote",
                "updatedAt": 2000,
                "cwd": "/home/remote-linux/my-repo"
            },
            {
                "id": 8,
                "cardId": "card-stable-uuid-2",
                "title": "Brand new remote card",
                "updatedAt": 2000,
                "folder": "/home/remote-linux/other",
                "cwd": "C:\\Users\\remote\\other",
                "worktree": "/home/remote-linux/wt"
            }
        ]
    });

    let merged = merge_board_json(Some(&local_board), &remote_board);
    let cards = merged.get("cards").and_then(Value::as_array).unwrap();
    assert_eq!(
        cards.len(),
        2,
        "renumbered card with same cardId must update in place, not duplicate"
    );
    let card1 = cards
        .iter()
        .find(|c| c.get("cardId").and_then(Value::as_str) == Some("card-stable-uuid-1"))
        .unwrap();
    assert_eq!(
        card1.get("title").and_then(Value::as_str),
        Some("Updated title from remote")
    );
    let card2 = cards
        .iter()
        .find(|c| c.get("cardId").and_then(Value::as_str) == Some("card-stable-uuid-2"))
        .unwrap();
    assert!(
        card2.get("folder").is_none()
            && card2.get("cwd").is_none()
            && card2.get("worktree").is_none(),
        "foreign OS paths on newly inserted remote card must be stripped"
    );

    // Fresh board (local = None) must ALSO sanitize foreign paths!
    let fresh_merged = merge_board_json(None, &remote_board);
    let fresh_cards = fresh_merged.get("cards").and_then(Value::as_array).unwrap();
    for card in fresh_cards {
        assert!(
            card.get("folder").is_none()
                && card.get("cwd").is_none()
                && card.get("worktree").is_none(),
            "foreign OS paths must be stripped even on fresh board hydration"
        );
    }

    // P2-2: Windows other-user home path detection.
    assert!(
        is_foreign_os_path_for(
            "C:\\Users\\alice\\proj\\sikemux",
            "windows",
            Some("C:\\Users\\bob")
        ),
        "Windows other-user C:\\Users\\alice path must be flagged foreign for bob"
    );
    assert!(
        !is_foreign_os_path_for(
            "C:\\Users\\bob\\proj\\sikemux",
            "windows",
            Some("C:\\Users\\bob")
        ),
        "Windows own-user path must be allowed"
    );

    // P2-1: Non-live entries (retired, superseded, stale, receipt) must be excluded from entries_fts.
    let dir = TempDir::new().unwrap();
    let snap = BrainSnapshot {
        schema_version: crate::cloud_state::BRAIN_SCHEMA_VERSION,
        scope_id: "personal:usr_p2".into(),
        captured_at_ms: 9000,
        memory: MemorySnapshot {
            stores: vec![MemoryStoreRow {
                key: "personal".into(),
                meta: r#"{"next":6}"#.into(),
            }],
            entries: vec![
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "rule".into(),
                    id: 1,
                    nth: 0,
                    pos: 0,
                    body: json!({"id": 1, "text": "live_fts_sentinel_alpha"}).to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(9000),
                },
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "decision".into(),
                    id: 2,
                    nth: 0,
                    pos: 1,
                    body: json!({"id": 2, "text": "retired_fts_sentinel_beta", "retired": "2026-12-30"})
                        .to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(9000),
                },
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "rule".into(),
                    id: 3,
                    nth: 0,
                    pos: 2,
                    body: json!({"id": 3, "text": "superseded_fts_sentinel_gamma", "superseded_by": 1})
                        .to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(9000),
                },
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "knowledge".into(),
                    id: 4,
                    nth: 0,
                    pos: 3,
                    body: json!({"id": 4, "text": "stale_fts_sentinel_delta", "stale": "2026-12-30"})
                        .to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(9000),
                },
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "receipt".into(),
                    id: 5,
                    nth: 0,
                    pos: 4,
                    body: json!({"id": 5, "text": "receipt_fts_sentinel_epsilon"}).to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(9000),
                },
            ],
            memory_edges: Vec::new(),
            sources: Vec::new(),
            source_chunks: Vec::new(),
        },
        boards: Default::default(),
        chat_goals: None,
        workspace: None,
        sessions: Vec::new(),
        pages: Vec::new(),
        search_manifest_zstd_b64: String::new(),
        trigger_state: None,
    };
    hydrate_brain(dir.path(), &snap).expect("hydrate p2_1");
    let conn = Connection::open(dir.path().join("memory.sqlite3")).unwrap();
    let fts_hits = |term: &str| -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM entries_fts WHERE entries_fts MATCH ?1",
            params![term],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(fts_hits("live_fts_sentinel_alpha"), 1);
    assert_eq!(fts_hits("retired_fts_sentinel_beta"), 0);
    assert_eq!(fts_hits("superseded_fts_sentinel_gamma"), 0);
    assert_eq!(fts_hits("stale_fts_sentinel_delta"), 0);
    assert_eq!(fts_hits("receipt_fts_sentinel_epsilon"), 0);
    drop(conn);

    // P2-3: Personal mail trigger cursors must NEVER leak into Scope::SharedOrg snapshots.
    std::fs::write(
        dir.path().join("mail-trigger-state.json"),
        serde_json::to_vec(&json!({
            "accounts": {
                "gmail:me@personal.example": {
                    "gmailHistoryId": "9999",
                    "updatedAtMs": 1_735_006_000_000u64
                }
            },
            "seenKeys": {}
        }))
        .unwrap(),
    )
    .unwrap();
    let personal_snap = capture_brain_for_server(
        dir.path(),
        sikemux_accounts::CLOUD_SERVER_ID,
        "personal:usr_p2",
        Scope::Personal,
        &Redactor::new(Scope::Personal, None, Vec::new()),
    )
    .unwrap();
    assert!(
        personal_snap
            .trigger_state
            .as_ref()
            .and_then(|t| t.mail.as_ref())
            .is_some(),
        "personal capture should include personal mail trigger state"
    );

    let shared_snap = capture_brain_for_server(
        dir.path(),
        sikemux_accounts::CLOUD_SERVER_ID,
        "org:acme",
        Scope::SharedOrg,
        &Redactor::new(Scope::SharedOrg, None, Vec::new()),
    )
    .unwrap();
    assert!(
        shared_snap
            .trigger_state
            .as_ref()
            .and_then(|t| t.mail.as_ref())
            .is_none(),
        "shared org capture must NEVER include personal mail trigger cursors"
    );
}

#[test]
fn p1_1_hydrate_memory_sqlite_isolates_topic_card_hashes_and_receipt_seqs() {
    use crate::cloud_state::brain::{
        hydrate_brain, BrainSnapshot, MemoryEntryRow, MemorySnapshot, MemoryStoreRow,
    };
    use rusqlite::{params, Connection};

    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("memory.sqlite3");

    // Seed local DB using canonical v6 schema with:
    // - store `personal` (`next = 3`)
    // - rule #1, knowledge #2
    // - a `topic_card` row with a 63-bit SHA-256 hash ID (~4.6e18)
    // - a `receipt` row with `seq = 1` (same integer as rule #1!)
    const TOPIC_CARD_HASH_ID: i64 = 4_611_686_018_427_387_904;
    {
        let conn = Connection::open(&db_path).unwrap();
        crate::server::memory::db::create_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO stores (key, meta) VALUES ('personal', ?1)",
            params![r#"{"next":3}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries (key, kind, id, nth, pos, body, updated_at_ms)
             VALUES
               ('personal', 'rule', 1, 0, 0, ?1, 2000),
               ('personal', 'knowledge', 2, 0, 1, ?2, 2000),
               ('personal', 'topic_card', ?3, 0, 0, ?4, 2000),
               ('personal', 'receipt', 1, 0, 0, ?5, 2000)",
            params![
                json!({"id": 1, "syncId": "local-rule-1", "text": "Local rule one"}).to_string(),
                json!({"id": 2, "syncId": "local-know-2", "text": "Local knowledge two"})
                    .to_string(),
                TOPIC_CARD_HASH_ID,
                json!({
                    "cardId": "card-local-hash",
                    "title": "Local Topic Card",
                    "text": "Stored with 63-bit hash ID"
                })
                .to_string(),
                json!({"seq": 1, "at": 2000, "note": "Local receipt seq 1"}).to_string(),
            ],
        )
        .unwrap();
    }

    // Hydrate a remote snapshot containing:
    // - colliding rule #1, colliding knowledge #2, colliding decision #1
    // - a remote `topic_card` with another 63-bit hash ID
    // - a newer update to `receipt` seq=1 and a new `receipt` seq=2 (same integer as knowledge #2!)
    const REMOTE_TOPIC_CARD_HASH_ID: i64 = 6_123_456_789_012_345_678;
    let snap = BrainSnapshot {
        schema_version: crate::cloud_state::BRAIN_SCHEMA_VERSION,
        scope_id: "personal:usr_p1_1".into(),
        captured_at_ms: 5000,
        memory: MemorySnapshot {
            stores: vec![MemoryStoreRow {
                key: "personal".into(),
                meta: r#"{"next":3}"#.into(),
            }],
            entries: vec![
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "topic_card".into(),
                    id: REMOTE_TOPIC_CARD_HASH_ID,
                    nth: 0,
                    pos: 0,
                    body: json!({
                        "cardId": "card-remote-hash",
                        "title": "Remote Topic Card",
                        "text": "Remote card with 63-bit hash ID"
                    })
                    .to_string(),
                    entry_subtype: Some("topic_card".into()),
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(5000),
                },
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "receipt".into(),
                    id: 1,
                    nth: 0,
                    pos: 0,
                    body: json!({"seq": 1, "at": 5000, "note": "Updated receipt seq 1"})
                        .to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(5000),
                },
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "receipt".into(),
                    id: 2,
                    nth: 0,
                    pos: 1,
                    body: json!({"seq": 2, "at": 5000, "note": "Remote receipt seq 2"}).to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(5000),
                },
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "rule".into(),
                    id: 1,
                    nth: 0,
                    pos: 0,
                    body: json!({"id": 1, "syncId": "remote-rule-1", "text": "Remote rule one"})
                        .to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(5000),
                },
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "knowledge".into(),
                    id: 2,
                    nth: 0,
                    pos: 1,
                    body: json!({
                        "id": 2,
                        "syncId": "remote-know-2",
                        "text": "Remote knowledge two"
                    })
                    .to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(5000),
                },
                MemoryEntryRow {
                    key: "personal".into(),
                    kind: "decision".into(),
                    id: 1,
                    nth: 0,
                    pos: 2,
                    body: json!({
                        "id": 1,
                        "syncId": "remote-dec-1",
                        "text": "Remote decision one"
                    })
                    .to_string(),
                    entry_subtype: None,
                    source_refs_json: None,
                    topics_json: None,
                    review_after: None,
                    deleted_at_ms: None,
                    updated_at_ms: Some(5000),
                },
            ],
            memory_edges: Vec::new(),
            sources: Vec::new(),
            source_chunks: Vec::new(),
        },
        boards: Default::default(),
        chat_goals: None,
        workspace: None,
        sessions: Vec::new(),
        pages: Vec::new(),
        search_manifest_zstd_b64: String::new(),
        trigger_state: None,
    };

    hydrate_brain(dir.path(), &snap).expect("hydrate p1_1");

    let conn = Connection::open(&db_path).unwrap();
    // 1. stores.meta.next must stay small and sequential (6), NEVER poisoned by 63-bit hashes.
    let meta_raw: String = conn
        .query_row(
            "SELECT meta FROM stores WHERE key = 'personal'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let meta: Value = serde_json::from_str(&meta_raw).unwrap();
    let next_val = meta.get("next").and_then(Value::as_i64).unwrap();
    assert_eq!(
        next_val, 6,
        "stores.meta.next must be small and sequential (5 shared entries -> next=6), got {next_val}"
    );

    // 2. Shared rule/knowledge/decision entries must have 5 unique small IDs (1..=5).
    let mut stmt = conn
        .prepare(
            "SELECT kind, id, body FROM entries
             WHERE key = 'personal' AND kind IN ('rule', 'knowledge', 'decision')
             ORDER BY id",
        )
        .unwrap();
    let shared_rows: Vec<(String, i64, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let shared_ids: Vec<i64> = shared_rows.iter().map(|(_, id, _)| *id).collect();
    assert_eq!(shared_ids, vec![1, 2, 3, 4, 5]);

    // 3. Receipt rows must remain keyed by their own `seq` (1 and 2) without colliding with
    //    rule #1 or knowledge #2 and without rewriting `"seq"`.
    let mut rstmt = conn
        .prepare(
            "SELECT id, body FROM entries WHERE key = 'personal' AND kind = 'receipt' ORDER BY id",
        )
        .unwrap();
    let receipts: Vec<(i64, Value)> = rstmt
        .query_map([], |r| {
            let body: String = r.get(1)?;
            Ok((r.get(0)?, serde_json::from_str(&body).unwrap()))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[0].0, 1);
    assert_eq!(receipts[0].1.get("seq").and_then(Value::as_i64), Some(1));
    assert_eq!(
        receipts[0].1.get("note").and_then(Value::as_str),
        Some("Updated receipt seq 1")
    );
    assert_eq!(receipts[1].0, 2);
    assert_eq!(receipts[1].1.get("seq").and_then(Value::as_i64), Some(2));
    assert_eq!(
        receipts[1].1.get("note").and_then(Value::as_str),
        Some("Remote receipt seq 2")
    );

    // 4. Both 63-bit topic_card rows must remain preserved untouched.
    let card_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entries WHERE key = 'personal' AND kind = 'topic_card'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(card_count, 2);
}
