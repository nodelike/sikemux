//! Native 7-point live visual preflight + `FOCUS_OWNER` verification for `sikemux-desktop-helper`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::protocol::{Delivery, Rect, WindowInfo};

pub const DEFAULT_BOUNDS_TOLERANCE_PX: f64 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PreflightCheck {
    #[serde(rename = "ROOT_EXISTS")]
    RootExists,
    #[serde(rename = "VISIBLE")]
    Visible,
    #[serde(rename = "NOT_MINIMIZED")]
    NotMinimized,
    #[serde(rename = "BOUNDS_TOLERANCE")]
    BoundsTolerance,
    #[serde(rename = "INSIDE_ROOT")]
    InsideRoot,
    #[serde(rename = "HIT_TEST")]
    HitTest,
    #[serde(rename = "NOT_OCCLUDED")]
    NotOccluded,
    #[serde(rename = "FOCUS_OWNER")]
    FocusOwner,
}

impl PreflightCheck {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RootExists => "ROOT_EXISTS",
            Self::Visible => "VISIBLE",
            Self::NotMinimized => "NOT_MINIMIZED",
            Self::BoundsTolerance => "BOUNDS_TOLERANCE",
            Self::InsideRoot => "INSIDE_ROOT",
            Self::HitTest => "HIT_TEST",
            Self::NotOccluded => "NOT_OCCLUDED",
            Self::FocusOwner => "FOCUS_OWNER",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreflightStatus {
    Pass,
    Fail,
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreflightMode {
    Pointer,
    Focus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightCheckResult {
    pub check: PreflightCheck,
    pub status: PreflightStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl PreflightCheckResult {
    pub fn pass(check: PreflightCheck) -> Self {
        Self {
            check,
            status: PreflightStatus::Pass,
            reason: None,
            hint: None,
            details: None,
        }
    }

    pub fn skipped(check: PreflightCheck, reason: impl Into<String>) -> Self {
        Self {
            check,
            status: PreflightStatus::Skipped,
            reason: Some(reason.into()),
            hint: None,
            details: None,
        }
    }

    pub fn fail(
        check: PreflightCheck,
        reason: impl Into<String>,
        hint: impl Into<String>,
        details: Option<Value>,
    ) -> Self {
        Self {
            check,
            status: PreflightStatus::Fail,
            reason: Some(reason.into()),
            hint: Some(hint.into()),
            details,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightReport {
    pub ok: bool,
    pub mode: PreflightMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_check: Option<PreflightCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub checks: Vec<PreflightCheckResult>,
}

impl PreflightReport {
    pub fn from_checks(mode: PreflightMode, checks: Vec<PreflightCheckResult>) -> Self {
        let first_fail = checks.iter().find(|c| c.status == PreflightStatus::Fail);
        match first_fail {
            Some(fail) => Self {
                ok: false,
                mode,
                failed_check: Some(fail.check),
                reason: fail.reason.clone(),
                hint: fail.hint.clone(),
                checks,
            },
            None => Self {
                ok: true,
                mode,
                failed_check: None,
                reason: None,
                hint: None,
                checks,
            },
        }
    }

    #[allow(dead_code)]
    pub fn summary_json(&self) -> Value {
        let checks: Vec<Value> = self
            .checks
            .iter()
            .map(|c| {
                json!({
                    "check": c.check.as_str(),
                    "status": c.status,
                })
            })
            .collect();
        json!({
            "ok": self.ok,
            "mode": self.mode,
            "checks": checks,
        })
    }
}

#[derive(Clone, Debug)]
pub struct LiveWindowState {
    pub exists: bool,
    pub visible: bool,
    pub minimized: bool,
    pub on_current_space: bool,
    pub app_hidden: bool,
    pub bounds: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum HitTestResult {
    Matched {
        pid: u32,
        role: Option<String>,
    },
    WrongOwner {
        pid: u32,
        app: Option<String>,
        role: Option<String>,
    },
    NoElement,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum OcclusionResult {
    Clear,
    Occluded {
        window_id: u64,
        owner: String,
        layer: i64,
        security_surface: bool,
    },
    TargetNotVisibleAtPoint,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum FocusOwnerResult {
    Owner {
        pid: u32,
        app: Option<String>,
        window_id: Option<u64>,
    },
    Unavailable,
}

pub trait PreflightProbe {
    fn live_window(&self, window_id: u64, pid: u32) -> Option<LiveWindowState>;
    fn hit_test(&self, window_id: u64, pid: u32, x: f64, y: f64) -> HitTestResult;
    fn occlusion_at(&self, window_id: u64, x: f64, y: f64) -> OcclusionResult;
    fn focus_owner(&self) -> FocusOwnerResult;
}

#[derive(Clone, Debug)]
pub struct PointerPreflightInput<'a> {
    pub window: &'a WindowInfo,
    pub delivery: Delivery,
    pub points: Vec<(f64, f64)>,
    pub expected_window_bounds: Option<Rect>,
    pub expected_element_bounds: Option<Rect>,
    pub live_element_bounds: Option<Rect>,
    pub bounds_tolerance_px: f64,
}

#[derive(Clone, Debug)]
pub struct FocusPreflightInput<'a> {
    pub window: &'a WindowInfo,
    pub delivery: Delivery,
    pub action_kind: &'a str,
}

pub fn rect_within_tolerance(expected: Rect, actual: Rect, tolerance_px: f64) -> bool {
    let tol = tolerance_px.max(0.0);
    (actual.x - expected.x).abs() <= tol
        && (actual.y - expected.y).abs() <= tol
        && (actual.w - expected.w).abs() <= tol
        && (actual.h - expected.h).abs() <= tol
}

pub fn point_inside_rect(bounds: Rect, x: f64, y: f64) -> bool {
    bounds.w > 0.0
        && bounds.h > 0.0
        && x >= bounds.x
        && x <= bounds.x + bounds.w
        && y >= bounds.y
        && y <= bounds.y + bounds.h
}

/// Evaluates all 7 live visual preflight checks for a pointer action:
/// `ROOT_EXISTS`, `VISIBLE`, `NOT_MINIMIZED`, `BOUNDS_TOLERANCE`,
/// `INSIDE_ROOT`, `HIT_TEST`, and `NOT_OCCLUDED`.
pub fn evaluate_pointer_preflight(
    probe: &dyn PreflightProbe,
    input: &PointerPreflightInput<'_>,
) -> PreflightReport {
    let mut checks = Vec::with_capacity(7);

    // 1. ROOT_EXISTS
    let Some(live) = probe
        .live_window(input.window.window_id, input.window.pid)
        .filter(|w| w.exists)
    else {
        checks.push(PreflightCheckResult::fail(
            PreflightCheck::RootExists,
            format!(
                "Target window {} ('{}', pid {}) no longer exists.",
                input.window.window_id, input.window.app, input.window.pid
            ),
            "Re-query desktop.windows() and desktop.state before retrying.",
            Some(json!({
                "windowId": input.window.window_id,
                "pid": input.window.pid,
                "app": input.window.app,
            })),
        ));
        return PreflightReport::from_checks(PreflightMode::Pointer, checks);
    };
    checks.push(PreflightCheckResult::pass(PreflightCheck::RootExists));

    // 2. VISIBLE
    let valid_dims = live.bounds.w > 0.0 && live.bounds.h > 0.0;
    if !live.minimized
        && (!live.visible || !live.on_current_space || live.app_hidden || !valid_dims)
    {
        checks.push(PreflightCheckResult::fail(
            PreflightCheck::Visible,
            format!(
                "Target window {} ('{}') is not visible (visible={}, onCurrentSpace={}, appHidden={}, size={}x{}).",
                input.window.window_id,
                input.window.app,
                live.visible,
                live.on_current_space,
                live.app_hidden,
                live.bounds.w.round() as i64,
                live.bounds.h.round() as i64,
            ),
            "Unhide or switch to the target window's Space, or activate it with delivery: \"foreground\".",
            Some(json!({
                "windowId": input.window.window_id,
                "visible": live.visible,
                "onCurrentSpace": live.on_current_space,
                "appHidden": live.app_hidden,
                "bounds": live.bounds,
            })),
        ));
        return PreflightReport::from_checks(PreflightMode::Pointer, checks);
    }
    checks.push(PreflightCheckResult::pass(PreflightCheck::Visible));

    // 3. NOT_MINIMIZED
    if live.minimized {
        checks.push(PreflightCheckResult::fail(
            PreflightCheck::NotMinimized,
            format!(
                "Target window {} ('{}') is minimized.",
                input.window.window_id, input.window.app
            ),
            "Restore or activate the window before dispatching pointer input.",
            Some(json!({
                "windowId": input.window.window_id,
                "minimized": true,
            })),
        ));
        return PreflightReport::from_checks(PreflightMode::Pointer, checks);
    }
    checks.push(PreflightCheckResult::pass(PreflightCheck::NotMinimized));

    // 4. BOUNDS_TOLERANCE
    let tol = if input.bounds_tolerance_px.is_finite() && input.bounds_tolerance_px >= 0.0 {
        input.bounds_tolerance_px
    } else {
        DEFAULT_BOUNDS_TOLERANCE_PX
    };
    if let Some(expected) = input.expected_window_bounds {
        if !rect_within_tolerance(expected, live.bounds, tol) {
            checks.push(PreflightCheckResult::fail(
                PreflightCheck::BoundsTolerance,
                format!(
                    "Target window {} moved or resized beyond {tol:.1}px tolerance (expected ({:.0},{:.0},{}x{}), live ({:.0},{:.0},{}x{})).",
                    input.window.window_id,
                    expected.x,
                    expected.y,
                    expected.w.round() as i64,
                    expected.h.round() as i64,
                    live.bounds.x,
                    live.bounds.y,
                    live.bounds.w.round() as i64,
                    live.bounds.h.round() as i64,
                ),
                "Re-read desktop state to obtain fresh coordinates and stateId.",
                Some(json!({
                    "expected": expected,
                    "actual": live.bounds,
                    "tolerancePx": tol,
                })),
            ));
            return PreflightReport::from_checks(PreflightMode::Pointer, checks);
        }
    }
    if let (Some(exp_el), Some(live_el)) =
        (input.expected_element_bounds, input.live_element_bounds)
    {
        if !rect_within_tolerance(exp_el, live_el, tol) {
            checks.push(PreflightCheckResult::fail(
                PreflightCheck::BoundsTolerance,
                format!(
                    "Target element moved or resized beyond {tol:.1}px tolerance (expected ({:.0},{:.0},{}x{}), live ({:.0},{:.0},{}x{})).",
                    exp_el.x,
                    exp_el.y,
                    exp_el.w.round() as i64,
                    exp_el.h.round() as i64,
                    live_el.x,
                    live_el.y,
                    live_el.w.round() as i64,
                    live_el.h.round() as i64,
                ),
                "Re-read desktop state to obtain fresh element bounds and token.",
                Some(json!({
                    "expectedElement": exp_el,
                    "actualElement": live_el,
                    "tolerancePx": tol,
                })),
            ));
            return PreflightReport::from_checks(PreflightMode::Pointer, checks);
        }
    }
    checks.push(PreflightCheckResult::pass(PreflightCheck::BoundsTolerance));

    // 5. INSIDE_ROOT
    for &(x, y) in &input.points {
        if !point_inside_rect(live.bounds, x, y) {
            checks.push(PreflightCheckResult::fail(
                PreflightCheck::InsideRoot,
                format!(
                    "Pointer coordinate ({x:.0},{y:.0}) lies outside live window {} bounds ({:.0},{:.0},{}x{}).",
                    input.window.window_id,
                    live.bounds.x,
                    live.bounds.y,
                    live.bounds.w.round() as i64,
                    live.bounds.h.round() as i64,
                ),
                "Re-read desktop state and choose coordinates inside the target window.",
                Some(json!({
                    "point": { "x": x, "y": y },
                    "windowBounds": live.bounds,
                })),
            ));
            return PreflightReport::from_checks(PreflightMode::Pointer, checks);
        }
    }
    checks.push(PreflightCheckResult::pass(PreflightCheck::InsideRoot));

    // 6. NOT_OCCLUDED (evaluated BEFORE HIT_TEST so security/password occluders always fail
    // with `securitySurface: true`, and normal occluders under Auto can auto-heal to foreground;
    // security surfaces are always blocked even in background delivery).
    let mut occ_skipped = false;
    for &(x, y) in &input.points {
        match probe.occlusion_at(input.window.window_id, x, y) {
            OcclusionResult::Clear => {}
            OcclusionResult::Unavailable => {
                occ_skipped = true;
            }
            OcclusionResult::Occluded {
                window_id,
                owner,
                layer,
                security_surface,
            } => {
                if input.delivery == Delivery::Background && !security_surface {
                    continue;
                }
                let label = if owner.is_empty() {
                    "another app"
                } else {
                    owner.as_str()
                };
                let hint = if security_surface {
                    "A protected OS/security surface covers the target point; wait for the person to dismiss it."
                } else {
                    "Bring the target window to the front or dismiss the covering window."
                };
                checks.push(PreflightCheckResult::fail(
                    PreflightCheck::NotOccluded,
                    format!(
                        "Point ({x:.0},{y:.0}) is occluded by '{label}' (window {window_id}, layer {layer})."
                    ),
                    hint,
                    Some(json!({
                        "point": { "x": x, "y": y },
                        "occludedBy": label,
                        "occludingWindowId": window_id,
                        "occludingLayer": layer,
                        "securitySurface": security_surface,
                    })),
                ));
                return PreflightReport::from_checks(PreflightMode::Pointer, checks);
            }
            OcclusionResult::TargetNotVisibleAtPoint => {
                if input.delivery == Delivery::Background {
                    continue;
                }
                checks.push(PreflightCheckResult::fail(
                    PreflightCheck::NotOccluded,
                    format!(
                        "Target window {} was not found in the visible z-order at ({x:.0},{y:.0}).",
                        input.window.window_id
                    ),
                    "Bring the target window onto the active Space or re-read desktop state.",
                    Some(json!({
                        "point": { "x": x, "y": y },
                        "windowId": input.window.window_id,
                    })),
                ));
                return PreflightReport::from_checks(PreflightMode::Pointer, checks);
            }
        }
    }
    if occ_skipped {
        checks.push(PreflightCheckResult::skipped(
            PreflightCheck::NotOccluded,
            "native window z-order occlusion check unavailable on this platform",
        ));
    } else {
        checks.push(PreflightCheckResult::pass(PreflightCheck::NotOccluded));
    }

    // 7. HIT_TEST (skipped on background delivery where events target the window directly)
    if input.delivery == Delivery::Background {
        checks.push(PreflightCheckResult::skipped(
            PreflightCheck::HitTest,
            "skipped for background delivery",
        ));
    } else {
        let mut hit_skipped = false;
        for &(x, y) in &input.points {
            match probe.hit_test(input.window.window_id, input.window.pid, x, y) {
                HitTestResult::Matched { .. } => {}
                HitTestResult::Unavailable => {
                    hit_skipped = true;
                }
                HitTestResult::WrongOwner { pid, app, role } => {
                    let owner_desc = app
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("another process");
                    checks.push(PreflightCheckResult::fail(
                        PreflightCheck::HitTest,
                        format!(
                            "Accessibility hit-test at ({x:.0},{y:.0}) resolved to '{owner_desc}' (pid {pid}) instead of '{}' (pid {}).",
                            input.window.app, input.window.pid
                        ),
                        "Bring the target window to the front or re-read desktop state before clicking.",
                        Some(json!({
                            "point": { "x": x, "y": y },
                            "expectedPid": input.window.pid,
                            "hitPid": pid,
                            "hitApp": app,
                            "hitRole": role,
                        })),
                    ));
                    return PreflightReport::from_checks(PreflightMode::Pointer, checks);
                }
                HitTestResult::NoElement => {
                    checks.push(PreflightCheckResult::fail(
                        PreflightCheck::HitTest,
                        format!(
                            "Accessibility hit-test at ({x:.0},{y:.0}) found no live element in '{}' (pid {}).",
                            input.window.app, input.window.pid
                        ),
                        "Re-read desktop state to verify the target coordinate still maps to a UI element.",
                        Some(json!({
                            "point": { "x": x, "y": y },
                            "windowId": input.window.window_id,
                        })),
                    ));
                    return PreflightReport::from_checks(PreflightMode::Pointer, checks);
                }
            }
        }
        if hit_skipped {
            checks.push(PreflightCheckResult::skipped(
                PreflightCheck::HitTest,
                "native AX hit-test unavailable on this platform",
            ));
        } else {
            checks.push(PreflightCheckResult::pass(PreflightCheck::HitTest));
        }
    }

    PreflightReport::from_checks(PreflightMode::Pointer, checks)
}

/// Evaluates keyboard/menu preflight checks: `ROOT_EXISTS`, `VISIBLE`,
/// `NOT_MINIMIZED`, and `FOCUS_OWNER`.
pub fn evaluate_focus_preflight(
    probe: &dyn PreflightProbe,
    input: &FocusPreflightInput<'_>,
) -> PreflightReport {
    let mut checks = Vec::with_capacity(4);

    let Some(live) = probe
        .live_window(input.window.window_id, input.window.pid)
        .filter(|w| w.exists)
    else {
        checks.push(PreflightCheckResult::fail(
            PreflightCheck::RootExists,
            format!(
                "Target window {} ('{}', pid {}) no longer exists.",
                input.window.window_id, input.window.app, input.window.pid
            ),
            "Re-query desktop.windows() before sending keyboard or menu input.",
            Some(json!({
                "windowId": input.window.window_id,
                "pid": input.window.pid,
            })),
        ));
        return PreflightReport::from_checks(PreflightMode::Focus, checks);
    };
    checks.push(PreflightCheckResult::pass(PreflightCheck::RootExists));

    let valid_dims = live.bounds.w > 0.0 && live.bounds.h > 0.0;
    if !live.minimized
        && (!live.visible || !live.on_current_space || live.app_hidden || !valid_dims)
    {
        checks.push(PreflightCheckResult::fail(
            PreflightCheck::Visible,
            format!(
                "Target window {} ('{}') is not visible for '{}' input.",
                input.window.window_id, input.window.app, input.action_kind
            ),
            "Unhide or switch to the target window's Space before sending keyboard/menu input.",
            Some(json!({
                "windowId": input.window.window_id,
                "visible": live.visible,
                "onCurrentSpace": live.on_current_space,
                "appHidden": live.app_hidden,
            })),
        ));
        return PreflightReport::from_checks(PreflightMode::Focus, checks);
    }
    checks.push(PreflightCheckResult::pass(PreflightCheck::Visible));

    if live.minimized {
        checks.push(PreflightCheckResult::fail(
            PreflightCheck::NotMinimized,
            format!(
                "Target window {} ('{}') is minimized; refusing '{}' input.",
                input.window.window_id, input.window.app, input.action_kind
            ),
            "Restore the window before sending keyboard or menu input.",
            Some(json!({
                "windowId": input.window.window_id,
                "minimized": true,
            })),
        ));
        return PreflightReport::from_checks(PreflightMode::Focus, checks);
    }
    checks.push(PreflightCheckResult::pass(PreflightCheck::NotMinimized));

    if input.delivery == Delivery::Background || input.action_kind == "invoke_menu" {
        checks.push(PreflightCheckResult::skipped(
            PreflightCheck::FocusOwner,
            "not required for background or menu AX action",
        ));
    } else {
        match probe.focus_owner() {
            FocusOwnerResult::Owner {
                pid,
                app,
                window_id,
            } => {
                let pid_matches = pid == input.window.pid;
                let win_matches = window_id.is_none_or(|wid| wid == input.window.window_id);
                if pid_matches && win_matches {
                    checks.push(PreflightCheckResult::pass(PreflightCheck::FocusOwner));
                } else {
                    let actual_label = app
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("another app");
                    checks.push(PreflightCheckResult::fail(
                        PreflightCheck::FocusOwner,
                        format!(
                            "Target window {} ('{}', pid {}) does not own keyboard focus for '{}' (current focus owner: '{}' pid {}).",
                            input.window.window_id,
                            input.window.app,
                            input.window.pid,
                            input.action_kind,
                            actual_label,
                            pid,
                        ),
                        "Activate the target window or retry with delivery: \"foreground\".",
                        Some(json!({
                            "action": input.action_kind,
                            "expectedPid": input.window.pid,
                            "expectedApp": input.window.app,
                            "expectedWindowId": input.window.window_id,
                            "actualPid": pid,
                            "actualApp": app,
                            "actualWindowId": window_id,
                        })),
                    ));
                }
            }
            FocusOwnerResult::Unavailable => {
                checks.push(PreflightCheckResult::skipped(
                    PreflightCheck::FocusOwner,
                    "native focus-owner query unavailable on this platform",
                ));
            }
        }
    }

    PreflightReport::from_checks(PreflightMode::Focus, checks)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockProbe {
        live: Option<LiveWindowState>,
        hit: HitTestResult,
        occ: OcclusionResult,
        focus: FocusOwnerResult,
    }

    impl PreflightProbe for MockProbe {
        fn live_window(&self, _window_id: u64, _pid: u32) -> Option<LiveWindowState> {
            self.live.clone()
        }
        fn hit_test(&self, _window_id: u64, _pid: u32, _x: f64, _y: f64) -> HitTestResult {
            self.hit.clone()
        }
        fn occlusion_at(&self, _window_id: u64, _x: f64, _y: f64) -> OcclusionResult {
            self.occ.clone()
        }
        fn focus_owner(&self) -> FocusOwnerResult {
            self.focus.clone()
        }
    }

    fn base_window() -> WindowInfo {
        WindowInfo {
            window_id: 77,
            pid: 500,
            app: "Notes".into(),
            bundle_id: Some("com.apple.Notes".into()),
            title: "Notes".into(),
            bounds: Rect {
                x: 100.0,
                y: 100.0,
                w: 400.0,
                h: 300.0,
            },
            scale: 2.0,
            frontmost: true,
            on_current_space: true,
            minimized: false,
            elevated: false,
        }
    }

    #[test]
    fn minimized_window_fails_not_minimized_even_when_offscreen() {
        let win = base_window();
        let probe = MockProbe {
            live: Some(LiveWindowState {
                exists: true,
                visible: false,
                minimized: true,
                on_current_space: false,
                app_hidden: false,
                bounds: win.bounds,
            }),
            hit: HitTestResult::Matched {
                pid: 500,
                role: Some("button".into()),
            },
            occ: OcclusionResult::Clear,
            focus: FocusOwnerResult::Owner {
                pid: 500,
                app: Some("Notes".into()),
                window_id: Some(77),
            },
        };
        let report = evaluate_pointer_preflight(
            &probe,
            &PointerPreflightInput {
                window: &win,
                delivery: Delivery::Foreground,
                points: vec![(150.0, 150.0)],
                expected_window_bounds: Some(win.bounds),
                expected_element_bounds: None,
                live_element_bounds: None,
                bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
            },
        );
        assert!(!report.ok);
        assert_eq!(report.failed_check, Some(PreflightCheck::NotMinimized));
    }

    #[test]
    fn background_delivery_skips_hit_test_and_normal_occlusion_but_blocks_security_surface() {
        let win = base_window();
        let occluded_normal = MockProbe {
            live: Some(LiveWindowState {
                exists: true,
                visible: true,
                minimized: false,
                on_current_space: true,
                app_hidden: false,
                bounds: win.bounds,
            }),
            hit: HitTestResult::WrongOwner {
                pid: 999,
                app: Some("Finder".into()),
                role: Some("window".into()),
            },
            occ: OcclusionResult::Occluded {
                window_id: 123,
                owner: "Finder".into(),
                layer: 0,
                security_surface: false,
            },
            focus: FocusOwnerResult::Owner {
                pid: 999,
                app: Some("Finder".into()),
                window_id: Some(123),
            },
        };
        let ok = evaluate_pointer_preflight(
            &occluded_normal,
            &PointerPreflightInput {
                window: &win,
                delivery: Delivery::Background,
                points: vec![(150.0, 150.0)],
                expected_window_bounds: Some(win.bounds),
                expected_element_bounds: None,
                live_element_bounds: None,
                bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
            },
        );
        assert!(ok.ok);

        let occluded_security = MockProbe {
            occ: OcclusionResult::Occluded {
                window_id: 456,
                owner: "SecurityAgent".into(),
                layer: 1000,
                security_surface: true,
            },
            ..occluded_normal
        };
        let blocked = evaluate_pointer_preflight(
            &occluded_security,
            &PointerPreflightInput {
                window: &win,
                delivery: Delivery::Background,
                points: vec![(150.0, 150.0)],
                expected_window_bounds: Some(win.bounds),
                expected_element_bounds: None,
                live_element_bounds: None,
                bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
            },
        );
        assert!(!blocked.ok);
        assert_eq!(blocked.failed_check, Some(PreflightCheck::NotOccluded));

        // Under Delivery::Auto, NOT_OCCLUDED must run BEFORE HIT_TEST so both normal occluders
        // (healable) and security occluders (fail-closed) report NotOccluded first.
        let auto_normal = evaluate_pointer_preflight(
            &MockProbe {
                live: Some(LiveWindowState {
                    exists: true,
                    visible: true,
                    minimized: false,
                    on_current_space: true,
                    app_hidden: false,
                    bounds: win.bounds,
                }),
                hit: HitTestResult::WrongOwner {
                    pid: 999,
                    app: Some("Finder".into()),
                    role: Some("window".into()),
                },
                occ: OcclusionResult::Occluded {
                    window_id: 123,
                    owner: "Finder".into(),
                    layer: 0,
                    security_surface: false,
                },
                focus: FocusOwnerResult::Owner {
                    pid: 999,
                    app: Some("Finder".into()),
                    window_id: Some(123),
                },
            },
            &PointerPreflightInput {
                window: &win,
                delivery: Delivery::Auto,
                points: vec![(150.0, 150.0)],
                expected_window_bounds: Some(win.bounds),
                expected_element_bounds: None,
                live_element_bounds: None,
                bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
            },
        );
        assert!(!auto_normal.ok);
        assert_eq!(auto_normal.failed_check, Some(PreflightCheck::NotOccluded));

        let auto_security = evaluate_pointer_preflight(
            &MockProbe {
                live: Some(LiveWindowState {
                    exists: true,
                    visible: true,
                    minimized: false,
                    on_current_space: true,
                    app_hidden: false,
                    bounds: win.bounds,
                }),
                hit: HitTestResult::WrongOwner {
                    pid: 777,
                    app: Some("1Password".into()),
                    role: Some("window".into()),
                },
                occ: OcclusionResult::Occluded {
                    window_id: 777,
                    owner: "1Password".into(),
                    layer: 0,
                    security_surface: true,
                },
                focus: FocusOwnerResult::Owner {
                    pid: 777,
                    app: Some("1Password".into()),
                    window_id: Some(777),
                },
            },
            &PointerPreflightInput {
                window: &win,
                delivery: Delivery::Auto,
                points: vec![(150.0, 150.0)],
                expected_window_bounds: Some(win.bounds),
                expected_element_bounds: None,
                live_element_bounds: None,
                bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
            },
        );
        assert!(!auto_security.ok);
        assert_eq!(
            auto_security.failed_check,
            Some(PreflightCheck::NotOccluded)
        );
        assert_eq!(
            auto_security
                .checks
                .iter()
                .find(|c| c.check == PreflightCheck::NotOccluded)
                .and_then(|c| c.details.as_ref())
                .and_then(|d| d.get("securitySurface"))
                .and_then(Value::as_bool),
            Some(true)
        );
    }

    #[test]
    fn focus_preflight_checks_focus_owner_match_and_mismatch() {
        let win = base_window();
        let ok_probe = MockProbe {
            live: Some(LiveWindowState {
                exists: true,
                visible: true,
                minimized: false,
                on_current_space: true,
                app_hidden: false,
                bounds: win.bounds,
            }),
            hit: HitTestResult::Unavailable,
            occ: OcclusionResult::Clear,
            focus: FocusOwnerResult::Owner {
                pid: 500,
                app: Some("Notes".into()),
                window_id: Some(77),
            },
        };
        let ok_report = evaluate_focus_preflight(
            &ok_probe,
            &FocusPreflightInput {
                window: &win,
                delivery: Delivery::Foreground,
                action_kind: "key",
            },
        );
        assert!(ok_report.ok);

        let wrong_probe = MockProbe {
            focus: FocusOwnerResult::Owner {
                pid: 999,
                app: Some("Terminal".into()),
                window_id: Some(88),
            },
            ..ok_probe
        };
        let fail_report = evaluate_focus_preflight(
            &wrong_probe,
            &FocusPreflightInput {
                window: &win,
                delivery: Delivery::Foreground,
                action_kind: "key",
            },
        );
        assert!(!fail_report.ok);
        assert_eq!(fail_report.failed_check, Some(PreflightCheck::FocusOwner));

        let menu_report = evaluate_focus_preflight(
            &wrong_probe,
            &FocusPreflightInput {
                window: &win,
                delivery: Delivery::Foreground,
                action_kind: "invoke_menu",
            },
        );
        assert!(menu_report.ok);

        let bg_key_report = evaluate_focus_preflight(
            &wrong_probe,
            &FocusPreflightInput {
                window: &win,
                delivery: Delivery::Background,
                action_kind: "key",
            },
        );
        assert!(bg_key_report.ok);
    }
}
