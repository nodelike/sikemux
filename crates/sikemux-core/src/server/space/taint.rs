use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_agents::sessions::asked::may_hold_secret;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

const MAX_SOURCES: usize = 16;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaintState {
    pub(crate) read_private: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) private_sources: Vec<String>,
    pub(crate) read_untrusted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) untrusted_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) allowed_origins: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) read_spaces: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) read_orgs: Vec<String>,
    #[serde(default)]
    pub(crate) read_personal_vault: bool,
    #[serde(default)]
    pub(crate) updated_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriteTarget<'a> {
    Personal,
    Space {
        space_id: &'a str,
        org_id: Option<&'a str>,
    },
    Project {
        org_id: Option<&'a str>,
    },
    Org {
        org_id: &'a str,
    },
}

impl TaintState {
    pub(crate) fn is_lethal_trifecta(&self) -> bool {
        self.read_private && self.read_untrusted
    }
}

#[derive(Default)]
pub(crate) struct TaintRegistry {
    sessions: Mutex<HashMap<String, TaintState>>,
}

impl TaintRegistry {
    pub(crate) fn mark_private(&self, agent_id: &str, source: &str) {
        if agent_id.is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        entry.read_private = true;
        if source.starts_with("vault:") {
            entry.read_personal_vault = true;
        }
        push_unique(&mut entry.private_sources, source);
        entry.updated_at = epoch_ms();
    }

    pub(crate) fn mark_space(&self, agent_id: &str, space_id: &str, org_id: Option<&str>) {
        if agent_id.is_empty() || space_id.trim().is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        push_unique(&mut entry.read_spaces, space_id);
        if let Some(org) = org_id {
            push_unique(&mut entry.read_orgs, org);
        }
        entry.updated_at = epoch_ms();
    }

    pub(crate) fn mark_org(&self, agent_id: &str, org_id: &str) {
        if agent_id.is_empty() || org_id.trim().is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        push_unique(&mut entry.read_orgs, org_id);
        entry.updated_at = epoch_ms();
    }

    /// Enforces airtight Home/Work and cross-space isolation on writes to Memory or Shared Space.
    pub(crate) fn check_space_boundary_write(
        &self,
        agent_id: Option<&str>,
        caller_space_id: Option<&str>,
        caller_org_id: Option<&str>,
        target: WriteTarget<'_>,
    ) -> Result<(), String> {
        let state = agent_id.map(|id| self.state(id)).unwrap_or_default();
        let mut orgs: Vec<&str> = state.read_orgs.iter().map(String::as_str).collect();
        if let Some(org) = caller_org_id.filter(|org| !org.is_empty()) {
            if !orgs.contains(&org) {
                orgs.push(org);
            }
        }
        let has_personal_private = state.read_private || state.read_personal_vault;
        match target {
            WriteTarget::Personal => {
                if !orgs.is_empty() {
                    return Err(format!(
                        "Home/Work boundary guard refused write to personal scope: session holds work org context ({}).",
                        orgs.join(", ")
                    ));
                }
            }
            WriteTarget::Space { space_id, org_id } => {
                if caller_space_id.is_some_and(|caller| caller != space_id) {
                    return Err(
                        "Cross-space write refused: read-only space overlap never permits writing into another space."
                            .into(),
                    );
                }
                match org_id {
                    None => {
                        if !orgs.is_empty() {
                            return Err(format!(
                                "Home/Work boundary guard refused write to personal space '{space_id}': session holds work org context ({}).",
                                orgs.join(", ")
                            ));
                        }
                    }
                    Some(target_org) => {
                        if has_personal_private {
                            return Err(format!(
                                "Home/Work boundary guard refused write to org-bound space '{space_id}': session read private personal or vault data ({}). Ask the person to approve promoting it.",
                                state.private_sources.join(", ")
                            ));
                        }
                        if let Some(other_org) = orgs.iter().find(|org| **org != target_org) {
                            return Err(format!(
                                "Org boundary guard refused write to space '{space_id}' (org {target_org}) from session holding org {other_org} context."
                            ));
                        }
                    }
                }
                if let Some(other_space) = state
                    .read_spaces
                    .iter()
                    .find(|read_space| read_space.as_str() != space_id)
                {
                    return Err(format!(
                        "Space boundary guard paused write to space '{space_id}': session read context from another space ('{other_space}'). Ask the person to approve promoting it."
                    ));
                }
            }
            WriteTarget::Project { org_id } => match org_id {
                None => {
                    if !state.read_orgs.is_empty() {
                        return Err(format!(
                            "Home/Work boundary guard refused write to non-org project: session read work org data ({}).",
                            state.read_orgs.join(", ")
                        ));
                    }
                }
                Some(target_org) => {
                    if has_personal_private {
                        return Err(format!(
                            "Home/Work boundary guard refused write to org-shared project: session read private personal or vault data ({}). Ask the person to approve promoting it.",
                            state.private_sources.join(", ")
                        ));
                    }
                    if let Some(other_org) = orgs.iter().find(|org| **org != target_org) {
                        return Err(format!(
                            "Org boundary guard refused cross-org write into {target_org} from session holding {other_org} context."
                        ));
                    }
                }
            },
            WriteTarget::Org { org_id: target_org } => {
                if has_personal_private {
                    return Err(format!(
                        "Home/Work boundary guard refused write to org '{target_org}': session read private personal or vault data ({}). Ask the person to approve promoting it.",
                        state.private_sources.join(", ")
                    ));
                }
                if let Some(other_org) = orgs.iter().find(|org| **org != target_org) {
                    return Err(format!(
                        "Org boundary guard refused cross-org write into {target_org} from session holding {other_org} context."
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn mark_untrusted(&self, agent_id: &str, source: &str) {
        if agent_id.is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        entry.read_untrusted = true;
        push_unique(&mut entry.untrusted_sources, source);
        entry.updated_at = epoch_ms();
    }

    pub(crate) fn state(&self, agent_id: &str) -> TaintState {
        if agent_id.is_empty() {
            return TaintState::default();
        }
        self.sessions
            .locked()
            .get(agent_id)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn clear(&self, agent_id: &str) {
        if agent_id.is_empty() {
            return;
        }
        self.sessions.locked().remove(agent_id);
    }

    pub(crate) fn record_clean_origin(&self, agent_id: &str, url: &str) {
        if agent_id.is_empty() {
            return;
        }
        let Some(origin) = external_origin(url) else {
            return;
        };
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        if entry.read_untrusted {
            return;
        }
        push_unique(&mut entry.allowed_origins, &origin);
        entry.updated_at = epoch_ms();
    }

    pub(crate) fn allow_origin(&self, agent_id: &str, url: &str) {
        if agent_id.is_empty() {
            return;
        }
        let Some(origin) = external_origin(url) else {
            return;
        };
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        push_unique(&mut entry.allowed_origins, &origin);
        entry.updated_at = epoch_ms();
    }

    pub(crate) fn allow_origins_in_text(&self, agent_id: &str, text: &str) {
        if agent_id.is_empty() || text.is_empty() {
            return;
        }
        for token in text.split_whitespace() {
            let trimmed = token.trim_matches(|ch: char| {
                matches!(
                    ch,
                    '<' | '>'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '"'
                        | '\''
                        | '`'
                        | ','
                        | '.'
                        | ';'
                        | ':'
                        | '!'
                        | '?'
                )
            });
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                self.allow_origin(agent_id, trimmed);
            }
        }
    }

    pub(crate) fn check_navigate(&self, agent_id: &str, url: &str) -> Result<(), String> {
        let Some(origin) = external_origin(url) else {
            return Ok(());
        };
        let state = self.state(agent_id);
        if !state.is_lethal_trifecta() {
            return Ok(());
        }
        if state
            .allowed_origins
            .iter()
            .any(|allowed| allowed == &origin)
        {
            return Ok(());
        }
        self.check_egress(agent_id, &format!("external URL `{url}`"))
    }

    pub(crate) fn check_egress(&self, agent_id: &str, target: &str) -> Result<(), String> {
        let state = self.state(agent_id);
        if state.is_lethal_trifecta() {
            return Err(format!(
                "Blocked by Lethal-Trifecta egress taint: session read private data ({}) and untrusted input ({}). Unapproved egress to {target} requires explicit LocalPerson approval via ask.",
                state.private_sources.join(", "),
                state.untrusted_sources.join(", "),
            ));
        }
        Ok(())
    }

    pub(crate) fn check_shared_promotion(
        &self,
        agent_id: Option<&str>,
        payload_text: &str,
        redacted_text: &str,
        scope_label: &str,
        is_known_page: impl Fn(&str) -> bool,
    ) -> Result<(), String> {
        let scrubbed = strip_verified_page_ids(payload_text, is_known_page);
        if may_hold_secret(&scrubbed) || redacted_text != payload_text {
            return Err(format!(
                "Write-Promotion Gate refused write to {scope_label} space: payload appears to contain a secret or credential."
            ));
        }
        if let Some(agent_id) = agent_id {
            let state = self.state(agent_id);
            if state.read_private {
                return Err(format!(
                    "Write-Promotion Gate paused write to {scope_label} space: this session read private data ({}). Ask the person to approve promoting it.",
                    state.private_sources.join(", ")
                ));
            }
        }
        Ok(())
    }
}

fn strip_verified_page_ids<'a>(
    text: &'a str,
    is_known_page: impl Fn(&str) -> bool,
) -> std::borrow::Cow<'a, str> {
    let bytes = text.as_bytes();
    let mut out: Option<String> = None;
    let mut last = 0usize;
    let mut i = 0usize;
    while let Some(&byte) = bytes.get(i) {
        if byte.is_ascii_alphanumeric() {
            let start = i;
            while bytes.get(i).is_some_and(u8::is_ascii_alphanumeric) {
                i += 1;
            }
            if let Some(token) = text.get(start..i) {
                if crate::pages::is_page_id(token) && is_known_page(token) {
                    let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
                    if let Some(prefix) = text.get(last..start) {
                        buf.push_str(prefix);
                    }
                    buf.push_str("sikemux_page");
                    last = i;
                }
            }
        } else {
            i += 1;
        }
    }
    match out {
        Some(mut buf) => {
            if let Some(tail) = text.get(last..) {
                buf.push_str(tail);
            }
            std::borrow::Cow::Owned(buf)
        }
        None => std::borrow::Cow::Borrowed(text),
    }
}

fn push_unique(list: &mut Vec<String>, source: &str) {
    let trimmed = source.trim();
    if trimmed.is_empty() || list.iter().any(|existing| existing == trimmed) {
        return;
    }
    if list.len() >= MAX_SOURCES {
        list.remove(0);
    }
    list.push(trimmed.to_owned());
}

pub(crate) fn external_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if matches!(
        url.host_str(),
        None | Some("localhost" | "127.0.0.1" | "::1" | "[::1]")
    ) {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    (origin != "null").then_some(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_promotion_allows_verified_page_ids_and_blocks_real_hex_secrets() {
        let taint = TaintRegistry::default();
        let page_id = "57f0594306a34868861e251df7628030";
        let unknown_hex = "9f4c12ab83de7650123456789abcdef0";
        let known = |id: &str| id == page_id;

        let artifact_payload = format!(
            r#"{{"artifactId":"{page_id}","summary":"Live Browser Tab Streaming to Mobile"}}"#
        );
        assert!(taint
            .check_shared_promotion(None, &artifact_payload, &artifact_payload, "project", known)
            .is_ok());

        let path_payload = format!(r#"{{"ref":"pages/{page_id}.html"}}"#);
        assert!(taint
            .check_shared_promotion(None, &path_payload, &path_payload, "project", known)
            .is_ok());

        let secret_payload = format!(r#"{{"apiKeyRef":"{unknown_hex}"}}"#);
        assert!(taint
            .check_shared_promotion(None, &secret_payload, &secret_payload, "project", known)
            .is_err());

        let mixed_payload = format!(r#"{{"artifactId":"{page_id}","leaked":"{unknown_hex}"}}"#);
        assert!(taint
            .check_shared_promotion(None, &mixed_payload, &mixed_payload, "project", known)
            .is_err());
    }

    #[test]
    fn home_work_boundary_blocks_org_to_personal_and_personal_vault_to_org() {
        let taint = TaintRegistry::default();

        // Work org caller cannot write into personal space or personal global scope.
        assert!(taint
            .check_space_boundary_write(
                Some("work-chief"),
                Some("work"),
                Some("org-acme"),
                WriteTarget::Personal,
            )
            .is_err());
        assert!(taint
            .check_space_boundary_write(
                Some("work-chief"),
                Some("work"),
                Some("org-acme"),
                WriteTarget::Space {
                    space_id: "personal",
                    org_id: None,
                },
            )
            .is_err());

        // Session tainted by reading org data cannot write into personal space even from personal space.
        taint.mark_org("leaky-agent", "org-acme");
        assert!(taint
            .check_space_boundary_write(
                Some("leaky-agent"),
                Some("personal"),
                None,
                WriteTarget::Space {
                    space_id: "personal",
                    org_id: None,
                },
            )
            .is_err());

        // Session tainted by personal vault cannot write into work org space or org scope.
        taint.mark_private("home-agent", "vault:passport");
        assert!(taint.state("home-agent").read_personal_vault);
        assert!(taint
            .check_space_boundary_write(
                Some("home-agent"),
                Some("work"),
                Some("org-acme"),
                WriteTarget::Space {
                    space_id: "work",
                    org_id: Some("org-acme"),
                },
            )
            .is_err());
        assert!(taint
            .check_space_boundary_write(
                Some("home-agent"),
                Some("work"),
                Some("org-acme"),
                WriteTarget::Org { org_id: "org-acme" },
            )
            .is_err());

        // Opt-in overlap read from personal into work blocks unapproved writes into work space.
        taint.mark_space("overlap-agent", "personal", None);
        assert!(taint
            .check_space_boundary_write(
                Some("overlap-agent"),
                Some("work"),
                Some("org-acme"),
                WriteTarget::Space {
                    space_id: "work",
                    org_id: Some("org-acme"),
                },
            )
            .is_err());

        // Clean same-space writes succeed.
        assert!(taint
            .check_space_boundary_write(
                Some("clean-home"),
                Some("personal"),
                None,
                WriteTarget::Space {
                    space_id: "personal",
                    org_id: None,
                },
            )
            .is_ok());
        assert!(taint
            .check_space_boundary_write(
                Some("clean-work"),
                Some("work"),
                Some("org-acme"),
                WriteTarget::Space {
                    space_id: "work",
                    org_id: Some("org-acme"),
                },
            )
            .is_ok());
    }
}
