//! Google Drive v3 passive cited ingestion adapter (files/docs metadata + plain-text export).
//!
//! Security & ACL invariant:
//! - Private files (`shared == false`, or permissions restricted to owner/specific users without
//!   org domain or shared-drive grant) ALWAYS remain `AclScope::Personal` (`org_id = None`,
//!   `store_key = "personal"`). Private Drive files NEVER enter org scope!
//! - Shared Drive files (`drive_id.is_some()`) or domain/anyone-shared files map to
//!   `AclScope::Org` when an org is bound.

use std::future::Future;
use std::pin::Pin;

use serde::Deserialize;
use serde_json::json;

use super::{
    check_http_status, parse_rfc3339_ms, read_bounded_bytes, read_bounded_json, slug_token,
    MAX_API_JSON_BYTES, MAX_EXPORT_TEXT_BYTES,
};
use crate::server::saas_ingest::types::{
    AclPolicy, AclScope, AdapterError, NormalizedSaasRecord, SaasCitation, SaasConnectorKind,
    SaasIngestionAdapter, SyncBatch, SyncContext,
};

const DRIVE_API_BASE: &str = "https://www.googleapis.com/drive/v3";
const FILE_FIELDS: &str = "nextPageToken,files(id,name,mimeType,modifiedTime,webViewLink,shared,driveId,description,owners(displayName),permissions(type,role,emailAddress,domain))";

pub(crate) struct GoogleDriveAdapter;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveFilesListResp {
    #[serde(default)]
    files: Vec<DriveFile>,
    #[serde(default)]
    next_page_token: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DriveOwner {
    #[serde(default)]
    pub(crate) display_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DrivePermission {
    #[serde(rename = "type", default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) role: String,
    #[serde(default)]
    pub(crate) email_address: Option<String>,
    #[serde(default)]
    pub(crate) domain: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DriveFile {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) mime_type: String,
    #[serde(default)]
    pub(crate) modified_time: Option<String>,
    #[serde(default)]
    pub(crate) web_view_link: Option<String>,
    #[serde(default)]
    pub(crate) shared: bool,
    #[serde(default)]
    pub(crate) drive_id: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) owners: Vec<DriveOwner>,
    #[serde(default)]
    pub(crate) permissions: Vec<DrivePermission>,
}

fn export_mime_for(mime_type: &str) -> Option<&'static str> {
    match mime_type {
        "application/vnd.google-apps.document" | "application/vnd.google-apps.presentation" => {
            Some("text/plain")
        }
        "application/vnd.google-apps.spreadsheet" => Some("text/csv"),
        _ => None,
    }
}

fn is_direct_text_mime(mime_type: &str) -> bool {
    mime_type.starts_with("text/")
        || mime_type == "application/json"
        || mime_type == "application/xml"
}

pub(crate) fn derive_drive_acl(
    ctx: &SyncContext,
    file: &DriveFile,
) -> (AclPolicy, Option<String>, Option<String>, &'static str) {
    let workspace_domain = ctx
        .workspace_domain
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_org_wide_perm = file.drive_id.is_some()
        || (file.shared
            && file.permissions.iter().any(|p| {
                if p.role.eq_ignore_ascii_case("none") {
                    return false;
                }
                if p.kind == "anyone" {
                    return true;
                }
                if p.kind == "domain" {
                    return match (
                        workspace_domain,
                        p.domain.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                    ) {
                        (Some(want), Some(actual)) => actual.eq_ignore_ascii_case(want),
                        (None, _) => true,
                        (Some(_), None) => false,
                    };
                }
                false
            }));

    if has_org_wide_perm {
        if let Some(org) = ctx
            .default_org_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return (
                AclPolicy::org(org, [ctx.owner_principal.clone()]),
                Some(org.to_owned()),
                None,
                "org_shared",
            );
        }
    }

    // Fail-closed: private or direct-user-shared files NEVER enter org scope.
    let mut principals = vec![ctx.owner_principal.clone()];
    if file.shared {
        for perm in &file.permissions {
            if perm.kind == "user" && !perm.role.eq_ignore_ascii_case("none") {
                if let Some(email) = perm
                    .email_address
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    principals.push(format!("user:{}", email.to_ascii_lowercase()));
                }
            }
        }
    }
    let visibility = if file.shared && principals.len() > 1 {
        "direct_shared"
    } else {
        "private"
    };
    (
        AclPolicy::new(AclScope::Personal, principals),
        None,
        Some("personal".to_owned()),
        visibility,
    )
}

pub(crate) fn normalize_drive_file(
    ctx: &SyncContext,
    file: &DriveFile,
    exported_text: Option<&str>,
) -> Option<NormalizedSaasRecord> {
    if file.mime_type == "application/vnd.google-apps.folder" {
        return None;
    }
    let title = if file.name.trim().is_empty() {
        format!("Google Drive File {}", file.id)
    } else {
        file.name.trim().to_owned()
    };
    let canonical_url = file
        .web_view_link
        .clone()
        .unwrap_or_else(|| format!("https://drive.google.com/file/d/{}/view", file.id));
    let updated_at_ms = file
        .modified_time
        .as_deref()
        .and_then(parse_rfc3339_ms)
        .unwrap_or(0);
    let author = file
        .owners
        .first()
        .and_then(|o| o.display_name.clone())
        .filter(|s| !s.trim().is_empty());

    let (acl, org_id, target_store_key, visibility) = derive_drive_acl(ctx, file);

    let mut sections = vec![
        format!("Google Drive Document: {title}"),
        format!("MIME Type: {}", file.mime_type),
        format!("Visibility: {visibility}"),
        format!("URL: {canonical_url}"),
    ];
    if let Some(desc) = file
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sections.push(format!("Description: {desc}"));
    }
    if let Some(text) = exported_text.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(String::new());
        sections.push(text.to_owned());
    }

    let slug = slug_token(&title);
    let topic_key = format!("drive-{visibility}-{slug}");

    Some(NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::GoogleDrive,
            account_id: ctx.account_id.clone(),
            external_id: file.id.clone(),
            canonical_url,
            title: title.clone(),
            author,
            updated_at_ms,
        },
        kind: "google_drive_doc".to_owned(),
        body_text: sections.join("\n"),
        acl,
        target_store_key,
        org_id,
        topic_key,
        topic_title: format!("Google Drive: {title}"),
        triggers: vec![
            "google_drive".to_owned(),
            visibility.to_owned(),
            file.mime_type.clone(),
        ],
        summary_claim: Some(format!("Google Drive doc: {title}")),
        extra_metadata: json!({
            "fileId": file.id,
            "mimeType": file.mime_type,
            "shared": file.shared,
            "driveId": file.drive_id,
            "visibility": visibility,
            "modifiedTime": file.modified_time,
        }),
    })
}

impl SaasIngestionAdapter for GoogleDriveAdapter {
    fn connector(&self) -> SaasConnectorKind {
        SaasConnectorKind::GoogleDrive
    }

    fn fetch_incremental<'a>(
        &'a self,
        http: &'a reqwest::Client,
        ctx: &'a SyncContext,
    ) -> Pin<Box<dyn Future<Output = Result<SyncBatch, AdapterError>> + Send + 'a>> {
        Box::pin(async move {
            let base = ctx
                .api_base_override
                .as_deref()
                .unwrap_or(DRIVE_API_BASE)
                .trim_end_matches('/');
            let token = ctx.credential.expose();
            let max_items = ctx.max_items.clamp(1, 50);

            let query = match ctx
                .cursor
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(ts) => {
                    let safe_ts = ts.replace('\'', "");
                    format!("trashed = false and modifiedTime > '{safe_ts}'")
                }
                None => "trashed = false".to_owned(),
            };

            let resp = http
                .get(format!("{base}/files"))
                .bearer_auth(token)
                .query(&[
                    ("q", query.as_str()),
                    ("fields", FILE_FIELDS),
                    ("orderBy", "modifiedTime asc"),
                    ("pageSize", &max_items.to_string()),
                    ("supportsAllDrives", "true"),
                    ("includeItemsFromAllDrives", "true"),
                ])
                .send()
                .await
                .map_err(|e| {
                    AdapterError::Transient(format!("Google Drive files.list failed: {e}"))
                })?;
            let resp = check_http_status(resp, "Google Drive files.list").await?;
            let parsed: DriveFilesListResp =
                read_bounded_json(resp, "Google Drive files.list", MAX_API_JSON_BYTES).await?;

            let mut records = Vec::new();
            let mut newest_iso = ctx.cursor.clone();
            let mut newest_ms = ctx
                .cursor
                .as_deref()
                .and_then(parse_rfc3339_ms)
                .unwrap_or(0);

            for file in parsed.files {
                let exported_text = if let Some(export_mime) = export_mime_for(&file.mime_type) {
                    let exp_resp = http
                        .get(format!("{base}/files/{}/export", file.id))
                        .bearer_auth(token)
                        .query(&[("mimeType", export_mime)])
                        .send()
                        .await;
                    match exp_resp {
                        Ok(r) if r.status().is_success() => {
                            read_bounded_bytes(r, MAX_EXPORT_TEXT_BYTES)
                                .await
                                .ok()
                                .map(|b| String::from_utf8_lossy(&b).into_owned())
                        }
                        _ => None,
                    }
                } else if is_direct_text_mime(&file.mime_type) {
                    let media_resp = http
                        .get(format!("{base}/files/{}", file.id))
                        .bearer_auth(token)
                        .query(&[("alt", "media")])
                        .send()
                        .await;
                    match media_resp {
                        Ok(r) if r.status().is_success() => {
                            read_bounded_bytes(r, MAX_EXPORT_TEXT_BYTES)
                                .await
                                .ok()
                                .map(|b| String::from_utf8_lossy(&b).into_owned())
                        }
                        _ => None,
                    }
                } else {
                    None
                };

                if let Some(rec) = normalize_drive_file(ctx, &file, exported_text.as_deref()) {
                    if rec.citation.updated_at_ms >= newest_ms {
                        newest_ms = rec.citation.updated_at_ms;
                        if let Some(iso) = file.modified_time.clone() {
                            newest_iso = Some(iso);
                        }
                    }
                    records.push(rec);
                }
            }

            Ok(SyncBatch {
                records,
                next_cursor: newest_iso,
                has_more: parsed.next_page_token.is_some(),
            })
        })
    }
}
