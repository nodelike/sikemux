pub(crate) mod blobs;
pub(crate) mod leases;
pub(crate) mod taint;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::cli::protocol::HarnessRequest;
use crate::server::connection::blocking;
use crate::server::memory::space as memory_space;
use crate::server::mods::data::{self, Change, Write};
use crate::server::names::at_name_now;
use crate::server::parts::Parts;
use crate::server::shares;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use self::blobs::{BlobPool, MAX_INLINE_BYTES};
use self::leases::LeaseStore;
use self::taint::TaintRegistry;

pub(crate) const PERSONAL_NAMESPACE: &str = "space-personal";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Personal,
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
        !matches!(self, Self::Personal)
    }

    pub(crate) fn uses_personal_sync(&self) -> bool {
        !matches!(self, Self::Org { .. })
    }

    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Project { .. } => "project",
            Self::Org { .. } => "org",
        }
    }
}

pub(crate) struct SharedSpace {
    blobs: BlobPool,
    leases: LeaseStore,
    taint: TaintRegistry,
}

impl SharedSpace {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            blobs: BlobPool::new(data_dir),
            leases: LeaseStore::new(data_dir),
            taint: TaintRegistry::default(),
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
}

impl super::part::Part for SharedSpace {}

pub(crate) fn is_space_namespace(id: &str) -> bool {
    id.starts_with("space-")
}

pub(crate) fn is_org_space_namespace(id: &str) -> bool {
    id.starts_with("space-o-") || id.starts_with("space-op-")
}

pub(crate) fn repo_key_for_project(core: &Core, project: &str) -> String {
    let resolved = core.workspaces().project_of(Path::new(project));
    let identity = if resolved.is_empty() {
        project.to_owned()
    } else {
        resolved
    };
    let remote = git_remote_identity(Path::new(&identity));
    shares::key(remote.as_deref().unwrap_or(&identity))
}

fn git_remote_identity(project: &Path) -> Option<String> {
    let git_dir = project.join(".git");
    let config_path = if git_dir.is_dir() {
        git_dir.join("config")
    } else if git_dir.is_file() {
        let text = std::fs::read_to_string(&git_dir).ok()?;
        let raw = text.trim().strip_prefix("gitdir:")?.trim();
        let resolved = Path::new(raw);
        let dir = if resolved.is_absolute() {
            resolved.to_path_buf()
        } else {
            project.join(resolved)
        };
        let commondir = dir.join("commondir");
        if let Ok(common) = std::fs::read_to_string(commondir) {
            let common_path = Path::new(common.trim());
            let base = if common_path.is_absolute() {
                common_path.to_path_buf()
            } else {
                dir.join(common_path)
            };
            base.join("config")
        } else {
            dir.join("config")
        }
    } else {
        return None;
    };
    let text = std::fs::read_to_string(config_path).ok()?;
    let mut in_origin = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_origin = trimmed.eq_ignore_ascii_case("[remote \"origin\"]");
            continue;
        }
        if in_origin {
            if let Some((key, value)) = trimmed.split_once('=') {
                if key.trim().eq_ignore_ascii_case("url") {
                    let url = value.trim();
                    if !url.is_empty() {
                        return Some(url.to_owned());
                    }
                }
            }
        }
    }
    None
}

fn short_hash(value: &str, hex_len: usize) -> String {
    let digest = hex::encode(Sha256::digest(value.as_bytes()));
    digest.get(..hex_len).unwrap_or(&digest).to_owned()
}

fn parse_scope(core: &Core, request: &HarnessRequest) -> Result<Scope, String> {
    let raw = request
        .params
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("project")
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "personal" => Ok(Scope::Personal),
        "project" => {
            let project = core.workspaces().project_of(Path::new(&request.project));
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
                .ok_or_else(|| "org scope requires orgId".to_owned())?
                .to_owned();
            let repo_key = if request
                .params
                .get("projectScoped")
                .and_then(Value::as_bool)
                .unwrap_or(true)
            {
                let project = core.workspaces().project_of(Path::new(&request.project));
                (!project.is_empty()).then(|| repo_key_for_project(core, &project))
            } else {
                None
            };
            Ok(Scope::Org { org_id, repo_key })
        }
        other => Err(format!(
            "unknown scope '{other}'; use personal, project, or org"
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

    match action.as_str() {
        "read" => {
            let scope = parse_scope(core, request)?;
            let ns = scope.namespace();
            let collection = str_param(&request.params, "collection")?.to_owned();
            let id = str_param(&request.params, "id")?.to_owned();
            if !data::is_name(&collection) || !data::is_name(&id) {
                return Err(
                    "collection and id must be 1 to 64 letters, digits, dashes, underscores, or dots"
                        .into(),
                );
            }
            if matches!(scope, Scope::Personal) {
                if let Some(agent_id) = caller_id.as_deref() {
                    core.space()
                        .taint()
                        .mark_private(agent_id, &format!("space:personal/{collection}/{id}"));
                }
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
        }
        "list" => {
            let scope = parse_scope(core, request)?;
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
                if matches!(scope, Scope::Personal) && !docs.is_empty() {
                    if let Some(agent_id) = caller_id.as_deref() {
                        core.space().taint().mark_private(
                            agent_id,
                            &format!("space:personal/{collection_for_taint}"),
                        );
                    }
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
        }
        "write" => {
            let scope = parse_scope(core, request)?;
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
                    .verify_fencing(&ns, &resource, &holder, token)?;
            }

            let host = data::host_key(core).map_err(|error| error.to_string())?;
            let scope_shared = scope.is_shared();
            let scope_label = scope.label();
            let caller_clone = caller_id.clone();
            let worker = core.clone();
            let ns_clone = ns.clone();
            let by = holder.clone();
            let collection_for_write = collection.clone();
            let id_for_write = id.clone();
            let result = blocking(move || {
                if scope_shared {
                    let serialized = serde_json::to_string(&fields).unwrap_or_default();
                    let redacted = worker.harness().questions.hide_secrets(&serialized);
                    worker
                        .space()
                        .taint()
                        .check_shared_promotion(
                            caller_clone.as_deref(),
                            &serialized,
                            &redacted,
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
        }
        "delete" => {
            let scope = parse_scope(core, request)?;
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
        }
        "blob_put" => {
            let scope = parse_scope(core, request)?;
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
            let worker = core.clone();
            let caller_clone = caller_id.clone();
            let scope_shared = scope.is_shared();
            let scope_label = scope.label();
            let meta = blocking(move || {
                let (bytes, final_name) = match (path_param, content_param) {
                    (Some(raw_path), None) => {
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
                        (bytes, fname)
                    }
                    (None, Some(content)) => (content.into_bytes(), name),
                    _ => {
                        return Err(crate::server::CoreError::from(
                            "pass either path or content for blob_put",
                        ))
                    }
                };
                if scope_shared {
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        let redacted = worker.harness().questions.hide_secrets(text);
                        worker
                            .space()
                            .taint()
                            .check_shared_promotion(
                                caller_clone.as_deref(),
                                text,
                                &redacted,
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
            Ok(serde_json::to_value(meta).unwrap_or_else(|_| json!({})))
        }
        "blob_get" => {
            let id = str_param(&request.params, "id")?.to_owned();
            let inline = request
                .params
                .get("inline")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let worker = core.clone();
            let bytes = blocking(move || {
                worker
                    .space()
                    .blobs()
                    .get_bytes(&id, None)
                    .map_err(crate::server::CoreError::from)
            })
            .await
            .map_err(|error| error.to_string())?;
            let total = bytes.len();
            if !inline || total > MAX_INLINE_BYTES {
                return Ok(json!({
                    "bytes": total,
                    "truncated": true,
                }));
            }
            match String::from_utf8(bytes) {
                Ok(text) => Ok(json!({
                    "bytes": total,
                    "text": text,
                })),
                Err(error) => Ok(json!({
                    "bytes": total,
                    "base64": base64::engine::general_purpose::STANDARD.encode(error.into_bytes()),
                })),
            }
        }
        "lease_acquire" => {
            let scope = parse_scope(core, request)?;
            let resource = str_param(&request.params, "resource")?;
            let ttl_ms = request.params.get("ttlMs").and_then(Value::as_u64);
            let result =
                core.space()
                    .leases()
                    .acquire(&scope.namespace(), resource, &holder, ttl_ms)?;
            Ok(serde_json::to_value(result).unwrap_or_else(|_| json!({})))
        }
        "lease_renew" => {
            let scope = parse_scope(core, request)?;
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
                    .renew(&scope.namespace(), resource, &holder, token, ttl_ms)?;
            Ok(serde_json::to_value(lease).unwrap_or_else(|_| json!({})))
        }
        "lease_release" => {
            let scope = parse_scope(core, request)?;
            let resource = str_param(&request.params, "resource")?;
            let token = request
                .params
                .get("fencingToken")
                .and_then(Value::as_u64)
                .ok_or_else(|| "fencingToken is required".to_owned())?;
            let released =
                core.space()
                    .leases()
                    .release(&scope.namespace(), resource, &holder, token)?;
            Ok(json!({ "released": released }))
        }
        "lint" => {
            let project = core.workspaces().project_of(Path::new(&request.project));
            if project.is_empty() {
                return Err("project is required for lint".into());
            }
            let report = blocking(move || Ok(memory_space::lint(Path::new(&project))))
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(report).unwrap_or_else(|_| json!({})))
        }
        other => Err(format!(
            "unknown space action '{other}'; use read, write, delete, list, blob_put, blob_get, lease_acquire, lease_renew, lease_release, or lint"
        )),
    }
}

fn known_local_page(core: &Core, id: &str) -> bool {
    if !crate::pages::is_page_id(id) {
        return false;
    }
    if core.harness().page_index.has_page(id) {
        return true;
    }
    core.config()
        .data_dir
        .as_deref()
        .is_some_and(|dir| crate::pages::page_file(&dir.join(crate::pages::FOLDER), id).is_some())
}
