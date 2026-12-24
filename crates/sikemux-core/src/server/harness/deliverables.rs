//! Universal deliverable inspection and public E2EE sharing for single workspace files and
//! multi-item deliverable sets (combining workspace files and kept artifacts under one link).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sikemux_calls::harness::{
    DeliverableInfoParams, DeliverableShareResult, DeliverableSharesParams, PageParams,
    ShareDeliverableParams, SharePageParams, ShareSource, StopDeliverableShareParams,
};
use sikemux_pages::{DeliverableKind as PageDeliverableKind, ShareAsset};
use sikemux_process::clock::epoch_ms;
use sikemux_view::chat::{
    DeliverableKind, DeliverableMeta, DeliverableRef, DeliverableSet, DeliverableShare,
};

use super::page_index::{self, StoredDeliverableShare};
use super::pages::{share_page, stop_page_share, stop_page_share_by_id};
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::connection::blocking;
use crate::server::parts::Parts;
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::share::page::{PutError, Sharing};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, CoreError, CoreResult};

fn server_for_deliverable(
    core: &Core,
    path: Option<&str>,
    items: &[ShareSource],
) -> CoreResult<Arc<ServerContext>> {
    let mut chosen: Option<Arc<ServerContext>> = None;
    let mut consider_path = |raw: &str| -> CoreResult<()> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let folder = core.workspaces().project_of(Path::new(trimmed));
        if crate::server::shares::project_org(core, Path::new(&folder)).is_none() {
            return Ok(());
        }
        let server = crate::server::shares::server_for_project(core, Path::new(&folder))?;
        if let Some(prev) = &chosen {
            if prev.server_id != server.server_id {
                return Err(CoreError::from(
                    "cannot combine deliverables from organizations on different servers into one share",
                ));
            }
        } else {
            chosen = Some(server);
        }
        Ok(())
    };
    if let Some(path) = path {
        consider_path(path)?;
    }
    for item in items {
        if let ShareSource::File { path, .. } = item {
            consider_path(path)?;
        }
    }
    Ok(chosen.unwrap_or_else(|| core.servers().primary()))
}

const MAX_DELIVERABLE_ITEMS: usize = 64;
const MAX_INLINE_HTML_PREVIEW_BYTES: usize = 2 * 1024 * 1024;
const MAX_SINGLE_ASSET_BYTES: u64 = 512 * 1024 * 1024;

fn map_kind(kind: PageDeliverableKind) -> DeliverableKind {
    match kind {
        PageDeliverableKind::Workbook => DeliverableKind::Workbook,
        PageDeliverableKind::Deck => DeliverableKind::Deck,
        PageDeliverableKind::Pdf => DeliverableKind::Pdf,
        PageDeliverableKind::Document => DeliverableKind::Document,
        PageDeliverableKind::Image => DeliverableKind::Image,
        PageDeliverableKind::Table => DeliverableKind::Table,
        PageDeliverableKind::Markdown => DeliverableKind::Markdown,
        PageDeliverableKind::Html => DeliverableKind::Html,
        PageDeliverableKind::Artifact => DeliverableKind::Artifact,
        PageDeliverableKind::Code => DeliverableKind::Code,
        PageDeliverableKind::Audio => DeliverableKind::Audio,
        PageDeliverableKind::Video => DeliverableKind::Video,
        PageDeliverableKind::Archive => DeliverableKind::Archive,
        PageDeliverableKind::File => DeliverableKind::File,
    }
}

fn kind_as_str(kind: DeliverableKind) -> &'static str {
    match kind {
        DeliverableKind::Workbook => "workbook",
        DeliverableKind::Deck => "deck",
        DeliverableKind::Pdf => "pdf",
        DeliverableKind::Document => "document",
        DeliverableKind::Image => "image",
        DeliverableKind::Table => "table",
        DeliverableKind::Markdown => "markdown",
        DeliverableKind::Html => "html",
        DeliverableKind::Artifact => "artifact",
        DeliverableKind::Code => "code",
        DeliverableKind::Audio => "audio",
        DeliverableKind::Video => "video",
        DeliverableKind::Archive => "archive",
        DeliverableKind::File => "file",
    }
}

fn kind_label(kind: DeliverableKind) -> &'static str {
    match kind {
        DeliverableKind::Workbook => "Workbook",
        DeliverableKind::Deck => "Deck",
        DeliverableKind::Pdf => "PDF",
        DeliverableKind::Document => "Document",
        DeliverableKind::Image => "Image",
        DeliverableKind::Table => "Spreadsheet",
        DeliverableKind::Markdown => "Markdown",
        DeliverableKind::Html => "HTML",
        DeliverableKind::Artifact => "Artifact",
        DeliverableKind::Code => "Code",
        DeliverableKind::Audio => "Audio",
        DeliverableKind::Video => "Video",
        DeliverableKind::Archive => "Archive",
        DeliverableKind::File => "File",
    }
}

fn map_meta(meta: sikemux_pages::DeliverableMeta) -> DeliverableMeta {
    DeliverableMeta {
        sheets: meta.sheets,
        sheet_count: meta.sheet_count,
        slide_count: meta.slide_count,
        page_count: meta.page_count,
        row_count: meta.row_count,
        column_count: meta.column_count,
        width: meta.width,
        height: meta.height,
        line_count: meta.line_count,
        notes_stripped: meta.notes_stripped,
    }
}

fn canonical_path_string(path: &Path) -> String {
    sikemux_process::files::real_path(path)
        .unwrap_or_else(|_| path.to_owned())
        .to_string_lossy()
        .into_owned()
}

fn single_file_key(path: &Path) -> String {
    format!("file:{}", canonical_path_string(path))
}

fn target_key_for(sources: &[ShareSource]) -> Result<String, String> {
    if sources.is_empty() {
        return Err("at least one file or artifact is required".into());
    }
    if let [single] = sources {
        return match single {
            ShareSource::File { path, .. } => {
                let p = Path::new(path);
                if !p.is_absolute() {
                    return Err("path must be absolute".into());
                }
                Ok(single_file_key(p))
            }
            ShareSource::Page { id, .. } => Ok(format!("page:{}", id.trim())),
        };
    }
    let mut keys = Vec::with_capacity(sources.len());
    for source in sources {
        match source {
            ShareSource::File { path, .. } => {
                let p = Path::new(path);
                if !p.is_absolute() {
                    return Err("path must be absolute".into());
                }
                keys.push(single_file_key(p));
            }
            ShareSource::Page { id, .. } => {
                keys.push(format!("page:{}", id.trim()));
            }
        }
    }
    keys.sort();
    keys.dedup();
    let mut hasher = Sha256::new();
    for key in &keys {
        hasher.update(key.as_bytes());
        hasher.update(b"\n");
    }
    Ok(format!("bundle:{}", hex::encode(hasher.finalize())))
}

fn stored_to_view(stored: &StoredDeliverableShare) -> DeliverableShare {
    DeliverableShare {
        share_id: stored.share_id.clone(),
        url: crate::server::share::page::url(&stored.share_id, &stored.key),
        title: stored.title.clone(),
        kind: stored.kind.clone(),
        item_count: stored.item_count,
        created_at: stored.created_at,
        updated_at: stored.updated_at,
        problem: stored.problem.clone(),
    }
}

fn pages_dir(core: &Core) -> Result<PathBuf, CoreError> {
    let data_dir = core
        .config()
        .data_dir
        .clone()
        .ok_or("Pages need Sikemux's data folder, and this core was started without one")?;
    Ok(data_dir.join(crate::pages::FOLDER))
}

fn inspect_page_ref(
    index: &page_index::PageIndex,
    dir: &Path,
    id: &str,
    title_override: Option<&str>,
) -> Result<DeliverableRef, String> {
    if !crate::pages::is_page_id(id) {
        return Err(format!("{id} is not a valid 32-character page id"));
    }
    let page_path = crate::pages::page_file(dir, id)
        .ok_or_else(|| format!("artifact {id} is no longer kept"))?;
    let size = std::fs::metadata(&page_path)
        .map(|meta| meta.len())
        .unwrap_or(0);
    let title = title_override
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .or_else(|| index.title_of(id))
        .or_else(|| crate::pages::title(dir, id))
        .unwrap_or_else(|| "Artifact".to_owned());
    let shared = index
        .share_of(id)
        .ok()
        .flatten()
        .map(|link| DeliverableShare {
            share_id: link.id.clone(),
            url: crate::server::share::page::url(&link.id, &link.key),
            title: title.clone(),
            kind: "Artifact".to_owned(),
            item_count: 1,
            created_at: 0,
            updated_at: 0,
            problem: None,
        });
    let size_label = sikemux_pages::format_bytes(size);
    Ok(DeliverableRef {
        path: None,
        page_id: Some(id.to_owned()),
        name: title,
        kind: DeliverableKind::Artifact,
        mime: "text/html; charset=utf-8".to_owned(),
        extension: Some("html".to_owned()),
        size,
        summary: format!("Artifact · {size_label}"),
        short_summary: size_label,
        meta: DeliverableMeta::default(),
        shared,
    })
}

/// Inspects one or more workspace files and/or kept artifacts, attaching live metadata and any
/// active single-item or bundle share links.
pub(crate) async fn deliverable_info(
    core: &Core,
    params: DeliverableInfoParams,
) -> CoreResult<DeliverableSet> {
    let total = params.paths.len() + params.page_ids.len();
    if total == 0 {
        return Err("deliverableInfo requires at least one path or pageId".into());
    }
    if total > MAX_DELIVERABLE_ITEMS {
        return Err(format!(
            "at most {MAX_DELIVERABLE_ITEMS} deliverables can be inspected at once"
        )
        .into());
    }
    let dir = pages_dir(core).ok();
    let index = core.harness().page_index.clone();
    blocking(move || {
        let mut items = Vec::with_capacity(total);
        let mut sources = Vec::with_capacity(total);

        for path_str in &params.paths {
            let path = PathBuf::from(path_str);
            let inspected = sikemux_pages::inspect_file(&path).map_err(CoreError::from)?;
            let key = single_file_key(&path);
            let shared = index
                .deliverable_share_by_key(&key)
                .ok()
                .flatten()
                .map(|stored| stored_to_view(&stored));
            items.push(DeliverableRef {
                path: Some(canonical_path_string(&path)),
                page_id: None,
                name: inspected.name,
                kind: map_kind(inspected.kind),
                mime: inspected.mime,
                extension: inspected.extension,
                size: inspected.size,
                summary: inspected.summary,
                short_summary: inspected.short_summary,
                meta: map_meta(inspected.meta),
                shared,
            });
            sources.push(ShareSource::File {
                path: path_str.clone(),
                title: None,
            });
        }

        for id in &params.page_ids {
            let dir = dir
                .as_deref()
                .ok_or_else(|| CoreError::from("this core keeps no pages"))?;
            let item = inspect_page_ref(&index, dir, id.trim(), None).map_err(CoreError::from)?;
            items.push(item);
            sources.push(ShareSource::Page {
                id: id.trim().to_owned(),
                title: None,
            });
        }

        let shared = if sources.len() > 1 {
            target_key_for(&sources)
                .ok()
                .and_then(|key| index.deliverable_share_by_key(&key).ok().flatten())
                .map(|stored| stored_to_view(&stored))
        } else {
            items.first().and_then(|item| item.shared.clone())
        };

        Ok(DeliverableSet {
            title: params.title,
            items,
            shared,
        })
    })
    .await
}

struct PreparedBundle {
    target_key: String,
    title: String,
    kind: String,
    primary_html: String,
    manifest_items: Vec<Value>,
    view_items: Vec<DeliverableRef>,
    assets: Vec<ShareAsset>,
    stored_items_json: String,
    /// Temporary sanitized files (e.g. speaker-note-stripped PPTX copies) kept alive until upload completes.
    _temp_files: Vec<tempfile::NamedTempFile>,
}

fn prepare_bundle(
    index: &page_index::PageIndex,
    pages_folder: Option<&Path>,
    params: &ShareDeliverableParams,
) -> Result<PreparedBundle, String> {
    if params.items.is_empty() {
        return Err("shareDeliverable requires at least one file or artifact".into());
    }
    if params.items.len() > MAX_DELIVERABLE_ITEMS {
        return Err(format!(
            "at most {MAX_DELIVERABLE_ITEMS} items can be shared in one link"
        ));
    }

    let target_key = target_key_for(&params.items)?;
    let mut manifest_items = Vec::with_capacity(params.items.len());
    let mut view_items = Vec::with_capacity(params.items.len());
    let mut assets = Vec::new();
    let mut temp_files = Vec::new();
    let mut stored_sources = Vec::with_capacity(params.items.len());
    let mut primary_html = String::new();

    for (idx, source) in params.items.iter().enumerate() {
        let item_id = format!("item-{idx}");
        match source {
            ShareSource::File { path, title } => {
                let src_path = PathBuf::from(path);
                let inspected = sikemux_pages::inspect_file(&src_path)?;
                if inspected.size > MAX_SINGLE_ASSET_BYTES {
                    return Err(format!(
                        "{} exceeds the 512 MiB per-file share limit",
                        inspected.name
                    ));
                }
                let canonical = canonical_path_string(&src_path);
                let display_title = title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .unwrap_or(&inspected.name)
                    .to_owned();

                let mut meta = map_meta(inspected.meta);
                let mut upload_path = src_path.clone();
                let mut upload_size = inspected.size;

                // Never leak PPTX speaker notes in public shares.
                if params.strip_speaker_notes
                    && matches!(inspected.extension.as_deref(), Some("pptx"))
                {
                    let temp = tempfile::NamedTempFile::new()
                        .map_err(|error| format!("could not create staging file: {error}"))?;
                    if sikemux_pages::strip_pptx_speaker_notes(&src_path, temp.path())? {
                        upload_size = std::fs::metadata(temp.path())
                            .map_err(|error| format!("could not stat sanitized deck: {error}"))?
                            .len();
                        upload_path = temp.path().to_path_buf();
                        meta.notes_stripped = true;
                        temp_files.push(temp);
                    }
                }

                let asset_ref = format!("{item_id}/file");
                assets.push(ShareAsset {
                    reference: asset_ref.clone(),
                    path: upload_path,
                    mime: inspected.mime.clone(),
                    size: upload_size,
                });

                // Include sanitized preview HTML for small Markdown or HTML files so the web reader
                // can render them immediately without extra client parsers.
                let mut inline_html: Option<String> = None;
                if matches!(
                    inspected.kind,
                    PageDeliverableKind::Markdown | PageDeliverableKind::Html
                ) && inspected.size <= MAX_INLINE_HTML_PREVIEW_BYTES as u64
                {
                    if let Ok(built) = sikemux_pages::build(&src_path, None, None) {
                        let safe =
                            sikemux_pages::network_closed(&sikemux_pages::prepare(&built), &[]);
                        if safe.len() <= MAX_INLINE_HTML_PREVIEW_BYTES {
                            if idx == 0 && params.items.len() == 1 {
                                primary_html = safe.clone();
                            }
                            inline_html = Some(safe);
                        }
                    }
                }

                let view_kind = map_kind(inspected.kind);
                let mut item_json = json!({
                    "id": item_id,
                    "name": inspected.name,
                    "title": display_title,
                    "kind": kind_as_str(view_kind),
                    "mime": inspected.mime,
                    "size": upload_size,
                    "summary": inspected.summary,
                    "shortSummary": inspected.short_summary,
                    "assetRef": asset_ref,
                });
                if let Some(object) = item_json.as_object_mut() {
                    if let Some(ext) = &inspected.extension {
                        object.insert("extension".into(), json!(ext));
                    }
                    if let Some(html) = inline_html {
                        object.insert("html".into(), json!(html));
                    }
                    if !meta.is_empty() {
                        object.insert(
                            "meta".into(),
                            serde_json::to_value(&meta).unwrap_or_default(),
                        );
                    }
                }
                manifest_items.push(item_json);
                view_items.push(DeliverableRef {
                    path: Some(canonical.clone()),
                    page_id: None,
                    name: inspected.name,
                    kind: view_kind,
                    mime: inspected.mime,
                    extension: inspected.extension,
                    size: upload_size,
                    summary: inspected.summary,
                    short_summary: inspected.short_summary,
                    meta,
                    shared: None,
                });
                stored_sources.push(json!({ "kind": "file", "path": canonical }));
            }
            ShareSource::Page { id, title } => {
                let dir = pages_folder.ok_or_else(|| "this core keeps no pages".to_owned())?;
                let id = id.trim();
                let mut view_ref = inspect_page_ref(index, dir, id, title.as_deref())?;
                let prepared = sikemux_pages::prepare_for_share(
                    dir,
                    id,
                    sikemux_pages::MAX_SHARED_HTML_BYTES,
                )?;
                let mut html =
                    sikemux_pages::network_closed(&sikemux_pages::prepare(&prepared.html), &[]);
                for asset in prepared.assets {
                    let prefixed_ref = format!("{item_id}/{}", asset.reference);
                    html = html.replace(&asset.reference, &prefixed_ref);
                    assets.push(ShareAsset {
                        reference: prefixed_ref,
                        path: asset.path,
                        mime: asset.mime,
                        size: asset.size,
                    });
                }
                let html_size = html.len() as u64;
                let size_label = sikemux_pages::format_bytes(html_size);
                view_ref.size = html_size;
                view_ref.summary = format!("Artifact · {size_label}");
                view_ref.short_summary = size_label;

                if idx == 0 && params.items.len() == 1 {
                    primary_html = html.clone();
                }

                let item_json = json!({
                    "id": item_id,
                    "name": view_ref.name,
                    "title": view_ref.name,
                    "kind": "artifact",
                    "mime": "text/html; charset=utf-8",
                    "extension": "html",
                    "size": html_size,
                    "summary": view_ref.summary,
                    "shortSummary": view_ref.short_summary,
                    "html": html,
                });
                manifest_items.push(item_json);
                view_items.push(view_ref);
                stored_sources.push(json!({ "kind": "page", "id": id }));
            }
        }
    }

    let count = view_items.len();
    let title = params
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if count == 1 {
                view_items
                    .first()
                    .map(|item| item.name.clone())
                    .unwrap_or_else(|| "Shared file".to_owned())
            } else {
                format!("{count} files")
            }
        });
    let kind = if count == 1 {
        view_items
            .first()
            .map(|item| kind_label(item.kind).to_owned())
            .unwrap_or_else(|| "File".to_owned())
    } else {
        format!("{count} files")
    };
    let stored_items_json =
        serde_json::to_string(&stored_sources).unwrap_or_else(|_| "[]".to_owned());

    Ok(PreparedBundle {
        target_key,
        title,
        kind,
        primary_html,
        manifest_items,
        view_items,
        assets,
        stored_items_json,
        _temp_files: temp_files,
    })
}

/// Shares a single workspace deliverable file OR a multi-item bundle/set through one universal
/// permanent public E2EE `/p/<id>#<key>` link.
pub(crate) async fn share_deliverable(
    core: &Core,
    params: ShareDeliverableParams,
) -> CoreResult<DeliverableShareResult> {
    if params.items.is_empty() {
        return Err("shareDeliverable requires at least one item".into());
    }
    // Keep single-artifact sharing unified with `page_shares` so background version sync keeps working.
    if params.items.len() == 1 {
        if let Some(ShareSource::Page { id, title }) = params.items.first() {
            let page_share = share_page(
                core,
                SharePageParams {
                    id: id.clone(),
                    lifetime_ms: 0,
                    anyone: true,
                    told: params.told,
                    theme: String::new(),
                    share_id: params.share_id.clone(),
                },
            )
            .await?;
            let dir = pages_dir(core)?;
            let index = core.harness().page_index.clone();
            let id_owned = id.clone();
            let title_override = title.clone();
            let item = blocking(move || {
                inspect_page_ref(&index, &dir, &id_owned, title_override.as_deref())
                    .map_err(CoreError::from)
            })
            .await?;
            let share_id = page_share
                .url
                .rsplit("/p/")
                .next()
                .and_then(|rest| rest.split('#').next())
                .unwrap_or_default()
                .to_owned();
            let now = epoch_ms();
            let share = DeliverableShare {
                share_id,
                url: page_share.url,
                title: item.name.clone(),
                kind: "Artifact".to_owned(),
                item_count: 1,
                created_at: now,
                updated_at: now,
                problem: page_share.problem,
            };
            return Ok(DeliverableShareResult {
                share,
                items: vec![item],
            });
        }
        if params
            .share_id
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            if let Some(ShareSource::File { path, title }) = params.items.first() {
                let src_path = PathBuf::from(path);
                if src_path.is_absolute() && sikemux_pages::is_artifact_source(&src_path) {
                    if let Ok(dir) = pages_dir(core) {
                        let index = core.harness().page_index.clone();
                        let canonical = canonical_path_string(&src_path);
                        let file_key = format!("file:{canonical}");
                        let matched_page = blocking(move || {
                            if index
                                .deliverable_share_by_key(&file_key)
                                .map_err(CoreError::from)?
                                .is_some()
                            {
                                return Ok(None);
                            }
                            for (page_id, _) in
                                index.shared_latest_pages().map_err(CoreError::from)?
                            {
                                let Some(recorded) = std::fs::read_to_string(
                                    crate::pages::source_file(&dir, &page_id),
                                )
                                .ok()
                                .map(|s| s.trim().to_owned())
                                .filter(|s| !s.is_empty()) else {
                                    continue;
                                };
                                if canonical_path_string(Path::new(&recorded)) == canonical {
                                    let _ =
                                        crate::pages::overwrite(&dir, &page_id, &src_path, None);
                                    return Ok(Some(page_id));
                                }
                            }
                            Ok(None)
                        })
                        .await?;
                        if let Some(page_id) = matched_page {
                            let page_share = share_page(
                                core,
                                SharePageParams {
                                    id: page_id.clone(),
                                    lifetime_ms: 0,
                                    anyone: true,
                                    told: params.told,
                                    theme: String::new(),
                                    share_id: None,
                                },
                            )
                            .await?;
                            let dir = pages_dir(core)?;
                            let index = core.harness().page_index.clone();
                            let title_override = title.clone().or_else(|| params.title.clone());
                            let item = blocking(move || {
                                inspect_page_ref(&index, &dir, &page_id, title_override.as_deref())
                                    .map_err(CoreError::from)
                            })
                            .await?;
                            let share_id = page_share
                                .url
                                .rsplit("/p/")
                                .next()
                                .and_then(|rest| rest.split('#').next())
                                .unwrap_or_default()
                                .to_owned();
                            let now = epoch_ms();
                            let share = DeliverableShare {
                                share_id,
                                url: page_share.url,
                                title: item.name.clone(),
                                kind: "Artifact".to_owned(),
                                item_count: 1,
                                created_at: now,
                                updated_at: now,
                                problem: page_share.problem,
                            };
                            return Ok(DeliverableShareResult {
                                share,
                                items: vec![item],
                            });
                        }
                    }
                }
            }
        }
    }

    let pages_folder = pages_dir(core).ok();
    let index = core.harness().page_index.clone();
    let params_for_prep = params.clone();
    let bundle = blocking(move || {
        prepare_bundle(&index, pages_folder.as_deref(), &params_for_prep).map_err(CoreError::from)
    })
    .await?;

    let requested_share_id = params
        .share_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let now = epoch_ms();
    let (mut share_id, mut link_key, created_at, was_existing, was_explicit) = if let Some(req_id) =
        requested_share_id
    {
        let index = core.harness().page_index.clone();
        let req_lookup = req_id.clone();
        let local = blocking(move || {
            if let Some(stored) = index
                .deliverable_share_by_id(&req_lookup)
                .map_err(CoreError::from)?
            {
                return Ok(Some((stored.share_id, stored.key, stored.created_at)));
            }
            if let Some(link) = index.share_by_id(&req_lookup).map_err(CoreError::from)? {
                return Ok(Some((link.id, link.key, now)));
            }
            Ok(None)
        })
        .await?;
        let found = match local {
            Some(found) => Some(found),
            None => {
                if let Some(arc) = core.arc() {
                    crate::server::hosts::pages::find_share_elsewhere(
                        &arc,
                        crate::server::hosts::pages::FindPageShareParams {
                            share_id: Some(req_id.clone()),
                            ..Default::default()
                        },
                    )
                    .await
                    .map(|link| (link.id, link.key, now))
                } else {
                    None
                }
            }
        };
        let Some((id, key, created)) = found else {
            return Err(format!(
                    "share {req_id} was not found on this host or linked hosts; its encryption key is required to update it in place"
                )
                .into());
        };
        (id, key, created, true, true)
    } else {
        let index = core.harness().page_index.clone();
        let key_lookup = bundle.target_key.clone();
        let existing = blocking(move || {
            index
                .deliverable_share_by_key(&key_lookup)
                .map_err(CoreError::from)
        })
        .await?;
        match existing {
            Some(stored) => (stored.share_id, stored.key, stored.created_at, true, false),
            None => {
                let (id, key) = crate::server::share::page::new_link()?;
                (id, key, now, false, false)
            }
        }
    };

    let server = server_for_deliverable(core, None, &params.items)?;
    let upload_once = |id: String, key: String| {
        let server = server.clone();
        let title = bundle.title.clone();
        let kind = bundle.kind.clone();
        let html = bundle.primary_html.clone();
        let manifest_items = bundle.manifest_items.clone();
        let assets = bundle.assets.clone();
        let told = params.told;
        async move {
            let at = (id.as_str(), key.as_str());
            let sharing = Sharing {
                told,
                kind: Some(kind.clone()),
            };
            if assets.is_empty() {
                return crate::server::share::page::put_universal_inline_on(
                    &server,
                    at,
                    &title,
                    &kind,
                    &html,
                    &manifest_items,
                    &assets,
                    sharing,
                )
                .await;
            }
            match crate::server::share::page::put_universal_chunked_on(
                &server,
                at,
                &title,
                &kind,
                &html,
                &manifest_items,
                &assets,
                Sharing {
                    told,
                    kind: Some(kind.clone()),
                },
            )
            .await
            {
                Err(PutError::DirectUnavailable) => {
                    crate::server::share::page::put_universal_inline_on(
                        &server,
                        at,
                        &title,
                        &kind,
                        &html,
                        &manifest_items,
                        &assets,
                        sharing,
                    )
                    .await
                }
                other => other,
            }
        }
    };

    match upload_once(share_id.clone(), link_key.clone()).await {
        Ok(()) => {}
        Err(PutError::Ended) if was_existing && !was_explicit => {
            // Link was previously ended on the server; mint a fresh link and retry once.
            let old_id = share_id.clone();
            let index_drop = core.harness().page_index.clone();
            let _ = blocking(move || {
                index_drop
                    .delete_deliverable_share_by_id(&old_id)
                    .map_err(CoreError::from)
            })
            .await;
            let (new_id, new_key) = crate::server::share::page::new_link()?;
            share_id = new_id;
            link_key = new_key;
            upload_once(share_id.clone(), link_key.clone()).await?;
        }
        Err(PutError::Ended) if was_explicit => {
            let old_id = share_id.clone();
            let index_drop = core.harness().page_index.clone();
            let _ = blocking(move || {
                let _ = index_drop.delete_deliverable_share_by_id(&old_id);
                let _ = index_drop.drop_share(&old_id);
                Ok(())
            })
            .await;
            core.changed(What::Read(Topic::Pages));
            return Err(PutError::Ended.into());
        }
        Err(error) => return Err(error.into()),
    }

    let stored = StoredDeliverableShare {
        target_key: bundle.target_key,
        share_id: share_id.clone(),
        key: link_key.clone(),
        title: bundle.title.clone(),
        kind: bundle.kind.clone(),
        item_count: bundle.view_items.len() as u32,
        items_json: bundle.stored_items_json,
        told: params.told,
        created_at,
        updated_at: now,
        problem: None,
    };
    let mut share = stored_to_view(&stored);
    share.url = crate::server::share::page::url_on(&server, &stored.share_id, &stored.key);
    let index_save = core.harness().page_index.clone();
    blocking(move || {
        index_save
            .upsert_deliverable_share(&stored)
            .map_err(CoreError::from)
    })
    .await?;

    core.changed(What::Read(Topic::Pages));

    let mut items = bundle.view_items;
    if items.len() == 1 {
        if let Some(first) = items.first_mut() {
            first.shared = Some(share.clone());
        }
    }
    Ok(DeliverableShareResult { share, items })
}

/// Stops sharing a deliverable file, bundle, or link by `shareId`, `path`, or `items`.
pub(crate) async fn stop_deliverable_share(
    core: &Core,
    params: StopDeliverableShareParams,
) -> CoreResult<()> {
    let explicit_share_id = params
        .share_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if explicit_share_id.is_none() && params.items.len() == 1 {
        if let Some(ShareSource::Page { id, .. }) = params.items.first() {
            return stop_page_share(core, PageParams::new(id)).await;
        }
    }
    let index = core.harness().page_index.clone();
    let stored = if let Some(share_id) = explicit_share_id {
        let id = share_id.to_owned();
        let found =
            blocking(move || index.deliverable_share_by_id(&id).map_err(CoreError::from)).await?;
        if found.is_none() && stop_page_share_by_id(core, share_id).await? {
            return Ok(());
        }
        found
    } else if let Some(path) = params
        .path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        let key = single_file_key(Path::new(path));
        blocking(move || {
            index
                .deliverable_share_by_key(&key)
                .map_err(CoreError::from)
        })
        .await?
    } else if !params.items.is_empty() {
        let key = target_key_for(&params.items).map_err(CoreError::from)?;
        blocking(move || {
            index
                .deliverable_share_by_key(&key)
                .map_err(CoreError::from)
        })
        .await?
    } else {
        return Err("stopDeliverableShare requires shareId, path, or items".into());
    };

    let share_id = match stored {
        Some(record) => record.share_id,
        None => {
            if let Some(id) = params
                .share_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
            {
                id.to_owned()
            } else {
                return Ok(());
            }
        }
    };

    let server = server_for_deliverable(core, None, &params.items)?;
    crate::server::share::page::delete_on(&server, &share_id).await?;
    let index_del = core.harness().page_index.clone();
    let id_del = share_id.clone();
    blocking(move || {
        index_del
            .delete_deliverable_share_by_id(&id_del)
            .map(drop)
            .map_err(CoreError::from)
    })
    .await?;
    core.changed(What::Read(Topic::Pages));
    Ok(())
}

/// Lists active deliverable and bundle shares, optionally filtered to shares referencing any of
/// `params.paths`.
pub(crate) async fn deliverable_shares(
    core: &Core,
    params: DeliverableSharesParams,
) -> CoreResult<Vec<DeliverableShare>> {
    let index = core.harness().page_index.clone();
    let filter: HashSet<String> = params
        .paths
        .iter()
        .map(|p| canonical_path_string(Path::new(p)))
        .collect();
    blocking(move || {
        let all = index.list_deliverable_shares().map_err(CoreError::from)?;
        let out = all
            .into_iter()
            .filter(|record| {
                if filter.is_empty() {
                    return true;
                }
                let Ok(items) = serde_json::from_str::<Vec<Value>>(&record.items_json) else {
                    return false;
                };
                items.iter().any(|item| {
                    item.get("path")
                        .and_then(Value::as_str)
                        .is_some_and(|path| filter.contains(path))
                })
            })
            .map(|record| stored_to_view(&record))
            .collect();
        Ok(out)
    })
    .await
}
