//! Pure-Rust Office (XLSX, DOCX) and PDF read/write harness tool handlers (`doc.read`, `doc.write`).

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use sikemux_pages::office::{
    read_docx, read_pdf, read_xlsx, write_docx, write_xlsx, DocumentFormat, DocxReadOptions,
    DocxWriteRequest, PdfReadOptions, XlsxReadOptions, XlsxWriteRequest,
};

use crate::cli::protocol::HarnessRequest;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

fn is_single_normal_component(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn agent_scoped_temp_roots(core: &Core, agent_id: Option<&str>) -> Vec<PathBuf> {
    let Some(agent_id) = agent_id.filter(|id| is_single_normal_component(id)) else {
        return Vec::new();
    };
    let mut roots = Vec::new();
    let mut push_agent_dir = |parent_path: PathBuf| {
        if let Ok(parent) = sikemux_process::files::real_path(&parent_path) {
            if let Ok(agent_dir) = sikemux_process::files::real_path(parent.join(agent_id)) {
                if agent_dir.is_dir()
                    && agent_dir.starts_with(&parent)
                    && agent_dir != parent
                    && !roots.contains(&agent_dir)
                {
                    roots.push(agent_dir);
                }
            }
        }
    };
    if let Some(data_dir) = core
        .config()
        .data_dir
        .clone()
        .or_else(sikemux_process::paths::data_dir)
    {
        push_agent_dir(data_dir.join(sikemux_process::files::AGENT_TEMP_DIR));
    }
    if let Some(short_parent) = sikemux_process::files::short_agent_temp_parent() {
        push_agent_dir(short_parent);
    }
    roots
}

/// Resolves and confines a document read path. Returns `(real_path, in_project_roots)`.
/// Never grants blanket global `/tmp` or `$TMPDIR` access across agents/orgs; outside the project
/// repo only the calling agent's own temp folder (and, for non-org personal callers, the host's
/// held browser downloads folder `cache_dir/desk-downloads`) is readable, and reads outside the
/// project taint the session as untrusted.
fn resolve_confined_read_path(
    core: &Core,
    request: &HarnessRequest,
    raw_path: &str,
) -> Result<(PathBuf, bool), String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("path must name an existing document file".into());
    }
    let expanded = sikemux_process::paths::expand_home(trimmed);
    if expanded
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("document path must not contain '..' traversal".into());
    }

    let external_bound = request
        .agent_id
        .as_deref()
        .and_then(|id| core.space().taint().external_chat(id))
        .map(|taint| taint.bound_folder);

    let mut project_roots: Vec<PathBuf> = if let Some(ref bound) = external_bound {
        let real = sikemux_process::files::real_path(bound)
            .map_err(|error| format!("bound project folder is unavailable: {error}"))?;
        vec![real]
    } else {
        let mut roots = sikemux_pages::allowed_local_roots(&request.project, None, false);
        if let Some(cwd) = request
            .agent_id
            .as_deref()
            .and_then(|id| core.workspaces().agent(id))
            .map(|agent| agent.cwd)
        {
            if let Ok(real_cwd) = sikemux_process::files::real_path(&cwd) {
                if !roots.contains(&real_cwd) {
                    roots.push(real_cwd);
                }
            }
        }
        roots
    };
    project_roots.retain(|root| !root.as_os_str().is_empty());

    let mut extra_untrusted_roots: Vec<PathBuf> = Vec::new();
    if external_bound.is_none() {
        for temp_dir in agent_scoped_temp_roots(core, request.agent_id.as_deref()) {
            if !project_roots.contains(&temp_dir) && !extra_untrusted_roots.contains(&temp_dir) {
                extra_untrusted_roots.push(temp_dir);
            }
        }
        let caller_org = crate::server::shares::project_org(core, Path::new(&request.project))
            .or_else(|| {
                request
                    .agent_id
                    .as_deref()
                    .and_then(|id| core.workspaces().agent(id))
                    .and_then(|agent| crate::server::shares::project_org(core, &agent.cwd))
            });
        if caller_org.is_none() && !core.host_mode().is_org_shed() {
            if let Some(cache_dir) = sikemux_process::paths::cache_dir() {
                let downloads = cache_dir.join("desk-downloads");
                if let Ok(real_dl) = sikemux_process::files::real_path(&downloads) {
                    if !project_roots.contains(&real_dl)
                        && !extra_untrusted_roots.contains(&real_dl)
                    {
                        extra_untrusted_roots.push(real_dl);
                    }
                }
            }
        }
    }

    let candidate = if expanded.is_absolute() {
        expanded
    } else {
        let base = if let Some(ref bound) = external_bound {
            sikemux_process::files::real_path(bound)
        } else {
            sikemux_process::files::real_path(&request.project)
        }
        .map_err(|error| format!("project path is unavailable: {error}"))?;
        base.join(&expanded)
    };

    let real = sikemux_process::files::real_path(&candidate)
        .map_err(|error| format!("could not open document {}: {error}", candidate.display()))?;
    if !real.is_file() {
        return Err(format!("{} is not a regular file", real.display()));
    }
    let in_project = project_roots.iter().any(|root| real.starts_with(root));
    if !in_project
        && !extra_untrusted_roots
            .iter()
            .any(|root| real.starts_with(root))
    {
        return Err(
            "document path must resolve inside the project, this agent's temp folder, or desk downloads"
                .into(),
        );
    }
    Ok((real, in_project))
}

fn resolve_read_format(path: &Path, explicit: Option<&str>) -> Result<DocumentFormat, String> {
    let from_param = match explicit.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(DocumentFormat::from_ext(raw).ok_or_else(|| {
            format!("unsupported document format '{raw}' (use xlsx, docx, or pdf)")
        })?),
        None => None,
    };
    let from_path = DocumentFormat::from_path(path);
    match (from_param, from_path) {
        (Some(explicit_fmt), Some(ext_fmt)) if explicit_fmt != ext_fmt => Err(format!(
            "format '{}' does not match file extension '{}'",
            explicit_fmt.as_str(),
            ext_fmt.as_str()
        )),
        (Some(fmt), _) | (None, Some(fmt)) => Ok(fmt),
        (None, None) => Err(
            "could not infer document format from file extension; use .xlsx, .docx, or .pdf".into(),
        ),
    }
}

fn resolve_write_format(path: &Path, explicit: Option<&str>) -> Result<DocumentFormat, String> {
    let from_path = DocumentFormat::from_path(path)
        .ok_or_else(|| "document output path must end with .xlsx or .docx".to_owned())?;
    if !matches!(from_path, DocumentFormat::Xlsx | DocumentFormat::Docx) {
        return Err(
            "PDF writing is handled by page_export_pdf (WebKit vector PDF from HTML/Markdown or a browser tab); doc_write supports .xlsx and .docx"
                .into(),
        );
    }
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let explicit_fmt = DocumentFormat::from_ext(raw)
            .ok_or_else(|| format!("unsupported document format '{raw}' (use xlsx or docx)"))?;
        if explicit_fmt != from_path {
            return Err(format!(
                "format '{}' does not match file extension '{}'",
                explicit_fmt.as_str(),
                from_path.as_str()
            ));
        }
    }
    Ok(from_path)
}

pub(super) async fn tool_read(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let params = &request.params;
    let raw_path = params
        .get("path")
        .and_then(Value::as_str)
        .ok_or("path is required")?;
    let (path, in_project) = resolve_confined_read_path(core, request, raw_path)?;
    if !in_project {
        if let Some(agent_id) = request.agent_id.as_deref() {
            core.space().taint().mark_untrusted(agent_id, "doc.read");
        }
    }
    let format = resolve_read_format(&path, params.get("format").and_then(Value::as_str))?;

    let sheet = params
        .get("sheet")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let formulas = params
        .get("formulas")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let start_page = params
        .get("startPage")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let end_page = params
        .get("endPage")
        .and_then(Value::as_u64)
        .map(|n| n as usize);

    tokio::task::spawn_blocking(move || match format {
        DocumentFormat::Xlsx => {
            let mut opts = XlsxReadOptions {
                sheet,
                offset,
                formulas,
                ..Default::default()
            };
            if let Some(lim) = limit {
                opts.limit = lim;
            }
            let res = read_xlsx(&path, &opts)?;
            serde_json::to_value(res).map_err(|error| error.to_string())
        }
        DocumentFormat::Docx => {
            let mut opts = DocxReadOptions {
                offset,
                ..Default::default()
            };
            if let Some(lim) = limit {
                opts.limit = lim;
            }
            let res = read_docx(&path, &opts)?;
            serde_json::to_value(res).map_err(|error| error.to_string())
        }
        DocumentFormat::Pdf => {
            let mut opts = PdfReadOptions {
                start_page,
                end_page,
                offset,
                ..Default::default()
            };
            if let Some(lim) = limit {
                opts.limit = lim;
            }
            let res = read_pdf(&path, &opts)?;
            serde_json::to_value(res).map_err(|error| error.to_string())
        }
    })
    .await
    .map_err(|error| format!("doc_read worker failed: {error}"))?
}

pub(super) async fn tool_write(
    _core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let params = &request.params;
    let raw_path = params
        .get("path")
        .and_then(Value::as_str)
        .ok_or("path is required")?;
    let dest = sikemux_process::files::confine_output_path_for(
        &request.project,
        raw_path,
        "document output",
    )?;
    let format = resolve_write_format(&dest, params.get("format").and_then(Value::as_str))?;

    match format {
        DocumentFormat::Xlsx => {
            let write_req: XlsxWriteRequest = serde_json::from_value(params.clone())
                .map_err(|error| format!("invalid XLSX write arguments: {error}"))?;
            tokio::task::spawn_blocking(move || {
                let res = write_xlsx(&dest, &write_req)?;
                serde_json::to_value(res).map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| format!("doc_write worker failed: {error}"))?
        }
        DocumentFormat::Docx => {
            let write_req: DocxWriteRequest = serde_json::from_value(params.clone())
                .map_err(|error| format!("invalid DOCX write arguments: {error}"))?;
            tokio::task::spawn_blocking(move || {
                let res = write_docx(&dest, &write_req)?;
                serde_json::to_value(res).map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| format!("doc_write worker failed: {error}"))?
        }
        DocumentFormat::Pdf => Err(
            "PDF writing is handled by page_export_pdf (WebKit vector PDF from HTML/Markdown or a browser tab); doc_write supports .xlsx and .docx"
                .into(),
        ),
    }
}
