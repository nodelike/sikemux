//! Hashed, scoped, revocable read-only bearer tokens for External MCP Export.
//!
//! Tokens use the `skx_mcp_` prefix and are stored strictly as SHA-256 hex digests at rest
//! (`<data_dir>/mcp-export-tokens.json`); plaintext tokens are returned once at mint time and
//! never persisted or logged.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use uuid::Uuid;

use crate::server::saas_ingest::types::{canonicalize_principal, AclScope};
use crate::server::space::taint::canonical_org_key;

pub(crate) const EXPORT_TOKEN_PREFIX: &str = "skx_mcp_";
const TOKENS_FILE: &str = "mcp-export-tokens.json";
const MAX_TOKENS: usize = 128;
const MAX_NAME_CHARS: usize = 64;
const DEFAULT_TTL_SECS: u64 = 90 * 24 * 60 * 60;
const MAX_TTL_SECS: u64 = 365 * 24 * 60 * 60;
const LAST_USED_SAVE_THROTTLE_MS: u64 = 60_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MintExportTokenRequest {
    pub(crate) name: String,
    pub(crate) principal: String,
    #[serde(default)]
    pub(crate) extra_principals: Vec<String>,
    pub(crate) allowed_scopes: Vec<AclScope>,
    #[serde(default)]
    pub(crate) allowed_org_ids: Vec<String>,
    #[serde(default)]
    pub(crate) allowed_project_keys: Vec<String>,
    #[serde(default)]
    pub(crate) ttl_secs: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpExportTokenView {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) token_prefix: String,
    pub(crate) principal: String,
    pub(crate) extra_principals: Vec<String>,
    pub(crate) allowed_scopes: Vec<AclScope>,
    pub(crate) allowed_org_ids: Vec<String>,
    pub(crate) allowed_project_keys: Vec<String>,
    pub(crate) created_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) revoked_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_used_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MintExportTokenResponse {
    pub(crate) token: String,
    pub(crate) record: McpExportTokenView,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredTokenRecord {
    id: String,
    name: String,
    token_hash: String,
    token_prefix: String,
    principal: String,
    #[serde(default)]
    extra_principals: Vec<String>,
    allowed_scopes: Vec<AclScope>,
    #[serde(default)]
    allowed_org_ids: Vec<String>,
    #[serde(default)]
    allowed_project_keys: Vec<String>,
    created_at_ms: u64,
    #[serde(default)]
    expires_at_ms: Option<u64>,
    #[serde(default)]
    revoked_at_ms: Option<u64>,
    #[serde(default)]
    last_used_at_ms: Option<u64>,
}

impl StoredTokenRecord {
    fn view(&self) -> McpExportTokenView {
        McpExportTokenView {
            id: self.id.clone(),
            name: self.name.clone(),
            token_prefix: self.token_prefix.clone(),
            principal: self.principal.clone(),
            extra_principals: self.extra_principals.clone(),
            allowed_scopes: self.allowed_scopes.clone(),
            allowed_org_ids: self.allowed_org_ids.clone(),
            allowed_project_keys: self.allowed_project_keys.clone(),
            created_at_ms: self.created_at_ms,
            expires_at_ms: self.expires_at_ms,
            revoked_at_ms: self.revoked_at_ms,
            last_used_at_ms: self.last_used_at_ms,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredTokens {
    #[serde(default)]
    tokens: Vec<StoredTokenRecord>,
}

/// Authenticated read-only caller derived from a verified `skx_mcp_` bearer token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AuthenticatedExportCaller {
    pub(crate) token_id: String,
    pub(crate) name: String,
    pub(crate) principal: String,
    pub(crate) principals: BTreeSet<String>,
    pub(crate) allowed_scopes: Vec<AclScope>,
    pub(crate) allowed_org_ids: BTreeSet<String>,
    pub(crate) allowed_project_keys: BTreeSet<String>,
}

impl AuthenticatedExportCaller {
    pub(crate) fn allows_scope(&self, scope: AclScope) -> bool {
        self.allowed_scopes.contains(&scope)
    }

    pub(crate) fn allows_org(&self, org_id: &str) -> bool {
        let canon = canonical_org_key(org_id);
        !canon.is_empty() && self.allowed_org_ids.contains(&canon)
    }
}

pub(crate) struct McpExportTokens {
    path: Option<PathBuf>,
    stored: Mutex<StoredTokens>,
}

impl McpExportTokens {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let path = data_dir.map(|d| d.join(TOKENS_FILE));
        let stored = path
            .as_deref()
            .and_then(|p| {
                sikemux_process::files::read_or_set_aside(p, sikemux_base::json::from_slice)
            })
            .unwrap_or_default();
        Self {
            path,
            stored: Mutex::new(stored),
        }
    }

    fn save(&self, stored: &StoredTokens) -> Result<(), String> {
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        let bytes = sikemux_base::json::to_vec_pretty(stored)
            .map_err(|e| format!("failed to serialize MCP export tokens: {e}"))?;
        sikemux_process::files::write_atomic(path, &bytes, true)
            .map_err(|e| format!("failed to persist MCP export tokens: {e}"))
    }

    pub(crate) fn mint(
        &self,
        req: MintExportTokenRequest,
    ) -> Result<MintExportTokenResponse, String> {
        let principal = canonicalize_principal(&req.principal)
            .ok_or_else(|| "principal is required to mint an MCP export token".to_owned())?;
        if principal.starts_with("org:") {
            return Err(
                "primary principal must identify a caller (not an org wildcard); put org roles in extraPrincipals"
                    .to_owned(),
            );
        }

        let mut scopes = Vec::new();
        for scope in req.allowed_scopes {
            if !scopes.contains(&scope) {
                scopes.push(scope);
            }
        }
        if scopes.is_empty() {
            return Err("allowedScopes must contain at least one scope".to_owned());
        }

        let mut org_set = BTreeSet::new();
        for raw_org in req.allowed_org_ids {
            let canon = canonical_org_key(&raw_org);
            if !canon.is_empty() {
                org_set.insert(canon);
            }
        }
        if scopes.contains(&AclScope::Org) && org_set.is_empty() {
            return Err(
                "allowedOrgIds is required when `org` scope is enabled (fail-closed)".to_owned(),
            );
        }

        let mut proj_set = BTreeSet::new();
        for raw_proj in req.allowed_project_keys {
            let trimmed = raw_proj.trim();
            if !trimmed.is_empty() {
                proj_set.insert(trimmed.to_owned());
            }
        }
        if scopes.contains(&AclScope::Project) && proj_set.is_empty() {
            return Err(
                "allowedProjectKeys is required when `project` scope is enabled (fail-closed)"
                    .to_owned(),
            );
        }

        let mut extra_set = BTreeSet::new();
        for raw in req.extra_principals {
            if let Some(clean) = canonicalize_principal(&raw) {
                if clean != principal {
                    extra_set.insert(clean);
                }
            }
        }

        let ttl_secs = match req.ttl_secs {
            Some(0) => return Err("ttlSecs must be greater than 0".to_owned()),
            Some(v) => v.min(MAX_TTL_SECS),
            None => DEFAULT_TTL_SECS,
        };

        let now = epoch_ms();
        let expires_at_ms = Some(now.saturating_add(ttl_secs.saturating_mul(1000)));
        let raw_token = generate_export_token()?;
        let token_hash = hash_token(&raw_token);
        let token_prefix: String = raw_token.chars().take(14).collect();
        let name = clean_name(&req.name);

        let record = StoredTokenRecord {
            id: format!("mcptok-{}", Uuid::now_v7()),
            name,
            token_hash,
            token_prefix,
            principal,
            extra_principals: extra_set.into_iter().collect(),
            allowed_scopes: scopes,
            allowed_org_ids: org_set.into_iter().collect(),
            allowed_project_keys: proj_set.into_iter().collect(),
            created_at_ms: now,
            expires_at_ms,
            revoked_at_ms: None,
            last_used_at_ms: None,
        };
        let view = record.view();

        let mut stored = self.stored.locked();
        let active_count = stored
            .tokens
            .iter()
            .filter(|t| t.revoked_at_ms.is_none())
            .count();
        if active_count >= MAX_TOKENS {
            return Err(format!(
                "maximum active MCP export tokens reached ({MAX_TOKENS}); revoke an unused token first"
            ));
        }
        let mut next = stored.clone();
        next.tokens.push(record);
        self.save(&next)?;
        *stored = next;

        Ok(MintExportTokenResponse {
            token: raw_token,
            record: view,
        })
    }

    pub(crate) fn list(&self) -> Vec<McpExportTokenView> {
        let stored = self.stored.locked();
        stored.tokens.iter().map(StoredTokenRecord::view).collect()
    }

    pub(crate) fn revoke(&self, id: &str) -> Result<McpExportTokenView, String> {
        let now = epoch_ms();
        let mut stored = self.stored.locked();
        let idx = stored
            .tokens
            .iter()
            .position(|t| t.id == id)
            .ok_or_else(|| format!("MCP export token `{id}` not found"))?;
        let mut next = stored.clone();
        let record = next
            .tokens
            .get_mut(idx)
            .ok_or_else(|| format!("MCP export token `{id}` not found"))?;
        if record.revoked_at_ms.is_none() {
            record.revoked_at_ms = Some(now);
        }
        let view = record.view();
        self.save(&next)?;
        *stored = next;
        Ok(view)
    }

    pub(crate) fn authenticate(&self, bearer: &str) -> Option<AuthenticatedExportCaller> {
        self.authenticate_at(bearer, epoch_ms())
    }

    pub(crate) fn authenticate_at(
        &self,
        bearer: &str,
        now_ms: u64,
    ) -> Option<AuthenticatedExportCaller> {
        let trimmed = bearer.trim();
        if !trimmed.starts_with(EXPORT_TOKEN_PREFIX)
            || trimmed.len() < EXPORT_TOKEN_PREFIX.len() + 16
        {
            return None;
        }
        let candidate_hash = hash_token(trimmed);
        let mut stored = self.stored.locked();

        let mut matched_idx = None;
        for (idx, record) in stored.tokens.iter().enumerate() {
            if crate::cli::auth::same_secret(&record.token_hash, &candidate_hash) {
                matched_idx = Some(idx);
            }
        }
        let idx = matched_idx?;
        let record = stored.tokens.get_mut(idx)?;
        if record.revoked_at_ms.is_some() {
            return None;
        }
        if record.expires_at_ms.is_some_and(|exp| now_ms >= exp) {
            return None;
        }
        if record.allowed_scopes.is_empty() {
            return None;
        }

        let mut principals = BTreeSet::new();
        if let Some(p) = canonicalize_principal(&record.principal) {
            principals.insert(p);
        }
        for ep in &record.extra_principals {
            if let Some(p) = canonicalize_principal(ep) {
                principals.insert(p);
            }
        }
        if principals.is_empty() {
            return None;
        }

        let should_save = record
            .last_used_at_ms
            .is_none_or(|prev| now_ms.saturating_sub(prev) > LAST_USED_SAVE_THROTTLE_MS);
        record.last_used_at_ms = Some(now_ms);

        let caller = AuthenticatedExportCaller {
            token_id: record.id.clone(),
            name: record.name.clone(),
            principal: record.principal.clone(),
            principals,
            allowed_scopes: record.allowed_scopes.clone(),
            allowed_org_ids: record
                .allowed_org_ids
                .iter()
                .map(|o| canonical_org_key(o))
                .filter(|o| !o.is_empty())
                .collect(),
            allowed_project_keys: record.allowed_project_keys.iter().cloned().collect(),
        };

        if should_save {
            let _ = self.save(&stored);
        }
        Some(caller)
    }
}

fn generate_export_token() -> Result<String, String> {
    let mut raw = [0u8; 32];
    SystemRandom::new()
        .fill(&mut raw)
        .map_err(|_| "failed to generate random MCP export token".to_owned())?;
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
    Ok(format!("{EXPORT_TOKEN_PREFIX}{encoded}"))
}

pub(crate) fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn clean_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "External MCP client".to_owned()
    } else {
        trimmed.to_owned()
    }
}
