//! Browser page interaction, script evaluation, state reading, and screenshot helpers.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Map, Value};
use sikemux_base::cli::protocol::BROWSER_PICTURE_METHOD;
use sikemux_process::sync::Locked;

use super::target::*;
use super::vault::{is_vault_ref, AgentProfileInfo, ResolveVault, VaultResolved};
use super::wait::arrived;
use super::{
    requested_tab, AROUND_CHARS, FULL_PAGE_SHOT_TIMEOUT, LOAD_TIMEOUT, MAX_PAGE_HEIGHT,
    MAX_READ_CHARS, MAX_SCRIPT_RESULT, NARROW_VIEWPORT, NAV_START_WAIT, NO_HELPER,
    SCREENSHOT_PREPARE_TIMEOUT, SCREENSHOT_WAKE_MS, SCRIPT_RAN_OUT, SETTLE_FRAME_MS,
    SETTLE_TIMEOUT,
};
use crate::manager::{remove_staged_file, BrowserManager};
use crate::native::{self, EVAL_TIMEOUT};
use crate::{Tab, BLANK_URL, PAGE_SCRIPT, RECORDS_SCRIPT};

pub(super) async fn select_option(
    manager: &BrowserManager,
    agent_id: &str,
    vault: Option<&ResolveVault>,
    params: &Value,
) -> Result<Value, String> {
    let req_tab = requested_tab(params);
    let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
    let raw_value = params
        .get("value")
        .or_else(|| params.get("option"))
        .cloned()
        .filter(|v| !v.is_null())
        .ok_or("value is required")?;
    let (value, blind_ref, blind_masked, blind_sensitive) = if let Some(raw_str) =
        raw_value.as_str().filter(|s| is_vault_ref(s))
    {
        let resolver = vault.ok_or("Vault blind-fill is unavailable on this host")?;
        let page_url = manager
            .page(agent_id, &tab_id)
            .map(|page| page.url)
            .unwrap_or_default();
        let resolved = resolver(
            raw_str.trim().to_owned(),
            page_url,
            "browser.select".to_owned(),
            false,
        )
        .await?;
        let (resolved_value, masked_label, redaction_tokens, sensitive) = match resolved {
            VaultResolved::Text {
                value,
                masked_label,
                redaction_tokens,
                sensitive,
            } => (value, masked_label, redaction_tokens, sensitive),
            VaultResolved::File { staged_path, .. } => {
                remove_staged_file(&staged_path);
                return Err(format!(
                        "{raw_str} is a Vault document; use browser_upload or vault_fill on a file input"
                    ));
            }
            VaultResolved::Credentials { .. } => {
                return Err(format!(
                        "{raw_str} is a Vault credentials entry; specify a field like {raw_str}.username"
                    ));
            }
        };
        if sensitive {
            manager.record_blind_secrets(&tab_id, &redaction_tokens);
        }
        (
            json!(resolved_value),
            Some(raw_str.trim().to_owned()),
            Some(masked_label),
            sensitive,
        )
    } else {
        (raw_value, None, None, false)
    };
    let mut at = serde_json::Map::new();
    if let Some(index) = params.get("index").and_then(Value::as_u64) {
        at.insert("index".into(), json!(index));
    }
    if let Some(selector) = params.get("selector").and_then(Value::as_str) {
        at.insert("selector".into(), json!(selector));
    }
    if let Some(field) = params.get("field").and_then(Value::as_str) {
        at.insert("field".into(), json!(field));
    } else if let Some(text) = params.get("text").and_then(Value::as_str) {
        at.insert("text".into(), json!(text));
    }
    if at.is_empty() {
        return Err("pass index, selector, or field to identify the <select>".into());
    }
    let at = Value::Object(at);
    let mut picked = call_when_shown(&view, "select", &[at, value]).await?;
    call_page_settle_tab(manager, &tab_id, &view).await;
    let _ = manager
        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
        .await;
    put(&mut picked, "tabId", json!(tab_id));
    if let Some(ref vref) = blind_ref {
        put(&mut picked, "blindFilled", json!(true));
        put(&mut picked, "vaultRef", json!(vref));
        if blind_sensitive {
            put(
                &mut picked,
                "value",
                json!(blind_masked.as_deref().unwrap_or("••••••••")),
            );
        }
    }
    merge(
        picked,
        report(manager, agent_id, &tab_id, params, false).await?,
    )
}

pub(super) async fn download_asset(
    manager: &BrowserManager,
    agent_id: &str,
    params: &Value,
) -> Result<Value, String> {
    let req_tab = requested_tab(params);
    let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
    let raw_url = params
        .get("url")
        .and_then(Value::as_str)
        .ok_or("url is required")?;
    let base = manager.page(agent_id, &tab_id).map(|page| page.url);
    let parsed = crate::downloads::validate_download_url(raw_url, base.as_deref())?;
    let filename = params
        .get("filename")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let dir = manager
        .held_downloads_dir()
        .ok_or("no download folder is available")?;

    let asset = if parsed.scheme() == "blob" {
        download_via_page_fetch(&view, &parsed, &dir, filename.as_deref()).await?
    } else if let Some(native_result) = native::download_asset(
        &view,
        parsed.as_str(),
        dir.clone(),
        filename.clone(),
        crate::downloads::MAX_DOWNLOAD_BYTES,
    )
    .await
    {
        native_result?
    } else {
        download_via_page_fetch(&view, &parsed, &dir, filename.as_deref()).await?
    };

    manager.note_download(
        agent_id,
        &tab_id,
        parsed.as_str(),
        &asset.path,
        crate::DownloadState::Finished,
        false,
    );
    Ok(json!({
        "tabId": tab_id,
        "path": asset.path.to_string_lossy(),
        "mimeType": asset.mime_type,
        "bytes": asset.bytes,
    }))
}

pub(super) async fn download_via_page_fetch(
    view: &Tab,
    url: &url::Url,
    dir: &std::path::Path,
    filename: Option<&str>,
) -> Result<crate::downloads::DownloadedAsset, String> {
    let url_json = serde_json::to_string(url.as_str()).map_err(|error| error.to_string())?;
    let max_bytes = crate::downloads::MAX_IN_PAGE_DOWNLOAD_BYTES;
    let body = format!(
        r#"const res = await fetch({url_json}, {{ method: "GET", credentials: "include" }});
if (!res.ok) throw new Error("download failed with HTTP " + res.status);
const lenHeader = Number(res.headers.get("content-length") || "0");
if (lenHeader > {max_bytes}) throw new Error("download exceeds {max_bytes} byte size limit");
const buf = await res.arrayBuffer();
if (buf.byteLength > {max_bytes}) throw new Error("download exceeds {max_bytes} byte size limit");
const bytes = new Uint8Array(buf);
let binary = "";
const chunk = 0x8000;
for (let i = 0; i < bytes.length; i += chunk) {{
    binary += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
}}
const mime = (res.headers.get("content-type") || "application/octet-stream").split(";")[0].trim() || "application/octet-stream";
const cd = res.headers.get("content-disposition") || "";
const match = /filename\*?=(?:UTF-8'')?["']?([^"';\r\n]+)["']?/i.exec(cd);
return JSON.stringify({{
    mimeType: mime,
    suggested: match ? decodeURIComponent(match[1]) : "",
    dataBase64: btoa(binary),
}});"#
    );
    let raw = native::run_script(view, &body, native::DOWNLOAD_ASSET_TIMEOUT)
        .await
        .map_err(|error| {
            if error.is_empty() {
                "download timed out after 30 s".to_owned()
            } else {
                error
            }
        })?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|_| "download returned an unreadable payload")?;
    let data_b64 = parsed
        .get("dataBase64")
        .and_then(Value::as_str)
        .ok_or("download returned no data")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_b64)
        .map_err(|_| "could not decode downloaded bytes")?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("download exceeds {max_bytes} byte size limit"));
    }
    let suggested = parsed
        .get("suggested")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mime_type = parsed
        .get("mimeType")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let dest = crate::downloads::contained_download_path(
        dir,
        url,
        filename,
        std::path::Path::new(suggested),
    )?;
    std::fs::write(&dest, &bytes)
        .map_err(|error| format!("could not write {}: {error}", dest.display()))?;
    #[cfg(target_os = "macos")]
    crate::downloads::quarantine(&dest);
    Ok(crate::downloads::DownloadedAsset {
        path: dest,
        mime_type,
        bytes: bytes.len() as u64,
    })
}

/// Whether `method` brings the agent's desk on screen: only a call that opens a page, or works
/// on the tab already there. A call with no tab to work on would show an empty desk.
pub(super) fn brings_the_desk_out(method: &str, has_a_tab: bool) -> bool {
    match method {
        "browser.tab.close" | "browser.page" | BROWSER_PICTURE_METHOD => false,
        "browser.navigate" | "browser.drive" => true,
        _ => has_a_tab,
    }
}

pub(super) fn allowed_local_roots(
    project: &str,
    agent_id: Option<&str>,
    include_temp: bool,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if !project.is_empty() {
        let project_path = PathBuf::from(project);
        if let Ok(real) = sikemux_process::files::real_path(&project_path) {
            if let Some(repo) = sikemux_process::files::repo_root(&real) {
                if let Ok(real_repo) = sikemux_process::files::real_path(repo) {
                    let fonts = real_repo.join("helpers/notch/Fonts");
                    if fonts.is_dir() {
                        roots.push(fonts);
                    }
                    roots.push(real_repo);
                }
            }
            let fonts = real.join("helpers/notch/Fonts");
            if fonts.is_dir() && !roots.contains(&fonts) {
                roots.push(fonts);
            }
            if !roots.contains(&real) {
                roots.push(real);
            }
        }
    }
    if include_temp {
        for temp in sikemux_process::files::temp_roots_for(agent_id) {
            if !roots.contains(&temp) {
                roots.push(temp);
            }
        }
    }
    roots
}

pub(super) fn allowed_page_roots(
    project: &str,
    agent_id: Option<&str>,
    source: &std::path::Path,
) -> Vec<PathBuf> {
    let temp_roots = sikemux_process::files::temp_roots_for(agent_id);
    allowed_page_roots_with(project, source, &temp_roots)
}

pub(super) fn allowed_page_roots_with(
    project: &str,
    source: &std::path::Path,
    temp_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut roots = allowed_local_roots(project, None, false);
    if let Ok(real_source) = sikemux_process::files::real_path(source) {
        if temp_roots.iter().any(|temp| real_source.starts_with(temp)) {
            if let Some(parent) = real_source.parent() {
                let parent = parent.to_path_buf();
                if !roots.contains(&parent) {
                    roots.push(parent);
                }
            }
        }
    }
    roots
}

/// Runs an agent's script in `view`, an expression or statements ending in
/// return, and answers with what it returned as JSON.
pub(super) async fn run_agent_script(
    view: &Tab,
    script: &str,
    limit: Duration,
    tab_ctx: Option<(&BrowserManager, &str, &str)>,
) -> Result<Value, String> {
    if let Some((manager, _, tab_id)) = tab_ctx {
        if let Some(dialog) = manager.dialog(tab_id) {
            return Err(native::dialog_blocked_error(&dialog));
        }
    }
    let body = match native::run_helper(view, &shape_check(script))
        .await?
        .as_str()
    {
        "expression" => script_body(&format!("return ({script}\n);")),
        "expression_trimmed" => {
            let expr = trimmed_expression(script).unwrap_or(script);
            script_body(&format!("return ({expr}\n);"))
        }
        "statements" => script_body(script),
        error => return Err(error.to_owned()),
    };
    let ran = match tab_ctx {
        Some((manager, _, tab_id)) => {
            tokio::select! {
                biased;
                dialog = manager.wait_for_dialog(tab_id) => {
                    return Err(native::dialog_blocked_error(&dialog));
                }
                result = native::run_script(view, &body, limit) => result,
            }
        }
        None => native::run_script(view, &body, limit).await,
    };
    if let Err(ref error) = ran {
        if native::is_navigated_error(error) {
            return Ok(navigated_script_result(tab_ctx));
        }
    }
    let answer = ran.map_err(|error| script_failure(&error, limit))?;
    if answer.len() > MAX_SCRIPT_RESULT {
        let cut = (0..=MAX_SCRIPT_RESULT)
            .rev()
            .find(|at| answer.is_char_boundary(*at))
            .unwrap_or(0);
        return Ok(json!({ "result": answer.get(..cut), "truncated": true }));
    }
    let result = serde_json::from_str::<Value>(&answer).unwrap_or(Value::String(answer));
    let returned_nothing = result.is_null();
    let mut answer = json!({ "result": result });
    if returned_nothing && !script.contains("return") && script.contains(';') {
        put(
            &mut answer,
            "note",
            json!("a script of several statements returns nothing unless it ends with return"),
        );
    }
    Ok(answer)
}

pub(super) fn navigated_script_result(tab_ctx: Option<(&BrowserManager, &str, &str)>) -> Value {
    let mut answer = json!({
        "result": Value::Null,
        "navigated": true,
        "note": "the page navigated while the script ran, so its return value was not captured",
    });
    if let Some((manager, agent_id, tab_id)) = tab_ctx {
        put(&mut answer, "tabId", json!(tab_id));
        if let Some(page) = manager.page(agent_id, tab_id) {
            put(&mut answer, "url", json!(page.url));
        }
    }
    answer
}

/// Back, forward or reload in the targeted tab, then the page as it arrives.
pub(super) async fn step(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: Option<&str>,
    go: &str,
    params: &Value,
) -> Result<Value, String> {
    let (tab_id, view) = target_tab(manager, agent_id, tab_id)?;
    crate::person::leave_be(&tab_id)?;
    let mut acting = super::ActingGuard::new(manager, agent_id);
    acting.mark_tab(Some(&tab_id));
    let started = Instant::now();
    let before_seq = manager.nav_seq(&tab_id);
    let hard = params.get("hard").and_then(Value::as_bool) == Some(true);
    match go {
        "back" => manager
            .history_tab(agent_id, &tab_id, -1)
            .map_err(|error| error.to_string())?,
        "forward" => manager
            .history_tab(agent_id, &tab_id, 1)
            .map_err(|error| error.to_string())?,
        "reload" if hard => native::reload_from_origin(&view).await?,
        "reload" => manager
            .reload_tab_by_id(agent_id, &tab_id)
            .map_err(|error| error.to_string())?,
        other => return Err(format!("go must be back, forward or reload, not {other}")),
    }
    manager
        .wait_for_nav_start(agent_id, &tab_id, before_seq, NAV_START_WAIT)
        .await;
    let _ = manager
        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
        .await;
    call_page_settle(&view).await;
    arrived(manager, agent_id, &tab_id, params, started, false, None).await
}

pub(super) fn trimmed_expression(script: &str) -> Option<&str> {
    let trimmed = script.trim_end().trim_end_matches(';').trim_end();
    (!trimmed.is_empty() && trimmed != script).then_some(trimmed)
}

/// Whether `script` reads as an expression or as statements, or the syntax error that
/// stops both. It only parses, in the helper world, where the page's content policy
/// can't forbid it, so the page never runs a script that fails to parse: WebKit
/// crashed on macOS 26 while describing that error.
pub(super) fn shape_check(script: &str) -> String {
    let source = serde_json::to_string(script).unwrap_or_else(|_| "\"\"".into());
    let trimmed = trimmed_expression(script)
        .and_then(|s| serde_json::to_string(s).ok())
        .unwrap_or_else(|| "null".into());
    format!(
        r#"const AsyncFunction = (async () => {{}}).constructor;
const source = {source};
const trimmed = {trimmed};
try {{ new AsyncFunction("return (" + source + "\n);"); return "expression"; }} catch {{}}
if (trimmed !== null) {{
    try {{ new AsyncFunction("return (" + trimmed + "\n);"); return "expression_trimmed"; }} catch {{}}
}}
try {{ new AsyncFunction(source); return "statements"; }}
catch (error) {{ return String(error); }}"#
    )
}

/// A script error in words an agent can act on.
pub(super) fn script_failure(error: &str, limit: Duration) -> String {
    if error.is_empty() {
        format!("{SCRIPT_RAN_OUT} {} seconds", limit.as_secs())
    } else if error.contains("no longer reachable") {
        "the page navigated or reloaded while the script ran, so its result was lost; to reload, use browser_navigate with go reload".into()
    } else {
        error.to_owned()
    }
}

/// `path` with links followed, when a page may be given it: a file in the folders of the agent's
/// project, named in `from`, or where agents and their tools make files. Null in `from` allows
/// any file.
pub(super) fn uploadable(
    manager: &BrowserManager,
    agent_id: &str,
    path: PathBuf,
    from: &Value,
) -> Result<PathBuf, String> {
    let Some(project) = from.as_array() else {
        return Ok(path);
    };
    let real = sikemux_process::files::real_path(&path)
        .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
    let home = sikemux_process::paths::home()
        .and_then(|home| sikemux_process::files::real_path(home).ok());
    let made_by_tools = sikemux_process::files::temp_roots_for(Some(agent_id))
        .into_iter()
        .chain(manager.held_downloads_dir())
        .chain(crate::recording::folder(manager));
    let allowed = (project.iter().filter_map(Value::as_str))
        .map(PathBuf::from)
        .chain(made_by_tools)
        .filter_map(|folder| sikemux_process::files::real_path(folder).ok())
        .filter(|folder| !(home.as_ref()).is_some_and(|home| home.starts_with(folder)))
        .any(|folder| real.starts_with(folder));
    if allowed {
        Ok(real)
    } else {
        Err(format!(
            "{} is outside this project and the temporary folders, so it can't be given to a page; ask the person to add it themselves",
            path.display()
        ))
    }
}

/// Why a field's value after typing suggests the text did not land where it
/// was meant to, if it does.
pub(super) fn typing_missed(typed: &str, result: &Value) -> Option<&'static str> {
    if result.get("consumed") == Some(&json!(true)) {
        return None;
    }
    let wanted = typed.split_whitespace().collect::<Vec<_>>().join(" ");
    if wanted.is_empty() {
        return None;
    }
    let Some(value) = result.get("value").and_then(Value::as_str) else {
        return Some(
            "the field's value could not be read, so check the page to see where the text went",
        );
    };
    if result.get("valueLength").is_some() && value.starts_with('\u{2022}') {
        return None;
    }
    let chars: Vec<char> = wanted.chars().collect();
    let ending: String = chars.iter().skip(chars.len().saturating_sub(40)).collect();
    if value.is_empty() {
        Some("the field is still empty, so the text went nowhere; the page may have moved focus, or the element is not a text field")
    } else if !value.contains(&ending) {
        Some("the field does not hold what was typed; the page may have reformatted it, or the text landed somewhere else")
    } else if result.get("replaced") == Some(&json!(false))
        && chars.len() >= 8
        && value.matches(ending.as_str()).count() > 1
    {
        Some("what was typed now appears more than once; pass replace: true to type over the field's text")
    } else {
        None
    }
}

/// Wraps an agent's script so whatever it returns, awaited, comes back as JSON.
/// Elements become their markup, since JSON has no way to spell a node.
pub(super) fn script_body(script: &str) -> String {
    format!(
        r#"const value = await (async () => {{
{script}
}})();
const seen = new WeakSet();
try {{
    return JSON.stringify(value === undefined ? null : value, (key, item) => {{
    if (typeof Node === "function" && item instanceof Node) return String(item.outerHTML ?? item.textContent ?? "").slice(0, 2000);
    if (typeof item === "bigint" || typeof item === "function" || typeof item === "symbol") return String(item);
    if (typeof item === "object" && item !== null) {{
        if (seen.has(item)) return "[circular]";
        seen.add(item);
    }}
    return item;
    }}) ?? "null";
}} catch {{
    return JSON.stringify(String(value));
}}"#
    )
}

/// Whether `key` is Enter with nothing else held, which sends the form a field is in.
pub(super) fn plain_enter(key: &str) -> bool {
    use crate::keys::{parse, Key, Modifiers, Named};
    parse(key).is_ok_and(|chord| {
        chord.key == Key::Named(Named::Enter) && chord.modifiers == Modifiers::default()
    })
}

/// The tab the agent is on, unless a dialog has frozen its page: a page
/// waiting on an alert answers nothing, so calling into it would only time out.
pub(crate) fn active(manager: &BrowserManager, agent_id: &str) -> Result<(String, Tab), String> {
    target_tab(manager, agent_id, None)
}

pub(crate) fn target_tab(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: Option<&str>,
) -> Result<(String, Tab), String> {
    let (tab_id, view) = resolve_tab(manager, agent_id, tab_id)?;
    if let Some(stall) = manager.stalled(&tab_id) {
        return Err(stall.message().into());
    }
    match manager.dialog(&tab_id) {
        Some(dialog) => Err(native::dialog_blocked_error(&dialog)),
        None => Ok((tab_id, view)),
    }
}

pub(super) fn resolve_tab(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: Option<&str>,
) -> Result<(String, Tab), String> {
    manager.tab_view(agent_id, tab_id).map_err(|_| {
        if let Some(id) = tab_id {
            format!(
                "{id} {}; your open tabs are {}",
                manager.why_gone(id),
                tabs(manager, agent_id)
                    .get("tabs")
                    .cloned()
                    .unwrap_or_default()
            )
        } else {
            "no browser tab is open; call browser_navigate first. Quitting Sikemux closes tabs; an update's restart keeps them, but each page loads again from its address".to_string()
        }
    })
}

pub(super) fn tabs(manager: &BrowserManager, agent_id: &str) -> Value {
    tabs_with_profiles(manager, agent_id, &[])
}

pub(crate) fn profile_slug_of(
    profile_id: Option<&str>,
    profiles: &[AgentProfileInfo],
) -> Option<String> {
    if profiles.len() <= 1 {
        return None;
    }
    profile_id
        .and_then(|id| profiles.iter().find(|p| p.id == id))
        .or_else(|| profiles.iter().find(|p| p.is_default))
        .or_else(|| profiles.first())
        .map(|profile| profile.slug.clone())
}

pub(crate) fn profiles_json(profiles: &[AgentProfileInfo]) -> Value {
    json!(profiles
        .iter()
        .map(|profile| {
            let mut entry = Map::new();
            entry.insert("slug".into(), json!(profile.slug));
            entry.insert("name".into(), json!(profile.name));
            if !profile.description.is_empty() {
                entry.insert("description".into(), json!(profile.description));
            }
            if profile.is_default {
                entry.insert("default".into(), json!(true));
            }
            if profile.access != "standard" {
                entry.insert("access".into(), json!(profile.access));
            }
            Value::Object(entry)
        })
        .collect::<Vec<_>>())
}

pub(super) fn tabs_with_profiles(
    manager: &BrowserManager,
    agent_id: &str,
    profiles: &[AgentProfileInfo],
) -> Value {
    let snapshot = manager
        .snapshot(agent_id)
        .unwrap_or_else(|_| crate::BrowserSnapshot {
            tabs: Vec::new(),
            active_tab_id: None,
        });
    json!({
        "activeTabId": snapshot.active_tab_id,
        "tabs": snapshot.tabs.iter().map(|tab| {
            let mut obj = Map::new();
            obj.insert("tabId".into(), json!(tab.id));
            obj.insert("url".into(), json!(tab.url));
            obj.insert("title".into(), json!(tab.title));
            obj.insert("active".into(), json!(tab.active));
            obj.insert("loading".into(), json!(tab.loading));
            if let Some(slug) = profile_slug_of(tab.profile_id.as_deref(), profiles) {
                obj.insert("profile".into(), json!(slug));
            }
            Value::Object(obj)
        }).collect::<Vec<_>>(),
    })
}

pub(super) fn attach_profile_to_result(
    result: &mut Value,
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
    profiles: &[AgentProfileInfo],
    include_catalog: bool,
) {
    if profiles.len() <= 1 {
        return;
    }
    let tab_profile_id = manager.tab_profile(agent_id, tab_id).profile_id;
    if let Some(slug) = profile_slug_of(tab_profile_id.as_deref(), profiles) {
        put(result, "profile", json!(slug));
    }
    if result.get("tabs").is_some() {
        put(
            result,
            "tabs",
            tabs_with_profiles(manager, agent_id, profiles)
                .get("tabs")
                .cloned()
                .unwrap_or_default(),
        );
    }
    if include_catalog {
        put(result, "profiles", profiles_json(profiles));
    }
}

pub(super) async fn state(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
) -> Result<Value, String> {
    read_state(manager, agent_id, tab_id, "full", false, Value::Null, true).await
}

/// What an action hands back about the page, chosen by its `report`: only the
/// outcome, what changed since the last read (the default), or the full state.
pub(super) async fn report(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
    params: &Value,
    include_tabs: bool,
) -> Result<Value, String> {
    match params.get("report").and_then(Value::as_str) {
        Some("outcome") => outcome(manager, agent_id, Some(tab_id)),
        Some("full") => state(manager, agent_id, tab_id).await,
        _ => {
            read_state(
                manager,
                agent_id,
                tab_id,
                "changes",
                false,
                Value::Null,
                include_tabs,
            )
            .await
        }
    }
}

pub(super) fn outcome(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: Option<&str>,
) -> Result<Value, String> {
    let (tab_id, _) = resolve_tab(manager, agent_id, tab_id)?;
    let page = manager.page(agent_id, &tab_id).unwrap_or_default();
    let mut result = json!({
        "tabId": tab_id,
        "url": page.url,
        "title": page.title,
        "loading": page.loading,
    });
    if let Some(dialog) = manager.dialog(&tab_id) {
        put(&mut result, "dialog", json!(dialog));
    }
    Ok(result)
}

/// Which part of the text a read asks for, as the page script's `excerpt` takes it.
pub(super) fn text_part(params: &Value) -> Result<Value, String> {
    let number = |key: &str| params.get(key).and_then(Value::as_u64);
    let chars = number("chars")
        .unwrap_or(AROUND_CHARS)
        .clamp(1, MAX_READ_CHARS);
    match (params.get("around").and_then(Value::as_str), number("tail")) {
        (Some(_), Some(_)) => Err("pass around or tail, not both".into()),
        (Some(around), None) => Ok(json!({ "around": around, "chars": chars })),
        (None, Some(tail)) => Ok(json!({ "tail": tail.clamp(1, MAX_READ_CHARS) })),
        (None, None) => Ok(Value::Null),
    }
}

/// The element lines that got a box on the picture, in the page's order.
pub(super) fn marked_elements(page: &Value, shown: &Value) -> Value {
    let marked: Vec<String> = shown
        .get("marked")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .map(|id| format!("[{id}] "))
        .collect();
    let lines = page
        .get("elements")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .lines()
        .filter(|line| {
            marked
                .iter()
                .any(|prefix| line.starts_with(prefix.as_str()))
        })
        .collect::<Vec<_>>();
    json!(lines.join("\n"))
}

pub(super) async fn read_state(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
    mode: &str,
    full_text: bool,
    part: Value,
    include_tabs: bool,
) -> Result<Value, String> {
    let (tab_id, view) = resolve_tab(manager, agent_id, Some(tab_id))?;
    let mut page = manager.page(agent_id, &tab_id).unwrap_or_default();
    let mut result = if let Some(dialog) = manager.dialog(&tab_id) {
        json!({
            "url": page.url,
            "title": page.title,
            "dialog": dialog,
            "note": native::dialog_blocked_error(&dialog),
        })
    } else if page.url == BLANK_URL {
        json!({ "url": BLANK_URL, "title": "", "elements": "", "text": "" })
    } else {
        let mut first = call(
            &view,
            "state",
            &[json!(mode), json!(full_text), part.clone()],
        )
        .await;
        let navigating = match &first {
            Err(error) => native::is_navigated_error(error),
            Ok(_) => manager
                .page(agent_id, &tab_id)
                .is_some_and(|current| current.loading),
        };
        if navigating {
            let _ = manager
                .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                .await;
            if let Some(dialog) = manager.dialog(&tab_id) {
                page = manager.page(agent_id, &tab_id).unwrap_or_default();
                first = Ok(json!({
                    "url": page.url,
                    "title": page.title,
                    "dialog": dialog,
                    "note": native::dialog_blocked_error(&dialog),
                }));
            } else {
                call_page_settle_tab(manager, &tab_id, &view).await;
                page = manager.page(agent_id, &tab_id).unwrap_or_default();
                first = if page.url == BLANK_URL {
                    Ok(json!({ "url": BLANK_URL, "title": "", "elements": "", "text": "" }))
                } else {
                    call(&view, "state", &[json!(mode), json!(full_text), part]).await
                };
            }
        }
        first?
    };
    if let Some(viewport) = result.get_mut("viewport").and_then(Value::as_object_mut) {
        let fixed = manager.viewport(agent_id, &tab_id);
        let narrow = fixed.is_none()
            && viewport
                .get("width")
                .and_then(Value::as_u64)
                .is_some_and(|width| width < NARROW_VIEWPORT);
        viewport.insert(
            "fixed".into(),
            fixed.map_or(json!(false), |fixed| json!(fixed)),
        );
        if narrow {
            viewport.insert(
                "note".into(),
                json!("the pane is narrow, so the page may show its phone layout; browser_viewport with preset desktop lays it out wide"),
            );
        }
    }
    if let Value::Object(map) = &mut result {
        map.insert("tabId".into(), json!(tab_id));
        map.insert("loading".into(), json!(page.loading));
        map.insert("visible".into(), json!(manager.shown(agent_id, &tab_id)));
        if include_tabs || mode == "full" {
            map.insert(
                "tabs".into(),
                tabs(manager, agent_id)
                    .get("tabs")
                    .cloned()
                    .unwrap_or_default(),
            );
        }
    }
    Ok(result)
}

pub(super) fn put(value: &mut Value, key: &str, field: Value) {
    if value.is_null() {
        *value = Value::Object(Map::new());
    }
    if let Value::Object(fields) = value {
        fields.insert(key.to_owned(), field);
    }
}

pub(super) fn merge(mut action: Value, state: Value) -> Result<Value, String> {
    if let (Value::Object(target), Value::Object(source)) = (&mut action, state) {
        for (key, value) in source {
            target.entry(key).or_insert(value);
        }
    }
    Ok(action)
}

pub(super) async fn wait_for_triggered_navigation(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
    view: &Tab,
    before_seq: u64,
    may_navigate: bool,
) {
    let is_loading = || {
        manager
            .page(agent_id, tab_id)
            .is_some_and(|page| page.loading)
    };
    if may_navigate && manager.nav_seq(tab_id) == before_seq && !is_loading() {
        manager
            .wait_for_nav_start(agent_id, tab_id, before_seq, NAV_START_WAIT)
            .await;
    }
    if manager.nav_seq(tab_id) != before_seq || is_loading() {
        let _ = manager
            .wait_until_loaded(agent_id, tab_id, LOAD_TIMEOUT)
            .await;
        if manager.dialog(tab_id).is_none() {
            call_page_settle_tab(manager, tab_id, view).await;
        }
    }
}

/// Gives the page one animation frame + microtask turn (capped at SETTLE_FRAME_MS)
/// so DOM mutations commit, then waits out any navigation that started.
pub(super) async fn settle(manager: &BrowserManager, agent_id: &str, tab_id: &str, view: &Tab) {
    call_page_settle_tab(manager, tab_id, view).await;
    let _ = manager
        .wait_until_loaded(agent_id, tab_id, LOAD_TIMEOUT)
        .await;
}

pub(super) async fn call_page_settle(view: &Tab) {
    let expr = format!("String(await window.__sikemux.settle({SETTLE_FRAME_MS}))");
    let _ = wait_page_helper(view, &expr, SETTLE_TIMEOUT).await;
}

pub(super) async fn prepare_screenshot(view: &Tab) -> Option<String> {
    let expr = format!("String(await window.__sikemux.prepareScreenshot({SCREENSHOT_WAKE_MS}))");
    wait_page_helper(view, &expr, SCREENSHOT_PREPARE_TIMEOUT)
        .await
        .ok()
        .flatten()
}

pub(super) fn hidden_screenshot_warning(visibility_state: Option<&str>) -> Option<String> {
    match visibility_state {
        Some(state) if !state.is_empty() && state != "visible" => Some(format!(
            "tab document.visibilityState is \"{state}\"; requestAnimationFrame, CSS animations, and transitions may be paused or frozen in this screenshot"
        )),
        _ => None,
    }
}

pub(super) async fn call_page_settle_tab(manager: &BrowserManager, tab_id: &str, view: &Tab) {
    tokio::select! {
        biased;
        _ = manager.wait_for_dialog(tab_id) => {}
        () = call_page_settle(view) => {}
    }
}

/// Call one of the page script's functions and parse what it returns. The
/// script always answers with a JSON string, because WebKit refuses to hand
/// back anything it cannot serialize.
pub(crate) async fn call(view: &Tab, function: &str, args: &[Value]) -> Result<Value, String> {
    unwrap_answer(page_answer(view, function, args).await?)
}

/// Runs an expression against `window.__sikemux` in the pre-injected helper world,
/// falling back to injecting `PAGE_SCRIPT` once if the world has not run it yet.
pub(crate) async fn wait_page_helper(
    view: &Tab,
    expr: &str,
    limit: Duration,
) -> Result<Option<String>, String> {
    let fast = format!("if (!window.__sikemux) return \"{NO_HELPER}\";\nreturn {expr};");
    match native::wait_helper(view, &fast, limit).await? {
        Some(raw) if raw == NO_HELPER => {
            native::wait_helper(view, &format!("{PAGE_SCRIPT}\nreturn {expr};"), limit).await
        }
        other => Ok(other),
    }
}

/// What one of the page script's functions answered, `ok` or `error`, before it is unwrapped.
pub(super) async fn page_answer(
    view: &Tab,
    function: &str,
    args: &[Value],
) -> Result<Value, String> {
    let answer = answer_of("window.__sikemux", function, args);
    let fast = format!("if (!window.__sikemux) return \"{NO_HELPER}\";\nreturn {answer};");
    let raw = native::run_helper(view, &fast).await?;
    let raw = if raw == NO_HELPER {
        native::run_helper(view, &format!("{PAGE_SCRIPT}\nreturn {answer};")).await?
    } else {
        raw
    };
    serde_json::from_str::<Value>(&raw)
        .map_err(|_| "the page returned an unreadable answer".to_string())
}

/// Read what the recorder kept for `function` ("network" or "console").
pub(super) async fn read_records(
    view: &Tab,
    function: &str,
    args: &[Value],
) -> Result<Value, String> {
    let raw = eval(view, &answer_of(RECORDS_SCRIPT.trim(), function, args)).await?;
    let outer: Value =
        serde_json::from_str(&raw).map_err(|_| "the page returned no answer".to_string())?;
    let inner = match outer {
        Value::String(text) => serde_json::from_str::<Value>(&text)
            .map_err(|_| "the page returned an unreadable answer".to_string())?,
        other => other,
    };
    unwrap_answer(inner)
}

pub(super) fn answer_of(target: &str, function: &str, args: &[Value]) -> String {
    let args = args
        .iter()
        .map(|arg| serde_json::to_string(arg).unwrap_or_else(|_| "null".into()))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "JSON.stringify((() => {{ try {{ return {{ ok: ({target}).{function}({args}) }}; }} catch (error) {{ return {{ error: String((error && error.message) || error), missing: Boolean(error && error.missing) }}; }} }})())"
    )
}

pub(super) fn unwrap_answer(inner: Value) -> Result<Value, String> {
    if let Some(error) = inner.get("error").and_then(Value::as_str) {
        return Err(error.to_owned());
    }
    inner
        .get("ok")
        .cloned()
        .ok_or_else(|| "the page returned no answer".to_string())
}

pub(crate) async fn eval(view: &Tab, script: &str) -> Result<String, String> {
    match tokio::time::timeout(EVAL_TIMEOUT, view.eval(script)).await {
        Ok(Ok(result)) if !result.is_empty() => Ok(result),
        Ok(_) => Err("the page did not answer, so it may not have loaded; browser_network's documents show whether its load failed".into()),
        Err(_) => Err("the page took over 10 s to answer, so a script is busy or a dialog holds it: answer any dialog with browser_dialog, or wait and try again".into()),
    }
}

pub(super) fn area_rect(area: &Value) -> (f64, f64, f64, f64) {
    let side = |key: &str| area.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    (side("left"), side("top"), side("width"), side("height"))
}

/// The visible part of the tab, only `area` of it, or with `height` the
/// whole page down to it.
pub(crate) async fn screenshot(
    view: &Tab,
    height: Option<f64>,
    area: Option<(f64, f64, f64, f64)>,
) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "linux")]
    use crate::linux::page;
    #[cfg(target_os = "macos")]
    use crate::macos as page;
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    use crate::no_engine::page;
    #[cfg(windows)]
    use crate::windows::page;

    let (sender, receiver) = tokio::sync::oneshot::channel();
    let sender = std::sync::Mutex::new(Some(sender));
    view.run(move |webview| {
        let done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send> = Box::new(move |result| {
            if let Some(sender) = sender.locked().take() {
                let _ = sender.send(result);
            }
        });
        match height {
            Some(height) => page::full_page_jpeg(webview, height, MAX_PAGE_HEIGHT, done),
            None => page::snapshot_jpeg(webview, area, done),
        }
    });
    let limit = match height {
        Some(_) => FULL_PAGE_SHOT_TIMEOUT,
        None => EVAL_TIMEOUT,
    };
    match tokio::time::timeout(limit, receiver).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("screenshot was abandoned".into()),
        Err(_) if height.is_some() => Err("a whole-page screenshot took over 30 s; capture the visible part after browser_scroll, or one element by selector, instead".into()),
        Err(_) => Err("the screenshot took over 10 s, so the page is busy; wait for it with browser_wait and try again".into()),
    }
}

/// Captures the visible viewport scaled directly to at most `max_width` pixels as a JPEG.
pub(crate) async fn screenshot_jpeg_at(
    view: &Tab,
    max_width: u32,
    quality: f64,
    limit: Duration,
) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "linux")]
    use crate::linux::page;
    #[cfg(target_os = "macos")]
    use crate::macos as page;
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    use crate::no_engine::page;
    #[cfg(windows)]
    use crate::windows::page;

    let (sender, receiver) = tokio::sync::oneshot::channel();
    let sender = std::sync::Mutex::new(Some(sender));
    view.run(move |webview| {
        let done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send> = Box::new(move |result| {
            if let Some(sender) = sender.locked().take() {
                let _ = sender.send(result);
            }
        });
        page::snapshot_jpeg_at(webview, max_width, quality, done);
    });
    match tokio::time::timeout(limit, receiver).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("screenshot was abandoned".into()),
        Err(_) => Err("the card screenshot timed out".into()),
    }
}

/// Lossless PNG capture of the visible viewport, an element `area`, or the whole page down to
/// `height` at native/Retina pixel resolution.
pub(crate) async fn screenshot_png(
    view: &Tab,
    height: Option<f64>,
    area: Option<(f64, f64, f64, f64)>,
) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "linux")]
    use crate::linux::page;
    #[cfg(target_os = "macos")]
    use crate::macos as page;
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    use crate::no_engine::page;
    #[cfg(windows)]
    use crate::windows::page;

    let (sender, receiver) = tokio::sync::oneshot::channel();
    let sender = std::sync::Mutex::new(Some(sender));
    let full_page = height.is_some();
    let page_height = height.unwrap_or(0.0);
    view.run(move |webview| {
        let done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send> = Box::new(move |result| {
            if let Some(sender) = sender.locked().take() {
                let _ = sender.send(result);
            }
        });
        page::snapshot_png(webview, full_page, page_height, MAX_PAGE_HEIGHT, area, done);
    });
    let limit = if full_page {
        FULL_PAGE_SHOT_TIMEOUT
    } else {
        EVAL_TIMEOUT
    };
    match tokio::time::timeout(limit, receiver).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("screenshot was abandoned".into()),
        Err(_) if full_page => Err("a whole-page screenshot took over 30 s; capture the visible part after browser_scroll, or one element by selector, instead".into()),
        Err(_) => Err("the screenshot took over 10 s, so the page is busy; wait for it with browser_wait and try again".into()),
    }
}

pub(crate) fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(0..8) != Some(b"\x89PNG\r\n\x1a\n".as_slice())
        || bytes.get(12..16) != Some(b"IHDR".as_slice())
    {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    Some((width, height))
}
