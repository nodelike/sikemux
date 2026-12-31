//! Agent tool dispatcher for `desktop_drive` and its internal primitives.

use std::sync::atomic::Ordering;

use serde_json::{json, Map, Value};
use sikemux_base::cli::protocol::{HarnessRequest, DESKTOP_CANCEL_METHOD};

use crate::drive;
use crate::idempotency::{canonical_fingerprint, IdempotencyLookup};
use crate::safety::{
    app_identity, check_key_chord_allowed, check_launch_target_allowed, check_target_allowed,
    check_typed_text_allowed, is_vault_ref, validate_desktop_file_path, CheckWrite, ResolveVault,
    VaultResolved,
};
use crate::tree::{
    diff_snapshots, format_tree_text_opts, nodes_to_json, redact_snapshot, redact_text,
    redact_value, Rect, StoredSnapshot, TreeSnapshot, WindowInfo,
};
use crate::DesktopManager;

pub const ACTING_EVENT: &str = "desktop-acting";
pub(crate) const DEFAULT_BOUNDS_TOLERANCE_PX: f64 = 8.0;

pub(crate) fn is_coordinate_action(kind: &str) -> bool {
    matches!(
        kind,
        "click" | "double_click" | "right_click" | "move" | "scroll" | "drag"
    )
}

pub fn execute_with_host(
    manager: &DesktopManager,
    request: &HarnessRequest,
    check: &CheckWrite,
    vault: Option<&ResolveVault>,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .as_deref()
        .ok_or("desktop tools need the agent's id")?;

    if request.method == DESKTOP_CANCEL_METHOD {
        manager.cancel(agent_id);
        return Ok(json!({ "cancelled": true }));
    }

    let acting = request.method == "desktop.drive";
    if acting {
        manager.emit(ACTING_EVENT, json!({ "agentId": agent_id, "acting": true }));
    }

    let mut result = sikemux_base::runtime::block_on(dispatch_public(
        manager,
        agent_id,
        &request.project,
        check,
        vault,
        &request.method,
        &request.params,
    ));

    if acting {
        manager.emit(
            ACTING_EVENT,
            json!({ "agentId": agent_id, "acting": false }),
        );
    }

    let secrets = manager.blind_secrets(agent_id);
    if !secrets.is_empty() {
        match &mut result {
            Ok(val) => redact_value(val, &secrets),
            Err(err) => *err = redact_text(err, &secrets),
        }
        // Clear plaintext secrets as soon as the turn's result has been redacted.
        manager.clear_blind_secrets(agent_id);
    }
    result
}

async fn dispatch_public(
    manager: &DesktopManager,
    agent_id: &str,
    project: &str,
    check: &CheckWrite,
    vault: Option<&ResolveVault>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    match method {
        "desktop.drive" => drive::run_tool(manager, agent_id, project, check, vault, params).await,
        other => Err(format!("unknown desktop method '{other}'")),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_primitive(
    manager: &DesktopManager,
    agent_id: &str,
    escape_gen: Option<u64>,
    check: &CheckWrite,
    vault: Option<&ResolveVault>,
    op: &str,
    params: &Value,
) -> Result<Value, String> {
    if manager
        .agent_cancel_flag(agent_id)
        .is_some_and(|flag| flag.load(Ordering::Acquire))
    {
        return Err("[human_takeover] Desktop action cancelled.".into());
    }

    match op {
        "capabilities" => {
            let mut req = Map::new();
            req.insert("type".into(), json!("capabilities"));
            manager.call_helper(req).await
        }
        "apps" => {
            let mut req = Map::new();
            req.insert("type".into(), json!("apps"));
            if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
                req.insert("sessionId".into(), json!(sid));
            }
            let mut res = manager.call_helper(req).await?;
            if let Some(apps) = res.get_mut("apps").and_then(Value::as_array_mut) {
                let own_pid = u64::from(std::process::id());
                apps.retain(|a| a.get("pid").and_then(Value::as_u64) != Some(own_pid));
            }
            Ok(res)
        }
        "windows" => {
            let mut req = Map::new();
            req.insert("type".into(), json!("windows"));
            if let Some(wid) = params.get("windowId").and_then(Value::as_u64) {
                req.insert("windowId".into(), json!(wid));
            }
            if let Some(pid) = params.get("pid").and_then(Value::as_u64) {
                req.insert("pid".into(), json!(pid));
            }
            if let Some(app) = params.get("app").and_then(Value::as_str) {
                req.insert("app".into(), json!(app));
            }
            if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
                req.insert("sessionId".into(), json!(sid));
            }
            let mut res = manager.call_helper(req).await?;
            if let Some(windows) = res.get_mut("windows").and_then(Value::as_array_mut) {
                let own_pid = u64::from(std::process::id());
                windows.retain(|w| w.get("pid").and_then(Value::as_u64) != Some(own_pid));
                if let Ok(parsed) =
                    serde_json::from_value::<Vec<WindowInfo>>(Value::Array(windows.clone()))
                {
                    manager.remember_windows(&parsed);
                }
            }
            Ok(res)
        }
        "clipboard_read" => {
            let mut req = Map::new();
            req.insert("type".into(), json!("clipboard_read"));
            let mut res = manager.call_helper(req).await?;
            let secrets = manager.blind_secrets(agent_id);
            if !secrets.is_empty() {
                redact_value(&mut res, &secrets);
            }
            Ok(res)
        }
        "clipboard_write" => {
            let text = params
                .get("text")
                .and_then(Value::as_str)
                .ok_or("clipboard_write requires 'text'")?;
            if is_vault_ref(text) {
                return Err(
                    "vault references cannot be written to the system clipboard; use fill() or type() for blind-fill"
                        .into(),
                );
            }
            let transient = params
                .get("transient")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut req = Map::new();
            req.insert("type".into(), json!("clipboard_write"));
            req.insert("text".into(), json!(text));
            req.insert("transient".into(), json!(transient));
            manager.call_helper(req).await
        }
        "launch" => {
            let app = params
                .get("app")
                .and_then(Value::as_str)
                .ok_or("launch requires 'app' (app name or bundle ID)")?;
            check_launch_target_allowed(app)?;
            let mut req = Map::new();
            req.insert("type".into(), json!("launch"));
            req.insert("app".into(), json!(app));
            manager.call_helper(req).await
        }
        "validate_path" => {
            let path = params
                .get("path")
                .and_then(Value::as_str)
                .ok_or("validate_path requires 'path'")?;
            let allow_missing_leaf = params
                .get("allowMissingLeaf")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let canonical = validate_desktop_file_path(path, allow_missing_leaf)?;
            Ok(json!({
                "ok": true,
                "path": canonical.to_string_lossy(),
            }))
        }
        "state" => handle_state(manager, agent_id, escape_gen, params).await,
        "act" => handle_act(manager, agent_id, escape_gen, check, vault, params).await,
        "screenshot" => handle_screenshot(manager, agent_id, escape_gen, params).await,
        "ocr" => handle_ocr(manager, agent_id, escape_gen, params).await,
        "wait" => handle_wait(manager, agent_id, escape_gen, params).await,
        "isolated" => handle_isolated(manager, params).await,
        other => Err(format!("unknown desktop primitive '{other}'")),
    }
}

fn attach_abort_meta(req: &mut Map<String, Value>, agent_id: &str, escape_gen: Option<u64>) {
    req.insert("agentId".into(), json!(agent_id));
    if let Some(gen) = escape_gen {
        req.insert("escapeGen".into(), json!(gen));
    }
}

async fn resolve_target_window(
    manager: &DesktopManager,
    params: &Value,
) -> Result<WindowInfo, String> {
    let req_wid = params.get("windowId").and_then(Value::as_u64);
    let req_pid = params
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|p| u32::try_from(p).ok());

    // Skip redundant window-list IPC when windowId + pid are already cached from this session.
    if let (Some(wid), Some(pid)) = (req_wid, req_pid) {
        if let Some(cached) = manager.cached_window(wid, Some(pid)) {
            check_target_allowed(&cached)?;
            return Ok(cached);
        }
    }

    let mut req = Map::new();
    req.insert("type".into(), json!("windows"));
    if let Some(wid) = req_wid {
        req.insert("windowId".into(), json!(wid));
    }
    if let Some(pid) = req_pid {
        req.insert("pid".into(), json!(pid));
    }
    if let Some(app) = params.get("app").and_then(Value::as_str) {
        req.insert("app".into(), json!(app));
    }
    if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
        req.insert("sessionId".into(), json!(sid));
    }
    let res = manager.call_helper(req).await?;
    let windows: Vec<WindowInfo> =
        serde_json::from_value(res.get("windows").cloned().unwrap_or_else(|| json!([])))
            .map_err(|e| format!("invalid windows response from desktop helper: {e}"))?;
    manager.remember_windows(&windows);

    let target = if let Some(wid) = req_wid {
        windows
            .into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| format!("window {wid} not found on current display/space"))?
    } else {
        windows
            .into_iter()
            .next()
            .ok_or_else(|| "no matching desktop window found".to_owned())?
    };

    check_target_allowed(&target)?;
    manager.remember_window(&target);
    Ok(target)
}

async fn fetch_raw_snapshot(
    manager: &DesktopManager,
    agent_id: &str,
    escape_gen: Option<u64>,
    window: &WindowInfo,
    params: &Value,
) -> Result<TreeSnapshot, String> {
    let mut req = Map::new();
    req.insert("type".into(), json!("state"));
    req.insert("windowId".into(), json!(window.window_id));
    req.insert("pid".into(), json!(window.pid));
    attach_abort_meta(&mut req, agent_id, escape_gen);
    if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
        req.insert("sessionId".into(), json!(sid));
    }
    if let Some(v) = params.get("includeMenus").and_then(Value::as_bool) {
        req.insert("includeMenus".into(), json!(v));
    }
    if let Some(v) = params.get("maxNodes").and_then(Value::as_u64) {
        req.insert("maxNodes".into(), json!(v));
    }
    if let Some(v) = params.get("maxDepth").and_then(Value::as_u64) {
        req.insert("maxDepth".into(), json!(v));
    }
    if let Some(v) = params.get("deadlineMs").and_then(Value::as_u64) {
        req.insert("deadlineMs".into(), json!(v));
    }

    let raw = manager.call_helper(req).await?;
    let snapshot: TreeSnapshot = serde_json::from_value(raw)
        .map_err(|e| format!("invalid AX tree snapshot from desktop helper: {e}"))?;
    check_target_allowed(&snapshot.window)?;
    Ok(snapshot)
}

async fn handle_state(
    manager: &DesktopManager,
    agent_id: &str,
    escape_gen: Option<u64>,
    params: &Value,
) -> Result<Value, String> {
    let window = resolve_target_window(manager, params).await?;
    let mut snapshot = fetch_raw_snapshot(manager, agent_id, escape_gen, &window, params).await?;
    let secrets = manager.blind_secrets(agent_id);
    if !secrets.is_empty() {
        redact_snapshot(&mut snapshot, &secrets);
    }

    let (previous, current) = manager.record_snapshot(agent_id, snapshot);
    manager.remember_window(&current.snapshot.window);
    let want_diff = params.get("diff").and_then(Value::as_bool) == Some(true);
    let include_bounds = params
        .get("bounds")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let include_nodes = params
        .get("includeNodes")
        .and_then(Value::as_bool)
        .unwrap_or(!want_diff);

    let mut out = format_state_response(
        previous.as_ref(),
        &current,
        want_diff,
        include_nodes,
        include_bounds,
    );

    if let Some(mode) = params.get("screenshot").and_then(Value::as_str) {
        if mode == "window" || mode == "crop" {
            let mut shot_params = json!({
                "windowId": current.snapshot.window.window_id,
                "pid": current.snapshot.window.pid,
                "som": params.get("som").and_then(Value::as_bool).unwrap_or(false),
            });
            if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
                if let Some(map) = shot_params.as_object_mut() {
                    map.insert("sessionId".into(), json!(sid));
                }
            }
            if let Some(crop) = params.get("crop") {
                if let Some(map) = shot_params.as_object_mut() {
                    map.insert("crop".into(), crop.clone());
                }
            }
            let shot = handle_screenshot(manager, agent_id, escape_gen, &shot_params).await?;
            if let Some(map) = out.as_object_mut() {
                map.insert("screenshot".into(), shot);
            }
        }
    }

    Ok(out)
}

fn format_state_response(
    previous: Option<&StoredSnapshot>,
    current: &StoredSnapshot,
    want_diff: bool,
    include_nodes: bool,
    include_bounds: bool,
) -> Value {
    if want_diff {
        if let Some(prev) = previous {
            let mut diff_obj = diff_snapshots(prev, current);
            if let Some(map) = diff_obj.as_object_mut() {
                map.insert("window".into(), json!(current.snapshot.window));
                map.insert("truncated".into(), json!(current.snapshot.truncated));
                map.insert("elapsedMs".into(), json!(current.snapshot.elapsed_ms));
                if include_nodes {
                    map.insert("nodes".into(), json!(nodes_to_json(current)));
                }
            }
            return diff_obj;
        }
    }
    build_full_state_json(current, include_nodes, include_bounds)
}

fn build_full_state_json(
    stored: &StoredSnapshot,
    include_nodes: bool,
    include_bounds: bool,
) -> Value {
    let mut obj = Map::new();
    obj.insert("diff".into(), json!(false));
    obj.insert(
        "generation".into(),
        json!(format!("s{}", stored.generation)),
    );
    obj.insert("stateId".into(), json!(stored.state_id()));
    obj.insert("window".into(), json!(stored.snapshot.window));
    obj.insert("nodeCount".into(), json!(stored.snapshot.nodes.len()));
    obj.insert("truncated".into(), json!(stored.snapshot.truncated));
    if let Some(reason) = &stored.snapshot.truncation_reason {
        obj.insert("truncationReason".into(), json!(reason));
    }
    obj.insert("elapsedMs".into(), json!(stored.snapshot.elapsed_ms));
    obj.insert(
        "tree".into(),
        json!(format_tree_text_opts(stored, include_bounds)),
    );
    if include_nodes {
        obj.insert("nodes".into(), json!(nodes_to_json(stored)));
    }
    Value::Object(obj)
}

#[derive(Clone, Debug)]
struct AfterSnapshotConfig {
    diff: bool,
    include_nodes: bool,
    include_menus: Option<bool>,
    max_nodes: Option<u64>,
    max_depth: Option<u64>,
    deadline_ms: Option<u64>,
    settle_ms: Option<u64>,
}

fn parse_after_snapshot(params: &Value) -> Result<Option<AfterSnapshotConfig>, String> {
    let Some(raw) = params
        .get("afterSnapshot")
        .or_else(|| params.get("after_snapshot"))
    else {
        return Ok(None);
    };
    match raw {
        Value::Null | Value::Bool(false) => Ok(None),
        Value::Bool(true) => Ok(Some(AfterSnapshotConfig {
            diff: false,
            include_nodes: true,
            include_menus: None,
            max_nodes: None,
            max_depth: None,
            deadline_ms: None,
            settle_ms: None,
        })),
        Value::Object(map) => {
            let diff = map.get("diff").and_then(Value::as_bool).unwrap_or(false);
            let include_nodes = map
                .get("includeNodes")
                .or_else(|| map.get("include_nodes"))
                .and_then(Value::as_bool)
                .unwrap_or(!diff);
            Ok(Some(AfterSnapshotConfig {
                diff,
                include_nodes,
                include_menus: map
                    .get("includeMenus")
                    .or_else(|| map.get("include_menus"))
                    .and_then(Value::as_bool),
                max_nodes: map
                    .get("maxNodes")
                    .or_else(|| map.get("max_nodes"))
                    .and_then(Value::as_u64),
                max_depth: map
                    .get("maxDepth")
                    .or_else(|| map.get("max_depth"))
                    .and_then(Value::as_u64),
                deadline_ms: map
                    .get("deadlineMs")
                    .or_else(|| map.get("deadline_ms"))
                    .and_then(Value::as_u64),
                settle_ms: map
                    .get("settleMs")
                    .or_else(|| map.get("settle_ms"))
                    .and_then(Value::as_u64)
                    .map(|ms| ms.min(2000)),
            }))
        }
        _ => Err("afterSnapshot must be a boolean or an options object".into()),
    }
}

fn after_snapshot_helper_value(cfg: &AfterSnapshotConfig) -> Value {
    let mut obj = Map::new();
    obj.insert("enabled".into(), json!(true));
    if let Some(v) = cfg.include_menus {
        obj.insert("includeMenus".into(), json!(v));
    }
    if let Some(v) = cfg.max_nodes {
        obj.insert("maxNodes".into(), json!(v));
    }
    if let Some(v) = cfg.max_depth {
        obj.insert("maxDepth".into(), json!(v));
    }
    if let Some(v) = cfg.deadline_ms {
        obj.insert("deadlineMs".into(), json!(v));
    }
    if let Some(v) = cfg.settle_ms {
        obj.insert("settleMs".into(), json!(v));
    }
    Value::Object(obj)
}

async fn handle_act(
    manager: &DesktopManager,
    agent_id: &str,
    escape_gen: Option<u64>,
    _check: &CheckWrite,
    vault: Option<&ResolveVault>,
    params: &Value,
) -> Result<Value, String> {
    let kind = params
        .get("kind")
        .or_else(|| params.get("op"))
        .and_then(Value::as_str)
        .ok_or("desktop act requires 'kind' (click, double_click, right_click, move, invoke, set_value, select_text, invoke_menu, type, fill, paste_text, paste_image, key, scroll, drag, window_frame, activate)")?;

    let delivery = params
        .get("delivery")
        .and_then(Value::as_str)
        .unwrap_or("auto");
    if delivery != "auto" && delivery != "background" && delivery != "foreground" {
        return Err("delivery must be 'auto', 'background', or 'foreground'".into());
    }

    let idempotency_key = params
        .get("idempotencyKey")
        .or_else(|| params.get("idempotency_key"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let idempotency_fp = idempotency_key
        .as_ref()
        .map(|_| canonical_fingerprint("desktop.act", params));

    // Check idempotency BEFORE state_id validation, approval gates, and dispatch so retries
    // return the prior settled outcome even after the snapshot generation has advanced.
    if let (Some(key), Some(fp)) = (&idempotency_key, &idempotency_fp) {
        match manager.check_idempotency(agent_id, key, fp) {
            IdempotencyLookup::Hit(cached) => return Ok(cached),
            IdempotencyLookup::Conflict => {
                return Err(format!(
                    "[idempotency_conflict] idempotencyKey '{key}' was already used for a different desktop action in this session"
                ));
            }
            IdempotencyLookup::Miss => {}
        }
    }

    let after_snapshot = parse_after_snapshot(params)?;
    let window = resolve_target_window(manager, params).await?;
    let identity = app_identity(&window);

    // Coordinate state_id / generation binding: validate stateId whenever supplied, and require it
    // on coordinate actions when requireStateId is explicitly set.
    let state_id_arg = params
        .get("stateId")
        .or_else(|| params.get("state_id"))
        .and_then(Value::as_str);
    let require_state_id = params
        .get("requireStateId")
        .or_else(|| params.get("require_state_id"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_raw_coords = params.get("x").is_some() || params.get("y").is_some();
    let has_token = params.get("token").and_then(Value::as_str).is_some();

    let mut bound_snapshot: Option<StoredSnapshot> = None;
    if let Some(sid) = state_id_arg {
        bound_snapshot = Some(manager.validate_state_id(agent_id, window.window_id, sid)?);
    } else if require_state_id && is_coordinate_action(kind) && has_raw_coords && !has_token {
        return Err(format!(
            "[stale_state] coordinate action '{kind}' requires stateId from desktop state when requireStateId is enabled"
        ));
    }

    // Resolve and validate AX ref/token generation before dispatching.
    let resolved_token = if let Some(token) = params.get("token").and_then(Value::as_str) {
        let node = manager.resolve_token(agent_id, window.window_id, token)?;
        if bound_snapshot.is_none() {
            bound_snapshot = manager.latest_snapshot(agent_id, window.window_id);
        }
        Some(node)
    } else {
        None
    };

    let mut req = Map::new();
    req.insert("type".into(), json!("act"));
    req.insert("kind".into(), json!(kind));
    req.insert("windowId".into(), json!(window.window_id));
    req.insert("pid".into(), json!(window.pid));
    req.insert("delivery".into(), json!(delivery));
    attach_abort_meta(&mut req, agent_id, escape_gen);

    if let Some(resolved) = resolved_token {
        req.insert("nodeId".into(), json!(resolved.id));
        if let Some(helper_gen) = bound_snapshot.as_ref().and_then(|s| s.snapshot.helper_gen) {
            req.insert("helperGen".into(), json!(helper_gen));
        }
        req.insert("nodePath".into(), json!(resolved.path));
        req.insert("expectedRole".into(), json!(resolved.role));
        if let Some(name) = resolved.name {
            req.insert("expectedName".into(), json!(name));
        }
        if let Some(bounds) = resolved.bounds {
            req.insert("nodeBounds".into(), json!(bounds));
        }
    }

    // Bind expected window bounds for live BOUNDS_TOLERANCE preflight.
    if let Some(explicit_bounds) = params
        .get("expectedWindowBounds")
        .or_else(|| params.get("expected_window_bounds"))
    {
        req.insert("expectedWindowBounds".into(), explicit_bounds.clone());
    } else if let Some(ref snap) = bound_snapshot {
        req.insert(
            "expectedWindowBounds".into(),
            json!(snap.snapshot.window.bounds),
        );
    }

    let bounds_tol = params
        .get("boundsTolerancePx")
        .or_else(|| params.get("bounds_tolerance_px"))
        .and_then(Value::as_f64)
        .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX);
    req.insert("boundsTolerancePx".into(), json!(bounds_tol));

    if let Some(ref cfg) = after_snapshot {
        req.insert("afterSnapshot".into(), after_snapshot_helper_value(cfg));
    }

    let isolated_desktop = params
        .get("isolatedDesktop")
        .or_else(|| params.get("isolated_desktop"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if isolated_desktop {
        req.insert("isolatedDesktop".into(), json!(true));
    }

    for copy_key in [
        "x",
        "y",
        "toX",
        "toY",
        "deltaX",
        "deltaY",
        "replace",
        "menuPath",
        "selectionStart",
        "selectionLength",
        "frame",
        "path",
        "sessionId",
    ] {
        if let Some(val) = params.get(copy_key) {
            req.insert(copy_key.into(), val.clone());
        }
    }

    if kind == "paste_image" {
        let raw_path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or("paste_image requires 'path'")?;
        let canonical = validate_desktop_file_path(raw_path, false)?;
        req.insert("path".into(), json!(canonical.to_string_lossy()));
    }

    if kind == "key" {
        let key = params
            .get("key")
            .and_then(Value::as_str)
            .ok_or("key action requires 'key'")?;
        let modifiers: Vec<String> = params
            .get("modifiers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        check_key_chord_allowed(key, &modifiers)?;
        req.insert("key".into(), json!(key));
        req.insert("modifiers".into(), json!(modifiers));
    }

    let mut masked_note: Option<String> = None;
    if let Some(raw_text) = params.get("text").and_then(Value::as_str) {
        if is_vault_ref(raw_text) {
            if kind == "paste_text" {
                return Err(
                    "vault references cannot be pasted via clipboard; use fill() or type() for blind-fill"
                        .into(),
                );
            }
            let resolve = vault.ok_or(
                "Vault blind-fill is unavailable in this session; cannot resolve vault:<id>.<field>",
            )?;
            let resolved = resolve(
                raw_text.trim().to_owned(),
                identity.clone(),
                format!("desktop_{kind}"),
                false,
            )
            .await?;
            match resolved {
                VaultResolved::Text {
                    value,
                    masked_label,
                    redaction_tokens,
                    sensitive,
                } => {
                    if sensitive {
                        let mut tokens = redaction_tokens;
                        tokens.push(value.clone());
                        manager.add_blind_secrets(agent_id, tokens);
                    }
                    masked_note = Some(masked_label);
                    req.insert("text".into(), json!(value));
                    req.insert("vaultFill".into(), json!(true));
                }
            }
        } else {
            check_typed_text_allowed(&window, raw_text)?;
            req.insert("text".into(), json!(raw_text));
        }
    }

    manager.emit(
        ACTING_EVENT,
        json!({
            "agentId": agent_id,
            "acting": true,
            "app": window.app,
            "windowId": window.window_id,
            "kind": kind,
        }),
    );

    let mut result = manager.call_helper(req).await?;
    if let Some(label) = masked_note {
        if let Some(map) = result.as_object_mut() {
            map.insert("vaultFilled".into(), json!(label));
        }
    }

    if let Some(cfg) = after_snapshot {
        attach_successor_snapshot(
            manager,
            agent_id,
            escape_gen,
            &window,
            params,
            &cfg,
            &mut result,
        )
        .await;
    }

    // Redact before persisting in the idempotency cache so secrets never enter cache memory.
    let secrets = manager.blind_secrets(agent_id);
    if !secrets.is_empty() {
        redact_value(&mut result, &secrets);
    }

    if let (Some(key), Some(fp)) = (idempotency_key, idempotency_fp) {
        manager.record_idempotency(agent_id, key, fp, result.clone());
    }

    Ok(result)
}

async fn attach_successor_snapshot(
    manager: &DesktopManager,
    agent_id: &str,
    escape_gen: Option<u64>,
    window: &WindowInfo,
    params: &Value,
    cfg: &AfterSnapshotConfig,
    result: &mut Value,
) {
    let inline_raw = result
        .as_object_mut()
        .and_then(|map| map.remove("afterSnapshotRaw"));
    let inline_err = result
        .as_object()
        .and_then(|map| map.get("afterSnapshotError"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let snapshot_res: Result<TreeSnapshot, String> = if let Some(raw) = inline_raw {
        serde_json::from_value::<TreeSnapshot>(raw)
            .map_err(|e| format!("invalid successor AX snapshot from desktop helper: {e}"))
            .and_then(|snap| {
                check_target_allowed(&snap.window)?;
                Ok(snap)
            })
    } else if let Some(err) = inline_err {
        Err(err)
    } else {
        let mut state_params = Map::new();
        if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
            state_params.insert("sessionId".into(), json!(sid));
        }
        if let Some(v) = cfg.include_menus {
            state_params.insert("includeMenus".into(), json!(v));
        }
        if let Some(v) = cfg.max_nodes {
            state_params.insert("maxNodes".into(), json!(v));
        }
        if let Some(v) = cfg.max_depth {
            state_params.insert("maxDepth".into(), json!(v));
        }
        if let Some(v) = cfg.deadline_ms {
            state_params.insert("deadlineMs".into(), json!(v));
        }
        fetch_raw_snapshot(
            manager,
            agent_id,
            escape_gen,
            window,
            &Value::Object(state_params),
        )
        .await
    };

    let Some(map) = result.as_object_mut() else {
        return;
    };

    match snapshot_res {
        Ok(mut snapshot) => {
            let secrets = manager.blind_secrets(agent_id);
            if !secrets.is_empty() {
                redact_snapshot(&mut snapshot, &secrets);
            }
            let (previous, current) = manager.record_snapshot(agent_id, snapshot);
            let formatted = format_state_response(
                previous.as_ref(),
                &current,
                cfg.diff,
                cfg.include_nodes,
                false,
            );
            map.insert("stateId".into(), json!(current.state_id()));
            map.insert(
                "generation".into(),
                json!(format!("s{}", current.generation)),
            );
            map.insert("afterSnapshot".into(), formatted);
        }
        Err(err) => {
            map.insert("afterSnapshot".into(), Value::Null);
            map.insert("afterSnapshotError".into(), json!(err));
        }
    }
}

async fn handle_screenshot(
    manager: &DesktopManager,
    agent_id: &str,
    escape_gen: Option<u64>,
    params: &Value,
) -> Result<Value, String> {
    let window = resolve_target_window(manager, params).await?;
    let crop: Option<Rect> = match params.get("crop") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            serde_json::from_value(v.clone())
                .map_err(|e| format!("invalid crop rectangle: {e}"))?,
        ),
    };
    let som = params.get("som").and_then(Value::as_bool).unwrap_or(false);
    let dedup = params.get("dedup").and_then(Value::as_bool).unwrap_or(true);

    let mut req = Map::new();
    req.insert("type".into(), json!("screenshot"));
    req.insert("windowId".into(), json!(window.window_id));
    req.insert("pid".into(), json!(window.pid));
    attach_abort_meta(&mut req, agent_id, escape_gen);
    if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
        req.insert("sessionId".into(), json!(sid));
    }
    if let Some(c) = crop {
        req.insert("crop".into(), json!(c));
    }
    if let Some(fmt) = params.get("format").and_then(Value::as_str) {
        req.insert("format".into(), json!(fmt));
    }
    if let Some(max_dim) = params.get("maxDimension").and_then(Value::as_u64) {
        req.insert("maxDimension".into(), json!(max_dim));
    }
    let excluded = merge_excluded_window_ids(manager, params);
    if !excluded.is_empty() {
        req.insert("excludedWindowIds".into(), json!(excluded));
    }
    if som {
        req.insert("som".into(), json!(true));
        if let Some(nodes) = manager.latest_nodes(agent_id, window.window_id) {
            req.insert("somNodes".into(), json!(nodes));
        }
    }

    let mut shot = manager.call_helper(req).await?;
    if dedup {
        if let Some(sha) = shot.get("sha256").and_then(Value::as_str) {
            let unchanged =
                manager.check_and_record_screenshot(agent_id, window.window_id, crop, sha);
            if unchanged {
                if let Some(map) = shot.as_object_mut() {
                    map.remove("data");
                    map.insert("screenUnchanged".into(), json!(true));
                }
            }
        }
    }
    Ok(shot)
}

fn merge_excluded_window_ids(manager: &DesktopManager, params: &Value) -> Vec<u64> {
    let mut ids = manager.excluded_window_ids();
    if let Some(extra) = params.get("excludedWindowIds").and_then(Value::as_array) {
        for v in extra {
            if let Some(id) = v.as_u64() {
                if id != 0 && !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

async fn handle_ocr(
    manager: &DesktopManager,
    agent_id: &str,
    escape_gen: Option<u64>,
    params: &Value,
) -> Result<Value, String> {
    let window = resolve_target_window(manager, params).await?;
    let crop: Option<Rect> = match params.get("crop") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            serde_json::from_value(v.clone())
                .map_err(|e| format!("invalid crop rectangle: {e}"))?,
        ),
    };

    let mut req = Map::new();
    req.insert("type".into(), json!("ocr"));
    req.insert("windowId".into(), json!(window.window_id));
    req.insert("pid".into(), json!(window.pid));
    attach_abort_meta(&mut req, agent_id, escape_gen);
    if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
        req.insert("sessionId".into(), json!(sid));
    }
    if let Some(c) = crop {
        req.insert("crop".into(), json!(c));
    }
    if let Some(conf) = params
        .get("minConfidence")
        .or_else(|| params.get("min_confidence"))
        .and_then(Value::as_f64)
    {
        req.insert("minConfidence".into(), json!(conf));
    }
    if let Some(accurate) = params.get("accurate").and_then(Value::as_bool) {
        req.insert("accurate".into(), json!(accurate));
    }
    let excluded = merge_excluded_window_ids(manager, params);
    if !excluded.is_empty() {
        req.insert("excludedWindowIds".into(), json!(excluded));
    }

    let mut res = manager.call_helper(req).await?;
    let secrets = manager.blind_secrets(agent_id);
    if !secrets.is_empty() {
        redact_value(&mut res, &secrets);
    }
    Ok(res)
}

async fn handle_wait(
    manager: &DesktopManager,
    agent_id: &str,
    escape_gen: Option<u64>,
    params: &Value,
) -> Result<Value, String> {
    let window = resolve_target_window(manager, params).await?;

    // Predicate wait: poll helper AX state directly without mutating the agent's cached snapshot
    // generation or diff baseline.
    let label_contains = params
        .get("labelContains")
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    let want_role = params
        .get("role")
        .and_then(Value::as_str)
        .map(str::to_lowercase);

    if label_contains.is_some() || want_role.is_some() {
        let timeout_ms = params
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(5000)
            .clamp(100, 30_000);
        let started = std::time::Instant::now();
        let cancel = manager.agent_cancel(agent_id);
        loop {
            if cancel
                .as_ref()
                .is_some_and(|(f, _)| f.load(Ordering::Acquire))
            {
                return Err("[human_takeover] Desktop wait cancelled.".into());
            }
            let mut snapshot =
                fetch_raw_snapshot(manager, agent_id, escape_gen, &window, params).await?;
            let secrets = manager.blind_secrets(agent_id);
            if !secrets.is_empty() {
                redact_snapshot(&mut snapshot, &secrets);
            }
            if let Some(found) = snapshot
                .nodes
                .iter()
                .find(|n| {
                    let role_ok = want_role
                        .as_deref()
                        .is_none_or(|r| n.role.eq_ignore_ascii_case(r));
                    let label_ok = label_contains.as_deref().is_none_or(|needle| {
                        let name = n.name.as_deref().unwrap_or_default().to_lowercase();
                        let val = n.value.as_deref().unwrap_or_default().to_lowercase();
                        let desc = n.description.as_deref().unwrap_or_default().to_lowercase();
                        name.contains(needle) || val.contains(needle) || desc.contains(needle)
                    });
                    role_ok && label_ok
                })
                .cloned()
            {
                let (_, current) = manager.record_snapshot(agent_id, snapshot);
                return Ok(json!({
                    "met": true,
                    "waitedMs": started.elapsed().as_millis() as u64,
                    "stateId": current.state_id(),
                    "match": {
                        "ref": current.short_ref_for(found.id),
                        "token": current.token_for(found.id),
                        "role": found.role,
                        "name": found.name,
                        "value": found.value,
                        "description": found.description,
                        "bounds": found.bounds,
                    },
                }));
            }
            if started.elapsed().as_millis() as u64 >= timeout_ms {
                return Ok(json!({
                    "met": false,
                    "waitedMs": started.elapsed().as_millis() as u64,
                }));
            }
            if let Some((_, ref notify)) = cancel {
                tokio::select! {
                    biased;
                    () = notify.notified() => {},
                    () = tokio::time::sleep(std::time::Duration::from_millis(150)) => {},
                }
            } else {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }
        }
    }

    let mut req = Map::new();
    req.insert("type".into(), json!("wait"));
    req.insert("windowId".into(), json!(window.window_id));
    req.insert("pid".into(), json!(window.pid));
    attach_abort_meta(&mut req, agent_id, escape_gen);
    if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
        req.insert("sessionId".into(), json!(sid));
    }
    if let Some(v) = params.get("quietMs").and_then(Value::as_u64) {
        req.insert("quietMs".into(), json!(v));
    }
    if let Some(v) = params.get("timeoutMs").and_then(Value::as_u64) {
        req.insert("timeoutMs".into(), json!(v));
    }
    manager.call_helper(req).await
}

async fn handle_isolated(manager: &DesktopManager, params: &Value) -> Result<Value, String> {
    let op = params
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or("list");
    let mut req = Map::new();
    req.insert("type".into(), json!("isolated"));
    req.insert("operation".into(), json!(op));
    // Enforce structural hard walls before parking any target window on a virtual display.
    if op == "park" {
        let window = resolve_target_window(manager, params).await?;
        req.insert("windowId".into(), json!(window.window_id));
        req.insert("pid".into(), json!(window.pid));
    } else {
        for key in ["windowId", "pid"] {
            if let Some(val) = params.get(key) {
                req.insert(key.into(), val.clone());
            }
        }
    }
    for key in ["sessionId", "backend", "width", "height"] {
        if let Some(val) = params.get(key) {
            req.insert(key.into(), val.clone());
        }
    }
    manager.call_helper(req).await
}
