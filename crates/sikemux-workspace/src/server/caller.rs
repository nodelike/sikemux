//! Who called an agent tool, and what its params say, for every tool alike.

use crate::server::workspace_state::WorkspaceParts;
use serde_json::Value;
use sikemux_view::org_catalog::{OrgProjectLink, OrgSyncState};
use sikemux_view::workspace::ProjectInfo;

use crate::cli::protocol::HarnessRequest;
use std::path::Path;

use super::Core;

pub fn agent_of(request: &HarnessRequest, tool: &str) -> Result<String, String> {
    request
        .agent_id
        .clone()
        .ok_or_else(|| format!("{tool} needs the calling agent's id"))
}

pub fn project_of(core: &Core, request: &HarnessRequest) -> String {
    request
        .agent_id
        .as_deref()
        .and_then(|agent_id| core.names().get(agent_id))
        .map(|named| named.project)
        .unwrap_or_else(|| core.workspaces().project_of(Path::new(&request.project)))
}

fn lookup_project_by_key_or_path(core: &Core, key_or_path: &str) -> Option<ProjectInfo> {
    let trimmed = key_or_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(info) = core.workspaces().project_by_path_or_id(trimmed) {
        return Some(info);
    }
    let resolved = core.workspaces().project_of(Path::new(trimmed));
    core.workspaces().project_by_path_or_id(&resolved)
}

/// Resolves the active `ProjectInfo` for a harness request across the calling agent's
/// workspace binding, working directory, name record, and `request.project`.
pub fn project_info_for_request(core: &Core, request: &HarnessRequest) -> Option<ProjectInfo> {
    if let Some(agent_id) = request.agent_id.as_deref() {
        if let Some(agent) = core.workspaces().agent(agent_id) {
            if let Some(info) = lookup_project_by_key_or_path(core, &agent.project) {
                return Some(info);
            }
            if let Some(info) = lookup_project_by_key_or_path(core, &agent.cwd.to_string_lossy()) {
                return Some(info);
            }
        }
        if let Some(named) = core.names().get(agent_id) {
            if let Some(info) = lookup_project_by_key_or_path(core, &named.project) {
                return Some(info);
            }
        }
    }
    lookup_project_by_key_or_path(core, &request.project)
}

fn read_only_org_project_for_key(
    core: &Core,
    key_or_path: &str,
) -> Option<(String, OrgProjectLink)> {
    let info = lookup_project_by_key_or_path(core, key_or_path)?;
    let link = info.org_project?;
    (!link.is_active() || link.is_viewer()).then_some((info.name, link))
}

/// Returns the project name and link when any candidate project binding for `request`
/// (`agent.project`, `agent.cwd`, `named.project`, or `request.project`) resolves to an org
/// project whose local role is read-only (`viewer` / `!can_write`) or inactive (`revoked` /
/// `archived`).
pub fn read_only_org_project(
    core: &Core,
    request: &HarnessRequest,
) -> Option<(String, OrgProjectLink)> {
    if let Some(agent_id) = request.agent_id.as_deref() {
        if let Some(agent) = core.workspaces().agent(agent_id) {
            if let Some(found) = read_only_org_project_for_key(core, &agent.project) {
                return Some(found);
            }
            if let Some(found) = read_only_org_project_for_key(core, &agent.cwd.to_string_lossy()) {
                return Some(found);
            }
        }
        if let Some(named) = core.names().get(agent_id) {
            if let Some(found) = read_only_org_project_for_key(core, &named.project) {
                return Some(found);
            }
        }
    }
    read_only_org_project_for_key(core, &request.project)
}

/// Returns the project name and link when `dir` belongs to an org project whose local role
/// is read-only (`viewer` / `!can_write`) or inactive (`revoked` / `archived`).
pub fn read_only_org_project_at(core: &Core, dir: &Path) -> Option<(String, OrgProjectLink)> {
    read_only_org_project_for_key(core, &dir.to_string_lossy())
}

pub fn read_only_org_project_error(
    project_name: &str,
    link: &OrgProjectLink,
    action: &str,
    extra: Option<&str>,
) -> String {
    let role_reason = match link.org_sync_state {
        OrgSyncState::Revoked => "access is revoked (read-only)",
        OrgSyncState::Archived => "is archived (read-only)",
        OrgSyncState::Active => "is read-only (viewer role)",
    };
    let suffix = extra.map_or_else(String::new, |s| format!(" {s}"));
    format!(
        "Refused: org project \"{project_name}\" {role_reason}. {action} is disabled for viewers{suffix} — hand off context, docs, artifacts, or file paths to an authorized project teammate via `call(name: \"agent_teammate\", arguments: {{ to, kind: \"work_request\", title, text, pages?, files? }})`."
    )
}

/// The param `key`, trimmed by the caller's choice; none when it is left out.
pub fn text_param<'a>(params: &'a Value, key: &str, max: usize) -> Result<Option<&'a str>, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if !text.trim().is_empty() && text.len() <= max => Ok(Some(text)),
        Some(Value::String(text)) if !text.trim().is_empty() => Err(format!(
            "{key} is {} bytes, more than the {max} it may hold",
            text.len()
        )),
        Some(_) => Err(format!("{key} must be nonempty text")),
    }
}
