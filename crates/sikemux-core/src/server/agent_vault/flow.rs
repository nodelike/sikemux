use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use sikemux_calls::vault::{
    VaultApprovalAnswerParams, VaultApprovalsParams, VaultAuditStatus, VaultCategory,
    VaultDeliveryMode, VaultDocumentInput, VaultEntrySummary, VaultFieldKind, VaultPendingApproval,
    VaultPendingRequest, VaultRequestCancelParams, VaultRequestSubmitParams, VaultRequestsParams,
    VaultResolveBrowserParams, VaultResolvedBrowser, VaultScope, VaultSource, VaultUpsertParams,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use tokio::sync::oneshot;

use crate::server::activity::{Activity, ActivityCore};
use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, CoreError, CoreResult};

use super::crypto::{
    candidate_domain_matches, generate_totp, mask_value, normalize_domain, parse_op_ref,
    parse_vault_ref, redaction_tokens,
};
use super::store::StoredEntry;

const EPHEMERAL_ENTRY_TTL_MS: u64 = 600_000;
const PAYMENT_LEASE_TTL_MS: u64 = 120_000;
const APPROVAL_WAIT: Duration = Duration::from_secs(50);

#[derive(Clone, Debug)]
pub(crate) enum RequestResolution {
    Submitted {
        entry_id: String,
        title: String,
        category: VaultCategory,
        fields: Vec<String>,
        source: String,
    },
    Cancelled {
        reason: Option<String>,
    },
}

pub(crate) struct OpenRequest {
    pub(crate) view: VaultPendingRequest,
    pub(crate) waiter: Option<oneshot::Sender<RequestResolution>>,
}

#[derive(Clone, Debug)]
pub(crate) struct ApprovalResolution {
    pub(crate) approved: bool,
    pub(crate) ephemeral_values: BTreeMap<String, String>,
}

pub(crate) struct OpenApproval {
    pub(crate) view: VaultPendingApproval,
    pub(crate) waiter: Option<oneshot::Sender<ApprovalResolution>>,
}

#[derive(Clone, Debug)]
pub(crate) struct PaymentLease {
    pub(crate) agent_id: String,
    pub(crate) entry_id: String,
    pub(crate) domain: String,
    pub(crate) expires_at: u64,
    pub(crate) ephemeral_values: BTreeMap<String, String>,
}

pub(crate) fn notify_wait_changed(core: &Core) {
    core.boards().wake.now();
    core.changed(What::Agents);
    core.changed(What::View);
    crate::server::finished::moved(core);
    crate::server::hosts::route::rows_moved(core);
}

fn shown_in(core: &Core, agent_id: &str, project: Option<&str>) -> Vec<String> {
    let mut desks = vec![agent_id.to_owned()];
    let open = core.workspaces().agent_ids();
    let workspace_leads = core.workspaces().agent_leads();
    let mut at = agent_id.to_owned();
    let mut seen = vec![at.clone()];
    while !crate::server::chief::is_chief(core, &at) {
        let next = core
            .names()
            .leads_of(&at)
            .into_iter()
            .next()
            .or_else(|| workspace_leads.get(&at).cloned())
            .or_else(|| core.hosts().team.get(&at)?.parent);
        let Some(lead) = next.filter(|lead| !seen.contains(lead)) else {
            break;
        };
        seen.push(lead.clone());
        at = lead;
    }
    if let Some(top) = seen.last().filter(|top| open.contains(*top)) {
        if !desks.contains(top) {
            desks.push(top.clone());
        }
    }
    let chief = crate::server::chief::chief_over(core, agent_id).or_else(|| {
        let folder = project?;
        crate::server::chief::chief_at(core, folder).filter(|chief| open.contains(chief))
    });
    if let Some(chief) = chief {
        if !desks.contains(&chief) {
            desks.push(chief);
        }
    }
    desks
}

pub(crate) fn list_requests(core: &Core, params: VaultRequestsParams) -> Vec<VaultPendingRequest> {
    let items: Vec<VaultPendingRequest> = {
        let state = core.agent_vault().flows.locked();
        state
            .requests
            .values()
            .map(|open| open.view.clone())
            .collect()
    };
    items
        .into_iter()
        .map(|mut view| {
            view.shown_in = shown_in(core, &view.agent_id, Some(&view.project));
            view
        })
        .filter(|view| {
            params
                .agent_id
                .as_deref()
                .is_none_or(|id| view.agent_id == id || view.shown_in.iter().any(|s| s == id))
        })
        .collect()
}

pub(crate) fn list_approvals(
    core: &Core,
    params: VaultApprovalsParams,
) -> Vec<VaultPendingApproval> {
    let items: Vec<VaultPendingApproval> = {
        let state = core.agent_vault().flows.locked();
        state
            .approvals
            .values()
            .map(|open| open.view.clone())
            .collect()
    };
    items
        .into_iter()
        .map(|mut view| {
            view.shown_in = shown_in(core, &view.agent_id, None);
            view
        })
        .filter(|view| {
            params
                .agent_id
                .as_deref()
                .is_none_or(|id| view.agent_id == id || view.shown_in.iter().any(|s| s == id))
        })
        .collect()
}

pub(crate) async fn submit_request(
    core: &Arc<Core>,
    params: VaultRequestSubmitParams,
) -> CoreResult<VaultEntrySummary> {
    let open = {
        let mut flows = core.agent_vault().flows.locked();
        flows
            .requests
            .remove(&params.request_id)
            .ok_or_else(|| CoreError::from("that vault request is no longer open"))?
    };
    let summary = if let Some(existing_id) = params
        .existing_entry_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let mut store = core.agent_vault().store.locked();
        store
            .entry(existing_id)
            .map_err(CoreError::from)?
            .ok_or_else(|| CoreError::from(format!("vault entry {existing_id} was not found")))?
            .summary()
    } else {
        let domains = match open.view.category {
            VaultCategory::Secrets => {
                let mut domains = params.domains;
                if let Some(ref domain) = open.view.domain {
                    let norm = normalize_domain(domain);
                    if !norm.is_empty() && !domains.iter().any(|d| normalize_domain(d) == norm) {
                        domains.push(norm);
                    }
                }
                domains
            }
            VaultCategory::Payments => Vec::new(),
            VaultCategory::Details | VaultCategory::Documents => {
                // Request cards echo `open.view.domain` verbatim without a domain editor;
                // drop that accidental first-site lock so Details/Documents stay portable.
                let echoed = open
                    .view
                    .domain
                    .as_deref()
                    .map(normalize_domain)
                    .filter(|d| !d.is_empty());
                if echoed.as_deref().is_some_and(|req_dom| {
                    matches!(params.domains.as_slice(), [only] if normalize_domain(only) == req_dom)
                }) {
                    Vec::new()
                } else {
                    params.domains
                }
            }
        };
        let title = params
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| open.view.title.clone());
        let scope = params.scope.unwrap_or_else(|| open.view.scope.clone());
        let document = params.document.or_else(|| {
            open.view
                .proposed_document
                .as_ref()
                .map(|doc| VaultDocumentInput {
                    filename: doc.filename.clone(),
                    mime_type: Some(doc.mime_type.clone()),
                    source_path: Some(doc.source_path.clone()),
                    data_base64: None,
                })
        });
        let upsert = VaultUpsertParams {
            id: None,
            title,
            category: open.view.category,
            scope,
            source: params.source,
            delivery_mode: None,
            domains,
            fields: params.fields,
            document,
            subtitle: None,
            agent_readable: Some(params.agent_readable.unwrap_or(false)),
        };
        let mut store = core.agent_vault().store.locked();
        if params.ephemeral {
            store
                .upsert_ephemeral(upsert, EPHEMERAL_ENTRY_TTL_MS)
                .map_err(CoreError::from)?
        } else {
            core.agent_vault().personal_wake.notify_one();
            store.upsert(upsert, "person").map_err(CoreError::from)?
        }
    };

    let resolution = RequestResolution::Submitted {
        entry_id: summary.id.clone(),
        title: summary.title.clone(),
        category: summary.category,
        fields: summary.fields.iter().map(|f| f.key.clone()).collect(),
        source: summary.source.kind_str().to_owned(),
    };
    let delivered_inline = open
        .waiter
        .is_some_and(|tx| tx.send(resolution.clone()).is_ok());

    core.changed(What::Read(Topic::Vault));
    notify_wait_changed(core);

    if !delivered_inline {
        let keys = summary
            .fields
            .iter()
            .map(|f| f.key.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let read_hint = if summary.agent_readable {
            format!(
                " Marked agentReadable: you may call vault_read with vault:{} to read its non-secret fields and extracted text.",
                summary.id
            )
        } else {
            " Raw values are never shown.".to_owned()
        };
        let note = format!(
            "The person saved '{}' ({}) to Vault as vault:{}. Available fields: [{}]. Use vault:{}.<field> with vault_fill / browser_type / browser_upload.{read_hint}",
            summary.title,
            summary.category.as_str(),
            summary.id,
            keys,
            summary.id
        );
        let _ = crate::server::messages::for_person_waiting(core, open.view.agent_id, note).await;
    }
    Ok(summary)
}

pub(crate) async fn cancel_request(
    core: &Arc<Core>,
    params: VaultRequestCancelParams,
) -> CoreResult<()> {
    let open = {
        let mut flows = core.agent_vault().flows.locked();
        flows
            .requests
            .remove(&params.request_id)
            .ok_or_else(|| CoreError::from("that vault request is no longer open"))?
    };
    let resolution = RequestResolution::Cancelled {
        reason: params.reason.clone(),
    };
    let delivered_inline = open.waiter.is_some_and(|tx| tx.send(resolution).is_ok());
    core.changed(What::Read(Topic::Vault));
    notify_wait_changed(core);
    if !delivered_inline {
        let why = params
            .reason
            .as_deref()
            .filter(|r| !r.trim().is_empty())
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        let note = format!(
            "The person declined the Vault request for '{}'{why}. Nothing was saved.",
            open.view.title
        );
        let _ = crate::server::messages::for_person_waiting(core, open.view.agent_id, note).await;
    }
    Ok(())
}

pub(crate) async fn answer_approval(
    core: &Arc<Core>,
    peer: &crate::server::access::Peer,
    params: VaultApprovalAnswerParams,
) -> CoreResult<()> {
    let sign_prompt = {
        let flows = core.agent_vault().flows.locked();
        let open = flows
            .approvals
            .get(&params.id)
            .ok_or_else(|| CoreError::from("that vault fill approval is no longer open"))?;
        payment_sign_prompt(&open.view.entry_title, &open.view.domain)
    };
    if params.approved {
        core.remote().sign(peer, &sign_prompt).await?;
    }
    let open = {
        let mut flows = core.agent_vault().flows.locked();
        flows
            .approvals
            .remove(&params.id)
            .ok_or_else(|| CoreError::from("that vault fill approval is no longer open"))?
    };
    {
        let mut store = core.agent_vault().store.locked();
        store.record_audit(
            &open.view.entry_id,
            &open.view.entry_title,
            open.view.category,
            open.view.field_keys.clone(),
            &open.view.agent_name,
            Some(open.view.domain.clone()),
            "vault.approval",
            VaultDeliveryMode::BlindFill,
            if params.approved {
                VaultAuditStatus::Approved
            } else {
                VaultAuditStatus::Denied
            },
        );
    }
    let resolution = ApprovalResolution {
        approved: params.approved,
        ephemeral_values: params.ephemeral_values.clone(),
    };
    let delivered_inline = open.waiter.is_some_and(|tx| tx.send(resolution).is_ok());
    if params.approved {
        if let Ok(lease_domain) = resolve_payment_target(&open.view.domain) {
            if !lease_domain.is_empty() {
                let mut flows = core.agent_vault().flows.locked();
                flows.payment_leases.retain(|lease| {
                    !(lease.agent_id == open.view.agent_id
                        && lease.entry_id == open.view.entry_id
                        && lease.domain == lease_domain)
                });
                flows.payment_leases.push(PaymentLease {
                    agent_id: open.view.agent_id.clone(),
                    entry_id: open.view.entry_id.clone(),
                    domain: lease_domain,
                    expires_at: epoch_ms().saturating_add(PAYMENT_LEASE_TTL_MS),
                    ephemeral_values: params.ephemeral_values,
                });
            }
        }
    }
    core.changed(What::Read(Topic::Vault));
    notify_wait_changed(core);
    if !delivered_inline {
        let safe_title = sanitize_prompt_title(&open.view.entry_title);
        let note = if params.approved {
            format!(
                "The person approved blind-filling '{safe_title}' on {}. Retry the blind-fill now.",
                open.view.domain
            )
        } else {
            format!(
                "The person declined blind-filling '{safe_title}' on {}. Do not fill it.",
                open.view.domain
            )
        };
        let _ = crate::server::messages::for_person_waiting(core, open.view.agent_id, note).await;
    }
    Ok(())
}

pub(crate) fn targets_document_file(entry: &StoredEntry, field_key: Option<&str>) -> bool {
    match field_key {
        None => entry.category == VaultCategory::Documents,
        Some(key) => {
            if let Some(field) = entry.fields.iter().find(|f| f.key == key) {
                field.kind == VaultFieldKind::Document
                    && field.value.is_none()
                    && field.op_ref.is_none()
            } else {
                entry.category == VaultCategory::Documents
                    && entry.document.is_some()
                    && matches!(
                        key.to_ascii_lowercase().as_str(),
                        "document" | "file" | "attachment"
                    )
            }
        }
    }
}

fn is_bidi_or_format_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

pub(crate) fn sanitize_prompt_title(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let mut prev_space = true;
    for c in raw.chars() {
        if is_bidi_or_format_control(c) {
            continue;
        }
        if c.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    if cleaned.is_empty() {
        "Vault card".to_owned()
    } else {
        cleaned
    }
}

fn is_valid_payment_host(host: &str) -> bool {
    !host.is_empty() && !host.contains('*') && !host.starts_with('.') && !host.contains("..")
}

fn is_loopback_host(host: &str) -> bool {
    if !is_valid_payment_host(host) {
        return false;
    }
    host == "localhost"
        || host
            .strip_suffix(".localhost")
            .is_some_and(|prefix| !prefix.is_empty() && !prefix.ends_with('.'))
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[derive(Debug, PartialEq, Eq)]
enum PaymentTargetError {
    EmptyHost,
    DisallowedScheme(String),
    InsecureHttp(String),
}

/// Validates a target URL or bare host for `VaultCategory::Payments` and returns the canonical
/// target/lease key (`"github.com"` for `https://` or bare-host callers, `"http://localhost"` for
/// loopback `http://`). Hostless pages, non-HTTP(S) schemes, and non-loopback `http://` are denied.
fn resolve_payment_target(raw: &str) -> Result<String, PaymentTargetError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("*.") {
        return Err(PaymentTargetError::EmptyHost);
    }
    if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed).map_err(|_| {
            let scheme = trimmed
                .split_once("://")
                .map(|(s, _)| s.to_ascii_lowercase())
                .unwrap_or_default();
            if matches!(scheme.as_str(), "http" | "https") {
                PaymentTargetError::EmptyHost
            } else {
                PaymentTargetError::DisallowedScheme(scheme)
            }
        })?;
        match parsed.scheme() {
            "https" => {
                let norm = normalize_domain(trimmed);
                if !is_valid_payment_host(&norm) {
                    return Err(PaymentTargetError::EmptyHost);
                }
                Ok(norm)
            }
            "http" => {
                let norm = normalize_domain(trimmed);
                if !is_valid_payment_host(&norm) {
                    return Err(PaymentTargetError::EmptyHost);
                }
                if !is_loopback_host(&norm) {
                    return Err(PaymentTargetError::InsecureHttp(norm));
                }
                if norm.contains(':') {
                    Ok(format!("http://[{norm}]"))
                } else {
                    Ok(format!("http://{norm}"))
                }
            }
            other => Err(PaymentTargetError::DisallowedScheme(other.to_owned())),
        }
    } else {
        // Bare host caller (`browser.dialog` auth.host, `desktop_*` bundle IDs). Reject protocol-
        // relative/path/query/fragment forms, opaque schemes without `://`, and `@` userinfo.
        let head = trimmed.split(['/', '\\', '?', '#']).next().unwrap_or("");
        if head.is_empty()
            || trimmed.contains(['/', '\\', '?', '#'])
            || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(PaymentTargetError::EmptyHost);
        }
        let is_ipv6 = head.starts_with('[')
            || (head.matches(':').count() >= 2 && head.parse::<std::net::Ipv6Addr>().is_ok());
        if !is_ipv6 {
            if let Some((before, after)) = head.split_once(':') {
                let scheme = before.to_ascii_lowercase();
                let is_known_scheme = matches!(
                    scheme.as_str(),
                    "about"
                        | "app"
                        | "blob"
                        | "data"
                        | "file"
                        | "ftp"
                        | "http"
                        | "https"
                        | "javascript"
                        | "mailto"
                        | "ws"
                        | "wss"
                );
                if is_known_scheme
                    || after.is_empty()
                    || !after.chars().all(|c| c.is_ascii_digit())
                    || after.parse::<u16>().is_err()
                {
                    return Err(PaymentTargetError::DisallowedScheme(scheme));
                }
            }
        }
        if head.contains('@') {
            return Err(PaymentTargetError::EmptyHost);
        }
        let norm = normalize_domain(trimmed);
        if !is_valid_payment_host(&norm) {
            return Err(PaymentTargetError::EmptyHost);
        }
        Ok(norm)
    }
}

fn record_denied_audit(
    core: &Core,
    entry: &StoredEntry,
    actor: &str,
    domain: Option<String>,
    tool: &str,
) {
    {
        let mut store = core.agent_vault().store.locked();
        store.record_audit(
            &entry.id,
            &entry.title,
            entry.category,
            Vec::new(),
            actor,
            domain,
            tool,
            entry.delivery_mode,
            VaultAuditStatus::Denied,
        );
    }
    core.changed(What::Read(Topic::Vault));
}

pub(crate) fn entry_allows_domain(entry: &StoredEntry, norm_domain: &str) -> bool {
    // Payment cards are merchant-agnostic across valid sites, but never allowed on hostless targets.
    if entry.category == VaultCategory::Payments {
        return !norm_domain.is_empty();
    }
    if entry.domains.is_empty() {
        return true;
    }
    if norm_domain.is_empty() {
        return false;
    }
    entry
        .domains
        .iter()
        .any(|pattern| candidate_domain_matches(pattern, norm_domain))
}

fn enforce_payment_target(
    core: &Core,
    entry: &StoredEntry,
    actor: &str,
    raw_domain: &str,
    tool: &str,
) -> CoreResult<String> {
    let safe_title = sanitize_prompt_title(&entry.title);
    match resolve_payment_target(raw_domain) {
        Ok(target) if entry_allows_domain(entry, &target) => Ok(target),
        Ok(_) => {
            record_denied_audit(core, entry, actor, None, tool);
            Err(CoreError::from(format!(
                "vault payment entry '{safe_title}' requires a valid target site and cannot be filled on this page"
            )))
        }
        Err(err) => {
            let (audit_domain, message) = match err {
                PaymentTargetError::EmptyHost => (
                    None,
                    format!(
                        "vault payment entry '{safe_title}' requires a valid target site and cannot be filled on this page"
                    ),
                ),
                PaymentTargetError::DisallowedScheme(scheme) => {
                    let norm = normalize_domain(raw_domain);
                    let audit = if !scheme.is_empty() && !norm.is_empty() {
                        Some(format!("{scheme}://{norm}"))
                    } else if !scheme.is_empty() {
                        Some(format!("{scheme}:"))
                    } else {
                        None
                    };
                    let shown = if scheme.is_empty() {
                        "unknown"
                    } else {
                        scheme.as_str()
                    };
                    (
                        audit,
                        format!(
                            "vault payment entry '{safe_title}' cannot be filled on non-HTTP(S) URL scheme '{shown}'"
                        ),
                    )
                }
                PaymentTargetError::InsecureHttp(host) => (
                    Some(format!("http://{host}")),
                    format!(
                        "vault payment entry '{safe_title}' cannot be filled over insecure http:// on {host}"
                    ),
                ),
            };
            record_denied_audit(core, entry, actor, audit_domain, tool);
            Err(CoreError::from(message))
        }
    }
}

fn enforce_entry_domains(
    core: &Core,
    entry: &StoredEntry,
    actor: &str,
    norm_domain: &str,
    tool: &str,
) -> CoreResult<()> {
    if entry_allows_domain(entry, norm_domain) {
        return Ok(());
    }
    record_denied_audit(
        core,
        entry,
        actor,
        (!norm_domain.is_empty()).then(|| norm_domain.to_owned()),
        tool,
    );
    let target = if norm_domain.is_empty() {
        "this page".to_owned()
    } else {
        norm_domain.to_owned()
    };
    if entry.category == VaultCategory::Payments {
        return Err(CoreError::from(format!(
            "vault payment entry '{}' requires a valid target site and cannot be filled on {target}",
            sanitize_prompt_title(&entry.title)
        )));
    }
    Err(CoreError::from(format!(
        "vault entry '{}' is restricted to [{}] and cannot be filled on {target}",
        entry.title,
        entry.domains.join(", ")
    )))
}

pub(crate) fn payment_sign_prompt(entry_title: &str, domain: &str) -> String {
    let title = sanitize_prompt_title(entry_title);
    match resolve_payment_target(domain) {
        Ok(target) => format!("Approve blind-filling '{title}' on {target} from Sikemux Vault."),
        Err(_) => format!("Approve blind-filling '{title}' from Sikemux Vault."),
    }
}

pub(crate) fn approval_reason(entry: &StoredEntry, domain: &str) -> Option<String> {
    if entry.category != VaultCategory::Payments {
        return None;
    }
    let title = sanitize_prompt_title(&entry.title);
    let target = resolve_payment_target(domain).ok();
    Some(format!(
        "Approve payment fill '{title}' on {}",
        target.as_deref().unwrap_or("this page")
    ))
}

pub(crate) async fn resolve_for_browser(
    core: &Arc<Core>,
    params: VaultResolveBrowserParams,
) -> CoreResult<VaultResolvedBrowser> {
    let parsed = parse_vault_ref(&params.reference).ok_or_else(|| {
        CoreError::from(format!(
            "invalid vault reference '{}'; expected vault:<id>.<field> or vault:<id>",
            params.reference
        ))
    })?;
    let entry = {
        let mut store = core.agent_vault().store.locked();
        store
            .entry(&parsed.entry_id)
            .map_err(CoreError::from)?
            .ok_or_else(|| {
                CoreError::from(format!(
                    "vault entry '{}' does not exist; call vault_list or vault_request",
                    parsed.entry_id
                ))
            })?
    };

    if core.host_mode().is_org_shed() && matches!(entry.scope, VaultScope::Personal) {
        core.host_mode()
            .forbid_personal_scope("vault")
            .map_err(CoreError::from)?;
    }

    let real_agent_id =
        crate::server::hosts::browser_mesh::unwrap_remote_agent_id(&params.agent_id);
    let actor = core
        .names()
        .get(real_agent_id)
        .map(|named| format!("@{}", named.name))
        .unwrap_or_else(|| real_agent_id.to_owned());
    let norm_domain = if entry.category == VaultCategory::Payments {
        enforce_payment_target(core, &entry, &actor, &params.domain, &params.tool)?
    } else {
        let norm_domain = normalize_domain(&params.domain);
        enforce_entry_domains(core, &entry, &actor, &norm_domain, &params.tool)?;
        norm_domain
    };

    let is_doc_file = targets_document_file(&entry, parsed.field_key.as_deref());
    if params.for_upload || is_doc_file {
        if !params.for_upload {
            let text_keys: Vec<&str> = entry
                .fields
                .iter()
                .filter(|f| {
                    f.kind != VaultFieldKind::Document && (f.value.is_some() || f.op_ref.is_some())
                })
                .map(|f| f.key.as_str())
                .collect();
            let hint = if text_keys.is_empty() {
                String::new()
            } else {
                format!(
                    "; or pass a text field like vault:{}.<field> (available fields: [{}])",
                    entry.id,
                    text_keys.join(", ")
                )
            };
            return Err(CoreError::from(format!(
                "{} is a Vault document; use browser_upload or vault_fill on a file input{hint}",
                params.reference
            )));
        }
        if parsed.field_key.is_some() && !is_doc_file {
            return Err(CoreError::from(format!(
                "{} is a Vault text field, not a document file; pass vault:{} to upload the document, or use vault_fill / browser_type to fill the field",
                params.reference, entry.id
            )));
        }
        if entry.document.is_none() {
            return Err(CoreError::from(format!(
                "vault entry '{}' has no document attached",
                entry.title
            )));
        }
        let _ephemeral = gate_fill(
            core,
            &entry,
            real_agent_id,
            &actor,
            &norm_domain,
            vec!["document".to_owned()],
        )
        .await?;
        super::personal::fetch_doc(core, &entry.id).await?;
        let staged = {
            let mut store = core.agent_vault().store.locked();
            let result = store.stage_document_file(&entry.id);
            match &result {
                Ok(_) => {
                    store.mark_used(&entry.id);
                    store.record_audit(
                        &entry.id,
                        &entry.title,
                        entry.category,
                        vec!["document".to_owned()],
                        &actor,
                        Some(norm_domain),
                        &params.tool,
                        VaultDeliveryMode::PrivateTempFile,
                        VaultAuditStatus::Uploaded,
                    );
                }
                Err(_) => {
                    store.record_audit(
                        &entry.id,
                        &entry.title,
                        entry.category,
                        vec!["document".to_owned()],
                        &actor,
                        Some(norm_domain),
                        &params.tool,
                        VaultDeliveryMode::PrivateTempFile,
                        VaultAuditStatus::Failed,
                    );
                }
            }
            result.map_err(CoreError::from)?
        };
        core.space()
            .taint()
            .mark_private(real_agent_id, &format!("vault:{}", entry.id));
        core.changed(What::Read(Topic::Vault));
        return Ok(VaultResolvedBrowser::File {
            staged_path: staged.0.to_string_lossy().into_owned(),
            display_name: staged.1,
            delivery_mode: VaultDeliveryMode::PrivateTempFile,
        });
    }

    let Some(field_key) = parsed.field_key else {
        if entry.category == VaultCategory::Secrets {
            return resolve_credentials_for_browser(
                core,
                &entry,
                real_agent_id,
                &actor,
                &norm_domain,
                &params.tool,
            )
            .await;
        }
        return Err(CoreError::from(format!(
            "vault reference '{}' must specify a field (vault:<id>.<field>)",
            params.reference
        )));
    };
    let field = find_entry_field(&entry, &field_key)
        .cloned()
        .ok_or_else(|| {
            let keys: Vec<&str> = entry.fields.iter().map(|f| f.key.as_str()).collect();
            CoreError::from(format!(
                "vault entry '{}' has no field '{}'; available fields: [{}]",
                entry.title,
                field_key,
                keys.join(", ")
            ))
        })?;

    let is_sensitive = field.sensitive
        || field.kind.is_inherently_sensitive()
        || entry.category == VaultCategory::Documents;
    let delivery_mode = if entry.category == VaultCategory::Documents {
        VaultDeliveryMode::BlindFill
    } else {
        entry.delivery_mode
    };

    let ephemeral = gate_fill(
        core,
        &entry,
        real_agent_id,
        &actor,
        &norm_domain,
        vec![field.key.clone()],
    )
    .await?;

    let resolved_raw = resolve_field_raw(&entry, &field, &ephemeral).await?;

    let final_value = if field.kind == VaultFieldKind::Totp {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        generate_totp(&resolved_raw, now_secs).map_err(CoreError::from)?
    } else {
        resolved_raw
    };

    let masked_label = if field.kind == VaultFieldKind::Totp {
        "•••••• (2FA)".to_owned()
    } else {
        mask_value(field.kind, is_sensitive, &final_value)
    };
    let tokens = if is_sensitive {
        redaction_tokens(&final_value, field.kind)
    } else {
        Vec::new()
    };

    {
        let mut store = core.agent_vault().store.locked();
        store.mark_used(&entry.id);
        store.record_audit(
            &entry.id,
            &entry.title,
            entry.category,
            vec![field.key.clone()],
            &actor,
            Some(norm_domain),
            &params.tool,
            delivery_mode,
            VaultAuditStatus::Filled,
        );
    }
    core.space()
        .taint()
        .mark_private(real_agent_id, &format!("vault:{}", entry.id));
    core.changed(What::Read(Topic::Vault));

    Ok(VaultResolvedBrowser::Text {
        value: final_value,
        masked_label,
        redaction_tokens: tokens,
        sensitive: is_sensitive,
        delivery_mode,
    })
}

pub(crate) fn find_entry_field<'a>(
    entry: &'a StoredEntry,
    requested: &str,
) -> Option<&'a super::store::StoredField> {
    let req = requested.trim();
    if req.is_empty() {
        return None;
    }
    if let Some(field) = entry.fields.iter().find(|f| f.key == req) {
        return Some(field);
    }
    if let Some(field) = entry
        .fields
        .iter()
        .find(|f| f.key.eq_ignore_ascii_case(req))
    {
        return Some(field);
    }
    let lowered = req.to_ascii_lowercase();
    let alias = match lowered.as_str() {
        "pass" | "pwd" | "passcode" | "passwd" => entry
            .fields
            .iter()
            .find(|f| matches!(f.kind, VaultFieldKind::Password))
            .or_else(|| {
                entry
                    .fields
                    .iter()
                    .find(|f| f.key.eq_ignore_ascii_case("password"))
            }),
        "user" | "login" | "account" | "userid" | "user_name" => entry
            .fields
            .iter()
            .find(|f| f.key.eq_ignore_ascii_case("username"))
            .or_else(|| {
                entry
                    .fields
                    .iter()
                    .find(|f| matches!(f.kind, VaultFieldKind::Email))
            }),
        "mail" | "e-mail" | "email_address" => entry
            .fields
            .iter()
            .find(|f| matches!(f.kind, VaultFieldKind::Email))
            .or_else(|| {
                entry
                    .fields
                    .iter()
                    .find(|f| f.key.eq_ignore_ascii_case("username"))
            }),
        "otp" | "2fa" | "mfa" | "code" | "totp" | "authenticator" => entry
            .fields
            .iter()
            .find(|f| matches!(f.kind, VaultFieldKind::Totp)),
        _ => None,
    };
    if alias.is_some() {
        return alias;
    }
    entry
        .fields
        .iter()
        .find(|f| f.label.trim().eq_ignore_ascii_case(req))
}

async fn resolve_field_raw(
    entry: &StoredEntry,
    field: &super::store::StoredField,
    ephemeral: &BTreeMap<String, String>,
) -> CoreResult<String> {
    if let Some(val) = ephemeral.get(&field.key) {
        return Ok(val.clone());
    }
    if let Some(op_ref) = field.op_ref.clone().or_else(|| match &entry.source {
        VaultSource::OnePassword { reference } => Some(reference.clone()),
        VaultSource::Sikemux => None,
    }) {
        parse_op_ref(&op_ref).map_err(CoreError::from)?;
        let resolved = sikemux_base::runtime::spawn_blocking(move || {
            sikemux_keychain::reference::resolve(&op_ref)
        })
        .await
        .map_err(|error| CoreError::from(error.to_string()))?
        .map_err(CoreError::from)?;
        return Ok(resolved);
    }
    field.value.clone().ok_or_else(|| {
        CoreError::from(format!(
            "field '{}' in '{}' has no saved value",
            field.key, entry.title
        ))
    })
}

async fn resolve_credentials_for_browser(
    core: &Arc<Core>,
    entry: &StoredEntry,
    agent_id: &str,
    actor: &str,
    norm_domain: &str,
    tool: &str,
) -> CoreResult<VaultResolvedBrowser> {
    let has_source = |f: &&super::store::StoredField| {
        f.value.as_ref().is_some_and(|v| !v.is_empty())
            || f.op_ref.as_ref().is_some_and(|v| !v.trim().is_empty())
    };
    let username_field = entry
        .fields
        .iter()
        .find(|f| {
            has_source(f)
                && matches!(
                    f.key.to_ascii_lowercase().as_str(),
                    "username" | "user" | "login" | "email"
                )
        })
        .or_else(|| {
            entry
                .fields
                .iter()
                .find(|f| has_source(f) && f.kind == VaultFieldKind::Email)
        })
        .cloned();
    let password_field = entry
        .fields
        .iter()
        .find(|f| {
            has_source(f)
                && matches!(
                    f.key.to_ascii_lowercase().as_str(),
                    "password"
                        | "pass"
                        | "passcode"
                        | "passphrase"
                        | "pwd"
                        | "secret"
                        | "token"
                        | "api_key"
                )
        })
        .or_else(|| {
            entry.fields.iter().find(|f| {
                has_source(f) && matches!(f.kind, VaultFieldKind::Password | VaultFieldKind::Secret)
            })
        })
        .cloned();

    let has_entry_op = matches!(entry.source, VaultSource::OnePassword { .. });
    if password_field.is_none() && !has_entry_op {
        let keys: Vec<&str> = entry.fields.iter().map(|f| f.key.as_str()).collect();
        return Err(CoreError::from(format!(
            "vault entry '{}' has no password or secret field; available fields: [{}]",
            entry.title,
            keys.join(", ")
        )));
    }

    let mut field_keys = Vec::new();
    if let Some(ref user) = username_field {
        field_keys.push(user.key.clone());
    }
    if let Some(ref pass) = password_field {
        field_keys.push(pass.key.clone());
    } else {
        field_keys.push("password".to_owned());
    }

    let ephemeral = gate_fill(
        core,
        entry,
        agent_id,
        actor,
        norm_domain,
        field_keys.clone(),
    )
    .await?;

    let username = match username_field.as_ref() {
        Some(field) => resolve_field_raw(entry, field, &ephemeral).await?,
        None => ephemeral.get("username").cloned().unwrap_or_default(),
    };
    let password = match password_field.as_ref() {
        Some(field) => resolve_field_raw(entry, field, &ephemeral).await?,
        None => {
            if let Some(val) = ephemeral.get("password") {
                val.clone()
            } else if let VaultSource::OnePassword { reference } = &entry.source {
                parse_op_ref(reference).map_err(CoreError::from)?;
                let op_ref = reference.clone();
                sikemux_base::runtime::spawn_blocking(move || {
                    sikemux_keychain::reference::resolve(&op_ref)
                })
                .await
                .map_err(|error| CoreError::from(error.to_string()))?
                .map_err(CoreError::from)?
            } else {
                String::new()
            }
        }
    };

    let mut tokens = redaction_tokens(&password, VaultFieldKind::Password);
    if let Some(ref user_field) = username_field {
        if user_field.sensitive || user_field.kind.is_inherently_sensitive() {
            tokens.extend(redaction_tokens(&username, user_field.kind));
        }
    }
    if !password.is_empty() {
        let basic_token =
            base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
        if basic_token.len() >= 4 {
            tokens.push(basic_token);
        }
    }
    sikemux_base::sort::by(&mut tokens, |a, b| {
        b.len().cmp(&a.len()).then_with(|| a.cmp(b))
    });
    tokens.dedup();

    let masked_label = match username_field.as_ref() {
        Some(user_field) if !username.is_empty() => format!(
            "{} · ••••••••",
            mask_value(user_field.kind, user_field.sensitive, &username)
        ),
        _ => "•••••••• (HTTP auth)".to_owned(),
    };

    {
        let mut store = core.agent_vault().store.locked();
        store.mark_used(&entry.id);
        store.record_audit(
            &entry.id,
            &entry.title,
            entry.category,
            field_keys,
            actor,
            Some(norm_domain.to_owned()),
            tool,
            entry.delivery_mode,
            VaultAuditStatus::Filled,
        );
    }
    core.space()
        .taint()
        .mark_private(agent_id, &format!("vault:{}", entry.id));
    core.changed(What::Read(Topic::Vault));

    Ok(VaultResolvedBrowser::Credentials {
        username,
        password,
        masked_label,
        redaction_tokens: tokens,
        delivery_mode: entry.delivery_mode,
    })
}

#[allow(clippy::too_many_arguments)]
async fn gate_fill(
    core: &Arc<Core>,
    entry: &StoredEntry,
    agent_id: &str,
    actor: &str,
    norm_domain: &str,
    field_keys: Vec<String>,
) -> CoreResult<BTreeMap<String, String>> {
    let Some(reason) = approval_reason(entry, norm_domain) else {
        return Ok(BTreeMap::new());
    };
    let safe_title = sanitize_prompt_title(&entry.title);
    let lease_domain = if entry.category == VaultCategory::Payments {
        resolve_payment_target(norm_domain).map_err(|_| {
            CoreError::from(format!(
                "vault payment entry '{safe_title}' requires a valid target site"
            ))
        })?
    } else {
        norm_domain.to_owned()
    };

    let (tx, mut rx) = oneshot::channel();
    let id = {
        let mut flows = core.agent_vault().flows.locked();
        let now = epoch_ms();
        flows
            .payment_leases
            .retain(|lease| lease.expires_at > now && !lease.domain.is_empty());
        if !lease_domain.is_empty() {
            if let Some(lease) = flows.payment_leases.iter().find(|lease| {
                lease.agent_id == agent_id
                    && lease.entry_id == entry.id
                    && lease.domain == lease_domain
            }) {
                return Ok(lease.ephemeral_values.clone());
            }
        }
        if let Some((existing_id, open)) = flows.approvals.iter_mut().find(|(_, open)| {
            open.view.agent_id == agent_id
                && open.view.entry_id == entry.id
                && open.view.domain == lease_domain
                && open.view.field_keys == field_keys
                && open.waiter.as_ref().is_none_or(|tx| tx.is_closed())
        }) {
            open.waiter = Some(tx);
            existing_id.clone()
        } else {
            let id = format!("vap_{}", uuid::Uuid::new_v4().simple());
            let pending = VaultPendingApproval {
                id: id.clone(),
                agent_id: agent_id.to_owned(),
                agent_name: actor.to_owned(),
                entry_id: entry.id.clone(),
                entry_title: safe_title.clone(),
                category: entry.category,
                field_keys,
                domain: lease_domain.clone(),
                masked_summary: entry.subtitle.clone(),
                reason: reason.clone(),
                created_at: now,
                shown_in: Vec::new(),
            };
            flows.approvals.insert(
                id.clone(),
                OpenApproval {
                    view: pending,
                    waiter: Some(tx),
                },
            );
            id
        }
    };
    core.note_activity(agent_id, Activity::NeedsYou);
    core.changed(What::Read(Topic::Vault));
    notify_wait_changed(core);

    let resolved = match tokio::time::timeout(APPROVAL_WAIT, &mut rx).await {
        Ok(res) => Some(res),
        Err(_) => {
            let still_open = {
                let mut flows = core.agent_vault().flows.locked();
                if let Some(open) = flows.approvals.get_mut(&id) {
                    open.waiter = None;
                    true
                } else {
                    false
                }
            };
            if still_open {
                None
            } else {
                Some(rx.await)
            }
        }
    };
    match resolved {
        Some(Ok(resolution)) if resolution.approved => Ok(resolution.ephemeral_values),
        Some(Ok(_)) => Err(CoreError::from(format!(
            "The person declined filling '{safe_title}' on {}.",
            if lease_domain.is_empty() {
                "this page"
            } else {
                &lease_domain
            }
        ))),
        Some(Err(_)) => Err(CoreError::from("vault approval was cancelled")),
        None => Err(CoreError::from(format!(
            "Waits for the person to approve filling '{safe_title}' on {} (approvalId: {id}). Stop here and wait for their decision.",
            if lease_domain.is_empty() {
                "this page"
            } else {
                &lease_domain
            }
        ))),
    }
}
