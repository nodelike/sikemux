use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const DEFAULT_MAX_NODES: usize = 1500;
pub const DEFAULT_MAX_DEPTH: usize = 32;
pub const DEFAULT_DEADLINE_MS: u64 = 900;
pub const MAX_TEXT_BYTES: usize = 96 * 1024;
pub const MAX_LABEL_CHARS: usize = 400;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn center(self) -> (f64, f64) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    pub fn is_valid(self) -> bool {
        self.w.is_finite() && self.h.is_finite() && self.w > 0.0 && self.h > 0.0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    pub accessibility: bool,
    pub screen_recording: bool,
    pub input_monitoring: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_steps: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub os: String,
    pub arch: String,
    pub backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_server: Option<String>,
    pub permissions: Permissions,
    pub session_locked: bool,
    pub secure_input: bool,
    pub background_ax: bool,
    pub background_input: bool,
    pub isolated_desktop: bool,
    pub kill_switch: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub isolated_backends: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub pid: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
    pub frontmost: bool,
    pub hidden: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub window_id: u64,
    pub pid: u32,
    pub app: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub title: String,
    pub bounds: Rect,
    pub scale: f64,
    pub frontmost: bool,
    pub on_current_space: bool,
    pub minimized: bool,
    pub elevated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxNode {
    pub id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    pub depth: u16,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub enabled: bool,
    pub focused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Rect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeSnapshot {
    pub window: WindowInfo,
    pub nodes: Vec<AxNode>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncation_reason: Option<String>,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_gen: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotOutput {
    pub window_id: u64,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub bounds: Rect,
    pub mime_type: String,
    pub sha256: String,
    pub data: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop: Option<Rect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub som_marks: Vec<SomMark>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrObservation {
    pub id: u32,
    pub text: String,
    pub confidence: f32,
    pub bounds: Rect,
    pub norm_bounds: Rect,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrOutput {
    pub window_id: u64,
    pub width: u32,
    pub height: u32,
    pub bounds: Rect,
    pub observations: Vec<OcrObservation>,
    pub text: String,
    pub elapsed_ms: u64,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn default_true() -> bool {
    true
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrRequest {
    #[serde(default)]
    pub window_id: Option<u64>,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub crop: Option<Rect>,
    #[serde(default)]
    pub min_confidence: Option<f32>,
    #[serde(default = "default_true")]
    pub accurate: bool,
    #[serde(default)]
    pub excluded_window_ids: Vec<u64>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub session_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub escape_gen: Option<u64>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetExcludedWindowsRequest {
    #[serde(default)]
    pub window_ids: Vec<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SomMark {
    pub mark: u32,
    pub id: u32,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub bounds: Rect,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    #[default]
    Auto,
    Background,
    Foreground,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateRequest {
    #[serde(default)]
    pub window_id: Option<u64>,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub include_menus: bool,
    #[serde(default)]
    pub max_nodes: Option<usize>,
    #[serde(default)]
    pub max_depth: Option<usize>,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub session_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub escape_gen: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotRequest {
    #[serde(default)]
    pub window_id: Option<u64>,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub crop: Option<Rect>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub max_dimension: Option<u32>,
    #[serde(default)]
    pub som: bool,
    #[serde(default)]
    pub som_nodes: Vec<AxNode>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub excluded_window_ids: Vec<u64>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub session_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub escape_gen: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AfterSnapshotRequest {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub include_menus: bool,
    #[serde(default)]
    pub max_nodes: Option<usize>,
    #[serde(default)]
    pub max_depth: Option<usize>,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    #[serde(default)]
    pub settle_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActRequest {
    pub kind: String,
    #[serde(default)]
    pub window_id: Option<u64>,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub delivery: Delivery,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub node_id: Option<u32>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub helper_gen: Option<u64>,
    #[serde(default)]
    pub node_path: Option<Vec<usize>>,
    #[serde(default)]
    pub node_bounds: Option<Rect>,
    #[serde(default)]
    pub expected_window_bounds: Option<Rect>,
    #[serde(default)]
    pub bounds_tolerance_px: Option<f64>,
    #[serde(default)]
    pub after_snapshot: Option<AfterSnapshotRequest>,
    #[serde(default)]
    pub expected_role: Option<String>,
    #[serde(default)]
    pub expected_name: Option<String>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub to_x: Option<f64>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub to_y: Option<f64>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub delta_x: Option<f64>,
    #[serde(default)]
    pub delta_y: Option<f64>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub path: Option<String>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub replace: bool,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub vault_fill: bool,
    #[serde(default)]
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub key: Option<String>,
    #[serde(default)]
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub modifiers: Vec<String>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub menu_path: Vec<String>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub selection_start: Option<usize>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub selection_length: Option<usize>,
    #[serde(default)]
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub frame: Option<Rect>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub isolated_desktop: bool,
    #[serde(default)]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub session_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub escape_gen: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitRequest {
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub window_id: Option<u64>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub pid: Option<u32>,
    #[serde(default)]
    pub quiet_ms: Option<u64>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub escape_gen: Option<u64>,
}

#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IsolatedRequest {
    pub operation: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub backend: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub window_id: Option<u64>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub pid: Option<u32>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub persist: bool,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub escape_gen: Option<u64>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardWriteRequest {
    pub text: String,
    #[serde(default)]
    pub transient: bool,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchRequest {
    pub app: String,
    #[serde(default)]
    pub background: bool,
}

#[derive(Debug)]
pub struct HelperError {
    pub code: &'static str,
    pub message: String,
    pub details: Option<Value>,
}

impl HelperError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(code: &'static str, message: impl Into<String>, details: Value) -> Self {
        Self {
            code,
            message: message.into(),
            details: Some(details),
        }
    }

    pub fn preflight(report: &crate::preflight::PreflightReport) -> Self {
        let check = report
            .failed_check
            .map_or("UNKNOWN", crate::preflight::PreflightCheck::as_str);
        let reason = report
            .reason
            .as_deref()
            .unwrap_or("live visual preflight failed");
        let hint = report
            .hint
            .as_deref()
            .unwrap_or("re-read desktop state and verify window visibility/focus");
        let details = json!({
            "failedCheck": check,
            "mode": report.mode,
        });
        Self::with_details(
            "preflight_failed",
            format!("{reason}\nHint: {hint}"),
            details,
        )
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub fn permission(message: impl Into<String>) -> Self {
        Self::new("permission_denied", message)
    }

    pub fn background_unavailable(message: impl Into<String>) -> Self {
        Self::new("background_unavailable", message)
    }

    pub fn session_locked() -> Self {
        Self::new(
            "session_locked",
            "Desktop session is locked; refusing desktop input and capture.",
        )
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn secure_input() -> Self {
        Self::new(
            "secure_input",
            "Secure input mode is active (password field or protected prompt); refusing synthetic keyboard input.",
        )
    }

    pub fn human_takeover() -> Self {
        Self::new(
            "human_takeover",
            "Aborted immediately by physical Escape kill-switch or cancellation; all held inputs were released.",
        )
    }

    pub fn stale_element(message: impl Into<String>) -> Self {
        Self::new("stale_element", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new("unsupported", message)
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_request", message)
    }

    pub fn to_json(&self, id: u64) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), json!(id));
        obj.insert("type".into(), json!("error"));
        obj.insert("code".into(), json!(self.code));
        obj.insert("message".into(), json!(self.message));
        if let Some(ref details) = self.details {
            obj.insert("details".into(), details.clone());
        }
        Value::Object(obj)
    }
}

pub type HelperResult<T> = Result<T, HelperError>;

pub fn truncate_text(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in input.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}
