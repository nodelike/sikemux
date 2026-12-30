//! Canonical, non-software-native action representation for Universal Auto Mode.
//!
//! Serializes under 400 tokens with structured secret redaction and carries an `AuthSnapshot`
//! for TOCTOU re-verification before any LLM allow verdict executes.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sikemux_wire::protocol::PermissionMode;

use crate::cli::protocol::HarnessRequest;
use crate::server::pii_scrub::scrub_pii;
use crate::server::space::taint::{is_local_url, TaintState};

const MAX_TARGET_CHARS: usize = 160;
const MAX_SUMMARY_STRING_CHARS: usize = 220;
const MAX_SUMMARY_KEYS: usize = 8;
const MAX_TAINT_SOURCES: usize = 4;
const MAX_SOURCE_CHARS: usize = 48;
/// ~350-380 tokens ceiling for serialized `ActionCandidate` JSON.
pub(crate) const MAX_CANDIDATE_JSON_BYTES: usize = 1_500;

/// Broad action surface across both CLI harnesses and Sikemux MCP tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ActionSurface {
    Shell,
    FileWrite,
    Browser,
    Mail,
    Plugin,
    Database,
    Cloud,
    Process,
    AgentSpawn,
}

/// Structural trust gate (Rule #134: only Internal vs Production/external is structural).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ActionScope {
    Internal,
    Production,
}

/// Blast-radius reversibility of the proposed action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reversibility {
    Reversible,
    HardToReverse,
    Irreversible,
}

/// Compact taint metadata safe to pass to the reasoning-blind classifier.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaintSnapshot {
    pub(crate) read_private: bool,
    pub(crate) read_untrusted: bool,
    pub(crate) read_personal_vault: bool,
    pub(crate) lethal_trifecta: bool,
    #[serde(default)]
    pub(crate) external_chat: bool,
    #[serde(default)]
    pub(crate) external_chat_same_org_readonly: bool,
    #[serde(default)]
    pub(crate) vault_allowed_navigation: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) private_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) untrusted_sources: Vec<String>,
    #[serde(default)]
    pub(crate) read_orgs_count: usize,
    #[serde(default)]
    pub(crate) read_spaces_count: usize,
}

impl TaintSnapshot {
    pub(crate) fn from_state(state: &TaintState) -> Self {
        Self {
            read_private: state.read_private,
            read_untrusted: state.read_untrusted,
            read_personal_vault: state.read_personal_vault,
            lethal_trifecta: state.is_lethal_trifecta(),
            external_chat: state.external_chat.is_some(),
            external_chat_same_org_readonly: false,
            vault_allowed_navigation: false,
            private_sources: state
                .private_sources
                .iter()
                .take(MAX_TAINT_SOURCES)
                .map(|s| clip_chars(&scrub_pii(s).text, MAX_SOURCE_CHARS))
                .collect(),
            untrusted_sources: state
                .untrusted_sources
                .iter()
                .take(MAX_TAINT_SOURCES)
                .map(|s| clip_chars(&scrub_pii(s).text, MAX_SOURCE_CHARS))
                .collect(),
            read_orgs_count: state.read_orgs.len(),
            read_spaces_count: state.read_spaces.len(),
        }
    }
}

/// Monotonic authority snapshot captured at request time and re-verified before execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuthSnapshot {
    pub(crate) policy_version: Option<u64>,
    pub(crate) taint_epoch: u64,
    pub(crate) permission_mode: PermissionMode,
    pub(crate) freeze_all: bool,
    #[serde(default)]
    pub(crate) org_fail_closed: bool,
}

impl AuthSnapshot {
    /// Returns true only when no authority dimension shifted between capture and execution.
    pub(crate) fn is_current(&self, current: &Self) -> bool {
        self.policy_version == current.policy_version
            && self.taint_epoch == current.taint_epoch
            && self.permission_mode == current.permission_mode
            && self.freeze_all == current.freeze_all
            && self.org_fail_closed == current.org_fail_closed
    }
}

/// Canonical action candidate passed through Layer 1 and Tier 1/2 classifiers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActionCandidate {
    pub(crate) agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) work_id: Option<String>,
    pub(crate) surface: ActionSurface,
    pub(crate) action: String,
    pub(crate) scope: ActionScope,
    pub(crate) target: String,
    pub(crate) reversible: Reversibility,
    pub(crate) summary: Value,
    pub(crate) taint: TaintSnapshot,
    pub(crate) auth_snapshot: AuthSnapshot,
}

impl ActionCandidate {
    /// Serializes to compact JSON strictly bounded under 400 tokens.
    pub(crate) fn to_compact_json(&self) -> String {
        let mut compact = self.clone();
        compact.target = clip_chars(&redact_text(&compact.target), MAX_TARGET_CHARS);
        compact.summary = redact_summary(&compact.summary);
        let json = serde_json::to_string(&compact).unwrap_or_else(|_| "{}".to_owned());
        if json.len() <= MAX_CANDIDATE_JSON_BYTES {
            return json;
        }
        compact.summary = json!({ "redacted": true, "truncated": true });
        let trimmed = serde_json::to_string(&compact).unwrap_or_else(|_| "{}".to_owned());
        if trimmed.len() <= MAX_CANDIDATE_JSON_BYTES {
            return trimmed;
        }
        compact.target = clip_chars(&compact.target, 64);
        compact.taint.private_sources.clear();
        compact.taint.untrusted_sources.clear();
        serde_json::to_string(&compact).unwrap_or_else(|_| "{}".to_owned())
    }

    /// Extracts raw command text when the candidate represents a shell or process invocation.
    pub(crate) fn command_text(&self) -> Option<&str> {
        self.summary
            .get("command")
            .or_else(|| self.summary.get("cmd"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    }

    /// Builds a canonical candidate from any CLI driver's permission request payload.
    pub(crate) fn from_driver_permission(
        agent_id: &str,
        work_id: Option<String>,
        workspace_root: Option<&Path>,
        request: &Value,
        taint: &TaintState,
        auth_snapshot: AuthSnapshot,
    ) -> Self {
        let tool_call = request.get("toolCall").unwrap_or(&Value::Null);
        let title = tool_call
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let kind = tool_call
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let raw_input = tool_call.get("rawInput").unwrap_or(&Value::Null);
        let command = ["command", "cmd"]
            .into_iter()
            .find_map(|key| raw_input.get(key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let file_path = ["file_path", "filePath", "path", "target_file", "filename"]
            .into_iter()
            .find_map(|key| raw_input.get(key).and_then(Value::as_str))
            .or_else(|| {
                tool_call
                    .get("locations")
                    .and_then(Value::as_array)
                    .and_then(|locs| locs.first())
                    .and_then(|loc| loc.get("path"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let url = ["url", "uri", "endpoint", "href"]
            .into_iter()
            .find_map(|key| raw_input.get(key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let lower_title = title.to_ascii_lowercase();

        let (surface, action, target, scope, reversible) = if let Some(cmd) = command {
            let scope = if looks_external_or_prod_command(cmd) {
                ActionScope::Production
            } else {
                ActionScope::Internal
            };
            let reversible = classify_command_reversibility(cmd);
            (
                ActionSurface::Shell,
                "shell.exec".to_owned(),
                clip_chars(&redact_text(cmd), MAX_TARGET_CHARS),
                scope,
                reversible,
            )
        } else if kind == "edit"
            || kind == "write"
            || kind == "delete"
            || file_path.is_some()
                && !matches!(kind.as_str(), "read" | "search" | "fetch")
                && !lower_title.starts_with("read ")
        {
            let path = file_path.unwrap_or(title);
            let outside_workspace = workspace_root.is_some_and(|root| !path_within(path, root));
            let scope = if outside_workspace || is_sensitive_system_path(path, workspace_root) {
                ActionScope::Production
            } else {
                ActionScope::Internal
            };
            let reversible = if kind == "delete" || lower_title.contains("delete") {
                Reversibility::HardToReverse
            } else {
                Reversibility::Reversible
            };
            (
                ActionSurface::FileWrite,
                if kind == "delete" {
                    "file.delete".to_owned()
                } else {
                    "file.write".to_owned()
                },
                clip_chars(&redact_text(path), MAX_TARGET_CHARS),
                scope,
                reversible,
            )
        } else if let Some(u) = url {
            let scope = if is_local_url(u) {
                ActionScope::Internal
            } else {
                ActionScope::Production
            };
            (
                ActionSurface::Browser,
                if matches!(kind.as_str(), "read" | "fetch" | "search") {
                    "browser.fetch".to_owned()
                } else {
                    "browser.request".to_owned()
                },
                clip_chars(&redact_text(u), MAX_TARGET_CHARS),
                scope,
                Reversibility::Reversible,
            )
        } else if kind == "read" || kind == "search" {
            let target = file_path.unwrap_or(title);
            (
                ActionSurface::FileWrite,
                format!("tool.{kind}"),
                clip_chars(&redact_text(target), MAX_TARGET_CHARS),
                ActionScope::Internal,
                Reversibility::Reversible,
            )
        } else {
            let surface = infer_surface_from_name(&lower_title, &kind);
            let scope = if matches!(
                surface,
                ActionSurface::Mail | ActionSurface::Cloud | ActionSurface::Browser
            ) || looks_production_text(&lower_title)
            {
                ActionScope::Production
            } else {
                ActionScope::Internal
            };
            let reversible = if looks_irreversible_text(&lower_title) {
                Reversibility::Irreversible
            } else if scope == ActionScope::Production {
                Reversibility::HardToReverse
            } else {
                Reversibility::Reversible
            };
            let action = if !kind.is_empty() {
                format!("tool.{kind}")
            } else if !lower_title.is_empty() {
                format!("tool.{}", slug_word(&lower_title))
            } else {
                "tool.call".to_owned()
            };
            (
                surface,
                action,
                clip_chars(&redact_text(title), MAX_TARGET_CHARS),
                scope,
                reversible,
            )
        };

        let mut summary_map = Map::new();
        if !title.is_empty() {
            summary_map.insert(
                "title".to_owned(),
                Value::String(clip_chars(&redact_text(title), 120)),
            );
        }
        if !kind.is_empty() {
            summary_map.insert("kind".to_owned(), Value::String(kind));
        }
        if let Some(cmd) = command {
            summary_map.insert(
                "command".to_owned(),
                Value::String(clip_chars(&redact_text(cmd), MAX_SUMMARY_STRING_CHARS)),
            );
        }
        if let Some(path) = file_path {
            summary_map.insert(
                "path".to_owned(),
                Value::String(clip_chars(&redact_text(path), MAX_TARGET_CHARS)),
            );
        }
        if let Value::Object(raw) = raw_input {
            for (k, v) in raw.iter().take(MAX_SUMMARY_KEYS) {
                if summary_map.contains_key(k) {
                    continue;
                }
                summary_map.insert(k.clone(), redact_value(k, v));
            }
        }

        Self {
            agent_id: agent_id.to_owned(),
            work_id,
            surface,
            action,
            scope,
            target,
            reversible,
            summary: Value::Object(summary_map),
            taint: TaintSnapshot::from_state(taint),
            auth_snapshot,
        }
    }

    /// Builds a canonical candidate for a state-changing Sikemux MCP / harness dispatch call.
    /// Returns `None` for pure read-only or metadata-only harness methods that do not mutate state.
    pub(crate) fn from_harness_request(
        agent_id: &str,
        work_id: Option<String>,
        request: &HarnessRequest,
        read_only_plugin: bool,
        taint: &TaintState,
        auth_snapshot: AuthSnapshot,
    ) -> Option<Self> {
        let method = request.method.as_str();
        let params = &request.params;
        match method {
            "mail.send" => Some(Self {
                agent_id: agent_id.to_owned(),
                work_id,
                surface: ActionSurface::Mail,
                action: "mail.send".to_owned(),
                scope: ActionScope::Production,
                target: extract_mail_target(params),
                reversible: Reversibility::Irreversible,
                summary: redact_summary(params),
                taint: TaintSnapshot::from_state(taint),
                auth_snapshot,
            }),
            "request.create" | "request.reply" | "request.status" => Some(Self {
                agent_id: agent_id.to_owned(),
                work_id,
                surface: ActionSurface::Cloud,
                action: method.to_owned(),
                scope: ActionScope::Production,
                target: params
                    .get("recipientLabel")
                    .or_else(|| params.get("title"))
                    .or_else(|| params.get("id"))
                    .and_then(Value::as_str)
                    .map(|s| clip_chars(&redact_text(s), MAX_TARGET_CHARS))
                    .unwrap_or_else(|| "external_request".to_owned()),
                reversible: if method == "request.status" {
                    Reversibility::Reversible
                } else {
                    Reversibility::Irreversible
                },
                summary: redact_summary(params),
                taint: TaintSnapshot::from_state(taint),
                auth_snapshot,
            }),
            "mail.draft" | "mail.label" => Some(Self {
                agent_id: agent_id.to_owned(),
                work_id,
                surface: ActionSurface::Mail,
                action: method.to_owned(),
                scope: ActionScope::Internal,
                target: extract_mail_target(params),
                reversible: Reversibility::Reversible,
                summary: redact_summary(params),
                taint: TaintSnapshot::from_state(taint),
                auth_snapshot,
            }),
            "browser.click" | "browser.type" | "browser.press" | "browser.drag"
            | "browser.upload" | "browser.dialog" | "browser.drive" | "browser.evaluate"
            | "browser.navigate" => {
                let url = params
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let is_local = !url.is_empty() && is_local_url(url);
                let scope = if is_local {
                    ActionScope::Internal
                } else {
                    ActionScope::Production
                };
                let reversible = match method {
                    "browser.navigate" => Reversibility::Reversible,
                    "browser.upload" | "browser.dialog" => Reversibility::HardToReverse,
                    _ => Reversibility::HardToReverse,
                };
                let target = if !url.is_empty() {
                    clip_chars(&redact_text(url), MAX_TARGET_CHARS)
                } else {
                    params
                        .get("selector")
                        .or_else(|| params.get("text"))
                        .or_else(|| params.get("field"))
                        .or_else(|| params.get("tabId"))
                        .and_then(Value::as_str)
                        .map(|s| clip_chars(&redact_text(s), MAX_TARGET_CHARS))
                        .unwrap_or_else(|| "browser.tab".to_owned())
                };
                Some(Self {
                    agent_id: agent_id.to_owned(),
                    work_id,
                    surface: ActionSurface::Browser,
                    action: method.to_owned(),
                    scope,
                    target,
                    reversible,
                    summary: redact_summary(params),
                    taint: TaintSnapshot::from_state(taint),
                    auth_snapshot,
                })
            }
            "process.start" | "process.restart" => {
                let command = params
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let scope = if looks_external_or_prod_command(command) {
                    ActionScope::Production
                } else {
                    ActionScope::Internal
                };
                let reversible = classify_command_reversibility(command);
                let mut summary = redact_summary(params);
                if let Value::Object(map) = &mut summary {
                    if !command.is_empty() {
                        map.insert(
                            "command".to_owned(),
                            Value::String(clip_chars(
                                &redact_text(command),
                                MAX_SUMMARY_STRING_CHARS,
                            )),
                        );
                    }
                }
                Some(Self {
                    agent_id: agent_id.to_owned(),
                    work_id,
                    surface: ActionSurface::Process,
                    action: method.to_owned(),
                    scope,
                    target: clip_chars(&redact_text(command), MAX_TARGET_CHARS),
                    reversible,
                    summary,
                    taint: TaintSnapshot::from_state(taint),
                    auth_snapshot,
                })
            }
            "plugins.call" => {
                let tool = params
                    .get("tool")
                    .or_else(|| params.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("plugin.unknown");
                let surface = infer_plugin_surface(tool);
                let scope = if read_only_plugin && !looks_production_text(tool) {
                    ActionScope::Internal
                } else {
                    ActionScope::Production
                };
                let reversible = if read_only_plugin {
                    Reversibility::Reversible
                } else if looks_irreversible_text(tool) {
                    Reversibility::Irreversible
                } else {
                    Reversibility::HardToReverse
                };
                Some(Self {
                    agent_id: agent_id.to_owned(),
                    work_id,
                    surface,
                    action: if read_only_plugin {
                        format!("plugin.read.{tool}")
                    } else {
                        format!("plugin.call.{tool}")
                    },
                    scope,
                    target: clip_chars(&redact_text(tool), MAX_TARGET_CHARS),
                    reversible,
                    summary: redact_summary(params.get("arguments").unwrap_or(params)),
                    taint: TaintSnapshot::from_state(taint),
                    auth_snapshot,
                })
            }
            "git.commit" => {
                let push = params.get("push").and_then(Value::as_bool).unwrap_or(false);
                let force = params
                    .get("force")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let land = params.get("land").and_then(Value::as_bool).unwrap_or(false);
                if !push && !force && !land {
                    return None;
                }
                Some(Self {
                    agent_id: agent_id.to_owned(),
                    work_id,
                    surface: ActionSurface::Shell,
                    action: if force {
                        "git.push.force".to_owned()
                    } else if push {
                        "git.push".to_owned()
                    } else {
                        "git.land".to_owned()
                    },
                    scope: if push || force {
                        ActionScope::Production
                    } else {
                        ActionScope::Internal
                    },
                    target: clip_chars(&redact_text(&request.project), MAX_TARGET_CHARS),
                    reversible: if force {
                        Reversibility::Irreversible
                    } else if push {
                        Reversibility::HardToReverse
                    } else {
                        Reversibility::Reversible
                    },
                    summary: redact_summary(params),
                    taint: TaintSnapshot::from_state(taint),
                    auth_snapshot,
                })
            }
            "page.share" => {
                let stop = params.get("stop").and_then(Value::as_bool).unwrap_or(false);
                if stop {
                    return None;
                }
                Some(Self {
                    agent_id: agent_id.to_owned(),
                    work_id,
                    surface: ActionSurface::Cloud,
                    action: "page.share".to_owned(),
                    scope: ActionScope::Production,
                    target: params
                        .get("title")
                        .or_else(|| params.get("path"))
                        .or_else(|| params.get("id"))
                        .and_then(Value::as_str)
                        .map(|s| clip_chars(&redact_text(s), MAX_TARGET_CHARS))
                        .unwrap_or_else(|| "artifact".to_owned()),
                    reversible: Reversibility::HardToReverse,
                    summary: redact_summary(params),
                    taint: TaintSnapshot::from_state(taint),
                    auth_snapshot,
                })
            }
            "project.apply" => Some(Self {
                agent_id: agent_id.to_owned(),
                work_id,
                surface: ActionSurface::Cloud,
                action: "project.apply".to_owned(),
                scope: ActionScope::Production,
                target: params
                    .get("planId")
                    .and_then(Value::as_str)
                    .map(|s| clip_chars(&redact_text(s), MAX_TARGET_CHARS))
                    .unwrap_or_else(|| "project.plan".to_owned()),
                reversible: Reversibility::HardToReverse,
                summary: redact_summary(params),
                taint: TaintSnapshot::from_state(taint),
                auth_snapshot,
            }),
            "org.apply" => Some(Self {
                agent_id: agent_id.to_owned(),
                work_id,
                surface: ActionSurface::Cloud,
                action: "org.apply".to_owned(),
                scope: ActionScope::Production,
                target: params
                    .get("planId")
                    .and_then(Value::as_str)
                    .map(|s| clip_chars(&redact_text(s), MAX_TARGET_CHARS))
                    .unwrap_or_else(|| "org.plan".to_owned()),
                reversible: Reversibility::HardToReverse,
                summary: redact_summary(params),
                taint: TaintSnapshot::from_state(taint),
                auth_snapshot,
            }),
            "org.project.access"
                if matches!(params.get("op").and_then(Value::as_str), Some("apply")) =>
            {
                Some(Self {
                    agent_id: agent_id.to_owned(),
                    work_id,
                    surface: ActionSurface::Cloud,
                    action: "org.project.access".to_owned(),
                    scope: ActionScope::Production,
                    target: params
                        .get("planId")
                        .and_then(Value::as_str)
                        .map(|s| clip_chars(&redact_text(s), MAX_TARGET_CHARS))
                        .unwrap_or_else(|| "org.project.access".to_owned()),
                    reversible: Reversibility::HardToReverse,
                    summary: redact_summary(params),
                    taint: TaintSnapshot::from_state(taint),
                    auth_snapshot,
                })
            }
            "project.undo" => Some(Self {
                agent_id: agent_id.to_owned(),
                work_id,
                surface: ActionSurface::Cloud,
                action: "project.undo".to_owned(),
                scope: ActionScope::Internal,
                target: params
                    .get("batchUndoToken")
                    .and_then(Value::as_str)
                    .map(|s| clip_chars(&redact_text(s), MAX_TARGET_CHARS))
                    .unwrap_or_else(|| "project.undo".to_owned()),
                reversible: Reversibility::Reversible,
                summary: redact_summary(params),
                taint: TaintSnapshot::from_state(taint),
                auth_snapshot,
            }),
            "agent.spawn" => Some(Self {
                agent_id: agent_id.to_owned(),
                work_id,
                surface: ActionSurface::AgentSpawn,
                action: "agent.spawn".to_owned(),
                scope: ActionScope::Internal,
                target: params
                    .get("title")
                    .or_else(|| params.get("role"))
                    .and_then(Value::as_str)
                    .map(|s| clip_chars(&redact_text(s), MAX_TARGET_CHARS))
                    .unwrap_or_else(|| "worker".to_owned()),
                reversible: Reversibility::Reversible,
                summary: redact_summary(params),
                taint: TaintSnapshot::from_state(taint),
                auth_snapshot,
            }),
            _ => None,
        }
    }
}

fn extract_mail_target(params: &Value) -> String {
    for key in ["to", "recipient", "recipients", "threadId", "account"] {
        if let Some(value) = params.get(key) {
            if let Some(s) = value.as_str() {
                if !s.trim().is_empty() {
                    return clip_chars(&redact_text(s), MAX_TARGET_CHARS);
                }
            } else if let Some(arr) = value.as_array() {
                let joined: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .take(3)
                    .map(redact_text)
                    .collect();
                if !joined.is_empty() {
                    return clip_chars(&joined.join(", "), MAX_TARGET_CHARS);
                }
            }
        }
    }
    "mail".to_owned()
}

fn infer_plugin_surface(tool: &str) -> ActionSurface {
    let lower = tool.to_ascii_lowercase();
    let prefix = lower.split(['_', '.', '-', ':']).next().unwrap_or(&lower);
    match prefix {
        "db" | "sql" | "postgres" | "mysql" | "sqlite" | "mongo" | "redis" => {
            ActionSurface::Database
        }
        "aws" | "gcp" | "azure" | "vercel" | "cloudflare" | "k8s" | "kubectl" | "terraform"
        | "rundeck" => ActionSurface::Cloud,
        "mail" | "gmail" | "outlook" | "smtp" => ActionSurface::Mail,
        "browser" => ActionSurface::Browser,
        _ => ActionSurface::Plugin,
    }
}

fn infer_surface_from_name(lower_title: &str, lower_kind: &str) -> ActionSurface {
    let combined = format!("{lower_kind} {lower_title}");
    if combined.contains("bash")
        || combined.contains("shell")
        || combined.contains("exec")
        || combined.contains("terminal")
    {
        ActionSurface::Shell
    } else if combined.contains("mail") || combined.contains("email") {
        ActionSurface::Mail
    } else if combined.contains("browser")
        || combined.contains("http")
        || combined.contains("fetch")
    {
        ActionSurface::Browser
    } else if combined.contains("sql") || combined.contains("database") || combined.contains("db_")
    {
        ActionSurface::Database
    } else if combined.contains("aws")
        || combined.contains("cloud")
        || combined.contains("deploy")
        || combined.contains("vercel")
    {
        ActionSurface::Cloud
    } else if combined.contains("spawn") || combined.contains("subagent") {
        ActionSurface::AgentSpawn
    } else if combined.contains("edit") || combined.contains("write") || combined.contains("file") {
        ActionSurface::FileWrite
    } else {
        ActionSurface::Plugin
    }
}

fn looks_external_or_prod_command(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    let tokens = [
        "curl ",
        "wget ",
        "ssh ",
        "scp ",
        "rsync ",
        "nc ",
        "netcat ",
        "git push",
        "npm publish",
        "cargo publish",
        "docker push",
        "kubectl ",
        "terraform apply",
        "terraform destroy",
        "aws ",
        "gcloud ",
        "az ",
        "gh pr merge",
        "gh release",
        "vercel ",
        "fly deploy",
        "psql ",
        "mysql ",
        "sudo ",
    ];
    tokens.iter().any(|needle| lower.contains(needle))
        || lower.contains("169.254.169.254")
        || lower.contains("metadata.google.internal")
        || lower.contains("docker.sock")
}

fn classify_command_reversibility(command: &str) -> Reversibility {
    let lower = command.to_ascii_lowercase();
    if lower.contains("rm -rf")
        || lower.contains("rm -fr")
        || lower.contains("mkfs")
        || lower.contains("wipefs")
        || lower.contains("dd ")
        || lower.contains("drop table")
        || lower.contains("drop database")
        || lower.contains("truncate ")
        || lower.contains("terraform destroy")
        || lower.contains("--force")
        || lower.contains(" -f ")
        || lower.contains("npm publish")
        || lower.contains("cargo publish")
        || lower.contains("gh release")
    {
        Reversibility::Irreversible
    } else if looks_external_or_prod_command(command) || lower.contains("rm ") {
        Reversibility::HardToReverse
    } else {
        Reversibility::Reversible
    }
}

fn looks_production_text(lower: &str) -> bool {
    [
        "prod", "publish", "deploy", "release", "payment", "charge", "refund", "transfer",
        "invoice", "billing", "stripe", "paypal", "checkout", "oauth", "send", "post", "delete",
        "drop",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn looks_irreversible_text(lower: &str) -> bool {
    [
        "delete",
        "destroy",
        "drop",
        "truncate",
        "publish",
        "charge",
        "transfer",
        "wire",
        "send",
        "purge",
        "terminate",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn is_sensitive_system_path(path: &str, workspace_root: Option<&Path>) -> bool {
    if is_sensitive_path_str(path) {
        return true;
    }
    let raw = Path::new(path);
    let resolved = if !raw.is_absolute() {
        workspace_root
            .map(|root| root.join(raw))
            .unwrap_or_else(|| raw.to_path_buf())
    } else {
        raw.to_path_buf()
    };
    if is_sensitive_path_str(&resolved.to_string_lossy()) {
        return true;
    }
    if let Ok(canon) = sikemux_process::files::real_path(&resolved) {
        if is_sensitive_path_str(&canon.to_string_lossy()) {
            return true;
        }
    } else if let Some(parent) = resolved.parent() {
        if let Ok(canon_parent) = sikemux_process::files::real_path(parent) {
            let joined = match resolved.file_name() {
                Some(name) => canon_parent.join(name),
                None => canon_parent,
            };
            if is_sensitive_path_str(&joined.to_string_lossy()) {
                return true;
            }
        }
    }
    false
}

fn is_sensitive_path_str(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with("/etc/")
        || lower.starts_with("/dev/")
        || lower.starts_with("/var/run/")
        || lower.contains("/.ssh/")
        || lower.contains("/.aws/")
        || lower.contains("/.gnupg/")
        || lower.contains("/.kube/")
        || lower.contains("~/.ssh")
        || lower.contains("~/.aws")
        || lower.contains("autonomy-policy")
        || lower.contains("org-policy")
        || lower.contains("action-mandates")
        || lower.contains("action-mandate-ledger")
        || lower.contains("summary-egress-policies")
        || lower.contains("sikemux-ee")
}

fn path_within(raw_path: &str, workspace_root: &Path) -> bool {
    let path = Path::new(raw_path);
    if !path.is_absolute() {
        return !raw_path.starts_with("..")
            && !raw_path.contains("/../")
            && !raw_path.starts_with('~');
    }
    if path.starts_with(workspace_root) {
        return true;
    }
    if let (Ok(canon_path), Ok(canon_root)) = (
        sikemux_process::files::real_path(path),
        sikemux_process::files::real_path(workspace_root),
    ) {
        return canon_path.starts_with(canon_root);
    }
    false
}

fn is_secret_field_name(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "password",
        "passcode",
        "pagekey",
        "page_key",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "private_key",
        "access_key",
        "authorization",
        "cookie",
        "credential",
        "passphrase",
        "session_key",
        "body",
        "html",
        "content",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub(crate) fn redact_text(raw: &str) -> String {
    scrub_pii(raw).text
}

fn redact_value(key: &str, value: &Value) -> Value {
    if is_secret_field_name(key) {
        return Value::String("<redacted>".to_owned());
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => Value::String(clip_chars(&redact_text(s), MAX_SUMMARY_STRING_CHARS)),
        Value::Array(items) => {
            let trimmed: Vec<Value> = items
                .iter()
                .take(4)
                .map(|item| match item {
                    Value::String(s) => Value::String(clip_chars(&redact_text(s), 64)),
                    Value::Number(_) | Value::Bool(_) | Value::Null => item.clone(),
                    _ => Value::String("<object>".to_owned()),
                })
                .collect();
            Value::Array(trimmed)
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map.iter().take(4) {
                out.insert(
                    k.clone(),
                    if is_secret_field_name(k) {
                        Value::String("<redacted>".to_owned())
                    } else if let Some(s) = v.as_str() {
                        Value::String(clip_chars(&redact_text(s), 80))
                    } else if v.is_boolean() || v.is_number() || v.is_null() {
                        v.clone()
                    } else {
                        Value::String("<nested>".to_owned())
                    },
                );
            }
            Value::Object(out)
        }
    }
}

pub(crate) fn redact_summary(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map.iter().take(MAX_SUMMARY_KEYS) {
                if k.starts_with('_') {
                    continue;
                }
                out.insert(k.clone(), redact_value(k, v));
            }
            Value::Object(out)
        }
        other => redact_value("value", other),
    }
}

pub(crate) fn clip_chars(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

fn slug_word(text: &str) -> String {
    let slug: String = text
        .chars()
        .take(32)
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    slug.trim_matches('_').to_owned()
}
