use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use sikemux_calls::vault::{
    VaultApprovalAnswerParams, VaultApprovalsParams, VaultAuditStatus, VaultCategory,
    VaultDeliveryMode, VaultDocumentInput, VaultEntrySummary, VaultFieldKind, VaultPendingApproval,
    VaultPendingRequest, VaultRequestCancelParams, VaultRequestSubmitParams, VaultRequestsParams,
    VaultResolveBrowserParams, VaultResolvedBrowser, VaultSource, VaultUpsertParams,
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
    domain_matches, generate_totp, mask_value, normalize_domain, parse_op_ref, parse_vault_ref,
    redaction_tokens,
};
use super::store::StoredEntry;

const ONE_TIME_GRANT_TTL_MS: u64 = 600_000;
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
pub(crate) struct OneTimeGrant {
    pub(crate) agent_id: String,
    pub(crate) entry_id: String,
    pub(crate) domain: String,
    pub(crate) expires_at: u64,
    pub(crate) ephemeral_values: BTreeMap<String, String>,
    pub(crate) reusable: bool,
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
        if params.approve_domain {
            if let Some(ref domain) = open.view.domain {
                store
                    .approve_domain(existing_id, domain)
                    .map_err(CoreError::from)?;
            }
        }
        store
            .entry(existing_id)
            .map_err(CoreError::from)?
            .ok_or_else(|| CoreError::from(format!("vault entry {existing_id} was not found")))?
            .summary()
    } else {
        let mut domains = params.domains;
        if let Some(ref domain) = open.view.domain {
            let norm = normalize_domain(domain);
            if !norm.is_empty() && !domains.iter().any(|d| normalize_domain(d) == norm) {
                domains.push(norm);
            }
        }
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
            require_approval: params.require_approval,
            fields: params.fields,
            document,
            subtitle: None,
        };
        let mut store = core.agent_vault().store.locked();
        if params.ephemeral {
            let approved = params
                .approve_domain
                .then_some(open.view.domain.as_deref())
                .flatten();
            store
                .upsert_ephemeral(upsert, approved, ONE_TIME_GRANT_TTL_MS)
                .map_err(CoreError::from)?
        } else {
            let saved = store.upsert(upsert, "person").map_err(CoreError::from)?;
            if params.approve_domain {
                if let Some(ref domain) = open.view.domain {
                    let _ = store.approve_domain(&saved.id, domain);
                }
            }
            saved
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
        let note = format!(
            "The person saved '{}' ({}) to Vault as vault:{}. Available fields: [{}]. Use vault:{}.<field> with vault_fill / browser_type / browser_upload; raw values are never shown.",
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
    let requires_biometric = {
        let flows = core.agent_vault().flows.locked();
        flows
            .approvals
            .get(&params.id)
            .map(|open| open.view.requires_biometric)
            .ok_or_else(|| CoreError::from("that vault fill approval is no longer open"))?
    };
    if params.approved && requires_biometric {
        core.remote()
            .sign(
                peer,
                "Approve blind-filling payment card from Sikemux Vault.",
            )
            .await?;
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
        if params.approved
            && params.remember_domain
            && open.view.category != VaultCategory::Payments
        {
            let _ = store.approve_domain(&open.view.entry_id, &open.view.domain);
        }
        store.record_audit(
            &open.view.entry_id,
            &open.view.entry_title,
            open.view.category,
            open.view.field_keys.clone(),
            &open.view.agent_name,
            Some(open.view.domain.clone()),
            "vault.approval",
            if open.view.category == VaultCategory::Documents
                && open.view.field_keys.as_slice() == ["document"]
            {
                VaultDeliveryMode::PrivateTempFile
            } else {
                VaultDeliveryMode::BlindFill
            },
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
        let is_payment_lease = open.view.category == VaultCategory::Payments;
        if is_payment_lease || !delivered_inline {
            let norm_domain = normalize_domain(&open.view.domain);
            let ttl = if is_payment_lease {
                PAYMENT_LEASE_TTL_MS
            } else {
                ONE_TIME_GRANT_TTL_MS
            };
            let mut flows = core.agent_vault().flows.locked();
            if is_payment_lease {
                flows.one_time_grants.retain(|g| {
                    !(g.reusable
                        && g.agent_id == open.view.agent_id
                        && g.entry_id == open.view.entry_id
                        && g.domain == norm_domain)
                });
            }
            flows.one_time_grants.push(OneTimeGrant {
                agent_id: open.view.agent_id.clone(),
                entry_id: open.view.entry_id.clone(),
                domain: norm_domain,
                expires_at: epoch_ms().saturating_add(ttl),
                ephemeral_values: params.ephemeral_values,
                reusable: is_payment_lease,
            });
        }
    }
    core.changed(What::Read(Topic::Vault));
    notify_wait_changed(core);
    if !delivered_inline {
        let note = if params.approved {
            format!(
                "The person approved blind-filling '{}' on {}. Retry the blind-fill now.",
                open.view.entry_title, open.view.domain
            )
        } else {
            format!(
                "The person declined blind-filling '{}' on {}. Do not fill it.",
                open.view.entry_title, open.view.domain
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

pub(crate) fn needs_approval(
    entry: &StoredEntry,
    field_sensitive: bool,
    domain: &str,
    is_upload: bool,
) -> Option<(bool, String)> {
    let norm = normalize_domain(domain);
    match entry.category {
        VaultCategory::Payments => Some((
            true,
            format!(
                "Approve payment fill '{}' on {}",
                entry.title,
                if norm.is_empty() { "this page" } else { &norm }
            ),
        )),
        VaultCategory::Secrets => {
            let domain_approved = !norm.is_empty()
                && entry
                    .approved_domains
                    .iter()
                    .any(|d| domain_matches(d, &norm));
            if entry.require_approval || !domain_approved {
                let bound_mismatch = !entry.domains.is_empty()
                    && !norm.is_empty()
                    && !entry.domains.iter().any(|d| domain_matches(d, &norm));
                let reason = if bound_mismatch {
                    format!(
                        "'{}' is bound to [{}], not {}. Approve filling here?",
                        entry.title,
                        entry.domains.join(", "),
                        norm
                    )
                } else {
                    format!(
                        "Approve first-time secret fill '{}' on {}",
                        entry.title,
                        if norm.is_empty() { "this page" } else { &norm }
                    )
                };
                Some((false, reason))
            } else {
                None
            }
        }
        VaultCategory::Documents => {
            let domain_approved = !norm.is_empty()
                && entry
                    .approved_domains
                    .iter()
                    .any(|d| domain_matches(d, &norm));
            if entry.require_approval || !domain_approved {
                let target = if norm.is_empty() { "this page" } else { &norm };
                let reason = if is_upload {
                    format!(
                        "Approve uploading encrypted document '{}' to {target}",
                        entry.title
                    )
                } else {
                    format!(
                        "Approve filling fields from document '{}' on {target}",
                        entry.title
                    )
                };
                Some((false, reason))
            } else {
                None
            }
        }
        VaultCategory::Details => {
            if entry.require_approval
                || (field_sensitive
                    && (norm.is_empty()
                        || !entry
                            .approved_domains
                            .iter()
                            .any(|d| domain_matches(d, &norm))))
            {
                Some((
                    false,
                    format!(
                        "Approve filling sensitive detail '{}' on {}",
                        entry.title,
                        if norm.is_empty() { "this page" } else { &norm }
                    ),
                ))
            } else {
                None
            }
        }
    }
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

    let actor = core
        .names()
        .get(&params.agent_id)
        .map(|named| format!("@{}", named.name))
        .unwrap_or_else(|| params.agent_id.clone());
    let norm_domain = normalize_domain(&params.domain);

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
            &params.agent_id,
            &actor,
            &norm_domain,
            vec!["document".to_owned()],
            true,
            true,
        )
        .await?;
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
                &params.agent_id,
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
    let field = entry
        .fields
        .iter()
        .find(|f| f.key == field_key)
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
        &params.agent_id,
        &actor,
        &norm_domain,
        vec![field.key.clone()],
        is_sensitive,
        false,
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
    core.changed(What::Read(Topic::Vault));

    Ok(VaultResolvedBrowser::Text {
        value: final_value,
        masked_label,
        redaction_tokens: tokens,
        sensitive: is_sensitive,
        delivery_mode,
    })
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
        let resolved =
            tokio::task::spawn_blocking(move || sikemux_keychain::reference::resolve(&op_ref))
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
        true,
        false,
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
                tokio::task::spawn_blocking(move || sikemux_keychain::reference::resolve(&op_ref))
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
    tokens.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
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
    field_sensitive: bool,
    is_upload: bool,
) -> CoreResult<BTreeMap<String, String>> {
    let Some((requires_biometric, reason)) =
        needs_approval(entry, field_sensitive, norm_domain, is_upload)
    else {
        return Ok(BTreeMap::new());
    };

    let (tx, mut rx) = oneshot::channel();
    let id = {
        let mut flows = core.agent_vault().flows.locked();
        let now = epoch_ms();
        flows.one_time_grants.retain(|grant| grant.expires_at > now);
        if let Some(pos) = flows.one_time_grants.iter().position(|grant| {
            grant.agent_id == agent_id && grant.entry_id == entry.id && grant.domain == norm_domain
        }) {
            let reusable = flows
                .one_time_grants
                .get(pos)
                .is_some_and(|grant| grant.reusable);
            let ephemeral = if reusable {
                flows
                    .one_time_grants
                    .get(pos)
                    .map(|grant| grant.ephemeral_values.clone())
                    .unwrap_or_default()
            } else {
                flows.one_time_grants.remove(pos).ephemeral_values
            };
            return Ok(ephemeral);
        }
        if let Some((existing_id, open)) = flows.approvals.iter_mut().find(|(_, open)| {
            open.view.agent_id == agent_id
                && open.view.entry_id == entry.id
                && open.view.domain == norm_domain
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
                entry_title: entry.title.clone(),
                category: entry.category,
                field_keys,
                domain: norm_domain.to_owned(),
                masked_summary: entry.subtitle.clone(),
                requires_biometric,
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
            "The person declined filling '{}' on {}.",
            entry.title,
            if norm_domain.is_empty() {
                "this page"
            } else {
                norm_domain
            }
        ))),
        Some(Err(_)) => Err(CoreError::from("vault approval was cancelled")),
        None => Err(CoreError::from(format!(
            "Waits for the person to approve filling '{}' on {} (approvalId: {id}). Stop here and wait for their decision.",
            entry.title,
            if norm_domain.is_empty() {
                "this page"
            } else {
                norm_domain
            }
        ))),
    }
}
