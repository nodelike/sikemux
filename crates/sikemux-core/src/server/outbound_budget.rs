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
    "linear",
    "vercel",
    "cloudflare",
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
    "google_docs",
    "google_sheets",
    "outlook",
    "microsoft_calendar",
    "onedrive",
    "paypal",
    "webflow",
    "canva",
];

const READ_VERB_PREFIXES: &[&str] = &[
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
    "export_",
    "download_",
    "preview_",
];

const READ_EXACT_ACTIONS: &[&str] = &[
    "whoami", "profile", "health", "metrics", "logs", "traces", "status", "ping",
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
    if super::plugins::is_read_only_tool_call(core, tool_name, arguments) {
        return None;
    }
    let (plugin, action) = split_plugin_and_action(core, tool_name);
    let action_lower = action.to_ascii_lowercase();
    if is_local_googleplay_tool(&plugin, tool_name, &action_lower) {
        return None;
    }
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

fn is_local_googleplay_tool(plugin: &str, tool_name: &str, action_lower: &str) -> bool {
    let tool_lower = tool_name.to_ascii_lowercase();
    let is_play =
        plugin_slug(plugin).eq_ignore_ascii_case("googleplay") || tool_lower.starts_with("play_");
    if !is_play {
        return false;
    }
    tool_lower == "play_sign"
        || tool_lower.starts_with("play_keystore_")
        || matches!(
            action_lower,
            "sign" | "keystorecreate" | "keystore_create" | "keystoreadd" | "keystore_add"
        )
}

fn matches_action_verb(action: &str, verb: &str) -> bool {
    action == verb
        || action.starts_with(&format!("{verb}_"))
        || action.ends_with(&format!("_{verb}"))
        || action.contains(&format!("_{verb}_"))
}

fn is_default_outbound_surface(plugin: &str, action: &str) -> bool {
    if is_dev_or_ops_plugin(plugin) {
        return false;
    }
    if is_default_outbound_plugin(plugin) {
        return true;
    }
    RECIPIENT_VERBS
        .iter()
        .any(|verb| matches_action_verb(action, verb))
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

pub(crate) fn split_plugin_and_action(core: &Core, tool_name: &str) -> (String, String) {
    if let Some((plugin_id, action)) = super::plugins::manifest_tool_origin(core, tool_name) {
        return (plugin_id, action);
    }
    if let Some((plugin_id, action)) = super::plugins::remote_tool_origin(core, tool_name) {
        return (plugin_id, action);
    }
    let lower = tool_name.to_ascii_lowercase();
    for &slug in REMOTE_PRESET_SLUGS {
        let prefix_mcp = format!("mcp_{slug}_");
        if let Some(rest) = lower.strip_prefix(&prefix_mcp) {
            return (format!("mcp.{slug}"), rest.to_owned());
        }
        let mcp_prefix = format!("{slug}_mcp_");
        if let Some(rest) = lower.strip_prefix(&mcp_prefix) {
            return (format!("mcp.{slug}"), rest.to_owned());
        }
        let prefix = format!("{slug}_");
        if let Some(rest) = lower.strip_prefix(&prefix) {
            return (format!("mcp.{slug}"), rest.to_owned());
        }
    }
    if let Some(after_mcp) = lower.strip_prefix("mcp_") {
        if let Some((head, rest)) = after_mcp.split_once('_') {
            return (format!("mcp.{head}"), rest.to_owned());
        }
    }
    match lower.split_once('_') {
        Some((head, rest)) => (head.to_owned(), rest.to_owned()),
        None => ("plugin".to_owned(), lower),
    }
}

pub(crate) fn is_read_action(action: &str) -> bool {
    if READ_EXACT_ACTIONS.contains(&action) {
        return true;
    }
    if READ_VERB_PREFIXES
        .iter()
        .any(|prefix| action.starts_with(prefix))
    {
        let compound_write = WRITE_VERBS.iter().any(|verb| {
            action.contains(&format!("_or_{verb}")) || action.contains(&format!("_and_{verb}"))
        });
        return !compound_write;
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
    WRITE_VERBS
        .iter()
        .any(|verb| matches_action_verb(action, verb))
}

fn has_recipient_target(args: &Value) -> bool {
    first_string(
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
    .is_some()
        || first_array_string(args, &["to", "recipients", "attendees", "emails"]).is_some()
}

fn slack_channel_from_link(args: &Value) -> Option<String> {
    let link = first_string(args, &["link", "permalink", "url"])?;
    let (_, after_archives) = link.split_once("/archives/")?;
    let channel = after_archives
        .split(['/', '?', '#'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(channel.to_owned())
}

fn classify_scope(plugin: &str, action: &str, args: &Value) -> OutboundScope {
    if RELEASE_VERBS
        .iter()
        .any(|verb| matches_action_verb(action, verb))
    {
        return OutboundScope::Release;
    }
    let has_channel_arg = first_string(args, &["channel", "channel_id", "channelId"]).is_some()
        || slack_channel_from_link(args).is_some();
    if has_channel_arg {
        return OutboundScope::Channel;
    }
    let has_recipient_arg = has_recipient_target(args);
    let slug = plugin_slug(plugin).to_ascii_lowercase();
    if has_recipient_arg
        && (RECIPIENT_VERBS
            .iter()
            .any(|verb| matches_action_verb(action, verb))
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
                    | "microsoft_calendar"
                    | "calendar"
                    | "calendly"
                    | "slack"
                    | "discord"
                    | "teams"
                    | "telegram"
                    | "whatsapp"
            ))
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
            let raw = first_string(args, &["channel", "channel_id", "channelId"])
                .or_else(|| slack_channel_from_link(args))
                .or_else(|| {
                    first_string(
                        args,
                        &[
                            "thread_ts",
                            "threadTs",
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
                })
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
#[path = "outbound_budget_tests.rs"]
mod tests;
