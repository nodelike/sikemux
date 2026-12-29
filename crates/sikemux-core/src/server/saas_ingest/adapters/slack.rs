//! Slack passive cited ingestion adapter.
//!
//! Security & ACL invariant:
//! - Public channels (`!is_private && !is_im && !is_mpim`) map to `AclScope::Org` when an org is
//!   configured (otherwise `AclScope::Personal`).
//! - Private channels (`is_private && !is_im && !is_mpim`) NEVER enter org-wide scope: they are
//!   restricted strictly to explicit channel member principals (plus `owner_principal`).
//! - Direct messages (`is_im || is_mpim`) ALWAYS stay `AclScope::Personal` with `org_id = None`
//!   and principals restricted to `[owner_principal]` (never leaked into org scope!).

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    check_http_status, first_line_clipped, read_bounded_json, slug_token, MAX_API_JSON_BYTES,
};
use crate::server::saas_ingest::types::{
    AclPolicy, AclScope, AdapterError, NormalizedSaasRecord, SaasCitation, SaasConnectorKind,
    SaasIngestionAdapter, SyncBatch, SyncContext,
};

const SLACK_API_BASE: &str = "https://slack.com/api";
const MAX_CHANNELS_PER_SYNC: usize = 20;

pub(crate) struct SlackAdapter;

#[derive(Deserialize)]
struct ConversationsListResp {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    channels: Vec<SlackChannel>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct SlackChannel {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) is_private: bool,
    #[serde(default)]
    pub(crate) is_im: bool,
    #[serde(default)]
    pub(crate) is_mpim: bool,
    #[serde(default)]
    pub(crate) is_archived: bool,
    #[serde(default)]
    pub(crate) user: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SlackChannelCursor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    watermark_ts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_high_water_ts: Option<String>,
}

#[derive(Deserialize)]
struct SlackResponseMetadata {
    #[serde(default)]
    next_cursor: String,
}

#[derive(Deserialize)]
struct ConversationsHistoryResp {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    messages: Vec<SlackMessage>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    response_metadata: Option<SlackResponseMetadata>,
}

#[derive(Deserialize)]
struct ConversationsMembersResp {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    members: Vec<String>,
}

fn parse_channel_cursors(raw: Option<&str>) -> BTreeMap<String, SlackChannelCursor> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return BTreeMap::new();
    };
    if let Ok(map) = sikemux_base::json::from_str::<BTreeMap<String, SlackChannelCursor>>(text) {
        return map;
    }
    if let Ok(legacy) = sikemux_base::json::from_str::<BTreeMap<String, String>>(text) {
        return legacy
            .into_iter()
            .map(|(k, ts)| {
                (
                    k,
                    SlackChannelCursor {
                        watermark_ts: Some(ts),
                        next_cursor: None,
                        pending_high_water_ts: None,
                    },
                )
            })
            .collect();
    }
    BTreeMap::new()
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct SlackMessage {
    pub(crate) ts: String,
    #[serde(default)]
    pub(crate) thread_ts: Option<String>,
    #[serde(default)]
    pub(crate) user: Option<String>,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) reply_count: u64,
    #[serde(default)]
    pub(crate) subtype: Option<String>,
}

fn parse_slack_ts_ms(ts: &str) -> u64 {
    let mut parts = ts.trim().split('.');
    let secs = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let micros = parts
        .next()
        .and_then(|s| s.get(..3))
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    secs.saturating_mul(1_000).saturating_add(micros)
}

fn canonical_slack_url(domain: Option<&str>, channel_id: &str, ts: &str) -> String {
    let p_ts = ts.replace('.', "");
    let host = domain
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| {
            if d.contains('.') {
                d.to_owned()
            } else {
                format!("{d}.slack.com")
            }
        })
        .unwrap_or_else(|| "app.slack.com".to_owned());
    format!("https://{host}/archives/{channel_id}/p{p_ts}")
}

/// Computes the fail-closed ACL policy, store destination, and normalized record for a Slack
/// channel message/thread.
pub(crate) fn normalize_slack_thread(
    ctx: &SyncContext,
    channel: &SlackChannel,
    root: &SlackMessage,
    replies: &[SlackMessage],
    private_members: &[String],
) -> Option<NormalizedSaasRecord> {
    let thread_ts = root.thread_ts.as_deref().unwrap_or(&root.ts);
    let mut lines = Vec::new();
    let root_text = root.text.trim();
    if !root_text.is_empty() {
        let speaker = root.user.as_deref().unwrap_or("unknown");
        lines.push(format!("[{speaker}] {root_text}"));
    }
    let mut latest_ts = root.ts.clone();
    for reply in replies {
        if reply.ts == root.ts {
            continue;
        }
        let t = reply.text.trim();
        if t.is_empty() {
            continue;
        }
        if parse_slack_ts_ms(&reply.ts) > parse_slack_ts_ms(&latest_ts) {
            latest_ts = reply.ts.clone();
        }
        let speaker = reply.user.as_deref().unwrap_or("unknown");
        lines.push(format!("[{speaker}] {t}"));
    }
    if lines.is_empty() {
        return None;
    }

    let is_dm = channel.is_im || channel.is_mpim;
    let is_private_channel = channel.is_private && !is_dm;

    let (acl, org_id, target_store_key, visibility) = if is_dm {
        // Hard invariant: DMs / group DMs NEVER enter org scope.
        (
            AclPolicy::personal(ctx.owner_principal.clone()),
            None,
            Some("personal".to_owned()),
            if channel.is_im { "im" } else { "mpim" },
        )
    } else if is_private_channel {
        // Hard invariant: Private channels NEVER inherit org-wide visibility.
        let mut principals = vec![ctx.owner_principal.clone()];
        for member in private_members {
            let trimmed = member.trim();
            if !trimmed.is_empty() {
                principals.push(format!("slack_user:{trimmed}"));
            }
        }
        if let Some(project_key) = ctx
            .default_project_store_key
            .as_deref()
            .filter(|s| !s.is_empty() && ctx.allow_project_binding)
        {
            (
                AclPolicy::new(AclScope::Project, principals),
                ctx.default_org_id.clone(),
                Some(project_key.to_owned()),
                "private_channel",
            )
        } else {
            (
                AclPolicy::new(AclScope::Personal, principals),
                None,
                Some("personal".to_owned()),
                "private_channel",
            )
        }
    } else if let Some(org) = ctx
        .default_org_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        (
            AclPolicy::org(org, [ctx.owner_principal.clone()]),
            Some(org.to_owned()),
            None,
            "public_channel",
        )
    } else {
        (
            AclPolicy::personal(ctx.owner_principal.clone()),
            None,
            Some("personal".to_owned()),
            "public_channel",
        )
    };

    let channel_label = if !channel.name.trim().is_empty() {
        format!("#{}", channel.name.trim())
    } else if channel.is_im {
        format!("DM {}", channel.id)
    } else {
        channel.id.clone()
    };
    let preview = first_line_clipped(root_text, 96);
    let title = format!("Slack {channel_label}: {preview}");
    let updated_at_ms = parse_slack_ts_ms(&latest_ts);
    let canonical_url =
        canonical_slack_url(ctx.workspace_domain.as_deref(), &channel.id, thread_ts);
    let external_id = format!("{}:{thread_ts}", channel.id);

    let channel_slug = slug_token(if channel.name.trim().is_empty() {
        &channel.id
    } else {
        &channel.name
    });
    let topic_key = format!("slack-{visibility}-{channel_slug}");
    let topic_title = format!("Slack {channel_label}");

    let body_text = format!(
        "Channel: {channel_label} ({visibility})\nURL: {canonical_url}\n\n{}",
        lines.join("\n")
    );

    Some(NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::Slack,
            account_id: ctx.account_id.clone(),
            external_id,
            canonical_url,
            title: title.clone(),
            author: root.user.clone(),
            updated_at_ms,
        },
        kind: "slack_thread".to_owned(),
        body_text,
        acl,
        target_store_key,
        org_id,
        topic_key,
        topic_title,
        triggers: vec![channel_label, visibility.to_owned()],
        summary_claim: Some(format!("Slack thread: {title}")),
        extra_metadata: json!({
            "channelId": channel.id,
            "channelName": channel.name,
            "visibility": visibility,
            "dmPeerUser": if channel.is_im { channel.user.clone() } else { None },
            "threadTs": thread_ts,
            "replyCount": replies.len().saturating_sub(1).max(root.reply_count as usize),
        }),
    })
}

impl SaasIngestionAdapter for SlackAdapter {
    fn connector(&self) -> SaasConnectorKind {
        SaasConnectorKind::Slack
    }

    fn fetch_incremental<'a>(
        &'a self,
        http: &'a reqwest::Client,
        ctx: &'a SyncContext,
    ) -> Pin<Box<dyn Future<Output = Result<SyncBatch, AdapterError>> + Send + 'a>> {
        Box::pin(async move {
            let base = ctx.api_base(SLACK_API_BASE);
            let token = ctx.credential.expose();
            let mut channel_cursors = parse_channel_cursors(ctx.cursor.as_deref());

            let list_resp = http
                .get(format!("{base}/conversations.list"))
                .bearer_auth(token)
                .query(&[
                    ("types", "public_channel,private_channel,mpim,im"),
                    ("exclude_archived", "true"),
                    ("limit", "50"),
                ])
                .send()
                .await
                .map_err(|e| {
                    AdapterError::Transient(format!("Slack conversations.list failed: {e}"))
                })?;
            let list_resp = check_http_status(list_resp, "Slack conversations.list").await?;
            let listed: ConversationsListResp =
                read_bounded_json(list_resp, "Slack conversations.list", MAX_API_JSON_BYTES)
                    .await?;
            if !listed.ok {
                let err = listed.error.unwrap_or_else(|| "unknown_error".to_owned());
                if err == "invalid_auth" || err == "token_revoked" || err == "not_authed" {
                    return Err(AdapterError::Unauthorized(format!(
                        "Slack auth error: {err}"
                    )));
                }
                return Err(AdapterError::Fatal(format!(
                    "Slack conversations.list error: {err}"
                )));
            }

            let max_items = ctx.max_items.clamp(1, 100);
            let mut records = Vec::new();
            let mut has_more = false;

            for channel in listed
                .channels
                .into_iter()
                .filter(|c| !c.is_archived)
                .take(MAX_CHANNELS_PER_SYNC)
            {
                let remaining = max_items.saturating_sub(records.len());
                if remaining == 0 {
                    has_more = true;
                    break;
                }
                let page_limit = remaining.min(20);
                let mut ch_cursor = channel_cursors
                    .get(&channel.id)
                    .cloned()
                    .unwrap_or_default();
                let oldest = ch_cursor.watermark_ts.clone();
                let mut hist_req = http
                    .get(format!("{base}/conversations.history"))
                    .bearer_auth(token)
                    .query(&[
                        ("channel", channel.id.as_str()),
                        ("limit", &page_limit.to_string()),
                    ]);
                if let Some(ref ts) = oldest {
                    hist_req = hist_req.query(&[("oldest", ts.as_str())]);
                }
                if let Some(ref nc) = ch_cursor.next_cursor {
                    hist_req = hist_req.query(&[("cursor", nc.as_str())]);
                }
                let hist_resp = hist_req.send().await.map_err(|e| {
                    AdapterError::Transient(format!("Slack conversations.history failed: {e}"))
                })?;
                let hist_resp = check_http_status(hist_resp, "Slack conversations.history").await?;
                let history: ConversationsHistoryResp =
                    read_bounded_json(hist_resp, "Slack conversations.history", MAX_API_JSON_BYTES)
                        .await?;
                if !history.ok {
                    if let Some(err) = history.error.as_deref() {
                        if err == "invalid_auth" || err == "token_revoked" || err == "not_authed" {
                            return Err(AdapterError::Unauthorized(format!(
                                "Slack auth error: {err}"
                            )));
                        }
                        if err == "ratelimited" {
                            return Err(AdapterError::RateLimited {
                                retry_after_ms: 60_000,
                                message: "Slack conversations.history rate limited".to_owned(),
                            });
                        }
                    }
                    continue;
                }

                let private_members = if channel.is_private && !channel.is_im && !channel.is_mpim {
                    let mem_resp = http
                        .get(format!("{base}/conversations.members"))
                        .bearer_auth(token)
                        .query(&[("channel", channel.id.as_str()), ("limit", "200")])
                        .send()
                        .await
                        .map_err(|e| {
                            AdapterError::Transient(format!(
                                "Slack conversations.members failed: {e}"
                            ))
                        })?;
                    let mem_resp =
                        check_http_status(mem_resp, "Slack conversations.members").await?;
                    let members: ConversationsMembersResp = read_bounded_json(
                        mem_resp,
                        "Slack conversations.members",
                        MAX_API_JSON_BYTES,
                    )
                    .await?;
                    if !members.ok {
                        let err = members.error.unwrap_or_else(|| "unknown_error".to_owned());
                        if err == "invalid_auth" || err == "token_revoked" || err == "not_authed" {
                            return Err(AdapterError::Unauthorized(format!(
                                "Slack auth error: {err}"
                            )));
                        }
                        return Err(AdapterError::Transient(format!(
                            "Slack conversations.members failed for `{}`: {err}",
                            channel.id
                        )));
                    }
                    members.members
                } else {
                    Vec::new()
                };

                let mut high_water = ch_cursor
                    .pending_high_water_ts
                    .clone()
                    .or_else(|| oldest.clone());
                // Consume the entire page so descending pagination never skips older messages
                // between watermark and page end.
                for msg in history.messages {
                    if msg.subtype.is_some() {
                        continue;
                    }
                    if oldest.as_deref() == Some(msg.ts.as_str()) {
                        continue;
                    }
                    let mut replies = Vec::new();
                    if msg.reply_count > 0 {
                        let rep_resp = http
                            .get(format!("{base}/conversations.replies"))
                            .bearer_auth(token)
                            .query(&[
                                ("channel", channel.id.as_str()),
                                ("ts", msg.ts.as_str()),
                                ("limit", "20"),
                            ])
                            .send()
                            .await
                            .map_err(|e| {
                                AdapterError::Transient(format!(
                                    "Slack conversations.replies failed: {e}"
                                ))
                            })?;
                        let rep_resp =
                            check_http_status(rep_resp, "Slack conversations.replies").await?;
                        let parsed: ConversationsHistoryResp = read_bounded_json(
                            rep_resp,
                            "Slack conversations.replies",
                            MAX_API_JSON_BYTES,
                        )
                        .await?;
                        if !parsed.ok {
                            let err = parsed.error.unwrap_or_else(|| "unknown_error".to_owned());
                            if err == "invalid_auth"
                                || err == "token_revoked"
                                || err == "not_authed"
                            {
                                return Err(AdapterError::Unauthorized(format!(
                                    "Slack auth error: {err}"
                                )));
                            }
                            if err == "ratelimited" {
                                return Err(AdapterError::RateLimited {
                                    retry_after_ms: 60_000,
                                    message: "Slack conversations.replies rate limited".to_owned(),
                                });
                            }
                            if err != "thread_not_found" {
                                return Err(AdapterError::Transient(format!(
                                    "Slack conversations.replies failed: {err}"
                                )));
                            }
                        } else {
                            replies = parsed.messages;
                        }
                    }

                    if let Some(rec) =
                        normalize_slack_thread(ctx, &channel, &msg, &replies, &private_members)
                    {
                        if high_water
                            .as_deref()
                            .is_none_or(|prev| parse_slack_ts_ms(&msg.ts) > parse_slack_ts_ms(prev))
                        {
                            high_water = Some(msg.ts.clone());
                        }
                        records.push(rec);
                    }
                }

                let page_next_cursor = history
                    .response_metadata
                    .map(|m| m.next_cursor.trim().to_owned())
                    .filter(|s| !s.is_empty());
                if history.has_more && page_next_cursor.is_some() {
                    // Descending pagination still in progress: checkpoint cursor & high-water mark
                    // WITHOUT advancing `watermark_ts` until the page chain completes.
                    ch_cursor.next_cursor = page_next_cursor;
                    ch_cursor.pending_high_water_ts = high_water;
                    has_more = true;
                } else {
                    ch_cursor.watermark_ts = high_water;
                    ch_cursor.next_cursor = None;
                    ch_cursor.pending_high_water_ts = None;
                }
                if ch_cursor.watermark_ts.is_some() || ch_cursor.next_cursor.is_some() {
                    channel_cursors.insert(channel.id.clone(), ch_cursor);
                }
            }

            let next_cursor = if channel_cursors.is_empty() {
                ctx.cursor.clone()
            } else {
                serde_json::to_string(&channel_cursors).ok()
            };

            Ok(SyncBatch {
                records,
                next_cursor,
                has_more,
            })
        })
    }
}
