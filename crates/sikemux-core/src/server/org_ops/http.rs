//! Signed `SikemuxHost` HTTP client for org governance endpoints with dual-actor agent audit
//! headers (`X-Sikemux-Agent-Id`, `X-Sikemux-Agent-Name`, `X-Sikemux-Agent-Role`,
//! `X-Sikemux-Plan-Id`).

use std::sync::Arc;

use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use sikemux_accounts::{CanonicalOrgId, RawOrgId};
use sikemux_remote::server::account::api::{
    host_send_any_on_with_headers, AgentAuditHeaders, Upload,
};
use sikemux_remote::server::registry::ServerContext;

use crate::server::org_catalog::{resolve_org_server, validate_path_segment};
use crate::server::Core;

pub(crate) struct OrgHttp {
    server: Arc<ServerContext>,
    raw_org: RawOrgId,
    canonical_org: CanonicalOrgId,
    headers: Vec<(&'static str, String)>,
}

impl OrgHttp {
    pub(crate) fn new(core: &Core, org_id: &str, audit: AgentAuditHeaders) -> Result<Self, String> {
        let (server, raw_org, canonical_org) =
            resolve_org_server(core, org_id).map_err(|e| e.to_string())?;
        Ok(Self {
            server,
            raw_org,
            canonical_org,
            headers: audit.to_http_headers(),
        })
    }

    pub(crate) fn raw_org(&self) -> &str {
        self.raw_org.as_str()
    }

    pub(crate) fn canonical_org(&self) -> &str {
        self.canonical_org.as_str()
    }

    pub(crate) fn segment(name: &str, value: &str) -> Result<String, String> {
        validate_path_segment(name, value).map_err(|e| e.to_string())
    }

    pub(crate) async fn get(&self, path: &str) -> Result<Value, String> {
        self.request(Method::GET, path, None).await
    }

    pub(crate) async fn get_optional(&self, path: &str) -> Result<Option<Value>, String> {
        match self.request_with_status(Method::GET, path, None).await? {
            (StatusCode::NOT_FOUND | StatusCode::NOT_IMPLEMENTED, _) => Ok(None),
            (status, text) => Self::parse_response(status, path, &text).map(Some),
        }
    }

    pub(crate) async fn post(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        self.request(Method::POST, path, body).await
    }

    pub(crate) async fn put(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        self.request(Method::PUT, path, body).await
    }

    pub(crate) async fn delete(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        self.request(Method::DELETE, path, body).await
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, String> {
        let (status, text) = self.request_with_status(method, path, body).await?;
        Self::parse_response(status, path, &text)
    }

    async fn request_with_status(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<(StatusCode, String), String> {
        let upload = body
            .map(|value| {
                serde_json::to_vec(&value)
                    .map(|bytes| Upload {
                        bytes,
                        content_type: "application/json".into(),
                        headers: Vec::new(),
                    })
                    .map_err(|e| format!("failed to serialize org request body: {e}"))
            })
            .transpose()?;
        let response =
            host_send_any_on_with_headers(&self.server, method, path, upload, &self.headers)
                .await
                .map_err(|e| e.to_string())?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| format!("could not read org server response from {path}: {e}"))?;
        Ok((status, text))
    }

    fn parse_response(status: StatusCode, path: &str, text: &str) -> Result<Value, String> {
        if !status.is_success() {
            return Err(format_org_http_error(status, path, text));
        }
        let trimmed = text.trim();
        if status == StatusCode::NO_CONTENT || trimmed.is_empty() {
            return Ok(json!({ "ok": true }));
        }
        serde_json::from_str::<Value>(trimmed)
            .map_err(|e| format!("org server returned unreadable JSON for {path}: {e}"))
    }

    pub(crate) fn v1_orgs_path(&self) -> String {
        "/v1/orgs".to_owned()
    }

    pub(crate) fn v1_org_path(&self, suffix: &str) -> String {
        format!("/v1/orgs/{}{suffix}", self.raw_org)
    }

    pub(crate) fn ee_org_path(&self, suffix: &str) -> String {
        format!("/ee/v1/orgs/{}{suffix}", self.raw_org)
    }
}

pub(crate) fn format_org_http_error(status: StatusCode, path: &str, body: &str) -> String {
    if let Ok(parsed) = serde_json::from_str::<Value>(body) {
        let code = parsed
            .get("error")
            .and_then(|e| e.as_str().or_else(|| e.get("code").and_then(Value::as_str)))
            .unwrap_or_default();
        let message = parsed
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| parsed.pointer("/error/message").and_then(Value::as_str))
            .map(str::trim)
            .filter(|m| !m.is_empty());

        if status == StatusCode::CONFLICT && code == "idp_managed_membership" {
            return "Group membership is managed by your identity provider (IdP-synced) and cannot be changed manually in Sikemux (409 idp_managed_membership). Update group membership in your IdP instead.".to_owned();
        }
        if let Some(msg) = message {
            return if code.is_empty() {
                format!("{msg} ({})", status.as_u16())
            } else {
                format!("{msg} ({} {code})", status.as_u16())
            };
        }
        if !code.is_empty() {
            return format!("Org server rejected {path} ({} {code})", status.as_u16());
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("Org server answered {status} for {path}")
    } else {
        format!("Org server answered {status} for {path}: {trimmed}")
    }
}

pub(crate) fn mask_email(email: &str) -> String {
    let trimmed = email.trim();
    let Some((local, domain)) = trimmed.split_once('@') else {
        return "[redacted]".to_owned();
    };
    let prefix: String = local.chars().take(1).collect();
    if prefix.is_empty() {
        format!("***@{domain}")
    } else {
        format!("{prefix}***@{domain}")
    }
}
