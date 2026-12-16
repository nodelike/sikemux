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
