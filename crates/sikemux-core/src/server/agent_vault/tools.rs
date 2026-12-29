use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_calls::vault::{
    VaultAuditStatus, VaultCategory, VaultFieldKind, VaultListParams, VaultPendingRequest,
    VaultProposedDocument, VaultRequestedField, VaultScope,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use tokio::sync::oneshot;

use crate::cli::protocol::HarnessRequest;
use crate::server::activity::{Activity, ActivityCore};
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::parts::Parts;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use super::crypto::{normalize_domain, parse_vault_ref};
use super::flow::{targets_document_file, OpenRequest, RequestResolution};
use super::store::{
    guess_mime_type, looks_like_private_key, sanitize_filename, validate_agent_readable,
    StoredEntry, MAX_DOCUMENT_BYTES,
};

const DEFAULT_READ_MAX_CHARS: usize = 32_000;
const MAX_READ_MAX_CHARS: usize = 100_000;

const DEFAULT_REQUEST_WAIT_MS: u64 = 50_000;
const MAX_REQUEST_WAIT_MS: u64 = 55_000;

/// Lists vault entries with strictly safe metadata (IDs, titles, categories, safe field keys/labels,
/// domain hints, source, delivery mode). NEVER returns raw secrets, card numbers/CVCs, or sensitive values.
pub(crate) fn tool_list(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let params = &request.params;
    let category = match params.get("category").and_then(Value::as_str) {
        None | Some("") | Some("all") => None,
        Some("details") => Some(VaultCategory::Details),
        Some("secrets") => Some(VaultCategory::Secrets),
        Some("payments") => Some(VaultCategory::Payments),
        Some("documents") => Some(VaultCategory::Documents),
        Some(other) => {
            return Err(format!(
                "category must be details, secrets, payments, or documents, not '{other}'"
            ))
        }
    };
    let query = params
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_owned);
    let domain = params
        .get("domain")
        .and_then(Value::as_str)
        .map(normalize_domain)
        .filter(|d| !d.is_empty());

    let org_shed = core.host_mode().is_org_shed();
    let listed = core.agent_vault().store.locked().list(&VaultListParams {
        category,
        scope: None,
        query,
        domain,
    })?;

    let entries: Vec<Value> = listed
        .into_iter()
        .filter(|entry| !(org_shed && matches!(entry.scope, VaultScope::Personal)))
        .map(|entry| {
            let fields: Vec<Value> = entry
                .fields
                .into_iter()
                .map(|field| {
                    json!({
                        "key": field.key,
                        "label": field.label,
                        "kind": field.kind,
                        "sensitive": field.sensitive,
                        "hasValue": field.has_value,
                        "ref": format!("vault:{}.{}", entry.id, field.key),
                    })
                })
                .collect();
            let domains = if entry.category == VaultCategory::Payments {
                Vec::new()
            } else {
                entry.domains
            };
            let mut obj = json!({
                "id": entry.id,
                "ref": format!("vault:{}", entry.id),
                "title": entry.title,
                "category": entry.category.as_str(),
                "scope": entry.scope,
                "source": entry.source.kind_str(),
                "domains": domains,
                "deliveryMode": entry.delivery_mode,
                "deliveryNote": entry.delivery_note,
                "agentReadable": entry.agent_readable,
                "fields": fields,
            });
            if let Some(doc) = entry.document {
                if let Some(map) = obj.as_object_mut() {
                    map.insert(
                        "document".to_owned(),
                        json!({
                            "filename": doc.filename,
                            "mimeType": doc.mime_type,
                            "byteLen": doc.byte_len,
                        }),
                    );
                }
            }
            obj
        })
        .collect();

    Ok(json!({
        "entries": entries,
        "count": entries.len(),
        "usage": "Use vault:<id>.<field> in vault_fill, browser_type, browser_dialog (username/password), or browser_drive (tab.fill / tab.type); vault:<id> in vault_fill or browser_dialog (text) for HTTP Basic/Digest auth; and vault:<id> in browser_upload / tab.upload for Documents. For non-secret Documents explicitly opted in with agentReadable: true, call vault_read with vault:<id>. All other entries remain strictly blind-fill-only."
    }))
}

/// Lists vault metadata locally, or forwards to the connected lead host when invoked by a
/// headless remote worker so the worker sees the Vault entries that blind-fill will resolve.
pub(crate) async fn tool_list_dispatch(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    if !core.window().is_open()
        && crate::server::hosts::vault_mesh::remote_home_for(core, request.agent_id.as_deref())
            .is_some()
    {
        match crate::server::hosts::vault_mesh::forward_vault(core, request.clone()).await {
            Ok(value) => return Ok(value),
            Err(error) if crate::server::hosts::vault_mesh::is_unsupported_vault_call(&error) => {}
            Err(error) => return Err(error),
        }
    }
    tool_list(core, request)
}

/// Emits a structured host-rendered first-entry card request and waits for the person to fill & save
/// directly into Vault (or decline). Returns only the newly created `vault:<id>` reference + available
/// field keys — NEVER any entered values.
pub(crate) async fn tool_request(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    if !core.window().is_open()
        && crate::server::hosts::vault_mesh::remote_home_for(core, request.agent_id.as_deref())
            .is_some()
    {
        return crate::server::hosts::vault_mesh::forward_vault(core, request.clone()).await;
    }
    tool_request_local(core, request).await
}

pub(crate) async fn tool_request_local(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or_else(|| "vault_request needs the calling agent's id".to_owned())?;
    let params = &request.params;
    let category = match params.get("category").and_then(Value::as_str) {
        Some("details") => VaultCategory::Details,
        Some("secrets") => VaultCategory::Secrets,
        Some("payments") => VaultCategory::Payments,
        Some("documents") => VaultCategory::Documents,
        Some(other) => {
            return Err(format!(
                "category must be details, secrets, payments, or documents, not '{other}'"
            ))
        }
        None => {
            return Err("category is required (details, secrets, payments, or documents)".into())
        }
    };
    let title = params
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "title is required".to_owned())?
        .chars()
        .take(120)
        .collect::<String>();
    let reason = params
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| r.chars().take(400).collect::<String>());
    let domain = params
        .get("domain")
        .and_then(Value::as_str)
        .map(normalize_domain)
        .filter(|d| !d.is_empty());
    let proposed_document = match params.get("filePath") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            if category != VaultCategory::Documents {
                return Err("filePath is only supported when category is 'documents'".into());
            }
            Some(validate_proposed_file(raw)?)
        }
        Some(_) => return Err("filePath must be a string".into()),
    };
    let agent_readable = params
        .get("agentReadable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if agent_readable && category != VaultCategory::Documents {
        return Err("agentReadable is only supported when category is 'documents'".into());
    }
    let fields = parse_requested_fields(category, params.get("fields"))?;
    let wait_ms = params
        .get("waitMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_REQUEST_WAIT_MS)
        .min(MAX_REQUEST_WAIT_MS);

    let agent_name = core
        .names()
        .get(&agent_id)
        .map(|named| named.name)
        .unwrap_or_else(|| agent_id.clone());
    let id = format!("vreq_{}", uuid::Uuid::new_v4().simple());
    let pending = VaultPendingRequest {
        id: id.clone(),
        agent_id: agent_id.clone(),
        agent_name,
        project: request.project.clone(),
        category,
        scope: VaultScope::Personal,
        title: title.clone(),
        reason,
        domain,
        fields,
        proposed_document,
        created_at: epoch_ms(),
        shown_in: Vec::new(),
        agent_readable,
    };
    let rx = if wait_ms == 0 {
        let mut flows = core.agent_vault().flows.locked();
        flows.requests.insert(
            id.clone(),
            OpenRequest {
                view: pending,
                waiter: None,
            },
        );
        None
    } else {
        let (tx, rx) = oneshot::channel();
        let mut flows = core.agent_vault().flows.locked();
        flows.requests.insert(
            id.clone(),
            OpenRequest {
                view: pending,
                waiter: Some(tx),
            },
        );
        Some(rx)
    };
    core.note_activity(&agent_id, Activity::NeedsYou);
    core.changed(What::Read(Topic::Vault));
    super::flow::notify_wait_changed(core);

    let Some(mut rx) = rx else {
        return Ok(json!({
            "status": "pending",
            "requestId": id,
            "note": "Native Vault card is open for the person. Stop here and end your turn: Sikemux keeps you open and will message you with the vault:<id> reference once saved."
        }));
    };

    let resolved = match tokio::time::timeout(Duration::from_millis(wait_ms), &mut rx).await {
        Ok(res) => Some(res),
        Err(_) => {
            let still_open = {
                let mut flows = core.agent_vault().flows.locked();
                if let Some(open) = flows.requests.get_mut(&id) {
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
        Some(Ok(RequestResolution::Submitted {
            entry_id,
            title,
            category,
            fields,
            source,
        })) => {
            core.space()
                .taint()
                .mark_private(&agent_id, &format!("vault:{entry_id}"));
            Ok(json!({
                "status": "saved",
                "entryId": entry_id,
                "reference": format!("vault:{entry_id}"),
                "title": title,
                "category": category.as_str(),
                "source": source,
                "fields": fields,
                "note": "Saved directly to Vault by the host. Use vault:<id>.<field> with vault_fill or browser_type; entered values are never exposed."
            }))
        }
        Some(Ok(RequestResolution::Cancelled { reason })) => Ok(json!({
            "status": "declined",
            "requestId": id,
            "reason": reason,
            "note": "The person declined to save this item to Vault."
        })),
        Some(Err(_)) => Ok(json!({
            "status": "declined",
            "requestId": id,
        })),
        None => Ok(json!({
            "status": "pending",
            "requestId": id,
            "note": "Native Vault card is still open for the person. Stop here and end your turn: Sikemux keeps you open and will message you with the vault:<id> reference once saved."
        })),
    }
}

pub(crate) fn fill_browser_method(entry: &StoredEntry, field_key: Option<&str>) -> &'static str {
    if field_key.is_none() && entry.category == VaultCategory::Secrets {
        "browser.dialog"
    } else if targets_document_file(entry, field_key)
        || (field_key.is_none() && entry.document.is_some())
    {
        "browser.upload"
    } else {
        "browser.type"
    }
}

pub(crate) fn resolve_secrets_page_field(
    entry: &StoredEntry,
    field_hint: Option<&str>,
    selector_hint: Option<&str>,
) -> Result<String, String> {
    if let [only] = entry.fields.as_slice() {
        return Ok(only.key.clone());
    }
    let hint = field_hint
        .or(selector_hint)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !hint.is_empty() {
        let matched = if hint.contains("totp")
            || hint.contains("otp")
            || hint.contains("2fa")
            || hint.contains("mfa")
            || hint.contains("authenticator")
            || hint.contains("verification code")
        {
            entry
                .fields
                .iter()
                .find(|f| f.kind == VaultFieldKind::Totp || f.key.eq_ignore_ascii_case("totp"))
        } else if hint.contains("pass") || hint.contains("pwd") {
            entry.fields.iter().find(|f| {
                f.kind == VaultFieldKind::Password || f.key.eq_ignore_ascii_case("password")
            })
        } else if hint.contains("email") || hint.contains("e-mail") {
            entry
                .fields
                .iter()
                .find(|f| f.kind == VaultFieldKind::Email || f.key.eq_ignore_ascii_case("email"))
                .or_else(|| {
                    entry
                        .fields
                        .iter()
                        .find(|f| f.key.eq_ignore_ascii_case("username"))
                })
        } else if hint.contains("user") || hint.contains("login") || hint.contains("account") {
            entry
                .fields
                .iter()
                .find(|f| f.key.eq_ignore_ascii_case("username"))
                .or_else(|| {
                    entry.fields.iter().find(|f| {
                        f.kind == VaultFieldKind::Email || f.key.eq_ignore_ascii_case("email")
                    })
                })
        } else {
            entry.fields.iter().find(|f| {
                let key = f.key.to_ascii_lowercase();
                let label = f.label.to_ascii_lowercase();
                hint.contains(&key) || (!label.is_empty() && hint.contains(&label))
            })
        };
        if let Some(field) = matched {
            return Ok(field.key.clone());
        }
    }
    let keys: Vec<&str> = entry.fields.iter().map(|f| f.key.as_str()).collect();
    Err(format!(
        "vault entry '{}' has multiple fields; pass vault:{}.<field> with one of [{}] (omit field/selector/index only for HTTP Basic auth dialogs)",
        entry.title,
        entry.id,
        keys.join(", ")
    ))
}

/// Blind-fills a Vault reference (`vault:<id>.<field>` for text inputs or `vault:<id>` for file uploads)
/// into the active/target browser tab strictly inside the host without exposing plaintext to the agent.
pub(crate) async fn tool_fill(core: &Arc<Core>, request: HarnessRequest) -> Result<Value, String> {
    let use_local_headless = !core.window().is_open()
        && matches!(
            crate::server::hosts::browser_mesh::resolve_target(core, &request),
            Ok(crate::server::hosts::browser_mesh::BrowserTarget::LocalHeadless)
        );
    if !core.window().is_open()
        && !use_local_headless
        && crate::server::hosts::vault_mesh::remote_home_for(core, request.agent_id.as_deref())
            .is_some()
    {
        return crate::server::hosts::vault_mesh::forward_vault(core, request).await;
    }
    tool_fill_local(core, request).await
}

pub(crate) async fn tool_fill_local(
    core: &Arc<Core>,
    request: HarnessRequest,
) -> Result<Value, String> {
    let params = &request.params;
    let mut reference = if let Some(r) = params
        .get("ref")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        if r.starts_with("vlt_") {
            format!("vault:{r}")
        } else {
            r.to_owned()
        }
    } else if let Some(entry_id) = params
        .get("entryId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let clean_id = entry_id.strip_prefix("vault:").unwrap_or(entry_id);
        match params
            .get("fieldKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|f| !f.is_empty())
        {
            Some(field_key) => format!("vault:{clean_id}.{field_key}"),
            None => format!("vault:{clean_id}"),
        }
    } else {
        return Err("ref (vault:<id>.<field> or vault:<id>) is required".into());
    };

    let parsed = parse_vault_ref(&reference).ok_or_else(|| {
        format!("invalid vault reference '{reference}'; expected vault:<id>.<field> or vault:<id>")
    })?;
    let entry = core
        .agent_vault()
        .store
        .locked()
        .entry(&parsed.entry_id)?
        .ok_or_else(|| format!("vault entry '{}' was not found", parsed.entry_id))?;
    if core.host_mode().is_org_shed() && matches!(entry.scope, VaultScope::Personal) {
        core.host_mode().forbid_personal_scope("vault")?;
    }
    if let Some(agent_id) = request.agent_id.as_deref() {
        core.space()
            .taint()
            .mark_private(agent_id, &format!("vault:{}", entry.id));
    }

    let mut forwarded_params = serde_json::Map::new();
    for passthrough in [
        "tabId", "index", "selector", "field", "replace", "submit", "report", "local",
    ] {
        if let Some(val) = params.get(passthrough) {
            forwarded_params.insert(passthrough.to_owned(), val.clone());
        }
    }

    let has_page_target = forwarded_params.contains_key("field")
        || forwarded_params.contains_key("selector")
        || forwarded_params.contains_key("index");
    let mut effective_field = parsed.field_key.clone();
    if effective_field.is_none() && entry.category == VaultCategory::Secrets && has_page_target {
        let resolved_key = resolve_secrets_page_field(
            &entry,
            forwarded_params.get("field").and_then(Value::as_str),
            forwarded_params.get("selector").and_then(Value::as_str),
        )?;
        reference = format!("vault:{}.{resolved_key}", parsed.entry_id);
        effective_field = Some(resolved_key);
    }

    let browser_method = fill_browser_method(&entry, effective_field.as_deref());
    match browser_method {
        "browser.dialog" => {
            forwarded_params.insert("accept".to_owned(), json!(true));
            forwarded_params.insert("text".to_owned(), json!(reference));
        }
        "browser.upload" => {
            forwarded_params.insert("paths".to_owned(), json!([reference]));
        }
        _ => {
            if !forwarded_params.contains_key("replace") {
                forwarded_params.insert("replace".to_owned(), json!(true));
            }
            forwarded_params.insert("text".to_owned(), json!(reference));
        }
    }

    let browser_request = HarnessRequest {
        id: request.id,
        method: browser_method.to_owned(),
        params: Value::Object(forwarded_params),
        project: request.project,
        agent_id: request.agent_id,
    };
    crate::server::harness::forward(core, browser_request).await
}

/// Applies local private/org taint for a successful `vault.read` response (both local and
/// remote `vault_mesh` calls). Personal vault reads set `read_personal_vault`; org vault reads
/// set `read_orgs` + `read_private` with a non-personal `org-vault:` source label.
pub(crate) fn record_read_taint(core: &Core, agent_id: &str, response: &Value) {
    if agent_id.is_empty() {
        return;
    }
    let entry_id = response
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .unwrap_or("document");
    let scope_kind = response
        .get("scope")
        .and_then(|s| s.get("kind"))
        .and_then(Value::as_str);
    let scope_org = response
        .get("scope")
        .and_then(|s| s.get("orgId"))
        .and_then(Value::as_str)
        .filter(|org| !org.trim().is_empty());
    match (scope_kind, scope_org) {
        (Some("org"), Some(org_id)) => {
            core.space().taint().mark_org(agent_id, org_id);
            core.space()
                .taint()
                .mark_private(agent_id, &format!("org-vault:{org_id}:{entry_id}"));
        }
        _ => {
            core.space()
                .taint()
                .mark_private(agent_id, &format!("vault:{entry_id}"));
        }
    }
}

/// Reads non-secret fields and extracted text from a Vault `Documents` entry ONLY when
/// explicitly opted in with `agentReadable: true`. Credentials, payments, details, 1Password
/// entries, and private keys are strictly refused even if the storage flag was forged.
pub(crate) async fn tool_read(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    if !core.window().is_open()
        && crate::server::hosts::vault_mesh::remote_home_for(core, request.agent_id.as_deref())
            .is_some()
    {
        let response =
            crate::server::hosts::vault_mesh::forward_vault(core, request.clone()).await?;
        if let Some(agent_id) = request.agent_id.as_deref() {
            record_read_taint(core, agent_id, &response);
        }
        return Ok(response);
    }
    tool_read_local(core, request).await
}

pub(crate) async fn tool_read_local(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let params = &request.params;
    let raw_ref = params
        .get("ref")
        .or_else(|| params.get("entryId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "ref (vault:<id>) is required".to_owned())?;
    let normalized_ref = if raw_ref.starts_with("vlt_") {
        format!("vault:{raw_ref}")
    } else {
        raw_ref.to_owned()
    };
    let parsed = parse_vault_ref(&normalized_ref)
        .ok_or_else(|| format!("invalid vault reference '{raw_ref}'; expected vault:<id>"))?;
    let entry = core
        .agent_vault()
        .store
        .locked()
        .entry(&parsed.entry_id)?
        .ok_or_else(|| format!("vault entry '{}' was not found", parsed.entry_id))?;

    let actor = request
        .agent_id
        .clone()
        .unwrap_or_else(|| "agent".to_owned());

    let record_denied = |core: &Core, entry: &StoredEntry, actor: &str| {
        core.agent_vault().store.locked().record_audit(
            &entry.id,
            &entry.title,
            entry.category,
            Vec::new(),
            actor,
            None,
            "vault.read",
            entry.delivery_mode,
            VaultAuditStatus::Denied,
        );
    };

    if core.host_mode().is_org_shed() && matches!(entry.scope, VaultScope::Personal) {
        record_denied(core, &entry, &actor);
        core.host_mode().forbid_personal_scope("vault")?;
    }

    // Strict Space/Org isolation via `caller_boundary_org` (`boundary_org_id` + Space Chief):
    // Personal agents can only read Personal vault docs; Org A agents (including local unlinked
    // repos in Org A's Space and temporarily offline org links) can only read Org A vault docs.
    let caller_org = crate::server::shares::caller_boundary_org(
        core,
        request.agent_id.as_deref(),
        &request.project,
    )
    .map(|org| crate::server::space::taint::canonical_org_key(&org))
    .filter(|org| !org.is_empty());

    match &entry.scope {
        VaultScope::Personal => {
            if let Some(caller_org_id) = caller_org.as_deref() {
                record_denied(core, &entry, &actor);
                return Err(format!(
                    "vault_read refused: personal vault document '{}' cannot be read from org-scoped project ({caller_org_id})",
                    entry.title
                ));
            }
        }
        VaultScope::Org { org_id, .. } => {
            let entry_org = crate::server::space::taint::canonical_org_key(org_id);
            if entry_org.is_empty() || caller_org.as_deref() != Some(entry_org.as_str()) {
                record_denied(core, &entry, &actor);
                return Err(format!(
                    "vault_read refused: org vault document '{}' does not match the calling project's org scope",
                    entry.title
                ));
            }
        }
    }

    // Defense-in-depth: enforce non-secret Documents invariant even if storage was tampered with.
    if entry.category != VaultCategory::Documents {
        record_denied(core, &entry, &actor);
        return Err(format!(
            "vault_read refused: '{}' ({}) is blind-fill-only. Only non-secret Documents entries opted in with agentReadable=true may be read by agents.",
            entry.title,
            entry.category.as_str()
        ));
    }
    if !entry.agent_readable {
        record_denied(core, &entry, &actor);
        return Err(format!(
            "vault_read refused: document '{}' is blind-fill-only (agentReadable is false). Ask the person to opt this document into agentReadable, or use vault_fill / browser_upload.",
            entry.title
        ));
    }
    if let Err(reason) = validate_agent_readable(entry.category, &entry.source, &entry.fields, None)
    {
        record_denied(core, &entry, &actor);
        return Err(format!("vault_read refused: {reason}"));
    }

    let max_chars = params
        .get("maxChars")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_READ_MAX_CHARS)
        .clamp(256, MAX_READ_MAX_CHARS);

    let document_json = if let Some(ref doc) = entry.document {
        if !core.host_mode().is_org_shed() {
            super::personal::fetch_doc(core, &entry.id)
                .await
                .map_err(|error| error.to_string())?;
        }
        let bytes = core
            .agent_vault()
            .store
            .locked()
            .read_entry_document_bytes(&entry.id)?;
        if looks_like_private_key(&bytes) {
            record_denied(core, &entry, &actor);
            return Err(
                "vault_read refused: document contains private key material and cannot be read by agents"
                    .into(),
            );
        }
        let filename = doc.filename.clone();
        let mime_type = doc.mime_type.clone();
        let byte_len = bytes.len() as u64;
        // Extract with a full scan window so a private key embedded inside compressed DOCX/PDF
        // text is still caught even when the caller requested a small maxChars slice.
        let scan_limit = MAX_READ_MAX_CHARS;
        let extracted = sikemux_base::runtime::spawn_blocking(move || {
            sikemux_pages::office::extract_text_from_bytes(
                &bytes,
                Some(&filename),
                Some(&mime_type),
                scan_limit,
            )
        })
        .await
        .map_err(|error| format!("vault_read document extraction failed: {error}"))?;

        let mut doc_obj = json!({
            "filename": doc.filename,
            "mimeType": doc.mime_type,
            "byteLen": byte_len,
        });
        if let Some(map) = doc_obj.as_object_mut() {
            match extracted {
                Ok(Some((full_text, was_truncated, format))) => {
                    if looks_like_private_key(full_text.as_bytes()) {
                        record_denied(core, &entry, &actor);
                        return Err(
                            "vault_read refused: extracted document text contains private key material and cannot be read by agents"
                                .into(),
                        );
                    }
                    let char_count = full_text.chars().count();
                    let (text, truncated) = if char_count > max_chars {
                        (full_text.chars().take(max_chars).collect::<String>(), true)
                    } else {
                        (full_text, was_truncated)
                    };
                    map.insert("format".to_owned(), json!(format));
                    map.insert("text".to_owned(), json!(text));
                    map.insert("truncated".to_owned(), json!(truncated));
                }
                Ok(None) => {
                    map.insert(
                        "textUnavailableReason".to_owned(),
                        json!("binary attachment has no extractable text layer"),
                    );
                }
                Err(reason) => {
                    map.insert("textUnavailableReason".to_owned(), json!(reason));
                }
            }
        }
        Some(doc_obj)
    } else {
        None
    };

    let mut readable_fields = Vec::new();
    let mut returned_keys = Vec::new();
    let mut omitted_sensitive_fields = Vec::new();
    for field in &entry.fields {
        if field.sensitive || field.kind.is_inherently_sensitive() || field.op_ref.is_some() {
            omitted_sensitive_fields.push(field.key.clone());
            continue;
        }
        if let Some(ref value) = field.value {
            if looks_like_private_key(value.as_bytes()) {
                record_denied(core, &entry, &actor);
                return Err(
                    "vault_read refused: document field contains private key material and cannot be read by agents"
                        .into(),
                );
            }
            returned_keys.push(field.key.clone());
            readable_fields.push(json!({
                "key": field.key,
                "label": field.label,
                "kind": field.kind,
                "value": value,
            }));
        }
    }
    if document_json.is_some() {
        returned_keys.push("document".to_owned());
    }

    let mut response = json!({
        "id": entry.id,
        "ref": format!("vault:{}", entry.id),
        "title": entry.title,
        "category": entry.category.as_str(),
        "scope": entry.scope,
        "agentReadable": true,
        "fields": readable_fields,
    });
    if let Some(map) = response.as_object_mut() {
        if !omitted_sensitive_fields.is_empty() {
            map.insert(
                "omittedSensitiveFields".to_owned(),
                json!(omitted_sensitive_fields),
            );
        }
        if let Some(doc_obj) = document_json {
            map.insert("document".to_owned(), doc_obj);
        }
    }

    if let Some(agent_id) = request.agent_id.as_deref() {
        record_read_taint(core, agent_id, &response);
    }

    {
        let mut store = core.agent_vault().store.locked();
        store.mark_used(&entry.id);
        store.record_audit(
            &entry.id,
            &entry.title,
            entry.category,
            returned_keys,
            &actor,
            None,
            "vault.read",
            entry.delivery_mode,
            VaultAuditStatus::Revealed,
        );
    }

    Ok(response)
}

fn parse_requested_fields(
    category: VaultCategory,
    raw: Option<&Value>,
) -> Result<Vec<VaultRequestedField>, String> {
    let Some(list) = raw.and_then(Value::as_array) else {
        return Ok(default_requested_fields(category));
    };
    if list.is_empty() {
        return Ok(default_requested_fields(category));
    }
    let mut fields = Vec::with_capacity(list.len());
    for item in list {
        match item {
            Value::String(key) => {
                let key = key.trim();
                if key.is_empty() {
                    continue;
                }
                let kind = infer_field_kind(category, key);
                fields.push(VaultRequestedField {
                    key: key.to_owned(),
                    label: humanize_key(key),
                    kind,
                    required: true,
                    sensitive: default_field_sensitive(category, kind),
                    placeholder: None,
                    value: None,
                });
            }
            Value::Object(map) => {
                let key = map
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .ok_or_else(|| "each requested field needs a non-empty key".to_owned())?;
                let label = map
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| humanize_key(key));
                let kind = map
                    .get("kind")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<VaultFieldKind>(v).ok())
                    .unwrap_or_else(|| infer_field_kind(category, key));
                let required = map.get("required").and_then(Value::as_bool).unwrap_or(true);
                let sensitive = map
                    .get("sensitive")
                    .and_then(Value::as_bool)
                    .unwrap_or_else(|| default_field_sensitive(category, kind));
                let placeholder = map
                    .get("placeholder")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let value = match map.get("value") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(raw_value)) => {
                        let trimmed = raw_value.trim();
                        if trimmed.is_empty() {
                            None
                        } else {
                            validate_prefilled_value(category, key, kind, sensitive)?;
                            Some(trimmed.chars().take(1024).collect())
                        }
                    }
                    Some(_) => {
                        return Err(format!(
                            "prefilled value for field '{key}' must be a string"
                        ))
                    }
                };
                fields.push(VaultRequestedField {
                    key: key.to_owned(),
                    label,
                    kind,
                    required,
                    sensitive,
                    placeholder,
                    value,
                });
            }
            _ => return Err("fields entries must be strings or objects".to_owned()),
        }
    }
    Ok(fields)
}

fn default_field_sensitive(category: VaultCategory, kind: VaultFieldKind) -> bool {
    kind.is_inherently_sensitive()
        || (category == VaultCategory::Payments && kind == VaultFieldKind::Expiry)
}

fn validate_prefilled_value(
    category: VaultCategory,
    key: &str,
    kind: VaultFieldKind,
    sensitive: bool,
) -> Result<(), String> {
    match category {
        VaultCategory::Payments => Err(format!(
            "prefilled value for '{key}' is not allowed for {} requests; let the person enter it directly",
            category.as_str()
        )),
        VaultCategory::Secrets | VaultCategory::Details => {
            if sensitive || kind.is_inherently_sensitive() {
                Err(format!(
                    "prefilled value is not allowed for sensitive field '{key}'"
                ))
            } else {
                Ok(())
            }
        }
        VaultCategory::Documents => {
            if matches!(
                kind,
                VaultFieldKind::Secret
                    | VaultFieldKind::Password
                    | VaultFieldKind::Totp
                    | VaultFieldKind::CardNumber
                    | VaultFieldKind::Cvc
                    | VaultFieldKind::AccountNumber
                    | VaultFieldKind::Document
            ) {
                Err(format!(
                    "prefilled value is not allowed for sensitive field '{key}'"
                ))
            } else {
                Ok(())
            }
        }
    }
}

fn validate_proposed_file(raw: &str) -> Result<VaultProposedDocument, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("filePath cannot be empty".into());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("filePath cannot contain control characters".into());
    }
    let has_tilde = trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\");
    if !has_tilde && !Path::new(trimmed).is_absolute() {
        return Err("filePath must be an absolute path or start with ~/".into());
    }
    let expanded = sikemux_process::paths::expand_home(trimmed);
    if !expanded.is_absolute() {
        return Err("filePath could not be resolved to an absolute path".into());
    }
    let link_meta = std::fs::symlink_metadata(&expanded)
        .map_err(|error| format!("filePath is not accessible: {error}"))?;
    if link_meta.file_type().is_symlink() {
        return Err("filePath cannot be a symbolic link".into());
    }
    if !link_meta.file_type().is_file() {
        return Err("filePath must point to a regular file".into());
    }
    let canonical = sikemux_process::files::real_path(&expanded)
        .map_err(|error| format!("could not resolve filePath: {error}"))?;
    let meta = std::fs::metadata(&canonical)
        .map_err(|error| format!("could not inspect filePath: {error}"))?;
    if !meta.is_file() {
        return Err("filePath must point to a regular file".into());
    }
    if meta.len() == 0 {
        return Err("filePath points to an empty file".into());
    }
    if meta.len() > MAX_DOCUMENT_BYTES as u64 {
        return Err(format!(
            "document exceeds the {} MB vault limit",
            MAX_DOCUMENT_BYTES / (1024 * 1024)
        ));
    }
    std::fs::File::open(&canonical)
        .map_err(|error| format!("filePath could not be opened: {error}"))?;
    let filename = sanitize_filename(
        &canonical
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    let mime_type = guess_mime_type(&filename).to_owned();
    let display_path = format_display_path(&canonical);
    Ok(VaultProposedDocument {
        source_path: canonical.to_string_lossy().into_owned(),
        display_path,
        filename,
        mime_type,
        byte_len: meta.len(),
    })
}

fn format_display_path(canonical: &Path) -> String {
    if let Some(home) = sikemux_process::paths::home() {
        let home_canonical = sikemux_process::files::real_path(&home).unwrap_or(home.clone());
        for root in [&home_canonical, &home] {
            if let Ok(rel) = canonical.strip_prefix(root) {
                return if rel.as_os_str().is_empty() {
                    "~".to_owned()
                } else {
                    format!("~/{}", rel.to_string_lossy())
                };
            }
        }
    }
    canonical.to_string_lossy().into_owned()
}

fn default_requested_fields(category: VaultCategory) -> Vec<VaultRequestedField> {
    let field = |key: &str, label: &str, kind: VaultFieldKind, required: bool, sensitive: bool| {
        VaultRequestedField {
            key: key.to_owned(),
            label: label.to_owned(),
            kind,
            required,
            sensitive,
            placeholder: None,
            value: None,
        }
    };
    match category {
        VaultCategory::Details => vec![
            field("full_name", "Full name", VaultFieldKind::Text, true, false),
            field("email", "Email", VaultFieldKind::Email, true, false),
            field(
                "address",
                "Street address",
                VaultFieldKind::Address,
                false,
                false,
            ),
        ],
        VaultCategory::Secrets => vec![
            field(
                "username",
                "Username or email",
                VaultFieldKind::Email,
                false,
                false,
            ),
            field("password", "Password", VaultFieldKind::Password, true, true),
            field(
                "totp",
                "2FA / TOTP setup key",
                VaultFieldKind::Totp,
                false,
                true,
            ),
        ],
        VaultCategory::Payments => vec![
            field(
                "cardholder",
                "Name on card",
                VaultFieldKind::Text,
                true,
                false,
            ),
            field(
                "card_number",
                "Card number",
                VaultFieldKind::CardNumber,
                true,
                true,
            ),
            field("expiry", "Expiry", VaultFieldKind::Expiry, true, true),
            field("cvc", "CVC", VaultFieldKind::Cvc, true, true),
            field(
                "billing_address",
                "Billing address",
                VaultFieldKind::Address,
                false,
                false,
            ),
        ],
        VaultCategory::Documents => vec![
            field(
                "document",
                "Document file",
                VaultFieldKind::Document,
                true,
                true,
            ),
            field(
                "document_number",
                "ID number",
                VaultFieldKind::TaxId,
                false,
                true,
            ),
        ],
    }
}

fn infer_field_kind(category: VaultCategory, key: &str) -> VaultFieldKind {
    let lower = key.to_lowercase();
    let tokens: Vec<&str> = lower.split(['_', '-']).filter(|t| !t.is_empty()).collect();
    let has = |needle: &str| tokens.contains(&needle);

    if has("passport")
        || has("pan")
        || has("ssn")
        || has("tax")
        || has("vat")
        || has("gst")
        || has("gstin")
        || has("udyam")
        || has("tin")
        || has("ein")
        || lower == "document_number"
        || lower == "id_number"
        || lower.contains("tax_id")
        || lower.contains("registration_number")
    {
        VaultFieldKind::TaxId
    } else if has("password") || has("passcode") || has("passphrase") || has("pwd") || has("pass") {
        VaultFieldKind::Password
    } else if has("totp") || has("otp") || has("2fa") || has("mfa") {
        VaultFieldKind::Totp
    } else if has("cvc") || has("cvv") {
        VaultFieldKind::Cvc
    } else if lower == "card"
        || lower.contains("card_number")
        || lower.contains("card_num")
        || (has("card") && (has("number") || has("num") || has("no") || has("pan")))
    {
        VaultFieldKind::CardNumber
    } else if has("exp") || has("expiry") || has("expiration") {
        VaultFieldKind::Expiry
    } else if has("email") {
        VaultFieldKind::Email
    } else if has("phone") || has("mobile") {
        VaultFieldKind::Phone
    } else if has("address") || has("street") {
        VaultFieldKind::Address
    } else if has("routing")
        || has("iban")
        || has("ifsc")
        || lower == "account"
        || (has("account") && (has("number") || has("num") || has("no") || has("id")))
    {
        VaultFieldKind::AccountNumber
    } else if (has("key") && !has("public") && !has("pub"))
        || has("token")
        || has("secret")
        || has("bearer")
        || has("credential")
        || (has("pin") && !has("postal") && !has("zip") && !has("area") && !has("code"))
        || has("recovery")
        || has("seed")
        || has("mnemonic")
        || has("private")
    {
        VaultFieldKind::Secret
    } else if has("url") || has("uri") || has("website") || has("endpoint") {
        VaultFieldKind::Url
    } else if category == VaultCategory::Documents
        && matches!(lower.as_str(), "document" | "file" | "attachment")
    {
        VaultFieldKind::Document
    } else {
        VaultFieldKind::Text
    }
}

fn humanize_key(key: &str) -> String {
    let mut words = Vec::new();
    for part in key.split(['_', '-']).filter(|p| !p.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            let mut word = String::new();
            word.extend(first.to_uppercase());
            word.push_str(chars.as_str());
            words.push(word);
        }
    }
    if words.is_empty() {
        key.to_owned()
    } else {
        words.join(" ")
    }
}

#[cfg(test)]
mod kind_tests {
    use super::*;

    #[test]
    fn non_secret_keys_are_not_inferred_as_inherently_sensitive() {
        for key in ["account_name", "card_brand", "public_key", "postal_pin"] {
            let kind = infer_field_kind(VaultCategory::Details, key);
            assert!(
                !kind.is_inherently_sensitive(),
                "{key} was inferred as sensitive kind {kind:?}"
            );
        }
        assert!(infer_field_kind(VaultCategory::Payments, "card_number").is_inherently_sensitive());
        assert!(infer_field_kind(VaultCategory::Secrets, "api_key").is_inherently_sensitive());
        assert!(
            infer_field_kind(VaultCategory::Details, "account_number").is_inherently_sensitive()
        );
        assert!(infer_field_kind(VaultCategory::Payments, "card_pin").is_inherently_sensitive());
    }
}
