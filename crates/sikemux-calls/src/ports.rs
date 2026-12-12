use serde::{Deserialize, Serialize};
use sikemux_wire::protocol::SessionId;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PortOwner {
    Terminal {
        session_id: SessionId,
        #[serde(skip_serializing_if = "Option::is_none")]
        pane_id: Option<String>,
    },
    Task {
        session_id: SessionId,
        execution_id: String,
        task_id: String,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
    Agent {
        agent_id: String,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
}

impl PortOwner {
    pub fn started_by(&self, agent_id: &str) -> bool {
        match self {
            PortOwner::Agent {
                agent_id: owner, ..
            } => owner == agent_id,
            PortOwner::Task {
                agent_id: owner, ..
            } => owner.as_deref() == Some(agent_id),
            PortOwner::Terminal { .. } => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListeningPort {
    pub port: u16,
    pub address: String,
    pub pid: u32,
    pub process: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub owner: PortOwner,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPort {
    #[serde(flatten)]
    pub listening: ListeningPort,
    pub url: String,
    pub preview: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct PortsParams {
    pub project: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutPort {
    pub name: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutAbout {
    pub name: String,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_port: Option<u16>,
    pub ports: Vec<CheckoutPort>,
    pub main_ports: Vec<(String, u16)>,
    pub env: Vec<(String, String)>,
}

#[derive(Serialize, Deserialize)]
pub struct CheckoutParams {
    pub cwd: PathBuf,
}

impl CheckoutAbout {
    pub fn unnamed(&self) -> Option<(u16, u16)> {
        let block = sikemux_corekit::tasks::checkout::MAX_PORT_NAMES as u16;
        let first = self.first_port?;
        let next = first + self.ports.len() as u16;
        (next < first + block).then_some((next, first + block - 1))
    }
}
