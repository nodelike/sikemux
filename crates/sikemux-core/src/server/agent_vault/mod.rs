//! Sikemux Agentic Vault: end-to-end encrypted storage for Details, Secrets (native + 1Password
//! `op://` references), Payments, and encrypted Documents, with zero-exposure host blind-fill,
//! explicit approval gates, first-entry card requests, and audit logging.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use sikemux_calls::vault::{
    VaultApprovalAnswerParams, VaultApprovalsParams, VaultAuditEntry, VaultAuditLogParams,
    VaultAuditStatus, VaultDeleteParams, VaultEntryDetail, VaultEntrySummary, VaultGetParams,
    VaultListParams, VaultLoginMatchParams, VaultLoginMatchResult, VaultLoginUpdateParams,
    VaultNeverSetParams, VaultPendingApproval, VaultPendingRequest, VaultRequestCancelParams,
    VaultRequestSubmitParams, VaultRequestsParams, VaultResolveBrowserParams, VaultResolvedBrowser,
    VaultStageDocumentParams, VaultStagedDocument, VaultUpsertParams,
};
use sikemux_process::sync::Locked;

use crate::server::access::Peer;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::part::Part;
use crate::server::parts::Parts;
use crate::server::{Core, CoreError, CoreResult};

pub(crate) mod crypto;
mod flow;
pub mod personal;
mod psl;
mod store;
#[cfg(test)]
mod tests;
mod tools;

pub(crate) use tools::{
    record_read_taint, tool_fill, tool_fill_local, tool_list, tool_list_dispatch, tool_read,
    tool_read_local, tool_request, tool_request_local,
};

#[derive(Default)]
pub(crate) struct FlowState {
    pub(crate) requests: BTreeMap<String, flow::OpenRequest>,
    pub(crate) approvals: BTreeMap<String, flow::OpenApproval>,
    pub(crate) payment_leases: Vec<flow::PaymentLease>,
}

pub(crate) struct AgentVault {
    pub(crate) store: Mutex<store::VaultStore>,
    pub(crate) flows: Mutex<FlowState>,
    /// Something the person's own vault on the account depends on changed.
    pub(crate) personal_wake: tokio::sync::Notify,
    /// One round with the account at a time.
    personal_turn: tokio::sync::Mutex<()>,
}

impl AgentVault {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            store: Mutex::new(store::VaultStore::new(data_dir, None)),
            flows: Mutex::new(FlowState::default()),
            personal_wake: tokio::sync::Notify::new(),
            personal_turn: tokio::sync::Mutex::new(()),
        }
    }

    #[cfg(test)]
    pub(crate) fn use_test_key(&self, data_dir: Option<&Path>) {
        let key = crypto::random_key().expect("random vault test key");
        *self.store.locked() = store::VaultStore::new(data_dir, Some(key));
    }

    pub(crate) fn has_open_for(&self, agent_id: &str) -> bool {
        let flows = self.flows.locked();
        flows
            .requests
            .values()
            .any(|open| open.view.agent_id == agent_id)
            || flows
                .approvals
                .values()
                .any(|open| open.view.agent_id == agent_id)
    }

    pub(crate) fn waiting_for(&self, agent_id: &str) -> Option<(String, String, u64, usize)> {
        let flows = self.flows.locked();
        let reqs = flows
            .requests
            .values()
            .filter(|open| open.view.agent_id == agent_id)
            .map(|open| {
                (
                    open.view.id.clone(),
                    format!("Vault: {}", open.view.title),
                    open.view.created_at,
                )
            });
        let apps = flows
            .approvals
            .values()
            .filter(|open| open.view.agent_id == agent_id)
            .map(|open| {
                (
                    open.view.id.clone(),
                    format!("Approve Vault: {}", open.view.entry_title),
                    open.view.created_at,
                )
            });
        let all: Vec<(String, String, u64)> = reqs.chain(apps).collect();
        let count = all.len();
        let (id, label, since) = all.into_iter().min_by_key(|(_, _, at)| *at)?;
        Some((id, label, since, count))
    }

    pub(crate) fn has_open_in_project(&self, project: &str) -> bool {
        let flows = self.flows.locked();
        flows
            .requests
            .values()
            .any(|open| open.view.project == project)
    }

    pub(crate) fn redaction_tokens(&self) -> Vec<String> {
        self.store.locked().local_redaction_tokens()
    }

    pub(crate) fn sensitive_secret_tokens(&self) -> Vec<String> {
        self.store.locked().sensitive_secret_tokens()
    }

    pub(crate) fn saved_navigation_domains(
        &self,
        org_shed: bool,
        allowed_org_id: Option<&str>,
    ) -> Vec<String> {
        self.store
            .locked()
            .saved_navigation_domains(org_shed, allowed_org_id)
    }

    pub(crate) fn all_waiting(&self) -> Vec<(String, String, String, Option<String>, u64)> {
        let flows = self.flows.locked();
        let reqs = flows.requests.values().map(|open| {
            (
                format!("vault-req:{}", open.view.id),
                open.view.agent_id.clone(),
                format!("Save {} to Vault", open.view.title),
                open.view.reason.clone(),
                open.view.created_at,
            )
        });
        let apps = flows.approvals.values().map(|open| {
            (
                format!("vault-app:{}", open.view.id),
                open.view.agent_id.clone(),
                format!("Approve Vault fill: {}", open.view.entry_title),
                Some(open.view.reason.clone()),
                open.view.created_at,
            )
        });
        reqs.chain(apps).collect()
    }
}

impl Part for AgentVault {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        if core.host_mode().is_org_shed() {
            return Vec::new();
        }
        vec![tokio::spawn(personal::run(core.clone()))]
    }
}

pub(crate) fn list(core: &Core, params: VaultListParams) -> CoreResult<Vec<VaultEntrySummary>> {
    core.agent_vault()
        .store
        .locked()
        .list(&params)
        .map_err(CoreError::from)
}

pub(crate) async fn get(core: &Arc<Core>, params: VaultGetParams) -> CoreResult<VaultEntryDetail> {
    let mut detail = core
        .agent_vault()
        .store
        .locked()
        .get(&params.id, params.reveal)
        .map_err(CoreError::from)?;
    if matches!(
        detail.summary.scope,
        sikemux_calls::vault::VaultScope::Personal
    ) {
        core.host_mode()
            .forbid_personal_scope("vault")
            .map_err(CoreError::from)?;
    }
    if params.reveal {
        if params.resolve_external {
            for field in &mut detail.fields {
                if field.value.is_none() {
                    if let Some(op_ref) = field.op_ref.clone() {
                        let resolved = tokio::task::spawn_blocking(move || {
                            sikemux_keychain::reference::resolve(&op_ref)
                        })
                        .await
                        .map_err(|error| CoreError::from(error.to_string()))?
                        .map_err(CoreError::from)?;
                        field.value = Some(resolved);
                    }
                }
            }
        }
        core.agent_vault().store.locked().record_audit(
            &detail.summary.id,
            &detail.summary.title,
            detail.summary.category,
            detail.fields.iter().map(|f| f.key.clone()).collect(),
            "person",
            None,
            "vault.get",
            detail.summary.delivery_mode,
            VaultAuditStatus::Revealed,
        );
    }
    Ok(detail)
}

pub(crate) fn upsert(core: &Core, params: VaultUpsertParams) -> CoreResult<VaultEntrySummary> {
    if matches!(params.scope, sikemux_calls::vault::VaultScope::Personal) {
        core.host_mode()
            .forbid_personal_scope("vault")
            .map_err(CoreError::from)?;
    }
    let summary = core
        .agent_vault()
        .store
        .locked()
        .upsert(params, "person")
        .map_err(CoreError::from)?;
    core.agent_vault().personal_wake.notify_one();
    core.changed(What::Read(Topic::Vault));
    Ok(summary)
}

pub(crate) fn delete(core: &Core, params: VaultDeleteParams) -> CoreResult<()> {
    if core.host_mode().is_org_shed() {
        if let Ok(detail) = core.agent_vault().store.locked().get(&params.id, false) {
            if matches!(
                detail.summary.scope,
                sikemux_calls::vault::VaultScope::Personal
            ) {
                core.host_mode()
                    .forbid_personal_scope("vault")
                    .map_err(CoreError::from)?;
            }
        }
    }
    core.agent_vault()
        .store
        .locked()
        .delete(&params.id, "person")
        .map_err(CoreError::from)?;
    core.agent_vault().personal_wake.notify_one();
    core.changed(What::Read(Topic::Vault));
    Ok(())
}

pub(crate) fn audit_log(
    core: &Core,
    params: VaultAuditLogParams,
) -> CoreResult<Vec<VaultAuditEntry>> {
    core.agent_vault()
        .store
        .locked()
        .audit_log(&params)
        .map_err(CoreError::from)
}

pub(crate) fn requests(core: &Core, params: VaultRequestsParams) -> Vec<VaultPendingRequest> {
    flow::list_requests(core, params)
}

pub(crate) async fn submit_request(
    core: &Arc<Core>,
    params: VaultRequestSubmitParams,
) -> CoreResult<VaultEntrySummary> {
    flow::submit_request(core, params).await
}

pub(crate) async fn cancel_request(
    core: &Arc<Core>,
    params: VaultRequestCancelParams,
) -> CoreResult<()> {
    flow::cancel_request(core, params).await
}

pub(crate) fn approvals(core: &Core, params: VaultApprovalsParams) -> Vec<VaultPendingApproval> {
    flow::list_approvals(core, params)
}

pub(crate) async fn answer_approval(
    core: &Arc<Core>,
    peer: &Peer,
    params: VaultApprovalAnswerParams,
) -> CoreResult<()> {
    flow::answer_approval(core, peer, params).await
}

pub(crate) async fn resolve_for_browser(
    core: &Arc<Core>,
    params: VaultResolveBrowserParams,
) -> CoreResult<VaultResolvedBrowser> {
    flow::resolve_for_browser(core, params).await
}

pub(crate) async fn stage_document(
    core: &Arc<Core>,
    params: VaultStageDocumentParams,
) -> CoreResult<VaultStagedDocument> {
    if core.host_mode().is_org_shed() {
        if let Ok(detail) = core.agent_vault().store.locked().get(&params.id, false) {
            if matches!(
                detail.summary.scope,
                sikemux_calls::vault::VaultScope::Personal
            ) {
                core.host_mode()
                    .forbid_personal_scope("vault")
                    .map_err(CoreError::from)?;
            }
        }
    } else {
        personal::fetch_doc(core, &params.id).await?;
    }
    let (path, filename) = core
        .agent_vault()
        .store
        .locked()
        .stage_document_file(&params.id)
        .map_err(CoreError::from)?;
    Ok(VaultStagedDocument {
        path: path.to_string_lossy().into_owned(),
        filename,
    })
}

pub(crate) fn login_match(
    core: &Core,
    params: VaultLoginMatchParams,
) -> CoreResult<VaultLoginMatchResult> {
    let exclude_personal = core.host_mode().is_org_shed();
    core.agent_vault()
        .store
        .locked()
        .login_match(&params, exclude_personal)
        .map_err(CoreError::from)
}

pub(crate) fn login_update(
    core: &Core,
    params: VaultLoginUpdateParams,
) -> CoreResult<VaultEntrySummary> {
    if core.host_mode().is_org_shed() {
        if let Ok(detail) = core.agent_vault().store.locked().get(&params.id, false) {
            if matches!(
                detail.summary.scope,
                sikemux_calls::vault::VaultScope::Personal
            ) {
                core.host_mode()
                    .forbid_personal_scope("vault")
                    .map_err(CoreError::from)?;
            }
        }
    }
    let summary = core
        .agent_vault()
        .store
        .locked()
        .login_update(&params, "person")
        .map_err(CoreError::from)?;
    core.agent_vault().personal_wake.notify_one();
    core.changed(What::Read(Topic::Vault));
    Ok(summary)
}

pub(crate) fn never_list(core: &Core) -> CoreResult<Vec<String>> {
    core.agent_vault()
        .store
        .locked()
        .never_list()
        .map_err(CoreError::from)
}

pub(crate) fn never_set(core: &Core, params: VaultNeverSetParams) -> CoreResult<Vec<String>> {
    let list = core
        .agent_vault()
        .store
        .locked()
        .never_set(&params.site, params.never)
        .map_err(CoreError::from)?;
    core.changed(What::Read(Topic::Vault));
    Ok(list)
}
