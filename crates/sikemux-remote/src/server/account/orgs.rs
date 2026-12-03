//! The orgs the signed-in account holds a seat in, kept in the account folder. The account says
//! orgs.changed when they change, and the host reads them again then and each time its live
//! connection comes back.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use reqwest::Method;
use sikemux_view::device::{AccountOrg, OrgRole};

use super::api::host_send_any;
use super::{folder, kept, profile};
use crate::accounts::protocol::{self, OrgMembership, OrgMemberships, OrgPlan, OrgRuleAdding};
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

const FILE: &str = "orgs.json";
const PATH: &str = "/v1/account/orgs";
const LOGO_PREFIX: &str = "org-logo-";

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

/// Reads them again, then the vaults of the orgs they name.
pub async fn refresh(core: &Core) {
    let fresh = kept::refresh::<OrgMemberships>(core, PATH, FILE).await;
    if let (Some(fresh), Some(dir)) = (fresh, folder(core)) {
        if sync_logos(core, &dir, &fresh.orgs).await {
            super::show(core).await;
        }
    }
    core.vault().orgs().wake();
}
