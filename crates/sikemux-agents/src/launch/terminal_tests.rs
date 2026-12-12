use super::*;

fn agent(name: &str) -> &'static AgentEntry {
    agent_catalog::agent(name).unwrap()
}

fn codex() -> &'static AgentEntry {
    agent("codex")
}

fn claude() -> &'static AgentEntry {
    agent("claude")
}

fn run<'a>(
    resume_id: Option<&'a str>,
    mode: &str,
    model: Option<&'a str>,
    effort: Option<&'a str>,
) -> TerminalRun<'a> {
    TerminalRun {
        resume_id,
        permission_mode: PermissionMode::parse(mode).unwrap(),
        model,
        effort,
    }
}

#[test]
fn codex_and_claude_have_normal_auto_and_yolo() {
    assert_eq!(
        permission_args(codex(), PermissionMode::WorkspaceWrite),
        ["--sandbox", "workspace-write"]
    );
    assert_eq!(
        permission_args(codex(), PermissionMode::Bypass),
        ["--dangerously-bypass-approvals-and-sandbox"]
    );
    assert_eq!(
        permission_args(claude(), PermissionMode::WorkspaceWrite),
        ["--permission-mode", "acceptEdits"]
    );
    assert_eq!(
        permission_args(claude(), PermissionMode::Bypass),
        ["--dangerously-skip-permissions"]
    );
    assert_eq!(
        permission_args(claude(), PermissionMode::Auto),
        ["--permission-mode", "auto"]
    );
    assert_eq!(
        permission_args(codex(), PermissionMode::Auto),
        [
            "--sandbox",
            "workspace-write",
            "-c",
            "approvals_reviewer=\"auto_review\""
        ]
    );
    assert!(permission_args(agent("pi"), PermissionMode::Bypass).is_empty());
    assert!(permission_args(agent("hermes"), PermissionMode::Auto).is_empty());
}

#[test]
fn claude_and_codex_take_model_effort_mode_and_resume() {
    assert_eq!(
        args(
            "claude",
            &run(
                Some("session-1"),
                "workspace-write",
                Some(" sonnet "),
                Some("high")
            )
        ),
        [
            "--model",
            "sonnet",
            "--effort",
            "high",
            "--permission-mode",
            "acceptEdits",
            "--resume",
            "session-1"
        ]
    );
    assert_eq!(
        args(
            "codex",
            &run(
                Some("session-2"),
                "workspace-write",
                Some("gpt-5.6-codex"),
                Some("xhigh")
            )
        ),
        [
            "resume",
            "--model",
            "gpt-5.6-codex",
            "--config",
            "model_reasoning_effort=\"xhigh\"",
            "--sandbox",
            "workspace-write",
            "session-2"
        ]
    );
}

#[test]
fn each_cli_gets_only_the_flags_it_has() {
    assert_eq!(
        args(
            "hermes",
            &run(
                None,
                "workspace-write",
                Some("anthropic/claude-sonnet-4.6"),
                Some("ultra")
            )
        ),
        [
            "--model",
            "anthropic/claude-sonnet-4.6",
            "--reasoning",
            "ultra",
            "--tui"
        ]
    );
    assert_eq!(
        args(
            "pi",
            &run(
                None,
                "workspace-write",
                Some("anthropic/claude-sonnet-4.6"),
                Some("ultra")
            )
        ),
        [
            "--model",
            "anthropic/claude-sonnet-4.6",
            "--thinking",
            "max"
        ]
    );
    assert_eq!(
        args(
            "opencode",
            &run(None, "workspace-write", Some("openai/gpt-5"), Some("high"))
        ),
        ["--model", "openai/gpt-5"]
    );
    assert_eq!(
        args(
            "omp",
            &run(
                Some("/sessions/omp.jsonl"),
                "bypass",
                Some("openai-codex/gpt-5.6-sol"),
                Some("xhigh")
            )
        ),
        [
            "--model",
            "openai-codex/gpt-5.6-sol",
            "--thinking",
            "xhigh",
            "--approval-mode",
            "yolo",
            "--resume",
            "/sessions/omp.jsonl"
        ]
    );
    assert_eq!(
        args(
            "grok",
            &run(
                Some("018f0000-0000-7000-8000-000000000000"),
                "bypass",
                Some("grok-4.5"),
                Some("max")
            )
        ),
        [
            "--model",
            "grok-4.5",
            "--reasoning-effort",
            "max",
            "--permission-mode",
            "bypassPermissions",
            "--resume",
            "018f0000-0000-7000-8000-000000000000"
        ]
    );
    assert_eq!(effort(codex(), "ultra"), Some("max"));
    assert_eq!(effort(agent("opencode"), "high"), None);
}
