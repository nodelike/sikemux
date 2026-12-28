//! Stripe passive cited ingestion adapter (invoices, subscriptions, customers, disputes).
//!
//! Security & PCI/ACL invariants:
//! - Strictly org/billing-scoped ACL (`org:<org_id>:billing` + `owner_principal`) when an org is
//!   configured, or `personal` (`[owner_principal]`) for solo accounts. Non-billing org tokens
//!   cannot see Stripe records unless explicitly granted the billing principal.
//! - NEVER extracts or persists raw card numbers, CVC, bank account numbers, or Stripe secret
//!   keys (`sk_live_*`, `sk_test_*`, `rk_*`, `whsec_*`), and scrubs any accidental matches.

use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{check_http_status, read_bounded_json, MAX_API_JSON_BYTES};
use crate::server::saas_ingest::types::{
    AclPolicy, AclScope, AdapterError, NormalizedSaasRecord, SaasCitation, SaasConnectorKind,
    SaasIngestionAdapter, SyncBatch, SyncContext,
};

const STRIPE_API_BASE: &str = "https://api.stripe.com";
const RESOURCES: [&str; 4] = ["invoices", "subscriptions", "customers", "disputes"];

pub(crate) struct StripeAdapter;

#[derive(Deserialize)]
struct StripeListResp {
    #[serde(default)]
    data: Vec<Value>,
    #[serde(default)]
    has_more: bool,
}

fn secret_key_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{8,}\b|\bwhsec_[A-Za-z0-9]{8,}\b")
            .ok()
    })
    .as_ref()
}

fn pan_like_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(?:\d[ -]?){13,19}\b").ok())
        .as_ref()
}

/// Scrubs any Stripe secret/webhook keys and 13-19 digit PAN-like sequences before persistence.
pub(crate) fn scrub_stripe_sensitive(raw: &str) -> String {
    let no_keys = match secret_key_regex() {
        Some(re) => re.replace_all(raw, "[REDACTED_STRIPE_SECRET]").into_owned(),
        None => raw.to_owned(),
    };
    match pan_like_regex() {
        Some(re) => re
            .replace_all(&no_keys, "[REDACTED_CARD_NUMBER]")
            .into_owned(),
        None => no_keys,
    }
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn i64_field(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64)
}

fn format_minor_amount(amount: Option<i64>, currency: Option<&str>) -> String {
    let Some(cents) = amount else {
        return "n/a".to_owned();
    };
    let cur = currency.unwrap_or("usd").to_ascii_uppercase();
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02} {cur}", abs / 100, abs % 100)
}

fn billing_acl(ctx: &SyncContext) -> (AclPolicy, Option<String>, Option<String>) {
    if let Some(org) = ctx
        .default_org_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let canonical = crate::server::space::taint::canonical_org_key(org);
        let policy = AclPolicy::new(
            AclScope::Org,
            [
                format!("org:{canonical}:billing"),
                ctx.owner_principal.clone(),
            ],
        );
        (policy, Some(canonical), None)
    } else {
        (
            AclPolicy::personal(ctx.owner_principal.clone()),
            None,
            Some("personal".to_owned()),
        )
    }
}

pub(crate) fn normalize_stripe_object(
    ctx: &SyncContext,
    resource: &str,
    obj: &Value,
) -> Option<NormalizedSaasRecord> {
    let id = str_field(obj, "id")?;
    let created_sec = i64_field(obj, "created").unwrap_or(0).max(0) as u64;
    let updated_at_ms = created_sec.saturating_mul(1_000);
    let (acl, org_id, target_store_key) = billing_acl(ctx);

    let (kind, title, canonical_url, body_lines, safe_meta) = match resource {
        "invoices" => {
            let number = str_field(obj, "number").unwrap_or(id);
            let status = str_field(obj, "status").unwrap_or("unknown");
            let currency = str_field(obj, "currency");
            let amount_due = format_minor_amount(i64_field(obj, "amount_due"), currency);
            let amount_paid = format_minor_amount(i64_field(obj, "amount_paid"), currency);
            let customer = str_field(obj, "customer").unwrap_or("unknown");
            let url = str_field(obj, "hosted_invoice_url")
                .map(str::to_owned)
                .unwrap_or_else(|| format!("https://dashboard.stripe.com/invoices/{id}"));
            let title = format!("Stripe Invoice {number} ({status})");
            let lines = vec![
                format!("Invoice: {number} ({id})"),
                format!("Status: {status}"),
                format!("Customer: {customer}"),
                format!("Amount Due: {amount_due}"),
                format!("Amount Paid: {amount_paid}"),
                format!("URL: {url}"),
            ];
            let meta = json!({
                "resource": "invoice",
                "stripeId": id,
                "status": status,
                "customer": customer,
            });
            ("stripe_invoice", title, url, lines, meta)
        }
        "subscriptions" => {
            let status = str_field(obj, "status").unwrap_or("unknown");
            let customer = str_field(obj, "customer").unwrap_or("unknown");
            let interval = obj
                .pointer("/items/data/0/price/recurring/interval")
                .and_then(Value::as_str)
                .unwrap_or("recurring");
            let currency = obj
                .pointer("/items/data/0/price/currency")
                .and_then(Value::as_str);
            let unit_amount = obj
                .pointer("/items/data/0/price/unit_amount")
                .and_then(Value::as_i64);
            let amount_str = format_minor_amount(unit_amount, currency);
            let url = format!("https://dashboard.stripe.com/subscriptions/{id}");
            let title = format!("Stripe Subscription {id} ({status})");
            let lines = vec![
                format!("Subscription: {id}"),
                format!("Status: {status}"),
                format!("Customer: {customer}"),
                format!("Plan Amount: {amount_str} / {interval}"),
                format!("URL: {url}"),
            ];
            let meta = json!({
                "resource": "subscription",
                "stripeId": id,
                "status": status,
                "customer": customer,
                "interval": interval,
            });
            ("stripe_subscription", title, url, lines, meta)
        }
        "customers" => {
            let name = str_field(obj, "name").unwrap_or(id);
            let description = str_field(obj, "description").unwrap_or("");
            let currency = str_field(obj, "currency").unwrap_or("n/a");
            let delinquent = obj
                .get("delinquent")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let url = format!("https://dashboard.stripe.com/customers/{id}");
            let title = format!("Stripe Customer {name}");
            let mut lines = vec![
                format!("Customer: {name} ({id})"),
                format!("Currency: {currency}"),
                format!("Delinquent: {delinquent}"),
                format!("URL: {url}"),
            ];
            if !description.is_empty() {
                lines.push(format!("Description: {description}"));
            }
            let meta = json!({
                "resource": "customer",
                "stripeId": id,
                "delinquent": delinquent,
            });
            ("stripe_customer", title, url, lines, meta)
        }
        "disputes" => {
            let status = str_field(obj, "status").unwrap_or("unknown");
            let reason = str_field(obj, "reason").unwrap_or("unspecified");
            let currency = str_field(obj, "currency");
            let amount = format_minor_amount(i64_field(obj, "amount"), currency);
            let url = format!("https://dashboard.stripe.com/disputes/{id}");
            let title = format!("Stripe Dispute {id} ({reason}, {status})");
            let lines = vec![
                format!("Dispute: {id}"),
                format!("Status: {status}"),
                format!("Reason: {reason}"),
                format!("Amount: {amount}"),
                format!("URL: {url}"),
            ];
            let meta = json!({
                "resource": "dispute",
                "stripeId": id,
                "status": status,
                "reason": reason,
            });
            ("stripe_dispute", title, url, lines, meta)
        }
        _ => return None,
    };

    let scrubbed_title = scrub_stripe_sensitive(&title);
    let scrubbed_body = scrub_stripe_sensitive(&body_lines.join("\n"));

    Some(NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::Stripe,
            account_id: ctx.account_id.clone(),
            external_id: format!("{resource}:{id}"),
            canonical_url,
            title: scrubbed_title.clone(),
            author: None,
            updated_at_ms,
        },
        kind: kind.to_owned(),
        body_text: scrubbed_body,
        acl,
        target_store_key,
        org_id,
        topic_key: format!("stripe-{resource}"),
        topic_title: format!("Stripe {resource}"),
        triggers: vec![
            "stripe".to_owned(),
            resource.to_owned(),
            "billing".to_owned(),
        ],
        summary_claim: Some(scrubbed_title),
        extra_metadata: safe_meta,
    })
}

impl SaasIngestionAdapter for StripeAdapter {
    fn connector(&self) -> SaasConnectorKind {
        SaasConnectorKind::Stripe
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
                .unwrap_or(STRIPE_API_BASE)
                .trim_end_matches('/');
            let token = ctx.credential.expose();
            let cursor_sec = ctx
                .cursor
                .as_deref()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            let max_items = ctx.max_items.clamp(1, 100);
            let per_resource = (max_items / RESOURCES.len()).clamp(1, 25);

            let mut records = Vec::new();
            let mut max_created_sec = cursor_sec;
            let mut has_more = false;

            for resource in RESOURCES {
                if records.len() >= max_items {
                    has_more = true;
                    break;
                }
                let mut req = http
                    .get(format!("{base}/v1/{resource}"))
                    .bearer_auth(token)
                    .query(&[("limit", per_resource.to_string())]);
                if cursor_sec > 0 {
                    req = req.query(&[("created[gt]", cursor_sec.to_string())]);
                }
                let resp = req.send().await.map_err(|e| {
                    AdapterError::Transient(format!("Stripe /v1/{resource} failed: {e}"))
                })?;
                let resp = check_http_status(resp, &format!("Stripe {resource}")).await?;
                let parsed: StripeListResp =
                    read_bounded_json(resp, &format!("Stripe {resource}"), MAX_API_JSON_BYTES)
                        .await?;
                if parsed.has_more {
                    has_more = true;
                }
                for obj in parsed.data {
                    if let Some(rec) = normalize_stripe_object(ctx, resource, &obj) {
                        max_created_sec = max_created_sec.max(rec.citation.updated_at_ms / 1_000);
                        records.push(rec);
                        if records.len() >= max_items {
                            has_more = true;
                            break;
                        }
                    }
                }
            }

            let next_cursor = (max_created_sec > 0)
                .then(|| max_created_sec.to_string())
                .or_else(|| ctx.cursor.clone());

            Ok(SyncBatch {
                records,
                next_cursor,
                has_more,
            })
        })
    }
}
