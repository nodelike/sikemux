use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RoomPostKind {
    #[default]
    Note,
    Finding,
    Question,
    Claim,
    Handoff,
    Hold,
    Result,
    #[serde(other)]
    Unknown,
}

impl RoomPostKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Finding => "finding",
            Self::Question => "question",
            Self::Claim => "claim",
            Self::Handoff => "handoff",
            Self::Hold => "hold",
            Self::Result => "result",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "note" => Some(Self::Note),
            "finding" => Some(Self::Finding),
            "question" => Some(Self::Question),
            "claim" => Some(Self::Claim),
            "handoff" => Some(Self::Handoff),
            "hold" => Some(Self::Hold),
            "result" => Some(Self::Result),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RoomProvenance {
    Person,
    Agent,
    CoreVerified,
    #[serde(other)]
    Unknown,
}

impl RoomProvenance {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Agent => "agent",
            Self::CoreVerified => "coreVerified",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "person" => Some(Self::Person),
            "agent" => Some(Self::Agent),
            "coreverified" | "core_verified" | "verified" => Some(Self::CoreVerified),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomArtifact {
    pub id: String,
    pub name: String,
    pub path: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    pub sha256: String,
    pub created_at: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RoomOrigin {
    #[default]
    Local,
    Teammate,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RoomScope {
    #[default]
    Personal,
    Team {
        #[serde(rename = "orgId")]
        org_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "repoHash")]
        repo_hash: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CallerEnvelope {
    LocalPerson,
    Teammate {
        #[serde(rename = "personId")]
        person_id: String,
        #[serde(rename = "hostId")]
        host_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "orgId")]
        org_id: Option<String>,
    },
    Agent {
        #[serde(rename = "agentId")]
        agent_id: String,
        #[serde(rename = "hostId")]
        host_id: String,
    },
    OrgAgent {
        #[serde(rename = "agentId")]
        agent_id: String,
        #[serde(rename = "hostId")]
        host_id: String,
        #[serde(rename = "orgId")]
        org_id: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReceiptTier {
    #[default]
    MemberHost,
    OrgVerified,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedMetric {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<u64>,
    pub topic: String,
    pub metric: String,
    pub value: f64,
    pub verified: bool,
    pub provenance: RoomProvenance,
    #[serde(default)]
    pub tier: ReceiptTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomPost {
    pub id: String,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causal_id: Option<String>,
    pub topic: String,
    pub at: u64,
    pub kind: RoomPostKind,
    pub provenance: RoomProvenance,
    #[serde(default)]
    pub origin: RoomOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<CallerEnvelope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    pub author_name: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<RoomArtifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<VerifiedMetric>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomScoreboard {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_commit: Option<String>,
    #[serde(default)]
    pub ci_failures: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ci_summary: Vec<String>,
    #[serde(default)]
    pub commits: u32,
    #[serde(default)]
    pub reverts: u32,
    #[serde(default)]
    pub spend_usd: f64,
    #[serde(default)]
    pub person_calls: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verified_metrics: Vec<VerifiedMetric>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RoomPostKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<RoomProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomSummary {
    pub topic: String,
    #[serde(default)]
    pub scope: RoomScope,
    #[serde(default)]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_paused_reason: Option<String>,
    pub post_count: u64,
    pub artifact_count: u64,
    pub latest_seq: u64,
    pub latest_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_kind: Option<RoomPostKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_provenance: Option<RoomProvenance>,
    pub subscribers: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoreboard: Option<RoomScoreboard>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomFeed {
    pub project: String,
    pub topic: String,
    #[serde(default)]
    pub scope: RoomScope,
    #[serde(default)]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_paused_reason: Option<String>,
    pub latest_seq: u64,
    pub latest_at: u64,
    pub posts: Vec<RoomPost>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<RoomArtifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoreboard: Option<RoomScoreboard>,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomArtifactData {
    pub artifact: RoomArtifact,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base64: Option<String>,
    #[serde(default)]
    pub truncated: bool,
}
