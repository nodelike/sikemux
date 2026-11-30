//! Agent tool dispatcher for `desktop_drive` and its internal primitives.

use std::sync::atomic::Ordering;

use serde_json::{json, Map, Value};
use sikemux_base::cli::protocol::{HarnessRequest, DESKTOP_CANCEL_METHOD};

use crate::drive;
use crate::safety::{
    app_identity, check_key_chord_allowed, check_target_allowed, check_typed_text_allowed,
    is_vault_ref, CheckWrite, ResolveVault, VaultResolved,
};
use crate::tree::{
    diff_snapshots, format_tree_text, nodes_to_json, redact_snapshot, redact_text, redact_value,
    Rect, StoredSnapshot, TreeSnapshot, WindowInfo,
};
use crate::DesktopManager;

pub const ACTING_EVENT: &str = "desktop-acting";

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
            }
            Ok(res)
        }
        "state" => handle_state(manager, agent_id, escape_gen, params).await,
        "act" => handle_act(manager, agent_id, escape_gen, check, vault, params).await,
        "screenshot" => handle_screenshot(manager, agent_id, escape_gen, params).await,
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
    let mut req = Map::new();
    req.insert("type".into(), json!("windows"));
    if let Some(pid) = params.get("pid").and_then(Value::as_u64) {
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

    let target = if let Some(wid) = params.get("windowId").and_then(Value::as_u64) {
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
    let want_diff = params.get("diff").and_then(Value::as_bool) == Some(true);
    let include_nodes = params
        .get("includeNodes")
        .and_then(Value::as_bool)
        .unwrap_or(!want_diff);

    let mut out = if want_diff {
        if let Some(prev) = previous.as_ref() {
            let mut diff_obj = diff_snapshots(prev, &current);
            if let Some(map) = diff_obj.as_object_mut() {
                map.insert("window".into(), json!(current.snapshot.window));
                map.insert("truncated".into(), json!(current.snapshot.truncated));
                map.insert("elapsedMs".into(), json!(current.snapshot.elapsed_ms));
                if include_nodes {
                    map.insert("nodes".into(), json!(nodes_to_json(&current)));
                }
            }
            diff_obj
        } else {
            build_full_state_json(&current, include_nodes)
        }
    } else {
        build_full_state_json(&current, include_nodes)
    };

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

fn build_full_state_json(stored: &StoredSnapshot, include_nodes: bool) -> Value {
    let mut obj = Map::new();
    obj.insert("diff".into(), json!(false));
    obj.insert(
        "generation".into(),
        json!(format!("s{}", stored.generation)),
    );
    obj.insert("window".into(), json!(stored.snapshot.window));
    obj.insert("nodeCount".into(), json!(stored.snapshot.nodes.len()));
    obj.insert("truncated".into(), json!(stored.snapshot.truncated));
    if let Some(reason) = &stored.snapshot.truncation_reason {
        obj.insert("truncationReason".into(), json!(reason));
    }
    obj.insert("elapsedMs".into(), json!(stored.snapshot.elapsed_ms));
    obj.insert("tree".into(), json!(format_tree_text(stored)));
    if include_nodes {
        obj.insert("nodes".into(), json!(nodes_to_json(stored)));
    }
    Value::Object(obj)
}

async fn handle_act(
    manager: &DesktopManager,
    agent_id: &str,
    escape_gen: Option<u64>,
    check: &CheckWrite,
    vault: Option<&ResolveVault>,
    params: &Value,
) -> Result<Value, String> {
    let kind = params
        .get("kind")
        .or_else(|| params.get("op"))
        .and_then(Value::as_str)
        .ok_or("desktop act requires 'kind' (click, double_click, right_click, invoke, set_value, select_text, invoke_menu, type, fill, key, scroll, drag, window_frame, activate)")?;

    let delivery = params
        .get("delivery")
        .and_then(Value::as_str)
        .unwrap_or("background");
    if delivery != "background" && delivery != "foreground" {
        return Err("delivery must be 'background' or 'foreground'".into());
    }

    let window = resolve_target_window(manager, params).await?;
    let identity = app_identity(&window);

    // Fail-closed person approval gate for foreground activation, focus-stealing,
    // raw keystrokes, and menu invocations.
    if delivery == "foreground" || matches!(kind, "key" | "invoke_menu" | "activate") {
        let what = format!("desktop {kind} ({delivery}) on {}", window.app);
        check(what, format!("desktop://{identity}"), window.title.clone()).await?;
    }

    let mut req = Map::new();
    req.insert("type".into(), json!("act"));
    req.insert("kind".into(), json!(kind));
    req.insert("windowId".into(), json!(window.window_id));
    req.insert("pid".into(), json!(window.pid));
    req.insert("delivery".into(), json!(delivery));
    attach_abort_meta(&mut req, agent_id, escape_gen);

    if let Some(token) = params.get("token").and_then(Value::as_str) {
        let resolved = manager.resolve_token(agent_id, window.window_id, token)?;
        req.insert("nodePath".into(), json!(resolved.path));
        req.insert("expectedRole".into(), json!(resolved.role));
        if let Some(name) = resolved.name {
            req.insert("expectedName".into(), json!(name));
        }
        if let Some(bounds) = resolved.bounds {
            req.insert("nodeBounds".into(), json!(bounds));
        }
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
        "sessionId",
    ] {
        if let Some(val) = params.get(copy_key) {
            req.insert(copy_key.into(), val.clone());
        }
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
            check_typed_text_allowed(raw_text)?;
            req.insert("text".into(), json!(raw_text));
        }
    }

    let mut result = manager.call_helper(req).await?;
    if let Some(label) = masked_note {
        if let Some(map) = result.as_object_mut() {
            map.insert("vaultFilled".into(), json!(label));
        }
    }
    Ok(result)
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
            if let Some(found) = snapshot.nodes.iter().find(|n| {
                let role_ok = want_role
                    .as_deref()
                    .is_none_or(|r| n.role.eq_ignore_ascii_case(r));
                let label_ok = label_contains.as_deref().is_none_or(|needle| {
                    let name = n.name.as_deref().unwrap_or_default().to_lowercase();
                    let val = n.value.as_deref().unwrap_or_default().to_lowercase();
                    name.contains(needle) || val.contains(needle)
                });
                role_ok && label_ok
            }) {
                return Ok(json!({
                    "met": true,
                    "waitedMs": started.elapsed().as_millis() as u64,
                    "match": {
                        "role": found.role,
                        "name": found.name,
                        "value": found.value,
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
    for key in ["sessionId", "backend", "width", "height"] {
        if let Some(val) = params.get(key) {
            req.insert(key.into(), val.clone());
        }
    }
    manager.call_helper(req).await
}
