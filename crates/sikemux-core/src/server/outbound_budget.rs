use serde_json::Value;
use sha2::{Digest, Sha256};
use sikemux_repo::server::attention::{
    is_default_outbound_plugin, is_dev_or_ops_plugin, plugin_slug, OutboundCandidate,
    OutboundSendRecord,
};
use sikemux_repo::server::repo_state::RepoParts;
use sikemux_view::attention::OutboundScope;

use super::Core;

const REMOTE_PRESET_SLUGS: &[&str] = &[
    "notion",
    "sentry",
    "atlassian",
    "stripe",
    "supabase",
    "posthog",
    "datadog",
    "intercom",
    "neon",
    "netlify",
    "railway",
    "prisma",
    "workos",
    "todoist",
    "huggingface",
    "context7",
    "figma",
    "asana",
    "hubspot",
    "slack",
    "gmail",
    "google_drive",
    "google_calendar",
    "paypal",
    "webflow",
    "canva",
];

const READ_PREFIXES: &[&str] = &[
    "get_",
    "list_",
    "read_",
    "search_",
    "query_",
    "fetch_",
    "describe_",
    "inspect_",
    "find_",
    "check_",
    "view_",
    "show_",
    "count_",
    "lookup_",
    "whoami",
    "profile",
    "health",
    "metrics",
    "logs",
    "traces",
    "status",
    "ping",
    "export_",
    "download_",
    "preview_",
];

const RELEASE_VERBS: &[&str] = &[
    "publish",
    "release",
    "promote",
    "rollout",
    "broadcast",
    "launch",
    "ship",
    "create_release",
];

const RECIPIENT_VERBS: &[&str] = &[
    "send_email",
    "send_mail",
    "reply_email",
    "forward_email",
    "send_message",
    "send_dm",
    "dm",
    "direct_message",
    "invite",
    "notify",
    "invoice",
    "charge",
    "refund",
    "payout",
    "reply_conversation",
    "contact_reply",
    "create_event",
    "send_invite",
];

const WRITE_VERBS: &[&str] = &[
    "send",
    "post",
    "reply",
    "comment",
    "create",
    "update",
    "edit",
    "delete",
    "remove",
    "close",
    "reopen",
    "assign",
    "transition",
    "upsert",
    "write",
    "put",
    "patch",
    "add",
    "submit",
    "approve",
    "decline",
    "review",
    "run",
    "abort",
    "cancel",
    "stop",
    "rerun",
    "invite",
    "share",
    "publish",
    "deploy",
    "redeploy",
    "promote",
    "release",
    "merge",
    "notify",
    "broadcast",
    "charge",
    "refund",
    "invoice",
];

pub(crate) fn classify_tool_call(
    core: &Core,
    tool_name: &str,
    arguments: &Value,
    agent_id: &str,
    project: &str,
) -> Option<OutboundCandidate> {
    if super::plugins::is_read_only_tool(core, tool_name) {
        return None;
    }
    let (plugin, action) = split_plugin_and_action(core, tool_name);
    let action_lower = action.to_ascii_lowercase();
    if is_read_action(&action_lower) {
        return None;
    }
    let manifest_writes = super::plugins::is_write_tool(core, tool_name);
    if !manifest_writes && !looks_like_write(&action_lower) {
        return None;
    }

    let scope = classify_scope(&plugin, &action_lower, arguments);
    let (target, display_target) = extract_target(&plugin, scope, arguments, project);
    let summary = summarize_call(&plugin, &action, &display_target, arguments);

    let candidate = OutboundCandidate {
        plugin,
        tool: tool_name.to_owned(),
        scope,
        target,
        display_target,
        summary,
        agent_id: agent_id.to_owned(),
        project: project.to_owned(),
    };
    if !is_default_outbound_surface(&candidate.plugin, &action_lower)
        && !core.attention().has_explicit_rule(&candidate)
    {
        return None;
    }

    Some(candidate)
}

fn is_default_outbound_surface(plugin: &str, action: &str) -> bool {
    if is_dev_or_ops_plugin(plugin) {
        return false;
    }
    if is_default_outbound_plugin(plugin) {
        return true;
    }
    RECIPIENT_VERBS.iter().any(|verb| action.contains(verb))
        || matches!(
            action,
            "broadcast" | "tweet" | "publish_post" | "publish_newsletter"
        )
}

pub(crate) fn record_completed(core: &Core, candidate: &OutboundCandidate) {
    core.attention().record_send(OutboundSendRecord {
        at: sikemux_process::clock::epoch_ms(),
        plugin: candidate.plugin.clone(),
        tool: candidate.tool.clone(),
        scope: candidate.scope,
        target: candidate.target.clone(),
        agent_id: candidate.agent_id.clone(),
        project: candidate.project.clone(),
    });
}

fn split_plugin_and_action(core: &Core, tool_name: &str) -> (String, String) {
    if let Some((plugin_id, action)) = super::plugins::manifest_tool_origin(core, tool_name) {
        return (plugin_id, action);
    }
    let lower = tool_name.to_ascii_lowercase();
    for &slug in REMOTE_PRESET_SLUGS {
        let mcp_prefix = format!("{slug}_mcp_");
        if let Some(rest) = lower.strip_prefix(&mcp_prefix) {
            return (format!("mcp.{slug}"), rest.to_owned());
        }
        let prefix = format!("{slug}_");
        if let Some(rest) = lower.strip_prefix(&prefix) {
            return (format!("mcp.{slug}"), rest.to_owned());
        }
    }
    match lower.split_once('_') {
        Some((head, rest)) => (head.to_owned(), rest.to_owned()),
        None => ("plugin".to_owned(), lower),
    }
}

fn is_read_action(action: &str) -> bool {
    if READ_PREFIXES
        .iter()
        .any(|prefix| action.starts_with(prefix))
    {
        return !WRITE_VERBS
            .iter()
            .any(|verb| action.contains(&format!("_{verb}")) || action == *verb);
    }
    matches!(
        action,
        "list"
            | "get"
            | "read"
            | "search"
            | "query"
            | "pulls"
            | "pull"
            | "pull_files"
            | "issues"
            | "issue"
            | "comments"
            | "pipelines"
            | "pipeline"
            | "step_log"
            | "deployments"
            | "deployment"
            | "projects"
            | "zones"
            | "accounts"
            | "dns_list"
            | "workers"
            | "pages"
            | "env"
            | "domains"
            | "services"
            | "dashboards"
            | "fields"
            | "databases"
            | "tables"
            | "profiles"
            | "identity"
            | "cost"
            | "jobs"
            | "executions"
            | "execution"
            | "export"
    )
}

fn looks_like_write(action: &str) -> bool {
    WRITE_VERBS.iter().any(|verb| {
        action == *verb
            || action.starts_with(&format!("{verb}_"))
            || action.ends_with(&format!("_{verb}"))
            || action.contains(&format!("_{verb}_"))
    })
}

fn classify_scope(plugin: &str, action: &str, args: &Value) -> OutboundScope {
    if RELEASE_VERBS.iter().any(|verb| action.contains(verb)) {
        return OutboundScope::Release;
    }
    let has_recipient_arg = first_string(
        args,
        &[
            "to",
            "email",
            "recipient",
            "recipients",
            "user",
            "user_id",
            "userId",
            "contact",
            "contact_id",
            "contactId",
            "customer",
            "customer_email",
            "customerEmail",
            "attendee",
            "attendees",
        ],
    )
    .is_some();
    let slug = plugin_slug(plugin).to_ascii_lowercase();
    if RECIPIENT_VERBS.iter().any(|verb| action.contains(verb))
        || matches!(
            slug.as_str(),
            "gmail"
                | "email"
                | "mail"
                | "outlook"
                | "resend"
                | "sendgrid"
                | "mailgun"
                | "postmark"
                | "intercom"
                | "hubspot"
                | "zendesk"
                | "freshdesk"
                | "salesforce"
                | "stripe"
                | "paypal"
                | "paddle"
                | "google_calendar"
                | "calendar"
                | "calendly"
        )
        || (slug == "slack"
            && has_recipient_arg
            && first_string(args, &["channel", "channel_id", "channelId"]).is_none())
    {
        return OutboundScope::Recipient;
    }
    OutboundScope::Channel
}

fn extract_target(
    plugin: &str,
    scope: OutboundScope,
    args: &Value,
    project: &str,
) -> (String, String) {
    match scope {
        OutboundScope::Release => {
            let raw = first_string(
                args,
                &[
                    "project",
                    "projectId",
                    "project_id",
                    "site",
                    "siteId",
                    "site_id",
                    "service",
                    "serviceId",
                    "service_id",
                    "deployment",
                    "deploymentId",
                    "repo",
                    "repository",
                    "name",
                    "zone",
                    "zone_id",
                    "domain",
                ],
            )
            .or_else(|| repo_from_args(args))
            .unwrap_or_else(|| project_tail(project));
            let key = format!("release:{plugin}:{}", normalize_token(&raw));
            let display = format!("{plugin} release ({})", clip_label(&raw, 40));
            (key, display)
        }
        OutboundScope::Recipient => {
            let raw = first_string(
                args,
                &[
                    "to",
                    "email",
                    "recipient",
                    "customer_email",
                    "customerEmail",
                    "contact",
                    "contact_id",
                    "contactId",
                    "customer",
                    "user_id",
                    "userId",
                    "user",
                    "conversation_id",
                    "conversationId",
                    "attendee",
                ],
            )
            .or_else(|| first_array_string(args, &["to", "recipients", "attendees", "emails"]))
            .unwrap_or_else(|| "external".to_owned());
            let norm = raw.trim().to_ascii_lowercase();
            let digest = short_hash(&norm);
            let key = format!("recipient:{plugin}:{digest}");
            let display = safe_recipient_label(plugin, &raw);
            (key, display)
        }
        OutboundScope::Channel => {
            let raw = first_string(
                args,
                &[
                    "channel",
                    "channel_id",
                    "channelId",
                    "thread_ts",
                    "issue",
                    "issue_key",
                    "issueKey",
                    "pull_id",
                    "pullId",
                    "pr",
                    "page_id",
                    "pageId",
                    "database_id",
                    "databaseId",
                    "project_key",
                    "projectKey",
                    "team_id",
                    "teamId",
                    "board_id",
                    "boardId",
                    "workspace",
                    "repo",
                    "repository",
                ],
            )
            .or_else(|| repo_from_args(args))
            .unwrap_or_else(|| project_tail(project));
            let key = format!("channel:{plugin}:{}", normalize_token(&raw));
            let display = format!("{plugin} ({})", clip_label(&raw, 40));
            (key, display)
        }
        OutboundScope::Unknown => (format!("other:{plugin}"), plugin.to_owned()),
    }
}

fn safe_recipient_label(plugin: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((_, domain)) = trimmed.split_once('@') {
        let domain = domain
            .split(['>', ',', ';', ' '])
            .next()
            .unwrap_or("")
            .trim();
        if !domain.is_empty() {
            return format!("{plugin} recipient ({})", clip_label(domain, 36));
        }
        return format!("{plugin} recipient");
    }
    format!("{plugin} recipient ({})", clip_label(trimmed, 24))
}

fn summarize_call(plugin: &str, action: &str, display_target: &str, args: &Value) -> String {
    let snippet = first_string(
        args,
        &["subject", "title", "summary", "text", "body", "message"],
    );
    match snippet {
        Some(text) => format!(
            "{plugin}.{action} -> {display_target}: {}",
            clip_label(&text, 80)
        ),
        None => format!("{plugin}.{action} -> {display_target}"),
    }
}

fn repo_from_args(args: &Value) -> Option<String> {
    let owner = first_string(args, &["owner", "workspace", "org"])?;
    let name = first_string(args, &["name", "repo", "repo_slug"])?;
    Some(format!("{owner}/{name}"))
}

fn first_string(args: &Value, keys: &[&str]) -> Option<String> {
    let map = args.as_object()?;
    for &key in keys {
        if let Some(val) = map.get(key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn first_array_string(args: &Value, keys: &[&str]) -> Option<String> {
    let map = args.as_object()?;
    for &key in keys {
        if let Some(arr) = map.get(key).and_then(Value::as_array) {
            for item in arr {
                if let Some(val) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    return Some(val.to_owned());
                }
                if let Some(val) = item
                    .get("email")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(val.to_owned());
                }
            }
        }
    }
    None
}

fn project_tail(project: &str) -> String {
    std::path::Path::new(project)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("default")
        .to_owned()
}

fn normalize_token(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '/' | '#' | '.') {
                ch
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

fn short_hash(value: &str) -> String {
    let hex = hex::encode(Sha256::digest(value.as_bytes()));
    hex.chars().take(12).collect()
}

fn clip_label(text: &str, max_chars: usize) -> String {
    let one_line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max_chars {
        one_line
    } else {
        let mut out: String = one_line.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;
    use serde_json::json;
    use sikemux_repo::server::attention::OutboundDecision;
    use sikemux_view::attention::{OutboundBudgetRule, OverflowMode};

    #[test]
    fn bitbucket_and_dev_tools_are_not_rate_capped_by_default() {
        let core = Core::new(Default::default(), None).unwrap();
        let now = 1_700_000_000_000u64;
        let pr_args = json!({
            "owner": "benplat",
            "repo": "ai-service",
            "title": "Fix pipeline",
            "body": "Updated tests"
        });

        for tool in [
            "bitbucket_create_pull",
            "bitbucket_edit_pull",
            "bitbucket_comment",
            "bitbucket_review",
            "bitbucket_merge",
        ] {
            assert!(
                classify_tool_call(&core, tool, &pr_args, "agent-dev", "/repo/content-iq")
                    .is_none(),
                "{tool} must not be classified for OutboundBudget by default"
            );
        }

        // Direct AttentionKernel check with sikemux.bitbucket candidate after 4+ sends in 24h.
        let bb_candidate = OutboundCandidate {
            plugin: "sikemux.bitbucket".into(),
            tool: "bitbucket_comment".into(),
            scope: OutboundScope::Channel,
            target: "channel:sikemux.bitbucket:benplat/ai-service".into(),
            display_target: "sikemux.bitbucket (benplat/ai-service)".into(),
            summary: "sikemux.bitbucket.comment -> sikemux.bitbucket (benplat/ai-service)".into(),
            agent_id: "agent-dev".into(),
            project: "/repo/content-iq".into(),
        };
        for offset in 0..5 {
            core.attention().record_send(OutboundSendRecord {
                at: now + offset * 1000,
                plugin: bb_candidate.plugin.clone(),
                tool: bb_candidate.tool.clone(),
                scope: bb_candidate.scope,
                target: bb_candidate.target.clone(),
                agent_id: bb_candidate.agent_id.clone(),
                project: bb_candidate.project.clone(),
            });
            assert!(
                matches!(
                    core.attention()
                        .check_outbound(&bb_candidate, now + (offset + 1) * 1000),
                    OutboundDecision::Allow
                ),
                "sikemux.bitbucket must not hit default wildcard channel cap"
            );
        }

        assert_ne!(
            classify_scope("sikemux.bitbucket", "merge", &pr_args),
            OutboundScope::Release,
            "merge must never trigger Release scope cooldown"
        );
        assert_ne!(
            classify_scope("sikemux.github", "push", &pr_args),
            OutboundScope::Release,
            "push must never trigger Release scope cooldown"
        );

        for dev_tool in [
            "github_create_pull",
            "github_comment",
            "jira_create",
            "linear_update",
            "notion_create_page",
            "asana_create_task",
            "todoist_add_task",
            "figma_comment",
            "rundeck_run",
            "aws_ec2",
            "cloudflare_dns_upsert",
            "vercel_redeploy",
            "db_write",
            "supabase_update",
            "prisma_update",
            "neon_create_branch",
            "netlify_deploy",
            "railway_redeploy",
            "sentry_update",
            "posthog_create",
            "datadog_create",
            "signoz_update",
            "workos_create_user",
            "webflow_publish_site",
            "canva_create",
            "huggingface_create",
            "context7_update",
        ] {
            assert!(
                classify_tool_call(&core, dev_tool, &pr_args, "agent-dev", "/repo/content-iq")
                    .is_none(),
                "{dev_tool} must not be classified for OutboundBudget by default"
            );
        }
    }

    #[test]
    fn gmail_and_slack_caps_and_explicit_rules_still_apply() {
        let core = Core::new(Default::default(), None).unwrap();
        let now = 1_700_000_000_000u64;

        let gmail_args = json!({
            "to": "alice@example.com",
            "subject": "Follow-up",
            "body": "Hello"
        });
        let gmail_cand = classify_tool_call(
            &core,
            "gmail_send_email",
            &gmail_args,
            "agent-comms",
            "/repo/app",
        )
        .expect("gmail_send_email must be classified");
        assert_eq!(gmail_cand.scope, OutboundScope::Recipient);
        assert!(matches!(
            core.attention().check_outbound(&gmail_cand, now),
            OutboundDecision::Allow
        ));
        core.attention().record_send(OutboundSendRecord {
            at: now,
            plugin: gmail_cand.plugin.clone(),
            tool: gmail_cand.tool.clone(),
            scope: gmail_cand.scope,
            target: gmail_cand.target.clone(),
            agent_id: gmail_cand.agent_id.clone(),
            project: gmail_cand.project.clone(),
        });
        assert!(matches!(
            core.attention().check_outbound(&gmail_cand, now + 60_000),
            OutboundDecision::Hold { limit: 1, .. }
        ));

        let slack_args = json!({
            "channel": "#general",
            "text": "Release update"
        });
        let slack_cand = classify_tool_call(
            &core,
            "slack_post_message",
            &slack_args,
            "agent-comms",
            "/repo/app",
        )
        .expect("slack_post_message must be classified");
        assert_eq!(slack_cand.scope, OutboundScope::Channel);
        for i in 0..3 {
            assert!(matches!(
                core.attention().check_outbound(&slack_cand, now + i * 1000),
                OutboundDecision::Allow
            ));
            core.attention().record_send(OutboundSendRecord {
                at: now + i * 1000,
                plugin: slack_cand.plugin.clone(),
                tool: slack_cand.tool.clone(),
                scope: slack_cand.scope,
                target: slack_cand.target.clone(),
                agent_id: slack_cand.agent_id.clone(),
                project: slack_cand.project.clone(),
            });
        }
        assert!(matches!(
            core.attention().check_outbound(&slack_cand, now + 10_000),
            OutboundDecision::Hold { limit: 3, .. }
        ));

        // Explicit non-wildcard user rules are respected for both outbound and custom plugins.
        let mut policy = core.attention().policy();
        policy.outbound_rules.push(OutboundBudgetRule {
            id: "channel:slack".into(),
            scope: OutboundScope::Channel,
            target_pattern: "slack:*".into(),
            max_sends: 5,
            window_secs: 3600,
            bundle_window_secs: Some(30 * 60),
            release_cooldown_secs: None,
            overflow: OverflowMode::HoldForPersonCall,
        });
        policy.outbound_rules.push(OutboundBudgetRule {
            id: "channel:email".into(),
            scope: OutboundScope::Recipient,
            target_pattern: "email:*".into(),
            max_sends: 2,
            window_secs: 86_400,
            bundle_window_secs: None,
            release_cooldown_secs: None,
            overflow: OverflowMode::HoldForPersonCall,
        });
        policy.outbound_rules.push(OutboundBudgetRule {
            id: "custom:bitbucket".into(),
            scope: OutboundScope::Channel,
            target_pattern: "bitbucket:*".into(),
            max_sends: 2,
            window_secs: 3600,
            bundle_window_secs: None,
            release_cooldown_secs: None,
            overflow: OverflowMode::HoldForPersonCall,
        });
        core.attention().set_policy(policy);
        assert!(matches!(
            core.attention().check_outbound(&slack_cand, now + 10_000),
            OutboundDecision::Allow
        ));
        assert!(matches!(
            core.attention().check_outbound(&gmail_cand, now + 60_000),
            OutboundDecision::Allow
        ));
        let bb_args = json!({ "owner": "benplat", "repo": "ai-service", "body": "LGTM" });
        let explicit_bb = classify_tool_call(
            &core,
            "bitbucket_comment",
            &bb_args,
            "agent-dev",
            "/repo/content-iq",
        )
        .expect("explicit non-wildcard bitbucket:* rule must be respected");
        assert_eq!(explicit_bb.scope, OutboundScope::Channel);
    }
}
