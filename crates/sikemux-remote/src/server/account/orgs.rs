//! The orgs the signed-in account holds a seat in, kept in the account folder. The account says
//! orgs.changed when they change, and the host reads them again then and each time its live
//! connection comes back.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use sikemux_view::device::{AccountOrg, OrgRole};

use super::api::host_send_any;
use super::{folder, kept, profile};
use crate::accounts::protocol::{self, OrgMembership, OrgMemberships, OrgPlan, OrgRuleAdding};
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

const FILE: &str = "orgs.json";
const POLICY_FILE: &str = "orgs-policy.json";
const PATH: &str = "/v1/account/orgs";
const LOGO_PREFIX: &str = "org-logo-";

/// Org-supplied autonomy policy fields cached alongside `orgs.json` so policy enforcement stays
/// O(1) and can fail closed if the org requires it while offline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgAutonomyPolicyRecord {
    pub org_id: String,
    pub org_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yolo_mode: Option<String>,
    #[serde(default)]
    pub enforce_fail_closed: bool,
}

#[derive(Serialize, Deserialize)]
struct KeptPolicyFile {
    user_id: String,
    policies: Vec<OrgAutonomyPolicyRecord>,
}

#[derive(Serialize, Deserialize)]
struct KeptOrgsFile {
    user_id: String,
    answer: OrgMemberships,
}

fn is_logo_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

fn logo_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{LOGO_PREFIX}{id}"))
}

pub async fn logo(dir: &Path, id: &str) -> Option<(&'static str, Vec<u8>)> {
    if !is_logo_id(id) {
        return None;
    }
    let bytes = tokio::fs::read(logo_path(dir, id)).await.ok()?;
    Some((profile::image_type(&bytes)?, bytes))
}

/// `user_id`'s orgs as clients are sent them; None while the account has not said.
pub async fn read(dir: &Path, user_id: &str) -> Option<Vec<AccountOrg>> {
    let kept = kept::read::<OrgMemberships>(dir, FILE, user_id).await?;
    let orgs = (kept.orgs.into_iter())
        .map(|org| AccountOrg {
            id: org.id,
            name: org.name,
            role: match org.role {
                protocol::OrgRole::Owner => OrgRole::Owner,
                protocol::OrgRole::Admin => OrgRole::Admin,
                protocol::OrgRole::User | protocol::OrgRole::Unknown => OrgRole::User,
            },
            active: org.plan == OrgPlan::Active && org.hidden != Some(true),
            preview: org.preview == Some(true),
            hidden: org.hidden == Some(true),
            logo: org
                .logo
                .filter(|id| is_logo_id(id) && logo_path(dir, id).is_file()),
        })
        .collect();
    Some(orgs)
}

/// How an org's agents work together, as its owners and admins set it on app.sikemux.com.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrgPolicy {
    /// A member's rule for a project the org shares waits for an owner or an admin.
    pub admins_approve_rules: bool,
    /// Teammates' agents may ask this person's agents about a task.
    pub asking: bool,
    /// How many questions one person's agents may ask a day, across the org's shared projects.
    pub daily_questions: u32,
}

impl Default for OrgPolicy {
    fn default() -> Self {
        Self {
            admins_approve_rules: false,
            asking: true,
            daily_questions: 30,
        }
    }
}

/// `org_id`'s policy, or the default while this host has not heard it from the account.
pub async fn policy(core: &Core, org_id: &str) -> OrgPolicy {
    let (Some(owner), Some(dir)) = (core.remote().owner(), folder(core)) else {
        return OrgPolicy::default();
    };
    let Some(kept) = kept::read::<OrgMemberships>(&dir, FILE, &owner).await else {
        return OrgPolicy::default();
    };
    kept.orgs
        .into_iter()
        .find(|org| org.id == org_id)
        .map_or_else(OrgPolicy::default, |org| OrgPolicy {
            admins_approve_rules: org.policy.rule_adding != OrgRuleAdding::EveryMember,
            asking: org.policy.asking,
            daily_questions: u32::try_from(org.policy.daily_questions).unwrap_or(0),
        })
}

async fn sync_logos(core: &Core, dir: &Path, orgs: &[OrgMembership]) -> bool {
    let mut keep = HashSet::new();
    let mut changed = false;
    for org in orgs {
        let Some(logo) = org.logo.as_deref().filter(|id| is_logo_id(id)) else {
            continue;
        };
        let path = logo_path(dir, logo);
        keep.insert(path.clone());
        if tokio::fs::metadata(&path).await.is_ok() {
            continue;
        }
        let Ok(response) = host_send_any(
            core,
            Method::GET,
            &format!("/v1/orgs/{}/logo", org.id),
            None,
        )
        .await
        else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(bytes) = response.bytes().await else {
            continue;
        };
        if profile::image_type(&bytes).is_none() {
            continue;
        }
        let bytes = bytes.to_vec();
        let written = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
            sikemux_process::files::write_atomic(&path, &bytes, true)
        })
        .await
        .ok()
        .is_some_and(|result| result.is_ok());
        if written {
            changed = true;
        }
    }
    if let Ok(mut entries) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let is_logo = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(LOGO_PREFIX));
            if is_logo && !keep.contains(&path) && tokio::fs::remove_file(path).await.is_ok() {
                changed = true;
            }
        }
    }
    changed
}

fn extract_autonomy_policies(raw: &serde_json::Value) -> Vec<OrgAutonomyPolicyRecord> {
    let Some(orgs) = raw.get("orgs").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for org in orgs {
        let Some(org_id) = org.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let org_name = org
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(org_id)
            .to_owned();
        let policy = org.get("policy");
        let yolo_mode = policy
            .and_then(|p| p.get("yoloMode").or_else(|| p.get("yolo_mode")))
            .or_else(|| org.get("yoloMode").or_else(|| org.get("yolo_mode")))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let enforce_fail_closed = policy
            .and_then(|p| {
                p.get("enforceFailClosed")
                    .or_else(|| p.get("enforce_fail_closed"))
            })
            .or_else(|| {
                org.get("enforceFailClosed")
                    .or_else(|| org.get("enforce_fail_closed"))
            })
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if yolo_mode.is_some() || enforce_fail_closed {
            records.push(OrgAutonomyPolicyRecord {
                org_id: org_id.to_owned(),
                org_name,
                yolo_mode,
                enforce_fail_closed,
            });
        }
    }
    records
}

fn read_autonomy_policies_sync(
    dir: &Path,
    user_id: &str,
) -> HashMap<String, OrgAutonomyPolicyRecord> {
    let Ok(bytes) = std::fs::read(dir.join(POLICY_FILE)) else {
        return HashMap::new();
    };
    let Ok(kept) = serde_json::from_slice::<KeptPolicyFile>(&bytes) else {
        return HashMap::new();
    };
    if kept.user_id != user_id {
        return HashMap::new();
    }
    kept.policies
        .into_iter()
        .map(|record| (record.org_id.clone(), record))
        .collect()
}

/// Returns the cached autonomy policy record for `org_id` and whether the last org policy fetch
/// reached the server. Loads from `orgs-policy.json` synchronously on first access.
pub fn autonomy_policy(core: &Core, org_id: &str) -> (Option<OrgAutonomyPolicyRecord>, bool) {
    let reachable = core.account().orgs_policy_reachable();
    if let Some(record) = core.account().cached_autonomy_policy(org_id) {
        return (record, reachable);
    }
    if let (Some(owner), Some(dir)) = (core.remote().owner(), folder(core)) {
        let map = read_autonomy_policies_sync(&dir, &owner);
        let found = map.get(org_id).cloned();
        core.account().set_autonomy_policies(map);
        return (found, reachable);
    }
    (None, reachable)
}

/// Reads them again, then the vaults of the orgs they name.
pub async fn refresh(core: &Core) {
    let (Some(user_id), Some(dir)) = (core.remote().owner(), folder(core)) else {
        core.vault().orgs().wake();
        return;
    };
    let Ok(answer) = host_send_any(core, Method::GET, PATH, None).await else {
        core.account().set_orgs_policy_reachable(false);
        core.vault().orgs().wake();
        return;
    };
    let status = answer.status();
    let kept_at = dir.join(FILE);
    let policy_at = dir.join(POLICY_FILE);
    let fresh = match status {
        StatusCode::NOT_FOUND => {
            let _ = tokio::fs::remove_file(&kept_at).await;
            let _ = tokio::fs::remove_file(&policy_at).await;
            core.account().set_autonomy_policies(HashMap::new());
            core.account().set_orgs_policy_reachable(true);
            None
        }
        status if status.is_success() => {
            let Ok(bytes) = answer.bytes().await else {
                core.account().set_orgs_policy_reachable(false);
                core.vault().orgs().wake();
                return;
            };
            let Ok(raw) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                core.account().set_orgs_policy_reachable(false);
                core.vault().orgs().wake();
                return;
            };
            let Ok(parsed) = serde_json::from_value::<OrgMemberships>(raw.clone()) else {
                core.account().set_orgs_policy_reachable(false);
                core.vault().orgs().wake();
                return;
            };
            let policies = extract_autonomy_policies(&raw);
            let policy_map: HashMap<String, OrgAutonomyPolicyRecord> = policies
                .iter()
                .map(|record| (record.org_id.clone(), record.clone()))
                .collect();
            core.account().set_autonomy_policies(policy_map);
            core.account().set_orgs_policy_reachable(true);

            let orgs_bytes = serde_json::to_vec(&KeptOrgsFile {
                user_id: user_id.clone(),
                answer: parsed.clone(),
            })
            .ok();
            let policy_bytes = serde_json::to_vec(&KeptPolicyFile { user_id, policies }).ok();
            let write_result = tokio::task::spawn_blocking(move || {
                std::fs::create_dir_all(kept_at.parent().unwrap_or(&kept_at))?;
                if let Some(bytes) = orgs_bytes {
                    sikemux_process::files::write_atomic(&kept_at, &bytes, true)?;
                }
                if let Some(bytes) = policy_bytes {
                    sikemux_process::files::write_atomic(&policy_at, &bytes, true)?;
                }
                Ok::<(), std::io::Error>(())
            })
            .await
            .unwrap_or_else(|error| Err(std::io::Error::other(error)));
            if let Err(error) = write_result {
                eprintln!("sikemux core: could not keep the account's answer to {PATH}: {error}");
            }
            if core.account().pending_approval_reason().is_some() {
                core.account().clear_pending_approval();
            }
            Some(parsed)
        }
        _ => {
            let text = answer.text().await.unwrap_or_default();
            if let Some(reason) =
                crate::accounts::auth_config::device_pending_approval_reason(status.as_u16(), &text)
            {
                core.account().set_pending_approval(Some(reason));
                super::show(core).await;
            }
            core.account().set_orgs_policy_reachable(false);
            core.vault().orgs().wake();
            return;
        }
    };
    super::show(core).await;
    if let Some(fresh) = fresh {
        if sync_logos(core, &dir, &fresh.orgs).await {
            super::show(core).await;
        }
    }
    core.vault().orgs().wake();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_autonomy_policies_from_orgs_payload() {
        let raw = serde_json::json!({
            "orgs": [
                {
                    "id": "org_1",
                    "name": "Acme",
                    "policy": {
                        "yoloMode": "internal_only",
                        "enforceFailClosed": true
                    }
                },
                {
                    "id": "org_2",
                    "name": "Solo",
                    "policy": {
                        "asking": true
                    }
                }
            ]
        });
        let policies = extract_autonomy_policies(&raw);
        assert_eq!(policies.len(), 1);
        assert_eq!(policies[0].org_id, "org_1");
        assert_eq!(policies[0].org_name, "Acme");
        assert_eq!(policies[0].yolo_mode.as_deref(), Some("internal_only"));
        assert!(policies[0].enforce_fail_closed);
    }
}
