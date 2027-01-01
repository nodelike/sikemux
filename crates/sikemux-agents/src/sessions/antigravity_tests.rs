use super::*;

fn write_summaries(root: &Path, child: &str, status: &str, killed: bool, not_fully_idle: bool) {
    let conn = Connection::open(root.join("conversation_summaries.db")).expect("summaries db");
    conn.execute(
        "CREATE TABLE IF NOT EXISTS conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                killed INTEGER NOT NULL,
                not_fully_idle INTEGER NOT NULL
            )",
        [],
    )
    .expect("create summaries");
    conn.execute(
        "INSERT OR REPLACE INTO conversation_summaries (conversation_id, status, killed, not_fully_idle)
             VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![child, status, i64::from(killed), i64::from(not_fully_idle)],
    )
    .expect("insert summary");
}

fn write_steps(root: &Path, child: &str, rows: &[(i64, i64, i64)]) {
    let dir = root.join("conversations");
    std::fs::create_dir_all(&dir).expect("conversations dir");
    let conn = Connection::open(dir.join(format!("{child}.db"))).expect("steps db");
    conn.execute(
        "CREATE TABLE IF NOT EXISTS steps (
                idx INTEGER PRIMARY KEY,
                step_type INTEGER NOT NULL,
                status INTEGER NOT NULL
            )",
        [],
    )
    .expect("create steps");
    conn.execute("DELETE FROM steps", []).expect("clear steps");
    for &(idx, step_type, status) in rows {
        conn.execute(
            "INSERT INTO steps (idx, step_type, status) VALUES (?1, ?2, ?3)",
            [idx, step_type, status],
        )
        .expect("insert step");
    }
}

#[test]
fn subagent_stays_working_when_summary_is_overwritten_idle_mid_run() {
    let temp = tempfile::tempdir().expect("tempdir");
    let child = "314e78d0-72a1-4bbd-a65f-67af89fdfefb";
    write_summaries(temp.path(), child, "CASCADE_RUN_STATUS_IDLE", false, false);

    write_steps(
        temp.path(),
        child,
        &[(48, 15, 3), (49, 132, 3), (50, 132, 3)],
    );
    assert_eq!(subagent_run_in(temp.path(), child), SubagentRun::Working);

    write_steps(
        temp.path(),
        child,
        &[(48, 15, 3), (49, 132, 3), (50, 132, 3), (51, 15, 8)],
    );
    assert_eq!(subagent_run_in(temp.path(), child), SubagentRun::Working);
}

#[test]
fn subagent_finishes_only_at_done_planner_step_and_detects_cancel_or_error() {
    let temp = tempfile::tempdir().expect("tempdir");
    let child = "314e78d0-72a1-4bbd-a65f-67af89fdfefb";
    write_summaries(temp.path(), child, "CASCADE_RUN_STATUS_IDLE", false, false);

    write_steps(temp.path(), child, &[(85, 132, 3), (86, 15, 3)]);
    assert_eq!(
        subagent_run_in(temp.path(), child),
        SubagentRun::Idle {
            last_step: Some(86)
        }
    );

    write_summaries(temp.path(), child, "CASCADE_RUN_STATUS_IDLE", false, true);
    assert_eq!(subagent_run_in(temp.path(), child), SubagentRun::Working);

    write_summaries(temp.path(), child, "CASCADE_RUN_STATUS_IDLE", false, false);
    write_steps(temp.path(), child, &[(30, 132, 3), (31, 132, 6)]);
    assert_eq!(subagent_run_in(temp.path(), child), SubagentRun::Killed);

    write_steps(temp.path(), child, &[(10, 17, 3)]);
    assert_eq!(subagent_run_in(temp.path(), child), SubagentRun::Failed);
}

#[test]
fn sessions_skip_agent_message_previews_when_title_is_empty() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    conn.execute_batch(
        "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT,
                preview TEXT,
                last_modified_time TEXT,
                workspace_uris TEXT,
                parent_conversation_id TEXT,
                killed INTEGER,
                step_count INTEGER
            );",
    )
    .expect("create table");
    let insert = |id: &str, title: &str, preview: &str, at: &str| {
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, ?2, ?3, ?4, ?5, '', 0, 1)",
            rusqlite::params![id, title, preview, at, r#"["file:///repo"]"#],
        )
        .expect("insert row");
    };
    insert(
        "45c9d03f-9936-48a4-899b-73a74e83fcbf",
        "",
        r#"<agent-message from="@Chief" agent-id="agent-1" cli="antigravity" note="@Chief started you"#,
        "2026-11-30 13:14:21+00:00",
    );
    insert(
        "1f8a5a0b-0d2f-46bc-99c9-e5227d516d30",
        "Fixing Agent Message Leaks",
        r#"<agent-message from="@Chief" agent-id="agent-1" cli="antigravity" note="...">"#,
        "2026-11-30 13:13:00+00:00",
    );
    insert(
        "27707833-7c0b-4fab-b0e0-1e9b16ac2926",
        "",
        "Fix the sidebar width",
        "2026-11-30 13:12:00+00:00",
    );

    let found = sessions_in(&conn, Some(&["/repo"]));
    let titles: Vec<(&str, &str)> = found
        .iter()
        .map(|row| (row.session.id.as_str(), row.session.title.as_str()))
        .collect();
    assert_eq!(
        titles,
        vec![
            ("45c9d03f-9936-48a4-899b-73a74e83fcbf", "45c9d03f-9936"),
            (
                "1f8a5a0b-0d2f-46bc-99c9-e5227d516d30",
                "Fixing Agent Message Leaks",
            ),
            (
                "27707833-7c0b-4fab-b0e0-1e9b16ac2926",
                "Fix the sidebar width",
            ),
        ]
    );
}

fn pb_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn pb_bytes(field: u64, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    pb_varint(&mut out, (field << 3) | 2);
    pb_varint(&mut out, data.len() as u64);
    out.extend_from_slice(data);
    out
}

#[test]
fn error_line_decodes_protobuf_without_leaking_length_or_trailing_fields() {
    let invalid_arg = "INVALID_ARGUMENT (code 400): Request contains an invalid argument.";
    assert_eq!(invalid_arg.len(), 0x42); // ASCII 'B'

    let mut detail = Vec::new();
    detail.extend(pb_bytes(1, b"Agent execution terminated due to error."));
    detail.extend(pb_bytes(2, invalid_arg.as_bytes()));
    detail.extend(pb_bytes(6, b"53b6d24a-dba4-4a5b-b938-b7285b2e3e22-700"));
    detail.extend(pb_bytes(9, invalid_arg.as_bytes()));
    let payload = pb_bytes(24, &pb_bytes(3, &detail));
    assert_eq!(error_line(&payload), invalid_arg);

    let model_out = "model output error: model output must contain either output text or tool calls, these cannot both be empty, please try again";
    assert_eq!(model_out.len(), 0x7c); // ASCII '|'
    let mut model_detail = Vec::new();
    model_detail.extend(pb_bytes(1, b"Model produced invalid output."));
    model_detail.extend(pb_bytes(2, model_out.as_bytes()));
    let model_payload = pb_bytes(24, &pb_bytes(3, &model_detail));
    assert_eq!(error_line(&model_payload), model_out);

    let unavailable = "API error (attempt 1): transport error (Unavailable, HTTP 503): No capacity available for model gemini-4-neon-high on the server: UNAVAILABLE (code 503): No capacity available for model gemini-4-neon-high on the server";
    let mut unavail_detail = Vec::new();
    unavail_detail.extend(pb_bytes(2, unavailable.as_bytes()));
    unavail_detail.extend(pb_bytes(
        6,
        b"da672788-b814-499d-b8bd-40a496961d3f-16530-2010",
    ));
    let unavail_payload = pb_bytes(24, &pb_bytes(3, &unavail_detail));
    assert_eq!(error_line(&unavail_payload), unavailable);

    // Truncated after field 2 (e.g. a huge stack trace in field 3 cut off at the SQLite read cap).
    let mut truncated_detail = pb_bytes(2, invalid_arg.as_bytes());
    truncated_detail.extend(pb_bytes(3, &[b'x'; 200]));
    let mut truncated_payload = pb_bytes(24, &pb_bytes(3, &truncated_detail));
    truncated_payload.truncate(truncated_payload.len() - 100);
    assert_eq!(error_line(&truncated_payload), invalid_arg);

    // Fallback when Antigravity changes outer field numbers still skips wire framing.
    let fallback_payload = pb_bytes(30, &pb_bytes(5, invalid_arg.as_bytes()));
    assert_eq!(error_line(&fallback_payload), invalid_arg);
}

#[test]
fn a_verification_required_error_keeps_googles_verify_link() {
    let said = "PERMISSION_DENIED (code 403): Verify your account to continue.";
    let url = "https://accounts.google.com/v3/signin/continue?plt=REDACTED&continue=https://developers.google.com/gemini-code-assist/auth/auth_success_gemini&sarp=1&scc=1&flowName=GlifWebSignIn&authuser";
    let info = format!(
        r#"{{"@type":"type.googleapis.com/google.rpc.ErrorInfo", "reason":"VALIDATION_REQUIRED", "domain":"cloudcode-pa.googleapis.com", "metadata":{{"validation_error_message":"Verify your account to continue.", "validation_learn_more_url":"https://support.google.com/accounts?p=al_alert", "validation_url":"{url}", "validation_url_link_text":"Verify your account"}}}}"#
    );
    let help = format!(
        r#"{{"@type":"type.googleapis.com/google.rpc.Help", "links":[{{"description":"Verify your account", "url":"{url}"}}]}}"#
    );
    let mut detail = Vec::new();
    detail.extend(pb_bytes(1, b"Verification Required"));
    detail.extend(pb_bytes(2, said.as_bytes()));
    detail.extend(pb_bytes(
        3,
        b"HTTP 403 Forbidden\nSherlog: \nTraceID: 0x40a43060192fcd54",
    ));
    detail.extend(pb_bytes(9, said.as_bytes()));
    detail.extend(pb_bytes(10, info.as_bytes()));
    detail.extend(pb_bytes(10, help.as_bytes()));
    let payload = pb_bytes(24, &pb_bytes(3, &detail));

    assert_eq!(error_line(&payload), said);
    assert_eq!(verify_url(&payload).as_deref(), Some(url));

    let other = pb_bytes(24, &pb_bytes(3, &pb_bytes(10, help.as_bytes())));
    assert_eq!(verify_url(&other), None);
}

#[test]
fn verify_url_rejects_non_accounts_google_hosts_and_preserves_query_params() {
    let valid = "https://accounts.google.com/v3/signin/continue?plt=REDACTED&continue=https://developers.google.com/gemini-code-assist/auth/auth_success_gemini&sarp=1&scc=1&flowName=GlifWebSignIn&authuser";
    assert_eq!(valid_verify_url(valid).as_deref(), Some(valid));
    assert_eq!(
        valid_verify_url("https://accounts.google.com/signin/continue?sarp=1&authuser=0")
            .as_deref(),
        Some("https://accounts.google.com/signin/continue?sarp=1&authuser=0")
    );

    for rejected in [
        "",
        "http://accounts.google.com/v3/signin/continue?plt=x",
        "https://evil.example/v3/signin/continue?plt=x",
        "https://accounts.google.com.evil.example/v3/signin/continue?plt=x",
        "https://evil@accounts.google.com/v3/signin/continue?plt=x",
        "https://accounts.google.com:8443/v3/signin/continue?plt=x",
        "https://accounts.google.com/",
        "https://accounts.google.com",
        "https://accounts.google.com/v3/signin/continue?plt=x#frag",
        "https://accounts.google.com/v3/signin/continue?plt=x\u{0007}",
        "https://accounts.google.com/v3/signin/continue?plt=x y",
    ] {
        assert_eq!(valid_verify_url(rejected), None, "must reject {rejected:?}");
    }

    let spoofed_info = r#"{"reason":"VALIDATION_REQUIRED","metadata":{"validation_url":"https://accounts.google.com.evil.example/signin?plt=1"}}"#;
    let spoofed_payload = pb_bytes(24, &pb_bytes(3, &pb_bytes(10, spoofed_info.as_bytes())));
    assert_eq!(verify_url(&spoofed_payload), None);
}

#[tokio::test]
async fn load_code_assist_fallback_recovers_valid_url_and_rejects_untrusted_hosts() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();

    let valid_url = "https://accounts.google.com/v3/signin/continue?plt=RECOVERED&authuser";
    let valid_body = serde_json::json!({
        "ineligibleTiers": [{
            "reasonCode": "VALIDATION_REQUIRED",
            "validationUrl": valid_url
        }]
    })
    .to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let body_clone = valid_body.clone();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut buf = [0u8; 2048];
        let n = socket.read(&mut buf).await.expect("read");
        let req = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(
            req.contains("authorization: Bearer ya29.test-token")
                || req.contains("Authorization: Bearer ya29.test-token"),
            "{req}"
        );
        let reply = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body_clone.len(),
            body_clone
        );
        socket.write_all(reply.as_bytes()).await.expect("write");
    });

    let endpoint = format!("http://{addr}/v1internal:loadCodeAssist");
    let recovered = load_code_assist_verify_url_at(
        &endpoint,
        "ya29.test-token",
        std::time::Duration::from_secs(2),
    )
    .await;
    server.await.expect("server");
    assert_eq!(recovered.as_deref(), Some(valid_url));

    let untrusted = serde_json::json!({
        "ineligibleTiers": [{
            "reasonCode": "VALIDATION_REQUIRED",
            "validationUrl": "https://evil.example/signin"
        }]
    });
    assert_eq!(parse_load_code_assist_verify_url(&untrusted), None);

    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("antigravity-cli")).expect("mkdir");
    std::fs::create_dir_all(dir.path().join("antigravity-acp")).expect("mkdir");
    std::fs::write(
        dir.path().join("antigravity-cli/antigravity-oauth-token"),
        r#"{"token":{"access_token":"expired"}}"#,
    )
    .expect("write expired");
    std::fs::write(
        dir.path().join("antigravity-acp/acp_token.json"),
        r#"{"access_token":"ya29.fallback"}"#,
    )
    .expect("write fallback");
    assert_eq!(
        oauth_access_token_in(dir.path()).as_deref(),
        Some("ya29.fallback")
    );
    std::fs::write(
        dir.path().join("antigravity-cli/antigravity-oauth-token"),
        r#"{"token":{"access_token":"ya29.primary"}}"#,
    )
    .expect("write primary");
    assert_eq!(
        oauth_access_token_in(dir.path()).as_deref(),
        Some("ya29.primary")
    );

    use base64::Engine as _;
    let encoded = format!(
        "go-keyring-base64:{}",
        base64::engine::general_purpose::STANDARD.encode(r#"{"token":{"access_token":"ya29.kc"}}"#)
    );
    assert_eq!(
        decode_go_keyring_secret(&encoded).as_deref(),
        Some(r#"{"token":{"access_token":"ya29.kc"}}"#)
    );
}

fn write_turn(conn: &Connection, rows: &[(i64, i64, &[u8], &[u8])]) {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS steps (
                idx INTEGER PRIMARY KEY,
                step_type INTEGER NOT NULL,
                metadata BLOB,
                step_payload BLOB
            )",
        [],
    )
    .expect("create steps");
    conn.execute("DELETE FROM steps", []).expect("clear steps");
    for &(idx, step_type, metadata, payload) in rows {
        conn.execute(
            "INSERT INTO steps (idx, step_type, metadata, step_payload) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![idx, step_type, metadata, payload],
        )
        .expect("insert step");
    }
}

/// Steps 8554 and 8555 of the chat that failed on 2026-12-09 at 13:24:46 UTC: Google streamed
/// a 5,578-token answer with six tool calls, then ended the stream in a 400.
#[test]
fn a_400_after_google_streamed_the_answer_reads_as_a_dropped_answer() {
    let metadata = include_bytes!("testdata/antigravity-dropped-answer-metadata.bin");
    let error = include_bytes!("testdata/antigravity-dropped-answer-error.bin");
    let conn = Connection::open_in_memory().expect("db");

    write_turn(
        &conn,
        &[
            (8553, 14, b"", b""),
            (8554, PLANNER_STEP, metadata, b""),
            (8555, ERROR_STEP, b"", error),
        ],
    );
    let dropped = turn_error_in(&conn, 8553).expect("error step");
    assert_eq!(
        dropped.said,
        "INVALID_ARGUMENT (code 400): Request contains an invalid argument."
    );
    assert!(dropped.after_answer);

    let refused_before_answering = pb_bytes(9, &pb_bytes(8, &pb_bytes(1, b"sessionID")));
    write_turn(
        &conn,
        &[
            (8553, 14, b"", b""),
            (8554, PLANNER_STEP, &refused_before_answering, b""),
            (8555, ERROR_STEP, b"", error),
        ],
    );
    assert!(!turn_error_in(&conn, 8553).expect("error step").after_answer);

    write_turn(
        &conn,
        &[(8553, 14, b"", b""), (8555, ERROR_STEP, b"", error)],
    );
    let pre_gen = turn_error_in(&conn, 8553).expect("error step");
    assert!(!pre_gen.after_answer);
    assert!(!pre_gen.had_response_id);
    assert!(!pre_gen.ran_tools);

    // Mid-turn 404 after an earlier planner step succeeded with a response_id and ran a tool.
    let not_found_text = "NOT_FOUND (code 404): Requested entity was not found.";
    let not_found_error = pb_bytes(24, &pb_bytes(3, &pb_bytes(2, not_found_text.as_bytes())));
    write_turn(
        &conn,
        &[
            (9000, USER_INPUT_STEP, b"", b""),
            (9001, PLANNER_STEP, metadata, b""),
            (9002, 132, b"", b""),
            (9003, PLANNER_STEP, &refused_before_answering, b""),
            (9004, ERROR_STEP, b"", &not_found_error),
        ],
    );
    let mid_turn_404 = turn_error_in(&conn, 8999).expect("mid-turn 404");
    assert_eq!(mid_turn_404.said, not_found_text);
    assert!(!mid_turn_404.after_answer);
    assert!(mid_turn_404.had_response_id);
    assert!(mid_turn_404.ran_tools);

    // Mid-turn SYSTEM checkpoint step (23) after an unanswered user input is detected by turn_log_in.
    write_turn(
        &conn,
        &[
            (173, PLANNER_STEP, metadata, b""),
            (174, USER_INPUT_STEP, b"", b""),
            (175, CHECKPOINT_STEP, b"", b""),
            (176, PLANNER_STEP, metadata, b""),
        ],
    );
    let compacted_turn = turn_log_in(&conn, 173);
    assert!(compacted_turn.compacted);
    assert_eq!(compacted_turn.error, None);
    assert_eq!(compacted_turn.last_step, 176);

    // Earlier checkpoint before `after` is not re-reported on subsequent turns.
    let next_turn = turn_log_in(&conn, 175);
    assert!(!next_turn.compacted);
    assert_eq!(next_turn.error, None);
    assert_eq!(next_turn.last_step, 176);
}

#[test]
fn enrich_verify_url_routes_bare_authuser_through_account_chooser_for_account_email() {
    let raw = "https://accounts.google.com/v3/signin/continue?plt=AKgnsTOKEN&continue=https://developers.google.com/gemini-code-assist/auth/auth_success_gemini&sarp=1&scc=1&flowName=GlifWebSignIn&authuser";
    let enriched =
        enrich_verify_url(raw, Some("king.ruby1423@gmail.com")).expect("enriched verify url");
    let chooser = url::Url::parse(&enriched).expect("parse chooser");
    assert_eq!(chooser.scheme(), "https");
    assert_eq!(chooser.host_str(), Some("accounts.google.com"));
    assert_eq!(chooser.path(), "/AccountChooser");

    let chooser_params: std::collections::HashMap<String, String> =
        chooser.query_pairs().into_owned().collect();
    assert_eq!(
        chooser_params.get("Email").map(String::as_str),
        Some("king.ruby1423@gmail.com")
    );
    let inner = url::Url::parse(chooser_params.get("continue").expect("continue param"))
        .expect("parse inner continue");
    assert_eq!(inner.path(), "/v3/signin/continue");
    let inner_params: std::collections::HashMap<String, String> =
        inner.query_pairs().into_owned().collect();
    assert_eq!(
        inner_params.get("plt").map(String::as_str),
        Some("AKgnsTOKEN")
    );
    assert_eq!(
        inner_params.get("authuser").map(String::as_str),
        Some("king.ruby1423@gmail.com")
    );
    assert_eq!(
        inner_params.get("continue").map(String::as_str),
        Some("https://developers.google.com/gemini-code-assist/auth/auth_success_gemini")
    );

    assert_eq!(enrich_verify_url(raw, None).as_deref(), Some(raw));
    assert_eq!(
        enrich_verify_url(raw, Some("not-an-email")).as_deref(),
        Some(raw)
    );
    assert_eq!(
        enrich_verify_url(
            "https://evil.example/v3/signin/continue?plt=1",
            Some("a@b.com")
        ),
        None
    );

    let already_chooser = "https://accounts.google.com/AccountChooser?continue=https%3A%2F%2Faccounts.google.com%2Fv3%2Fsignin%2Fcontinue%3Fplt%3D1";
    let with_email =
        enrich_verify_url(already_chooser, Some("king.ruby1423@gmail.com")).expect("chooser");
    assert!(with_email.contains("Email=king.ruby1423%40gmail.com"));

    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("antigravity-cli")).expect("mkdir");
    std::fs::write(
        dir.path().join("antigravity-cli/antigravity-oauth-token"),
        r#"{"token":{"access_token":"ya29.tok"},"id_token_email":"king.ruby1423@gmail.com"}"#,
    )
    .expect("write token");
    assert_eq!(
        oauth_account_email_in(dir.path()).as_deref(),
        Some("king.ruby1423@gmail.com")
    );
}

#[tokio::test]
async fn google_names_only_the_account_it_was_asked_about() {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/userinfo", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut asked = [0u8; 2048];
            let _ = socket.read(&mut asked).await;
            let body = r#"{"email":"sam@example.com","name":"Sam Park"}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    let named = userinfo_name_at(&endpoint, "token", "sam@example.com").await;
    assert_eq!(named.as_deref(), Some("Sam Park"));
    let other = userinfo_name_at(&endpoint, "token", "someone@example.com").await;
    assert_eq!(other, None);
    server.await.unwrap();
}

#[tokio::test]
async fn a_refused_sign_in_is_not_asked_for_its_name_on_every_check() {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/userinfo", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let body = r#"{"email":"expired@example.com","name":"Sam Park"}"#;
        for status in ["401 Unauthorized", "200 OK"] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut asked = [0u8; 2048];
            let _ = socket.read(&mut asked).await;
            let reply = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    let ask = |token| kept_name_at(&endpoint, token, "expired@example.com");
    assert_eq!(ask("old").await, None);
    assert_eq!(ask("old").await, None);
    assert_eq!(ask("new").await.as_deref(), Some("Sam Park"));
    server.await.unwrap();
}

#[tokio::test]
async fn keychain_backed_antigravity_name_resolves_and_persists_across_restarts() {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let cache_file = dir.path().join("antigravity-names.json");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/userinfo", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut asked = [0u8; 2048];
        let _ = socket.read(&mut asked).await;
        let body =
            r#"{"email":"alex.primary@example.com","name":"Alex Mercer","given_name":"Alex"}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(reply.as_bytes()).await;
    });

    // First run (e.g. macOS default account whose token lives only in Keychain):
    // reads the token once, resolves the display name, and persists it by normalized email.
    let store = Arc::new(NameStore::default());
    load_names_in(&store, cache_file.clone());
    let token_reads = AtomicUsize::new(0);
    let resolved = account_name_with(&store, &endpoint, "Alex.Primary@example.com", || async {
        token_reads.fetch_add(1, Ordering::SeqCst);
        Some("keychain-token".to_owned())
    })
    .await;
    assert_eq!(resolved.as_deref(), Some("Alex Mercer"));
    assert_eq!(token_reads.load(Ordering::SeqCst), 1);
    server.await.unwrap();

    // Repeat call with different email casing hits memory without reading token or network.
    let cached = account_name_with(&store, &endpoint, "alex.primary@example.com", || async {
        token_reads.fetch_add(1, Ordering::SeqCst);
        Some("should-not-be-read".to_owned())
    })
    .await;
    assert_eq!(cached.as_deref(), Some("Alex Mercer"));
    assert_eq!(token_reads.load(Ordering::SeqCst), 1);

    // Simulated restart: fresh store loads persisted names and skips both Keychain and network.
    let restarted = Arc::new(NameStore::default());
    load_names_in(&restarted, cache_file);
    assert_eq!(
        cached_name_in(&restarted, "alex.primary@example.com").as_deref(),
        Some("Alex Mercer")
    );
    let after_restart = account_name_with(
        &restarted,
        &endpoint,
        "alex.primary@example.com",
        || async {
            token_reads.fetch_add(1, Ordering::SeqCst);
            Some("should-not-be-read".to_owned())
        },
    )
    .await;
    assert_eq!(after_restart.as_deref(), Some("Alex Mercer"));
    assert_eq!(token_reads.load(Ordering::SeqCst), 1);

    // A different signed-in email never inherits the cached name.
    assert_eq!(cached_name_in(&restarted, "other@example.com"), None);
}

#[tokio::test]
async fn userinfo_falls_back_to_given_name_and_never_persists_nameless() {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let cache_file = dir.path().join("antigravity-names.json");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/userinfo", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let replies = [
            (
                "200 OK",
                r#"{"email":"given@example.com","name":"   ","given_name":"Jordan"}"#,
            ),
            ("401 Unauthorized", r#"{"error":"invalid_token"}"#),
        ];
        for (status, body) in replies {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut asked = [0u8; 2048];
            let _ = socket.read(&mut asked).await;
            let reply = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });

    let store = Arc::new(NameStore::default());
    load_names_in(&store, cache_file.clone());
    assert_eq!(
        kept_name_in(&store, &endpoint, "tok-1", "given@example.com")
            .await
            .as_deref(),
        Some("Jordan")
    );
    assert_eq!(
        kept_name_in(&store, &endpoint, "tok-expired", "nameless@example.com").await,
        None
    );
    server.await.unwrap();

    // Only resolved names are persisted; transient failures are not saved to disk.
    let persisted = read_kept_names(&cache_file);
    assert_eq!(
        persisted.get("given@example.com").map(String::as_str),
        Some("Jordan")
    );
    assert!(!persisted.contains_key("nameless@example.com"));
}

#[tokio::test]
async fn concurrent_name_resolutions_serialize_disk_writes_without_losing_entries() {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let cache_file = dir.path().join("antigravity-names.json");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/userinfo", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut asked = [0u8; 2048];
            let read = socket.read(&mut asked).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&asked[..read]);
            let body = if req.contains("Bearer tok-a") {
                r#"{"email":"first@example.com","name":"First Person"}"#
            } else {
                r#"{"email":"second@example.com","name":"Second Person"}"#
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });

    let store = Arc::new(NameStore::default());
    load_names_in(&store, cache_file.clone());
    let (a, b) = tokio::join!(
        kept_name_in(&store, &endpoint, "tok-a", "first@example.com"),
        kept_name_in(&store, &endpoint, "tok-b", "second@example.com"),
    );
    assert_eq!(a.as_deref(), Some("First Person"));
    assert_eq!(b.as_deref(), Some("Second Person"));
    server.await.unwrap();

    let persisted = read_kept_names(&cache_file);
    assert_eq!(
        persisted.get("first@example.com").map(String::as_str),
        Some("First Person")
    );
    assert_eq!(
        persisted.get("second@example.com").map(String::as_str),
        Some("Second Person")
    );
}
