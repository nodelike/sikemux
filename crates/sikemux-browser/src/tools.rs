//! The agent's browser tools, answered over the harness socket. Every method
//! acts on the agent's own tabs, the same ones the person sees in the pane.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Map, Value};

mod drive;
mod target;
mod wait;

use target::*;
use wait::*;

use crate::manager::BrowserManager;
use crate::native::{self, Mouse};
use crate::viewport::Viewport;
use crate::{Tab, BLANK_URL};
use sikemux_base::cli::protocol::{HarnessRequest, BROWSER_PICTURE_METHOD, PAGE_REPLY_TIMEOUT};

use crate::native::EVAL_TIMEOUT;
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);
const SETTLE_FRAME_MS: u64 = 45;
const SETTLE_TIMEOUT: Duration = Duration::from_millis(150);
const SCREENSHOT_WAKE_MS: u64 = 250;
const SCREENSHOT_PREPARE_TIMEOUT: Duration = Duration::from_millis(500);
const NAV_START_WAIT: Duration = Duration::from_millis(80);
const NO_HELPER: &str = "__SIKEMUX_NO_HELPER__";
const DOWNLOAD_WAIT: Duration = Duration::from_secs(15);
const MAX_WAIT_MS: u64 = 30_000;
const SCRIPT_TIMEOUT_MS: u64 = 30_000;
const SCRIPT_RAN_OUT: &str = "the script did not finish within";
const WAIT_INSTEAD: &str = "to wait for something on the page, call browser_wait with text, selector, networkIdle, or script (a page expression it checks until truthy, for up to 180 s) instead of polling inside browser_evaluate";
/// Well inside the time the core waits for any reply.
const MAX_BLOCKING_MS: u64 = (PAGE_REPLY_TIMEOUT.as_secs() - 5) * 1000;
/// The longest one call waits on a condition, leaving time to read the page for its answer.
const MAX_CONDITION_WAIT_MS: u64 = MAX_BLOCKING_MS - EVAL_TIMEOUT.as_millis() as u64;
/// A whole page is drawn to a PDF first, which takes a long page far longer than the visible part.
pub(crate) const FULL_PAGE_SHOT_TIMEOUT: Duration = Duration::from_secs(30);
/// What a read of part of the text returns when it does not say how much.
const AROUND_CHARS: u64 = 2_000;
const MAX_READ_CHARS: u64 = 40_000;
const MAX_SCRIPT_RESULT: usize = 100_000;
/// A full-page capture goes through a PDF page, and PDF stops at 14,400 points.
const MAX_PAGE_HEIGHT: f64 = 14_400.0;
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(3);
const UPLOAD_LANDING: Duration = Duration::from_secs(2);
const CROSS_ORIGIN_UPLOAD_SETTLE: Duration = Duration::from_millis(150);
/// How long a click waits for the element it names to show up.
const APPEAR_WAIT: Duration = Duration::from_secs(3);
const UPLOAD_POLL: Duration = Duration::from_millis(50);
const MAX_UPLOAD_FILES: usize = 20;
const DRAG_STEPS: u32 = 12;
const DRAG_STEP_DELAY: Duration = Duration::from_millis(16);
const NARROW_VIEWPORT: u64 = 700;

mod export;
mod page_ops;
mod preview_audit;
#[cfg(test)]
mod tests;
mod vault;

use page_ops::*;
pub(crate) use page_ops::{active, call, eval, screenshot, wait_page_helper};
use preview_audit::*;
pub use vault::{
    expand_secret_variants, is_vault_ref, redact_text, redact_text_preexpanded, redact_value,
    redact_value_preexpanded, AgentProfileInfo, ResolveProfile, ResolveVault, ResolvedAgentProfile,
    VaultResolved,
};

use crate::manager::{remove_staged_file, StagedFilesGuard};

/// Runs on a CLI broker thread, so blocking on the async runtime is safe.
pub fn execute(manager: &BrowserManager, request: &HarnessRequest) -> Result<Value, String> {
    execute_with_vault(manager, request, None)
}

/// Runs a browser tool call with an optional host-side Vault blind-fill resolver.
pub fn execute_with_vault(
    manager: &BrowserManager,
    request: &HarnessRequest,
    vault: Option<&ResolveVault>,
) -> Result<Value, String> {
    execute_with_host(manager, request, vault, None, &[])
}

pub(crate) struct ActingGuard<'a> {
    manager: &'a BrowserManager,
    agent_id: &'a str,
    marks: Vec<(String, u64)>,
    /// The call only watches the page, so the person's own paste or AutoFill still counts as theirs.
    watching: bool,
}

impl<'a> ActingGuard<'a> {
    pub(crate) fn new(manager: &'a BrowserManager, agent_id: &'a str) -> Self {
        Self {
            manager,
            agent_id,
            marks: Vec::new(),
            watching: false,
        }
    }

    pub(crate) fn watching(mut self, watching: bool) -> Self {
        self.watching = watching;
        self
    }

    pub(crate) fn mark_tab(&mut self, tab_id: Option<&str>) {
        if let Some((tab, mark)) = self.manager.mark_acting_tab(self.agent_id, tab_id) {
            if !self.watching {
                self.manager.mark_agent_input(&tab, mark);
            }
            self.marks.push((tab, mark));
        }
    }
}

impl Drop for ActingGuard<'_> {
    fn drop(&mut self) {
        let marks = std::mem::take(&mut self.marks);
        if !marks.is_empty() {
            self.manager.release_acting(self.agent_id, marks);
        }
    }
}

/// A wait that runs no script of the agent's cannot touch the page's fields.
pub(crate) fn only_watches(method: &str, params: &Value) -> bool {
    method == "browser.wait" && params.get("script").is_none()
}

pub(crate) fn manages_own_acting(method: &str, params: &Value) -> bool {
    match method {
        "browser.drive"
        | "browser.navigate"
        | "browser.handoff"
        | "browser.tab.close"
        | "browser.page"
        | "browser.pdf"
        | BROWSER_PICTURE_METHOD => true,
        "browser.record" => params.get("stop").and_then(Value::as_bool) == Some(true),
        _ => false,
    }
}

/// Runs a browser tool call with Vault blind-fill and core-resolved Browser Profiles.
pub fn execute_with_host(
    manager: &BrowserManager,
    request: &HarnessRequest,
    vault: Option<&ResolveVault>,
    resolve_profile: Option<&ResolveProfile>,
    profiles: &[AgentProfileInfo],
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .as_deref()
        .ok_or("browser tools need the agent's id")?;
    let req_tab = requested_tab(&request.params);
    let has_target = manager.tab_view(agent_id, req_tab).is_ok();
    let acts_on_a_tab = brings_the_desk_out(&request.method, has_target);
    let bg = is_background_call(&request.method, &request.params, manager, agent_id);
    let mut acting = ActingGuard::new(manager, agent_id)
        .watching(only_watches(&request.method, &request.params));
    if acts_on_a_tab {
        if !bg {
            manager.announce_acting(agent_id);
        }
        if !manages_own_acting(&request.method, &request.params) {
            let reloading = manager.reloading_tab(agent_id, req_tab);
            acting.mark_tab(req_tab);
            if reloading {
                wait_for_reload(manager, agent_id, req_tab);
            }
        }
    }
    let before = tab_ids(manager, agent_id);
    let download_mark = manager.download_mark(agent_id);
    let mut result = sikemux_base::runtime::block_on(run(
        manager,
        agent_id,
        &request.project,
        vault,
        resolve_profile,
        profiles,
        &request.method,
        &request.params,
    ));
    drop(acting);
    if let Ok(Value::Object(map)) = &mut result {
        let after = tab_ids(manager, agent_id);
        if request.method != "browser.navigate" {
            let opened = opened_tabs(manager, agent_id, &before);
            if !opened.is_empty() {
                map.insert("openedTabs".into(), json!(opened));
            }
        }
        if after != before && !map.contains_key("tabs") {
            map.insert(
                "tabs".into(),
                tabs_with_profiles(manager, agent_id, profiles)
                    .get("tabs")
                    .cloned()
                    .unwrap_or_default(),
            );
        }
        let saved = saved_files(manager, agent_id, download_mark);
        if !saved.is_empty() {
            map.entry("downloads").or_insert(json!(saved));
        }
    }
    let scope_tab = redaction_scope_tab(manager, agent_id, &request.method, req_tab, &result);
    let secrets = manager.blind_secrets_for(agent_id, scope_tab.as_deref());
    match &mut result {
        Ok(val) => redact_value_preexpanded(val, &secrets),
        Err(err) => *err = redact_text_preexpanded(err, &secrets),
    }
    result
}

pub(crate) fn redaction_scope_tab(
    manager: &BrowserManager,
    agent_id: &str,
    method: &str,
    req_tab: Option<&str>,
    result: &Result<Value, String>,
) -> Option<String> {
    if matches!(method, "browser.handoff" | "browser.drive") {
        return None;
    }
    if let Ok(Value::Object(map)) = result {
        if map.contains_key("tabs") || map.contains_key("openedTabs") {
            return None;
        }
        if let Some(id) = map
            .get("tabId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            return Some(id.to_owned());
        }
    }
    req_tab
        .map(str::to_owned)
        .or_else(|| manager.active_tab_id(agent_id))
}

pub(crate) fn validate_pdf_export_output(
    agent_id: &str,
    project: &str,
    raw_output: &str,
) -> Result<PathBuf, String> {
    if agent_id.starts_with("remote:") {
        return Err(
            "saving a PDF to a local path is not supported on a remote browser home".into(),
        );
    }
    let dest = sikemux_process::files::confine_output_path_for(project, raw_output, "PDF export")?;
    let is_pdf = dest
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));
    if !is_pdf {
        return Err("PDF export outputPath must end with .pdf".into());
    }
    Ok(dest)
}

pub(crate) fn validate_pdf_export_source(source: &std::path::Path) -> Result<PathBuf, String> {
    if !source.is_absolute() {
        return Err(format!("{} is not an absolute path", source.display()));
    }
    if !sikemux_pages::is_artifact_source(source) {
        return Err(format!(
            "PDF export source {} must be an .html, .htm, .md, or .markdown file",
            source.display()
        ));
    }
    let canonical = sikemux_process::files::real_path(source).map_err(|error| {
        format!(
            "PDF export source {} is unavailable: {error}",
            source.display()
        )
    })?;
    if !canonical.is_file() {
        return Err(format!(
            "PDF export source {} is not a regular file",
            canonical.display()
        ));
    }
    if !sikemux_pages::is_artifact_source(&canonical) {
        return Err(format!(
            "PDF export source {} resolves to {} which is not an .html, .htm, .md, or .markdown file",
            source.display(),
            canonical.display()
        ));
    }
    Ok(canonical)
}

pub(crate) fn prepare_pdf_export_html(html: &str) -> String {
    sikemux_pages::network_closed(&sikemux_pages::prepare(html), &[])
}

fn write_confined_pdf(
    agent_id: &str,
    project: &str,
    raw_output: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let dest = validate_pdf_export_output(agent_id, project, raw_output)?;
    if let Some(parent) = dest.parent() {
        if !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "could not create PDF output folder {}: {error}",
                    parent.display()
                )
            })?;
        }
    }
    let verified = validate_pdf_export_output(agent_id, project, raw_output)?;
    sikemux_process::files::write_atomic(&verified, bytes, false)
        .map_err(|error| format!("could not save PDF to {}: {error}", verified.display()))?;
    Ok(verified)
}

fn requested_tab(params: &Value) -> Option<&str> {
    params
        .get("tabId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

fn is_background_call(
    method: &str,
    params: &Value,
    manager: &BrowserManager,
    agent_id: &str,
) -> bool {
    if method == "browser.handoff" && params.get("focus").and_then(Value::as_bool) != Some(true) {
        return true;
    }
    if params.get("background").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if params.get("background").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    if let Some(tab_id) = requested_tab(params) {
        if manager.active_tab_id(agent_id).as_deref() != Some(tab_id) {
            return true;
        }
    }
    method == "browser.navigate"
        && params.get("newTab").and_then(Value::as_bool) == Some(true)
        && params.get("background").and_then(Value::as_bool) != Some(false)
        && manager.active_is_yours(agent_id)
}

/// Files the action made the page download, given a moment to finish so the
/// agent gets a path it can use straight away.
fn saved_files(manager: &BrowserManager, agent_id: &str, mark: u64) -> Vec<Value> {
    manager
        .settled_downloads_since(agent_id, mark, DOWNLOAD_WAIT)
        .into_iter()
        .map(|file| json!(file))
        .collect()
}

/// An unloaded tab loads its page again before the agent's tools touch it.
fn wait_for_reload(manager: &BrowserManager, agent_id: &str, tab_id: Option<&str>) {
    if let Ok((tab_id, _)) = manager.tab_view(agent_id, tab_id) {
        sikemux_base::runtime::block_on(manager.wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT));
    }
}

fn tab_ids(manager: &BrowserManager, agent_id: &str) -> Vec<String> {
    manager
        .snapshot(agent_id)
        .map(|snapshot| snapshot.tabs.into_iter().map(|tab| tab.id).collect())
        .unwrap_or_default()
}

/// Tabs the page opened during an action, such as a link with a new-window
/// target, which leave the agent on a tab it did not choose.
fn opened_tabs(manager: &BrowserManager, agent_id: &str, before: &[String]) -> Vec<Value> {
    manager
        .snapshot(agent_id)
        .map(|snapshot| {
            snapshot
                .tabs
                .iter()
                .filter(|tab| !before.contains(&tab.id))
                .map(|tab| json!({ "tabId": tab.id, "url": tab.url, "active": tab.active }))
                .collect()
        })
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
async fn run(
    manager: &BrowserManager,
    agent_id: &str,
    project: &str,
    vault: Option<&ResolveVault>,
    resolve_profile: Option<&ResolveProfile>,
    profiles: &[AgentProfileInfo],
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_owned);
    let index = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_u64)
            .map(|value| value as usize)
    };
    let req_tab = requested_tab(params);
    let text = &text;
    let index = &index;
    let fut: std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + '_>> =
        match method {
            "browser.handoff" => {
                return {
                    let focus = params
                        .get("focus")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let release_lock = params
                        .get("releasePersonLock")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let note = text("note").filter(|s| !s.trim().is_empty());
                    let caller_label = text("_callerLabel");
                    let to_agent_id = text("_resolvedToAgentId");
                    let to_label = text("_resolvedToLabel");
                    let from_agent_id = text("_resolvedFromAgentId");
                    let from_label = text("_resolvedFromLabel");
                    let now_ms = sikemux_process::clock::epoch_ms();

                    if let Some(target_id) = to_agent_id {
                        let id = match req_tab {
                            Some(id) => id.to_owned(),
                            None => resolve_tab(manager, agent_id, None)?.0,
                        };
                        manager.guard_signing_in(&id)?;
                        if !release_lock {
                            crate::person::leave_be(&id)?;
                        } else {
                            manager.release_person_lock(&id);
                        }
                        let handoff = crate::TabHandoff {
                            from_agent_id: agent_id.to_owned(),
                            from_label: caller_label.clone(),
                            note: note.clone(),
                            at_ms: now_ms,
                        };
                        let tab = manager
                            .transfer_tab(&id, &target_id, focus, Some(handoff.clone()))
                            .map_err(|error| error.to_string())?;
                        return Ok(json!({
                            "ok": true,
                            "action": "transferred",
                            "tabId": tab.id,
                            "url": tab.url,
                            "title": tab.title,
                            "from": caller_label.unwrap_or_else(|| agent_id.to_owned()),
                            "to": to_label.unwrap_or(target_id),
                            "focus": focus,
                            "note": note,
                            "handoff": handoff,
                        }));
                    }

                    if let Some(source_id) = from_agent_id {
                        let id = match req_tab {
                            Some(id) => {
                                if manager.owner_of(id).as_deref() != Some(source_id.as_str()) {
                                    return Err(format!(
                                        "tab {id} is not open on {}'s desk",
                                        from_label.as_deref().unwrap_or(&source_id)
                                    ));
                                }
                                id.to_owned()
                            }
                            None => manager.active_tab_id(&source_id).ok_or_else(|| {
                                format!(
                                    "{} has no open browser tabs to hand off",
                                    from_label.as_deref().unwrap_or(&source_id)
                                )
                            })?,
                        };
                        manager.guard_signing_in(&id)?;
                        if !release_lock {
                            crate::person::leave_be(&id)?;
                        } else {
                            manager.release_person_lock(&id);
                        }
                        let handoff = crate::TabHandoff {
                            from_agent_id: source_id.clone(),
                            from_label: from_label.clone(),
                            note: note.clone(),
                            at_ms: now_ms,
                        };
                        let tab = manager
                            .transfer_tab(&id, agent_id, focus, Some(handoff.clone()))
                            .map_err(|error| error.to_string())?;
                        return Ok(json!({
                            "ok": true,
                            "action": "claimed",
                            "tabId": tab.id,
                            "url": tab.url,
                            "title": tab.title,
                            "from": from_label.unwrap_or(source_id),
                            "to": caller_label.unwrap_or_else(|| agent_id.to_owned()),
                            "focus": focus,
                            "note": note,
                            "handoff": handoff,
                        }));
                    }

                    if release_lock {
                        let id = match req_tab {
                            Some(id) => id.to_owned(),
                            None => resolve_tab(manager, agent_id, None)?.0,
                        };
                        manager.guard_signing_in(&id)?;
                        manager.release_person_lock(&id);
                        let page = manager.page(agent_id, &id);
                        return Ok(json!({
                            "ok": true,
                            "action": "unlocked",
                            "tabId": id,
                            "url": page.as_ref().map(|p| p.url.as_str()).unwrap_or_default(),
                            "title": page.as_ref().map(|p| p.title.as_str()).unwrap_or_default(),
                        }));
                    }

                    let tabs = manager
                        .snapshot(agent_id)
                        .map(|s| s.tabs)
                        .unwrap_or_default();
                    let list: Vec<Value> = tabs
                        .into_iter()
                        .map(|tab| {
                            let pinned = manager.is_takeover_pinned(&tab.id);
                            json!({
                                "tabId": tab.id,
                                "url": tab.url,
                                "title": tab.title,
                                "active": tab.active,
                                "personLocked": tab.person_locked,
                                "takeoverPinned": pinned,
                                "handoff": tab.handoff,
                            })
                        })
                        .collect();
                    Ok(json!({
                        "ok": true,
                        "action": "status",
                        "tabs": list,
                    }))
                }
            }
            "browser.tab.close" => {
                return {
                    let id = match req_tab {
                        Some(id) => id.to_owned(),
                        None => resolve_tab(manager, agent_id, None)?.0,
                    };
                    manager.guard_signing_in(&id)?;
                    let closed = manager.close_tab(agent_id, &id).is_ok();
                    let mut result = tabs(manager, agent_id);
                    if !closed {
                        put(
                            &mut result,
                            "note",
                            json!(format!("{id} {}", manager.why_gone(&id))),
                        );
                    }
                    Ok(result)
                }
            }
            "browser.navigate" => Box::pin(async move {
                let url = match (text("url"), text("go")) {
                    (Some(_), Some(_)) => return Err("pass url or go, not both".into()),
                    (None, Some(go)) => return step(manager, agent_id, req_tab, &go, params).await,
                    (None, None) => return Err("url or go is required".into()),
                    (Some(url), None) => url,
                };
                let roots = allowed_local_roots(project, Some(agent_id), true);
                let url = manager
                    .page_url_within(&url, &roots)
                    .map_err(|error| error.to_string())?;
                let wanted = url.clone();
                let explicit_profile = text("profile").filter(|value| !value.trim().is_empty());
                let explicit_bg = params.get("background").and_then(Value::as_bool);
                let mut new_tab = params.get("newTab").and_then(Value::as_bool) == Some(true);
                let started = Instant::now();
                let mut note = None;
                let mut target_id = if !new_tab {
                    if let Some(id) = req_tab {
                        let (id, _) = resolve_tab(manager, agent_id, Some(id))?;
                        Some(id)
                    } else {
                        manager
                            .active_view(agent_id)
                            .ok()
                            .filter(|(id, _)| {
                                manager
                                    .page(agent_id, id)
                                    .is_some_and(|page| !manager.is_artifact_page(&page))
                            })
                            .map(|(id, _)| id)
                    }
                } else {
                    None
                };
                let resolved_profile =
                    if new_tab || target_id.is_none() || explicit_profile.is_some() {
                        match resolve_profile {
                            Some(resolver) => {
                                Some(resolver(explicit_profile.clone(), wanted.clone()).await?)
                            }
                            None => None,
                        }
                    } else {
                        None
                    };
                let active_profiles: &[AgentProfileInfo] = resolved_profile
                    .as_ref()
                    .map(|resolved| resolved.profiles.as_slice())
                    .unwrap_or(profiles);
                if let (Some(existing_id), Some(resolved)) =
                    (target_id.as_deref(), &resolved_profile)
                {
                    if explicit_profile.is_some() {
                        let existing_profile =
                            manager.tab_profile(agent_id, existing_id).profile_id;
                        if existing_profile != resolved.tab_profile.profile_id {
                            target_id = None;
                            new_tab = true;
                        }
                    }
                }
                let non_stealing = explicit_bg == Some(true)
                    || (explicit_bg.is_none() && manager.active_is_yours(agent_id));
                if new_tab {
                    let wanted_profile_id = resolved_profile
                        .as_ref()
                        .and_then(|resolved| resolved.tab_profile.profile_id.as_deref());
                    if let Some(tab_id) =
                        manager.same_site_tab_in_profile(agent_id, &url, wanted_profile_id)
                    {
                        if !non_stealing {
                            manager
                                .switch_tab(agent_id, &tab_id)
                                .map_err(|error| error.to_string())?;
                        }
                        target_id = Some(tab_id);
                        new_tab = false;
                        note = Some("your tab on this site was used rather than opening another; close tabs you are done with");
                    }
                }
                let redirect_policy = params
                    .get("_navPolicy")
                    .and_then(crate::manager::TabRedirectPolicy::from_internal_param);
                let preserve_policy = params
                    .get("_preserveNavPolicy")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut acting = ActingGuard::new(manager, agent_id);
                let mut closed = None;
                let mut tabs_changed = false;
                let tab_id = if new_tab || target_id.is_none() {
                    closed = manager.make_room(agent_id);
                    tabs_changed = true;
                    let background = explicit_bg == Some(true);
                    let activate = match explicit_bg {
                        Some(true) => false,
                        Some(false) => true,
                        None => !manager.active_is_yours(agent_id),
                    };
                    let tab_profile = resolved_profile
                        .as_ref()
                        .map(|resolved| resolved.tab_profile.clone())
                        .unwrap_or_default();
                    let tab_id = manager
                        .open_tab_in_profile_with_policy(
                            agent_id,
                            Some(&url),
                            Viewport::preset("desktop"),
                            activate,
                            background,
                            tab_profile,
                            redirect_policy,
                        )
                        .await
                        .map_err(|error| error.to_string())?;
                    acting.mark_tab(Some(&tab_id));
                    tab_id
                } else {
                    let tab_id = target_id.unwrap_or_default();
                    if preserve_policy {
                        manager.preserve_or_tighten_tab_redirect_policy(&tab_id, redirect_policy);
                    } else {
                        manager.set_tab_redirect_policy(&tab_id, redirect_policy);
                    }
                    if explicit_bg == Some(false)
                        && manager.active_tab_id(agent_id).as_deref() != Some(tab_id.as_str())
                    {
                        manager
                            .switch_tab(agent_id, &tab_id)
                            .map_err(|error| error.to_string())?;
                    }
                    if let Some(dialog) = manager.dialog(&tab_id) {
                        return Err(native::dialog_blocked_error(&dialog));
                    }
                    let current = manager
                        .page(agent_id, &tab_id)
                        .map(|page| page.url)
                        .unwrap_or_default();
                    manager.guard_signing_in(&tab_id)?;
                    crate::person::leave_be(&tab_id)?;
                    manager.drop_login_capture_for_agent_action(&tab_id);
                    acting.mark_tab(Some(&tab_id));
                    if !crate::address::same_site(&current, &wanted) {
                        manager.hand_back(agent_id, &tab_id);
                    }
                    if current == wanted {
                        let before_seq = manager.nav_seq(&tab_id);
                        manager
                            .reload_tab_by_id(agent_id, &tab_id)
                            .map_err(|error| error.to_string())?;
                        manager
                            .wait_for_nav_start(agent_id, &tab_id, before_seq, NAV_START_WAIT)
                            .await;
                        note = Some("the tab was already on this url, so it was reloaded");
                    } else {
                        if crate::address::same_document(&current, &wanted) {
                            note = Some("only the #fragment changed, so the page moved within itself and did not load again; use browser_navigate with go reload to load it afresh");
                        }
                        manager
                            .navigate_tab(agent_id, &tab_id, &url)
                            .map_err(|error| error.to_string())?;
                    }
                    tab_id
                };
                let load_timeout = match (
                    params.pointer("/waitFor/timeoutMs").and_then(Value::as_u64),
                    params
                        .pointer("/waitFor/networkIdle")
                        .and_then(Value::as_bool)
                        == Some(true),
                ) {
                    (Some(asked), true) => LOAD_TIMEOUT
                        .min(Duration::from_millis(asked))
                        .min(NAV_NETWORK_IDLE_LOAD_CAP),
                    (Some(asked), false) => LOAD_TIMEOUT.min(Duration::from_millis(asked)),
                    (None, true) => NAV_NETWORK_IDLE_LOAD_CAP,
                    (None, false) => LOAD_TIMEOUT,
                };
                let _ = manager
                    .wait_until_loaded(agent_id, &tab_id, load_timeout)
                    .await;
                if let Ok((_, view)) = manager.tab_view(agent_id, Some(&tab_id)) {
                    call_page_settle_tab(manager, &tab_id, &view).await;
                }
                if manager.viewport(agent_id, &tab_id).is_some() {
                    let _ = manager.settle_viewport(agent_id, &tab_id).await;
                }
                let mut result = arrived(
                    manager,
                    agent_id,
                    &tab_id,
                    params,
                    started,
                    tabs_changed,
                    Some(&wanted),
                )
                .await?;
                attach_profile_to_result(
                    &mut result,
                    manager,
                    agent_id,
                    &tab_id,
                    active_profiles,
                    false,
                );
                if let Some(note) = note {
                    put(&mut result, "note", json!(note));
                }
                if let Some(closed) = closed {
                    put(
                        &mut result,
                        "closedTab",
                        json!(format!(
                    "you had {} tabs of your own, so the one unused longest, {closed}, was closed",
                    crate::manager::AGENT_TAB_LIMIT
                )),
                    );
                }
                Ok(result)
            }),
            "browser.state" => Box::pin(async move {
                if req_tab.is_none() && resolve_tab(manager, agent_id, None).is_err() {
                    let mut result = tabs_with_profiles(manager, agent_id, profiles);
                    if profiles.len() > 1 {
                        put(&mut result, "profiles", profiles_json(profiles));
                    }
                    return Ok(result);
                }
                let part = text_part(params)?;
                if let Some(selector) = text("selector") {
                    let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                    manager.guard_signing_in(&tab_id)?;
                    return call(&view, "extract", &[json!(selector), part]).await;
                }
                let (tab_id, _) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                let full_text = params.get("fullText").and_then(Value::as_bool) == Some(true);
                let mut result =
                    read_state(manager, agent_id, &tab_id, "full", full_text, part, true).await?;
                attach_profile_to_result(&mut result, manager, agent_id, &tab_id, profiles, true);
                let downloads = manager.recent_downloads(agent_id);
                if !downloads.is_empty() {
                    put(&mut result, "downloads", json!(downloads));
                }
                Ok(result)
            }),
            "browser.find" => Box::pin(async move {
                let query = text("query").ok_or("query is required")?;
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                call(&view, "find", &[json!(query), json!(text("role"))]).await
            }),
            "browser.click" => Box::pin(async move {
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                manager.drop_login_capture_for_agent_action(&tab_id);
                let (x, y, mut result) = target(&view, params, "index", "x", "y").await?;
                let may_navigate = result
                    .as_object_mut()
                    .and_then(|map| map.remove("mayNavigate"))
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                let covered_tag = result
                    .as_object_mut()
                    .and_then(|map| map.remove("coveredTag"))
                    .and_then(|value| value.as_str().map(str::to_owned));
                let hover = params.get("hover").and_then(Value::as_bool) == Some(true);
                if !hover {
                    if let Some(covered_by) = result
                        .get("covered")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        let idx = result.get("index").and_then(Value::as_u64);
                        let lbl = result.get("label").and_then(Value::as_str).unwrap_or("");
                        let target_desc = match (idx, lbl.is_empty()) {
                            (Some(i), false) => format!("element [{i}] (\"{lbl}\")"),
                            (Some(i), true) => format!("element [{i}]"),
                            (None, false) => format!("\"{lbl}\""),
                            (None, true) => "the target element".to_owned(),
                        };
                        let cover_desc = match covered_tag.as_deref() {
                            Some(tag) => format!("<{tag}> \"{covered_by}\""),
                            None => format!("\"{covered_by}\""),
                        };
                        return Err(format!(
                        "{target_desc} is covered by {cover_desc}; nothing was clicked — dismiss or scroll past the covering element first"
                    ));
                    }
                }
                let clicks = if params.get("double").and_then(Value::as_bool) == Some(true) {
                    2
                } else {
                    1
                };
                show_pointer(&view, x, y, !hover).await;
                native::mouse(&view, Mouse::Move, x, y, 0).await?;
                if hover {
                    put(
                        &mut result,
                        "hover",
                        call(&view, "hover", &[json!(x), json!(y)]).await?,
                    );
                }
                if !hover {
                    let before_seq = manager.nav_seq(&tab_id);
                    for count in 1..=clicks {
                        native::mouse(&view, Mouse::Down, x, y, count).await?;
                        native::mouse(&view, Mouse::Up, x, y, count).await?;
                    }
                    call_page_settle_tab(manager, &tab_id, &view).await;
                    let _ = manager
                        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                        .await;
                    wait_for_triggered_navigation(
                        manager,
                        agent_id,
                        &tab_id,
                        &view,
                        before_seq,
                        may_navigate,
                    )
                    .await;
                }
                put(
                    &mut result,
                    "action",
                    json!(if hover {
                        "hovered"
                    } else if clicks == 2 {
                        "double-clicked"
                    } else {
                        "clicked"
                    }),
                );
                if hover {
                    settle(manager, agent_id, &tab_id, &view).await;
                }
                merge(
                    result,
                    report(manager, agent_id, &tab_id, params, false).await?,
                )
            }),
            "browser.upload" => Box::pin(async move {
                let raw_paths = params
                    .get("paths")
                    .and_then(Value::as_array)
                    .ok_or("paths is required")?;
                if raw_paths.is_empty() || raw_paths.len() > MAX_UPLOAD_FILES {
                    return Err(format!("pass between 1 and {MAX_UPLOAD_FILES} files"));
                }
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                manager.drop_login_capture_for_agent_action(&tab_id);
                let page_url = manager
                    .page(agent_id, &tab_id)
                    .map(|page| page.url)
                    .unwrap_or_default();
                let mut paths = Vec::with_capacity(raw_paths.len());
                let mut names = Vec::with_capacity(raw_paths.len());
                let mut staged_guard = StagedFilesGuard::new();
                let mut had_vault = false;
                for item in raw_paths {
                    let raw = item.as_str().ok_or("paths must be strings")?;
                    if is_vault_ref(raw) {
                        let resolver =
                            vault.ok_or("Vault blind-upload is unavailable on this host")?;
                        let resolved = resolver(
                            raw.trim().to_owned(),
                            page_url.clone(),
                            "browser.upload".to_owned(),
                            true,
                        )
                        .await?;
                        let VaultResolved::File {
                            staged_path,
                            display_name,
                        } = resolved
                        else {
                            return Err(format!("{raw} is not a Vault document"));
                        };
                        staged_guard.push(staged_path.clone());
                        paths.push(staged_path);
                        names.push(display_name);
                        had_vault = true;
                    } else {
                        let path = std::path::PathBuf::from(raw);
                        if !path.is_absolute() {
                            return Err(format!("{} is not an absolute path", path.display()));
                        }
                        if !path.is_file() {
                            return Err(format!("{} is not a file", path.display()));
                        }
                        let checked = uploadable(manager, agent_id, path, &params["uploadFrom"])?;
                        if let Some(name) = checked.file_name() {
                            names.push(name.to_string_lossy().into_owned());
                        }
                        paths.push(checked);
                    }
                }
                let by_point = params.get("x").is_some() || params.get("y").is_some();
                let input = match by_point {
                    true => Value::Null,
                    false => {
                        call_when_shown(&view, "fileInput", &[element_target(params, "index")])
                            .await?
                    }
                };
                let placed = input.is_object();
                let (x, y, mut result) = match input.get("x").and_then(Value::as_f64) {
                    Some(x) => (
                        x,
                        input.get("y").and_then(Value::as_f64).unwrap_or_default(),
                        input,
                    ),
                    None => target(&view, params, "index", "x", "y").await?,
                };
                let hit_cross_origin_frame = result
                    .get("crossOriginFrame")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || result
                        .get("hit")
                        .and_then(|hit| hit.get("crossOriginFrame"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                let upload_load_seq = manager.load_seq(&tab_id);
                call(&view, "uploadLanded", &[json!(true)]).await?;
                manager.offer_upload(&tab_id, paths);
                show_pointer(&view, x, y, true).await;
                native::mouse(&view, Mouse::Down, x, y, 1).await?;
                native::mouse(&view, Mouse::Up, x, y, 1).await?;
                let started = Instant::now();
                let mut opened = true;
                while manager.upload_pending(&tab_id) {
                    if started.elapsed() >= UPLOAD_TIMEOUT {
                        opened = false;
                        break;
                    }
                    tokio::time::sleep(UPLOAD_POLL).await;
                }
                let cross_origin_frame =
                    opened && (manager.upload_cross_origin(&tab_id) || hit_cross_origin_frame);
                let mut landed = false;
                if cross_origin_frame {
                    tokio::time::sleep(CROSS_ORIGIN_UPLOAD_SETTLE).await;
                    landed = true;
                } else {
                    let landed_by = Instant::now() + UPLOAD_LANDING;
                    while opened && !landed && Instant::now() < landed_by {
                        tokio::time::sleep(UPLOAD_POLL).await;
                        landed = call(&view, "uploadLanded", &[json!(false)]).await? == json!(true);
                    }
                }
                manager.withdraw_upload(&tab_id);
                if placed {
                    call(&view, "unplaceFileInput", &[]).await?;
                }
                if !opened {
                    return Err("that did not open a file chooser; pass the selector or number of a file input, or of the button that opens one".into());
                }
                if !landed {
                    return Err("a file chooser took the files, but no file input on the page changed, so the page did not get them; pass the selector or number of the button or drop zone that opens its chooser instead".into());
                }
                manager.retain_staged_upload(agent_id, &tab_id, staged_guard, upload_load_seq);
                put(&mut result, "uploaded", json!(names));
                if had_vault {
                    put(&mut result, "blindUploaded", json!(true));
                }
                if cross_origin_frame {
                    put(&mut result, "crossOriginFrame", json!(true));
                    put(
                    &mut result,
                    "note",
                    json!("the file chooser ran inside a cross-origin frame, so main-frame DOM verification was skipped"),
                );
                }
                settle(manager, agent_id, &tab_id, &view).await;
                merge(
                    result,
                    report(manager, agent_id, &tab_id, params, false).await?,
                )
            }),
            "browser.drag" => Box::pin(async move {
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                manager.drop_login_capture_for_agent_action(&tab_id);
                let (from_x, from_y, from) =
                    target(&view, params, "fromIndex", "fromX", "fromY").await?;
                let (to_x, to_y, to) = target(&view, params, "toIndex", "toX", "toY").await?;
                let dragged = call(
                    &view,
                    "html5Drag",
                    &[json!(from_x), json!(from_y), json!(to_x), json!(to_y)],
                )
                .await?;
                show_pointer(&view, from_x, from_y, false).await;
                if dragged.get("dropped").is_none() {
                    native::mouse(&view, Mouse::Move, from_x, from_y, 0).await?;
                    native::mouse(&view, Mouse::Down, from_x, from_y, 1).await?;
                    for step in 1..=DRAG_STEPS {
                        let progress = f64::from(step) / f64::from(DRAG_STEPS);
                        tokio::time::sleep(DRAG_STEP_DELAY).await;
                        native::mouse(
                            &view,
                            Mouse::Drag,
                            from_x + (to_x - from_x) * progress,
                            from_y + (to_y - from_y) * progress,
                            1,
                        )
                        .await?;
                    }
                    native::mouse(&view, Mouse::Up, to_x, to_y, 1).await?;
                }
                show_pointer(&view, to_x, to_y, false).await;
                settle(manager, agent_id, &tab_id, &view).await;
                merge(
                    json!({ "from": from, "to": to, "dragged": dragged }),
                    report(manager, agent_id, &tab_id, params, false).await?,
                )
            }),
            "browser.type" => Box::pin(async move {
                let raw_text = text("text").ok_or_else(|| {
                    if params.get("value").is_some() {
                        "text is required (use \"text\", not \"value\")"
                    } else {
                        "text is required: pass text (and optional field, selector, or index)"
                    }
                })?;
                let submit = params
                    .get("submit")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let replace = params.get("replace").and_then(Value::as_bool) == Some(true);
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                manager.drop_login_capture_for_agent_action(&tab_id);
                let (value, blind_ref, blind_masked, blind_sensitive) = if is_vault_ref(&raw_text) {
                    let resolver = vault.ok_or("Vault blind-fill is unavailable on this host")?;
                    let page_url = manager
                        .page(agent_id, &tab_id)
                        .map(|page| page.url)
                        .unwrap_or_default();
                    let resolved = resolver(
                        raw_text.trim().to_owned(),
                        page_url,
                        "browser.type".to_owned(),
                        false,
                    )
                    .await?;
                    let (value, masked_label, redaction_tokens, sensitive) = match resolved {
                        VaultResolved::Text {
                            value,
                            masked_label,
                            redaction_tokens,
                            sensitive,
                        } => (value, masked_label, redaction_tokens, sensitive),
                        VaultResolved::File { staged_path, .. } => {
                            remove_staged_file(&staged_path);
                            return Err(format!(
                            "{raw_text} is a Vault document; use browser_upload or vault_fill on a file input"
                        ));
                        }
                        VaultResolved::Credentials { .. } => {
                            return Err(format!(
                            "{raw_text} is a Vault credentials entry; specify a field like {raw_text}.username or {raw_text}.password for page inputs"
                        ));
                        }
                    };
                    if sensitive {
                        manager.record_blind_secrets(&tab_id, &redaction_tokens);
                    }
                    (
                        value,
                        Some(raw_text.trim().to_owned()),
                        Some(masked_label),
                        sensitive,
                    )
                } else {
                    (raw_text, None, None, false)
                };
                let mut at = serde_json::Map::new();
                if let Some(index) = index("index") {
                    at.insert("index".into(), json!(index));
                }
                if let Some(selector) = text("selector") {
                    at.insert("selector".into(), json!(selector));
                }
                if let Some(field) = text("field") {
                    at.insert("text".into(), json!(field));
                }
                let at = if at.is_empty() {
                    Value::Null
                } else {
                    Value::Object(at)
                };
                let focus_hint = if blind_sensitive {
                    Value::Null
                } else {
                    json!(value)
                };
                let prepared =
                    call_when_shown(&view, "focus", &[at.clone(), focus_hint, json!(replace)])
                        .await?;
                if prepared.get("isSelect") == Some(&json!(true)) {
                    let mut select_params = json!({
                        "tabId": tab_id,
                        "index": prepared.get("index").cloned().unwrap_or(Value::Null),
                        "value": value,
                    });
                    if let Some(report) = params.get("report") {
                        put(&mut select_params, "report", report.clone());
                    }
                    let mut selected =
                        select_option(manager, agent_id, None, &select_params).await?;
                    if blind_sensitive {
                        put(
                            &mut selected,
                            "value",
                            json!(blind_masked.as_deref().unwrap_or("••••••••")),
                        );
                        put(&mut selected, "blindFilled", json!(true));
                        if let Some(ref vref) = blind_ref {
                            put(&mut selected, "vaultRef", json!(vref));
                        }
                    }
                    return Ok(selected);
                }
                let replacing = prepared.get("replacing").and_then(Value::as_bool) == Some(true);
                if let Some(point) = prepared.get("clickFirst") {
                    let coordinate =
                        |key: &str| point.get(key).and_then(Value::as_f64).unwrap_or(0.0);
                    let (x, y) = (coordinate("x"), coordinate("y"));
                    native::mouse(&view, Mouse::Down, x, y, 1).await?;
                    native::mouse(&view, Mouse::Up, x, y, 1).await?;
                }
                if !value.is_empty() {
                    native::insert_text(&view, &value).await?;
                } else if replacing {
                    native::key(&view, "Backspace").await?;
                }
                if let Some(dialog) = manager.dialog(&tab_id) {
                    return Ok(json!({
                        "tabId": tab_id,
                        "typed": if blind_sensitive { Value::Null } else { json!(value.chars().count()) },
                        "blindFilled": blind_ref.is_some(),
                        "into": prepared.get("into").cloned().unwrap_or(Value::Null),
                        "replaced": replacing,
                        "submitted": false,
                        "dialog": dialog,
                        "note": native::dialog_blocked_error(&dialog),
                    }));
                }
                let committed;
                if submit {
                    let before_seq = manager.nav_seq(&tab_id);
                    committed = call(
                        &view,
                        "commitField",
                        &[
                            at.clone(),
                            json!(value),
                            json!(replacing),
                            json!(blind_sensitive),
                        ],
                    )
                    .await?;
                    native::key(&view, "Enter").await?;
                    call_page_settle_tab(manager, &tab_id, &view).await;
                    let _ = manager
                        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                        .await;
                    wait_for_triggered_navigation(
                        manager, agent_id, &tab_id, &view, before_seq, true,
                    )
                    .await;
                } else {
                    committed = call(
                        &view,
                        "commitField",
                        &[
                            at.clone(),
                            json!(value),
                            json!(replacing),
                            json!(blind_sensitive),
                        ],
                    )
                    .await?;
                    call_page_settle_tab(manager, &tab_id, &view).await;
                    let _ = manager
                        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                        .await;
                }
                let mut typed = merge(
                    json!({
                        "tabId": tab_id,
                        "typed": if blind_sensitive { Value::Null } else { json!(value.chars().count()) },
                        "into": prepared.get("into").cloned().unwrap_or(Value::Null),
                        "replaced": replacing,
                        "submitted": submit,
                    }),
                    committed,
                )?;
                if let Some(ref vref) = blind_ref {
                    put(&mut typed, "blindFilled", json!(true));
                    put(&mut typed, "vaultRef", json!(vref));
                    if blind_sensitive {
                        put(
                            &mut typed,
                            "value",
                            json!(blind_masked.as_deref().unwrap_or("••••••••")),
                        );
                    }
                } else if let Some(warning) = typing_missed(&value, &typed) {
                    put(&mut typed, "warning", json!(warning));
                }
                if submit {
                    return merge(
                        typed,
                        report(manager, agent_id, &tab_id, params, false).await?,
                    );
                }
                if let Some(dialog) = manager.dialog(&tab_id) {
                    put(&mut typed, "dialog", json!(dialog));
                    put(
                        &mut typed,
                        "note",
                        json!(native::dialog_blocked_error(&dialog)),
                    );
                }
                Ok(typed)
            }),
            "browser.press" => Box::pin(async move {
                let key = text("key").ok_or("key is required")?;
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                manager.drop_login_capture_for_agent_action(&tab_id);
                let is_enter = plain_enter(&key);
                let before_seq = manager.nav_seq(&tab_id);
                native::key(&view, &key).await?;
                call_page_settle_tab(manager, &tab_id, &view).await;
                let _ = manager
                    .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                    .await;
                wait_for_triggered_navigation(
                    manager, agent_id, &tab_id, &view, before_seq, is_enter,
                )
                .await;
                merge(
                    json!({ "pressed": key }),
                    report(manager, agent_id, &tab_id, params, false).await?,
                )
            }),
            "browser.drive" => Box::pin(async move {
                drive::run_tool(
                    manager,
                    agent_id,
                    project,
                    vault,
                    resolve_profile,
                    profiles,
                    params,
                )
                .await
            }),
            "browser.dialog" => Box::pin(async move {
                let has_dialog_input = params.get("text").is_some()
                    || params.get("vaultRef").is_some()
                    || params.get("username").is_some()
                    || params.get("password").is_some();
                let accept = params
                    .get("accept")
                    .and_then(Value::as_bool)
                    .or_else(|| has_dialog_input.then_some(true))
                    .ok_or("accept is required")?;
                let (mut tab_id, mut view) = resolve_tab(manager, agent_id, req_tab)?;
                // Brief settle wait so a JS alert/confirm/prompt fired by the previous click/nav can arrive.
                let dialog_wait_until = Instant::now() + Duration::from_millis(1500);
                let dialog = loop {
                    if let Some(d) = manager.dialog(&tab_id) {
                        break Some(d);
                    }
                    if req_tab.is_none() {
                        if let Some(other_id) = tab_ids(manager, agent_id)
                            .into_iter()
                            .find(|id| id != &tab_id && manager.dialog(id).is_some())
                        {
                            if let Ok((found_id, found_view)) =
                                resolve_tab(manager, agent_id, Some(&other_id))
                            {
                                if let Some(d) = manager.dialog(&found_id) {
                                    tab_id = found_id;
                                    view = found_view;
                                    break Some(d);
                                }
                            }
                        }
                    }
                    if Instant::now() >= dialog_wait_until {
                        break None;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                };
                let Some(dialog) = dialog else {
                    if req_tab.is_some() {
                        if let Some(other_id) = tab_ids(manager, agent_id)
                            .into_iter()
                            .find(|id| id != &tab_id && manager.dialog(id).is_some())
                        {
                            return Err(format!(
                            "no dialog is open in tab {tab_id}; an open dialog is waiting in tab {other_id} (pass tabId: \"{other_id}\")"
                        ));
                        }
                    }
                    if params.get("vaultRef").is_some()
                        || params.get("username").is_some()
                        || params.get("password").is_some()
                    {
                        return Err("no HTTP auth challenge is open in this tab; pass vault:<id>.<field> to vault_fill or browser_type to fill a page input".into());
                    }
                    return Err("no dialog is open in this tab".into());
                };
                manager.guard_signing_in(&tab_id)?;
                manager.drop_login_capture_for_agent_action(&tab_id);
                if let Some(auth) = dialog.auth {
                    let mut blind_refs: Vec<String> = Vec::new();
                    let creds = if !accept {
                        None
                    } else {
                        let vault_ref = text("vaultRef")
                            .or_else(|| text("text"))
                            .filter(|s| !s.trim().is_empty());
                        let raw_user = text("username");
                        let raw_pass = text("password");
                        if vault_ref.is_some() && (raw_user.is_some() || raw_pass.is_some()) {
                            return Err(
                                "pass text (vault:<id>) or username/password, not both".into()
                            );
                        }
                        let auth_domain = auth.host.clone();
                        if let Some(vref) = vault_ref {
                            if !is_vault_ref(&vref) {
                                return Err(format!(
                                "for HTTP auth, text must be a vault:<id> reference (got '{vref}'); pass username and password instead"
                            ));
                            }
                            let resolver =
                                vault.ok_or("Vault blind-fill is unavailable on this host")?;
                            let resolved = resolver(
                                vref.trim().to_owned(),
                                auth_domain,
                                "browser.dialog".to_owned(),
                                false,
                            )
                            .await?;
                            let VaultResolved::Credentials {
                                username,
                                password,
                                redaction_tokens,
                                ..
                            } = resolved
                            else {
                                if let VaultResolved::File { staged_path, .. } = resolved {
                                    remove_staged_file(&staged_path);
                                }
                                return Err(format!(
                                "{vref} is not a Vault secrets entry; pass vault:<id> for a Secrets entry or username/password with vault:<id>.<field>"
                            ));
                            };
                            manager.record_blind_secrets(&tab_id, &redaction_tokens);
                            blind_refs.push(vref.trim().to_owned());
                            Some((username, password))
                        } else if raw_user.is_some() || raw_pass.is_some() {
                            let username = match raw_user {
                                Some(raw) if is_vault_ref(&raw) => {
                                    let resolver = vault
                                        .ok_or("Vault blind-fill is unavailable on this host")?;
                                    let resolved = resolver(
                                        raw.trim().to_owned(),
                                        auth_domain.clone(),
                                        "browser.dialog".to_owned(),
                                        false,
                                    )
                                    .await?;
                                    let VaultResolved::Text {
                                        value,
                                        redaction_tokens,
                                        sensitive,
                                        ..
                                    } = resolved
                                    else {
                                        if let VaultResolved::File { staged_path, .. } = resolved {
                                            remove_staged_file(&staged_path);
                                        }
                                        return Err(format!(
                                        "{raw} must resolve to a single Vault field (vault:<id>.username), or pass text: \"vault:<id>\""
                                    ));
                                    };
                                    if sensitive {
                                        manager.record_blind_secrets(&tab_id, &redaction_tokens);
                                    }
                                    blind_refs.push(raw.trim().to_owned());
                                    value
                                }
                                Some(raw) => raw,
                                None => String::new(),
                            };
                            let password = match raw_pass {
                                Some(raw) if is_vault_ref(&raw) => {
                                    let resolver = vault
                                        .ok_or("Vault blind-fill is unavailable on this host")?;
                                    let resolved = resolver(
                                        raw.trim().to_owned(),
                                        auth_domain,
                                        "browser.dialog".to_owned(),
                                        false,
                                    )
                                    .await?;
                                    let VaultResolved::Text {
                                        value,
                                        redaction_tokens,
                                        ..
                                    } = resolved
                                    else {
                                        if let VaultResolved::File { staged_path, .. } = resolved {
                                            remove_staged_file(&staged_path);
                                        }
                                        return Err(format!(
                                        "{raw} must resolve to a single Vault field (vault:<id>.password), or pass text: \"vault:<id>\""
                                    ));
                                    };
                                    manager.record_blind_secrets(&tab_id, &redaction_tokens);
                                    blind_refs.push(raw.trim().to_owned());
                                    value
                                }
                                Some(raw) => raw,
                                None => String::new(),
                            };
                            if !password.is_empty() {
                                let encoded = base64::engine::general_purpose::STANDARD
                                    .encode(format!("{username}:{password}"));
                                manager.record_raw_blind_secrets(
                                    &tab_id,
                                    &[password.clone(), encoded],
                                );
                            }
                            Some((username, password))
                        } else {
                            return Err(format!(
                            "HTTP auth challenge on {} requires text: \"vault:<id>\" or username/password (which may be vault:<id>.<field> refs), or accept: false to cancel",
                            auth.display_host()
                        ));
                        }
                    };
                    native::answer_auth(&view, &tab_id, creds).await?;
                    let _ = manager
                        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                        .await;
                    if manager.dialog(&tab_id).is_none() {
                        call_page_settle_tab(manager, &tab_id, &view).await;
                    }
                    let mut res = report(manager, agent_id, &tab_id, params, false).await?;
                    if !blind_refs.is_empty() {
                        put(&mut res, "blindFilled", json!(true));
                        if let [only] = blind_refs.as_slice() {
                            put(&mut res, "vaultRef", json!(only));
                        } else {
                            put(&mut res, "vaultRefs", json!(blind_refs));
                        }
                    }
                    return Ok(res);
                }
                native::answer_dialog(&view, &tab_id, accept, text("text")).await?;
                settle(manager, agent_id, &tab_id, &view).await;
                report(manager, agent_id, &tab_id, params, false).await
            }),
            "browser.scroll" => Box::pin(async move {
                let delta = params
                    .get("deltaY")
                    .and_then(Value::as_f64)
                    .map(|delta| delta.clamp(-20_000.0, 20_000.0));
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                let scrolled = call(
                    &view,
                    "scroll",
                    &[
                        json!(delta),
                        element_target(params, "index"),
                        json!(text("to")),
                    ],
                )
                .await?;
                call_page_settle_tab(manager, &tab_id, &view).await;
                Ok(scrolled)
            }),
            "browser.network" => Box::pin(async move {
                let since_current = match text("since").as_deref() {
                    None => false,
                    Some("navigation") => true,
                    Some(_) => return Err("since must be \"navigation\"".into()),
                };
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                let passed = |key: &str| params.get(key).cloned().unwrap_or(Value::Null);
                let mut result = read_records(
                    &view,
                    "network",
                    &[
                        passed("limit"),
                        passed("filter"),
                        passed("method"),
                        passed("status"),
                        passed("id"),
                    ],
                )
                .await
                .unwrap_or_else(|error| json!({ "recording": false, "note": error }));
                if params.get("id").is_some() {
                    return Ok(result);
                }
                let needle = text("filter").map(|filter| filter.to_lowercase());
                let documents: Vec<_> = manager
                    .documents(&tab_id, since_current)
                    .into_iter()
                    .filter(|load| {
                        needle
                            .as_ref()
                            .is_none_or(|needle| load.url.to_lowercase().contains(needle))
                    })
                    .collect();
                if let Value::Object(map) = &mut result {
                    map.insert("documents".into(), json!(documents));
                }
                Ok(result)
            }),
            "browser.evaluate" => Box::pin(async move {
                let script = text("script").ok_or("script is required")?;
                let started = Instant::now();
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                manager.drop_login_capture_for_agent_action(&tab_id);
                manager
                    .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                    .await;
                let limit = Duration::from_millis(
                    params
                        .get("timeoutMs")
                        .and_then(Value::as_u64)
                        .unwrap_or(SCRIPT_TIMEOUT_MS)
                        .min(MAX_BLOCKING_MS),
                )
                .min(Duration::from_millis(MAX_BLOCKING_MS).saturating_sub(started.elapsed()));
                run_agent_script(
                    &view,
                    &script,
                    limit,
                    Some((manager, agent_id, tab_id.as_str())),
                )
                .await
                .map_err(|error| match error.starts_with(SCRIPT_RAN_OUT) {
                    true => format!("{error}; {WAIT_INSTEAD}"),
                    false => error,
                })
            }),
            "browser.console" => Box::pin(async move {
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                read_records(
                    &view,
                    "console",
                    &[
                        params
                            .get("limit")
                            .and_then(Value::as_u64)
                            .map(|value| json!(value))
                            .unwrap_or(Value::Null),
                        json!(params.get("errors").and_then(Value::as_bool) == Some(true)),
                    ],
                )
                .await
            }),
            "browser.screenshot" => Box::pin(async move {
                let save_to = match params.get("path") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(given)) => {
                        if agent_id.starts_with("remote:") {
                            return Err(
                            "saving a screenshot to a local path is not supported on a remote browser home"
                                .into(),
                        );
                        }
                        Some(sikemux_process::files::confine_output_path(project, given)?)
                    }
                    Some(_) => return Err("path must be a string".into()),
                };
                let held = text("viewport")
                    .map(|name| {
                        Viewport::preset(&name)
                            .and_then(|preset| Viewport::sized(preset.width, preset.height).ok())
                            .ok_or_else(|| "viewport must be desktop, tablet or mobile".to_owned())
                    })
                    .transpose()?;
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                if let Some(fixed) = held {
                    manager
                        .resize_viewport(agent_id, &tab_id, fixed)
                        .map_err(|error| error.to_string())?;
                    manager.settle_viewport(agent_id, &tab_id).await?;
                }
                let visibility_state = prepare_screenshot(&view).await;
                let annotate = params.get("annotate").and_then(Value::as_bool) == Some(true);
                let full_page = params.get("fullPage").and_then(Value::as_bool) == Some(true);
                let named = element_target(params, "index");
                let area = if named == Value::Null {
                    None
                } else {
                    if full_page {
                        return Err("pass fullPage or an element, not both".into());
                    }
                    Some(call_when_shown(&view, "areaOf", &[named]).await?)
                };
                let marked = if annotate {
                    let page = state(manager, agent_id, &tab_id).await?;
                    let shown = call(&view, "showMarks", &[json!(true)]).await?;
                    Some(marked_elements(&page, &shown))
                } else {
                    let _ = call(&view, "pointerVisible", &[json!(false)]).await;
                    None
                };
                let height = if full_page {
                    call(&view, "pageHeight", &[])
                        .await?
                        .as_f64()
                        .map(Some)
                        .ok_or("the page did not report its height")?
                } else {
                    None
                };
                let image = if save_to.is_some() {
                    screenshot_png(&view, height, area.as_ref().map(area_rect)).await
                } else {
                    screenshot(&view, height, area.as_ref().map(area_rect)).await
                };
                let _ = if annotate {
                    call(&view, "showMarks", &[json!(false)]).await
                } else {
                    call(&view, "pointerVisible", &[json!(true)]).await
                };
                let page = manager.page(agent_id, &tab_id).unwrap_or_default();
                let mut result = if let Some(dest) = save_to {
                    let bytes = image?;
                    sikemux_process::files::write_atomic(&dest, &bytes, false).map_err(
                        |error| format!("could not save screenshot to {}: {error}", dest.display()),
                    )?;
                    let mut reply = json!({
                        "tabId": tab_id,
                        "url": page.url,
                        "title": page.title,
                        "path": dest.to_string_lossy(),
                        "mimeType": "image/png",
                        "bytes": bytes.len(),
                    });
                    if let Some((width, height)) = png_dimensions(&bytes) {
                        put(&mut reply, "width", json!(width));
                        put(&mut reply, "height", json!(height));
                    }
                    reply
                } else {
                    json!({
                        "tabId": tab_id,
                        "url": page.url,
                        "title": page.title,
                        "mimeType": "image/jpeg",
                        "data": base64::engine::general_purpose::STANDARD.encode(&image?),
                    })
                };
                if let Some(elements) = marked {
                    put(&mut result, "elements", elements);
                }
                if let Some(area) = area {
                    put(
                        &mut result,
                        "element",
                        json!({ "index": area.get("index"), "label": area.get("label") }),
                    );
                }
                if height.is_some_and(|height| height > MAX_PAGE_HEIGHT) {
                    put(&mut result, "cutAt", json!(MAX_PAGE_HEIGHT));
                }
                if let Some(fixed) = held {
                    put(&mut result, "viewport", json!(fixed));
                }
                if let Some(warning) = hidden_screenshot_warning(visibility_state.as_deref()) {
                    put(&mut result, "warning", json!(warning));
                }
                Ok(result)
            }),
            "browser.record" => Box::pin(async move {
                match params.get("stop").and_then(Value::as_bool) {
                    Some(true) => crate::recording::stop(manager, agent_id).await,
                    _ => crate::recording::start(manager, agent_id, req_tab, text("path")).await,
                }
            }),
            "browser.annotate" => Box::pin(async move {
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                manager.guard_signing_in(&tab_id)?;
                let clear = params.get("clear").and_then(Value::as_bool) == Some(true);
                let placing = ["index", "x", "text"]
                    .iter()
                    .any(|key| params.get(*key).is_some());
                let cleared = if clear {
                    call(&view, "clearAnnotations", &[]).await?
                } else {
                    json!({})
                };
                if !placing {
                    return Ok(cleared);
                }
                let number = |key: &str| params.get(key).cloned().unwrap_or(Value::Null);
                merge(
                    call(
                        &view,
                        "annotate",
                        &[
                            number("index"),
                            number("x"),
                            number("y"),
                            number("text"),
                            number("durationMs"),
                        ],
                    )
                    .await?,
                    cleared,
                )
            }),
            "browser.wait" => Box::pin(async move {
                let (tab_id, _) = target_tab(manager, agent_id, req_tab)?;
                let Some(condition) = wait_condition(params) else {
                    let ms = params
                        .get("ms")
                        .and_then(Value::as_u64)
                        .unwrap_or(1000)
                        .min(MAX_WAIT_MS);
                    tokio::select! {
                        biased;
                        dialog = manager.wait_for_dialog(&tab_id) => {
                            return Err(native::dialog_blocked_error(&dialog));
                        }
                        () = tokio::time::sleep(Duration::from_millis(ms)) => {}
                    }
                    let _ = manager
                        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                        .await;
                    if let Some(dialog) = manager.dialog(&tab_id) {
                        return Err(native::dialog_blocked_error(&dialog));
                    }
                    manager.guard_signing_in(&tab_id)?;
                    let mut result = report(manager, agent_id, &tab_id, params, false).await?;
                    put(&mut result, "note", json!("a fixed wait; a condition such as text, selector, url, networkIdle, script or stable waits only as long as it takes"));
                    return Ok(result);
                };
                let asked = params
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_CONDITION_WAIT_MS);
                let limit = asked.min(MAX_CONDITION_WAIT_MS);
                let mut waited = wait_for(
                    manager,
                    agent_id,
                    &tab_id,
                    &condition,
                    Duration::from_millis(limit),
                )
                .await?;
                if limit < asked && waited.get("met").and_then(Value::as_bool) == Some(false) {
                    put(&mut waited, "cappedAtMs", json!(limit));
                }
                manager.guard_signing_in(&tab_id)?;
                merge(
                    waited,
                    report(manager, agent_id, &tab_id, params, false).await?,
                )
            }),
            "browser.viewport" => Box::pin(async move {
                let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
                let size = |key: &str| {
                    params
                        .get(key)
                        .and_then(Value::as_u64)
                        .map(|value| u32::try_from(value).unwrap_or(u32::MAX))
                };
                let (mut width, mut height) = (size("width"), size("height"));
                if width.is_some() != height.is_some() && text("preset").is_none() {
                    let now = call(&view, "viewportSize", &[]).await?;
                    let current = |key: &str| now.get(key)?.as_u64().map(|value| value as u32);
                    width = width.or_else(|| current("width"));
                    height = height.or_else(|| current("height"));
                }
                let fixed = match (text("preset").as_deref(), width, height) {
                    (Some(_), Some(_), _) | (Some(_), _, Some(_)) => {
                        return Err("pass a preset, or width and height, not both".into())
                    }
                    (Some("fit"), None, None) => Some(None),
                    (Some(name), None, None) => Some(Some(
                        Viewport::preset(name)
                            .ok_or("preset must be desktop, tablet, mobile or fit")?,
                    )),
                    (None, Some(width), Some(height)) => {
                        Some(Some(Viewport::sized(width, height)?))
                    }
                    (None, None, None) => None,
                    (None, _, _) => return Err("pass both width and height".into()),
                };
                if let Some(fixed) = fixed {
                    manager
                        .set_viewport(agent_id, &tab_id, fixed)
                        .map_err(|error| error.to_string())?;
                    let _ = manager
                        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                        .await;
                    manager.settle_viewport(agent_id, &tab_id).await?;
                }
                let (_, view) = target_tab(manager, agent_id, Some(&tab_id))?;
                let mut size = call(&view, "viewportSize", &[]).await?;
                put(&mut size, "tabId", json!(tab_id));
                put(
                    &mut size,
                    "held",
                    json!(manager.viewport(agent_id, &tab_id)),
                );
                Ok(size)
            }),
            BROWSER_PICTURE_METHOD => Box::pin(async move {
                let url = text("url").ok_or("url is required")?;
                let loopback = url::Url::parse(&url).is_ok_and(|url| {
                    url.scheme() == "http"
                        && url.host_str().is_some_and(crate::address::is_loopback_host)
                });
                if !loopback {
                    return Err(
                        "the core takes pictures only of pages served on this machine".into(),
                    );
                }
                let width = text("width").ok_or("width is required")?;
                let fixed =
                    Viewport::preset(&width).ok_or("width must be desktop, tablet or mobile")?;
                let image = manager.private_picture_at(agent_id, &url, fixed).await?;
                Ok(json!({
                    "url": url,
                    "width": fixed.width,
                    "mimeType": "image/jpeg",
                    "data": base64::engine::general_purpose::STANDARD.encode(&image),
                }))
            }),
            "browser.pdf" => Box::pin(async move {
                let raw_output = text("outputPath")
                    .or_else(|| text("output"))
                    .ok_or("outputPath is required")?;
                let _ = validate_pdf_export_output(agent_id, project, &raw_output)?;

                if let Some(raw_source) = text("path").filter(|p| !p.trim().is_empty()) {
                    let source = validate_pdf_export_source(std::path::Path::new(&raw_source))?;
                    let roots = allowed_page_roots(project, Some(agent_id), &source);
                    let width = params
                        .get("width")
                        .and_then(Value::as_u64)
                        .unwrap_or(PAGE_PREVIEW_WIDTH)
                        .clamp(240, 1600);
                    let written_in = source.parent().unwrap_or(&source).to_path_buf();
                    let source_for_build = source.clone();
                    let built = tokio::task::spawn_blocking(move || {
                        let root_refs: Vec<&std::path::Path> =
                            roots.iter().map(PathBuf::as_path).collect();
                        sikemux_pages::build_report(&source_for_build, None, Some(&root_refs))
                    })
                    .await
                    .map_err(|error| error.to_string())??;
                    let prepared = prepare_pdf_export_html(&built.html);
                    let preview_page = manager.temporary_page(
                        &format!("pdf-{}.html", agent_id.replace(':', "-")),
                        prepared,
                        Some(&written_in),
                    )?;
                    let bytes = manager
                        .export_page_pdf(agent_id, preview_page.url(), width as f64)
                        .await?;
                    let dest = write_confined_pdf(agent_id, project, &raw_output, &bytes)?;
                    Ok(json!({
                        "path": dest.to_string_lossy(),
                        "source": source.to_string_lossy(),
                        "mimeType": "application/pdf",
                        "bytes": bytes.len(),
                        "width": width,
                    }))
                } else {
                    let (tab_id, _) = target_tab(manager, agent_id, req_tab)?;
                    manager
                        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                        .await;
                    let bytes = manager.export_pdf(agent_id, &tab_id).await?;
                    let dest = write_confined_pdf(agent_id, project, &raw_output, &bytes)?;
                    let page = manager.page(agent_id, &tab_id).unwrap_or_default();
                    Ok(json!({
                        "tabId": tab_id,
                        "url": page.url,
                        "title": page.title,
                        "path": dest.to_string_lossy(),
                        "mimeType": "application/pdf",
                        "bytes": bytes.len(),
                    }))
                }
            }),
            "browser.page" => Box::pin(async move {
                let source = std::path::PathBuf::from(text("path").ok_or("path is required")?);
                if !source.is_absolute() {
                    return Err(format!("{} is not an absolute path", source.display()));
                }
                let prebuilt = params.get("_prebuilt").and_then(Value::as_bool) == Some(true);
                let roots = allowed_page_roots(project, Some(agent_id), &source);
                let width = params
                    .get("width")
                    .and_then(Value::as_u64)
                    .unwrap_or(PAGE_PREVIEW_WIDTH);
                let written_in =
                    (!prebuilt).then(|| source.parent().unwrap_or(&source).to_path_buf());
                let built = tokio::task::spawn_blocking(move || {
                    let root_refs: Vec<&std::path::Path> =
                        roots.iter().map(PathBuf::as_path).collect();
                    if prebuilt {
                        sikemux_pages::read_prebuilt(&source, &root_refs).map(|html| {
                            sikemux_pages::BuiltPage {
                                html,
                                inlined_assets: Vec::new(),
                            }
                        })
                    } else {
                        sikemux_pages::build_report(&source, None, Some(&root_refs))
                    }
                })
                .await
                .map_err(|error| error.to_string())??;
                let prepared = sikemux_pages::prepare(&built.html);
                let preview_page = manager.temporary_page(
                    &format!("preview-{}.html", agent_id.replace(':', "-")),
                    prepared,
                    written_in.as_deref(),
                )?;
                let mut preview = crate::preview::Preview::open(
                    manager.host(),
                    agent_id,
                    preview_page.url(),
                    (width as f64, PAGE_PREVIEW_HEIGHT as f64),
                    crate::user_agent(),
                    true,
                )?;
                preview.loaded(LOAD_TIMEOUT).await?;
                let view = preview.view();
                call_page_settle(view).await;
                let ran = match text("script") {
                    Some(script) => {
                        let ran = run_agent_script(view, &script, PAGE_SCRIPT_LIMIT, None).await?;
                        call_page_settle(view).await;
                        Some(ran)
                    }
                    None => None,
                };
                let _ =
                    native::wait_helper(view, PREVIEW_READY_SCRIPT, PREVIEW_READY_TIMEOUT).await;
                let content_height = call(view, "contentHeight", &[]).await?;
                let console = read_records(view, "console", &[Value::Null, json!(false)]).await?;
                let lint = native::run_helper(view, PREVIEW_LINT_SCRIPT)
                    .await
                    .ok()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
                let mut result = json!({
                    "width": width,
                    "viewportHeight": PAGE_PREVIEW_HEIGHT,
                    "contentHeight": content_height,
                    "console": console,
                });
                let mut warnings = Vec::new();
                let roster_names: Vec<String> = params
                    .get("_rosterNames")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(lint) = lint.as_ref().and_then(Value::as_object) {
                    if let Some(words) = lint.get("unfoldedWords") {
                        put(&mut result, "unfoldedWords", words.clone());
                    }
                    if let Some(list) = lint.get("warnings").and_then(Value::as_array) {
                        warnings.extend(list.iter().cloned());
                    }
                    if let Some(unloaded) = lint.get("unloadedImages").and_then(Value::as_array) {
                        resolve_unloaded_image_warnings(
                            &mut warnings,
                            unloaded,
                            &built.inlined_assets,
                        );
                    }
                    let visible_text = lint
                        .get("visibleText")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let prose_text = lint
                        .get("proseText")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let non_pre_text = lint
                        .get("nonPreText")
                        .and_then(Value::as_str)
                        .unwrap_or(prose_text);
                    let wide_tables: Vec<sikemux_pages::WideTable> = lint
                        .get("wideTables")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| {
                                    let columns = item.get("columns")?.as_u64()? as usize;
                                    let sample = item
                                        .get("sample")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned();
                                    Some(sikemux_pages::WideTable { columns, sample })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    warnings.extend(audit_preview_content(
                        visible_text,
                        prose_text,
                        non_pre_text,
                        &wide_tables,
                        &roster_names,
                    ));
                }
                if let Some(ran) = ran {
                    put(&mut result, "script", ran);
                }
                if params.get("picture").and_then(Value::as_bool) != Some(false) {
                    if let Some(selector) = text("selector") {
                        let tall = content_height
                            .as_f64()
                            .unwrap_or(PAGE_VIEWPORT_HEIGHT as f64)
                            .clamp(PAGE_VIEWPORT_HEIGHT as f64, MAX_PAGE_HEIGHT);
                        crate::manager::place(
                            view,
                            crate::viewport::Layout::Parked {
                                page: (width as f64, tall),
                            },
                            true,
                            false,
                            None,
                        );
                        call_page_settle(view).await;
                        let area =
                            call_when_shown(view, "areaOf", &[json!({ "selector": selector })])
                                .await?;
                        let image = screenshot(view, None, Some(area_rect(&area))).await?;
                        let saved = sikemux_process::files::usable_temp_dir().join(format!(
                            "sikemux-element-{}.jpg",
                            uuid::Uuid::new_v4().simple()
                        ));
                        std::fs::write(&saved, &image).map_err(|error| {
                            format!("could not write {}: {error}", saved.display())
                        })?;
                        put(&mut result, "saved", json!(saved));
                        put(&mut result, "element", json!(area.get("label")));
                        put(&mut result, "mimeType", json!("image/jpeg"));
                        put(
                            &mut result,
                            "data",
                            json!(base64::engine::general_purpose::STANDARD.encode(&image)),
                        );
                    } else {
                        let full_page =
                            params.get("fullPage").and_then(Value::as_bool) == Some(true);
                        let image = if full_page {
                            let page_height = call(view, "pageHeight", &[])
                                .await?
                                .as_f64()
                                .ok_or("the page did not report its height")?;
                            if page_height > MAX_PAGE_HEIGHT {
                                put(&mut result, "cutAt", json!(MAX_PAGE_HEIGHT));
                            }
                            screenshot(view, Some(page_height), None).await?
                        } else {
                            screenshot(view, None, None).await?
                        };
                        put(&mut result, "mimeType", json!("image/jpeg"));
                        put(
                            &mut result,
                            "data",
                            json!(base64::engine::general_purpose::STANDARD.encode(&image)),
                        );
                    }
                }
                let mobile = if width > MOBILE_PREVIEW_WIDTH {
                    crate::manager::place(
                        view,
                        crate::viewport::Layout::Parked {
                            page: (MOBILE_PREVIEW_WIDTH as f64, MOBILE_PREVIEW_HEIGHT as f64),
                        },
                        true,
                        false,
                        None,
                    );
                    let script = preview_mobile_check_script(true);
                    native::wait_helper(view, &script, MOBILE_CHECK_TIMEOUT)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                } else {
                    let script = preview_mobile_check_script(false);
                    native::run_helper(view, &script)
                        .await
                        .ok()
                        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                };
                merge_mobile_check(&mut result, warnings, mobile);
                Ok(result)
            }),
            _ => return Err("unknown browser method".into()),
        };
    fut.await
}
