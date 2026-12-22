//! Resolves and enforces org-supplied agent autonomy (YOLO) policies on agent launch, mode
//! switches, and tool/task bypass checks.

use std::path::{Path, PathBuf};

use sikemux_drivers::policy::{self, ActionScope, OrgAutonomyPolicy, YoloDecision, YoloMode};
use sikemux_wire::protocol::PermissionMode;

use super::chat_state::ChatParts;
use super::workspace_state::WorkspaceParts;
use super::{account, shares, Core};

const ENV_YOLO_MODE: &str = "SIKEMUX_ORG_YOLO_MODE";
const ENV_FAIL_CLOSED: &str = "SIKEMUX_ORG_ENFORCE_FAIL_CLOSED";

fn env_policy_override() -> Option<OrgAutonomyPolicy> {
    let raw_mode = std::env::var(ENV_YOLO_MODE).ok();
    let fail_closed = std::env::var(ENV_FAIL_CLOSED)
        .ok()
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
        .unwrap_or(false);
    let mode_text = raw_mode.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if mode_text.is_none() && !fail_closed {
        return None;
    }
    let yolo_mode = match mode_text {
        Some(raw) => YoloMode::parse(raw).unwrap_or(if fail_closed {
            YoloMode::Disabled
        } else {
            YoloMode::Allowed
        }),
        None => YoloMode::Allowed,
    };
    Some(OrgAutonomyPolicy {
        yolo_mode,
        enforce_fail_closed: fail_closed,
        org_name: None,
        policy_reachable: true,
    })
}

fn resolve_org_id_for_cwd(core: &Core, cwd: &Path) -> Option<String> {
    if let Some(org_id) = shares::project_org(core, cwd) {
        return Some(org_id);
    }
    let folder = core.workspaces().project_of(cwd);
    let folder_path = Path::new(&folder);
    let space_id = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.path == folder_path)
        .and_then(|project| project.space)?;
    let org_id = core
        .workspaces()
        .spaces()
        .into_iter()
        .find(|space| space.id == space_id)
        .and_then(|space| space.org_id)?;
    shares::active(core, &org_id).then_some(org_id)
}

/// Resolves the active org autonomy policy for `cwd`, or `None` for solo/personal projects.
pub(crate) fn resolve_for_cwd(core: &Core, cwd: &Path) -> Option<OrgAutonomyPolicy> {
    if let Some(override_policy) = env_policy_override() {
        return Some(override_policy);
    }
    let org_id = resolve_org_id_for_cwd(core, cwd)?;
    let (record, reachable) = account::autonomy_policy(core, &org_id);
    let record = record?;
    let yolo_mode = match record.yolo_mode.as_deref() {
        Some(raw) => YoloMode::parse(raw).unwrap_or(if record.enforce_fail_closed {
            YoloMode::Disabled
        } else {
            YoloMode::Allowed
        }),
        None => YoloMode::Allowed,
    };
    Some(OrgAutonomyPolicy {
        yolo_mode,
        enforce_fail_closed: record.enforce_fail_closed,
        org_name: Some(record.org_name),
        policy_reachable: reachable,
    })
}

fn agent_cwd(core: &Core, agent_id: &str) -> Option<PathBuf> {
    if let Some(chat) = core.chats().get(agent_id) {
        return Some(chat.launch.cwd.clone());
    }
    core.workspaces().agent(agent_id).map(|agent| agent.cwd)
}

/// Resolves the active org autonomy policy for a running or recorded `agent_id`.
pub(crate) fn resolve_for_agent(core: &Core, agent_id: &str) -> Option<OrgAutonomyPolicy> {
    if let Some(override_policy) = env_policy_override() {
        return Some(override_policy);
    }
    let cwd = agent_cwd(core, agent_id)?;
    resolve_for_cwd(core, &cwd)
}

/// Clamps `mode` on agent launch when the project's org policy forbids autonomous bypass mode.
pub(crate) fn enforce_launch(
    core: &Core,
    cwd: &Path,
    mode: PermissionMode,
) -> (PermissionMode, Option<String>) {
    let active = resolve_for_cwd(core, cwd);
    let decision = policy::evaluate(active.as_ref(), ActionScope::Internal);
    policy::clamp_permission_mode(mode, &decision)
}

/// Strips CLI autonomous bypass flags when the project's org policy forbids YOLO.
pub(crate) fn enforce_terminal_args(
    core: &Core,
    cwd: &Path,
    args: &mut Vec<String>,
) -> Option<String> {
    let active = resolve_for_cwd(core, cwd);
    let decision = policy::evaluate(active.as_ref(), ActionScope::Internal);
    if let YoloDecision::Denied { reason } = decision {
        let stripped = policy::strip_bypass_flags(args);
        if !stripped.is_empty() {
            eprintln!(
                "sikemux core: stripped autonomous bypass flags ({}) under org policy: {reason}",
                stripped.join(", ")
            );
        }
        return Some(reason);
    }
    None
}

/// Checks whether `agent_id` may enter or use autonomous bypass mode for `scope`.
pub(crate) fn check_agent_bypass(core: &Core, agent_id: &str, scope: ActionScope) -> YoloDecision {
    let active = resolve_for_agent(core, agent_id);
    policy::evaluate(active.as_ref(), scope)
}

/// Returns `true` when `agent_id` is allowed to use YOLO bypass for `scope`.
pub(crate) fn allows_bypass_for_agent(core: &Core, agent_id: &str, scope: ActionScope) -> bool {
    check_agent_bypass(core, agent_id, scope).is_allowed()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use sikemux_calls::workspace::SpacesParams;
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use sikemux_view::workspace::SpaceInfo;

    use super::*;
    use crate::server::account::OrgAutonomyPolicyRecord;
    use crate::server::remote_state::RemoteParts;
    use crate::server::workspace::AddProjectParamsExt;
    use crate::server::{workspace, ServerCore};

    async fn setup_org_project(
        policy: Option<OrgAutonomyPolicyRecord>,
        reachable: bool,
    ) -> (tempfile::TempDir, std::sync::Arc<Core>, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project_dir = dir.path().join("acme-repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        core.account().stand_in(AccountInfo {
            name: Some("Tester".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: "org-acme".into(),
                name: "Acme".into(),
                role: OrgRole::User,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });
        let mut map = HashMap::new();
        if let Some(record) = policy {
            map.insert(record.org_id.clone(), record);
        }
        core.account().set_autonomy_policies(map);
        core.account().set_orgs_policy_reachable(reachable);

        let project = workspace::add_project(
            &core,
            sikemux_calls::workspace::AddProjectParams::at(project_dir.clone()),
        )
        .await
        .unwrap();
        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-acme".into(),
                    name: "Acme".into(),
                    icon: String::new(),
                    browser_profile: None,
                    org_id: Some("org-acme".into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();
        workspace::update_project(
            &core,
            sikemux_calls::workspace::UpdateProjectParams::space(
                project.id,
                Some("space-acme".into()),
            ),
        )
        .unwrap();
        (dir, core, project.path)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn solo_project_allows_bypass_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let solo = dir.path().join("solo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&solo).unwrap();
        let core = Core::new(Default::default(), Some(&data)).unwrap();

        let (mode, reason) = enforce_launch(&core, &solo, PermissionMode::Bypass);
        assert_eq!(mode, PermissionMode::Bypass);
        assert!(reason.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn org_disabled_policy_clamps_launch_and_strips_terminal_flags() {
        let (_dir, core, project_path) = setup_org_project(
            Some(OrgAutonomyPolicyRecord {
                org_id: "org-acme".into(),
                org_name: "Acme".into(),
                yolo_mode: Some("disabled".into()),
                enforce_fail_closed: false,
            }),
            true,
        )
        .await;

        let (mode, reason) = enforce_launch(&core, &project_path, PermissionMode::Bypass);
        assert_eq!(mode, PermissionMode::Auto);
        assert!(reason.as_deref().unwrap().contains("Acme"));

        let mut args = vec![
            "--dangerously-skip-permissions".to_owned(),
            "--model".to_owned(),
            "opus".to_owned(),
        ];
        assert!(enforce_terminal_args(&core, &project_path, &mut args).is_some());
        assert_eq!(args, vec!["--model", "opus"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn org_fail_closed_denies_when_policy_unreachable() {
        let (_dir, core, project_path) = setup_org_project(
            Some(OrgAutonomyPolicyRecord {
                org_id: "org-acme".into(),
                org_name: "Acme".into(),
                yolo_mode: Some("allowed".into()),
                enforce_fail_closed: true,
            }),
            false,
        )
        .await;

        let (mode, reason) = enforce_launch(&core, &project_path, PermissionMode::Bypass);
        assert_eq!(mode, PermissionMode::Auto);
        assert!(reason.as_deref().unwrap().contains("fail-closed"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn org_internal_only_blocks_external_or_production_scope() {
        let (_dir, core, project_path) = setup_org_project(
            Some(OrgAutonomyPolicyRecord {
                org_id: "org-acme".into(),
                org_name: "Acme".into(),
                yolo_mode: Some("internal_only".into()),
                enforce_fail_closed: false,
            }),
            true,
        )
        .await;

        let resolved = resolve_for_cwd(&core, &project_path).expect("org policy");
        assert!(policy::evaluate(Some(&resolved), ActionScope::Internal).is_allowed());
        assert!(!policy::evaluate(Some(&resolved), ActionScope::ExternalOrProduction).is_allowed());
    }
}
