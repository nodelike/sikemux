use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotificationKind {
    Permission,
    Input,
    Finished,
    Problem,
    Pairing,
    Clear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotificationChannel {
    NeedsYou,
    Finished,
    Problems,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotificationCategory {
    Permission,
    NeedsYou,
    Finished,
    Problem,
}

impl NotificationKind {
    pub fn channel(self) -> Option<NotificationChannel> {
        match self {
            Self::Permission | Self::Input | Self::Pairing => Some(NotificationChannel::NeedsYou),
            Self::Finished => Some(NotificationChannel::Finished),
            Self::Problem => Some(NotificationChannel::Problems),
            Self::Clear => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationCard {
    pub v: u8,
    pub kind: NotificationKind,
    pub channel: Option<NotificationChannel>,
    pub category: Option<NotificationCategory>,
    pub collapse_id: String,
    pub thread: String,
    pub host_key: String,
    pub host_name: String,
    pub agent_id: String,
    pub provider: String,
    pub chat_title: Option<String>,
    pub title: String,
    pub body: String,
    pub detail: Option<String>,
    pub url: String,
    pub request_id: Option<String>,
    pub allow_option_id: Option<String>,
    pub reject_option_id: Option<String>,
    pub at: u64,
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<NotificationOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shed_org_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationOption {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityGlance {
    pub needed: u32,
    pub working: u32,
    pub done: u32,
    pub rows: Vec<ActivityRow>,
    pub more: u32,
    pub projects: Vec<ActivityProject>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityRow {
    pub agent_id: String,
    pub cli: String,
    pub title: String,
    pub name: Option<String>,
    pub team_working: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityProject {
    pub name: String,
    pub working: u32,
}

impl ActivityGlance {
    pub const ROWS: usize = 3;
    pub const PROJECTS: usize = 2;

    pub fn active(&self) -> bool {
        self.needed > 0 || self.working > 0
    }

    pub fn of(inbox: &crate::inbox::Inbox) -> Self {
        use sikemux_wire::protocol::AgentGroup;
        let shown: Vec<_> = (inbox.agents.iter())
            .filter(|agent| agent.settled_at.is_none())
            .collect();
        let remote: Vec<_> = (inbox.remote_agents.iter())
            .filter(|remote| remote.reachable)
            .collect();
        let mut units: Vec<Vec<&crate::inbox::AgentShown>> = Vec::new();
        let mut unit_of: std::collections::HashMap<&str, usize> = Default::default();
        let agents = (shown.iter().copied()).chain(remote.iter().map(|worker| &worker.shown));
        for agent in agents {
            let at = match agent.lead.as_deref().and_then(|lead| unit_of.get(lead)) {
                Some(&at) => at,
                None => {
                    units.push(Vec::new());
                    units.len() - 1
                }
            };
            if let Some(unit) = units.get_mut(at) {
                unit.push(agent);
            }
            unit_of.insert(&agent.agent_id, at);
        }
        let shown: Vec<_> = (shown.into_iter())
            .chain(remote.iter().map(|worker| &worker.shown))
            .collect();
        let needing: Vec<ActivityRow> = (units.iter())
            .filter_map(|unit| {
                let asking = unit
                    .iter()
                    .find(|agent| agent.group == AgentGroup::Blocked)?;
                let lead = unit.first()?;
                let team_working = (unit.iter().skip(1))
                    .filter(|agent| agent.group == AgentGroup::Working)
                    .count();
                Some(ActivityRow {
                    agent_id: asking.agent_id.clone(),
                    cli: lead.cli.clone(),
                    title: lead.title.clone(),
                    name: lead.name.clone(),
                    team_working: u32::try_from(team_working).unwrap_or(u32::MAX),
                })
            })
            .collect();
        let mut projects: Vec<ActivityProject> = Vec::new();
        if needing.is_empty() {
            for agent in shown
                .iter()
                .filter(|agent| agent.group == AgentGroup::Working)
            {
                let name = agent.project_name.clone().unwrap_or_default();
                match projects.iter_mut().find(|project| project.name == name) {
                    Some(project) => project.working += 1,
                    None => projects.push(ActivityProject { name, working: 1 }),
                }
            }
            projects.truncate(Self::PROJECTS);
        }
        let more = needing.len().saturating_sub(Self::ROWS);
        let small = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
        Self {
            needed: small(needing.len()),
            working: small(inbox.working),
            done: small(
                shown
                    .iter()
                    .filter(|agent| agent.group == AgentGroup::Done)
                    .count(),
            ),
            rows: needing.into_iter().take(Self::ROWS).collect(),
            more: small(more),
            projects,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v18_notification_card_deserializes_without_work_deep_links_and_omits_none() {
        let v18 = r#"{
            "v": 1,
            "kind": "input",
            "channel": "needs-you",
            "category": "needs-you",
            "collapseId": "call-1",
            "thread": "proj-1",
            "hostKey": "host-abc",
            "hostName": "MacBook",
            "agentId": "agent-1",
            "provider": "claude",
            "chatTitle": null,
            "title": "Need decision",
            "body": "Approve vendor quote?",
            "detail": null,
            "url": "sikemux://call/call-1",
            "requestId": null,
            "allowOptionId": null,
            "rejectOptionId": null,
            "at": 1700000000000,
            "expiresAt": 1700003600000,
            "callId": "call-1"
        }"#;
        let card: NotificationCard = serde_json::from_str(v18).unwrap();
        assert_eq!(card.v, 1);
        assert_eq!(card.kind, NotificationKind::Input);
        assert_eq!(card.work_id, None);
        assert_eq!(card.project, None);
        assert_eq!(card.run_id, None);
        assert_eq!(card.trust_tier, None);
        assert_eq!(card.shed_org_id, None);

        let wire = serde_json::to_string(&card).unwrap();
        for key in ["workId", "project", "runId", "trustTier", "shedOrgId"] {
            assert!(!wire.contains(key), "v18-empty card must omit {key}");
        }
    }

    #[test]
    fn notification_card_work_deep_link_fields_round_trip() {
        let card = NotificationCard {
            v: 1,
            kind: NotificationKind::Input,
            channel: Some(NotificationChannel::NeedsYou),
            category: Some(NotificationCategory::NeedsYou),
            collapse_id: "call-42".to_owned(),
            thread: "work-42".to_owned(),
            host_key: "shed-key".to_owned(),
            host_name: "Org Shed".to_owned(),
            agent_id: "agent-9".to_owned(),
            provider: "claude".to_owned(),
            chat_title: None,
            title: "Production gate".to_owned(),
            body: "Promote release?".to_owned(),
            detail: None,
            url: "sikemux://work/42".to_owned(),
            request_id: None,
            allow_option_id: None,
            reject_option_id: None,
            at: 1_700_000_000_000,
            expires_at: 1_700_003_600_000,
            call_id: Some("call-42".to_owned()),
            options: Vec::new(),
            work_id: Some(42),
            project: Some("/org/ops".to_owned()),
            run_id: Some("run-7".to_owned()),
            trust_tier: Some("production".to_owned()),
            shed_org_id: Some("org-acme".to_owned()),
        };
        let encoded = serde_json::to_string(&card).unwrap();
        assert!(encoded.contains("\"workId\":42"));
        assert!(encoded.contains("\"trustTier\":\"production\""));
        assert!(encoded.contains("\"shedOrgId\":\"org-acme\""));
        let decoded: NotificationCard = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, card);
    }
}
