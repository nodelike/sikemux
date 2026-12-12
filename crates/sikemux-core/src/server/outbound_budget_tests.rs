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
            classify_tool_call(&core, tool, &pr_args, "agent-dev", "/repo/content-iq").is_none(),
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
    for i in 0..5 {
        assert!(matches!(
            core.attention().check_outbound(&gmail_cand, now + i * 1000),
            OutboundDecision::Allow
        ));
        core.attention().record_send(OutboundSendRecord {
            at: now + i * 1000,
            plugin: gmail_cand.plugin.clone(),
            tool: gmail_cand.tool.clone(),
            scope: gmail_cand.scope,
            target: gmail_cand.target.clone(),
            agent_id: gmail_cand.agent_id.clone(),
            project: gmail_cand.project.clone(),
        });
    }
    assert!(matches!(
        core.attention().check_outbound(&gmail_cand, now + 60_000),
        OutboundDecision::Hold { limit: 5, .. }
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
    for i in 0..20 {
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
        core.attention().check_outbound(&slack_cand, now + 30_000),
        OutboundDecision::Hold { limit: 20, .. }
    ));

    // Explicit non-wildcard user rules are respected for both outbound and custom plugins.
    let mut policy = core.attention().policy();
    policy.outbound_rules.push(OutboundBudgetRule {
        id: "channel:slack".into(),
        scope: OutboundScope::Channel,
        target_pattern: "slack:*".into(),
        max_sends: 25,
        window_secs: 3600,
        bundle_window_secs: Some(30 * 60),
        release_cooldown_secs: None,
        overflow: OverflowMode::HoldForPersonCall,
    });
    policy.outbound_rules.push(OutboundBudgetRule {
        id: "channel:email".into(),
        scope: OutboundScope::Recipient,
        target_pattern: "email:*".into(),
        max_sends: 10,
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
        core.attention().check_outbound(&slack_cand, now + 30_000),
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

#[test]
fn classifier_fixes_read_nouns_verb_boundaries_channels_links_mcp_prefix_and_play_local() {
    let core = Core::new(Default::default(), None).unwrap();

    // Read-prefix tools whose nouns contain write words must remain reads.
    for read_action in [
        "list_invoices",
        "get_charge",
        "fetch_refund",
        "read_post",
        "list_comments",
        "search_replies",
        "get_send_history",
    ] {
        assert!(
            is_read_action(read_action),
            "{read_action} must be read-only"
        );
    }
    assert!(!is_read_action("get_or_create_customer"));
    assert!(!is_read_action("status_update"));

    // Substring verbs (dm in admin/readme, ship in membership/relationship) must not match.
    assert!(!is_default_outbound_surface("custom", "update_admin"));
    assert!(!is_default_outbound_surface("custom", "edit_readme"));
    assert_ne!(
        classify_scope("custom", "update_membership", &json!({})),
        OutboundScope::Release
    );
    assert_ne!(
        classify_scope("custom", "update_relationship", &json!({})),
        OutboundScope::Release
    );
    assert_eq!(
        classify_scope("custom", "ship_release", &json!({})),
        OutboundScope::Release
    );

    // mcp_{slug}_ prefix recognition.
    assert_eq!(
        split_plugin_and_action(&core, "mcp_slack_send_message"),
        ("mcp.slack".into(), "send_message".into())
    );
    assert_eq!(
        split_plugin_and_action(&core, "mcp_discord_send_message"),
        ("mcp.discord".into(), "send_message".into())
    );

    // Channel args beat RECIPIENT_VERBS for slack_send_message / discord_send_message.
    let slack_send = classify_tool_call(
        &core,
        "slack_send_message",
        &json!({ "channel": "#ops", "text": "deploy done" }),
        "a1",
        "/repo",
    )
    .unwrap();
    assert_eq!(slack_send.scope, OutboundScope::Channel);
    assert_eq!(slack_send.target, "channel:mcp.slack:#ops");

    let discord_send = classify_tool_call(
        &core,
        "discord_send_message",
        &json!({ "channel_id": "998877", "content": "hi" }),
        "a1",
        "/repo",
    )
    .unwrap();
    assert_eq!(discord_send.scope, OutboundScope::Channel);
    assert_eq!(discord_send.target, "channel:discord:998877");

    // No recipient target must not fall back to Recipient/"external".
    let no_target_send = classify_tool_call(
        &core,
        "slack_send_message",
        &json!({ "text": "hi" }),
        "a1",
        "/repo",
    )
    .unwrap();
    assert_eq!(no_target_send.scope, OutboundScope::Channel);

    // Slack archive link and camelCase threadTs target extraction.
    let slack_link = classify_tool_call(
        &core,
        "slack_reply_message",
        &json!({
            "link": "https://team.slack.com/archives/C01234ABCD/p1700000000",
            "text": "on it"
        }),
        "a1",
        "/repo",
    )
    .unwrap();
    assert_eq!(slack_link.scope, OutboundScope::Channel);
    assert_eq!(slack_link.target, "channel:mcp.slack:c01234abcd");

    let slack_thread = classify_tool_call(
        &core,
        "slack_post_message",
        &json!({ "threadTs": "1700000000.123456", "text": "update" }),
        "a1",
        "/repo",
    )
    .unwrap();
    assert_eq!(slack_thread.target, "channel:mcp.slack:1700000000.123456");

    // Local Google Play keystore/signing tools are exempt.
    for local_play in ["play_sign", "play_keystore_create", "play_keystore_add"] {
        assert!(
            classify_tool_call(
                &core,
                local_play,
                &json!({ "file": "/tmp/app.aab" }),
                "a1",
                "/repo"
            )
            .is_none(),
            "{local_play} must be exempt from OutboundBudget"
        );
    }
}
