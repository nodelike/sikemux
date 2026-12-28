//! HubSpot CRM v3 passive cited ingestion adapter (companies, deals, contacts, tickets).
//!
//! Security & ACL invariant:
//! - Preserves org/owner ACLs: records marked private stay restricted to owner principals;
//!   org-shared CRM records map to `AclScope::Org` when an org is configured.
//! - Zero hardcoded department/team enums (Rule #134); topic grouping uses real CRM object types.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use serde::Deserialize;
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
        // Never dump raw email PII into research summaries.
        if k.eq_ignore_ascii_case("email") || k.contains("secret") || k.contains("token") {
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
            let base = ctx
                .api_base_override
                .as_deref()
                .unwrap_or(HUBSPOT_API_BASE)
                .trim_end_matches('/');
            let token = ctx.credential.expose();
            let cursor_ms = ctx
                .cursor
                .as_deref()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            let max_items = ctx.max_items.clamp(1, 100);
            let per_type_limit = (max_items / OBJECT_SPECS.len()).clamp(1, 25);

            let mut records = Vec::new();
            let mut max_seen_ms = cursor_ms;
            let mut has_more = false;

            for (object_type, type_id, properties) in OBJECT_SPECS {
                if records.len() >= max_items {
                    has_more = true;
                    break;
                }
                let mut body = json!({
                    "limit": per_type_limit,
                    "properties": properties,
                    "sorts": [{ "propertyName": "hs_lastmodifieddate", "direction": "ASCENDING" }],
                });
                if cursor_ms > 0 {
                    if let Some(map) = body.as_object_mut() {
                        map.insert(
                            "filterGroups".to_owned(),
                            json!([{
                                "filters": [{
                                    "propertyName": "hs_lastmodifieddate",
                                    "operator": "GT",
                                    "value": cursor_ms.to_string(),
                                }]
                            }]),
                        );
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
                if parsed.paging.is_some() {
                    has_more = true;
                }
                for obj in parsed.results {
                    if let Some(rec) = normalize_hubspot_object(ctx, object_type, type_id, &obj) {
                        max_seen_ms = max_seen_ms.max(rec.citation.updated_at_ms);
                        records.push(rec);
                        if records.len() >= max_items {
                            has_more = true;
                            break;
                        }
                    }
                }
            }

            let next_cursor = (max_seen_ms > 0)
                .then(|| max_seen_ms.to_string())
                .or_else(|| ctx.cursor.clone());

            Ok(SyncBatch {
                records,
                next_cursor,
                has_more,
            })
        })
    }
}
