use std::sync::atomic::Ordering;

use serde_json::json;
use sikemux_process::sync::Locked;
use tokio::task;

use super::discovery::{command_available, install_by_brew, install_gopls, server_command};
use super::documents::{
    change_document, change_document_incremental, open_document, restore_last_change,
};
use super::limits::{
    server_limit_error, validate_document_language_id, validate_document_path,
    validate_server_identity, MAX_LSP_PATH_BYTES, MAX_LSP_SERVERS,
};
use super::process::spawn_server;
use super::protocol::{parse_document_symbols, parse_locations, path_to_uri};
use super::registry::{
    live_server_exists, prepare_server_start, registry, schedule_idle_shutdown, server_for,
    server_keys_for_project, start_lock, PreparedServerStart,
};
use super::server::{shutdown_server, ServerKey};
use super::transport::{notify, request};
use super::types::{LspDocumentSymbol, LspKind, LspLocation, LspTextChange};
use super::{LspError, LspResult, Publish};

pub async fn lsp_languages() -> LspResult<Vec<String>> {
    task::spawn_blocking(super::discovery::server_languages)
        .await
        .map_err(|e| LspError::new(format!("join: {e}")))
}

pub async fn lsp_install_server(language: String) -> LspResult<String> {
    match language.as_str() {
        "go" => task::spawn_blocking(install_gopls)
            .await
            .map_err(|e| LspError::new(format!("join: {e}")))?,
        "java" => task::spawn_blocking(|| install_by_brew("jdtls", "jdtls"))
            .await
            .map_err(|e| LspError::new(format!("join: {e}")))?,
        "kotlin" => {
            task::spawn_blocking(|| install_by_brew("JetBrains/utils/kotlin-lsp", "kotlin-lsp"))
                .await
                .map_err(|e| LspError::new(format!("join: {e}")))?
        }
        _ => Err(LspError::new(format!(
            "no language-server installer configured for `{language}`"
        ))),
    }
}

pub async fn lsp_start(publish: Publish, project: String, language: String) -> LspResult<()> {
    validate_server_identity(&project, &language)?;
    let server_key = ServerKey::new(&project, &language);
    let idle_key = server_key.clone();
    // The initialize handshake blocks up to 20 s on slow servers, so it runs off the
    // async threads. The start lock spans admission, process initialization, and registry
    // insertion, making the cap a hard pre-spawn admission limit rather than an eventual backstop.
    let spawned =
        task::spawn_blocking(move || -> LspResult<Option<super::server::ServerHandle>> {
            let _guard = start_lock().locked();
            if live_server_exists(&server_key) {
                let existing = registry()
                    .locked()
                    .get(&server_key)
                    .filter(|server| !server.shutdown.load(Ordering::Acquire))
                    .cloned();
                if let Some(server) = existing {
                    server.idle_generation.fetch_add(1, Ordering::AcqRel);
                    return Ok(None);
                }
            }
            let (bin, args) = server_command(&language).ok_or_else(|| {
                LspError::new(format!("no language server configured for `{language}`"))
            })?;
            if !command_available(&bin) {
                return Err(LspError::missing(&language, &bin));
            }
            if prepare_server_start(&server_key)? == PreparedServerStart::Existing {
                return Ok(None);
            }

            let server = spawn_server(&project, &language, &bin, &args, publish)?;
            let insertion = {
                let mut registry = registry().locked();
                if registry.len() >= MAX_LSP_SERVERS {
                    Err(server_limit_error())
                } else {
                    registry.insert(server_key, server.clone());
                    Ok(())
                }
            };
            if let Err(error) = insertion {
                shutdown_server(server);
                return Err(error);
            }
            Ok(Some(server))
        })
        .await
        .map_err(|e| LspError::new(format!("join: {e}")))??;
    if let Some(server) = spawned {
        schedule_idle_shutdown(idle_key, server);
    }
    Ok(())
}

/// Shut every server owned by this project down. Called from the close-
/// session path so a long-running rust-analyzer doesn't hang around with
/// 500 MB resident after the user moves on. Idempotent.
pub async fn lsp_stop(project: String) -> LspResult<()> {
    if project.len() > MAX_LSP_PATH_BYTES {
        return Err(LspError::new(format!(
            "project path exceeds {MAX_LSP_PATH_BYTES} bytes"
        )));
    }
    // Serialize against start so a stop racing a 20-second initialize cannot
    // miss the process and let it appear in the registry after stop returns.
    task::spawn_blocking(move || -> LspResult<()> {
        let _guard = start_lock().locked();
        let to_kill = {
            let mut registry = registry().locked();
            server_keys_for_project(&registry, &project)
                .into_iter()
                .filter_map(|key| registry.remove(&key))
                .collect::<Vec<_>>()
        };
        for server in to_kill {
            shutdown_server(server);
        }
        Ok(())
    })
    .await
    .map_err(|e| LspError::new(format!("join: {e}")))?
}

pub async fn lsp_stop_prefix(old_root: std::path::PathBuf, old_worktrees: std::path::PathBuf) {
    let _ = task::spawn_blocking(move || {
        let _guard = start_lock().locked();
        let real_root = sikemux_process::files::real_path(&old_root).ok();
        let real_wt = sikemux_process::files::real_path(&old_worktrees).ok();
        let matches = |project: &str| {
            let path = std::path::Path::new(project);
            path.starts_with(&old_root)
                || path.starts_with(&old_worktrees)
                || real_root.as_deref().is_some_and(|r| path.starts_with(r))
                || real_wt.as_deref().is_some_and(|r| path.starts_with(r))
        };
        let to_kill = {
            let mut reg = registry().locked();
            let keys: Vec<ServerKey> = reg
                .keys()
                .filter(|key| matches(&key.project))
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|key| reg.remove(&key))
                .collect::<Vec<_>>()
        };
        for server in to_kill {
            shutdown_server(server);
        }
    })
    .await;
}

pub async fn lsp_open(
    project: String,
    language: String,
    path: String,
    content: String,
    language_id: Option<String>,
) -> LspResult<()> {
    validate_server_identity(&project, &language)?;
    validate_document_path(&path)?;
    if let Some(language_id) = language_id.as_deref() {
        validate_document_language_id(language_id)?;
    }
    let server =
        server_for(&project, &language).ok_or(LspError::new("server not started".into()))?;
    server
        .idle_generation
        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    task::spawn_blocking(move || {
        let language_id = language_id.unwrap_or(language);
        open_document(&server, &path, content, &language_id)
    })
    .await
    .map_err(|e| LspError::new(format!("join: {e}")))?
}

pub async fn lsp_change(
    project: String,
    language: String,
    path: String,
    content: String,
    version: u32,
) -> LspResult<()> {
    validate_server_identity(&project, &language)?;
    validate_document_path(&path)?;
    let server =
        server_for(&project, &language).ok_or(LspError::new("server not started".into()))?;
    task::spawn_blocking(move || change_document(&server, &path, content, version))
        .await
        .map_err(|e| LspError::new(format!("join: {e}")))?
}

pub async fn lsp_change_incremental(
    project: String,
    language: String,
    path: String,
    changes: Vec<LspTextChange>,
    version: u32,
) -> LspResult<()> {
    if changes.is_empty() {
        return Ok(());
    }
    validate_server_identity(&project, &language)?;
    validate_document_path(&path)?;
    let server =
        server_for(&project, &language).ok_or(LspError::new("server not started".into()))?;
    task::spawn_blocking(move || change_document_incremental(&server, &path, changes, version))
        .await
        .map_err(|e| LspError::new(format!("join: {e}")))?
}

pub async fn lsp_save(
    project: String,
    language: String,
    path: String,
    content: Option<String>,
) -> LspResult<()> {
    validate_server_identity(&project, &language)?;
    validate_document_path(&path)?;
    let Some(server) = server_for(&project, &language) else {
        return Ok(());
    };
    task::spawn_blocking(move || {
        let mut params = json!({ "textDocument": { "uri": path_to_uri(&path) } });
        if let (Some(text), Some(fields)) = (content, params.as_object_mut()) {
            fields.insert("text".to_owned(), json!(text));
        }
        notify(&server, "textDocument/didSave", params)
    })
    .await
    .map_err(|e| LspError::new(format!("join: {e}")))?
}

pub async fn lsp_close(project: String, language: String, path: String) -> LspResult<()> {
    validate_server_identity(&project, &language)?;
    validate_document_path(&path)?;
    let Some(server) = server_for(&project, &language) else {
        return Ok(());
    };
    let server_key = ServerKey::new(&project, &language);
    let idle_server = server.clone();
    let became_idle = task::spawn_blocking(move || -> LspResult<bool> {
        let mut documents = server.open_docs.locked();
        let Some(document) = documents.get(&path).copied() else {
            return Ok(false);
        };
        if document.refs > 1 {
            if let Some(document) = documents.get_mut(&path) {
                document.refs -= 1;
            }
            return Ok(false);
        }
        let mut last_change = server.last_change.locked();
        let previous_hash = last_change.remove(&path);
        documents.remove(&path);
        let result = notify(
            &server,
            "textDocument/didClose",
            json!({ "textDocument": { "uri": path_to_uri(&path) } }),
        );
        if let Err(error) = result {
            documents.insert(path.clone(), document);
            restore_last_change(&mut last_change, &path, previous_hash);
            return Err(error);
        }
        Ok(documents.is_empty())
    })
    .await
    .map_err(|e| LspError::new(format!("join: {e}")))??;
    if became_idle {
        schedule_idle_shutdown(server_key, idle_server);
    }
    Ok(())
}

pub async fn lsp_locations(
    project: String,
    language: String,
    path: String,
    line: u32,
    character: u32,
    kind: LspKind,
) -> LspResult<Vec<LspLocation>> {
    validate_server_identity(&project, &language)?;
    validate_document_path(&path)?;
    let server =
        server_for(&project, &language).ok_or(LspError::new("server not started".into()))?;
    let (method, with_context) = match kind {
        LspKind::Definition => ("textDocument/definition", false),
        LspKind::Declaration => ("textDocument/declaration", false),
        LspKind::TypeDefinition => ("textDocument/typeDefinition", false),
        LspKind::Implementation => ("textDocument/implementation", false),
        LspKind::References => ("textDocument/references", true),
    };
    let mut params = json!({
        "textDocument": { "uri": path_to_uri(&path) },
        "position": { "line": line, "character": character }
    });
    if let (true, Some(fields)) = (with_context, params.as_object_mut()) {
        fields.insert("context".to_owned(), json!({ "includeDeclaration": false }));
    }
    let result = task::spawn_blocking(move || request(&server, method, params))
        .await
        .map_err(|e| LspError::new(format!("join: {e}")))??;
    Ok(parse_locations(&result))
}

pub async fn lsp_document_symbols(
    project: String,
    language: String,
    path: String,
) -> LspResult<Vec<LspDocumentSymbol>> {
    validate_server_identity(&project, &language)?;
    validate_document_path(&path)?;
    let server =
        server_for(&project, &language).ok_or(LspError::new("server not started".into()))?;
    let params = json!({ "textDocument": { "uri": path_to_uri(&path) } });
    // Use the same bounded blocking request path as locations: shutdown drops
    // the response sender, and timeout removes the pending request in 4 s.
    let result =
        task::spawn_blocking(move || request(&server, "textDocument/documentSymbol", params))
            .await
            .map_err(|error| LspError::new(format!("join: {error}")))??;
    Ok(parse_document_symbols(&result))
}
