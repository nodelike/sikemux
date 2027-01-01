//! HubSpot CRM v3 passive cited ingestion adapter (companies, deals, contacts, tickets).
//!
//! Security & ACL invariant:
//! - Preserves org/owner ACLs: records marked private stay restricted to owner principals;
//!   org-shared CRM records map to `AclScope::Org` when an org is configured.
//! - Zero hardcoded department/team enums (Rule #134); topic grouping uses real CRM object types.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{check_http_status, parse_rfc3339_ms, read_bounded_json, MAX_API_JSON_BYTES};
use crate::server::saas_ingest::types::{
    AclPolicy, AclScope, AdapterError, NormalizedSaasRecord, SaasCitation, SaasConnectorKind,
    SaasIngestionAdapter, SyncBatch, SyncContext,
};

const HUBSPOT_API_BASE: &str = "https://api.hubapi.com";
const OBJECT_SPECS: [(&str, &str, &[&str]); 4] = [
    (
        "companies",
        "0-2",
        &[
            "name",
            "domain",
            "industry",
            "hubspot_owner_id",
            "hs_lastmodifieddate",
            "hs_visibility",
        ],
    ),
    (
        "deals",
        "0-3",
        &[
            "dealname",
            "dealstage",
            "amount",
            "closedate",
            "pipeline",
            "hubspot_owner_id",
            "hs_lastmodifieddate",
            "hs_visibility",
        ],
    ),
    (
        "contacts",
        "0-1",
        &[
            "firstname",
            "lastname",
            "company",
            "lifecyclestage",
            "hubspot_owner_id",
            "hs_lastmodifieddate",
            "hs_visibility",
        ],
    ),
    (
        "tickets",
        "0-5",
        &[
            "subject",
            "content",
            "hs_pipeline_stage",
            "hs_ticket_priority",
            "hubspot_owner_id",
            "hs_lastmodifieddate",
            "hs_visibility",
        ],
    ),
];

pub(crate) struct HubSpotAdapter;

#[derive(Deserialize)]
struct HubSpotSearchResp {
    #[serde(default)]
    results: Vec<HubSpotObject>,
    #[serde(default)]
    paging: Option<Value>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubSpotObject {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) properties: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub(crate) updated_at: Option<String>,
    #[serde(default)]
    pub(crate) url: Option<String>,
}

const MAX_BOUNDARY_IDS: usize = 256;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HubSpotResourceCursor {
    #[serde(default)]
    since_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_max_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    seen_at_since_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_seen_ids: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HubSpotCursorState {
    #[serde(default)]
    start_resource_idx: usize,
    #[serde(default)]
    resources: BTreeMap<String, HubSpotResourceCursor>,
}

fn parse_hubspot_cursors(raw: Option<&str>) -> HubSpotCursorState {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return HubSpotCursorState::default();
    };
    if let Ok(state) = sikemux_base::json::from_str::<HubSpotCursorState>(text) {
        return state;
    }
    if let Ok(map) = sikemux_base::json::from_str::<BTreeMap<String, HubSpotResourceCursor>>(text) {
        return HubSpotCursorState {
            start_resource_idx: 0,
            resources: map,
        };
    }
    if let Ok(legacy_ms) = text.parse::<u64>() {
        let resources = OBJECT_SPECS
            .iter()
            .map(|(obj_type, _, _)| {
                (
                    (*obj_type).to_owned(),
                    HubSpotResourceCursor {
                        since_ms: legacy_ms,
                        ..HubSpotResourceCursor::default()
                    },
                )
            })
            .collect();
        return HubSpotCursorState {
            start_resource_idx: 0,
            resources,
        };
    }
    HubSpotCursorState::default()
}

fn is_sensitive_hubspot_property(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    const SENSITIVE_SUBSTRINGS: [&str; 10] = [
        "email",
        "secret",
        "token",
        "password",
        "passwd",
        "apikey",
        "api_key",
        "credential",
        "ssn",
        "phone",
    ];
    SENSITIVE_SUBSTRINGS.iter().any(|s| lower.contains(s))
}
fn prop<'a>(obj: &'a HubSpotObject, key: &str) -> Option<&'a str> {
    obj.properties
        .get(key)
        .and_then(|v| v.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn hubspot_updated_ms(obj: &HubSpotObject) -> u64 {
    if let Some(raw) = prop(obj, "hs_lastmodifieddate") {
        if let Ok(ms) = raw.parse::<u64>() {
            return ms;
        }
        if let Some(ms) = parse_rfc3339_ms(raw) {
            return ms;
        }
    }
    obj.updated_at
        .as_deref()
        .and_then(parse_rfc3339_ms)
        .unwrap_or(0)
}

pub(crate) fn normalize_hubspot_object(
    ctx: &SyncContext,
    object_type: &str,
    object_type_id: &str,
    obj: &HubSpotObject,
) -> Option<NormalizedSaasRecord> {
    let label = match object_type {
        "companies" => prop(obj, "name")
            .or_else(|| prop(obj, "domain"))
            .unwrap_or(obj.id.as_str())
            .to_owned(),
        "deals" => prop(obj, "dealname").unwrap_or(obj.id.as_str()).to_owned(),
        "contacts" => {
            let first = prop(obj, "firstname").unwrap_or("");
            let last = prop(obj, "lastname").unwrap_or("");
            let full = format!("{first} {last}").trim().to_owned();
            if full.is_empty() {
                format!("Contact {}", obj.id)
            } else {
                full
            }
        }
        "tickets" => prop(obj, "subject").unwrap_or(obj.id.as_str()).to_owned(),
        _ => obj.id.clone(),
    };

    let owner_id = prop(obj, "hubspot_owner_id").map(str::to_owned);
    let is_private = prop(obj, "hs_visibility")
        .is_some_and(|v| v.eq_ignore_ascii_case("private") || v.eq_ignore_ascii_case("owner_only"));

    let mut owner_principals = vec![ctx.owner_principal.clone()];
    if let Some(ref oid) = owner_id {
        owner_principals.push(format!("hubspot_owner:{oid}"));
    }

    let (acl, org_id, target_store_key) = if is_private {
        if let Some(project_key) = ctx
            .default_project_store_key
            .as_deref()
            .filter(|s| !s.is_empty() && ctx.allow_project_binding)
        {
            (
                AclPolicy::new(AclScope::Project, owner_principals),
                ctx.default_org_id.clone(),
                Some(project_key.to_owned()),
            )
        } else {
            (
                AclPolicy::new(AclScope::Personal, owner_principals),
                None,
                Some("personal".to_owned()),
            )
        }
    } else if let Some(org) = ctx
        .default_org_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        (
            AclPolicy::org(org, owner_principals),
            Some(org.to_owned()),
            None,
        )
    } else {
        (
            AclPolicy::new(AclScope::Personal, owner_principals),
            None,
            Some("personal".to_owned()),
        )
    };

    let canonical_url = obj.url.clone().unwrap_or_else(|| {
        format!(
            "https://app.hubspot.com/contacts/me/record/{object_type_id}/{}",
            obj.id
        )
    });
    let updated_at_ms = hubspot_updated_ms(obj);

    let mut details = Vec::new();
    details.push(format!("HubSpot {object_type}: {label}"));
    details.push(format!("URL: {canonical_url}"));
    if let Some(ref oid) = owner_id {
        details.push(format!("Owner ID: {oid}"));
    }
    for (k, v) in &obj.properties {
        // Never dump raw email PII or secret/token/password properties into research summaries.
        if is_sensitive_hubspot_property(k) {
            continue;
        }
        if let Some(val) = v.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            details.push(format!("{k}: {val}"));
        }
    }

    let title = format!("HubSpot {object_type}: {label}");
    let singular = object_type.trim_end_matches('s');
    Some(NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::HubSpot,
            account_id: ctx.account_id.clone(),
            external_id: format!("{object_type}:{}", obj.id),
            canonical_url,
            title: title.clone(),
            author: owner_id.clone(),
            updated_at_ms,
        },
        kind: format!("hubspot_{singular}"),
        body_text: details.join("\n"),
        acl,
        target_store_key,
        org_id,
        topic_key: format!("hubspot-{object_type}"),
        topic_title: format!("HubSpot {object_type}"),
        triggers: vec!["hubspot".to_owned(), object_type.to_owned(), label],
        summary_claim: Some(title),
        extra_metadata: json!({
            "objectType": object_type,
            "objectId": obj.id,
            "ownerId": owner_id,
            "private": is_private,
        }),
    })
}

impl SaasIngestionAdapter for HubSpotAdapter {
    fn connector(&self) -> SaasConnectorKind {
        SaasConnectorKind::HubSpot
    }

    fn fetch_incremental<'a>(
        &'a self,
        http: &'a reqwest::Client,
        ctx: &'a SyncContext,
    ) -> Pin<Box<dyn Future<Output = Result<SyncBatch, AdapterError>> + Send + 'a>> {
        Box::pin(async move {
            let base = ctx.api_base(HUBSPOT_API_BASE);
            let token = ctx.credential.expose();
            let mut state = parse_hubspot_cursors(ctx.cursor.as_deref());
            let max_items = ctx.max_items.clamp(1, 100);
            let per_type_limit = (max_items / OBJECT_SPECS.len()).clamp(1, 25);

            let mut records = Vec::new();
            let mut has_more = false;
            let n = OBJECT_SPECS.len();
            let start_idx = state.start_resource_idx % n;
            let mut next_start_idx = start_idx;

            for offset in 0..n {
                let idx = (start_idx + offset) % n;
                let Some(&(object_type, type_id, properties)) = OBJECT_SPECS.get(idx) else {
                    continue;
                };
                let remaining = max_items.saturating_sub(records.len());
                if remaining == 0 {
                    has_more = true;
                    next_start_idx = idx;
                    break;
                }
                let page_limit = remaining.min(per_type_limit);
                let mut res_cur = state
                    .resources
                    .get(object_type)
                    .cloned()
                    .unwrap_or_default();

                let mut body = json!({
                    "limit": page_limit,
                    "properties": properties,
                    "sorts": [{ "propertyName": "hs_lastmodifieddate", "direction": "ASCENDING" }],
                });
                if let Some(map) = body.as_object_mut() {
                    if res_cur.since_ms > 0 {
                        // Use GTE so same-millisecond updates across page boundaries are never
                        // dropped; seen boundary IDs prevent re-emitting unchanged items.
                        map.insert(
                            "filterGroups".to_owned(),
                            json!([{
                                "filters": [{
                                    "propertyName": "hs_lastmodifieddate",
                                    "operator": "GTE",
                                    "value": res_cur.since_ms.to_string(),
                                }]
                            }]),
                        );
                    }
                    if let Some(ref after) = res_cur.after {
                        map.insert("after".to_owned(), json!(after));
                    }
                }

                let resp = http
                    .post(format!("{base}/crm/v3/objects/{object_type}/search"))
                    .bearer_auth(token)
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| {
                        AdapterError::Transient(format!("HubSpot {object_type} search failed: {e}"))
                    })?;
                let resp = check_http_status(resp, &format!("HubSpot {object_type}")).await?;
                let parsed: HubSpotSearchResp =
                    read_bounded_json(resp, &format!("HubSpot {object_type}"), MAX_API_JSON_BYTES)
                        .await?;

                let mut max_seen_ms = if res_cur.after.is_some() {
                    res_cur.pending_max_ms.unwrap_or(res_cur.since_ms)
                } else {
                    res_cur.since_ms
                };
                let mut seen_at_max_ids = if res_cur.after.is_some() {
                    res_cur.pending_seen_ids.clone()
                } else {
                    res_cur.seen_at_since_ids.clone()
                };
                for obj in parsed.results {
                    let ts = hubspot_updated_ms(&obj);
                    let already_seen = res_cur.since_ms > 0
                        && ts == res_cur.since_ms
                        && res_cur.seen_at_since_ids.contains(&obj.id);
                    if ts > max_seen_ms {
                        max_seen_ms = ts;
                        seen_at_max_ids.clear();
                        seen_at_max_ids.push(obj.id.clone());
                    } else if ts == max_seen_ms
                        && ts > 0
                        && !seen_at_max_ids.contains(&obj.id)
                        && seen_at_max_ids.len() < MAX_BOUNDARY_IDS
                    {
                        seen_at_max_ids.push(obj.id.clone());
                    }
                    if already_seen {
                        continue;
                    }
                    if let Some(rec) = normalize_hubspot_object(ctx, object_type, type_id, &obj) {
                        records.push(rec);
                    }
                }

                let next_after = parsed
                    .paging
                    .as_ref()
                    .and_then(|p| p.pointer("/next/after"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if next_after.is_some() {
                    res_cur.after = next_after;
                    res_cur.pending_max_ms = Some(max_seen_ms);
                    res_cur.pending_seen_ids = seen_at_max_ids;
                    has_more = true;
                } else {
                    res_cur.since_ms = max_seen_ms;
                    res_cur.seen_at_since_ids = seen_at_max_ids;
                    res_cur.after = None;
                    res_cur.pending_max_ms = None;
                    res_cur.pending_seen_ids.clear();
                }
                if res_cur.since_ms > 0
                    || res_cur.after.is_some()
                    || !res_cur.seen_at_since_ids.is_empty()
                {
                    state.resources.insert(object_type.to_owned(), res_cur);
                }
                next_start_idx = (idx + 1) % n;
            }
            state.start_resource_idx = next_start_idx;

            let next_cursor = if state.resources.is_empty() && state.start_resource_idx == 0 {
                ctx.cursor.clone()
            } else {
                serde_json::to_string(&state).ok()
            };

            Ok(SyncBatch {
                records,
                next_cursor,
                has_more,
            })
        })
    }
}
