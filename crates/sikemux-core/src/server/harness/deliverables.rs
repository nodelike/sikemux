//! Universal deliverable inspection and public E2EE sharing for single workspace files and
//! multi-item deliverable sets (combining workspace files and kept artifacts under one link).

use std::collections::{HashMap, HashSet};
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
use super::pages::{
    resolve_server_for_existing_share, server_for_page_context, server_for_recorded_share,
    share_page_for_peer, stop_page_share, stop_page_share_by_id, try_share_url_for_recorded_server,
};
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::connection::blocking;
use crate::server::parts::Parts;
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::share::page::{PageShareAccess, PutError, Sharing};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, CoreError, CoreResult};

fn sources_from_stored(stored: &StoredDeliverableShare) -> Vec<ShareSource> {
    let mut sources: Vec<ShareSource> =
        sikemux_base::json::from_str::<Vec<Value>>(&stored.items_json)
            .ok()
            .map(|items| {
                items
                    .into_iter()
                    .filter_map(|item| match item.get("kind").and_then(Value::as_str) {
                        Some("file") => {
                            item.get("path")
                                .and_then(Value::as_str)
                                .map(|path| ShareSource::File {
                                    path: path.to_owned(),
                                    title: None,
                                })
                        }
                        Some("page") => {
                            item.get("id")
                                .and_then(Value::as_str)
                                .map(|id| ShareSource::Page {
                                    id: id.to_owned(),
                                    title: None,
                                })
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
    if sources.is_empty() {
        if let Some(path) = stored.target_key.strip_prefix("file:") {
            if !path.trim().is_empty() {
                sources.push(ShareSource::File {
                    path: path.to_owned(),
                    title: None,
                });
            }
        } else if let Some(id) = stored.target_key.strip_prefix("page:") {
            if !id.trim().is_empty() {
                sources.push(ShareSource::Page {
                    id: id.to_owned(),
                    title: None,
                });
            }
        }
    }
    sources
}

fn collect_page_contexts(
    index: &page_index::PageIndex,
    sources: &[ShareSource],
) -> HashMap<String, (String, String)> {
    let mut contexts = HashMap::new();
    for source in sources {
        if let ShareSource::Page { id, .. } = source {
            let trimmed = id.trim();
            if !trimmed.is_empty() && !contexts.contains_key(trimmed) {
                if let Some(shown) = index.shown_by(trimmed) {
                    contexts.insert(trimmed.to_owned(), shown);
                }
            }
        }
    }
    contexts
}

fn record_deliverable_server(
    chosen: &mut Option<Arc<ServerContext>>,
    server: Arc<ServerContext>,
) -> CoreResult<()> {
    if let Some(prev) = chosen {
        if prev.server_id != server.server_id {
            return Err(CoreError::from(
                "cannot combine deliverables from organizations on different servers into one share",
            ));
        }
    } else {
        *chosen = Some(server);
    }
    Ok(())
}

fn server_for_deliverable(
    core: &Core,
    path: Option<&str>,
    items: &[ShareSource],
    page_contexts: &HashMap<String, (String, String)>,
    explicit_org_id: Option<&str>,
) -> CoreResult<Arc<ServerContext>> {
    server_for_deliverable_for_peer(
        core,
        &crate::server::access::Peer::App,
        path,
        items,
        page_contexts,
        explicit_org_id,
    )
}

fn server_for_deliverable_for_peer(
    core: &Core,
    peer: &crate::server::access::Peer,
    path: Option<&str>,
    items: &[ShareSource],
    page_contexts: &HashMap<String, (String, String)>,
    explicit_org_id: Option<&str>,
) -> CoreResult<Arc<ServerContext>> {
    let mut chosen: Option<Arc<ServerContext>> = None;
    if let Some(org) = explicit_org_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let (server, _) = core
            .servers()
            .for_org_str(org)
            .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
        record_deliverable_server(&mut chosen, server)?;
    }
    let consider_path = |chosen: &mut Option<Arc<ServerContext>>, raw: &str| -> CoreResult<()> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let folder = core.workspaces().project_of(Path::new(trimmed));
        let candidate = if folder.is_empty() { trimmed } else { &folder };
        if crate::server::shares::boundary_org_id(core, candidate).is_none()
            && crate::server::shares::boundary_org_id(core, trimmed).is_none()
        {
            return Ok(());
        }
        let server = crate::server::shares::server_for_project(core, Path::new(candidate))?;
        record_deliverable_server(chosen, server)
    };
    if let Some(path) = path {
        consider_path(&mut chosen, path)?;
    }
    for item in items {
        match item {
            ShareSource::File { path, .. } => consider_path(&mut chosen, path)?,
            ShareSource::Page { id, .. } => {
                let trimmed = id.trim();
                if let Some((agent, project)) = page_contexts.get(trimmed) {
                    let agent_opt = (!agent.is_empty()).then_some(agent.as_str());
                    if crate::server::shares::caller_boundary_org(core, agent_opt, project)
                        .is_some()
                    {
                        let server =
                            crate::server::shares::server_for_caller(core, agent_opt, project)?;
                        record_deliverable_server(&mut chosen, server)?;
                    }
                }
            }
        }
    }
    match chosen {
        Some(server) => Ok(server),
        None => crate::server::shares::personal_server_for_peer(core, peer),
    }
}

fn deliverable_share_access(
    core: &Core,
    server: &ServerContext,
    items: &[ShareSource],
    page_contexts: &HashMap<String, (String, String)>,
    existing: Option<&StoredDeliverableShare>,
    params: &ShareDeliverableParams,
) -> CoreResult<PageShareAccess> {
    let mut boundary_org: Option<String> = None;
    let mut project_id: Option<String> = None;

    let explicit_level = match params
        .access_level
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(level @ ("public" | "org" | "project")) => Some(level.to_owned()),
        Some(other) => {
            return Err(CoreError::from(format!(
                "invalid access level '{other}': expected 'public' or 'org'"
            )));
        }
        None => None,
    };
    let explicit_org = params
        .org_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|org| {
            if org.contains('/') {
                server.raw_org_id(org)
            } else {
                Some(org.to_owned())
            }
        });
    let explicit_project = params
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    let record_org =
        |boundary_org: &mut Option<String>, raw_or_canonical: String| -> CoreResult<()> {
            let raw = if raw_or_canonical.contains('/') {
                server.raw_org_id(&raw_or_canonical)
            } else {
                let trimmed = raw_or_canonical.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            };
            let Some(raw) = raw else {
                return Ok(());
            };
            if let Some(prev) = boundary_org.as_deref() {
                if prev != raw {
                    return Err(CoreError::from(
                        "cannot combine deliverables from different organizations into one share",
                    ));
                }
            } else {
                *boundary_org = Some(raw);
            }
            Ok(())
        };

    let mut inspect_path = |raw: &str, agent: Option<&str>| -> CoreResult<()> {
        let trimmed = raw.trim();
        let candidate = if trimmed.is_empty() {
            String::new()
        } else {
            let folder = core.workspaces().project_of(Path::new(trimmed));
            if folder.is_empty() {
                trimmed.to_owned()
            } else {
                folder
            }
        };
        if let Some(org) =
            crate::server::shares::caller_boundary_org(core, agent, candidate.as_str())
        {
            record_org(&mut boundary_org, org)?;
        }
        if project_id.is_none() && !candidate.is_empty() {
            if let Some(link) = crate::server::shares::project_org_link(core, &candidate) {
                project_id = Some(link.org_project_id);
            }
        }
        Ok(())
    };

    for item in items {
        match item {
            ShareSource::File { path, .. } => inspect_path(path, None)?,
            ShareSource::Page { id, .. } => {
                if let Some((agent, project)) = page_contexts.get(id.trim()) {
                    inspect_path(project, (!agent.is_empty()).then_some(agent.as_str()))?;
                }
            }
        }
    }
    drop(inspect_path);

    if boundary_org.is_none() && !server.is_cloud() {
        if let Some(orgs) = server.account.orgs() {
            if let [only] = orgs.as_slice() {
                record_org(&mut boundary_org, only.id.clone())?;
            }
        }
    }

    let existing_access = existing
        .and_then(|stored| stored.access_level.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let existing_org = existing
        .and_then(|stored| stored.org_id.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let existing_project = existing
        .and_then(|stored| stored.project_id.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    let access_level = if let Some(level) = explicit_level {
        level
    } else if let Some(prev) = existing_access {
        prev
    } else if boundary_org.is_some() || !server.is_cloud() {
        "org".to_owned()
    } else {
        "public".to_owned()
    };
    let resolved_org = existing_org.or(explicit_org).or(boundary_org);
    let resolved_project = explicit_project.or(project_id).or(existing_project);

    Ok(PageShareAccess {
        access_level: Some(access_level),
        org_id: resolved_org,
        project_id: resolved_project,
    })
}

fn server_for_stored_deliverable(
    core: &Core,
    stored: &StoredDeliverableShare,
    page_contexts: &HashMap<String, (String, String)>,
) -> CoreResult<Arc<ServerContext>> {
    let sources = sources_from_stored(stored);
    server_for_recorded_share(
        core,
        stored.server_id.as_deref(),
        stored.app_origin.as_deref(),
        || {
            server_for_deliverable(
                core,
                None,
                &sources,
                page_contexts,
                stored.org_id.as_deref(),
            )
        },
    )
}

fn deliverable_has_boundary(
    core: &Core,
    items: &[ShareSource],
    page_contexts: &HashMap<String, (String, String)>,
) -> bool {
    for item in items {
        match item {
            ShareSource::File { path, .. } => {
                let trimmed = path.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let folder = core.workspaces().project_of(Path::new(trimmed));
                let candidate = if folder.is_empty() { trimmed } else { &folder };
                if crate::server::shares::boundary_org_id(core, candidate).is_some()
                    || crate::server::shares::boundary_org_id(core, trimmed).is_some()
                {
                    return true;
                }
            }
            ShareSource::Page { id, .. } => {
                if let Some((agent, project)) = page_contexts.get(id.trim()) {
                    if crate::server::shares::caller_boundary_org(
                        core,
                        (!agent.is_empty()).then_some(agent.as_str()),
                        project,
                    )
                    .is_some()
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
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

fn stored_to_view(
    core: &Core,
    stored: &StoredDeliverableShare,
    fallback_server: impl FnOnce() -> CoreResult<Arc<ServerContext>>,
) -> DeliverableShare {
    let resolved_url = try_share_url_for_recorded_server(
        core,
        stored.server_id.as_deref(),
        stored.app_origin.as_deref(),
        &stored.share_id,
        &stored.key,
        fallback_server,
    );
    let problem = if resolved_url.is_none() {
        stored
            .problem
            .clone()
            .or_else(|| Some("the server holding this shared link is not connected".to_owned()))
    } else {
        stored.problem.clone()
    };
    DeliverableShare {
        share_id: stored.share_id.clone(),
        url: resolved_url.unwrap_or_default(),
        title: stored.title.clone(),
        kind: stored.kind.clone(),
        item_count: stored.item_count,
        created_at: stored.created_at,
        updated_at: stored.updated_at,
        problem,
        access_level: stored.access_level.clone(),
        org_id: stored.org_id.clone(),
        project_id: stored.project_id.clone(),
    }
}

fn stored_to_view_on(server: &ServerContext, stored: &StoredDeliverableShare) -> DeliverableShare {
    DeliverableShare {
        share_id: stored.share_id.clone(),
        url: crate::server::share::page::url_on(server, &stored.share_id, &stored.key),
        title: stored.title.clone(),
        kind: stored.kind.clone(),
        item_count: stored.item_count,
        created_at: stored.created_at,
        updated_at: stored.updated_at,
        problem: stored.problem.clone(),
        access_level: stored.access_level.clone(),
        org_id: stored.org_id.clone(),
        project_id: stored.project_id.clone(),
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

struct InspectedPage {
    item: DeliverableRef,
    share_link: Option<page_index::Link>,
    shown_by: Option<(String, String)>,
}

fn inspect_page_ref(
    index: &page_index::PageIndex,
    dir: &Path,
    id: &str,
    title_override: Option<&str>,
) -> Result<InspectedPage, String> {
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
    let share_link = index.share_of(id).ok().flatten();
    let shown_by = index.shown_by(id);
    let size_label = sikemux_pages::format_bytes(size);
    Ok(InspectedPage {
        item: DeliverableRef {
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
            shared: None,
        },
        share_link,
        shown_by,
    })
}

fn page_link_to_deliverable_share(
    core: &Core,
    shown_by: Option<&(String, String)>,
    link: &page_index::Link,
    title: &str,
) -> DeliverableShare {
    let resolved_url = try_share_url_for_recorded_server(
        core,
        link.server_id.as_deref(),
        link.app_origin.as_deref(),
        &link.id,
        &link.key,
        || {
            server_for_page_context(
                core,
                shown_by
                    .map(|(_, project)| project.as_str())
                    .filter(|p| !p.is_empty()),
                shown_by
                    .map(|(agent, _)| agent.as_str())
                    .filter(|a| !a.is_empty()),
            )
        },
    );
    DeliverableShare {
        share_id: link.id.clone(),
        problem: resolved_url
            .is_none()
            .then(|| "the server holding this shared link is not connected".to_owned()),
        url: resolved_url.unwrap_or_default(),
        title: title.to_owned(),
        kind: "Artifact".to_owned(),
        item_count: 1,
        created_at: 0,
        updated_at: 0,
        access_level: link.access_level.clone(),
        org_id: link.org_id.clone(),
        project_id: link.project_id.clone(),
    }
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
    let title = params.title;
    let (raw_files, raw_pages, bundle_stored, page_contexts) = blocking(move || {
        let mut raw_files = Vec::with_capacity(params.paths.len());
        let mut raw_pages = Vec::with_capacity(params.page_ids.len());
        let mut sources = Vec::with_capacity(total);
        let mut page_contexts = HashMap::new();

        for path_str in &params.paths {
            let path = PathBuf::from(path_str);
            let inspected = sikemux_pages::inspect_file(&path).map_err(CoreError::from)?;
            let key = single_file_key(&path);
            let stored_share = index.deliverable_share_by_key(&key).ok().flatten();
            let item = DeliverableRef {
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
                shared: None,
            };
            raw_files.push((path_str.clone(), item, stored_share));
            sources.push(ShareSource::File {
                path: path_str.clone(),
                title: None,
            });
        }

        for id in &params.page_ids {
            let dir = dir
                .as_deref()
                .ok_or_else(|| CoreError::from("this core keeps no pages"))?;
            let trimmed = id.trim();
            let inspected =
                inspect_page_ref(&index, dir, trimmed, None).map_err(CoreError::from)?;
            if let Some(shown) = &inspected.shown_by {
                page_contexts.insert(trimmed.to_owned(), shown.clone());
            }
            raw_pages.push(inspected);
            sources.push(ShareSource::Page {
                id: trimmed.to_owned(),
                title: None,
            });
        }

        let bundle_stored = if sources.len() > 1 {
            target_key_for(&sources)
                .ok()
                .and_then(|key| index.deliverable_share_by_key(&key).ok().flatten())
        } else {
            None
        };
        if let Some(stored) = &bundle_stored {
            for (page_id, shown) in collect_page_contexts(&index, &sources_from_stored(stored)) {
                page_contexts.entry(page_id).or_insert(shown);
            }
        }

        Ok((raw_files, raw_pages, bundle_stored, page_contexts))
    })
    .await?;

    let mut items = Vec::with_capacity(total);
    for (path_str, mut item, stored_share) in raw_files {
        if let Some(stored) = stored_share {
            item.shared = Some(stored_to_view(core, &stored, || {
                server_for_deliverable(
                    core,
                    Some(&path_str),
                    &[],
                    &page_contexts,
                    stored.org_id.as_deref(),
                )
                .or_else(|_| server_for_stored_deliverable(core, &stored, &page_contexts))
            }));
        }
        items.push(item);
    }
    for InspectedPage {
        mut item,
        share_link,
        shown_by,
    } in raw_pages
    {
        if let Some(link) = share_link {
            item.shared = Some(page_link_to_deliverable_share(
                core,
                shown_by.as_ref(),
                &link,
                &item.name,
            ));
        }
        items.push(item);
    }

    let shared = if items.len() > 1 {
        bundle_stored.map(|stored| {
            stored_to_view(core, &stored, || {
                server_for_stored_deliverable(core, &stored, &page_contexts)
            })
        })
    } else {
        items.first().and_then(|item| item.shared.clone())
    };

    Ok(DeliverableSet {
        title,
        items,
        shared,
    })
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
    page_contexts: HashMap<String, (String, String)>,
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
    let mut page_contexts = HashMap::new();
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
                let InspectedPage {
                    item: mut view_ref,
                    shown_by,
                    ..
                } = inspect_page_ref(index, dir, id, title.as_deref())?;
                if let Some(shown) = shown_by {
                    page_contexts.insert(id.to_owned(), shown);
                }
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
        page_contexts,
        _temp_files: temp_files,
    })
}

/// Shares a single workspace deliverable file OR a multi-item bundle/set through one universal
/// permanent public E2EE `/p/<id>#<key>` link.
pub(crate) async fn share_deliverable(
    core: &Core,
    params: ShareDeliverableParams,
) -> CoreResult<DeliverableShareResult> {
    share_deliverable_for_peer(core, &crate::server::access::Peer::App, params).await
}

pub(crate) async fn share_deliverable_for_peer(
    core: &Core,
    peer: &crate::server::access::Peer,
    params: ShareDeliverableParams,
) -> CoreResult<DeliverableShareResult> {
    if params.items.is_empty() {
        return Err("shareDeliverable requires at least one item".into());
    }
    // Keep single-artifact sharing unified with `page_shares` so background version sync keeps working.
    if params.items.len() == 1 {
        if let Some(ShareSource::Page { id, title }) = params.items.first() {
            let page_share = share_page_for_peer(
                core,
                peer,
                SharePageParams {
                    id: id.clone(),
                    lifetime_ms: 0,
                    anyone: params.access_level.as_deref() == Some("public"),
                    told: params.told,
                    theme: String::new(),
                    share_id: params.share_id.clone(),
                    access_level: params.access_level.clone(),
                    org_id: params.org_id.clone(),
                    project_id: params.project_id.clone(),
                },
            )
            .await?;
            let dir = pages_dir(core)?;
            let index = core.harness().page_index.clone();
            let id_owned = id.clone();
            let title_override = title.clone();
            let InspectedPage {
                mut item,
                share_link: link,
                shown_by,
            } = blocking(move || {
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
                access_level: page_share.access_level,
                org_id: page_share.org_id,
                project_id: page_share.project_id,
            };
            item.shared = link
                .as_ref()
                .map(|l| page_link_to_deliverable_share(core, shown_by.as_ref(), l, &item.name))
                .or_else(|| Some(share.clone()));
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
                            let page_share = share_page_for_peer(
                                core,
                                peer,
                                SharePageParams {
                                    id: page_id.clone(),
                                    lifetime_ms: 0,
                                    anyone: params.access_level.as_deref() == Some("public"),
                                    told: params.told,
                                    theme: String::new(),
                                    share_id: None,
                                    access_level: params.access_level.clone(),
                                    org_id: params.org_id.clone(),
                                    project_id: params.project_id.clone(),
                                },
                            )
                            .await?;
                            let dir = pages_dir(core)?;
                            let index = core.harness().page_index.clone();
                            let title_override = title.clone().or_else(|| params.title.clone());
                            let InspectedPage {
                                mut item,
                                share_link: link,
                                shown_by,
                            } = blocking(move || {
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
                                access_level: page_share.access_level,
                                org_id: page_share.org_id,
                                project_id: page_share.project_id,
                            };
                            item.shared = link
                                .as_ref()
                                .map(|l| {
                                    page_link_to_deliverable_share(
                                        core,
                                        shown_by.as_ref(),
                                        l,
                                        &item.name,
                                    )
                                })
                                .or_else(|| Some(share.clone()));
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
    let (
        mut share_id,
        mut link_key,
        created_at,
        was_existing,
        was_explicit,
        existing_stored,
        existing_server,
    ) = if let Some(req_id) = requested_share_id {
        let index = core.harness().page_index.clone();
        let req_lookup = req_id.clone();
        let local = blocking(move || {
            if let Some(stored) = index
                .deliverable_share_by_id(&req_lookup)
                .map_err(CoreError::from)?
            {
                let id = stored.share_id.clone();
                let key = stored.key.clone();
                let created = stored.created_at;
                let srv = (stored.server_id.clone(), stored.app_origin.clone());
                return Ok(Some((id, key, created, Some(stored), srv)));
            }
            if let Some(link) = index.share_by_id(&req_lookup).map_err(CoreError::from)? {
                let srv = (link.server_id.clone(), link.app_origin.clone());
                return Ok(Some((link.id, link.key, now, None, srv)));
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
                    .map(|link| {
                        (
                            link.id,
                            link.key,
                            now,
                            None,
                            (link.server_id, link.app_origin),
                        )
                    })
                } else {
                    None
                }
            }
        };
        let Some((id, key, created, stored, srv)) = found else {
            return Err(format!(
                "share {req_id} was not found on this host or linked hosts; its encryption key is required to update it in place"
            )
            .into());
        };
        (id, key, created, true, true, stored, srv)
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
            Some(stored) => {
                let id = stored.share_id.clone();
                let key = stored.key.clone();
                let created = stored.created_at;
                let srv = (stored.server_id.clone(), stored.app_origin.clone());
                (id, key, created, true, false, Some(stored), srv)
            }
            None => {
                let (id, key) = crate::server::share::page::new_link()?;
                (id, key, now, false, false, None, (None, None))
            }
        }
    };

    let target_server = server_for_deliverable_for_peer(
        core,
        peer,
        None,
        &params.items,
        &bundle.page_contexts,
        params.org_id.as_deref(),
    )?;
    let has_boundary = deliverable_has_boundary(core, &params.items, &bundle.page_contexts)
        || params
            .org_id
            .as_deref()
            .is_some_and(|org| !org.trim().is_empty());
    let server = if was_existing {
        resolve_server_for_existing_share(
            core,
            target_server,
            has_boundary,
            existing_server.0.as_deref(),
            existing_server.1.as_deref(),
            &share_id,
        )?
    } else {
        target_server
    };
    let access = deliverable_share_access(
        core,
        &server,
        &params.items,
        &bundle.page_contexts,
        existing_stored.as_ref(),
        &params,
    )?;
    let upload_once = |id: String, key: String| {
        let server = server.clone();
        let access = access.clone();
        let title = bundle.title.clone();
        let kind = bundle.kind.clone();
        let html = bundle.primary_html.clone();
        let manifest_items = bundle.manifest_items.clone();
        let assets = bundle.assets.clone();
        let told = params.told && access.is_public();
        async move {
            let at = (id.as_str(), key.as_str());
            let sharing = Sharing {
                told,
                kind: Some(kind.clone()),
            };
            if assets.is_empty() {
                return crate::server::share::page::put_universal_inline_on_with_access(
                    &server,
                    at,
                    &title,
                    &kind,
                    &html,
                    &manifest_items,
                    &assets,
                    sharing,
                    &access,
                )
                .await;
            }
            match crate::server::share::page::put_universal_chunked_on_with_access(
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
                &access,
            )
            .await
            {
                Err(PutError::DirectUnavailable) => {
                    crate::server::share::page::put_universal_inline_on_with_access(
                        &server,
                        at,
                        &title,
                        &kind,
                        &html,
                        &manifest_items,
                        &assets,
                        sharing,
                        &access,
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
        told: params.told && access.is_public(),
        created_at,
        updated_at: now,
        problem: None,
        access_level: access.access_level.clone(),
        org_id: access.org_id.clone(),
        project_id: access.project_id.clone(),
        server_id: Some(server.server_id.as_str().to_owned()),
        app_origin: Some(server.app_origin()),
    };
    let share = stored_to_view_on(&server, &stored);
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

    let (
        share_id,
        stored_sources,
        page_contexts,
        stored_server_id,
        stored_app_origin,
        stored_org_id,
    ) = match stored {
        Some(record) => {
            let sources = sources_from_stored(&record);
            let index_ctx = core.harness().page_index.clone();
            let sources_for_ctx = sources.clone();
            let contexts =
                blocking(move || Ok(collect_page_contexts(&index_ctx, &sources_for_ctx)))
                    .await
                    .unwrap_or_default();
            (
                record.share_id,
                sources,
                contexts,
                record.server_id,
                record.app_origin,
                record.org_id,
            )
        }
        None => {
            if let Some(id) = params
                .share_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
            {
                let index_ctx = core.harness().page_index.clone();
                let items_for_ctx = params.items.clone();
                let contexts =
                    blocking(move || Ok(collect_page_contexts(&index_ctx, &items_for_ctx)))
                        .await
                        .unwrap_or_default();
                (id.to_owned(), Vec::new(), contexts, None, None, None)
            } else {
                return Ok(());
            }
        }
    };

    let sources = if params.items.is_empty() {
        &stored_sources
    } else {
        &params.items
    };
    let server = server_for_recorded_share(
        core,
        stored_server_id.as_deref(),
        stored_app_origin.as_deref(),
        || {
            server_for_deliverable(
                core,
                params.path.as_deref(),
                sources,
                &page_contexts,
                stored_org_id.as_deref(),
            )
        },
    )?;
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
    let (records, page_contexts) = blocking(move || {
        let all = index.list_deliverable_shares().map_err(CoreError::from)?;
        let filtered: Vec<StoredDeliverableShare> = all
            .into_iter()
            .filter(|record| {
                if filter.is_empty() {
                    return true;
                }
                let Ok(items) = sikemux_base::json::from_str::<Vec<Value>>(&record.items_json)
                else {
                    return false;
                };
                items.iter().any(|item| {
                    item.get("path")
                        .and_then(Value::as_str)
                        .is_some_and(|path| filter.contains(path))
                })
            })
            .collect();
        let mut contexts = HashMap::new();
        for record in &filtered {
            for (page_id, shown) in collect_page_contexts(&index, &sources_from_stored(record)) {
                contexts.entry(page_id).or_insert(shown);
            }
        }
        Ok((filtered, contexts))
    })
    .await?;

    Ok(records
        .into_iter()
        .map(|record| {
            stored_to_view(core, &record, || {
                server_for_stored_deliverable(core, &record, &page_contexts)
            })
        })
        .collect())
}
