//! Notion passive cited ingestion adapter (pages & databases).
//!
//! Security & ACL invariant (fail-closed):
//! - The Notion REST API (`2022-06-28`) returns `parent.type == "workspace"` or `"page_id"` for
//!   BOTH private and shared pages, with no reliable server-side visibility bit.
//! - Therefore, ALL Notion objects FAIL CLOSED to `AclScope::Personal` (`[owner_principal]`)
//!   UNLESS explicitly proven org-shared via either an owner-configured `allowed_shared_ids`
//!   allowlist matching the object ID or its parent page/database/teamspace ID, or an explicit
//!   `public_url`.
//! - Any object carrying explicit private markers (`is_private == true`, `visibility == "private"`,
//!   `parent.type == "user_id"`, or `parent.private == true`) ALWAYS stays `AclScope::Personal`.

use std::future::Future;
use std::pin::Pin;

use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{
    check_http_status, parse_rfc3339_ms, read_bounded_json, slug_token, MAX_API_JSON_BYTES,
};
use crate::server::saas_ingest::types::{
    AclPolicy, AdapterError, NormalizedSaasRecord, SaasCitation, SaasConnectorKind,
    SaasIngestionAdapter, SyncBatch, SyncContext,
};

const NOTION_API_BASE: &str = "https://api.notion.com/v1";
const NOTION_VERSION: &str = "2022-06-28";

pub(crate) struct NotionAdapter;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NotionCursor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    watermark_iso: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_high_water_iso: Option<String>,
}

fn parse_notion_cursor(raw: Option<&str>) -> NotionCursor {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return NotionCursor::default();
    };
    if let Ok(cur) = sikemux_base::json::from_str::<NotionCursor>(text) {
        return cur;
    }
    NotionCursor {
        watermark_iso: Some(text.to_owned()),
        next_cursor: None,
        pending_high_water_iso: None,
    }
}

#[derive(Deserialize)]
struct NotionSearchResp {
    #[serde(default)]
    results: Vec<NotionObject>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct NotionObject {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) object: String,
    #[serde(default)]
    pub(crate) url: Option<String>,
    #[serde(default)]
    pub(crate) last_edited_time: Option<String>,
    #[serde(default)]
    pub(crate) archived: bool,
    #[serde(default)]
    pub(crate) in_trash: bool,
    #[serde(default)]
    pub(crate) parent: Value,
    #[serde(default)]
    pub(crate) properties: Value,
    #[serde(default)]
    pub(crate) title: Vec<Value>,
    #[serde(default)]
    pub(crate) public_url: Option<String>,
    #[serde(default)]
    pub(crate) is_private: Option<bool>,
    #[serde(default)]
    pub(crate) visibility: Option<String>,
}

#[derive(Deserialize)]
struct NotionBlocksResp {
    #[serde(default)]
    results: Vec<Value>,
}

fn extract_rich_text(items: &[Value]) -> String {
    let mut out = String::new();
    for item in items {
        if let Some(plain) = item.get("plain_text").and_then(Value::as_str) {
            out.push_str(plain);
        }
    }
    out.trim().to_owned()
}

fn extract_notion_title(obj: &NotionObject) -> String {
    if !obj.title.is_empty() {
        let t = extract_rich_text(&obj.title);
        if !t.is_empty() {
            return t;
        }
    }
    if let Some(props) = obj.properties.as_object() {
        for val in props.values() {
            if val.get("type").and_then(Value::as_str) == Some("title") {
                if let Some(arr) = val.get("title").and_then(Value::as_array) {
                    let t = extract_rich_text(arr);
                    if !t.is_empty() {
                        return t;
                    }
                }
            }
        }
    }
    format!("Notion {} {}", obj.object, obj.id)
}

fn extract_blocks_plain_text(blocks: &[Value]) -> String {
    let mut lines = Vec::new();
    for block in blocks {
        let Some(kind) = block.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(content) = block.get(kind) else {
            continue;
        };
        if let Some(rt) = content.get("rich_text").and_then(Value::as_array) {
            let line = extract_rich_text(rt);
            if !line.is_empty() {
                let prefix = match kind {
                    "heading_1" => "# ",
                    "heading_2" => "## ",
                    "heading_3" => "### ",
                    "bulleted_list_item" | "numbered_list_item" => "- ",
                    "to_do" => {
                        if content.get("checked").and_then(Value::as_bool) == Some(true) {
                            "- [x] "
                        } else {
                            "- [ ] "
                        }
                    }
                    _ => "",
                };
                lines.push(format!("{prefix}{line}"));
            }
        }
    }
    lines.join("\n")
}

fn normalize_notion_id(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_notion_explicitly_private(obj: &NotionObject) -> bool {
    if obj.is_private == Some(true) {
        return true;
    }
    if obj
        .visibility
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case("private"))
    {
        return true;
    }
    let parent_type = obj
        .parent
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if parent_type == "user_id" {
        return true;
    }
    if obj.parent.get("private").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    false
}

/// Fail-closed check whether a Notion object is proven org-shared.
/// Arbitrary `workspace`/`page_id`/`database_id` objects NEVER auto-promote to `AclScope::Org`.
fn is_notion_proven_shared(ctx: &SyncContext, obj: &NotionObject) -> bool {
    if is_notion_explicitly_private(obj) {
        return false;
    }
    if obj
        .public_url
        .as_deref()
        .map(str::trim)
        .is_some_and(|u| !u.is_empty())
    {
        return true;
    }
    if ctx.allowed_shared_ids.is_empty() {
        return false;
    }
    let obj_id = normalize_notion_id(&obj.id);
    let parent_type = obj
        .parent
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let parent_id = obj
        .parent
        .get(parent_type)
        .and_then(Value::as_str)
        .map(normalize_notion_id)
        .filter(|s| !s.is_empty());

    ctx.allowed_shared_ids.iter().any(|raw| {
        let allowed = normalize_notion_id(raw);
        if allowed.is_empty() {
            return false;
        }
        allowed == obj_id || parent_id.as_deref() == Some(allowed.as_str())
    })
}

pub(crate) fn normalize_notion_object(
    ctx: &SyncContext,
    obj: &NotionObject,
    blocks: &[Value],
) -> Option<NormalizedSaasRecord> {
    if obj.archived || obj.in_trash {
        return None;
    }
    let title = extract_notion_title(obj);
    let body_from_blocks = extract_blocks_plain_text(blocks);
    let parent_type = obj
        .parent
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("workspace");
    let parent_id = obj
        .parent
        .get(parent_type)
        .and_then(Value::as_str)
        .unwrap_or("workspace");
    let canonical_url = obj
        .url
        .clone()
        .or_else(|| obj.public_url.clone())
        .unwrap_or_else(|| format!("https://www.notion.so/{}", obj.id.replace('-', "")));
    let updated_at_ms = obj
        .last_edited_time
        .as_deref()
        .and_then(parse_rfc3339_ms)
        .unwrap_or(0);

    let proven_shared = is_notion_proven_shared(ctx, obj);
    let (acl, org_id, target_store_key, visibility) = if proven_shared {
        if let Some(org) = ctx
            .default_org_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            (
                AclPolicy::org(org, [ctx.owner_principal.clone()]),
                Some(org.to_owned()),
                None,
                "workspace",
            )
        } else {
            (
                AclPolicy::personal(ctx.owner_principal.clone()),
                None,
                Some("personal".to_owned()),
                "personal",
            )
        }
    } else {
        (
            AclPolicy::personal(ctx.owner_principal.clone()),
            None,
            Some("personal".to_owned()),
            "private",
        )
    };

    let body_text = if body_from_blocks.is_empty() {
        format!(
            "Notion {}: {title}\nURL: {canonical_url}\nVisibility: {visibility}",
            obj.object
        )
    } else {
        format!(
            "Notion {}: {title}\nURL: {canonical_url}\nVisibility: {visibility}\n\n{body_from_blocks}",
            obj.object
        )
    };

    let kind = if obj.object == "database" {
        "notion_database"
    } else {
        "notion_page"
    };
    let slug = slug_token(if parent_id == "workspace" {
        &title
    } else {
        parent_id
    });
    let topic_key = format!("notion-{visibility}-{slug}");

    Some(NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::Notion,
            account_id: ctx.account_id.clone(),
            external_id: obj.id.clone(),
            canonical_url,
            title: title.clone(),
            author: None,
            updated_at_ms,
        },
        kind: kind.to_owned(),
        body_text,
        acl,
        target_store_key,
        org_id,
        topic_key,
        topic_title: format!("Notion: {title}"),
        triggers: vec![kind.to_owned(), visibility.to_owned()],
        summary_claim: Some(format!("Notion {kind}: {title}")),
        extra_metadata: json!({
            "object": obj.object,
            "parentType": parent_type,
            "parentId": parent_id,
            "visibility": visibility,
            "lastEditedTime": obj.last_edited_time,
        }),
    })
}

impl SaasIngestionAdapter for NotionAdapter {
    fn connector(&self) -> SaasConnectorKind {
        SaasConnectorKind::Notion
    }

    fn fetch_incremental<'a>(
        &'a self,
        http: &'a reqwest::Client,
        ctx: &'a SyncContext,
    ) -> Pin<Box<dyn Future<Output = Result<SyncBatch, AdapterError>> + Send + 'a>> {
        Box::pin(async move {
            let base = ctx.api_base(NOTION_API_BASE);
            let token = ctx.credential.expose();
            let max_items = ctx.max_items.clamp(1, 50);
            let mut state = parse_notion_cursor(ctx.cursor.as_deref());

            let mut body = json!({
                "sort": { "direction": "descending", "timestamp": "last_edited_time" },
                "page_size": max_items,
            });
            if let Some(ref start_cursor) = state.next_cursor {
                if let Some(map) = body.as_object_mut() {
                    map.insert("start_cursor".to_owned(), json!(start_cursor));
                }
            }

            let resp = http
                .post(format!("{base}/search"))
                .bearer_auth(token)
                .header("Notion-Version", NOTION_VERSION)
                .json(&body)
                .send()
                .await
                .map_err(|e| AdapterError::Transient(format!("Notion search failed: {e}")))?;
            let resp = check_http_status(resp, "Notion search").await?;
            let parsed: NotionSearchResp =
                read_bounded_json(resp, "Notion search", MAX_API_JSON_BYTES).await?;

            let watermark_ms = state
                .watermark_iso
                .as_deref()
                .and_then(parse_rfc3339_ms)
                .unwrap_or(0);
            let mut high_water_iso = state
                .pending_high_water_iso
                .clone()
                .or_else(|| state.watermark_iso.clone());
            let mut high_water_ms = high_water_iso
                .as_deref()
                .and_then(parse_rfc3339_ms)
                .unwrap_or(watermark_ms);
            let mut records = Vec::new();
            let mut reached_watermark = false;

            for obj in parsed.results {
                let item_ms = obj
                    .last_edited_time
                    .as_deref()
                    .and_then(parse_rfc3339_ms)
                    .unwrap_or(0);
                // Strictly `<` so same-timestamp edits across page boundaries are never skipped
                // (dedup in persistence prevents duplicate writes).
                if watermark_ms > 0 && item_ms > 0 && item_ms < watermark_ms {
                    reached_watermark = true;
                    break;
                }

                let blocks = if obj.object == "page" {
                    let b_resp = http
                        .get(format!("{base}/blocks/{}/children", obj.id))
                        .bearer_auth(token)
                        .header("Notion-Version", NOTION_VERSION)
                        .query(&[("page_size", "50")])
                        .send()
                        .await
                        .map_err(|e| {
                            AdapterError::Transient(format!("Notion blocks.children failed: {e}"))
                        })?;
                    if b_resp.status() == StatusCode::NOT_FOUND {
                        continue;
                    }
                    let b_resp = check_http_status(b_resp, "Notion blocks.children").await?;
                    read_bounded_json::<NotionBlocksResp>(
                        b_resp,
                        "Notion blocks.children",
                        MAX_API_JSON_BYTES,
                    )
                    .await?
                    .results
                } else {
                    Vec::new()
                };

                if let Some(rec) = normalize_notion_object(ctx, &obj, &blocks) {
                    if item_ms >= high_water_ms {
                        high_water_ms = item_ms;
                        if let Some(iso) = obj.last_edited_time.clone() {
                            high_water_iso = Some(iso);
                        }
                    }
                    records.push(rec);
                }
            }

            let more_pages = parsed.has_more
                && !reached_watermark
                && parsed
                    .next_cursor
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());

            if more_pages {
                // Descending pagination still in progress: checkpoint page cursor & high-water
                // mark without advancing `watermark_iso` until the chain completes.
                state.next_cursor = parsed.next_cursor;
                state.pending_high_water_iso = high_water_iso;
            } else {
                state.watermark_iso = high_water_iso;
                state.next_cursor = None;
                state.pending_high_water_iso = None;
            }

            let next_cursor = if state.watermark_iso.is_some() || state.next_cursor.is_some() {
                serde_json::to_string(&state).ok()
            } else {
                ctx.cursor.clone()
            };

            Ok(SyncBatch {
                records,
                next_cursor,
                has_more: more_pages,
            })
        })
    }
}
