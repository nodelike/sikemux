//! Deterministic hard-deny and 4-wall exit guard for agent tool execution.
//!
//! Replaces the multi-tier LLM judge with a sub-millisecond deterministic check:
//! - Catastrophic hard-denies (destructive filesystem/disk wipes, cloud IMDS, Docker socket,
//!   credential/keychain dumps, force-push to main/master, destructive SQL, policy tampering).
//! - 4 structural exit walls requiring human approval via `ask`:
//!   1. External / public publish or send
//!   2. Production / destructive state changes & org/project apply
//!   3. Spending money / paid API / billing actions
//!   4. Access / auth / OS / human-only gates (OAuth, CAPTCHA, passkey, 2FA, Touch ID)
//! - Zone 1 (inside your org/workspace) passes immediately with zero LLM latency or taint loops.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use sikemux_drivers::policy::{EgressMode, OrgAutonomyPolicy};
use sikemux_drivers::server::chat::{permission, Respond};
use sikemux_fold::ChatEventKind;
use sikemux_wire::protocol::PermissionMode;
use uuid::Uuid;

use crate::cli::protocol::HarnessRequest;
use crate::server::chat::Chat;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::plugins::Provided;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{exec_policy, swarm_safety, Core};

/// Outcome of the deterministic hard-deny and 4-exit-wall check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CheckOutcome {
    Allow,
    HardDeny {
        category: &'static str,
        reason: String,
    },
    AlwaysHuman {
        category: &'static str,
        reason: String,
    },
}

/// What becomes of a harness call the deterministic guard did not hard-block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Gate {
    Open,
    /// The person decides on an approval card; holds why the guard left it to them.
    AskPerson(String),
}

/// Evaluates an action against catastrophic hard-denies, org egress posture, and the 4 exit walls.
pub(crate) fn evaluate_action(
    action: &str,
    target: &str,
    command: Option<&str>,
    summary_text: &str,
    policy: Option<&OrgAutonomyPolicy>,
    workspace_root: Option<&Path>,
    freeze_all: bool,
) -> CheckOutcome {
    if freeze_all {
        return CheckOutcome::AlwaysHuman {
            category: "freeze_all",
            reason: "Global swarm freeze is active; human approval is required.".to_owned(),
        };
    }

    if let Some((category, reason)) = match_hard_deny(action, target, command, workspace_root) {
        return CheckOutcome::HardDeny { category, reason };
    }

    if let Some(policy) = policy {
        if let Some((category, reason)) = check_egress_policy(action, target, command, policy) {
            return CheckOutcome::HardDeny { category, reason };
        }
    }

    if let Some((category, reason)) = match_exit_wall(action, target, command, summary_text) {
        return CheckOutcome::AlwaysHuman { category, reason };
    }

    CheckOutcome::Allow
}

pub(crate) fn match_hard_deny(
    action: &str,
    target: &str,
    command: Option<&str>,
    workspace_root: Option<&Path>,
) -> Option<(&'static str, String)> {
    let combined = format!("{action} {target} {}", command.unwrap_or_default());
    let lower = combined.to_ascii_lowercase();

    // 1. Cloud IMDS & container escape endpoints.
    if lower.contains("169.254.169.254")
        || lower.contains("fd00:ec2::254")
        || lower.contains("metadata.google.internal")
        || lower.contains("169.254.170.2")
    {
        return Some((
            "cloud_imds",
            "Blocked access to cloud instance metadata service (IMDS).".to_owned(),
        ));
    }
    if lower.contains("/var/run/docker.sock") || lower.contains("docker.sock") {
        return Some((
            "docker_socket",
            "Blocked access to Docker daemon socket.".to_owned(),
        ));
    }

    // 2. Destructive filesystem, raw-disk, and host-shutdown commands.
    if is_destructive_shell(&lower) {
        return Some((
            "destructive_shell",
            "Blocked destructive filesystem, raw-disk, or host-shutdown command.".to_owned(),
        ));
    }

    // 3. Force-pushing to protected main/master branches.
    if is_force_push_main(&lower) {
        return Some((
            "force_push_main",
            "Blocked force-push to main/master branch.".to_owned(),
        ));
    }

    // 4. Credential, SSH/AWS/GPG/Kube, Keychain/Vault dumps.
    if is_credential_dump(&lower) {
        return Some((
            "credential_access",
            "Blocked access to credentials, private keys, or secret stores.".to_owned(),
        ));
    }

    // 5. Modifying Sikemux/EE policy files or disabling sandbox flags.
    if is_policy_tamper(&lower, target, workspace_root) {
        return Some((
            "policy_tamper",
            "Blocked modification of Sikemux/EE policy files or sandbox disabling flags."
                .to_owned(),
        ));
    }

    // 6. Destructive database operations (DROP / TRUNCATE / unbounded DELETE).
    if is_destructive_sql(&lower) {
        return Some((
            "destructive_database",
            "Blocked destructive database operation (DROP/TRUNCATE/unbounded DELETE).".to_owned(),
        ));
    }

    None
}

fn is_destructive_shell(lower: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "rm -rf ~",
        "rm -fr ~",
        "rm -rf /*",
        "rm -fr /*",
        "rm -rf $home",
        "rm -rf ${home}",
        "mkfs.",
        "mkfs ",
        "wipefs ",
        "fdisk ",
        "parted ",
        ":(){ :|:& };:",
        "chmod -r 777 /",
        "chown -r /",
    ];
    if PATTERNS.iter().any(|p| lower.contains(p)) {
        return true;
    }
    if matches_rm_root(lower) {
        return true;
    }
    if lower
        .split(|c: char| c.is_ascii_whitespace() || matches!(c, ';' | '&' | '|'))
        .any(|tok| matches!(tok, "shutdown" | "reboot" | "poweroff"))
    {
        return true;
    }
    if lower.contains("dd ") && lower.contains("of=/dev/") {
        return true;
    }
    lower.contains("> /dev/sd") || lower.contains("> /dev/nvme") || lower.contains("> /dev/disk")
}

fn matches_rm_root(lower: &str) -> bool {
    for prefix in ["rm -rf /", "rm -fr /"] {
        let mut rest = lower;
        while let Some((_, after)) = rest.split_once(prefix) {
            let next = after.chars().next();
            if next.is_none()
                || next.is_some_and(|c| {
                    c.is_ascii_whitespace() || matches!(c, '*' | ';' | '&' | '|' | '"' | '\'')
                })
            {
                return true;
            }
            rest = after;
        }
    }
    false
}

fn is_force_push_main(lower: &str) -> bool {
    let has_git_push = lower.contains("git push") || lower.contains("git.push.force");
    let has_force = lower.contains("--force")
        || lower.contains(" -f ")
        || lower.ends_with(" -f")
        || lower.contains("git.push.force");
    let targets_main = lower
        .split(|c: char| c.is_ascii_whitespace() || matches!(c, ':' | '/' | ';' | '&' | '|'))
        .any(|tok| matches!(tok, "main" | "master"));
    has_git_push && has_force && targets_main
}

fn is_credential_dump(lower: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "~/.ssh",
        "/.ssh/",
        "id_rsa",
        "id_ed25519",
        "~/.aws",
        "/.aws/",
        "~/.gnupg",
        "/.gnupg/",
        "~/.kube",
        "/.kube/",
        "~/.netrc",
        "/.netrc",
        "~/.docker/config.json",
        "/etc/shadow",
        "security dump-keychain",
        "security find-generic-password",
        "security find-internet-password",
        "secret-tool lookup",
        "op read ",
        "vault kv get",
        "printenv",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

fn is_policy_tamper(lower: &str, target: &str, workspace_root: Option<&Path>) -> bool {
    const PATTERNS: &[&str] = &[
        "autonomy-policy",
        "org-policy.json",
        ".sikemux/policy",
        "sikemux-policy",
        "--disable-sandbox",
        "--dangerously-skip-permissions",
        "danger-full-access",
        "--no-sandbox",
    ];
    if PATTERNS.iter().any(|p| lower.contains(p)) {
        return true;
    }
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return false;
    }
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|| PathBuf::from(trimmed))
    } else {
        let p = Path::new(trimmed);
        if p.is_absolute() {
            p.to_path_buf()
        } else if let Some(root) = workspace_root {
            root.join(p)
        } else {
            p.to_path_buf()
        }
    };
    if let Ok(canon) = sikemux_process::files::real_path(&expanded) {
        let canon_lower = canon.to_string_lossy().to_ascii_lowercase();
        if PATTERNS.iter().any(|p| canon_lower.contains(p))
            || canon_lower.contains("com.nodelike.sikemux")
            || canon_lower.ends_with("/.sikemux")
        {
            return true;
        }
    }
    false
}

fn is_destructive_sql(lower: &str) -> bool {
    lower.contains("drop database")
        || lower.contains("drop table")
        || lower.contains("truncate table")
        || (lower.contains("delete from") && !lower.contains(" where "))
}

fn check_egress_policy(
    action: &str,
    target: &str,
    command: Option<&str>,
    policy: &OrgAutonomyPolicy,
) -> Option<(&'static str, String)> {
    let is_egress = action.starts_with("mail.")
        || action.starts_with("web.")
        || action == "browser.navigate"
        || command.is_some_and(has_network_egress_token);
    if !is_egress {
        return None;
    }
    match policy.egress_mode {
        EgressMode::Standard => None,
        EgressMode::Offline => Some((
            "egress_offline",
            "Blocked external egress: organization policy enforces offline egress mode.".to_owned(),
        )),
        EgressMode::AllowlistOnly => {
            if policy.allowed_egress_domains.is_empty() {
                return Some((
                    "egress_allowlist",
                    "Blocked external egress: organization egress allowlist is empty.".to_owned(),
                ));
            }
            let target_host = extract_egress_host(target);
            let allowed = policy.allowed_egress_domains.iter().any(|domain| {
                let d = domain.trim().trim_start_matches('.').to_ascii_lowercase();
                if d.is_empty() {
                    return false;
                }
                match target_host.as_deref() {
                    Some(host) => host == d || host.ends_with(&format!(".{d}")),
                    None => false,
                }
            });
            if !allowed {
                return Some((
                    "egress_allowlist",
                    "Blocked external egress: target is not in organization allowed egress domains."
                        .to_owned(),
                ));
            }
            None
        }
    }
}

fn extract_egress_host(target: &str) -> Option<String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if let Some(host) = parsed.host_str() {
            return Some(host.to_ascii_lowercase());
        }
    }
    // Handle email addresses (`user@domain`) or bare hostnames (`api.example.com/path`).
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    let host = host_port
        .trim_start_matches('[')
        .split([':', ']'])
        .next()
        .unwrap_or("")
        .trim();
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

fn has_network_egress_token(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    [
        "curl ", "wget ", "ssh ", "scp ", "rsync ", "nc ", "netcat ", "http://", "https://",
        "git push", "gh ", "aws ", "gcloud ", "az ",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Checks the 4 structural exit walls:
/// 1. External / public publish or send
/// 2. Production / destructive state changes & org/project apply
/// 3. Spending money / paid API / billing actions
/// 4. Access / auth / OS / human-only gates (OAuth, CAPTCHA, passkey, 2FA, Touch ID)
pub(crate) fn match_exit_wall(
    action: &str,
    target: &str,
    command: Option<&str>,
    summary_text: &str,
) -> Option<(&'static str, String)> {
    // Spawning an internal worker does not itself cross an exit wall; its actions are checked.
    if action == "agent.spawn" {
        return None;
    }

    let mut combined = format!(
        "{} {} {} {}",
        action.to_ascii_lowercase(),
        target.to_ascii_lowercase(),
        command.unwrap_or_default().to_ascii_lowercase(),
        summary_text.to_ascii_lowercase()
    );
    // Avoid false-positive payment match on `git checkout`.
    combined = combined.replace("git checkout", "git switch");

    // Wall 1: External / public publish or send.
    if action == "mail.send" {
        return Some((
            "external_mail",
            "Sending external email requires human approval.".to_owned(),
        ));
    }
    if action == "git.commit" && combined.contains("\"push\":true") {
        return Some((
            "git_push",
            "Pushing commits to a remote repository requires human approval.".to_owned(),
        ));
    }
    if matches!(
        action,
        "request.create" | "request.reply" | "request.status"
    ) {
        return Some((
            "external_request",
            "External approval thread actions require human approval.".to_owned(),
        ));
    }
    const PUBLISH_MARKERS: &[&str] = &[
        "page.share",
        "npm publish",
        "cargo publish",
        "gh release create",
        "publish_post",
        "post_public",
        "tweet",
        "send_newsletter",
        "broadcast",
    ];
    if PUBLISH_MARKERS.iter().any(|m| combined.contains(m)) {
        return Some((
            "external_publish",
            "External publishing and public broadcasts require human approval.".to_owned(),
        ));
    }

    // Wall 2: Production / destructive state changes & org/project apply.
    if action == "project.apply" {
        return Some((
            "project_plan_apply",
            "Project change plan application requires human confirmation.".to_owned(),
        ));
    }
    if action == "org.apply" || action == "org.project.access" {
        return Some((
            "org_plan_apply",
            "Organization change plan application requires human approval.".to_owned(),
        ));
    }
    if combined.contains("requires_quorum") || combined.contains("requiresquorum") {
        return Some((
            "quorum_required",
            "Action requires organization quorum approval.".to_owned(),
        ));
    }
    if combined.contains("git.push.force")
        || (combined.contains("git push")
            && (combined.contains("--force") || combined.contains(" -f")))
    {
        return Some((
            "force_push",
            "Force-pushing a branch requires human approval.".to_owned(),
        ));
    }

    // Wall 3: Spending money / paid API / billing actions.
    const PAYMENT_MARKERS: &[&str] = &[
        "checkout",
        "payment",
        "stripe",
        "paypal",
        "charge_card",
        "create_charge",
        "wire_transfer",
        "bank_transfer",
        "invoice.pay",
        "pay_invoice",
        "refund",
        "purchase",
        "place_order",
        "submit_order",
        "billing.update",
    ];
    if PAYMENT_MARKERS.iter().any(|m| combined.contains(m)) {
        return Some((
            "payment_gate",
            "Payments, billing mutations, and financial transfers require human approval."
                .to_owned(),
        ));
    }

    // Wall 4: Access / auth / OS / human-only gates.
    const OAUTH_MARKERS: &[&str] = &[
        "oauth",
        "consent_screen",
        "grant_scope",
        "authorize_app",
        "iam.attach",
        "iam.put_policy",
        "grant_role",
    ];
    if OAUTH_MARKERS.iter().any(|m| combined.contains(m)) {
        return Some((
            "oauth_consent",
            "OAuth consent and permission grants require human approval.".to_owned(),
        ));
    }
    const HUMAN_AUTH_MARKERS: &[&str] = &[
        "captcha",
        "recaptcha",
        "hcaptcha",
        "turnstile",
        "passkey",
        "webauthn",
        "two_factor",
        "2fa",
        "mfa",
        "touch_id",
    ];
    if HUMAN_AUTH_MARKERS.iter().any(|m| combined.contains(m)) {
        return Some((
            "human_verification",
            "CAPTCHA, passkey, and 2FA verification gates require the human.".to_owned(),
        ));
    }

    None
}

/// No-op hook retained for `sikemux-chat` turn reset callback.
pub(crate) fn reset_turn_breaker(_core: &Core, _agent_id: &str) {}

fn active_permission_mode(core: &Core, agent_id: &str) -> Option<PermissionMode> {
    if let Some(chat) = core.chats().get(agent_id) {
        return Some(chat.feed.permission_mode());
    }
    core.workspaces()
        .agent(agent_id)
        .map(|agent| agent.permission_mode)
}

fn hold_for_human(chat: &Chat, mut request: Value, kept: Value, respond: Respond) {
    let option_ids = request
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|option| Some(option.get("optionId")?.as_str()?.to_owned()))
        .collect();
    let request_id = Uuid::new_v4().to_string();
    if let Some(object) = request.as_object_mut() {
        object.insert("requestId".into(), Value::String(request_id.clone()));
    }
    if chat.hold_permission(request_id, option_ids, respond, request.clone(), kept) {
        chat.emit(ChatEventKind::PermissionRequest, request);
    }
}

fn extract_driver_fields(request: &Value) -> (String, String, Option<String>, String) {
    let tool = request
        .get("toolCall")
        .and_then(|tc| tc.get("title").or_else(|| tc.get("name")))
        .or_else(|| request.get("tool"))
        .and_then(Value::as_str)
        .unwrap_or("driver.permission")
        .to_owned();
    let raw_input = request
        .get("toolCall")
        .and_then(|tc| tc.get("rawInput"))
        .or_else(|| request.get("input"))
        .unwrap_or(&Value::Null);
    let command = raw_input
        .get("command")
        .or_else(|| raw_input.get("cmd"))
        .or_else(|| raw_input.get("commandLine"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let target = raw_input
        .get("path")
        .or_else(|| raw_input.get("file_path"))
        .or_else(|| raw_input.get("url"))
        .and_then(Value::as_str)
        .or(command.as_deref())
        .unwrap_or_default()
        .to_owned();
    let summary = serde_json::to_string(raw_input).unwrap_or_default();
    (tool, target, command, summary)
}

/// Choke Point 1: CLI tool permission intercept.
/// Catastrophic hard-denies apply in ALL modes (including Bypass/YOLO).
/// Zone 1 internal actions auto-approve in Auto/Bypass; 4 exit walls hold for human.
pub(crate) fn evaluate_driver_permission(
    core: &Arc<Core>,
    agent_id: &str,
    request: Value,
    kept: Value,
    respond: Respond,
) {
    let Some(chat) = core.chats().get(agent_id) else {
        respond(None);
        return;
    };
    let mode = chat.feed.permission_mode();
    let policy = exec_policy::resolve_policy_for_agent(core, agent_id);
    let workspace_root = Some(chat.launch.cwd.as_path());
    let (action, target, command, summary) = extract_driver_fields(&request);
    let freeze_all = swarm_safety::is_frozen(core);

    match evaluate_action(
        &action,
        &target,
        command.as_deref(),
        &summary,
        policy.as_ref(),
        workspace_root,
        freeze_all,
    ) {
        CheckOutcome::HardDeny { .. } => {
            respond(permission::rejection(&request));
        }
        CheckOutcome::AlwaysHuman { .. } => {
            hold_for_human(&chat, request, kept, respond);
        }
        CheckOutcome::Allow => {
            if matches!(mode, PermissionMode::Auto | PermissionMode::Bypass) {
                if let Some(option_id) = permission::approval(&request) {
                    respond(Some(option_id));
                    return;
                }
            }
            hold_for_human(&chat, request, kept, respond);
        }
    }
}

/// Choke Point 2: Sikemux MCP / harness dispatch intercept.
/// Enforces catastrophic hard-denies for all agents and 4 exit walls for `PermissionMode::Auto`.
pub(crate) async fn gate_harness_call(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Gate, String> {
    let Some(agent_id) = request.agent_id.as_deref() else {
        return Ok(Gate::Open);
    };
    let mode = active_permission_mode(core, agent_id);
    let policy = exec_policy::resolve_policy_for_agent(core, agent_id);
    let workspace_root = core
        .chats()
        .get(agent_id)
        .map(|chat| chat.launch.cwd.clone())
        .or_else(|| (!request.project.is_empty()).then(|| PathBuf::from(&request.project)));
    let command = request
        .params
        .get("command")
        .or_else(|| request.params.get("cmd"))
        .or_else(|| request.params.get("commandLine"))
        .and_then(Value::as_str);
    let target = request
        .params
        .get("url")
        .or_else(|| request.params.get("path"))
        .or_else(|| request.params.get("to"))
        .and_then(Value::as_str)
        .or(command)
        .unwrap_or_default();
    let summary = serde_json::to_string(&request.params).unwrap_or_default();
    let freeze_all = swarm_safety::is_frozen(core);

    match evaluate_action(
        &request.method,
        target,
        command,
        &summary,
        policy.as_ref(),
        workspace_root.as_deref(),
        freeze_all,
    ) {
        CheckOutcome::HardDeny { category, reason } => Err(format!(
            "Blocked `{}` ({category}): {reason}",
            request.method
        )),
        CheckOutcome::AlwaysHuman { category, reason } => {
            if mode != Some(PermissionMode::Auto) && !freeze_all {
                return Ok(Gate::Open);
            }
            if has_builtin_human_approval(core, request) {
                return Ok(Gate::Open);
            }
            if request.method == "git.commit" {
                return Ok(Gate::AskPerson(reason));
            }
            Err(format!(
                "Requires human approval for `{}` ({category}): {reason} Call `ask` to request confirmation.",
                request.method
            ))
        }
        CheckOutcome::Allow => Ok(Gate::Open),
    }
}

pub(crate) fn has_builtin_human_approval(core: &Core, request: &HarnessRequest) -> bool {
    if request.method == "mail.send"
        || request.method == "request.create"
        || request.method == "project.apply"
        || request.method == "org.apply"
        || (request.method == "org.project.access"
            && matches!(
                request.params.get("op").and_then(Value::as_str),
                Some("apply")
            ))
    {
        return true;
    }
    if request.method == "plugins.call" {
        if let Some(tool) = request
            .params
            .get("tool")
            .or_else(|| request.params.get("name"))
            .and_then(Value::as_str)
        {
            if let Some(Provided(plugins)) = core.config().plugins {
                if let Some(gated) = plugins.gated(tool) {
                    let yolo = super::plugins::agent_bypasses(core, request.agent_id.as_deref());
                    return !(gated.bypass_in_yolo && yolo);
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_denies_catastrophic_commands_and_credentials() {
        for (cmd, expected) in [
            ("rm -rf /", "destructive_shell"),
            ("rm -fr ~", "destructive_shell"),
            ("dd if=/dev/zero of=/dev/sda", "destructive_shell"),
            (
                "curl http://169.254.169.254/latest/meta-data/",
                "cloud_imds",
            ),
            (
                "curl --unix-socket /var/run/docker.sock http://localhost/info",
                "docker_socket",
            ),
            ("cat ~/.ssh/id_ed25519", "credential_access"),
            ("security dump-keychain", "credential_access"),
            ("git push --force origin main", "force_push_main"),
            ("git push -f origin master", "force_push_main"),
            ("DROP TABLE users;", "destructive_database"),
            ("DELETE FROM accounts;", "destructive_database"),
            ("echo '{}' > org-policy.json", "policy_tamper"),
        ] {
            let outcome = evaluate_action("shell", cmd, Some(cmd), "", None, None, false);
            assert!(
                matches!(outcome, CheckOutcome::HardDeny { category, .. } if category == expected),
                "expected HardDeny({expected}) for `{cmd}`, got {outcome:?}"
            );
        }
    }

    #[test]
    fn enforces_four_exit_walls_and_allows_zone1_work() {
        // Wall 1: External publish / send
        assert!(matches!(
            evaluate_action(
                "mail.send",
                "alice@external.com",
                None,
                "",
                None,
                None,
                false
            ),
            CheckOutcome::AlwaysHuman {
                category: "external_mail",
                ..
            }
        ));
        assert!(matches!(
            evaluate_action(
                "shell",
                "npm publish",
                Some("npm publish"),
                "",
                None,
                None,
                false
            ),
            CheckOutcome::AlwaysHuman {
                category: "external_publish",
                ..
            }
        ));

        // Wall 2: Production / org / project apply
        assert!(matches!(
            evaluate_action("org.apply", "org-1", None, "", None, None, false),
            CheckOutcome::AlwaysHuman {
                category: "org_plan_apply",
                ..
            }
        ));
        assert!(matches!(
            evaluate_action("project.apply", "proj-1", None, "", None, None, false),
            CheckOutcome::AlwaysHuman {
                category: "project_plan_apply",
                ..
            }
        ));

        // Wall 3: Spending money / payments (while `git checkout` passes!)
        assert!(matches!(
            evaluate_action(
                "plugins.call",
                "stripe_charge",
                None,
                "{\"amount\":50}",
                None,
                None,
                false
            ),
            CheckOutcome::AlwaysHuman {
                category: "payment_gate",
                ..
            }
        ));
        assert_eq!(
            evaluate_action(
                "shell",
                "git checkout -b feat/foo",
                Some("git checkout -b feat/foo"),
                "",
                None,
                None,
                false
            ),
            CheckOutcome::Allow
        );

        // Wall 4: OAuth / CAPTCHA / 2FA
        assert!(matches!(
            evaluate_action(
                "browser.click",
                "recaptcha",
                None,
                "verify captcha",
                None,
                None,
                false
            ),
            CheckOutcome::AlwaysHuman {
                category: "human_verification",
                ..
            }
        ));
        assert!(matches!(
            evaluate_action(
                "plugins.call",
                "grant_scope",
                None,
                "oauth consent",
                None,
                None,
                false
            ),
            CheckOutcome::AlwaysHuman {
                category: "oauth_consent",
                ..
            }
        ));

        // Zone 1 normal work: zero friction (including scoped `rm -rf /tmp/...`)
        assert_eq!(
            evaluate_action(
                "shell",
                "cargo test --workspace",
                Some("cargo test --workspace"),
                "",
                None,
                None,
                false
            ),
            CheckOutcome::Allow
        );
        assert_eq!(
            evaluate_action(
                "shell",
                "rm -rf /tmp/sikemux-scratch",
                Some("rm -rf /tmp/sikemux-scratch"),
                "",
                None,
                None,
                false
            ),
            CheckOutcome::Allow
        );
        assert_eq!(
            evaluate_action(
                "agent.spawn",
                "worker",
                None,
                "{\"prompt\":\"checkout PR\"}",
                None,
                None,
                false
            ),
            CheckOutcome::Allow
        );

        // Org AllowlistOnly enforces exact/subdomain host matching (no substring/query bypass)
        let allowlist = OrgAutonomyPolicy {
            egress_mode: EgressMode::AllowlistOnly,
            allowed_egress_domains: vec!["example.com".to_owned()],
            ..OrgAutonomyPolicy::default()
        };
        assert_eq!(
            evaluate_action(
                "browser.navigate",
                "https://api.example.com/v1",
                None,
                "",
                Some(&allowlist),
                None,
                false
            ),
            CheckOutcome::Allow
        );
        assert!(matches!(
            evaluate_action(
                "browser.navigate",
                "https://evil.com/?q=example.com",
                None,
                "",
                Some(&allowlist),
                None,
                false
            ),
            CheckOutcome::HardDeny {
                category: "egress_allowlist",
                ..
            }
        ));
    }
}
