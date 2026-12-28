use super::*;
use serde_json::json;

#[cfg(unix)]
#[tokio::test]
async fn an_agent_is_found_working_broken_or_missing() {
    let dir = tempfile::tempdir().unwrap();
    let script = |name: &str, body: &str| {
        let path = dir.path().join(name);
        write_executable(&path, body);
        path
    };
    let pi = script(
        "pi",
        "#!/bin/sh\n[ \"$1\" = --version ] && echo 'pi 1.0' && exit 0\nexit 64\n",
    );
    let broken = script(
        "omp",
        "#!/bin/sh\nprintf 'launcher missing\\n' >&2\nexit 127\n",
    );
    let spec = |provider: &str, path: &Path| AgentSpec {
        provider: provider.into(),
        executable_path: Some(path.to_string_lossy().into_owned()),
        config_path: None,
        environment_keys: Vec::new(),
    };

    assert_eq!(locate(&spec("pi", &pi)).await.0, Some(pi.clone()));
    let (program, failures) = locate(&spec("omp", &broken)).await;
    assert!(program.is_none());
    assert!(
        matches!(unfound(&failures), AgentStatus::Broken { reason } if reason.contains("launcher missing"))
    );
    let (program, _) = locate(&spec("grok", &dir.path().join("nowhere/grok"))).await;
    assert!(program.is_none());
}

#[test]
fn statuses_read_as_a_state_and_its_details() {
    let ready = serde_json::to_value(AgentStatus::Ready {
        account: Some("subscription".into()),
    })
    .unwrap();
    assert_eq!(
        ready,
        serde_json::json!({ "state": "ready", "account": "subscription" })
    );
    assert_eq!(
        serde_json::to_value(AgentStatus::signed_out()).unwrap(),
        serde_json::json!({ "state": "signedOut" })
    );
    assert_eq!(
        serde_json::from_value::<AgentStatus>(serde_json::json!({ "state": "signedOut" })).unwrap(),
        AgentStatus::signed_out()
    );
    assert_eq!(
        serde_json::to_value(AgentStatus::SignedOut {
            reason: Some("billing plan selection is required".into())
        })
        .unwrap(),
        serde_json::json!({
            "state": "signedOut",
            "reason": "billing plan selection is required"
        })
    );
    assert_eq!(
        serde_json::to_value(AgentStatus::Broken {
            reason: "exit 127".into()
        })
        .unwrap(),
        serde_json::json!({ "state": "broken", "reason": "exit 127" })
    );
}

/// A stand-in CLI that prints `says` and exits with `code` when its arguments start with
/// `args`, and prints and exits as `otherwise` says for anything else.
#[cfg(unix)]
fn fake_cli(dir: &Path, answers: &[(&str, &str, i32)], otherwise: (&str, i32)) -> PathBuf {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let mut script = String::from("#!/bin/sh\ncase \"$*\" in\n");
    for (args, says, code) in answers {
        let (exact, longer) = (quoted(args), quoted(&format!("{args} ")));
        let says = quoted(says);
        script.push_str(&format!(
            "  {exact}|{longer}*) printf '%s' {says}; exit {code};;\n"
        ));
    }
    let (says, code) = otherwise;
    script.push_str(&format!(
        "esac\nprintf '%s' {}; exit {code}\n",
        quoted(says)
    ));
    let path = dir.join("agent");
    write_executable(&path, &script);
    path
}

#[cfg(windows)]
fn fake_cli(dir: &Path, answers: &[(&str, &str, i32)], otherwise: (&str, i32)) -> PathBuf {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', "''"));
    let mut script = String::from(
        "\u{feff}[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n$a = $args -join ' '\n",
    );
    for (args, says, code) in answers {
        let (exact, longer) = (quoted(args), quoted(&format!("{args} ")));
        let says = quoted(says);
        script.push_str(&format!(
            "if ($a -eq {exact} -or $a.StartsWith({longer})) {{ [Console]::Out.Write({says}); exit {code} }}\n"
        ));
    }
    let (says, code) = otherwise;
    script.push_str(&format!(
        "[Console]::Out.Write({}); exit {code}\n",
        quoted(says)
    ));
    std::fs::write(dir.join("agent.ps1"), script).unwrap();
    let path = dir.join("agent.cmd");
    std::fs::write(
        &path,
        "@powershell -NoProfile -ExecutionPolicy Bypass -File \"%~dp0agent.ps1\" %*\r\n",
    )
    .unwrap();
    path
}

/// A shell writes the script, never this process: a child another test forks here while the
/// file is open for writing keeps it open, and Linux then refuses to run it as "text file busy".
#[cfg(unix)]
fn write_executable(path: &Path, body: &str) {
    let written = sikemux_process::user_environment::command("/bin/sh")
        .args([
            "-c",
            r#"printf '%s' "$1" > "$2" && chmod 755 "$2""#,
            "sh",
            body,
        ])
        .arg(path)
        .status()
        .unwrap();
    assert!(written.success(), "could not write {}", path.display());
}

#[tokio::test]
async fn pi_is_asked_with_auth_check() {
    let dir = tempfile::tempdir().unwrap();
    let ready = fake_cli(dir.path(), &[("auth check", "", 0)], ("", 64));
    assert_eq!(
        check_sign_in("pi", &ready, None, BTreeMap::new()).await,
        AgentStatus::Ready { account: None }
    );
    for not_ready in [1, 2] {
        let signed_out = fake_cli(dir.path(), &[], ("", not_ready));
        assert_eq!(
            check_sign_in("pi", &signed_out, None, BTreeMap::new()).await,
            AgentStatus::signed_out()
        );
    }
    let older = fake_cli(dir.path(), &[], ("", 64));
    assert_eq!(
        check_sign_in("pi", &older, None, BTreeMap::new()).await,
        AgentStatus::Unknown
    );
}

#[tokio::test]
async fn claude_answers_through_its_account_check() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = fake_cli(
        dir.path(),
        &[
            ("--version", "2.1.0 (Claude Code)\n", 0),
            (
                "auth status",
                "{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"a@b.c\"}\n",
                0,
            ),
        ],
        ("", 64),
    );
    assert_eq!(
        check_sign_in("claude", &signed_in, None, BTreeMap::new()).await,
        AgentStatus::Ready {
            account: Some("subscription".into())
        }
    );
    let other = tempfile::tempdir().unwrap();
    let signed_out = fake_cli(
        other.path(),
        &[("--version", "2.1.0 (Claude Code)\n", 0)],
        ("{\"loggedIn\":false,\"authMethod\":\"none\"}\n", 1),
    );
    assert_eq!(
        check_sign_in("claude", &signed_out, None, BTreeMap::new()).await,
        AgentStatus::signed_out()
    );
}

/// Codex 0.169 refuses `account/read` sent with `"params": null`, so Settings › Models said
/// it could not ask who is signed in. A stand-in app server refuses it the same way.
#[cfg(unix)]
#[tokio::test]
async fn codex_is_asked_who_is_signed_in_with_params_it_accepts() {
    let dir = tempfile::tempdir().unwrap();
    let codex = dir.path().join("codex");
    write_executable(
        &codex,
        r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id";;
    *'"method":"account/read"'*'"params":null'*|*'"params":null'*'"method":"account/read"'*)
      printf '{"id":%s,"error":{"code":-32600,"message":"missing field params"}}\n' "$id";;
    *'"method":"account/read"'*)
      printf '{"id":%s,"result":{"account":{"type":"chatgpt","planType":"free"}}}\n' "$id";;
  esac
done
"#,
    );
    let account = codex_account(&codex, None).await.unwrap();
    assert!(account.signed_in);
    assert_eq!(account.method.as_deref(), Some("subscription"));
}

#[test]
fn opencode_counts_its_credentials_and_provider_keys() {
    assert_eq!(
        opencode_status(Some(1), []),
        AgentStatus::Ready { account: None }
    );
    let none = Some(0);
    let free = AgentStatus::Ready {
        account: Some(FREE_MODELS.into()),
    };
    assert_eq!(opencode_status(none, []), free);
    assert_eq!(
        opencode_status(none, [("OPENCODE_DISABLE_FREE_MODELS", "1")]),
        AgentStatus::signed_out()
    );
    assert_eq!(
        opencode_status(none, [("OPENCODE_DISABLE_FREE_MODELS", "0")]),
        free
    );
    assert_eq!(
        opencode_status(none, [("OPENAI_API_KEY", "sk-test")]),
        AgentStatus::Ready {
            account: Some("apiKey".into())
        }
    );
    assert_eq!(
        opencode_status(none, [("OPENAI_API_KEY", " "), ("PATH", "/bin")]),
        free
    );
    assert_eq!(opencode_status(None, []), AgentStatus::Unknown);
}

#[test]
fn claude_says_who_is_signed_in() {
    let status = parse_claude_status(
        r#"{"loggedIn":true,"authMethod":"claude.ai","email":"me@x.com","orgName":"Me","subscriptionType":"max"}"#,
    )
    .unwrap();
    assert!(status.signed_in);
    assert_eq!(status.email.as_deref(), Some("me@x.com"));
    assert_eq!(status.plan.as_deref(), Some("max"));
    assert_eq!(status.method.as_deref(), Some("subscription"));
    assert_eq!(status.organization.as_deref(), Some("Me"));
    let personal = parse_claude_status(
        r#"{"loggedIn":true,"email":"me@x.com","orgName":"me@x.com's Organization"}"#,
    );
    assert_eq!(personal.unwrap().organization, None);
    let out = parse_claude_status(r#"{"loggedIn":false,"authMethod":"none"}"#).unwrap();
    assert!(!out.signed_in);
    assert_eq!(out.method, None);
    assert_eq!(parse_claude_status("not json"), None);
}

#[test]
fn claude_keeps_the_account_name_beside_the_sign_in() {
    let config = json!({ "oauthAccount": { "displayName": "Kishore", "fullName": "Kishore G" } });
    assert_eq!(claude_account_name(&config).as_deref(), Some("Kishore"));
    let full = json!({ "oauthAccount": { "displayName": " ", "fullName": "Kishore G" } });
    assert_eq!(claude_account_name(&full).as_deref(), Some("Kishore G"));
    assert_eq!(claude_account_name(&json!({ "projects": {} })), None);
}

#[test]
fn codex_says_who_is_signed_in() {
    let status = parse_codex_status(&json!({
        "account": { "type": "chatgpt", "email": "me@x.com", "planType": "pro" },
        "requiresOpenaiAuth": true,
    }));
    assert!(status.signed_in);
    assert_eq!(status.plan.as_deref(), Some("pro"));
    assert_eq!(status.method.as_deref(), Some("subscription"));
    assert_eq!(status.name, None);
    let team = parse_codex_status(&json!({
        "account": {
            "type": "chatgpt", "email": "me@x.com", "planType": "team", "workspaceName": "Acme",
        },
    }));
    assert_eq!(team.name.as_deref(), Some("Acme"));
    let key = parse_codex_status(&json!({ "account": { "type": "apiKey" } }));
    assert_eq!(key.method.as_deref(), Some("apiKey"));
    assert!(!parse_codex_status(&json!({ "account": null })).signed_in);
}

#[test]
fn a_codex_person_is_named_by_the_saved_identity() {
    use base64::Engine as _;

    let dir = tempfile::tempdir().unwrap();
    assert_eq!(codex_person_in(dir.path(), "me@x.com"), None);
    let claims = json!({ "email": "me@x.com", "name": "Sam Park" }).to_string();
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims);
    std::fs::write(
        dir.path().join("auth.json"),
        json!({ "tokens": { "id_token": format!("head.{claims}.sign") } }).to_string(),
    )
    .unwrap();
    let named = codex_person_in(dir.path(), "me@x.com");
    assert_eq!(named.as_deref(), Some("Sam Park"));
    assert_eq!(codex_person_in(dir.path(), "other@x.com"), None);
}

#[test]
fn antigravity_models_preserves_account_gate_reasons_as_signed_out() {
    let billing = antigravity_models_status(
        Some(1),
        "\x1b[31mError: authentication failed: account eligibility check failed: billing plan selection is required.\x1b[0m\n\n\x1b]8;;https://example.com\x07Run /logout to sign in with another account.\x1b]8;;\x07\n",
        false,
    );
    assert_eq!(
        billing,
        AgentStatus::SignedOut {
            reason: Some(
                "authentication failed: account eligibility check failed: billing plan selection is required.\nRun /logout to sign in with another account."
                    .into()
            ),
        }
    );

    let org_blocked = antigravity_models_status(
        Some(1),
        "ERROR: Antigravity is disabled for your organization. Contact your workspace admin.\n",
        false,
    );
    assert_eq!(
        org_blocked,
        AgentStatus::SignedOut {
            reason: Some(
                "Antigravity is disabled for your organization. Contact your workspace admin."
                    .into()
            ),
        }
    );

    let long_dump = format!(
        "debug line 1\ndebug line 2\ndebug line 3\nError: account is not eligible: {}\nextra 1\nextra 2\nextra 3\n",
        "x".repeat(400)
    );
    match antigravity_models_status(Some(1), &long_dump, false) {
        AgentStatus::SignedOut {
            reason: Some(reason),
        } => {
            assert!(reason.starts_with("account is not eligible:"));
            assert!(reason.ends_with('…'));
            assert!(reason.chars().count() <= MAX_ANTIGRAVITY_REASON_CHARS);
        }
        other => panic!("expected bounded SignedOut reason, got {other:?}"),
    }

    // Genuine missing/expired token stays plain SignedOut even if agy suggests `/logout`.
    assert_eq!(
        antigravity_models_status(
            Some(1),
            "Error: authentication failed: token expired. Run /logout to sign in with another account.\n",
            false,
        ),
        AgentStatus::signed_out()
    );
    assert_eq!(
        antigravity_models_status(
            Some(1),
            "Error: Not signed in. Run `agy login` to sign in.\n",
            false,
        ),
        AgentStatus::signed_out()
    );

    // Non-auth transient failure remains Unknown, and GEMINI_API_KEY overrides failure as Ready.
    assert_eq!(
        antigravity_models_status(Some(1), "Error: connection timed out\n", false),
        AgentStatus::Unknown
    );
    assert_eq!(
        antigravity_models_status(Some(1), "Error: billing plan selection is required\n", true),
        AgentStatus::Ready {
            account: Some("apiKey".into())
        }
    );
}

#[tokio::test]
async fn status_checks_do_not_starve_binary_discovery_probes() {
    let mut held = Vec::new();
    for _ in 0..STATUS_CONCURRENCY {
        held.push(status_turn().await.unwrap());
    }
    let discovery_turn =
        tokio::time::timeout(Duration::from_millis(200), discovery::probe_turn()).await;
    assert!(
        discovery_turn.is_ok(),
        "status permits must not block binary discovery probes"
    );
}

#[test]
fn antigravity_email_reads_token_metadata_and_falls_back_to_recent_cli_logs() {
    // 1. Added profile with file-backed OAuth metadata reads id_token_email directly.
    let added = tempfile::tempdir().unwrap();
    let added_cli = added.path().join("antigravity-cli");
    std::fs::create_dir_all(&added_cli).unwrap();
    std::fs::write(
        added_cli.join("antigravity-oauth-token"),
        r#"{"id_token_email":"second@example.com","token":"redacted"}"#,
    )
    .unwrap();
    assert_eq!(
        antigravity_email_in(added.path()).as_deref(),
        Some("second@example.com")
    );

    // 2. Default profile where latest cli.log is an unauthenticated error falls back to newest valid log.
    let default = tempfile::tempdir().unwrap();
    let cli_dir = default.path().join("antigravity-cli");
    let log_dir = cli_dir.join("log");
    std::fs::create_dir_all(&log_dir).unwrap();
    std::fs::write(
        cli_dir.join("cli.log"),
        "E1226 02:02:00.000 main.go:1] You are not logged into Antigravity\n",
    )
    .unwrap();
    std::fs::write(
        log_dir.join("cli-20261225_010000.log"),
        "I1225 01:00:00.000 server_oauth.go:390] applyAuthResult: email=older@example.com, authMethod=consumer, quotaProject=\n",
    )
    .unwrap();
    std::fs::write(
        log_dir.join("cli-20261226_020141.log"),
        "I1226 02:01:41.000 server_oauth.go:390] applyAuthResult: email=primary@example.com, authMethod=consumer, quotaProject=\n",
    )
    .unwrap();
    std::fs::write(
        log_dir.join("cli-20261226_020200.log"),
        "E1226 02:02:00.000 main.go:1] You are not logged into Antigravity\n",
    )
    .unwrap();
    assert_eq!(
        antigravity_email_in(default.path()).as_deref(),
        Some("primary@example.com")
    );

    // 3. Last OAuth success line in cli.log wins if a single log re-authenticated.
    std::fs::write(
        cli_dir.join("cli.log"),
        concat!(
            "I1226 02:00:00.000 server_oauth.go:390] applyAuthResult: email=first@example.com, authMethod=consumer\n",
            "I1226 02:05:00.000 server_oauth.go:408] OAuth: authenticated successfully as latest@example.com\n",
        ),
    )
    .unwrap();
    assert_eq!(
        antigravity_email_in(default.path()).as_deref(),
        Some("latest@example.com")
    );

    // 4. Unmarked added folder (missing .sikemux-account) must not leak local email via person().
    let unmarked_path = added.path().to_string_lossy().into_owned();
    assert_eq!(person("antigravity", Some(&unmarked_path)), (None, None));
}
