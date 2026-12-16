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
        serde_json::to_value(AgentStatus::SignedOut).unwrap(),
        serde_json::json!({ "state": "signedOut" })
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
            AgentStatus::SignedOut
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
        AgentStatus::SignedOut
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
        AgentStatus::SignedOut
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
    let key = parse_codex_status(&json!({ "account": { "type": "apiKey" } }));
    assert_eq!(key.method.as_deref(), Some("apiKey"));
    assert!(!parse_codex_status(&json!({ "account": null })).signed_in);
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
