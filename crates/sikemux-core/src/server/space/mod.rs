pub(crate) mod blobs;
pub(crate) mod leases;
pub(crate) mod summary_egress;
pub(crate) mod taint;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;

use crate::cli::protocol::HarnessRequest;
use crate::server::connection::blocking;
use crate::server::mods::data::{self, Change, Write};
use crate::server::names::at_name_now;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::shares;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use self::blobs::{BlobPool, MAX_INLINE_BYTES};
use self::leases::LeaseStore;
use self::summary_egress::SummaryEgressRegistry;
use self::taint::{TaintRegistry, WriteTarget};

pub(crate) const PERSONAL_NAMESPACE: &str = "space-personal";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Personal,
    Space {
        space_id: String,
    },
    Project {
        repo_key: String,
    },
    Org {
        org_id: String,
        repo_key: Option<String>,
    },
}

impl Scope {
    pub(crate) fn namespace(&self) -> String {
        match self {
            Self::Personal => PERSONAL_NAMESPACE.to_owned(),
            Self::Space { space_id } => format!("space-s-{}", short_hash(space_id, 16)),
            Self::Project { repo_key } => format!("space-p-{}", short_hash(repo_key, 16)),
            Self::Org {
                org_id,
                repo_key: None,
            } => format!("space-o-{}", short_hash(org_id, 16)),
            Self::Org {
                org_id,
                repo_key: Some(repo_key),
            } => format!(
                "space-op-{}-{}",
                short_hash(org_id, 12),
                short_hash(repo_key, 12)
            ),
        }
    }

    pub(crate) fn is_shared(&self) -> bool {
        matches!(self, Self::Org { .. })
    }

    pub(crate) fn uses_personal_sync(&self) -> bool {
        !matches!(self, Self::Org { .. })
    }

    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Space { .. } => "space",
            Self::Project { .. } => "project",
            Self::Org { .. } => "org",
        }
    }
}

pub(crate) struct SharedSpace {
    blobs: BlobPool,
    leases: LeaseStore,
    taint: TaintRegistry,
    summary_egress: SummaryEgressRegistry,
}

impl SharedSpace {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            blobs: BlobPool::new(data_dir),
            leases: LeaseStore::new(data_dir),
            taint: TaintRegistry::default(),
            summary_egress: SummaryEgressRegistry::new(data_dir),
        }
    }

    pub(crate) fn blobs(&self) -> &BlobPool {
        &self.blobs
    }

    pub(crate) fn leases(&self) -> &LeaseStore {
        &self.leases
    }

    pub(crate) fn taint(&self) -> &TaintRegistry {
        &self.taint
    }

    pub(crate) fn summary_egress(&self) -> &SummaryEgressRegistry {
        &self.summary_egress
    }
}

impl super::part::Part for SharedSpace {
    fn flush(&self) {
        self.summary_egress.flush();
    }
}

pub(crate) fn is_space_namespace(id: &str) -> bool {
    id.starts_with("space-")
}

pub(crate) fn is_org_space_namespace(id: &str) -> bool {
    id.starts_with("space-o-") || id.starts_with("space-op-")
}

pub(crate) fn repo_key_for_project(core: &Core, project: &str) -> String {
    let resolved = core.workspaces().project_of(Path::new(project));
    let folder = if resolved.is_empty() {
        project.to_owned()
    } else {
        resolved
    };
    if let Some(link) = shares::project_org_link(core, &folder) {
        if let Some(canonical) = shares::canonical_org_id_typed(core, &link.org_id) {
            let server_id = canonical.server_id();
            if server_id.is_cloud() {
                return shares::org_project_key_for_canonical(&canonical, &link.org_project_id);
            }
            let normalized_org = canonical.raw_org_id().normalized_for_server_key(&server_id);
            return shares::key(&format!(
                "orgproj:{}:{}:{}",
                server_id.as_str(),
                normalized_org,
                link.org_project_id.trim()
            ));
        }
        let canonical = shares::canonical_org_id(core, &link.org_id);
        return shares::org_project_key_str(&canonical, &link.org_project_id);
    }
    let known_identity = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|known| known.path.to_string_lossy() == folder)
        .and_then(|known| known.identity);
    if let Some(id) = known_identity
        .as_deref()
        .filter(|id| sikemux_view::workspace::is_org_project_identity(id))
    {
        return shares::key(id);
    }
    let remote = crate::git::is_git_repo(Path::new(&folder))
        .then(|| crate::git::remote::project_identity(&folder))
        .flatten()
        .or(known_identity);
    shares::key(remote.as_deref().unwrap_or(&folder))
}

fn caller_space_and_org(core: &Core, request: &HarnessRequest) -> (Option<String>, Option<String>) {
    let project = crate::server::caller::project_of(core, request);
    let space = core.workspaces().space_of_path(Path::new(&project));
    let space_id = space.as_ref().map(|s| s.id.clone());
    let org_id = shares::boundary_org_id(core, &project);
    (space_id, org_id)
}

fn is_org_shared(core: &Core, request: &HarnessRequest, scope: &Scope) -> bool {
    match scope {
        Scope::Personal => false,
        Scope::Org { .. } => true,
        Scope::Space { space_id } => core
            .workspaces()
            .space_info(space_id)
            .and_then(|space| space.org_id)
            .is_some(),
        Scope::Project { .. } => caller_space_and_org(core, request).1.is_some(),
    }
}

fn check_boundary_for_scope(
    core: &Core,
    request: &HarnessRequest,
    caller_id: Option<&str>,
    scope: &Scope,
) -> Result<(), String> {
    let (caller_space, caller_org) = caller_space_and_org(core, request);
    match scope {
        Scope::Personal => core.space().taint().check_space_boundary_write(
            caller_id,
            caller_space.as_deref(),
            caller_org.as_deref(),
            WriteTarget::Personal,
        ),
        Scope::Space { space_id } => {
            let target_org = core
                .workspaces()
                .space_info(space_id)
                .and_then(|space| space.org_id);
            core.space().taint().check_space_boundary_write(
                caller_id,
                caller_space.as_deref(),
                caller_org.as_deref(),
                WriteTarget::Space {
                    space_id,
                    org_id: target_org.as_deref(),
                },
            )
        }
        Scope::Project { .. } => {
            let project = crate::server::caller::project_of(core, request);
            let target_org = shares::boundary_org_id(core, &project).or_else(|| caller_org.clone());
            core.space().taint().check_space_boundary_write(
                caller_id,
                caller_space.as_deref(),
                caller_org.as_deref(),
                WriteTarget::Project {
                    org_id: target_org.as_deref(),
                },
            )
        }
        Scope::Org { org_id, .. } => core.space().taint().check_space_boundary_write(
            caller_id,
            caller_space.as_deref(),
            caller_org.as_deref(),
            WriteTarget::Org { org_id },
        ),
    }
}

fn mark_scope_read(core: &Core, caller_id: Option<&str>, scope: &Scope, detail: &str) {
    let Some(agent_id) = caller_id else {
        return;
    };
    match scope {
        Scope::Personal => core.space().taint().mark_private(agent_id, detail),
        Scope::Space { space_id } => {
            let org_id = core
                .workspaces()
                .space_info(space_id)
                .and_then(|space| space.org_id);
            core.space()
                .taint()
                .mark_space(agent_id, space_id, org_id.as_deref());
        }
        Scope::Org { org_id, .. } => core.space().taint().mark_org(agent_id, org_id),
        Scope::Project { .. } => {}
    }
}

fn short_hash(value: &str, hex_len: usize) -> String {
    let digest = hex::encode(Sha256::digest(value.as_bytes()));
    digest.get(..hex_len).unwrap_or(&digest).to_owned()
}

fn parse_scope(core: &Core, request: &HarnessRequest, is_write: bool) -> Result<Scope, String> {
    let raw = request
        .params
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("project")
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "personal" => {
            core.host_mode().forbid_personal_scope("space")?;
            Ok(Scope::Personal)
        }
        "space" => {
            let project = crate::server::caller::project_of(core, request);
            let caller_space = core.workspaces().space_of_path(Path::new(&project));
            let wanted =
                opt_str(&request.params, "spaceId").or_else(|| opt_str(&request.params, "space"));
            let target = match wanted {
                None => caller_space.clone().ok_or_else(|| {
                    "space scope requires this project to belong to a Space (or pass spaceId)"
                        .to_owned()
                })?,
                Some(raw_space) => {
                    let spaces = core.workspaces().spaces();
                    spaces
                        .into_iter()
                        .find(|space| {
                            space.id == raw_space || space.name.eq_ignore_ascii_case(raw_space)
                        })
                        .ok_or_else(|| format!("unknown space '{raw_space}'"))?
                }
            };
            let is_own = caller_space
                .as_ref()
                .is_some_and(|space| space.id == target.id);
            if !is_own {
                if is_write {
                    return Err(
                        "Cross-space write refused: read-only space overlap never permits writing into another space."
                            .into(),
                    );
                }
                let allowed = caller_space
                    .as_ref()
                    .is_some_and(|caller| caller.overlap_spaces.contains(&target.id))
                    && target.org_id.is_none();
                if !allowed {
                    return Err(format!(
                        "Access to space '{}' is blocked: opt-in read-only overlap must be enabled for this non-org space.",
                        target.name
                    ));
                }
            }
            Ok(Scope::Space {
                space_id: target.id,
            })
        }
        "project" => {
            let project = crate::server::caller::project_of(core, request);
            if project.is_empty() {
                return Err("project scope requires an active project".into());
            }
            Ok(Scope::Project {
                repo_key: repo_key_for_project(core, &project),
            })
        }
        "org" => {
            let org_id = request
                .params
                .get("orgId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .or_else(|| caller_space_and_org(core, request).1)
                .ok_or_else(|| {
                    "org scope requires orgId (this project is not shared with an org)".to_owned()
                })?;
            let repo_key = if request
                .params
                .get("projectScoped")
                .and_then(Value::as_bool)
                .unwrap_or(true)
            {
                let project = crate::server::caller::project_of(core, request);
                (!project.is_empty()).then(|| repo_key_for_project(core, &project))
            } else {
                None
            };
            Ok(Scope::Org { org_id, repo_key })
        }
        other => Err(format!(
            "unknown scope '{other}'; use personal, space, project, or org"
        )),
    }
}

fn str_param<'a>(params: &'a Value, key: &str) -> Result<&'a str, String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{key} is required"))
}

fn opt_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub(crate) async fn tool(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let action = str_param(&request.params, "action")?.to_ascii_lowercase();
    let caller_id = request
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let holder = caller_id.clone().unwrap_or_else(|| "person".to_owned());

    let caller_id = &caller_id;
    let holder = &holder;
    let fut: std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + Send + '_>> = match action.as_str() {
        "read" => Box::pin(async move {
            let scope = parse_scope(core, request, false)?;
            let ns = scope.namespace();
            let collection = str_param(&request.params, "collection")?.to_owned();
            let id = str_param(&request.params, "id")?.to_owned();
            if !data::is_name(&collection) || !data::is_name(&id) {
                return Err(
                    "collection and id must be 1 to 64 letters, digits, dashes, underscores, or dots"
                        .into(),
                );
            }
            let worker = core.clone();
            let collection_key = collection.clone();
            let id_key = id.clone();
            let found = blocking(move || {
                worker
                    .mods()
                    .data()
                    .one(&ns, &collection_key, &id_key, &|who| {
                        (who != "person").then(|| at_name_now(&worker, who))
                    })
            })
            .await
            .map_err(|error| error.to_string())?;
            if found.is_some() {
                mark_scope_read(
                    core,
                    caller_id.as_deref(),
                    &scope,
                    &format!("space:{}/{collection}/{id}", scope.label()),
                );
            }
            Ok(match found {
                Some(entry) => json!({
                    "scope": scope.label(),
                    "namespace": scope.namespace(),
                    "collection": collection,
                    "id": entry.id,
                    "value": entry.doc,
                    "by": entry.by,
                    "name": entry.name,
                    "at": entry.at,
                }),
                None => json!({
                    "scope": scope.label(),
                    "namespace": scope.namespace(),
                    "collection": collection,
                    "id": id,
                    "value": Value::Null,
                }),
            })
        }),
        "list" => Box::pin(async move {
            let scope = parse_scope(core, request, false)?;
            let ns = scope.namespace();
            let collection = opt_str(&request.params, "collection").map(str::to_owned);
            let after = opt_str(&request.params, "after").map(str::to_owned);
            let limit = request
                .params
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).clamp(1, 500));
            let worker = core.clone();
            if let Some(collection) = collection {
                if !data::is_name(&collection) {
                    return Err("invalid collection name".into());
                }
                let collection_for_taint = collection.clone();
                let docs = blocking(move || {
                    worker.mods().data().list(
                        &ns,
                        &collection,
                        after.as_deref(),
                        limit,
                        &|who| (who != "person").then(|| at_name_now(&worker, who)),
                    )
                })
                .await
                .map_err(|error| error.to_string())?;
                if !docs.is_empty() {
                    mark_scope_read(
                        core,
                        caller_id.as_deref(),
                        &scope,
                        &format!("space:{}/{collection_for_taint}", scope.label()),
                    );
                }
                let items: Vec<Value> = docs
                    .into_iter()
                    .map(|entry| {
                        json!({
                            "id": entry.id,
                            "value": entry.doc,
                            "by": entry.by,
                            "name": entry.name,
                            "at": entry.at,
                        })
                    })
                    .collect();
                Ok(json!({
                    "scope": scope.label(),
                    "namespace": scope.namespace(),
                    "items": items,
                }))
            } else {
                let ns_for_counts = ns.clone();
                let counts = blocking(move || worker.mods().data().counts(&ns_for_counts))
                    .await
                    .map_err(|error| error.to_string())?;
                let leases = core.space().leases().active(&ns);
                Ok(json!({
                    "scope": scope.label(),
                    "namespace": ns,
                    "collections": counts,
                    "activeLeases": leases,
                }))
            }
        }),
        "write" => Box::pin(async move {
            let scope = parse_scope(core, request, true)?;
            check_boundary_for_scope(core, request, caller_id.as_deref(), &scope)?;
            let ns = scope.namespace();
            let collection = str_param(&request.params, "collection")?.to_owned();
            let id = str_param(&request.params, "id")?.to_owned();
            if !data::is_name(&collection) || !data::is_name(&id) {
                return Err(
                    "collection and id must be 1 to 64 letters, digits, dashes, underscores, or dots"
                        .into(),
                );
            }
            let raw_value = request
                .params
                .get("value")
                .ok_or_else(|| "value object is required".to_owned())?;
            let fields: Map<String, Value> = raw_value
                .as_object()
                .cloned()
                .ok_or_else(|| "value must be a JSON object".to_owned())?;
            let patch = request
                .params
                .get("patch")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            if let Some(token) = request.params.get("leaseToken").and_then(Value::as_u64) {
                let resource = format!("{collection}/{id}");
                core.space()
                    .leases()
                    .verify_fencing(&ns, &resource, holder, token)?;
            }

            let host = data::host_key(core).map_err(|error| error.to_string())?;
            let check_payload = !matches!(scope, Scope::Personal);
            let target_org_shared = scope.is_shared() || is_org_shared(core, request, &scope);
            let scope_label = scope.label();
            let serialized_for_check = check_payload
                .then(|| serde_json::to_string(&fields).unwrap_or_default());
            if let Some(serialized) = serialized_for_check.as_deref() {
                let caller_tainted = target_org_shared
                    && caller_id
                        .as_deref()
                        .is_some_and(|agent| core.space().taint().state(agent).read_private);
                if !caller_tainted {
                    resolve_linked_pages(
                        core,
                        serialized,
                        Some((ns.clone(), collection.clone(), id.clone())),
                    )
                    .await;
                }
            }
            let caller_clone = caller_id.clone();
            let worker = core.clone();
            let ns_clone = ns.clone();
            let by = holder.clone();
            let collection_for_write = collection.clone();
            let id_for_write = id.clone();
            let result = blocking(move || {
                if let Some(serialized) = serialized_for_check {
                    let existing_serialized = worker
                        .mods()
                        .data()
                        .one(&ns_clone, &collection_for_write, &id_for_write, &|_| None)?
                        .and_then(|entry| serde_json::to_string(&entry.doc).ok());
                    let taint_agent = caller_clone.as_deref().filter(|_| target_org_shared);
                    worker
                        .space()
                        .taint()
                        .check_shared_promotion(
                            taint_agent,
                            &serialized,
                            &serialized,
                            existing_serialized.as_deref(),
                            scope_label,
                            |candidate| known_local_page(&worker, candidate),
                        )
                        .map_err(crate::server::CoreError::from)?;
                }
                let change = if patch {
                    Change::Patch(fields)
                } else {
                    Change::Set(fields)
                };
                let write = Write {
                    collection: collection_for_write,
                    id: id_for_write,
                    change,
                };
                worker
                    .mods()
                    .data()
                    .write(&ns_clone, vec![write], &BTreeMap::new(), (&host, &by))
            })
            .await
            .map_err(|error| error.to_string())?;
            if scope.uses_personal_sync() {
                core.mods().personal_changed();
            }
            Ok(json!({
                "ok": true,
                "scope": scope.label(),
                "namespace": ns,
                "collection": collection,
                "id": id,
                "value": result.into_iter().next().flatten().unwrap_or(Value::Null),
            }))
        }),
        "delete" => Box::pin(async move {
            let scope = parse_scope(core, request, true)?;
            check_boundary_for_scope(core, request, caller_id.as_deref(), &scope)?;
            let ns = scope.namespace();
            let collection = str_param(&request.params, "collection")?.to_owned();
            let id = str_param(&request.params, "id")?.to_owned();
            if !data::is_name(&collection) || !data::is_name(&id) {
                return Err("invalid collection or id".into());
            }
            let host = data::host_key(core).map_err(|error| error.to_string())?;
            let write = Write {
                collection: collection.clone(),
                id: id.clone(),
                change: Change::Remove,
            };
            let worker = core.clone();
            let ns_clone = ns.clone();
            let by = holder.clone();
            let removed = blocking(move || {
                worker
                    .mods()
                    .data()
                    .write(&ns_clone, vec![write], &BTreeMap::new(), (&host, &by))
            })
            .await
            .map_err(|error| error.to_string())?;
            if scope.uses_personal_sync() {
                core.mods().personal_changed();
            }
            Ok(json!({
                "removed": removed.into_iter().next().flatten().is_some(),
                "scope": scope.label(),
                "namespace": ns,
                "collection": collection,
                "id": id,
            }))
        }),
        "blob_put" => Box::pin(async move {
            let scope = parse_scope(core, request, true)?;
            check_boundary_for_scope(core, request, caller_id.as_deref(), &scope)?;
            let path_param = opt_str(&request.params, "path").map(str::to_owned);
            let content_param = request
                .params
                .get("content")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let name = opt_str(&request.params, "name")
                .unwrap_or("artifact.txt")
                .to_owned();
            let base_dir = Path::new(&request.project).to_path_buf();
            let (bytes, final_name) = match (path_param, content_param) {
                (Some(raw_path), None) => blocking(move || {
                    let candidate = Path::new(&raw_path);
                    let resolved = if candidate.is_absolute() {
                        candidate.to_path_buf()
                    } else {
                        base_dir.join(candidate)
                    };
                    let bytes = std::fs::read(&resolved).map_err(|error| {
                        crate::server::CoreError::from(format!(
                            "could not read {}: {error}",
                            resolved.display()
                        ))
                    })?;
                    let fname = resolved
                        .file_name()
                        .and_then(|part| part.to_str())
                        .unwrap_or(&name)
                        .to_owned();
                    Ok((bytes, fname))
                })
                .await
                .map_err(|error| error.to_string())?,
                (None, Some(content)) => (content.into_bytes(), name),
                _ => return Err("pass either path or content for blob_put".into()),
            };
            let check_payload = !matches!(scope, Scope::Personal);
            let target_org_shared = scope.is_shared() || is_org_shared(core, request, &scope);
            let scope_label = scope.label();
            if check_payload {
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    let caller_tainted = target_org_shared
                        && caller_id
                            .as_deref()
                            .is_some_and(|agent| core.space().taint().state(agent).read_private);
                    if !caller_tainted {
                        resolve_linked_pages(core, text, None).await;
                    }
                }
            }
            let worker = core.clone();
            let caller_clone = caller_id.clone();
            let meta = blocking(move || {
                if check_payload {
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        let taint_agent = caller_clone.as_deref().filter(|_| target_org_shared);
                        worker
                            .space()
                            .taint()
                            .check_shared_promotion(
                                taint_agent,
                                text,
                                text,
                                None,
                                scope_label,
                                |candidate| known_local_page(&worker, candidate),
                            )
                            .map_err(crate::server::CoreError::from)?;
                    }
                }
                worker
                    .space()
                    .blobs()
                    .put_bytes(&bytes, &final_name)
                    .map_err(crate::server::CoreError::from)
            })
            .await
            .map_err(|error| error.to_string())?;
            let sync_project = crate::server::caller::project_of(core, request);
            crate::server::hosts::space_blobs::sync_put(
                core,
                caller_id.as_deref(),
                &sync_project,
                &meta.id,
            )
            .await;
            Ok(serde_json::to_value(meta).unwrap_or_else(|_| json!({})))
        }),
        "blob_get" => Box::pin(async move {
            let id = str_param(&request.params, "id")?.to_owned();
            if !blobs::is_sha256(&id) {
                return Err("blob id must be 64 lowercase hex characters".into());
            }
            let inline = request
                .params
                .get("inline")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let worker = core.clone();
            let id_check = id.clone();
            let has_local = blocking(move || Ok(worker.space().blobs().has(&id_check)))
                .await
                .unwrap_or(false);
            if !has_local {
                let _ =
                    crate::server::hosts::space_blobs::fetch_from_linked_hosts(core, &id).await;
            }
            let worker = core.clone();
            let id_read = id.clone();
            blocking(move || {
                let pool = worker.space().blobs();
                if let Some(path) = pool.local_path(&id_read) {
                    let total = std::fs::metadata(&path)
                        .map_err(|error| {
                            crate::server::CoreError::from(format!(
                                "could not read blob {id_read}: {error}"
                            ))
                        })?
                        .len();
                    let path_str = path.to_string_lossy().into_owned();
                    if !inline || total > MAX_INLINE_BYTES as u64 {
                        return Ok(json!({
                            "bytes": total,
                            "truncated": true,
                            "path": path_str,
                        }));
                    }
                    let bytes = std::fs::read(&path).map_err(|error| {
                        crate::server::CoreError::from(format!(
                            "could not read blob {id_read}: {error}"
                        ))
                    })?;
                    return Ok(blob_inline_json(bytes, Some(path_str)));
                }
                let bytes = pool
                    .get_bytes(&id_read, None)
                    .map_err(crate::server::CoreError::from)?;
                let total = bytes.len();
                if !inline || total > MAX_INLINE_BYTES {
                    return Ok(json!({
                        "bytes": total,
                        "truncated": true,
                    }));
                }
                Ok(blob_inline_json(bytes, None))
            })
            .await
            .map_err(|error| error.to_string())
        }),
        "lease_acquire" => return {
            let scope = parse_scope(core, request, true)?;
            check_boundary_for_scope(core, request, caller_id.as_deref(), &scope)?;
            let resource = str_param(&request.params, "resource")?;
            let ttl_ms = request.params.get("ttlMs").and_then(Value::as_u64);
            let result =
                core.space()
                    .leases()
                    .acquire(&scope.namespace(), resource, holder, ttl_ms)?;
            Ok(serde_json::to_value(result).unwrap_or_else(|_| json!({})))
        },
        "lease_renew" => return {
            let scope = parse_scope(core, request, true)?;
            check_boundary_for_scope(core, request, caller_id.as_deref(), &scope)?;
            let resource = str_param(&request.params, "resource")?;
            let token = request
                .params
                .get("fencingToken")
                .and_then(Value::as_u64)
                .ok_or_else(|| "fencingToken is required".to_owned())?;
            let ttl_ms = request.params.get("ttlMs").and_then(Value::as_u64);
            let lease =
                core.space()
                    .leases()
                    .renew(&scope.namespace(), resource, holder, token, ttl_ms)?;
            Ok(serde_json::to_value(lease).unwrap_or_else(|_| json!({})))
        },
        "lease_release" => return {
            let scope = parse_scope(core, request, true)?;
            check_boundary_for_scope(core, request, caller_id.as_deref(), &scope)?;
            let resource = str_param(&request.params, "resource")?;
            let token = request
                .params
                .get("fencingToken")
                .and_then(Value::as_u64)
                .ok_or_else(|| "fencingToken is required".to_owned())?;
            let released =
                core.space()
                    .leases()
                    .release(&scope.namespace(), resource, holder, token)?;
            Ok(json!({ "released": released }))
        },
        other => return Err(format!(
            "unknown space action '{other}'; use read, write, delete, list, blob_put, blob_get, lease_acquire, lease_renew, or lease_release"
        )),
    };
    fut.await
}

fn blob_inline_json(bytes: Vec<u8>, path: Option<String>) -> Value {
    let total = bytes.len();
    let mut out = Map::new();
    out.insert("bytes".into(), json!(total));
    if let Some(path) = path {
        out.insert("path".into(), json!(path));
    }
    match String::from_utf8(bytes) {
        Ok(text) => {
            out.insert("text".into(), json!(text));
        }
        Err(error) => {
            out.insert(
                "base64".into(),
                json!(base64::engine::general_purpose::STANDARD.encode(error.into_bytes())),
            );
        }
    }
    Value::Object(out)
}

const MAX_REMOTE_PAGE_CHECKS: usize = 8;

fn has_reachable_linked_hosts(core: &Core) -> bool {
    core.config().data_dir.is_some()
        && core
            .servers()
            .all_links()
            .iter()
            .any(|link| core.hosts().reachable(&link.id))
}

async fn resolve_linked_pages(
    core: &Arc<Core>,
    payload: &str,
    existing_lookup: Option<(String, String, String)>,
) {
    if !has_reachable_linked_hosts(core) {
        return;
    }
    if taint::unknown_page_id_candidates(payload, None).is_empty() {
        return;
    }
    let worker = core.clone();
    let payload_owned = payload.to_owned();
    let missing: Vec<String> = blocking(move || {
        let existing_serialized = match existing_lookup {
            Some((ns, collection, id)) => worker
                .mods()
                .data()
                .one(&ns, &collection, &id, &|_| None)
                .ok()
                .flatten()
                .and_then(|entry| serde_json::to_string(&entry.doc).ok()),
            None => None,
        };
        let candidates: Vec<String> =
            taint::unknown_page_id_candidates(&payload_owned, existing_serialized.as_deref())
                .into_iter()
                .filter(|candidate| !known_local_page(&worker, candidate))
                .take(MAX_REMOTE_PAGE_CHECKS)
                .collect();
        Ok(candidates)
    })
    .await
    .unwrap_or_default();
    if missing.is_empty() {
        return;
    }
    let mut fetches = JoinSet::new();
    for id in missing {
        let core = core.clone();
        fetches.spawn(async move {
            crate::server::hosts::pages::fetch_from_linked_hosts(&core, &id).await;
        });
    }
    while fetches.join_next().await.is_some() {}
}

fn known_local_page(core: &Core, id: &str) -> bool {
    if !crate::pages::is_page_id(id) {
        return false;
    }
    if core.harness().page_index.has_page(id) {
        return true;
    }
    core.config().data_dir.as_deref().is_some_and(|dir| {
        let pages = dir.join(crate::pages::FOLDER);
        crate::pages::page_file(&pages, id).is_some() || pages.join(format!("{id}.html")).is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;

    #[test]
    fn scope_is_shared_is_only_true_for_org_targets() {
        assert!(!Scope::Personal.is_shared());
        assert!(!Scope::Space {
            space_id: "personal".into()
        }
        .is_shared());
        assert!(!Scope::Project {
            repo_key: "repo".into()
        }
        .is_shared());
        assert!(Scope::Org {
            org_id: "org-acme".into(),
            repo_key: None
        }
        .is_shared());
    }

    #[tokio::test]
    async fn personal_read_does_not_block_local_non_org_project_space_write_but_blocks_org() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("local-repo");
        std::fs::create_dir_all(&proj).unwrap();
        let proj_str = proj.to_string_lossy().into_owned();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let agent = "agent-local-writer";
        core.space()
            .taint()
            .mark_private(agent, "space:personal/notes/1");

        // Writing a non-secret blob to a local non-org project succeeds even after reading personal notes.
        let local_write = tool(
            &core,
            &HarnessRequest {
                id: "w-local".into(),
                project: proj_str.clone(),
                agent_id: Some(agent.into()),
                method: "space.call".into(),
                params: json!({
                    "action": "blob_put",
                    "scope": "project",
                    "name": "note.txt",
                    "content": "Local architecture note"
                }),
            },
        )
        .await;
        assert!(
            local_write.is_ok(),
            "local project blob_put failed: {local_write:?}"
        );

        // Writing a raw secret payload to a local project is still blocked.
        let secret_write = tool(
            &core,
            &HarnessRequest {
                id: "w-secret".into(),
                project: proj_str.clone(),
                agent_id: Some(agent.into()),
                method: "space.call".into(),
                params: json!({
                    "action": "blob_put",
                    "scope": "project",
                    "name": "leak.txt",
                    "content": "api_key=sk-live-1234567890abcdef123456"
                }),
            },
        )
        .await;
        assert!(secret_write.is_err());

        // Writing to an org-shared target while tainted with personal data remains blocked.
        let org_write = tool(
            &core,
            &HarnessRequest {
                id: "w-org".into(),
                project: proj_str,
                agent_id: Some(agent.into()),
                method: "space.call".into(),
                params: json!({
                    "action": "blob_put",
                    "scope": "org",
                    "orgId": "org-acme",
                    "name": "leak.txt",
                    "content": "Should not leak to org"
                }),
            },
        )
        .await;
        assert!(org_write.is_err());
    }

    #[tokio::test]
    async fn space_write_update_exempts_preexisting_pruned_page_id_and_blocks_new_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("research-repo");
        std::fs::create_dir_all(&proj).unwrap();
        let proj_str = proj.to_string_lossy().into_owned();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        {
            use sikemux_process::sync::Locked;
            core.servers().primary().remote.inner.locked().secret =
                Some(iroh::SecretKey::generate());
        }
        let scope = Scope::Project {
            repo_key: repo_key_for_project(&core, &proj_str),
        };
        let ns = scope.namespace();
        let pruned_page_id = "7ac43cdc1234567890abcdef12345678";
        let host = data::host_key(&core).unwrap();

        // Seed an existing synced Shared Space doc referencing a pruned/non-local page ID.
        let mut initial = Map::new();
        initial.insert(
            "tracks".into(),
            json!([
                {
                    "id": 30,
                    "title": "Existing Track 30",
                    "artifactId": pruned_page_id
                }
            ]),
        );
        core.mods()
            .data()
            .write(
                &ns,
                vec![Write {
                    collection: "research".into(),
                    id: "active-map".into(),
                    change: Change::Set(initial),
                }],
                &BTreeMap::new(),
                (&host, "peer-host"),
            )
            .unwrap();

        // Read-modify-write keeping Track 30 unchanged and adding Track 31 succeeds.
        let update_ok = tool(
            &core,
            &HarnessRequest {
                id: "w-rmw-ok".into(),
                project: proj_str.clone(),
                agent_id: Some("agent-guiyuan".into()),
                method: "space.call".into(),
                params: json!({
                    "action": "write",
                    "scope": "project",
                    "collection": "research",
                    "id": "active-map",
                    "value": {
                        "tracks": [
                            {
                                "id": 30,
                                "title": "Existing Track 30",
                                "artifactId": pruned_page_id
                            },
                            {
                                "id": 31,
                                "title": "New Track 31",
                                "summary": "Updated cleanly"
                            }
                        ]
                    }
                }),
            },
        )
        .await;
        assert!(
            update_ok.is_ok(),
            "read-modify-write with pre-existing pruned page ID should succeed: {update_ok:?}"
        );

        // Patching the document while keeping the pre-existing pruned page ID also succeeds.
        let patch_ok = tool(
            &core,
            &HarnessRequest {
                id: "w-patch-ok".into(),
                project: proj_str.clone(),
                agent_id: Some("agent-guiyuan".into()),
                method: "space.call".into(),
                params: json!({
                    "action": "write",
                    "scope": "project",
                    "collection": "research",
                    "id": "active-map",
                    "patch": true,
                    "value": {
                        "lastRef": pruned_page_id,
                        "updatedBy": "@Guiyuan"
                    }
                }),
            },
        )
        .await;
        assert!(
            patch_ok.is_ok(),
            "patch referencing pre-existing pruned page ID should succeed: {patch_ok:?}"
        );

        // Introducing a brand-new unknown 32-char hex token in the update is still rejected.
        let new_hex_blocked = tool(
            &core,
            &HarnessRequest {
                id: "w-new-hex".into(),
                project: proj_str.clone(),
                agent_id: Some("agent-guiyuan".into()),
                method: "space.call".into(),
                params: json!({
                    "action": "write",
                    "scope": "project",
                    "collection": "research",
                    "id": "active-map",
                    "value": {
                        "tracks": [
                            {
                                "id": 30,
                                "artifactId": pruned_page_id
                            },
                            {
                                "id": 32,
                                "leakedToken": "9f4c12ab83de7650123456789abcdef0"
                            }
                        ]
                    }
                }),
            },
        )
        .await;
        assert!(
            new_hex_blocked
                .as_ref()
                .is_err_and(|err| err.contains("Write-Promotion Gate")),
            "new unknown high-entropy hex token must be blocked: {new_hex_blocked:?}"
        );

        // Introducing a real API key in the update is still strictly rejected.
        let new_api_key_blocked = tool(
            &core,
            &HarnessRequest {
                id: "w-new-secret".into(),
                project: proj_str.clone(),
                agent_id: Some("agent-guiyuan".into()),
                method: "space.call".into(),
                params: json!({
                    "action": "write",
                    "scope": "project",
                    "collection": "research",
                    "id": "active-map",
                    "value": {
                        "tracks": [
                            {
                                "id": 30,
                                "artifactId": pruned_page_id
                            }
                        ],
                        "apiKey": "sk-live-1234567890abcdef123456"
                    }
                }),
            },
        )
        .await;
        assert!(
            new_api_key_blocked
                .as_ref()
                .is_err_and(|err| err.contains("Write-Promotion Gate")),
            "new real secret must be blocked: {new_api_key_blocked:?}"
        );

        // Newly referencing an archived (older) page version recorded in page_index succeeds.
        let archived_v1 = "11112222333344445555666677778888";
        let latest_v2 = "aaaa2222333344445555666677779999";
        core.harness()
            .page_index
            .add(&crate::server::harness::page_index::Shown {
                id: archived_v1.into(),
                title: "Architecture RFC".into(),
                project: proj_str.clone(),
                agent: "agent-guiyuan".into(),
                name: "@Guiyuan".into(),
                ask: None,
            })
            .unwrap();
        core.harness()
            .page_index
            .add(&crate::server::harness::page_index::Shown {
                id: latest_v2.into(),
                title: "Architecture RFC".into(),
                project: proj_str.clone(),
                agent: "agent-guiyuan".into(),
                name: "@Guiyuan".into(),
                ask: None,
            })
            .unwrap();

        let archived_ref_ok = tool(
            &core,
            &HarnessRequest {
                id: "w-archived-page".into(),
                project: proj_str,
                agent_id: Some("agent-guiyuan".into()),
                method: "space.call".into(),
                params: json!({
                    "action": "write",
                    "scope": "project",
                    "collection": "research",
                    "id": "active-map",
                    "value": {
                        "tracks": [
                            {
                                "id": 30,
                                "artifactId": pruned_page_id
                            },
                            {
                                "id": 33,
                                "archivedRef": archived_v1,
                                "latestRef": latest_v2
                            }
                        ]
                    }
                }),
            },
        )
        .await;
        assert!(
            archived_ref_ok.is_ok(),
            "referencing archived + latest page_index versions should succeed: {archived_ref_ok:?}"
        );
    }

    #[tokio::test]
    async fn non_git_org_project_supports_ws_identity_tasks_memory_decide_and_space_scoping() {
        use crate::server::board::{
            self,
            goal::{self, Change, List},
            Adding, By,
        };
        use crate::server::memory;
        use crate::server::workspace::{
            add_project, set_spaces, AddProjectParams, AddProjectParamsExt,
        };
        use sikemux_board::server::board_state::BoardParts;
        use sikemux_calls::workspace::SpacesParams;
        use sikemux_process::sync::Locked;
        use sikemux_view::workspace::{is_workspace_identity, SpaceInfo};

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project_dir = dir.path().join("acme-product-org");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(project_dir.join("brief.md"), "Q3 launch brief").unwrap();
        assert!(!crate::git::is_git_repo(&project_dir));

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-org-acme".into(),
                    name: "Acme Product".into(),
                    icon: "briefcase".into(),
                    org_id: Some("org-acme".into()),
                    chief: None,
                    browser_profile: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        let added = add_project(
            &core,
            AddProjectParams {
                space: Some("space-org-acme".into()),
                ..AddProjectParams::named(project_dir.clone(), "Acme Product".into())
            },
        )
        .await
        .unwrap();
        let ws_id = added
            .identity
            .as_deref()
            .expect("non-git project has ws:<uuid> identity");
        assert!(
            is_workspace_identity(ws_id),
            "expected ws:<uuid> identity, got {ws_id}"
        );
        let folder = added.path.to_string_lossy().into_owned();
        assert_eq!(core.boards().state.locked().key(&folder), ws_id);

        // Tasks (task_add / task_list) work natively on a non-git project keyed by ws:<uuid>.
        let (card_id, _) = board::add_card(
            &core,
            &folder,
            &By::Person,
            Adding {
                title: "Ship Q3 positioning".into(),
                details: "Finalize launch brief".into(),
                ..Adding::default()
            },
            None,
        )
        .unwrap();
        let listed = crate::server::task_list::of_folder(&core, &folder);
        assert_eq!(listed.rows.len(), 1);
        assert_eq!(listed.rows[0].task_id, Some(card_id));

        // Decisions (`decide`) work without git and produce no anchored git sha.
        let decided_note = goal::change(
            &core,
            &folder,
            None,
            List::Decisions,
            Change::New {
                text: "Target design partners before general launch".into(),
                why: Some("Faster feedback loop".into()),
                pinned: false,
                supersedes: None,
            },
            goal::learned(&core, Some("agent-pm")),
        )
        .unwrap();
        assert!(decided_note.contains("Decision #1"));
        let standing = goal::standing(&core, &folder);
        assert_eq!(standing.len(), 1);
        assert!(standing[0].anchored_sha.is_none());

        // Memory (`memory_add` + `memory_list`) works in both project (`ws:<uuid>`) and space scopes.
        let mem_project = memory::tool_add(
            &core,
            &HarnessRequest {
                id: "m1".into(),
                project: folder.clone(),
                agent_id: Some("agent-pm".into()),
                method: "memory.add".into(),
                params: json!({
                    "kind": "knowledge",
                    "scope": "project",
                    "text": "Launch notes live in brief.md",
                    "about": ["brief.md"]
                }),
            },
        )
        .await;
        assert!(
            mem_project.is_ok(),
            "non-git project memory_add failed: {mem_project:?}"
        );
        let mem_space = memory::tool_add(
            &core,
            &HarnessRequest {
                id: "m2".into(),
                project: folder.clone(),
                agent_id: Some("agent-pm".into()),
                method: "memory.add".into(),
                params: json!({
                    "kind": "rule",
                    "scope": "space",
                    "text": "Keep product briefs concise"
                }),
            },
        )
        .await;
        assert!(
            mem_space.is_ok(),
            "non-git space memory_add failed: {mem_space:?}"
        );
        let mem_listed = memory::tool_list(
            &core,
            &HarnessRequest {
                id: "m3".into(),
                project: folder.clone(),
                agent_id: Some("agent-pm".into()),
                method: "memory.list".into(),
                params: json!({}),
            },
        )
        .await
        .unwrap();
        let mem_json = mem_listed.to_string();
        assert!(mem_json.contains("Launch notes live in brief.md"));
        assert!(mem_json.contains("Keep product briefs concise"));

        // Shared Space works in project (`ws:<uuid>`), space, AND org scope (inherited from Space.org_id).
        assert_eq!(repo_key_for_project(&core, &folder), shares::key(ws_id));
        for (req_id, scope) in [("s1", "project"), ("s2", "space"), ("s3", "org")] {
            let parsed = parse_scope(
                &core,
                &HarnessRequest {
                    id: format!("{req_id}-parse"),
                    project: folder.clone(),
                    agent_id: Some("agent-pm".into()),
                    method: "space.call".into(),
                    params: json!({ "scope": scope }),
                },
                true,
            );
            assert!(
                parsed.is_ok(),
                "parse_scope failed for non-git org project in scope {scope}: {parsed:?}"
            );
            if scope == "org" {
                assert_eq!(
                    parsed.unwrap(),
                    Scope::Org {
                        org_id: "org-acme".into(),
                        repo_key: Some(shares::key(ws_id)),
                    }
                );
            }
            let written = tool(
                &core,
                &HarnessRequest {
                    id: req_id.into(),
                    project: folder.clone(),
                    agent_id: Some("agent-pm".into()),
                    method: "space.call".into(),
                    params: json!({
                        "action": "blob_put",
                        "scope": scope,
                        "name": format!("launch-{scope}.txt"),
                        "content": format!("Launch plan for {scope}")
                    }),
                },
            )
            .await;
            assert!(
                written.is_ok(),
                "space blob_put failed for non-git org project in scope {scope}: {written:?}"
            );
            let blob_id = written.unwrap()["id"]
                .as_str()
                .expect("blob id returned")
                .to_owned();
            let read = tool(
                &core,
                &HarnessRequest {
                    id: format!("{req_id}-r"),
                    project: folder.clone(),
                    agent_id: Some("agent-pm".into()),
                    method: "space.call".into(),
                    params: json!({
                        "action": "blob_get",
                        "scope": scope,
                        "id": blob_id
                    }),
                },
            )
            .await
            .unwrap();
            assert_eq!(read["text"], json!(format!("Launch plan for {scope}")));
        }
    }

    #[tokio::test]
    async fn project_scope_namespace_isolates_colliding_ee_servers_and_preserves_cloud() {
        use crate::server::workspace::{self, AddProjectParamsExt};
        use sikemux_accounts::auth_config::AuthConfig;
        use sikemux_accounts::RawOrgId;
        use sikemux_calls::workspace::AddProjectParams;
        use sikemux_remote::server::registry::ServerEntry;
        use sikemux_view::org_catalog::OrgProjectLink;

        let dir = tempfile::tempdir().unwrap();
        let cloud_dir = dir.path().join("cloud-proj");
        let ee_a_dir = dir.path().join("ee-a-proj");
        let ee_b_dir = dir.path().join("ee-b-proj");
        std::fs::create_dir_all(&cloud_dir).unwrap();
        std::fs::create_dir_all(&ee_a_dir).unwrap();
        std::fs::create_dir_all(&ee_b_dir).unwrap();

        let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
        let add_ee = |api: &str, app: &str, name: &str| {
            let cfg: AuthConfig = serde_json::from_value(serde_json::json!({
                "provider": "oidc",
                "apiOrigin": api,
                "appOrigin": app,
                "serverName": name,
                "oidc": {
                    "issuer": "https://login.microsoftonline.com/tenant/v2.0",
                    "authorizeUrl": "https://login.microsoftonline.com/tenant/oauth2/v2.0/authorize",
                    "clientId": "space-client",
                    "scopes": ["openid", "profile", "email"],
                    "providerKind": "microsoft",
                    "label": "Microsoft"
                }
            }))
            .unwrap();
            let entry = ServerEntry::from_origin(api, None, Some(&cfg), false).unwrap();
            core.servers().add_or_update(entry, false).unwrap()
        };
        let ee_a = add_ee(
            "https://api.space-a.example.com",
            "https://app.space-a.example.com",
            "SpaceA",
        );
        let ee_b = add_ee(
            "https://api.space-b.example.com",
            "https://app.space-b.example.com",
            "SpaceB",
        );
        let raw_org = RawOrgId::parse("org_same").unwrap();
        let org_a = ee_a.canonical_org(&raw_org).into_inner();
        let org_b = ee_b.canonical_org(&raw_org).into_inner();

        let p_cloud = workspace::add_project(&core, AddProjectParams::at(cloud_dir))
            .await
            .unwrap();
        let p_a = workspace::add_project(&core, AddProjectParams::at(ee_a_dir))
            .await
            .unwrap();
        let p_b = workspace::add_project(&core, AddProjectParams::at(ee_b_dir))
            .await
            .unwrap();

        let make_link = |org_id: &str| -> OrgProjectLink {
            serde_json::from_value(json!({
                "orgId": org_id,
                "orgProjectId": "op_shared",
                "slug": "shared",
                "role": "lead",
                "canWrite": true,
                "orgSyncState": "active"
            }))
            .unwrap()
        };
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                for (id, org_id) in [
                    (&p_cloud.id, raw_org.as_str()),
                    (&p_a.id, org_a.as_str()),
                    (&p_b.id, org_b.as_str()),
                ] {
                    if let Some(p) = projects.iter_mut().find(|p| &p.id == id) {
                        p.org_project = Some(make_link(org_id));
                    }
                }
                Ok(())
            })
            .unwrap();

        let key_cloud = repo_key_for_project(&core, &p_cloud.path.to_string_lossy());
        let key_a = repo_key_for_project(&core, &p_a.path.to_string_lossy());
        let key_b = repo_key_for_project(&core, &p_b.path.to_string_lossy());

        // Cloud keeps its exact legacy repo_key and Scope::Project namespace.
        assert_eq!(
            key_cloud,
            shares::org_project_key_str(raw_org.as_str(), "op_shared")
        );

        let ns_cloud = Scope::Project {
            repo_key: key_cloud,
        }
        .namespace();
        let ns_a = Scope::Project { repo_key: key_a }.namespace();
        let ns_b = Scope::Project { repo_key: key_b }.namespace();
        assert_ne!(
            ns_a, ns_b,
            "EE Server A and EE Server B must not share a space namespace"
        );
        assert_ne!(
            ns_a, ns_cloud,
            "EE Server A must not collide with Cloud space namespace"
        );
        assert_ne!(
            ns_b, ns_cloud,
            "EE Server B must not collide with Cloud space namespace"
        );
    }
}
