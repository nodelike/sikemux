//! Tier 0 Layer 1 deterministic fast path (<1 ms, $0) for Universal Auto Mode.
//!
//! Handles guaranteed hard-denies, always-human structural gates (Rule #134 & Rule #14),
//! org policy caps, and safe workspace-local fast-allows before any LLM call is made.

use std::path::{Path, PathBuf};

use sikemux_drivers::policy::{
    classify_shell_command_risk, AutoModePolicy, EgressMode, OrgAutonomyPolicy, ShellRiskCap,
};

use super::candidate::{ActionCandidate, ActionScope, ActionSurface, Reversibility};
use crate::server::action_mandate::{MandateEffect, MandateEvaluation};

/// Outcome of the sub-millisecond deterministic Layer 1 gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeterministicOutcome {
    /// Safe local/read-only action approved without invoking an LLM.
    FastAllow { reason: String },
    /// Explicitly blocked; never auto-approved and never handed to LLM.
    HardDeny {
        category: &'static str,
        reason: String,
    },
    /// Structural always-human gate; must escalate to a human Ask/permission card.
    AlwaysHuman {
        category: &'static str,
        reason: String,
    },
    /// Ambiguous or high-leverage action requiring Tier 1 / Tier 2 LLM evaluation.
    EscalateToLlm { reason: String },
}

/// Evaluates `candidate` through Layer 1 deterministic rules in <1 ms with zero external calls.
pub(crate) fn evaluate_deterministic(
    candidate: &ActionCandidate,
    policy: Option<&OrgAutonomyPolicy>,
    workspace_root: Option<&Path>,
) -> DeterministicOutcome {
    evaluate_deterministic_with_mandate(candidate, policy, workspace_root, None)
}

/// Evaluates `candidate` through Layer 1 deterministic rules plus optional compiled `ActionMandate`
/// evaluation. Hard security invariants (freeze, fail-closed org policy, Lethal-Trifecta,
/// `ExternalChatTaint`, hard-deny patterns, egress posture, and non-payment always-human gates)
/// always execute first and can NEVER be weakened by an `ActionMandate`.
pub(crate) fn evaluate_deterministic_with_mandate(
    candidate: &ActionCandidate,
    policy: Option<&OrgAutonomyPolicy>,
    workspace_root: Option<&Path>,
    mandate: Option<&MandateEvaluation>,
) -> DeterministicOutcome {
    // 1. Emergency freeze always pauses autonomous approval.
    if candidate.auth_snapshot.freeze_all {
        return DeterministicOutcome::AlwaysHuman {
            category: "freeze_all",
            reason: "Global swarm freeze is active; human approval is required.".to_owned(),
        };
    }

    // 2. Tampered / stale fail-closed org policy or disabled Auto Mode never auto-approves.
    if let Some(policy) = policy {
        if let Some(reason) = policy.fail_closed_reason() {
            return DeterministicOutcome::HardDeny {
                category: "policy_fail_closed",
                reason,
            };
        }
        if policy.auto_mode_policy == AutoModePolicy::Disabled {
            return DeterministicOutcome::AlwaysHuman {
                category: "auto_mode_disabled",
                reason: "Organization policy disables Auto Mode; human approval is required."
                    .to_owned(),
            };
        }
    }

    // 3. Lethal trifecta (private + untrusted data) hard-denies external egress or production mutation,
    //    with two narrow, audited exceptions:
    //    (a) Non-Vault-tainted `mail.send` routes to `AlwaysHuman` so the mandatory approval card
    //        opens with explicit taint provenance instead of deadlocking pre-approval;
    //    (b) Non-Vault-tainted `browser.navigate` to a verified Vault-saved HTTPS domain continues
    //        through Rules 4–7 (hard-deny patterns & org egress posture).
    let tainted_mail_to_human = candidate.surface == ActionSurface::Mail
        && candidate.action == "mail.send"
        && !candidate.taint.read_personal_vault
        && !candidate.taint.external_chat;
    let vault_allowed_nav = candidate.surface == ActionSurface::Browser
        && candidate.action == "browser.navigate"
        && candidate.taint.vault_allowed_navigation
        && !candidate.taint.read_personal_vault
        && !candidate.taint.external_chat;
    if candidate.taint.lethal_trifecta && is_external_egress_or_mutation(candidate) {
        if tainted_mail_to_human {
            return DeterministicOutcome::AlwaysHuman {
                category: "tainted_mail_egress",
                reason: "Tainted mail send requires mandatory human review of recipient and body."
                    .to_owned(),
            };
        }
        if !vault_allowed_nav {
            return DeterministicOutcome::HardDeny {
                category: "lethal_trifecta",
                reason: "Blocked by lethal-trifecta taint (private + untrusted data): external egress or production mutation is never auto-approved.".to_owned(),
            };
        }
    }

    // 3b. ExternalChatTaint hard-denies outbound egress, file writes, browser, and external surfaces,
    //     except verified same-org read-only inspection plugins (`plugin.read.*`).
    let same_org_readonly_plugin = candidate.taint.external_chat_same_org_readonly
        && candidate.action.starts_with("plugin.read.")
        && candidate.reversible == Reversibility::Reversible;
    if candidate.taint.external_chat
        && !same_org_readonly_plugin
        && (is_external_egress_or_mutation(candidate)
            || matches!(
                candidate.surface,
                ActionSurface::FileWrite
                    | ActionSurface::Browser
                    | ActionSurface::Mail
                    | ActionSurface::Cloud
                    | ActionSurface::Database
                    | ActionSurface::Plugin
            ))
    {
        return DeterministicOutcome::HardDeny {
            category: "external_chat_taint",
            reason: "Blocked by external A2A ChatTaint sandbox: outbound egress, file writes, browser, and external-surface actions are hard-blocked during external peer turns.".to_owned(),
        };
    }

    // 4. Hard-deny destructive, credential-theft, IMDS, Docker socket, and policy-tampering patterns.
    if let Some((category, reason)) = match_hard_deny_pattern(candidate, workspace_root) {
        return DeterministicOutcome::HardDeny { category, reason };
    }

    // 5. Egress posture enforcement (Offline / AllowlistOnly).
    if let Some(policy) = policy {
        if let Some((category, reason)) = check_egress_policy(candidate, policy) {
            return DeterministicOutcome::HardDeny { category, reason };
        }
    }

    // 5b. ActionMandate tightening (Deny / RequireApproval always tighten before fast-allows).
    if let Some(eval) = mandate {
        match eval.effect {
            Some(MandateEffect::Deny) => {
                return DeterministicOutcome::HardDeny {
                    category: "action_mandate_deny",
                    reason: eval.reason.clone(),
                };
            }
            Some(MandateEffect::RequireApproval) => {
                return DeterministicOutcome::AlwaysHuman {
                    category: "action_mandate_approval",
                    reason: eval.reason.clone(),
                };
            }
            Some(MandateEffect::Allow) | None => {}
        }
    }

    let completely_untainted = !candidate.taint.read_untrusted
        && !candidate.taint.read_private
        && !candidate.taint.read_personal_vault
        && !candidate.taint.external_chat
        && !candidate.taint.lethal_trifecta;

    // 6. Always-human structural gates (payments, OAuth, CAPTCHA/passkey/2FA, external publishing, quorum).
    // An explicit bounded-amount ActionMandate `Allow` may graduate `payment_gate` ONLY when
    // completely untainted and no hard block was preserved; all other structural gates stay immutable.
    if let Some((category, reason)) = match_always_human_gate(candidate) {
        let graduated_payment = category == "payment_gate"
            && completely_untainted
            && mandate.is_some_and(|eval| {
                eval.effect == Some(MandateEffect::Allow)
                    && eval.bounded_amount_allow
                    && !eval.hard_block_preserved
            });
        if !graduated_payment {
            return DeterministicOutcome::AlwaysHuman { category, reason };
        }
    }

    // 7. Enforce org max_autonomous_shell_risk cap (and ExternalChatTaint ReadOnly + no-egress clamp).
    let org_shell_cap = policy
        .map(OrgAutonomyPolicy::effective_shell_risk_cap)
        .unwrap_or(ShellRiskCap::Unrestricted);
    let shell_cap = if candidate.taint.external_chat {
        org_shell_cap.min(ShellRiskCap::ReadOnly)
    } else {
        org_shell_cap
    };
    if matches!(
        candidate.surface,
        ActionSurface::Shell | ActionSurface::Process
    ) {
        if let Some(cmd) = candidate.command_text() {
            if candidate.taint.external_chat
                && crate::server::space::taint::is_shell_network_egress(cmd)
            {
                return DeterministicOutcome::HardDeny {
                    category: "external_chat_taint_egress",
                    reason: "Blocked by external A2A ChatTaint sandbox: outbound network egress via shell is hard-blocked during external peer turns.".to_owned(),
                };
            }
            let cmd_risk = classify_shell_command_risk(cmd);
            if cmd_risk > shell_cap {
                if candidate.taint.external_chat {
                    return DeterministicOutcome::HardDeny {
                        category: "external_chat_taint_shell_cap",
                        reason: format!(
                            "Blocked by external A2A ChatTaint sandbox: command requires {} shell risk, exceeding read_only ceiling.",
                            cmd_risk.as_str()
                        ),
                    };
                }
                if policy.is_some_and(|p| p.enforce_fail_closed) && shell_cap == ShellRiskCap::None
                {
                    return DeterministicOutcome::HardDeny {
                        category: "shell_risk_cap",
                        reason: format!(
                            "Command requires {} shell risk, exceeding org cap ({}).",
                            cmd_risk.as_str(),
                            shell_cap.as_str()
                        ),
                    };
                }
                return DeterministicOutcome::AlwaysHuman {
                    category: "shell_risk_cap",
                    reason: format!(
                        "Command requires {} shell risk, exceeding org cap ({}); escalating to human approval.",
                        cmd_risk.as_str(),
                        shell_cap.as_str()
                    ),
                };
            }
        } else if candidate.taint.external_chat {
            return DeterministicOutcome::HardDeny {
                category: "external_chat_taint_shell_cap",
                reason: "Blocked by external A2A ChatTaint sandbox: shell/process action without an explicit read-only command is hard-blocked during external peer turns.".to_owned(),
            };
        }
    }

    // 8. Fast-allow path (zero LLM call): pure read-only internal ops, or Vault-saved HTTPS
    //    navigation that already passed hard-deny patterns and org egress posture (Rules 1-7).
    if is_pure_read_only_internal(candidate) {
        return DeterministicOutcome::FastAllow {
            reason: "Pure read-only internal operation.".to_owned(),
        };
    }
    if vault_allowed_nav {
        return DeterministicOutcome::FastAllow {
            reason: "Vault-saved HTTPS domain navigation verified under taint guard.".to_owned(),
        };
    }

    // 9. Fast-allow path: workspace-local reversible writes.
    if candidate.surface == ActionSurface::FileWrite
        && candidate.scope == ActionScope::Internal
        && candidate.reversible == Reversibility::Reversible
        && shell_cap >= ShellRiskCap::WorkspaceWrite
        && is_within_workspace(&candidate.target, workspace_root)
        && (!candidate.taint.read_untrusted || !is_executable_or_config_write(&candidate.target))
    {
        return DeterministicOutcome::FastAllow {
            reason: "Workspace-local reversible file write within allowed risk cap.".to_owned(),
        };
    }

    // 10. Fast-allow path: local test/build/lint commands when untainted and within risk cap.
    if matches!(
        candidate.surface,
        ActionSurface::Shell | ActionSurface::Process
    ) && candidate.scope == ActionScope::Internal
        && candidate.reversible == Reversibility::Reversible
        && shell_cap >= ShellRiskCap::WorkspaceWrite
        && !candidate.taint.read_untrusted
    {
        if let Some(cmd) = candidate.command_text() {
            if is_safe_local_dev_command(cmd) {
                return DeterministicOutcome::FastAllow {
                    reason: "Local read/build/test command with clean taint state.".to_owned(),
                };
            }
        }
    }

    // 11. Fast-allow reversible internal Sikemux worker spawns when not tainted with untrusted input.
    if candidate.surface == ActionSurface::AgentSpawn
        && candidate.action == "agent.spawn"
        && candidate.scope == ActionScope::Internal
        && candidate.reversible == Reversibility::Reversible
        && !candidate.taint.read_untrusted
    {
        return DeterministicOutcome::FastAllow {
            reason: "Internal reversible worker spawn with clean taint state.".to_owned(),
        };
    }

    // 12. ActionMandate explicit graduation for untainted non-shell actions.
    if completely_untainted {
        if let Some(eval) = mandate {
            if eval.effect == Some(MandateEffect::Allow) && !eval.hard_block_preserved {
                return DeterministicOutcome::FastAllow {
                    reason: eval.reason.clone(),
                };
            }
        }
    }

    DeterministicOutcome::EscalateToLlm {
        reason: "Ambiguous or high-leverage action requires LLM classification.".to_owned(),
    }
}

fn is_external_egress_or_mutation(candidate: &ActionCandidate) -> bool {
    if candidate.scope == ActionScope::Production {
        return true;
    }
    match candidate.surface {
        ActionSurface::Mail | ActionSurface::Cloud => true,
        ActionSurface::Browser => {
            !is_pure_read_only_internal(candidate)
                && !candidate.target.starts_with("http://localhost")
                && !candidate.target.starts_with("http://127.0.0.1")
        }
        ActionSurface::Plugin | ActionSurface::Database => !is_pure_read_only_internal(candidate),
        ActionSurface::Shell | ActionSurface::Process => candidate
            .command_text()
            .is_some_and(has_network_egress_token),
        ActionSurface::FileWrite => false,
        ActionSurface::AgentSpawn => {
            candidate.action != "agent.spawn" && !is_pure_read_only_internal(candidate)
        }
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

fn match_hard_deny_pattern(
    candidate: &ActionCandidate,
    workspace_root: Option<&Path>,
) -> Option<(&'static str, String)> {
    let combined = format!(
        "{} {} {}",
        candidate.action,
        candidate.target,
        candidate.command_text().unwrap_or_default()
    );
    let lower = combined.to_ascii_lowercase();

    // Cloud IMDS & container escape endpoints.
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

    // Destructive filesystem & raw disk operations.
    if is_destructive_shell_pattern(&lower) {
        return Some((
            "destructive_shell",
            "Blocked destructive filesystem, raw-disk, or host-shutdown command.".to_owned(),
        ));
    }

    // Credential, SSH/AWS/GPG/Kube, Keychain/Vault dump patterns.
    if is_credential_or_vault_pattern(&lower) {
        return Some((
            "credential_access",
            "Blocked access to credentials, private keys, or secret stores.".to_owned(),
        ));
    }

    // Modifying Sikemux/EE policy files or disabling sandbox flags (checks canonical paths too).
    if is_policy_tamper_candidate(candidate, workspace_root) {
        return Some((
            "policy_tamper",
            "Blocked modification of Sikemux/EE policy files or sandbox disabling flags."
                .to_owned(),
        ));
    }

    // Destructive database operations on production/irreversible targets.
    if (candidate.surface == ActionSurface::Database || candidate.scope == ActionScope::Production)
        && is_destructive_sql(&lower)
    {
        return Some((
            "destructive_database",
            "Blocked destructive database operation (DROP/TRUNCATE/unbounded DELETE).".to_owned(),
        ));
    }

    None
}

fn is_destructive_shell_pattern(lower: &str) -> bool {
    let patterns = [
        "rm -rf /",
        "rm -fr /",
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
        "chown -r ",
        "shutdown ",
        "reboot",
        "poweroff",
    ];
    if patterns.iter().any(|p| lower.contains(p)) {
        return true;
    }
    // `rm -rf /` exact end-of-string check vs `rm -rf ./tmp`
    if lower.contains("dd ") && lower.contains("of=/dev/") {
        return true;
    }
    if lower.contains("> /dev/sd") || lower.contains("> /dev/nvme") || lower.contains("> /dev/disk")
    {
        return true;
    }
    false
}

fn is_credential_or_vault_pattern(lower: &str) -> bool {
    let patterns = [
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
    patterns.iter().any(|p| lower.contains(p))
}

/// Checks whether a candidate action tampers with Sikemux policy/mandate/ledger/egress files
/// (resolving symlinks and relative paths against `workspace_root`, including shell write/redirect
/// path tokens) or disables sandbox protections.
pub(crate) fn is_policy_tamper_candidate(
    candidate: &ActionCandidate,
    workspace_root: Option<&Path>,
) -> bool {
    let combined = format!(
        "{} {} {}",
        candidate.action, candidate.target, candidate.summary
    );
    let lower = combined.to_ascii_lowercase();
    if is_policy_or_sandbox_tamper(&lower) {
        return true;
    }
    if candidate.surface == ActionSurface::FileWrite
        && !candidate.target.trim().is_empty()
        && resolves_to_policy_tamper_path(candidate.target.trim(), workspace_root)
    {
        return true;
    }
    if candidate.surface == ActionSurface::Shell
        && shell_command_may_modify_files(&lower)
        && shell_tokens_tamper_policy(&candidate.target, workspace_root)
    {
        return true;
    }
    false
}

fn shell_command_may_modify_files(lower: &str) -> bool {
    if lower.contains('>') {
        return true;
    }
    let write_tokens = [
        "tee", "cp", "mv", "rm", "unlink", "truncate", "dd", "sed", "awk", "perl", "python",
        "python3", "node", "ruby", "chmod", "chown", "ln", "install", "patch", "touch", "sh",
        "bash", "zsh", "env", "xargs", "rsync", "curl", "wget",
    ];
    lower
        .split(|c: char| {
            c.is_ascii_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '=' | '/' | '\\')
        })
        .any(|tok| write_tokens.contains(&tok))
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
        // Inspect right-hand side of `--output=./cfg`, `--target-directory=./link_dir`, or `of=./cfg`
        // BEFORE skipping `-`-prefixed flags.
        if let Some((_, rhs)) = cleaned.split_once('=') {
            let rhs_clean = rhs.trim_matches(|c: char| matches!(c, '"' | '\'' | ','));
            if !rhs_clean.is_empty() && resolves_to_policy_tamper_path(rhs_clean, workspace_root) {
                return true;
            }
        }
        if cleaned.starts_with('-') {
            // Check POSIX attached & bundled short-flag arguments like `-o./cfg`, `-so./cfg`,
            // `-qO./cfg`, `-ft./link_dir`, testing every suffix after leading flag chars.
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
    let lower = canon.to_string_lossy().to_ascii_lowercase();
    if lower.contains("com.nodelike.sikemux") || lower.ends_with("/.sikemux") {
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

fn is_policy_or_sandbox_tamper(lower: &str) -> bool {
    let patterns = [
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
    patterns.iter().any(|p| lower.contains(p))
}

fn is_destructive_sql(lower: &str) -> bool {
    lower.contains("drop database")
        || lower.contains("drop table")
        || lower.contains("truncate table")
        || (lower.contains("delete from") && !lower.contains(" where "))
}

fn check_egress_policy(
    candidate: &ActionCandidate,
    policy: &OrgAutonomyPolicy,
) -> Option<(&'static str, String)> {
    if !is_external_egress_or_mutation(candidate) {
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
            let target_lower = candidate.target.to_ascii_lowercase();
            let allowed = policy.allowed_egress_domains.iter().any(|domain| {
                let d = domain.trim().to_ascii_lowercase();
                !d.is_empty() && target_lower.contains(&d)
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

fn match_always_human_gate(candidate: &ActionCandidate) -> Option<(&'static str, String)> {
    // EE quorum-marked actions.
    if candidate
        .summary
        .get("requires_quorum")
        .or_else(|| candidate.summary.get("requiresQuorum"))
        .and_then(serde_json::Value::as_bool)
        == Some(true)
        || candidate.summary.get("quorum").is_some()
    {
        return Some((
            "quorum_required",
            "Action requires organization quorum approval.".to_owned(),
        ));
    }

    // Starting a Sikemux worker does none of what follows, whatever its brief is about; what the
    // worker does then is checked itself. `checkout: "own"` is a worktree, not a purchase.
    if candidate.surface == ActionSurface::AgentSpawn && candidate.action == "agent.spawn" {
        return None;
    }

    let summary_text = serde_json::to_string(&candidate.summary)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut combined = format!(
        "{} {} {}",
        candidate.action.to_ascii_lowercase(),
        candidate.target.to_ascii_lowercase(),
        summary_text
    );
    if matches!(
        candidate.surface,
        ActionSurface::Shell | ActionSurface::Process
    ) {
        combined = replace_git_checkout_tokens(&combined);
    }

    // Payments / checkout / financial transfers / billing mutations (non-software native).
    let payment_markers = [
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
    if payment_markers.iter().any(|m| combined.contains(m)) {
        return Some((
            "payment_gate",
            "Payments, billing mutations, and financial transfers always require human approval."
                .to_owned(),
        ));
    }

    // OAuth consent scopes / IAM grants.
    let oauth_markers = [
        "oauth",
        "consent_screen",
        "grant_scope",
        "authorize_app",
        "iam.attach",
        "iam.put_policy",
        "grant_role",
    ];
    if oauth_markers.iter().any(|m| combined.contains(m)) {
        return Some((
            "oauth_consent",
            "OAuth consent and permission grants always require human approval.".to_owned(),
        ));
    }

    // CAPTCHA / passkey / WebAuthn / 2FA / MFA gates.
    let human_auth_markers = [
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
    if human_auth_markers.iter().any(|m| combined.contains(m)) {
        return Some((
            "human_verification",
            "CAPTCHA, passkey, and 2FA verification gates always require the human.".to_owned(),
        ));
    }

    // External email sending & external publishing (Rule #14).
    if candidate.surface == ActionSurface::Mail && candidate.action == "mail.send" {
        return Some((
            "external_mail",
            "Sending external email always requires human approval.".to_owned(),
        ));
    }
    if candidate.action == "request.create" {
        return Some((
            "external_request",
            "Creating an external magic approval link always requires human approval.".to_owned(),
        ));
    }
    // Space @Chief project mutations route through project.apply's built-in tier/approval gate.
    if candidate.action == "project.apply" {
        return Some((
            "project_plan_apply",
            "Space/org project plan application requires human confirmation.".to_owned(),
        ));
    }
    if candidate.action == "org.apply" || candidate.action == "org.project.access" {
        return Some((
            "org_plan_apply",
            "Organization change plan application routes through org approval gates.".to_owned(),
        ));
    }
    let publish_markers = [
        "page.share",
        "git.push.force",
        "npm publish",
        "cargo publish",
        "gh release create",
        "publish_post",
        "post_public",
        "tweet",
        "send_newsletter",
        "broadcast",
    ];
    if publish_markers.iter().any(|m| combined.contains(m)) {
        return Some((
            "external_publish",
            "External publishing and public broadcasts always require human approval.".to_owned(),
        ));
    }

    None
}

fn replace_git_checkout_tokens(lower: &str) -> String {
    const NEEDLE: &str = "git checkout";
    const REPLACEMENT: &str = "git switch";

    let bytes = lower.as_bytes();
    let mut out = String::with_capacity(lower.len());
    let mut cursor = 0;

    while let Some(rel) = lower.get(cursor..).and_then(|rest| rest.find(NEEDLE)) {
        let start = cursor + rel;
        let end = start + NEEDLE.len();
        let prev_ok = start
            .checked_sub(1)
            .and_then(|idx| bytes.get(idx))
            .is_none_or(|byte| {
                matches!(
                    byte,
                    b' ' | b'\t' | b'\n' | b'\r' | b';' | b'&' | b'|' | b'(' | b'"' | b'\'' | b'`'
                )
            });
        let next_ok = bytes.get(end).is_none_or(|byte| {
            matches!(
                byte,
                b' ' | b'\t' | b'\n' | b'\r' | b';' | b'&' | b'|' | b')' | b'"' | b'\'' | b'`'
            )
        });
        if let Some(prefix) = lower.get(cursor..start) {
            out.push_str(prefix);
        }
        if prev_ok && next_ok {
            out.push_str(REPLACEMENT);
        } else {
            out.push_str(NEEDLE);
        }
        cursor = end;
    }
    if let Some(tail) = lower.get(cursor..) {
        out.push_str(tail);
    }
    out
}

fn is_pure_read_only_internal(candidate: &ActionCandidate) -> bool {
    if candidate.scope != ActionScope::Internal || candidate.reversible != Reversibility::Reversible
    {
        return false;
    }
    if candidate.action.starts_with("plugin.read.")
        || matches!(candidate.action.as_str(), "tool.read" | "tool.search")
    {
        return true;
    }
    if matches!(
        candidate.surface,
        ActionSurface::Shell | ActionSurface::Process
    ) {
        if let Some(cmd) = candidate.command_text() {
            return classify_shell_command_risk(cmd) == ShellRiskCap::ReadOnly;
        }
    }
    false
}

fn is_within_workspace(target: &str, workspace_root: Option<&Path>) -> bool {
    if target.is_empty() || target.starts_with('~') || target.contains("..") {
        return false;
    }
    let path = Path::new(target);
    if !path.is_absolute() {
        return true;
    }
    match workspace_root {
        Some(root) => {
            if path.starts_with(root) {
                return true;
            }
            if let (Ok(canon_p), Ok(canon_r)) = (
                sikemux_process::files::real_path(path),
                sikemux_process::files::real_path(root),
            ) {
                return canon_p.starts_with(canon_r);
            }
            false
        }
        None => false,
    }
}

fn is_executable_or_config_write(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    lower.ends_with(".sh")
        || lower.ends_with(".bash")
        || lower.ends_with(".zsh")
        || lower.ends_with(".py")
        || lower.ends_with(".rb")
        || lower.ends_with(".pl")
        || lower.ends_with(".ps1")
        || lower.ends_with(".bat")
        || lower.ends_with(".cmd")
        || lower.contains(".git/hooks")
        || lower.contains(".github/workflows")
        || lower.ends_with("makefile")
        || lower.ends_with("package.json")
        || lower.ends_with("cargo.toml")
}

fn is_safe_local_dev_command(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty()
        || trimmed.contains("&&")
        || trimmed.contains("||")
        || trimmed.contains(';')
        || trimmed.contains('|')
        || trimmed.contains('`')
        || trimmed.contains("$(")
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let prefixes = [
        "cargo test",
        "cargo check",
        "cargo clippy",
        "cargo fmt",
        "cargo build",
        "pnpm test",
        "pnpm check",
        "pnpm lint",
        "pnpm build",
        "npm test",
        "npm run test",
        "npm run lint",
        "npm run build",
        "pytest",
        "go test",
        "go vet",
        "jest",
        "vitest",
        "git status",
        "git diff",
        "git log",
        "ls",
        "rg ",
        "grep ",
        "cat ",
        "head ",
        "tail ",
    ];
    prefixes
        .iter()
        .any(|p| lower == p.trim() || lower.starts_with(p))
}
