//! The orgs the signed-in account holds a seat in, kept in the account folder. The account says
//! orgs.changed when they change, and the host reads them again then and each time its live
//! connection comes back.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use sikemux_accounts::{CanonicalOrgId, RawOrgId};
use sikemux_view::device::{AccountOrg, OrgRole};

use super::api::host_send_any_on;
use super::{folder_for, kept, profile};
use crate::accounts::protocol::{self, OrgMembership, OrgMemberships, OrgPlan, OrgRuleAdding};
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

const FILE: &str = "orgs.json";
const LEGACY_POLICY_FILE: &str = "orgs-policy.json";
const PATH: &str = "/v1/account/orgs";
const LOGO_PREFIX: &str = "org-logo-";

/// Plain TLS-synced org guardrail fields persisted inside `orgs.json` so host guardrails
/// (provider allowlists, egress rules, insight sharing ceilings, A2A caps, and link defaults)
/// stay O(1) and survive offline restarts without any offline clamping or client-side signing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgAutonomyPolicyRecord {
    pub org_id: String,
    pub org_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_cli_providers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_egress_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_sharing_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_public_links: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_link_access: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a2a_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a2a_max_trust: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a2a_max_wakes_per_hour: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a2a_max_hops: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a2a_max_turns: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_device_approval: Option<bool>,
}

#[derive(Serialize, Deserialize)]
struct KeptOrgsFile {
    user_id: String,
    answer: OrgMemberships,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    policies: Vec<OrgAutonomyPolicyRecord>,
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

/// `user_id`'s orgs on `server` as clients are sent them (with canonical `OrgRef` IDs);
/// None while the account has not said.
pub async fn read_for(
    server: &ServerContext,
    dir: &Path,
    user_id: &str,
) -> Option<Vec<AccountOrg>> {
    let kept = kept::read::<OrgMemberships>(dir, FILE, user_id).await?;
    let orgs = (kept.orgs.into_iter())
        .map(|org| AccountOrg {
            id: server.canonical_org_id(&org.id),
            name: org.name,
            role: match org.role {
                protocol::OrgRole::Owner => OrgRole::Owner,
                protocol::OrgRole::Admin => OrgRole::Admin,
                protocol::OrgRole::ProjectManager => OrgRole::ProjectManager,
                protocol::OrgRole::Member | protocol::OrgRole::User => OrgRole::Member,
                protocol::OrgRole::Guest | protocol::OrgRole::Unknown => OrgRole::Guest,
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

fn org_policy_from(org: &OrgMembership) -> OrgPolicy {
    OrgPolicy {
        admins_approve_rules: org.policy.rule_adding != OrgRuleAdding::EveryMember,
        asking: org.policy.asking,
        daily_questions: u32::try_from(org.policy.daily_questions).unwrap_or(0),
    }
}

fn org_policy_map(orgs: &[OrgMembership]) -> HashMap<String, OrgPolicy> {
    orgs.iter()
        .map(|org| (org.id.clone(), org_policy_from(org)))
        .collect()
}

fn read_org_policies_sync(dir: &Path, user_id: &str) -> HashMap<String, OrgPolicy> {
    let Ok(bytes) = std::fs::read(dir.join(FILE)) else {
        return HashMap::new();
    };
    let Ok(kept) = sikemux_base::json::from_slice::<KeptOrgsFile>(&bytes) else {
        return HashMap::new();
    };
    if kept.user_id != user_id {
        return HashMap::new();
    }
    org_policy_map(&kept.answer.orgs)
}

/// Returns `org_id`'s cached policy synchronously (loading `orgs.json` once on cold cache).
pub fn policy_cached(core: &Core, org_id: &CanonicalOrgId) -> OrgPolicy {
    let Some((server, raw_org_id)) = core.servers().for_org(org_id) else {
        return OrgPolicy::default();
    };
    if let Some(policy) = server.account.cached_org_policy(raw_org_id.as_str()) {
        return policy;
    }
    let (Some(owner), Some(dir)) = (server.remote.owner(), folder_for(core, &server)) else {
        return OrgPolicy::default();
    };
    let map = read_org_policies_sync(&dir, &owner);
    let policy = map.get(raw_org_id.as_str()).copied().unwrap_or_default();
    server.account.set_org_policies(map);
    policy
}

/// `org_id`'s policy, or the default while this host has not heard it from the account.
/// Routes strictly to the owning server via `ServerRegistry::for_org`.
pub async fn policy(core: &Core, org_id: &CanonicalOrgId) -> OrgPolicy {
    let Some((server, raw_org_id)) = core.servers().for_org(org_id) else {
        return OrgPolicy::default();
    };
    if let Some(policy) = server.account.cached_org_policy(raw_org_id.as_str()) {
        return policy;
    }
    let (Some(owner), Some(dir)) = (server.remote.owner(), folder_for(core, &server)) else {
        return OrgPolicy::default();
    };
    let Some(kept) = kept::read::<OrgMemberships>(&dir, FILE, &owner).await else {
        server.account.set_org_policies(HashMap::new());
        return OrgPolicy::default();
    };
    let map = org_policy_map(&kept.orgs);
    let policy = map.get(raw_org_id.as_str()).copied().unwrap_or_default();
    server.account.set_org_policies(map);
    policy
}

async fn has_missing_logos(dir: &Path, orgs: &[OrgMembership]) -> bool {
    for org in orgs {
        let Some(logo) = org.logo.as_deref().filter(|id| is_logo_id(id)) else {
            continue;
        };
        if tokio::fs::metadata(logo_path(dir, logo)).await.is_err() {
            return true;
        }
    }
    false
}

async fn sync_logos_on(server: &ServerContext, dir: &Path, orgs: &[OrgMembership]) -> bool {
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
        let response = match host_send_any_on(
            server,
            Method::GET,
            &format!("/v1/orgs/{}/logo", org.id),
            None,
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                eprintln!(
                    "sikemux core: could not fetch org logo {} on {}: {error}",
                    org.id, server.server_id
                );
                continue;
            }
        };
        if !response.status().is_success() {
            eprintln!(
                "sikemux core: org logo {} on {} answered {}",
                org.id,
                server.server_id,
                response.status()
            );
            continue;
        }
        let Ok(bytes) = response.bytes().await else {
            eprintln!(
                "sikemux core: could not read org logo {} body on {}",
                org.id, server.server_id
            );
            continue;
        };
        if profile::image_type(&bytes).is_none() {
            eprintln!(
                "sikemux core: org logo {} on {} had unrecognized image bytes",
                org.id, server.server_id
            );
            continue;
        }
        let bytes = bytes.to_vec();
        let written = sikemux_base::runtime::spawn_blocking(move || {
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

fn policy_field<'a>(
    autonomy_policy: Option<&'a serde_json::Value>,
    policy: Option<&'a serde_json::Value>,
    org: &'a serde_json::Value,
    camel: &str,
    snake: &str,
) -> Option<&'a serde_json::Value> {
    autonomy_policy
        .and_then(|p| p.get(camel).or_else(|| p.get(snake)))
        .or_else(|| policy.and_then(|p| p.get(camel).or_else(|| p.get(snake))))
        .or_else(|| org.get(camel).or_else(|| org.get(snake)))
}

fn extract_str(
    autonomy_policy: Option<&serde_json::Value>,
    policy: Option<&serde_json::Value>,
    org: &serde_json::Value,
    camel: &str,
    snake: &str,
) -> Option<String> {
    policy_field(autonomy_policy, policy, org, camel, snake)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn extract_u64(
    autonomy_policy: Option<&serde_json::Value>,
    policy: Option<&serde_json::Value>,
    org: &serde_json::Value,
    camel: &str,
    snake: &str,
) -> Option<u64> {
    policy_field(autonomy_policy, policy, org, camel, snake).and_then(serde_json::Value::as_u64)
}

fn extract_bool(
    autonomy_policy: Option<&serde_json::Value>,
    policy: Option<&serde_json::Value>,
    org: &serde_json::Value,
    camel: &str,
    snake: &str,
) -> Option<bool> {
    policy_field(autonomy_policy, policy, org, camel, snake).and_then(serde_json::Value::as_bool)
}

fn extract_string_list(
    autonomy_policy: Option<&serde_json::Value>,
    policy: Option<&serde_json::Value>,
    org: &serde_json::Value,
    camel: &str,
    snake: &str,
    lowercase: bool,
) -> Option<Vec<String>> {
    let value = policy_field(autonomy_policy, policy, org, camel, snake)?;
    if value.is_null() {
        return None;
    }
    let array = value.as_array()?;
    let items = array
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| {
            if lowercase {
                item.to_ascii_lowercase()
            } else {
                item.to_owned()
            }
        })
        .collect();
    Some(items)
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
        let autonomy_policy = org
            .get("autonomyPolicy")
            .or_else(|| org.get("autonomy_policy"));
        let policy = org.get("policy");

        let allowed_cli_providers = extract_string_list(
            autonomy_policy,
            policy,
            org,
            "allowedCliProviders",
            "allowed_cli_providers",
            true,
        );
        let egress_mode = extract_str(autonomy_policy, policy, org, "egressMode", "egress_mode");
        let allowed_egress_domains = extract_string_list(
            autonomy_policy,
            policy,
            org,
            "allowedEgressDomains",
            "allowed_egress_domains",
            true,
        )
        .unwrap_or_default();
        let insight_sharing_level = extract_str(
            autonomy_policy,
            policy,
            org,
            "insightSharingLevel",
            "insight_sharing_level",
        );
        let allow_public_links = extract_bool(
            autonomy_policy,
            policy,
            org,
            "allowPublicLinks",
            "allow_public_links",
        );
        let default_link_access = extract_str(
            autonomy_policy,
            policy,
            org,
            "defaultLinkAccess",
            "default_link_access",
        );
        let policy_version = extract_u64(
            autonomy_policy,
            policy,
            org,
            "policyVersion",
            "policy_version",
        );
        let updated_at = extract_str(autonomy_policy, policy, org, "updatedAt", "updated_at");
        let a2a_enabled = extract_bool(autonomy_policy, policy, org, "a2aEnabled", "a2a_enabled");
        let a2a_max_trust =
            extract_str(autonomy_policy, policy, org, "a2aMaxTrust", "a2a_max_trust");
        let a2a_max_wakes_per_hour = extract_u64(
            autonomy_policy,
            policy,
            org,
            "a2aMaxWakesPerHour",
            "a2a_max_wakes_per_hour",
        )
        .and_then(|v| u32::try_from(v).ok());
        let a2a_max_hops = extract_u64(autonomy_policy, policy, org, "a2aMaxHops", "a2a_max_hops")
            .and_then(|v| u8::try_from(v).ok());
        let a2a_max_turns =
            extract_u64(autonomy_policy, policy, org, "a2aMaxTurns", "a2a_max_turns")
                .and_then(|v| u8::try_from(v).ok());
        let require_device_approval = extract_bool(
            autonomy_policy,
            policy,
            org,
            "requireDeviceApproval",
            "require_device_approval",
        );

        let has_policy_fields = allowed_cli_providers.is_some()
            || egress_mode.is_some()
            || !allowed_egress_domains.is_empty()
            || insight_sharing_level.is_some()
            || allow_public_links.is_some()
            || default_link_access.is_some()
            || policy_version.is_some()
            || a2a_enabled.is_some()
            || a2a_max_trust.is_some()
            || a2a_max_wakes_per_hour.is_some()
            || a2a_max_hops.is_some()
            || a2a_max_turns.is_some()
            || require_device_approval.is_some();

        if has_policy_fields {
            records.push(OrgAutonomyPolicyRecord {
                org_id: org_id.to_owned(),
                org_name,
                allowed_cli_providers,
                egress_mode,
                allowed_egress_domains,
                insight_sharing_level,
                allow_public_links,
                default_link_access,
                policy_version,
                updated_at,
                a2a_enabled,
                a2a_max_trust,
                a2a_max_wakes_per_hour,
                a2a_max_hops,
                a2a_max_turns,
                require_device_approval,
            });
        }
    }
    records
}

fn read_autonomy_policies_sync(
    dir: &Path,
    user_id: &str,
) -> HashMap<String, OrgAutonomyPolicyRecord> {
    let Ok(bytes) = std::fs::read(dir.join(FILE)) else {
        return HashMap::new();
    };
    let Ok(kept) = serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value::<KeptOrgsFile>)
    else {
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

/// Returns the last-synced org guardrail policy for `raw_org_id` on an already-resolved `server`,
/// loading `orgs.json` synchronously on cold cache. Never fails closed when offline or missing.
pub fn autonomy_policy_on(
    core: &Core,
    server: &ServerContext,
    raw_org_id: &RawOrgId,
) -> Option<OrgAutonomyPolicyRecord> {
    let raw = raw_org_id.as_str();
    if let Some(cached) = server.account.cached_autonomy_policy(raw) {
        return cached;
    }
    if let (Some(owner), Some(dir)) = (server.remote.owner(), folder_for(core, server)) {
        let map = read_autonomy_policies_sync(&dir, &owner);
        return server
            .account
            .install_autonomy_policies_if_unloaded_and_get(raw, map);
    }
    None
}

/// Returns the last-synced org guardrail policy for `org_id`. Loads `orgs.json` synchronously on
/// cold cache and never fails closed while offline.
pub fn autonomy_policy(core: &Core, org_id: &CanonicalOrgId) -> Option<OrgAutonomyPolicyRecord> {
    let (server, raw_org_id) = core.servers().for_org(org_id)?;
    autonomy_policy_on(core, &server, &raw_org_id)
}

/// Reads the primary server's orgs again, then the vaults of the orgs they name.
pub async fn refresh(core: &Core) {
    let _ = refresh_on(core, &core.servers().primary()).await;
}

/// Reads `server`'s orgs again with their logos, then wakes the org vaults sync.
/// Returns `true` when `/v1/account/orgs` succeeded and updated the local cache.
pub async fn refresh_on(core: &Core, server: &ServerContext) -> bool {
    if let Some(orgs) = read_on(core, server).await {
        fetch_logos_on(core, server, orgs).await;
        true
    } else {
        false
    }
}

/// The orgs just read from a server, whose logos may still be missing here.
pub struct FreshOrgs {
    dir: PathBuf,
    orgs: Vec<OrgMembership>,
}

/// Fetches the logos of `fresh` that this host lacks, retrying once after a short pause if a
/// transient error left any logo missing.
pub async fn fetch_logos_on(core: &Core, server: &ServerContext, fresh: FreshOrgs) {
    if sync_logos_on(server, &fresh.dir, &fresh.orgs).await {
        super::show_on(core, server).await;
    }
    if has_missing_logos(&fresh.dir, &fresh.orgs).await {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        if sync_logos_on(server, &fresh.dir, &fresh.orgs).await {
            super::show_on(core, server).await;
        }
    }
}

/// Fetches any org logos named in cached `orgs.json` whose files are still missing from disk.
pub(super) async fn ensure_logos_on(core: &Core, server: &ServerContext) {
    let (Some(owner), Some(dir)) = (server.remote.owner(), folder_for(core, server)) else {
        return;
    };
    let Some(kept) = kept::read::<OrgMemberships>(&dir, FILE, &owner).await else {
        return;
    };
    if !has_missing_logos(&dir, &kept.orgs).await {
        return;
    }
    if sync_logos_on(server, &dir, &kept.orgs).await {
        super::show_on(core, server).await;
    }
}

/// Reads `server`'s orgs again without waiting for their logos.
pub async fn read_on(core: &Core, server: &ServerContext) -> Option<FreshOrgs> {
    let (Some(user_id), Some(dir)) = (server.remote.owner(), folder_for(core, server)) else {
        core.vault().orgs().wake();
        return None;
    };
    let Ok(answer) = host_send_any_on(server, Method::GET, PATH, None).await else {
        core.vault().orgs().wake();
        return None;
    };
    let status = answer.status();
    let kept_at = dir.join(FILE);
    let legacy_policy_at = dir.join(LEGACY_POLICY_FILE);
    let fresh = match status {
        StatusCode::NOT_FOUND => {
            let _ = tokio::fs::remove_file(&kept_at).await;
            let _ = tokio::fs::remove_file(&legacy_policy_at).await;
            server.account.set_org_policies(HashMap::new());
            server.account.set_autonomy_policies(HashMap::new());
            None
        }
        status if status.is_success() => {
            let Ok(bytes) = answer.bytes().await else {
                core.vault().orgs().wake();
                return None;
            };
            let Ok(raw) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                core.vault().orgs().wake();
                return None;
            };
            let Ok(parsed) = serde_json::from_value::<OrgMemberships>(raw.clone()) else {
                core.vault().orgs().wake();
                return None;
            };
            let policies = extract_autonomy_policies(&raw);
            let policy_map: HashMap<String, OrgAutonomyPolicyRecord> = policies
                .iter()
                .map(|record| (record.org_id.clone(), record.clone()))
                .collect();
            server
                .account
                .set_org_policies(org_policy_map(&parsed.orgs));
            server.account.set_autonomy_policies(policy_map);

            let orgs_bytes = serde_json::to_vec(&KeptOrgsFile {
                user_id,
                answer: parsed.clone(),
                policies,
            })
            .ok();
            let write_result = sikemux_base::runtime::spawn_blocking(move || {
                std::fs::create_dir_all(kept_at.parent().unwrap_or(&kept_at))?;
                if let Some(bytes) = orgs_bytes {
                    sikemux_process::files::write_atomic(&kept_at, &bytes, true)?;
                }
                let _ = std::fs::remove_file(&legacy_policy_at);
                Ok::<(), std::io::Error>(())
            })
            .await
            .unwrap_or_else(|error| Err(std::io::Error::other(error)));
            if let Err(error) = write_result {
                eprintln!("sikemux core: could not keep the account's answer to {PATH}: {error}");
            }
            if server.account.pending_approval_reason().is_some() {
                server.account.clear_pending_approval();
            }
            Some(parsed)
        }
        _ => {
            let text = answer.text().await.unwrap_or_default();
            if let Some(reason) =
                crate::accounts::auth_config::device_pending_approval_reason(status.as_u16(), &text)
            {
                server.account.set_pending_approval(Some(reason.clone()));
                server.set_reach(
                    sikemux_view::device::ServerReach::PendingApproval,
                    Some(reason),
                );
                super::show_on(core, server).await;
            }
            core.vault().orgs().wake();
            return None;
        }
    };
    super::show_on(core, server).await;
    core.vault().orgs().wake();
    let orgs = fresh?.orgs;
    Some(FreshOrgs { dir, orgs })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_kept_guardrail_fields_from_legacy_and_clean_orgs_payloads() {
        let raw = serde_json::json!({
            "orgs": [
                {
                    "id": "org_1",
                    "name": "Acme",
                    "policy": {
                        "yoloMode": "internal_only",
                        "enforceFailClosed": true,
                        "maxAutonomousShellRisk": "workspace_write",
                        "allowedCliProviders": ["Claude", "codex"],
                        "autoModePolicy": "required",
                        "egressMode": "allowlist_only",
                        "allowedEgressDomains": ["api.acme.internal"],
                        "insightSharingLevel": "summary",
                        "allowPublicLinks": false,
                        "defaultLinkAccess": "org",
                        "policyVersion": 7,
                        "updatedAt": "2026-12-23T00:00:00Z",
                        "issuedAt": 1_700_000_000,
                        "expiresAt": 1_700_086_400,
                        "offlineGraceSecs": 43_200,
                        "policyKeyId": "org-key-1",
                        "policySignature": "abcd",
                        "a2aEnabled": true,
                        "a2aMaxTrust": "member",
                        "a2aMaxWakesPerHour": 20,
                        "a2aMaxHops": 3,
                        "a2aMaxTurns": 12,
                        "requireDeviceApproval": true
                    }
                },
                {
                    "id": "org_2",
                    "name": "TrackB",
                    "policy": {
                        "asking": true
                    },
                    "autonomyPolicy": {
                        "allowedCliProviders": [],
                        "egressMode": "offline",
                        "allowPublicLinks": true,
                        "defaultLinkAccess": "public"
                    }
                },
                {
                    "id": "org_3",
                    "name": "Solo",
                    "policy": {
                        "asking": true
                    }
                }
            ]
        });
        let policies = extract_autonomy_policies(&raw);
        assert_eq!(policies.len(), 2);

        let acme = policies.first().expect("acme");
        assert_eq!(acme.org_id, "org_1");
        assert_eq!(acme.org_name, "Acme");
        assert_eq!(
            acme.allowed_cli_providers.as_deref(),
            Some(&["claude".to_owned(), "codex".to_owned()][..])
        );
        assert_eq!(acme.egress_mode.as_deref(), Some("allowlist_only"));
        assert_eq!(acme.allowed_egress_domains, vec!["api.acme.internal"]);
        assert_eq!(acme.insight_sharing_level.as_deref(), Some("summary"));
        assert_eq!(acme.allow_public_links, Some(false));
        assert_eq!(acme.default_link_access.as_deref(), Some("org"));
        assert_eq!(acme.policy_version, Some(7));
        assert_eq!(acme.a2a_enabled, Some(true));
        assert_eq!(acme.a2a_max_trust.as_deref(), Some("member"));
        assert_eq!(acme.a2a_max_wakes_per_hour, Some(20));
        assert_eq!(acme.a2a_max_hops, Some(3));
        assert_eq!(acme.a2a_max_turns, Some(12));
        assert_eq!(acme.require_device_approval, Some(true));

        let track_b = policies.get(1).expect("track_b");
        assert_eq!(track_b.org_id, "org_2");
        assert_eq!(track_b.allowed_cli_providers, Some(Vec::new()));
        assert_eq!(track_b.egress_mode.as_deref(), Some("offline"));
        assert_eq!(track_b.allow_public_links, Some(true));
        assert_eq!(track_b.default_link_access.as_deref(), Some("public"));
    }

    #[test]
    fn orgs_json_persists_policies_and_ignores_missing_or_corrupt_files_without_lockout() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(read_autonomy_policies_sync(dir.path(), "user_1").is_empty());

        std::fs::write(dir.path().join(FILE), b"{not-json").expect("write");
        assert!(read_autonomy_policies_sync(dir.path(), "user_1").is_empty());

        let record = OrgAutonomyPolicyRecord {
            org_id: "org_acme".into(),
            org_name: "Acme".into(),
            allowed_cli_providers: Some(vec!["claude".into()]),
            egress_mode: Some("allowlist".into()),
            allowed_egress_domains: vec!["api.acme.internal".into()],
            insight_sharing_level: Some("summary".into()),
            allow_public_links: Some(false),
            default_link_access: Some("org".into()),
            ..Default::default()
        };
        let kept = KeptOrgsFile {
            user_id: "user_1".into(),
            answer: OrgMemberships { orgs: Vec::new() },
            policies: vec![record.clone()],
        };
        std::fs::write(
            dir.path().join(FILE),
            serde_json::to_vec(&kept).expect("serialize orgs.json"),
        )
        .expect("write orgs.json");

        let loaded = read_autonomy_policies_sync(dir.path(), "user_1");
        assert_eq!(loaded.get("org_acme"), Some(&record));
        assert!(read_autonomy_policies_sync(dir.path(), "other_user").is_empty());
    }

    #[test]
    fn cold_start_disk_load_never_clobbers_fresh_network_policies() {
        let account = super::super::Account::default();
        let fresh = OrgAutonomyPolicyRecord {
            org_id: "org_swishx".into(),
            org_name: "SwishX".into(),
            allowed_cli_providers: Some(vec!["claude".into()]),
            ..Default::default()
        };
        account.set_autonomy_policies(HashMap::from([("org_swishx".into(), fresh.clone())]));

        let stale = OrgAutonomyPolicyRecord {
            org_id: "org_swishx".into(),
            org_name: "SwishX".into(),
            allowed_cli_providers: Some(vec!["codex".into()]),
            ..Default::default()
        };
        let got = account.install_autonomy_policies_if_unloaded_and_get(
            "org_swishx",
            HashMap::from([("org_swishx".into(), stale)]),
        );
        assert_eq!(got, Some(fresh));
    }

    #[tokio::test]
    async fn has_missing_logos_detects_uncached_logo_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let logo_id = "8ca15963-d1ba-4590-892e-db18bce7fac1";
        let orgs = vec![OrgMembership {
            id: "org_swishx".into(),
            name: "SwishX".into(),
            role: protocol::OrgRole::Member,
            plan: OrgPlan::Active,
            policy: protocol::OrgPolicy {
                rule_adding: OrgRuleAdding::EveryMember,
                asking: true,
                daily_questions: 30,
            },
            preview: None,
            hidden: None,
            logo: Some(logo_id.into()),
        }];
        assert!(has_missing_logos(dir.path(), &orgs).await);
        std::fs::write(logo_path(dir.path(), logo_id), b"\x89PNG\r\n\x1a\n").expect("write logo");
        assert!(!has_missing_logos(dir.path(), &orgs).await);
    }
}
