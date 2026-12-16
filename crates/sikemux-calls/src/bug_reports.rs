use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BugReportArea {
    Chat,
    Terminal,
    Browser,
    Mobile,
    Updates,
    Sync,
    Plugins,
    #[default]
    Other,
}

impl BugReportArea {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Terminal => "terminal",
            Self::Browser => "browser",
            Self::Mobile => "mobile",
            Self::Updates => "updates",
            Self::Sync => "sync",
            Self::Plugins => "plugins",
            Self::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "chat" => Self::Chat,
            "terminal" => Self::Terminal,
            "browser" => Self::Browser,
            "mobile" => Self::Mobile,
            "updates" | "update" => Self::Updates,
            "sync" => Self::Sync,
            "plugins" | "plugin" => Self::Plugins,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugFailedTool {
    pub method: String,
    pub error_kind: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugDiagnosticsCounts {
    pub open_panes: u32,
    pub active_agents: u32,
    #[serde(default)]
    pub recent_failed_tools: Vec<BugFailedTool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugDiagnosticsSnapshot {
    pub app_version: String,
    pub channel: String,
    pub os: String,
    pub arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default)]
    pub console_errors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crash_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sentry_event_id: Option<String>,
    #[serde(default)]
    pub runtime_counts: BugDiagnosticsCounts,
    #[serde(default)]
    pub redactions_count: u32,
    #[serde(default)]
    pub redaction_categories: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugReportDiagnoseParams {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub previous_log: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugReportPendingApproval {
    pub id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub project: String,
    pub title: String,
    pub body: String,
    pub area: BugReportArea,
    pub include_diagnostics: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<BugDiagnosticsSnapshot>,
    #[serde(default)]
    pub redactions_count: u32,
    #[serde(default)]
    pub redaction_categories: Vec<String>,
    pub created_at: u64,
    #[serde(default)]
    pub shown_in: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugReportsPendingParams {
    #[serde(default)]
    pub agent_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugReportSubmitParams {
    #[serde(default)]
    pub approval_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub area: Option<BugReportArea>,
    #[serde(default)]
    pub include_diagnostics: Option<bool>,
    #[serde(default)]
    pub diagnostics: Option<BugDiagnosticsSnapshot>,
    #[serde(default)]
    pub credit_github_handle: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugReportSubmitResult {
    pub status: String,
    pub issue_number: i64,
    pub issue_url: String,
    #[serde(default)]
    pub deduplicated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugReportCancelParams {
    pub approval_id: String,
    #[serde(default)]
    pub reason: Option<String>,
}
