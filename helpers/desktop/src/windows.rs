use std::collections::HashMap;
use std::time::{Duration, Instant};

use image::{DynamicImage, RgbaImage};
use serde_json::{json, Value};
use windows::core::{Interface, BOOL, BSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits,
    GetWindowDC, ReleaseDC, ScreenToClient, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, OpenInputDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS,
};
use windows::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId, UIA_EditControlTypeId,
    UIA_HyperlinkControlTypeId, UIA_InvokePatternId, UIA_MenuItemControlTypeId,
    UIA_RadioButtonControlTypeId, UIA_SliderControlTypeId, UIA_TabItemControlTypeId,
    UIA_TextControlTypeId, UIA_TogglePatternId, UIA_ValuePatternId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END,
    VK_ESCAPE, VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
    VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    PostMessageW, SetForegroundWindow, SetWindowPos, WindowFromPoint, GA_ROOT,
    PW_RENDERFULLCONTENT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SWP_NOZORDER, WM_CHAR, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_RBUTTONUP,
};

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

pub struct Backend {
    abort: AbortSignal,
}

impl Backend {
    pub fn new(abort: AbortSignal) -> Self {
        // SAFETY: enables Per-Monitor V2 DPI awareness so GetWindowRect/UIA/PrintWindow share physical pixels.
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        Self { abort }
    }

    pub fn shutdown(&self) {
        self.abort.trigger_escape();
    }

    pub fn capabilities(&self) -> HelperResult<Capabilities> {
        let session_locked = is_session_locked();
        Ok(Capabilities {
            os: "windows".into(),
            arch: std::env::consts::ARCH.into(),
            backend: "uia+printwindow+sendinput".into(),
            display_server: Some("win32".into()),
            permissions: Permissions {
                accessibility: true,
                screen_recording: true,
                input_monitoring: true,
                missing_steps: Vec::new(),
            },
            session_locked,
            secure_input: false,
            background_ax: true,
            background_input: true,
            isolated_desktop: false,
            kill_switch: "wh_keyboard_ll_escape".into(),
            isolated_backends: Vec::new(),
        })
    }

    pub fn list_apps(&self) -> HelperResult<Vec<AppInfo>> {
        let windows = self.list_windows(None, None)?;
        let mut by_pid: HashMap<u32, AppInfo> = HashMap::new();
        for w in windows {
            by_pid
                .entry(w.pid)
                .and_modify(|e| {
                    e.frontmost |= w.frontmost;
                })
                .or_insert_with(|| AppInfo {
                    pid: w.pid,
                    name: w.app.clone(),
                    bundle_id: w.bundle_id.clone(),
                    executable: process_image_path(w.pid),
                    frontmost: w.frontmost,
                    hidden: w.minimized,
                });
        }
        let mut out: Vec<AppInfo> = by_pid.into_values().collect();
        out.sort_by_key(|a| a.pid);
        Ok(out)
    }

    pub fn list_windows(
        &self,
        filter_pid: Option<u32>,
        filter_app: Option<&str>,
    ) -> HelperResult<Vec<WindowInfo>> {
        struct EnumCtx {
            own_pid: u32,
            fg_hwnd: isize,
            filter_pid: Option<u32>,
            needle: Option<String>,
            out: Vec<WindowInfo>,
        }

        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            if lparam.0 == 0 {
                return BOOL(1);
            }
            // SAFETY: lparam points to EnumCtx living on the stack of EnumWindows.
            let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx) };
            // SAFETY: IsWindowVisible checks a valid HWND passed by EnumWindows.
            if !unsafe { IsWindowVisible(hwnd).as_bool() } {
                return BOOL(1);
            }
            let mut pid = 0u32;
            // SAFETY: reading owner PID of valid HWND.
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid == 0 || pid == ctx.own_pid {
                return BOOL(1);
            }
            if let Some(fp) = ctx.filter_pid {
                if pid != fp {
                    return BOOL(1);
                }
            }
            let mut rect = RECT::default();
            // SAFETY: reading window bounding rect.
            if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
                return BOOL(1);
            }
            let w = f64::from(rect.right - rect.left);
            let h = f64::from(rect.bottom - rect.top);
            if w < 24.0 || h < 24.0 {
                return BOOL(1);
            }
            let title = read_window_title(hwnd);
            let exe = process_image_path(pid);
            let app_name = exe
                .as_deref()
                .and_then(|p| std::path::Path::new(p).file_stem())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some(ref q) = ctx.needle {
                if !app_name.to_lowercase().contains(q) && !title.to_lowercase().contains(q) {
                    return BOOL(1);
                }
            }
            // SAFETY: GetDpiForWindow returns DPI (96 = 1.0x) for valid HWND.
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            let scale = if dpi > 0 { f64::from(dpi) / 96.0 } else { 1.0 };
            // SAFETY: IsIconic checks minimized state.
            let minimized = unsafe { IsIconic(hwnd).as_bool() };
            let elevated = is_process_elevated(pid);

            ctx.out.push(WindowInfo {
                window_id: hwnd.0 as usize as u64,
                pid,
                app: app_name,
                bundle_id: exe,
                title,
                bounds: Rect {
                    x: f64::from(rect.left),
                    y: f64::from(rect.top),
                    w,
                    h,
                },
                scale,
                frontmost: hwnd.0 as isize == ctx.fg_hwnd,
                on_current_space: true,
                minimized,
                elevated,
            });
            BOOL(1)
        }

        // SAFETY: GetForegroundWindow has no preconditions.
        let fg_hwnd = unsafe { GetForegroundWindow().0 as isize };
        let mut ctx = EnumCtx {
            own_pid: std::process::id(),
            fg_hwnd,
            filter_pid,
            needle: filter_app.map(str::to_lowercase),
            out: Vec::new(),
        };
        // SAFETY: passing pointer to stack EnumCtx to EnumWindows.
        let _ = unsafe { EnumWindows(Some(enum_cb), LPARAM((&mut ctx as *mut EnumCtx) as isize)) };
        Ok(ctx.out)
    }

    pub fn read_state(&self, req: &StateRequest) -> HelperResult<TreeSnapshot> {
        if is_session_locked() {
            return Err(HelperError::session_locked());
        }
        let window = self.resolve_window(req.window_id, req.pid)?;
        let started = Instant::now();
        let max_nodes = req.max_nodes.unwrap_or(DEFAULT_MAX_NODES).clamp(16, 4000);
        let max_depth = req.max_depth.unwrap_or(DEFAULT_MAX_DEPTH).clamp(2, 64);
        let deadline = started
            + Duration::from_millis(
                req.deadline_ms
                    .unwrap_or(DEFAULT_DEADLINE_MS)
                    .clamp(100, 5000),
            );

        let _com = ComGuard::init()?;
        // SAFETY: creating CUIAutomation COM object in initialized STA apartment.
        let automation: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| HelperError::new("uia_error", format!("CUIAutomation failed: {e}")))?;
        let hwnd = HWND(window.window_id as usize as *mut std::ffi::c_void);
        // SAFETY: ElementFromHandle queries UIA root for a valid HWND.
        let root = unsafe { automation.ElementFromHandle(hwnd) }
            .map_err(|e| HelperError::not_found(format!("UIA ElementFromHandle failed: {e}")))?;
        // SAFETY: retrieving standard UIA ControlViewWalker.
        let walker = unsafe { automation.ControlViewWalker() }
            .map_err(|e| HelperError::new("uia_error", format!("ControlViewWalker failed: {e}")))?;

        let mut collector = UiaCollector {
            walker,
            nodes: Vec::with_capacity(max_nodes.min(256)),
            next_id: 1,
            max_nodes,
            max_depth,
            deadline,
            text_bytes: 0,
            truncated: false,
            truncation_reason: None,
        };
        collector.walk(&root, None, 0, Vec::new());

        Ok(TreeSnapshot {
            window,
            nodes: collector.nodes,
            truncated: collector.truncated,
            truncation_reason: collector.truncation_reason,
            elapsed_ms: started.elapsed().as_millis() as u64,
            helper_gen: None,
        })
    }

    pub fn screenshot(&self, req: &ScreenshotRequest) -> HelperResult<ScreenshotOutput> {
        if is_session_locked() {
            return Err(HelperError::session_locked());
        }
        let window = self.resolve_window(req.window_id, req.pid)?;
        let hwnd = HWND(window.window_id as usize as *mut std::ffi::c_void);
        let img = capture_hwnd(hwnd, window.bounds)?;
        // Under Per-Monitor V2 DPI awareness, GetWindowRect, UIA bounds, and PrintWindow pixels
        // are all in the same physical pixel coordinate space (1.0 pixel per coordinate unit).
        let encoded = process_screenshot(
            img,
            window.bounds,
            1.0,
            req.crop,
            req.max_dimension,
            req.format.as_deref(),
            req.som,
            &req.som_nodes,
        )?;
        Ok(ScreenshotOutput {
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
        })
    }

    pub fn act(&self, req: &ActRequest) -> HelperResult<Value> {
        if is_session_locked() {
            return Err(HelperError::session_locked());
        }
        let window = self.resolve_window(req.window_id, req.pid)?;
        if window.elevated {
            return Err(HelperError::new(
                "uipi_elevated_target",
                format!(
                    "Target window '{}' (pid {}) is running elevated (Administrator); Windows UIPI blocks input from per-user Sikemux.",
                    window.title, window.pid
                ),
            ));
        }

        let agent_id = req.agent_id.as_deref();
        let started_tok = self.abort.snapshot(agent_id, req.escape_gen);
        let held = HeldInputs::new(release_held_input);
        let hwnd = HWND(window.window_id as usize as *mut std::ffi::c_void);

        self.abort.check(agent_id, started_tok)?;

        // Tier 1: Background-safe UIA pattern execution.
        match req.kind.as_str() {
            "invoke" => {
                let path = req
                    .node_path
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("invoke requires a resolved element"))?;
                uia_invoke(hwnd, path, req)?;
                return Ok(json!({ "ok": true, "delivery": "background", "route": "uia_pattern" }));
            }
            "set_value" => {
                let path = req
                    .node_path
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("set_value requires a resolved element"))?;
                let text = req
                    .text
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("set_value requires text"))?;
                uia_set_value(hwnd, path, text, req)?;
                return Ok(json!({ "ok": true, "delivery": "background", "route": "uia_value" }));
            }
            "click"
                if matches!(req.delivery, Delivery::Background | Delivery::Auto)
                    && req.node_path.is_some() =>
            {
                let path = req.node_path.as_deref().unwrap_or(&[]);
                match uia_invoke(hwnd, path, req) {
                    Ok(()) => {
                        return Ok(
                            json!({ "ok": true, "delivery": "background", "route": "uia_pattern" }),
                        );
                    }
                    Err(err) if err.code == "stale_element" => return Err(err),
                    Err(_) => {}
                }
            }
            "fill" if req.node_path.is_some() => {
                let path = req.node_path.as_deref().unwrap_or(&[]);
                if let Some(text) = req.text.as_deref() {
                    match uia_set_value(hwnd, path, text, req) {
                        Ok(()) => {
                            return Ok(
                                json!({ "ok": true, "delivery": "background", "route": "uia_value" }),
                            );
                        }
                        Err(err) if err.code == "stale_element" => return Err(err),
                        Err(_) => {}
                    }
                }
            }
            "window_frame" => {
                let frame = req
                    .frame
                    .ok_or_else(|| HelperError::invalid("window_frame requires frame"))?;
                // SAFETY: repositioning valid non-elevated HWND.
                unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        frame.x.round() as i32,
                        frame.y.round() as i32,
                        frame.w.round() as i32,
                        frame.h.round() as i32,
                        SWP_NOZORDER,
                    )
                }
                .map_err(|e| {
                    HelperError::new("win32_error", format!("SetWindowPos failed: {e}"))
                })?;
                return Ok(json!({ "ok": true, "delivery": "background", "route": "win32_pos" }));
            }
            "activate" => {
                if req.delivery == Delivery::Background {
                    return Err(HelperError::background_unavailable(
                        "activate brings the window to the foreground; pass delivery: \"foreground\" explicitly.",
                    ));
                }
                // SAFETY: SetForegroundWindow on valid HWND.
                let _ = unsafe { SetForegroundWindow(hwnd) };
                std::thread::sleep(Duration::from_millis(40));
                // SAFETY: GetForegroundWindow has no preconditions and verifies activation succeeded.
                if unsafe { GetForegroundWindow() } != hwnd {
                    return Err(HelperError::new(
                        "activate_failed",
                        "Windows denied foreground activation for target window.",
                    ));
                }
                return Ok(
                    json!({ "ok": true, "delivery": "foreground", "route": "win32_foreground" }),
                );
            }
            _ => {}
        }

        // Tier 2: Background PostMessageW for classic Win32 click/scroll/type.
        if req.delivery == Delivery::Background {
            match req.kind.as_str() {
                "click" | "right_click" => {
                    if let Some(path) = req.node_path.as_deref() {
                        verify_uia_path(hwnd, path, req)?;
                    }
                    let (x, y) = resolve_point(req)?;
                    let mut pt = POINT {
                        x: x.round() as i32,
                        y: y.round() as i32,
                    };
                    // SAFETY: converting screen coordinates to client coordinates for PostMessageW.
                    let converted = unsafe { ScreenToClient(hwnd, &mut pt).as_bool() };
                    let (cx, cy) = if converted {
                        (pt.x.max(0) as u32, pt.y.max(0) as u32)
                    } else {
                        (
                            ((x - window.bounds.x).round() as i32).max(0) as u32,
                            ((y - window.bounds.y).round() as i32).max(0) as u32,
                        )
                    };
                    let lparam = LPARAM(((cy << 16) | (cx & 0xFFFF)) as isize);
                    let (down, up) = if req.kind == "right_click" {
                        (WM_RBUTTONDOWN, WM_RBUTTONUP)
                    } else {
                        (WM_LBUTTONDOWN, WM_LBUTTONUP)
                    };
                    // SAFETY: posting classic Win32 mouse messages to valid non-elevated HWND.
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), down, WPARAM(1), lparam);
                        let _ = PostMessageW(Some(hwnd), up, WPARAM(0), lparam);
                    }
                    return Ok(
                        json!({ "ok": true, "delivery": "background", "route": "post_message" }),
                    );
                }
                "type" | "fill" => {
                    let text = req
                        .text
                        .as_deref()
                        .ok_or_else(|| HelperError::invalid("type/fill requires text"))?;
                    for unit in text.encode_utf16() {
                        self.abort.check(agent_id, started_tok)?;
                        // SAFETY: posting WM_CHAR UTF-16 code unit to valid non-elevated HWND.
                        let _ = unsafe {
                            PostMessageW(Some(hwnd), WM_CHAR, WPARAM(usize::from(unit)), LPARAM(0))
                        };
                    }
                    return Ok(
                        json!({ "ok": true, "delivery": "background", "route": "post_message_char" }),
                    );
                }
                "scroll" => {
                    let dy = req.delta_y.unwrap_or(-120.0).round() as i16;
                    let wparam = WPARAM((dy as u16 as usize) << 16);
                    let (sx, sy) = resolve_point(req).unwrap_or_else(|_| window.bounds.center());
                    let packed = (((sy.round() as i16 as u16 as u32) << 16)
                        | (sx.round() as i16 as u16 as u32))
                        as isize;
                    // SAFETY: posting WM_MOUSEWHEEL with target screen coordinates in lparam.
                    let _ =
                        unsafe { PostMessageW(Some(hwnd), WM_MOUSEWHEEL, wparam, LPARAM(packed)) };
                    return Ok(
                        json!({ "ok": true, "delivery": "background", "route": "post_message_wheel" }),
                    );
                }
                _ => {
                    return Err(HelperError::background_unavailable(
                        "Windows SendInput requires foreground activation; use UIA invoke/set_value or pass delivery: \"foreground\" explicitly.",
                    ));
                }
            }
        }

        // Tier 3: Explicitly requested foreground SendInput.
        // SAFETY: explicitly requested foreground activation.
        let _ = unsafe { SetForegroundWindow(hwnd) };
        std::thread::sleep(Duration::from_millis(40));
        self.abort.check(agent_id, started_tok)?;

        let probe = Win32PreflightProbe;
        match req.kind.as_str() {
            "click" | "double_click" | "right_click" => {
                if let Some(path) = req.node_path.as_deref() {
                    verify_uia_path(hwnd, path, req)?;
                }
                let (x, y) = resolve_point(req)?;
                let report = evaluate_pointer_preflight(
                    &probe,
                    &PointerPreflightInput {
                        window: &window,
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
                let clicks = if req.kind == "double_click" { 2 } else { 1 };
                let right = req.kind == "right_click";
                send_input_click(
                    x,
                    y,
                    right,
                    clicks,
                    &held,
                    &self.abort,
                    agent_id,
                    started_tok,
                )?;
                Ok(json!({
                    "ok": true,
                    "delivery": "foreground",
                    "route": "send_input",
                    "preflight": report.summary_json(),
                }))
            }
            "move" => {
                let (x, y) = resolve_point(req)?;
                let report = evaluate_pointer_preflight(
                    &probe,
                    &PointerPreflightInput {
                        window: &window,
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
                let (ax, ay) = abs_mouse_coords(x, y);
                let mv = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: ax,
                            dy: ay,
                            dwFlags: MOUSEEVENTF_MOVE
                                | MOUSEEVENTF_ABSOLUTE
                                | MOUSEEVENTF_VIRTUALDESK,
                            ..Default::default()
                        },
                    },
                };
                // SAFETY: sending a well-formed absolute mouse move INPUT struct.
                unsafe { SendInput(&[mv], std::mem::size_of::<INPUT>() as i32) };
                Ok(json!({
                    "ok": true,
                    "delivery": "foreground",
                    "route": "send_input",
                    "point": { "x": x, "y": y },
                    "preflight": report.summary_json(),
                }))
            }
            "type" | "fill" => {
                let report = evaluate_focus_preflight(
                    &probe,
                    &FocusPreflightInput {
                        window: &window,
                        delivery: req.delivery,
                        action_kind: &req.kind,
                    },
                );
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                let text = req
                    .text
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("type/fill requires text"))?;
                for unit in text.encode_utf16() {
                    self.abort.check(agent_id, started_tok)?;
                    send_unicode_unit(unit);
                }
                Ok(json!({
                    "ok": true,
                    "delivery": "foreground",
                    "route": "send_input_unicode",
                    "preflight": report.summary_json(),
                }))
            }
            "key" => {
                let report = evaluate_focus_preflight(
                    &probe,
                    &FocusPreflightInput {
                        window: &window,
                        delivery: req.delivery,
                        action_kind: "key",
                    },
                );
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                let key = req
                    .key
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("key action requires key"))?;
                send_input_key_combo(key, &req.modifiers, &held)?;
                Ok(json!({
                    "ok": true,
                    "delivery": "foreground",
                    "route": "send_input_key",
                    "preflight": report.summary_json(),
                }))
            }
            "scroll" => {
                let (x, y) = resolve_point(req).unwrap_or_else(|_| window.bounds.center());
                let report = evaluate_pointer_preflight(
                    &probe,
                    &PointerPreflightInput {
                        window: &window,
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
                let (ax, ay) = abs_mouse_coords(x, y);
                let dy = req.delta_y.unwrap_or(-120.0).round() as i32;
                let mv = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: ax,
                            dy: ay,
                            dwFlags: MOUSEEVENTF_MOVE
                                | MOUSEEVENTF_ABSOLUTE
                                | MOUSEEVENTF_VIRTUALDESK,
                            ..Default::default()
                        },
                    },
                };
                let wheel = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            mouseData: dy as u32,
                            dwFlags: MOUSEEVENTF_WHEEL,
                            ..Default::default()
                        },
                    },
                };
                // SAFETY: sending two well-formed INPUT structs (move + wheel) to SendInput.
                unsafe { SendInput(&[mv, wheel], std::mem::size_of::<INPUT>() as i32) };
                Ok(json!({
                    "ok": true,
                    "delivery": "foreground",
                    "route": "send_input_wheel",
                    "preflight": report.summary_json(),
                }))
            }
            other => Err(HelperError::unsupported(format!(
                "unsupported Windows foreground action '{other}'"
            ))),
        }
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
            "route": "windows_settle"
        }))
    }

    pub fn isolated(&self, _req: &IsolatedRequest) -> HelperResult<Value> {
        Err(HelperError::unsupported(
            "Isolated nested desktops are Linux-only; Windows uses UIA patterns and PrintWindow background capture.",
        ))
    }

    fn resolve_window(&self, window_id: Option<u64>, pid: Option<u32>) -> HelperResult<WindowInfo> {
        let windows = self.list_windows(pid, None)?;
        if let Some(wid) = window_id {
            return windows
                .into_iter()
                .find(|w| w.window_id == wid)
                .ok_or_else(|| HelperError::not_found(format!("window {wid} not found")));
        }
        windows
            .into_iter()
            .next()
            .ok_or_else(|| HelperError::not_found("no matching visible window found"))
    }
}

struct ComGuard;

impl ComGuard {
    fn init() -> HelperResult<Self> {
        // SAFETY: initializing COM STA for the current worker thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_err() {
            return Err(HelperError::new(
                "com_error",
                format!("CoInitializeEx failed: {hr:?}"),
            ));
        }
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: balanced CoUninitialize matching ComGuard::init on the same thread.
        unsafe { CoUninitialize() };
    }
}

fn is_session_locked() -> bool {
    // SAFETY: probing input desktop accessibility; fails when workstation is locked or on UAC desktop.
    let desktop = unsafe {
        OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(0x0100),
        )
    };
    match desktop {
        Ok(handle) => {
            // SAFETY: closing opened desktop handle.
            let _ = unsafe { CloseDesktop(handle) };
            false
        }
        Err(_) => true,
    }
}

fn is_process_elevated(pid: u32) -> bool {
    // SAFETY: opening process with limited query rights to inspect elevation token.
    let Ok(proc_handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return true;
    };
    let mut token = HANDLE::default();
    // SAFETY: querying process token with TOKEN_QUERY.
    let opened = unsafe { OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token) }.is_ok();
    // Fail closed: treat as elevated unless TokenElevation explicitly reports 0.
    let mut elevated = true;
    if opened {
        let mut info = TOKEN_ELEVATION::default();
        let mut out_len = 0u32;
        // SAFETY: reading TOKEN_ELEVATION struct of exact size from token.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenElevation,
                Some((&mut info as *mut TOKEN_ELEVATION).cast()),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut out_len,
            )
            .is_ok()
        };
        if ok {
            elevated = info.TokenIsElevated != 0;
        }
        // SAFETY: closing opened token handle.
        let _ = unsafe { CloseHandle(token) };
    }
    // SAFETY: closing opened process handle.
    let _ = unsafe { CloseHandle(proc_handle) };
    elevated
}

struct Win32PreflightProbe;

impl PreflightProbe for Win32PreflightProbe {
    fn live_window(&self, window_id: u64, _pid: u32) -> Option<LiveWindowState> {
        let hwnd = HWND(window_id as usize as *mut std::ffi::c_void);
        let mut rect = RECT::default();
        // SAFETY: querying live window bounds for HWND.
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
            return None;
        }
        // SAFETY: querying visibility and minimized state for HWND.
        let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
        // SAFETY: IsIconic checks minimized state for HWND.
        let minimized = unsafe { IsIconic(hwnd).as_bool() };
        Some(LiveWindowState {
            exists: true,
            visible,
            minimized,
            on_current_space: true,
            app_hidden: false,
            bounds: Rect {
                x: f64::from(rect.left),
                y: f64::from(rect.top),
                w: f64::from(rect.right - rect.left),
                h: f64::from(rect.bottom - rect.top),
            },
        })
    }

    fn hit_test(&self, _window_id: u64, _pid: u32, _x: f64, _y: f64) -> HitTestResult {
        HitTestResult::Unavailable
    }

    fn occlusion_at(&self, window_id: u64, x: f64, y: f64) -> OcclusionResult {
        let target = HWND(window_id as usize as *mut std::ffi::c_void);
        let pt = POINT {
            x: x.round() as i32,
            y: y.round() as i32,
        };
        // SAFETY: hit-testing topmost window at screen point.
        let hit = unsafe { WindowFromPoint(pt) };
        if hit.is_invalid() {
            return OcclusionResult::TargetNotVisibleAtPoint;
        }
        // SAFETY: resolving top-level ancestor HWND of hit window.
        let root = unsafe { GetAncestor(hit, GA_ROOT) };
        let top = if root.is_invalid() { hit } else { root };
        if top == target {
            OcclusionResult::Clear
        } else {
            let title = read_window_title(top);
            OcclusionResult::Occluded {
                window_id: top.0 as usize as u64,
                owner: if title.is_empty() {
                    "another window".into()
                } else {
                    title
                },
                layer: 0,
                security_surface: false,
            }
        }
    }

    fn focus_owner(&self) -> FocusOwnerResult {
        // SAFETY: GetForegroundWindow has no preconditions.
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() {
            return FocusOwnerResult::Unavailable;
        }
        let mut pid = 0u32;
        // SAFETY: reading owner PID of foreground HWND.
        unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
        let app = process_image_path(pid).and_then(|p| {
            std::path::Path::new(&p)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        });
        FocusOwnerResult::Owner {
            pid,
            app,
            window_id: Some(fg.0 as usize as u64),
        }
    }
}

fn read_window_title(hwnd: HWND) -> String {
    // SAFETY: querying title length for valid HWND.
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    // SAFETY: reading UTF-16 title into buffer of exact capacity.
    let read = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(buf.get(..read as usize).unwrap_or(&[]))
}

fn process_image_path(pid: u32) -> Option<String> {
    // SAFETY: opening process with limited query rights.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: QueryFullProcessImageNameW writes at most `len` UTF-16 code units.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
    };
    // SAFETY: closing opened process handle.
    let _ = unsafe { CloseHandle(handle) };
    ok.then(|| String::from_utf16_lossy(buf.get(..len as usize).unwrap_or(&[])))
}

struct UiaCollector {
    walker: windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
    nodes: Vec<AxNode>,
    next_id: u32,
    max_nodes: usize,
    max_depth: usize,
    deadline: Instant,
    text_bytes: usize,
    truncated: bool,
    truncation_reason: Option<String>,
}

impl UiaCollector {
    fn walk(
        &mut self,
        el: &IUIAutomationElement,
        parent: Option<u32>,
        depth: usize,
        path: Vec<usize>,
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
                .get_or_insert_with(|| "reached UIA traversal deadline".into());
            return;
        }
        if self.text_bytes >= MAX_TEXT_BYTES {
            self.truncated = true;
            self.truncation_reason
                .get_or_insert_with(|| format!("reached text cap ({MAX_TEXT_BYTES} bytes)"));
            return;
        }

        // SAFETY: reading standard UIA properties from a live IUIAutomationElement.
        let name = unsafe { el.CurrentName() }
            .ok()
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
            .map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS));
        // SAFETY: reading CurrentControlType.
        let control_type = unsafe { el.CurrentControlType() }.unwrap_or(UIA_WindowControlTypeId);
        let role = normalize_uia_role(control_type);
        // SAFETY: reading CurrentIsEnabled.
        let enabled = unsafe { el.CurrentIsEnabled() }.is_ok_and(|b| b.as_bool());
        // SAFETY: reading CurrentHasKeyboardFocus.
        let focused = unsafe { el.CurrentHasKeyboardFocus() }.is_ok_and(|b| b.as_bool());
        // SAFETY: reading CurrentBoundingRectangle.
        let bounds = unsafe { el.CurrentBoundingRectangle() }.ok().and_then(|r| {
            let w = f64::from(r.right - r.left);
            let h = f64::from(r.bottom - r.top);
            (w > 0.0 && h > 0.0).then_some(Rect {
                x: f64::from(r.left),
                y: f64::from(r.top),
                w,
                h,
            })
        });
        // SAFETY: querying ValuePattern if supported.
        let value = unsafe { el.GetCurrentPattern(UIA_ValuePatternId) }
            .ok()
            .and_then(|p| p.cast::<IUIAutomationValuePattern>().ok())
            .and_then(|vp| {
                // SAFETY: reading CurrentValue from a valid IUIAutomationValuePattern.
                unsafe { vp.CurrentValue() }.ok()
            })
            .map(|s| truncate_text(s.to_string().trim(), MAX_LABEL_CHARS))
            .filter(|s| !s.is_empty());

        let mut actions = Vec::new();
        // SAFETY: probing Invoke/Toggle patterns.
        if unsafe { el.GetCurrentPattern(UIA_InvokePatternId) }.is_ok() {
            actions.push("Invoke".into());
        }
        // SAFETY: probing Toggle pattern.
        if unsafe { el.GetCurrentPattern(UIA_TogglePatternId) }.is_ok() {
            actions.push("Toggle".into());
        }

        self.text_bytes += role.len()
            + name.as_ref().map_or(0, String::len)
            + value.as_ref().map_or(0, String::len);

        let id = self.next_id;
        self.next_id += 1;

        self.nodes.push(AxNode {
            id,
            parent,
            depth: depth as u16,
            role,
            subrole: None,
            name,
            value,
            description: None,
            enabled,
            focused,
            bounds,
            actions,
            path: path.clone(),
            unreadable: false,
        });

        // SAFETY: walking children via ControlViewWalker.
        let mut child = unsafe { self.walker.GetFirstChildElement(el) }.ok();
        let mut idx = 0usize;
        while let Some(cur) = child {
            if self.truncated {
                break;
            }
            let mut next_path = path.clone();
            next_path.push(idx);
            self.walk(&cur, Some(id), depth + 1, next_path);
            idx += 1;
            // SAFETY: advancing to next sibling element.
            child = unsafe { self.walker.GetNextSiblingElement(&cur) }.ok();
        }
    }
}

#[allow(non_upper_case_globals)]
fn normalize_uia_role(id: windows::Win32::UI::Accessibility::UIA_CONTROLTYPE_ID) -> String {
    match id {
        UIA_ButtonControlTypeId => "button",
        UIA_EditControlTypeId => "textfield",
        UIA_TextControlTypeId => "text",
        UIA_CheckBoxControlTypeId => "checkbox",
        UIA_RadioButtonControlTypeId => "radio",
        UIA_HyperlinkControlTypeId => "link",
        UIA_MenuItemControlTypeId => "menuitem",
        UIA_ComboBoxControlTypeId => "combobox",
        UIA_SliderControlTypeId => "slider",
        UIA_TabItemControlTypeId => "tab",
        UIA_WindowControlTypeId => "window",
        _ => "group",
    }
    .into()
}

fn resolve_uia_element(
    hwnd: HWND,
    path: &[usize],
    _com: &ComGuard,
) -> HelperResult<IUIAutomationElement> {
    // SAFETY: creating CUIAutomation COM instance while caller holds ComGuard.
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| HelperError::new("uia_error", format!("CUIAutomation failed: {e}")))?;
    // SAFETY: ElementFromHandle for valid HWND.
    let mut cur = unsafe { automation.ElementFromHandle(hwnd) }
        .map_err(|e| HelperError::not_found(format!("UIA ElementFromHandle failed: {e}")))?;
    // SAFETY: getting ControlViewWalker.
    let walker = unsafe { automation.ControlViewWalker() }
        .map_err(|e| HelperError::new("uia_error", format!("ControlViewWalker failed: {e}")))?;
    for &target_idx in path {
        // SAFETY: getting first child element.
        let mut child = unsafe { walker.GetFirstChildElement(&cur) }.ok();
        let mut found = None;
        for i in 0..=target_idx {
            let Some(c) = child else { break };
            if i == target_idx {
                found = Some(c);
                break;
            }
            // SAFETY: getting next sibling element.
            child = unsafe { walker.GetNextSiblingElement(&c) }.ok();
        }
        cur = found.ok_or_else(|| {
            HelperError::stale_element("element token is stale; re-read desktop state")
        })?;
    }
    Ok(cur)
}

fn verify_uia_identity(el: &IUIAutomationElement, req: &ActRequest) -> HelperResult<()> {
    if let Some(expected_role) = req.expected_role.as_deref() {
        // SAFETY: reading live CurrentControlType while COM apartment is active.
        let control_type = unsafe { el.CurrentControlType() }.unwrap_or(UIA_WindowControlTypeId);
        let live_role = normalize_uia_role(control_type);
        if !live_role.eq_ignore_ascii_case(expected_role) {
            return Err(HelperError::stale_element(format!(
                "element changed role from '{expected_role}' to '{live_role}'; re-read desktop state"
            )));
        }
    }
    if let Some(expected_name) = req.expected_name.as_deref().filter(|s| !s.is_empty()) {
        // SAFETY: reading live CurrentName while COM apartment is active.
        let live_name = unsafe { el.CurrentName() }
            .ok()
            .map(|s| truncate_text(s.to_string().trim(), MAX_LABEL_CHARS))
            .unwrap_or_default();
        if live_name != expected_name {
            return Err(HelperError::stale_element(format!(
                "element changed name from '{expected_name}' to '{live_name}'; re-read desktop state"
            )));
        }
    }
    Ok(())
}

fn verify_uia_path(hwnd: HWND, path: &[usize], req: &ActRequest) -> HelperResult<()> {
    // Declared before COM interfaces so COM objects drop before CoUninitialize.
    let com = ComGuard::init()?;
    let el = resolve_uia_element(hwnd, path, &com)?;
    verify_uia_identity(&el, req)
}

fn uia_invoke(hwnd: HWND, path: &[usize], req: &ActRequest) -> HelperResult<()> {
    // Declared before COM interfaces so COM objects drop before CoUninitialize.
    let com = ComGuard::init()?;
    let el = resolve_uia_element(hwnd, path, &com)?;
    verify_uia_identity(&el, req)?;
    // SAFETY: invoking InvokePattern if present.
    if let Ok(pat) = unsafe { el.GetCurrentPattern(UIA_InvokePatternId) } {
        if let Ok(invoke) = pat.cast::<IUIAutomationInvokePattern>() {
            // SAFETY: invoking standard UIA button/control.
            if unsafe { invoke.Invoke() }.is_ok() {
                return Ok(());
            }
        }
    }
    // SAFETY: falling back to TogglePattern if present.
    if let Ok(pat) = unsafe { el.GetCurrentPattern(UIA_TogglePatternId) } {
        if let Ok(toggle) = pat.cast::<IUIAutomationTogglePattern>() {
            // SAFETY: toggling checkbox/switch.
            if unsafe { toggle.Toggle() }.is_ok() {
                return Ok(());
            }
        }
    }
    Err(HelperError::background_unavailable(
        "Element does not support UIA InvokePattern or TogglePattern.",
    ))
}

fn uia_set_value(hwnd: HWND, path: &[usize], text: &str, req: &ActRequest) -> HelperResult<()> {
    // Declared before COM interfaces so COM objects drop before CoUninitialize.
    let com = ComGuard::init()?;
    let el = resolve_uia_element(hwnd, path, &com)?;
    verify_uia_identity(&el, req)?;
    // SAFETY: querying ValuePattern.
    let pat = unsafe { el.GetCurrentPattern(UIA_ValuePatternId) }.map_err(|_| {
        HelperError::background_unavailable("Element does not support UIA ValuePattern.")
    })?;
    let vp = pat.cast::<IUIAutomationValuePattern>().map_err(|_| {
        HelperError::background_unavailable("Element does not support UIA ValuePattern.")
    })?;
    // SAFETY: setting BSTR value via ValuePattern::SetValue.
    unsafe { vp.SetValue(&BSTR::from(text)) }.map_err(|e| {
        HelperError::background_unavailable(format!("UIA ValuePattern::SetValue failed: {e}"))
    })
}

struct GdiCapture {
    hwnd: HWND,
    hdc_window: HDC,
    hdc_mem: HDC,
    hbm: HBITMAP,
    old: HGDIOBJ,
}

impl Drop for GdiCapture {
    fn drop(&mut self) {
        // SAFETY: releasing only valid GDI objects in reverse creation order.
        unsafe {
            if !self.hdc_mem.is_invalid() && !self.old.is_invalid() {
                let _ = SelectObject(self.hdc_mem, self.old);
            }
            if !self.hbm.is_invalid() {
                let _ = DeleteObject(self.hbm.into());
            }
            if !self.hdc_mem.is_invalid() {
                let _ = DeleteDC(self.hdc_mem);
            }
            if !self.hdc_window.is_invalid() {
                ReleaseDC(Some(self.hwnd), self.hdc_window);
            }
        }
    }
}

fn capture_hwnd(hwnd: HWND, bounds: Rect) -> HelperResult<DynamicImage> {
    let width = bounds.w.round().max(1.0) as i32;
    let height = bounds.h.round().max(1.0) as i32;
    // SAFETY: GDI DC and compatible bitmap creation guarded by RAII GdiCapture.
    unsafe {
        let hdc_window = GetWindowDC(Some(hwnd));
        if hdc_window.is_invalid() {
            return Err(HelperError::new("capture_failed", "GetWindowDC failed"));
        }
        let mut gdi = GdiCapture {
            hwnd,
            hdc_window,
            hdc_mem: HDC::default(),
            hbm: HBITMAP::default(),
            old: HGDIOBJ::default(),
        };
        let hdc_mem = CreateCompatibleDC(Some(hdc_window));
        if hdc_mem.is_invalid() {
            return Err(HelperError::new(
                "capture_failed",
                "CreateCompatibleDC failed",
            ));
        }
        gdi.hdc_mem = hdc_mem;

        let hbm = CreateCompatibleBitmap(hdc_window, width, height);
        if hbm.is_invalid() {
            return Err(HelperError::new(
                "capture_failed",
                "CreateCompatibleBitmap failed",
            ));
        }
        gdi.hbm = hbm;
        gdi.old = SelectObject(hdc_mem, hbm.into());

        let ok = PrintWindow(hwnd, hdc_mem, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool()
            || BitBlt(
                hdc_mem,
                0,
                0,
                width,
                height,
                Some(hdc_window),
                0,
                0,
                SRCCOPY,
            )
            .is_ok();

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
        let lines = if ok {
            GetDIBits(
                hdc_mem,
                hbm,
                0,
                height as u32,
                Some(bgra.as_mut_ptr().cast()),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };
        drop(gdi);

        if lines == 0 {
            return Err(HelperError::new(
                "capture_failed",
                "PrintWindow/BitBlt returned no image data",
            ));
        }

        let mut rgba = Vec::with_capacity(bgra.len());
        for &[b, g, r, _] in bgra.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        let buf = RgbaImage::from_raw(width as u32, height as u32, rgba)
            .ok_or_else(|| HelperError::new("capture_failed", "GDI buffer size mismatch"))?;
        Ok(DynamicImage::ImageRgba8(buf))
    }
}

fn resolve_point(req: &ActRequest) -> HelperResult<(f64, f64)> {
    if let (Some(x), Some(y)) = (req.x, req.y) {
        return Ok((x, y));
    }
    if let Some(bounds) = req.node_bounds {
        if bounds.is_valid() {
            return Ok(bounds.center());
        }
    }
    Err(HelperError::invalid(
        "action requires coordinates (x, y) or a target element with bounds",
    ))
}

fn abs_mouse_coords(x: f64, y: f64) -> (i32, i32) {
    // SAFETY: GetSystemMetrics over the full virtual desktop has no preconditions.
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    // SAFETY: GetSystemMetrics has no preconditions.
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    // SAFETY: GetSystemMetrics has no preconditions.
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
    // SAFETY: GetSystemMetrics has no preconditions.
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);
    let nx = (x - f64::from(vx)).clamp(0.0, f64::from(vw - 1));
    let ny = (y - f64::from(vy)).clamp(0.0, f64::from(vh - 1));
    let ax = ((nx * 65535.0) / f64::from(vw - 1).max(1.0)).round() as i32;
    let ay = ((ny * 65535.0) / f64::from(vh - 1).max(1.0)).round() as i32;
    (ax, ay)
}

#[allow(clippy::too_many_arguments)]
fn send_input_click(
    x: f64,
    y: f64,
    right: bool,
    clicks: usize,
    held: &HeldInputs,
    abort: &AbortSignal,
    agent_id: Option<&str>,
    started_tok: AbortToken,
) -> HelperResult<()> {
    let (ax, ay) = abs_mouse_coords(x, y);
    let (down_flag, up_flag, button) = if right {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 1u8)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0u8)
    };
    let abs = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    let item = HeldInput::MouseButton {
        button,
        x: ax,
        y: ay,
    };
    for _ in 0..clicks {
        abort.check(agent_id, started_tok)?;
        let mv = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: ax,
                    dy: ay,
                    dwFlags: MOUSEEVENTF_MOVE | abs,
                    ..Default::default()
                },
            },
        };
        let down = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: ax,
                    dy: ay,
                    dwFlags: down_flag | abs,
                    ..Default::default()
                },
            },
        };
        let up = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: ax,
                    dy: ay,
                    dwFlags: up_flag | abs,
                    ..Default::default()
                },
            },
        };
        held.push(item);
        // SAFETY: sending well-formed mouse INPUT structs to SendInput.
        unsafe { SendInput(&[mv, down], std::mem::size_of::<INPUT>() as i32) };
        std::thread::sleep(Duration::from_millis(16));
        // SAFETY: releasing mouse button.
        unsafe { SendInput(&[up], std::mem::size_of::<INPUT>() as i32) };
        held.remove_last(item);
    }
    Ok(())
}

fn send_unicode_unit(unit: u16) {
    let down = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wScan: unit,
                dwFlags: KEYEVENTF_UNICODE,
                ..Default::default()
            },
        },
    };
    let up = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wScan: unit,
                dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                ..Default::default()
            },
        },
    };
    // SAFETY: sending unicode keyboard INPUT pair.
    unsafe { SendInput(&[down, up], std::mem::size_of::<INPUT>() as i32) };
}

fn send_input_key_combo(key: &str, modifiers: &[String], held: &HeldInputs) -> HelperResult<()> {
    let vk = windows_vk(key)
        .ok_or_else(|| HelperError::invalid(format!("unknown Windows key '{key}'")))?;
    let mut mods = Vec::new();
    for m in modifiers {
        match m.to_lowercase().as_str() {
            "ctrl" | "control" => mods.push(VK_CONTROL),
            "alt" | "option" => mods.push(VK_MENU),
            "shift" => mods.push(VK_SHIFT),
            "meta" | "win" | "super" => mods.push(VK_LWIN),
            _ => {}
        }
    }
    for &m in &mods {
        let item = HeldInput::Key {
            code: u32::from(m.0),
        };
        held.push(item);
        send_vk(m, false);
    }
    let key_item = HeldInput::Key {
        code: u32::from(vk.0),
    };
    held.push(key_item);
    send_vk(vk, false);
    std::thread::sleep(Duration::from_millis(16));
    send_vk(vk, true);
    held.remove_last(key_item);
    for &m in mods.iter().rev() {
        send_vk(m, true);
        held.remove_last(HeldInput::Key {
            code: u32::from(m.0),
        });
    }
    Ok(())
}

fn send_vk(vk: VIRTUAL_KEY, up: bool) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                ..Default::default()
            },
        },
    };
    // SAFETY: sending single keyboard INPUT struct.
    unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
}

fn release_held_input(input: HeldInput) {
    match input {
        HeldInput::MouseButton { button, x, y } => {
            let up_flag = if button == 1 {
                MOUSEEVENTF_RIGHTUP
            } else {
                MOUSEEVENTF_LEFTUP
            };
            let ev = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: x,
                        dy: y,
                        dwFlags: up_flag | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                        ..Default::default()
                    },
                },
            };
            // SAFETY: releasing held mouse button on cleanup.
            unsafe { SendInput(&[ev], std::mem::size_of::<INPUT>() as i32) };
        }
        HeldInput::Key { code } => {
            send_vk(VIRTUAL_KEY(code as u16), true);
        }
    }
}

fn windows_vk(key: &str) -> Option<VIRTUAL_KEY> {
    if key.len() == 1 {
        let ch = key.chars().next()?.to_ascii_uppercase();
        if ch.is_ascii_alphanumeric() {
            return Some(VIRTUAL_KEY(ch as u16));
        }
    }
    match key.to_lowercase().as_str() {
        "enter" | "return" => Some(VK_RETURN),
        "tab" => Some(VK_TAB),
        "space" => Some(VK_SPACE),
        "backspace" => Some(VK_BACK),
        "delete" => Some(VK_DELETE),
        "escape" | "esc" => Some(VK_ESCAPE),
        "left" | "arrowleft" => Some(VK_LEFT),
        "right" | "arrowright" => Some(VK_RIGHT),
        "up" | "arrowup" => Some(VK_UP),
        "down" | "arrowdown" => Some(VK_DOWN),
        "home" => Some(VK_HOME),
        "end" => Some(VK_END),
        "pageup" => Some(VK_PRIOR),
        "pagedown" => Some(VK_NEXT),
        _ => None,
    }
}
