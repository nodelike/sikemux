use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use image::{DynamicImage, RgbaImage};
use serde_json::{json, Value};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, ImageFormat as XImageFormat, MapState};
use x11rb::protocol::xtest::ConnectionExt as XTestExt;
use x11rb::rust_connection::RustConnection;
use zbus::blocking::Connection as DbusConnection;
use zbus::zvariant::OwnedObjectPath;

use crate::preflight::{
    evaluate_focus_preflight, evaluate_pointer_preflight, FocusOwnerResult, FocusPreflightInput,
    HitTestResult, LiveWindowState, OcclusionResult, PointerPreflightInput, PreflightProbe,
    DEFAULT_BOUNDS_TOLERANCE_PX,
};
use crate::protocol::{
    truncate_text, ActRequest, AppInfo, AxNode, Capabilities, Delivery, HelperError, HelperResult,
    IsolatedRequest, Permissions, Rect, ScreenshotOutput, ScreenshotRequest, StateRequest,
    TreeSnapshot, WaitRequest, WindowInfo, DEFAULT_DEADLINE_MS, DEFAULT_MAX_DEPTH,
    DEFAULT_MAX_NODES, MAX_LABEL_CHARS, MAX_TEXT_BYTES,
};
use crate::state::{process_screenshot, AbortSignal, AbortToken, HeldInput, HeldInputs};

struct IsolatedSession {
    id: String,
    backend: String,
    display: String,
    width: u32,
    height: u32,
    child: Child,
}

pub struct Backend {
    abort: AbortSignal,
    isolated: Mutex<HashMap<String, IsolatedSession>>,
    next_isolated_id: AtomicU64,
}

impl Backend {
    pub fn new(abort: AbortSignal) -> Self {
        Self {
            abort,
            isolated: Mutex::new(HashMap::new()),
            next_isolated_id: AtomicU64::new(1),
        }
    }

    pub fn shutdown(&self) {
        self.abort.trigger_escape();
        if let Ok(mut map) = self.isolated.lock() {
            for (_, mut sess) in map.drain() {
                let _ = sess.child.kill();
                let _ = sess.child.wait();
            }
        }
    }

    fn resolve_x11_display(&self, session_id: Option<&str>) -> HelperResult<Option<String>> {
        let Some(id) = session_id else {
            return Ok(None);
        };
        let guard = self
            .isolated
            .lock()
            .map_err(|_| HelperError::new("lock_failed", "isolated state lock poisoned"))?;
        let sess = guard
            .get(id)
            .ok_or_else(|| HelperError::not_found(format!("isolated session '{id}' not found")))?;
        if sess.backend.eq_ignore_ascii_case("xvfb") {
            Ok(Some(sess.display.clone()))
        } else {
            Ok(None)
        }
    }

    pub fn capabilities(&self) -> HelperResult<Capabilities> {
        let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let has_x11 = std::env::var_os("DISPLAY").is_some();
        let display_server = match (has_wayland, has_x11) {
            (true, true) => "wayland+xwayland",
            (true, false) => "wayland",
            (false, true) => "x11",
            (false, false) => "headless",
        };
        let atspi_ok = atspi_bus_address().is_ok();
        let portal_ok = has_wayland && portal_available();
        let session_locked = is_session_locked();
        let isolated_backends = available_isolated_backends();

        let mut missing_steps = Vec::new();
        if !atspi_ok {
            missing_steps.push(
                "Enable Linux accessibility bus (at-spi-dbus-bus.service / GTK_MODULES=gail:atk-bridge / QT_ACCESSIBILITY=1).".into(),
            );
        }
        if has_wayland && !portal_ok {
            missing_steps.push(
                "Install xdg-desktop-portal for your Wayland compositor to enable ScreenCast and RemoteDesktop.".into(),
            );
        }
        if !has_wayland && !has_x11 && isolated_backends.is_empty() {
            missing_steps.push(
                "No DISPLAY or WAYLAND_DISPLAY is active; install weston or Xvfb to use desktop.isolated.".into(),
            );
        }

        Ok(Capabilities {
            os: "linux".into(),
            arch: std::env::consts::ARCH.into(),
            backend: if has_wayland {
                "atspi2+portal+x11".into()
            } else {
                "atspi2+x11".into()
            },
            display_server: Some(display_server.into()),
            permissions: Permissions {
                accessibility: atspi_ok,
                screen_recording: has_x11 || portal_ok,
                input_monitoring: has_x11,
                missing_steps,
            },
            session_locked,
            secure_input: false,
            background_ax: atspi_ok,
            background_input: atspi_ok,
            isolated_desktop: !isolated_backends.is_empty(),
            kill_switch: if has_x11 {
                "x11_keymap_escape".into()
            } else {
                "cancel_rpc_only".into()
            },
            isolated_backends,
        })
    }

    pub fn list_apps_in(&self, session_id: Option<&str>) -> HelperResult<Vec<AppInfo>> {
        let windows = self.list_windows_in(None, None, session_id)?;
        let mut by_pid: HashMap<u32, AppInfo> = HashMap::new();
        for w in windows {
            by_pid
                .entry(w.pid)
                .and_modify(|existing| {
                    existing.frontmost |= w.frontmost;
                })
                .or_insert_with(|| AppInfo {
                    pid: w.pid,
                    name: w.app.clone(),
                    bundle_id: w.bundle_id.clone(),
                    executable: proc_exe(w.pid),
                    frontmost: w.frontmost,
                    hidden: w.minimized,
                });
        }
        let mut apps: Vec<AppInfo> = by_pid.into_values().collect();
        apps.sort_by_key(|a| a.pid);
        Ok(apps)
    }

    pub fn list_windows_in(
        &self,
        filter_pid: Option<u32>,
        filter_app: Option<&str>,
        session_id: Option<&str>,
    ) -> HelperResult<Vec<WindowInfo>> {
        let display_override = self.resolve_x11_display(session_id)?;
        if display_override.is_some() || std::env::var_os("DISPLAY").is_some() {
            if let Ok(windows) =
                x11_list_windows(filter_pid, filter_app, display_override.as_deref())
            {
                if !windows.is_empty() || display_override.is_some() {
                    return Ok(windows);
                }
            }
        }
        atspi_list_windows(filter_pid, filter_app)
    }

    pub fn read_state(&self, req: &StateRequest) -> HelperResult<TreeSnapshot> {
        if req.session_id.is_none() && is_session_locked() {
            return Err(HelperError::session_locked());
        }
        let window = self.resolve_window(req.window_id, req.pid, req.session_id.as_deref())?;
        let started = Instant::now();
        let max_nodes = req.max_nodes.unwrap_or(DEFAULT_MAX_NODES).clamp(16, 4000);
        let max_depth = req.max_depth.unwrap_or(DEFAULT_MAX_DEPTH).clamp(2, 64);
        let deadline = started
            + Duration::from_millis(
                req.deadline_ms
                    .unwrap_or(DEFAULT_DEADLINE_MS)
                    .clamp(100, 5000),
            );

        let conn = atspi_connection()?;
        let (root_bus, root_path) = find_atspi_window_root(&conn, &window)?;
        let mut walker = AtspiWalker {
            conn: &conn,
            window_origin: (window.bounds.x, window.bounds.y),
            nodes: Vec::with_capacity(max_nodes.min(256)),
            next_id: 1,
            max_nodes,
            max_depth,
            deadline,
            text_bytes: 0,
            truncated: false,
            truncation_reason: None,
        };
        walker.walk(&root_bus, &root_path, None, 0, Vec::new());

        Ok(TreeSnapshot {
            window,
            nodes: walker.nodes,
            truncated: walker.truncated,
            truncation_reason: walker.truncation_reason,
            elapsed_ms: started.elapsed().as_millis() as u64,
            helper_gen: None,
        })
    }

    pub fn screenshot(&self, req: &ScreenshotRequest) -> HelperResult<ScreenshotOutput> {
        if req.session_id.is_none() && is_session_locked() {
            return Err(HelperError::session_locked());
        }
        let display_override = self.resolve_x11_display(req.session_id.as_deref())?;
        let window = self.resolve_window(req.window_id, req.pid, req.session_id.as_deref())?;
        if (display_override.is_some() || std::env::var_os("DISPLAY").is_some())
            && window.window_id != 0
        {
            let img = x11_capture_window(window.window_id as u32, display_override.as_deref())?;
            let encoded = process_screenshot(
                img,
                window.bounds,
                window.scale,
                req.crop,
                req.max_dimension,
                req.format.as_deref(),
                req.som,
                &req.som_nodes,
            )?;
            return Ok(ScreenshotOutput {
                window_id: window.window_id,
                width: encoded.width,
                height: encoded.height,
                scale: encoded.effective_scale,
                bounds: window.bounds,
                mime_type: encoded.mime_type,
                sha256: encoded.sha256,
                data: encoded.data_b64,
                crop: req.crop,
                som_marks: encoded.som_marks,
            });
        }

        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return Err(HelperError::permission(
                "Wayland window capture requires an approved xdg-desktop-portal ScreenCast session (or launch the app inside desktop.isolated).",
            ));
        }

        Err(HelperError::unsupported(
            "No X11 DISPLAY or approved Wayland ScreenCast portal is active.",
        ))
    }

    pub fn act(&self, req: &ActRequest) -> HelperResult<Value> {
        if req.session_id.is_none() && is_session_locked() {
            return Err(HelperError::session_locked());
        }
        let display_override = self.resolve_x11_display(req.session_id.as_deref())?;
        let window = self.resolve_window(req.window_id, req.pid, req.session_id.as_deref())?;
        let agent_id = req.agent_id.as_deref();
        let started_tok = self.abort.snapshot(agent_id, req.escape_gen);
        self.abort.check(agent_id, started_tok)?;

        // Tier 1: Background-safe AT-SPI2 semantic actions (work on both X11 and Wayland).
        match req.kind.as_str() {
            "activate" if req.delivery == Delivery::Background => {
                return Err(HelperError::background_unavailable(
                    "activate raises the window to the foreground; pass delivery: \"foreground\" explicitly.",
                ));
            }
            "invoke" => {
                let path = req
                    .node_path
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("invoke requires a resolved element"))?;
                atspi_do_action(&window, path, req)?;
                return Ok(
                    json!({ "ok": true, "delivery": "background", "route": "atspi2_action" }),
                );
            }
            "set_value" | "fill" if req.node_path.is_some() => {
                let path = req.node_path.as_deref().unwrap_or(&[]);
                let text = req
                    .text
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("set_value/fill requires text"))?;
                match atspi_set_text(&window, path, text, req) {
                    Ok(()) => {
                        return Ok(
                            json!({ "ok": true, "delivery": "background", "route": "atspi2_editable_text" }),
                        );
                    }
                    Err(err) if err.code == "stale_element" => return Err(err),
                    Err(_) if req.kind == "set_value" => {
                        return Err(HelperError::background_unavailable(
                            "Element does not expose AT-SPI2 EditableText; retry with foreground typing.",
                        ));
                    }
                    Err(_) => {}
                }
            }
            "click"
                if matches!(req.delivery, Delivery::Background | Delivery::Auto)
                    && req.node_path.is_some() =>
            {
                let path = req.node_path.as_deref().unwrap_or(&[]);
                match atspi_do_action(&window, path, req) {
                    Ok(()) => {
                        return Ok(
                            json!({ "ok": true, "delivery": "background", "route": "atspi2_action" }),
                        );
                    }
                    Err(err) if err.code == "stale_element" => return Err(err),
                    Err(_) => {}
                }
            }
            _ => {}
        }

        let has_x11 = display_override.is_some() || std::env::var_os("DISPLAY").is_some();

        // XTest warps the global seat pointer even on the frontmost window; refuse all XTest
        // input in background mode on the host display (isolated displays own their own seat).
        if req.delivery == Delivery::Background && display_override.is_none() {
            return Err(HelperError::background_unavailable(
                "Linux XTest/Wayland coordinate and key input moves the shared seat cursor/focus; use AT-SPI2 invoke/set_value, desktop.isolated, or pass delivery: \"foreground\" explicitly.",
            ));
        }

        if !has_x11 {
            return Err(HelperError::background_unavailable(
                "Wayland raw input requires an approved xdg-desktop-portal RemoteDesktop/libei session or desktop.isolated.",
            ));
        }

        x11_dispatch_input(
            &window,
            req,
            display_override.as_deref(),
            &self.abort,
            agent_id,
            started_tok,
        )
    }

    pub fn wait_for_settle(&self, req: &WaitRequest) -> HelperResult<Value> {
        let agent_id = req.agent_id.as_deref();
        let started_tok = self.abort.snapshot(agent_id, req.escape_gen);
        let quiet = Duration::from_millis(req.quiet_ms.unwrap_or(300).clamp(50, 5000));
        let timeout = Duration::from_millis(req.timeout_ms.unwrap_or(5000).clamp(100, 30_000));
        let target = quiet.min(timeout);
        let started = Instant::now();
        while started.elapsed() < target {
            self.abort.check(agent_id, started_tok)?;
            std::thread::sleep(
                Duration::from_millis(25).min(target.saturating_sub(started.elapsed())),
            );
        }
        Ok(json!({
            "settled": true,
            "waitedMs": started.elapsed().as_millis() as u64,
            "route": "linux_settle"
        }))
    }

    pub fn isolated(&self, req: &IsolatedRequest) -> HelperResult<Value> {
        match req.operation.as_str() {
            "list" => {
                let guard = self
                    .isolated
                    .lock()
                    .map_err(|_| HelperError::new("lock_failed", "isolated state lock poisoned"))?;
                let sessions: Vec<Value> = guard
                    .values()
                    .map(|s| {
                        json!({
                            "sessionId": s.id,
                            "backend": s.backend,
                            "display": s.display,
                            "width": s.width,
                            "height": s.height,
                        })
                    })
                    .collect();
                Ok(json!({ "sessions": sessions }))
            }
            "start" => {
                let width = req.width.unwrap_or(1280).clamp(320, 3840);
                let height = req.height.unwrap_or(800).clamp(240, 2160);
                let chosen = req
                    .backend
                    .clone()
                    .or_else(|| available_isolated_backends().into_iter().next())
                    .ok_or_else(|| {
                        HelperError::unsupported(
                            "No headless compositor found; install weston or Xvfb.",
                        )
                    })?;

                let seq = self.next_isolated_id.fetch_add(1, Ordering::SeqCst);
                let session_id = format!("iso-{}-{seq}", std::process::id());

                let (display, child) = match chosen.as_str() {
                    "weston" => {
                        let socket = format!("sikemux-{session_id}");
                        let child = spawn_nested_compositor(
                            "weston",
                            &[
                                "--backend=headless",
                                &format!("--width={width}"),
                                &format!("--height={height}"),
                                &format!("--socket={socket}"),
                            ],
                        )?;
                        (socket, child)
                    }
                    "Xvfb" | "xvfb" => {
                        let disp = find_free_x11_display().ok_or_else(|| {
                            HelperError::new(
                                "isolated_failed",
                                "could not find a free X11 display number for Xvfb",
                            )
                        })?;
                        let child = spawn_nested_compositor(
                            "Xvfb",
                            &[&disp, "-screen", "0", &format!("{width}x{height}x24")],
                        )?;
                        (disp, child)
                    }
                    other => {
                        return Err(HelperError::invalid(format!(
                            "unsupported isolated backend '{other}'; use weston or Xvfb"
                        )));
                    }
                };

                let sess = IsolatedSession {
                    id: session_id.clone(),
                    backend: chosen.clone(),
                    display: display.clone(),
                    width,
                    height,
                    child,
                };
                if let Ok(mut map) = self.isolated.lock() {
                    map.insert(session_id.clone(), sess);
                }

                Ok(json!({
                    "sessionId": session_id,
                    "backend": chosen,
                    "display": display,
                    "width": width,
                    "height": height
                }))
            }
            "stop" => {
                let id = req
                    .session_id
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("stop requires sessionId"))?;
                let mut guard = self
                    .isolated
                    .lock()
                    .map_err(|_| HelperError::new("lock_failed", "isolated state lock poisoned"))?;
                let Some(mut sess) = guard.remove(id) else {
                    return Err(HelperError::not_found(format!(
                        "isolated session '{id}' not found"
                    )));
                };
                let _ = sess.child.kill();
                let _ = sess.child.wait();
                Ok(json!({ "stopped": true, "sessionId": id }))
            }
            other => Err(HelperError::invalid(format!(
                "isolated operation must be start, stop, or list (got '{other}')"
            ))),
        }
    }

    fn resolve_window(
        &self,
        window_id: Option<u64>,
        pid: Option<u32>,
        session_id: Option<&str>,
    ) -> HelperResult<WindowInfo> {
        let windows = self.list_windows_in(pid, None, session_id)?;
        if let Some(wid) = window_id {
            return windows
                .into_iter()
                .find(|w| w.window_id == wid)
                .ok_or_else(|| HelperError::not_found(format!("window {wid} not found")));
        }
        windows
            .into_iter()
            .next()
            .ok_or_else(|| HelperError::not_found("no matching window found"))
    }
}

/// Spawns a hardcoded nested headless compositor (`weston` or `Xvfb`) with `PR_SET_PDEATHSIG`
/// so the kernel reaps it automatically if the helper process exits unexpectedly.
#[allow(clippy::disallowed_methods)]
fn spawn_nested_compositor(program: &str, args: &[&str]) -> HelperResult<Child> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: pre_exec runs only async-signal-safe libc::prctl(PR_SET_PDEATHSIG, SIGTERM).
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    cmd.spawn()
        .map_err(|e| HelperError::new("isolated_failed", format!("{program} failed: {e}")))
}

fn find_free_x11_display() -> Option<String> {
    for num in 90u32..250u32 {
        let lock = format!("/tmp/.X{num}-lock");
        let sock = format!("/tmp/.X11-unix/X{num}");
        if !Path::new(&lock).exists() && !Path::new(&sock).exists() {
            return Some(format!(":{num}"));
        }
    }
    None
}

fn binary_in_path(name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| dir.join(name).is_file())
}

fn available_isolated_backends() -> Vec<String> {
    ["weston", "Xvfb"]
        .into_iter()
        .filter(|bin| binary_in_path(bin))
        .map(str::to_owned)
        .collect()
}

fn is_session_locked() -> bool {
    let has_live_desktop =
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
    let mut queried_any = false;

    if let Ok(sys) = DbusConnection::system() {
        if let Ok(reply) = sys.call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1/session/auto",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.login1.Session", "LockedHint"),
        ) {
            if let Ok(val) = reply.body().deserialize::<zbus::zvariant::OwnedValue>() {
                if let Ok(locked) = bool::try_from(val) {
                    queried_any = true;
                    if locked {
                        return true;
                    }
                }
            }
        }
    }

    if let Ok(conn) = DbusConnection::session() {
        for (dest, path, iface) in [
            (
                "org.gnome.ScreenSaver",
                "/org/gnome/ScreenSaver",
                "org.gnome.ScreenSaver",
            ),
            (
                "org.freedesktop.ScreenSaver",
                "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver",
            ),
        ] {
            if let Ok(msg) = conn.call_method(Some(dest), path, Some(iface), "GetActive", &()) {
                if let Ok(active) = msg.body().deserialize::<bool>() {
                    queried_any = true;
                    if active {
                        return true;
                    }
                }
            }
        }
    }

    // Fail closed when on a live desktop session and no lock service answered.
    has_live_desktop && !queried_any
}

fn portal_available() -> bool {
    let Ok(conn) = DbusConnection::session() else {
        return false;
    };
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "NameHasOwner",
        &("org.freedesktop.portal.Desktop",),
    )
    .ok()
    .and_then(|msg| msg.body().deserialize::<bool>().ok())
    .unwrap_or(false)
}

fn atspi_bus_address() -> HelperResult<String> {
    let session = DbusConnection::session().map_err(|e| {
        HelperError::permission(format!("could not connect to D-Bus session bus: {e}"))
    })?;
    let reply = session
        .call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.a11y.Bus"),
            "GetAddress",
            &(),
        )
        .map_err(|e| {
            HelperError::permission(format!(
                "AT-SPI2 accessibility bus is not available ({e}). Start at-spi-dbus-bus.service."
            ))
        })?;
    let addr: String = reply
        .body()
        .deserialize()
        .map_err(|e| HelperError::new("atspi_error", format!("invalid AT-SPI2 address: {e}")))?;
    if addr.is_empty() {
        return Err(HelperError::permission(
            "AT-SPI2 returned an empty bus address",
        ));
    }
    Ok(addr)
}

fn atspi_connection() -> HelperResult<DbusConnection> {
    let addr = atspi_bus_address()?;
    zbus::blocking::connection::Builder::address(addr.as_str())
        .map_err(|e| HelperError::new("atspi_error", format!("invalid AT-SPI2 address: {e}")))?
        .build()
        .map_err(|e| HelperError::permission(format!("could not connect to AT-SPI2 bus: {e}")))
}

fn atspi_list_windows(
    filter_pid: Option<u32>,
    filter_app: Option<&str>,
) -> HelperResult<Vec<WindowInfo>> {
    let Ok(conn) = atspi_connection() else {
        return Ok(Vec::new());
    };
    let children = atspi_children(
        &conn,
        "org.a11y.atspi.Registry",
        "/org/a11y/atspi/accessible/root",
    );
    let needle = filter_app.map(str::to_lowercase);
    let mut windows = Vec::new();
    for (idx, (bus, path)) in children.into_iter().enumerate() {
        let app_name = atspi_get_string_prop(&conn, &bus, &path, "Name").unwrap_or_default();
        let pid = atspi_pid(&conn, &bus).unwrap_or(0);
        if let Some(fp) = filter_pid {
            if pid != fp {
                continue;
            }
        }
        if let Some(ref q) = needle {
            if !app_name.to_lowercase().contains(q) {
                continue;
            }
        }
        let frames = atspi_children(&conn, &bus, &path);
        for (fidx, (fbus, fpath)) in frames.into_iter().enumerate() {
            let title = atspi_get_string_prop(&conn, &fbus, &fpath, "Name").unwrap_or_default();
            let bounds = atspi_extents(&conn, &fbus, &fpath, 0).unwrap_or(Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            });
            windows.push(WindowInfo {
                window_id: ((idx as u64 + 1) << 16) | (fidx as u64 + 1),
                pid,
                app: app_name.clone(),
                bundle_id: None,
                title,
                bounds,
                scale: 1.0,
                frontmost: false,
                on_current_space: true,
                minimized: false,
                elevated: false,
            });
        }
    }
    Ok(windows)
}

fn find_atspi_app(
    conn: &DbusConnection,
    pid: u32,
    app_name: &str,
) -> HelperResult<(String, String)> {
    let children = atspi_children(
        conn,
        "org.a11y.atspi.Registry",
        "/org/a11y/atspi/accessible/root",
    );
    let needle = app_name.to_lowercase();
    for (bus, path) in &children {
        if pid != 0 && atspi_pid(conn, bus) == Some(pid) {
            return Ok((bus.clone(), path.clone()));
        }
    }
    for (bus, path) in children {
        let name = atspi_get_string_prop(conn, &bus, &path, "Name")
            .unwrap_or_default()
            .to_lowercase();
        if !needle.is_empty() && name.contains(&needle) {
            return Ok((bus, path));
        }
    }
    Err(HelperError::not_found(format!(
        "application '{app_name}' (pid {pid}) not found in AT-SPI2 registry"
    )))
}

fn find_atspi_window_root(
    conn: &DbusConnection,
    window: &WindowInfo,
) -> HelperResult<(String, String)> {
    let (app_bus, app_path) = find_atspi_app(conn, window.pid, &window.app)?;
    let frames = atspi_children(conn, &app_bus, &app_path);
    if frames.is_empty() {
        return Ok((app_bus, app_path));
    }
    let mut fallback: Option<(String, String)> = None;
    for (fbus, fpath) in frames {
        let title = atspi_get_string_prop(conn, &fbus, &fpath, "Name").unwrap_or_default();
        if !window.title.is_empty() && title == window.title {
            return Ok((fbus, fpath));
        }
        if let Some(ext) = atspi_extents(conn, &fbus, &fpath, 0) {
            if (ext.x - window.bounds.x).abs() <= 8.0
                && (ext.y - window.bounds.y).abs() <= 8.0
                && (ext.w - window.bounds.w).abs() <= 16.0
                && (ext.h - window.bounds.h).abs() <= 48.0
            {
                return Ok((fbus, fpath));
            }
        }
        if fallback.is_none() {
            fallback = Some((fbus, fpath));
        }
    }
    Ok(fallback.unwrap_or((app_bus, app_path)))
}

struct AtspiWalker<'a> {
    conn: &'a DbusConnection,
    window_origin: (f64, f64),
    nodes: Vec<AxNode>,
    next_id: u32,
    max_nodes: usize,
    max_depth: usize,
    deadline: Instant,
    text_bytes: usize,
    truncated: bool,
    truncation_reason: Option<String>,
}

impl AtspiWalker<'_> {
    fn walk(
        &mut self,
        bus: &str,
        path: &str,
        parent: Option<u32>,
        depth: usize,
        node_path: Vec<usize>,
    ) {
        if self.nodes.len() >= self.max_nodes {
            self.truncated = true;
            self.truncation_reason
                .get_or_insert_with(|| format!("reached maxNodes ({})", self.max_nodes));
            return;
        }
        if depth > self.max_depth {
            self.truncated = true;
            self.truncation_reason
                .get_or_insert_with(|| format!("reached maxDepth ({})", self.max_depth));
            return;
        }
        if Instant::now() >= self.deadline {
            self.truncated = true;
            self.truncation_reason
                .get_or_insert_with(|| "reached AT-SPI2 traversal deadline".into());
            return;
        }
        if self.text_bytes >= MAX_TEXT_BYTES {
            self.truncated = true;
            self.truncation_reason
                .get_or_insert_with(|| format!("reached text cap ({MAX_TEXT_BYTES} bytes)"));
            return;
        }

        let name = atspi_get_string_prop(self.conn, bus, path, "Name")
            .filter(|s| !s.trim().is_empty())
            .map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS));
        let description = atspi_get_string_prop(self.conn, bus, path, "Description")
            .filter(|s| !s.trim().is_empty())
            .map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS));
        let role = atspi_role(self.conn, bus, path).unwrap_or_else(|| "unknown".into());
        // GTK4 workaround: prefer window-relative coords (coord_type=1) + X11 window origin when screen coords fail.
        let bounds = atspi_extents(self.conn, bus, path, 0).or_else(|| {
            atspi_extents(self.conn, bus, path, 1).map(|r| Rect {
                x: r.x + self.window_origin.0,
                y: r.y + self.window_origin.1,
                w: r.w,
                h: r.h,
            })
        });
        let actions = atspi_actions(self.conn, bus, path);

        self.text_bytes += role.len()
            + name.as_ref().map_or(0, String::len)
            + description.as_ref().map_or(0, String::len);

        let id = self.next_id;
        self.next_id += 1;

        self.nodes.push(AxNode {
            id,
            parent,
            depth: depth as u16,
            role,
            subrole: None,
            name,
            value: None,
            description,
            enabled: true,
            focused: false,
            bounds,
            actions,
            path: node_path.clone(),
            unreadable: false,
        });

        let children = atspi_children(self.conn, bus, path);
        for (idx, (cbus, cpath)) in children.into_iter().enumerate() {
            if self.truncated {
                break;
            }
            let mut next_path = node_path.clone();
            next_path.push(idx);
            self.walk(&cbus, &cpath, Some(id), depth + 1, next_path);
        }
    }
}

fn resolve_atspi_path(
    conn: &DbusConnection,
    window: &WindowInfo,
    path: &[usize],
) -> HelperResult<(String, String)> {
    let (mut bus, mut obj) = find_atspi_window_root(conn, window)?;
    for &idx in path {
        let children = atspi_children(conn, &bus, &obj);
        let Some((nb, np)) = children.into_iter().nth(idx) else {
            return Err(HelperError::stale_element(
                "element token is stale; re-read desktop state",
            ));
        };
        bus = nb;
        obj = np;
    }
    Ok((bus, obj))
}

fn verify_atspi_identity(
    conn: &DbusConnection,
    bus: &str,
    obj: &str,
    req: &ActRequest,
) -> HelperResult<()> {
    if let Some(expected_role) = req.expected_role.as_deref() {
        let live_role = atspi_role(conn, bus, obj).unwrap_or_else(|| "unknown".into());
        if !live_role.eq_ignore_ascii_case(expected_role) {
            return Err(HelperError::stale_element(format!(
                "element changed role from '{expected_role}' to '{live_role}'; re-read desktop state"
            )));
        }
    }
    if let Some(expected_name) = req.expected_name.as_deref().filter(|s| !s.is_empty()) {
        let live_name = atspi_get_string_prop(conn, bus, obj, "Name")
            .map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS))
            .unwrap_or_default();
        if live_name != expected_name {
            return Err(HelperError::stale_element(format!(
                "element changed name from '{expected_name}' to '{live_name}'; re-read desktop state"
            )));
        }
    }
    Ok(())
}

fn atspi_verify_path(window: &WindowInfo, path: &[usize], req: &ActRequest) -> HelperResult<()> {
    let conn = atspi_connection()?;
    let (bus, obj) = resolve_atspi_path(&conn, window, path)?;
    verify_atspi_identity(&conn, &bus, &obj, req)
}

fn atspi_do_action(window: &WindowInfo, path: &[usize], req: &ActRequest) -> HelperResult<()> {
    let conn = atspi_connection()?;
    let (bus, obj) = resolve_atspi_path(&conn, window, path)?;
    verify_atspi_identity(&conn, &bus, &obj, req)?;
    let reply = conn
        .call_method(
            Some(bus.as_str()),
            obj.as_str(),
            Some("org.a11y.atspi.Action"),
            "DoAction",
            &(0i32,),
        )
        .map_err(|e| {
            HelperError::background_unavailable(format!("AT-SPI2 DoAction failed: {e}"))
        })?;
    let ok: bool = reply.body().deserialize().unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(HelperError::background_unavailable(
            "AT-SPI2 DoAction returned false",
        ))
    }
}

fn atspi_set_text(
    window: &WindowInfo,
    path: &[usize],
    text: &str,
    req: &ActRequest,
) -> HelperResult<()> {
    let conn = atspi_connection()?;
    let (bus, obj) = resolve_atspi_path(&conn, window, path)?;
    verify_atspi_identity(&conn, &bus, &obj, req)?;
    let reply = conn
        .call_method(
            Some(bus.as_str()),
            obj.as_str(),
            Some("org.a11y.atspi.EditableText"),
            "SetTextContents",
            &(text,),
        )
        .map_err(|e| {
            HelperError::background_unavailable(format!("AT-SPI2 SetTextContents failed: {e}"))
        })?;
    let ok: bool = reply.body().deserialize().unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(HelperError::background_unavailable(
            "AT-SPI2 SetTextContents returned false",
        ))
    }
}

fn atspi_children(conn: &DbusConnection, bus: &str, path: &str) -> Vec<(String, String)> {
    let Ok(reply) = conn.call_method(
        Some(bus),
        path,
        Some("org.a11y.atspi.Accessible"),
        "GetChildren",
        &(),
    ) else {
        return Vec::new();
    };
    let Ok(items) = reply.body().deserialize::<Vec<(String, OwnedObjectPath)>>() else {
        return Vec::new();
    };
    items
        .into_iter()
        .map(|(b, p)| (b, p.as_str().to_owned()))
        .collect()
}

fn atspi_get_string_prop(
    conn: &DbusConnection,
    bus: &str,
    path: &str,
    prop: &str,
) -> Option<String> {
    let reply = conn
        .call_method(
            Some(bus),
            path,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.a11y.atspi.Accessible", prop),
        )
        .ok()?;
    let val: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
    String::try_from(val).ok()
}

fn atspi_role(conn: &DbusConnection, bus: &str, path: &str) -> Option<String> {
    let reply = conn
        .call_method(
            Some(bus),
            path,
            Some("org.a11y.atspi.Accessible"),
            "GetRoleName",
            &(),
        )
        .ok()?;
    let raw: String = reply.body().deserialize().ok()?;
    Some(match raw.to_lowercase().as_str() {
        "push button" | "toggle button" => "button".into(),
        "text" | "entry" | "password text" => "textfield".into(),
        "check box" => "checkbox".into(),
        "radio button" => "radio".into(),
        "menu item" => "menuitem".into(),
        "combo box" => "combobox".into(),
        "frame" | "dialog" => "window".into(),
        "page tab" => "tab".into(),
        "label" => "text".into(),
        other => other.replace(' ', ""),
    })
}

fn atspi_extents(conn: &DbusConnection, bus: &str, path: &str, coord_type: u32) -> Option<Rect> {
    let reply = conn
        .call_method(
            Some(bus),
            path,
            Some("org.a11y.atspi.Component"),
            "GetExtents",
            &(coord_type,),
        )
        .ok()?;
    let (x, y, w, h): (i32, i32, i32, i32) = reply.body().deserialize().ok()?;
    if w > 0 && h > 0 {
        Some(Rect {
            x: f64::from(x),
            y: f64::from(y),
            w: f64::from(w),
            h: f64::from(h),
        })
    } else {
        None
    }
}

fn atspi_actions(conn: &DbusConnection, bus: &str, path: &str) -> Vec<String> {
    let Ok(reply) = conn.call_method(
        Some(bus),
        path,
        Some("org.a11y.atspi.Action"),
        "GetActions",
        &(),
    ) else {
        return Vec::new();
    };
    let Ok(list) = reply.body().deserialize::<Vec<(String, String, String)>>() else {
        return Vec::new();
    };
    list.into_iter().map(|(name, _, _)| name).collect()
}

fn atspi_pid(conn: &DbusConnection, bus: &str) -> Option<u32> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetConnectionUnixProcessID",
            &(bus,),
        )
        .ok()?;
    reply.body().deserialize::<u32>().ok()
}

fn proc_exe(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

fn x11_atom(conn: &RustConnection, name: &[u8]) -> Option<u32> {
    conn.intern_atom(false, name)
        .ok()?
        .reply()
        .ok()
        .map(|r| r.atom)
}

fn x11_list_windows(
    filter_pid: Option<u32>,
    filter_app: Option<&str>,
    display: Option<&str>,
) -> HelperResult<Vec<WindowInfo>> {
    let (conn, screen_num) = x11rb::connect(display)
        .map_err(|e| HelperError::new("x11_error", format!("X11 connect failed: {e}")))?;
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return Ok(Vec::new());
    };
    let root = screen.root;
    let net_client_list = x11_atom(&conn, b"_NET_CLIENT_LIST").unwrap_or(0);
    let net_active = x11_atom(&conn, b"_NET_ACTIVE_WINDOW").unwrap_or(0);
    let net_wm_pid = x11_atom(&conn, b"_NET_WM_PID").unwrap_or(0);
    let net_wm_name = x11_atom(&conn, b"_NET_WM_NAME").unwrap_or(0);
    let utf8_string = x11_atom(&conn, b"UTF8_STRING").unwrap_or(0);

    let active_win = conn
        .get_property(false, root, net_active, AtomEnum::WINDOW, 0, 1)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32()?.next());

    let list_reply = conn
        .get_property(false, root, net_client_list, AtomEnum::WINDOW, 0, 1024)
        .map_err(|e| HelperError::new("x11_error", format!("_NET_CLIENT_LIST failed: {e}")))?
        .reply()
        .map_err(|e| {
            HelperError::new("x11_error", format!("_NET_CLIENT_LIST reply failed: {e}"))
        })?;

    let needle = filter_app.map(str::to_lowercase);
    let own_pid = std::process::id();
    let mut windows = Vec::new();

    if let Some(ids) = list_reply.value32() {
        for wid in ids {
            let pid = conn
                .get_property(false, wid, net_wm_pid, AtomEnum::CARDINAL, 0, 1)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|r| r.value32()?.next())
                .unwrap_or(0);
            if pid == own_pid {
                continue;
            }
            if let Some(fp) = filter_pid {
                if pid != fp {
                    continue;
                }
            }
            let title = conn
                .get_property(false, wid, net_wm_name, utf8_string, 0, 256)
                .ok()
                .and_then(|c| c.reply().ok())
                .filter(|r| !r.value.is_empty())
                .map(|r| String::from_utf8_lossy(&r.value).into_owned())
                .unwrap_or_default();
            let wm_class = conn
                .get_property(false, wid, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 128)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| {
                    r.value
                        .split(|&b| b == 0)
                        .rfind(|s| !s.is_empty())
                        .map(|s| String::from_utf8_lossy(s).into_owned())
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            if let Some(ref q) = needle {
                if !wm_class.to_lowercase().contains(q) && !title.to_lowercase().contains(q) {
                    continue;
                }
            }
            let Some(geom) = conn.get_geometry(wid).ok().and_then(|c| c.reply().ok()) else {
                continue;
            };
            let (abs_x, abs_y) = conn
                .translate_coordinates(wid, root, 0, 0)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|t| (f64::from(t.dst_x), f64::from(t.dst_y)))
                .unwrap_or((f64::from(geom.x), f64::from(geom.y)));

            windows.push(WindowInfo {
                window_id: u64::from(wid),
                pid,
                app: wm_class.clone(),
                bundle_id: (!wm_class.is_empty()).then_some(wm_class),
                title,
                bounds: Rect {
                    x: abs_x,
                    y: abs_y,
                    w: f64::from(geom.width),
                    h: f64::from(geom.height),
                },
                scale: 1.0,
                frontmost: active_win == Some(wid),
                on_current_space: true,
                minimized: false,
                elevated: false,
            });
        }
    }
    Ok(windows)
}

struct X11PreflightProbe<'a> {
    conn: &'a RustConnection,
    root: u32,
    isolated: bool,
}

impl PreflightProbe for X11PreflightProbe<'_> {
    fn live_window(&self, window_id: u64, _pid: u32) -> Option<LiveWindowState> {
        let wid = window_id as u32;
        let attrs = self.conn.get_window_attributes(wid).ok()?.reply().ok()?;
        let geom = self.conn.get_geometry(wid).ok()?.reply().ok()?;
        let (abs_x, abs_y) = self
            .conn
            .translate_coordinates(wid, self.root, 0, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|t| (f64::from(t.dst_x), f64::from(t.dst_y)))
            .unwrap_or((f64::from(geom.x), f64::from(geom.y)));
        let viewable = attrs.map_state == MapState::VIEWABLE;
        Some(LiveWindowState {
            exists: true,
            visible: viewable,
            minimized: !viewable,
            on_current_space: true,
            app_hidden: false,
            bounds: Rect {
                x: abs_x,
                y: abs_y,
                w: f64::from(geom.width),
                h: f64::from(geom.height),
            },
        })
    }

    fn hit_test(&self, _window_id: u64, _pid: u32, _x: f64, _y: f64) -> HitTestResult {
        HitTestResult::Unavailable
    }

    fn occlusion_at(&self, window_id: u64, x: f64, y: f64) -> OcclusionResult {
        if self.isolated {
            return OcclusionResult::Clear;
        }
        let stacking_atom = x11_atom(self.conn, b"_NET_CLIENT_LIST_STACKING").unwrap_or(0);
        if stacking_atom == 0 {
            return OcclusionResult::TargetNotVisibleAtPoint;
        }
        let Some(reply) = self
            .conn
            .get_property(false, self.root, stacking_atom, AtomEnum::WINDOW, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
        else {
            return OcclusionResult::TargetNotVisibleAtPoint;
        };
        let ids: Vec<u32> = reply.value32().map(Iterator::collect).unwrap_or_default();
        let target_wid = window_id as u32;
        if ids.is_empty() || !ids.contains(&target_wid) {
            return OcclusionResult::TargetNotVisibleAtPoint;
        }
        for wid in ids.into_iter().rev() {
            let viewable = self
                .conn
                .get_window_attributes(wid)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|a| a.map_state == MapState::VIEWABLE);
            if !viewable {
                continue;
            }
            let Some(geom) = self
                .conn
                .get_geometry(wid)
                .ok()
                .and_then(|c| c.reply().ok())
            else {
                continue;
            };
            let (wx, wy) = self
                .conn
                .translate_coordinates(wid, self.root, 0, 0)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|t| (f64::from(t.dst_x), f64::from(t.dst_y)))
                .unwrap_or((f64::from(geom.x), f64::from(geom.y)));
            let ww = f64::from(geom.width);
            let wh = f64::from(geom.height);
            if x >= wx && x <= wx + ww && y >= wy && y <= wy + wh {
                if u64::from(wid) == window_id {
                    return OcclusionResult::Clear;
                }
                return OcclusionResult::Occluded {
                    window_id: u64::from(wid),
                    owner: format!("x11-window-{wid}"),
                    layer: 0,
                    security_surface: false,
                };
            }
        }
        OcclusionResult::TargetNotVisibleAtPoint
    }

    fn focus_owner(&self) -> FocusOwnerResult {
        let net_active = x11_atom(self.conn, b"_NET_ACTIVE_WINDOW").unwrap_or(0);
        let net_wm_pid = x11_atom(self.conn, b"_NET_WM_PID").unwrap_or(0);
        let active_wid = if net_active != 0 {
            self.conn
                .get_property(false, self.root, net_active, AtomEnum::WINDOW, 0, 1)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|r| r.value32()?.next())
                .filter(|&w| w != 0)
        } else {
            None
        }
        .or_else(|| {
            self.conn
                .get_input_focus()
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| r.focus)
                .filter(|&w| w > 1)
        });
        let Some(active_wid) = active_wid else {
            return FocusOwnerResult::Unavailable;
        };
        let pid = if net_wm_pid != 0 {
            self.conn
                .get_property(false, active_wid, net_wm_pid, AtomEnum::CARDINAL, 0, 1)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|r| r.value32()?.next())
                .unwrap_or(0)
        } else {
            0
        };
        FocusOwnerResult::Owner {
            pid,
            app: None,
            window_id: Some(u64::from(active_wid)),
        }
    }
}

fn x11_capture_window(wid: u32, display: Option<&str>) -> HelperResult<DynamicImage> {
    let (conn, _) = x11rb::connect(display)
        .map_err(|e| HelperError::new("x11_error", format!("X11 connect failed: {e}")))?;
    let geom = conn
        .get_geometry(wid)
        .map_err(|e| HelperError::new("capture_failed", format!("X11 get_geometry failed: {e}")))?
        .reply()
        .map_err(|e| {
            HelperError::new("capture_failed", format!("X11 geometry reply failed: {e}"))
        })?;
    let img_reply = conn
        .get_image(
            XImageFormat::Z_PIXMAP,
            wid,
            0,
            0,
            geom.width,
            geom.height,
            u32::MAX,
        )
        .map_err(|e| HelperError::new("capture_failed", format!("X11 get_image failed: {e}")))?
        .reply()
        .map_err(|e| HelperError::new("capture_failed", format!("X11 image reply failed: {e}")))?;

    let w = u32::from(geom.width);
    let h = u32::from(geom.height);
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for &[b, g, r, _] in img_reply.data.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[r, g, b, 255]);
    }
    let buf = RgbaImage::from_raw(w, h, rgba)
        .ok_or_else(|| HelperError::new("capture_failed", "X11 image buffer size mismatch"))?;
    Ok(DynamicImage::ImageRgba8(buf))
}

fn x11_dispatch_input(
    window: &WindowInfo,
    req: &ActRequest,
    display: Option<&str>,
    abort: &AbortSignal,
    agent_id: Option<&str>,
    started_tok: AbortToken,
) -> HelperResult<Value> {
    let (conn, screen_num) = x11rb::connect(display)
        .map_err(|e| HelperError::new("x11_error", format!("X11 connect failed: {e}")))?;
    let root = conn
        .setup()
        .roots
        .get(screen_num)
        .map(|s| s.root)
        .ok_or_else(|| HelperError::new("x11_error", "missing X11 root window"))?;

    let cleanup_display = display.map(str::to_owned);
    let held = HeldInputs::new(move |input| {
        if let Ok((c, _)) = x11rb::connect(cleanup_display.as_deref()) {
            match input {
                HeldInput::MouseButton { button, .. } => {
                    let _ = c.xtest_fake_input(5, button, 0, 0, 0, 0, 0);
                }
                HeldInput::Key { code } => {
                    let _ = c.xtest_fake_input(3, code as u8, 0, 0, 0, 0, 0);
                }
            }
            let _ = c.flush();
        }
    });

    if matches!(req.delivery, Delivery::Foreground | Delivery::Auto) && window.window_id != 0 {
        let _ = conn.set_input_focus(
            x11rb::protocol::xproto::InputFocus::POINTER_ROOT,
            window.window_id as u32,
            x11rb::CURRENT_TIME,
        );
        let _ = conn.flush();
    }

    abort.check(agent_id, started_tok)?;

    match req.kind.as_str() {
        "activate" => Ok(json!({ "ok": true, "delivery": "foreground", "route": "x11_focus" })),
        "click" | "double_click" | "right_click" => {
            if let Some(path) = req.node_path.as_deref() {
                if req.expected_role.is_some() || req.expected_name.is_some() {
                    atspi_verify_path(window, path, req)?;
                }
            }
            let (x, y) = req
                .x
                .zip(req.y)
                .or_else(|| req.node_bounds.filter(|b| b.is_valid()).map(Rect::center))
                .ok_or_else(|| {
                    HelperError::invalid("click requires coordinates or element bounds")
                })?;
            let probe = X11PreflightProbe {
                conn: &conn,
                root,
                isolated: display.is_some(),
            };
            let report = evaluate_pointer_preflight(
                &probe,
                &PointerPreflightInput {
                    window,
                    delivery: req.delivery,
                    points: vec![(x, y)],
                    expected_window_bounds: req.expected_window_bounds,
                    expected_element_bounds: req.node_bounds,
                    live_element_bounds: None,
                    bounds_tolerance_px: req
                        .bounds_tolerance_px
                        .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                },
            );
            if !report.ok {
                return Err(HelperError::preflight(&report));
            }
            let button = if req.kind == "right_click" { 3u8 } else { 1u8 };
            let clicks = if req.kind == "double_click" { 2 } else { 1 };
            let ix = x.round() as i16;
            let iy = y.round() as i16;
            let _ = conn.xtest_fake_input(6, 0, 0, root, ix, iy, 0);
            let _ = conn.flush();
            let item = HeldInput::MouseButton {
                button,
                x: i32::from(ix),
                y: i32::from(iy),
            };
            for _ in 0..clicks {
                abort.check(agent_id, started_tok)?;
                held.push(item);
                let _ = conn.xtest_fake_input(4, button, 0, root, ix, iy, 0);
                let _ = conn.flush();
                std::thread::sleep(Duration::from_millis(16));
                let _ = conn.xtest_fake_input(5, button, 0, root, ix, iy, 0);
                let _ = conn.flush();
                held.remove_last(item);
            }
            Ok(json!({
                "ok": true,
                "delivery": req.delivery,
                "route": "xtest",
                "preflight": report.summary_json(),
            }))
        }
        "move" => {
            let (x, y) = req
                .x
                .zip(req.y)
                .or_else(|| req.node_bounds.filter(|b| b.is_valid()).map(Rect::center))
                .ok_or_else(|| {
                    HelperError::invalid("move requires coordinates or element bounds")
                })?;
            let probe = X11PreflightProbe {
                conn: &conn,
                root,
                isolated: display.is_some(),
            };
            let report = evaluate_pointer_preflight(
                &probe,
                &PointerPreflightInput {
                    window,
                    delivery: req.delivery,
                    points: vec![(x, y)],
                    expected_window_bounds: req.expected_window_bounds,
                    expected_element_bounds: req.node_bounds,
                    live_element_bounds: None,
                    bounds_tolerance_px: req
                        .bounds_tolerance_px
                        .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                },
            );
            if !report.ok {
                return Err(HelperError::preflight(&report));
            }
            let ix = x.round() as i16;
            let iy = y.round() as i16;
            let _ = conn.xtest_fake_input(6, 0, 0, root, ix, iy, 0);
            let _ = conn.flush();
            Ok(json!({
                "ok": true,
                "delivery": req.delivery,
                "route": "xtest",
                "point": { "x": x, "y": y },
                "preflight": report.summary_json(),
            }))
        }
        "scroll" => {
            let (x, y) = req
                .x
                .zip(req.y)
                .or_else(|| req.node_bounds.filter(|b| b.is_valid()).map(Rect::center))
                .unwrap_or_else(|| window.bounds.center());
            let probe = X11PreflightProbe {
                conn: &conn,
                root,
                isolated: display.is_some(),
            };
            let report = evaluate_pointer_preflight(
                &probe,
                &PointerPreflightInput {
                    window,
                    delivery: req.delivery,
                    points: vec![(x, y)],
                    expected_window_bounds: req.expected_window_bounds,
                    expected_element_bounds: req.node_bounds,
                    live_element_bounds: None,
                    bounds_tolerance_px: req
                        .bounds_tolerance_px
                        .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                },
            );
            if !report.ok {
                return Err(HelperError::preflight(&report));
            }
            let ix = x.round() as i16;
            let iy = y.round() as i16;
            let _ = conn.xtest_fake_input(6, 0, 0, root, ix, iy, 0);
            let _ = conn.flush();
            let dy = req.delta_y.unwrap_or(-120.0);
            let button = if dy > 0.0 { 4u8 } else { 5u8 };
            let steps = ((dy.abs() / 40.0).round() as usize).clamp(1, 20);
            for _ in 0..steps {
                abort.check(agent_id, started_tok)?;
                let _ = conn.xtest_fake_input(4, button, 0, root, ix, iy, 0);
                let _ = conn.xtest_fake_input(5, button, 0, root, ix, iy, 0);
                let _ = conn.flush();
            }
            Ok(json!({
                "ok": true,
                "delivery": req.delivery,
                "route": "xtest_scroll",
                "preflight": report.summary_json(),
            }))
        }
        "key" | "type" | "fill" | "invoke_menu" => {
            let probe = X11PreflightProbe {
                conn: &conn,
                root,
                isolated: display.is_some(),
            };
            let report = evaluate_focus_preflight(
                &probe,
                &FocusPreflightInput {
                    window,
                    delivery: req.delivery,
                    action_kind: &req.kind,
                },
            );
            if !report.ok {
                return Err(HelperError::preflight(&report));
            }
            Err(HelperError::unsupported(format!(
                "Linux X11 action '{}' requires AT-SPI2 semantic support or foreground XTest",
                req.kind
            )))
        }
        other => Err(HelperError::unsupported(format!(
            "Linux X11 action '{other}' requires AT-SPI2 semantic support or foreground XTest"
        ))),
    }
}
