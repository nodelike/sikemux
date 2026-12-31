use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallState {
    Open,
    Answered,
    Closed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallAsker {
    pub agent_id: String,
    pub name: String,
    pub cli: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chief: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallEvidence {
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallPage {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallUpdateState {
    Replied,
    Updating,
    Updated,
    StoppedWithoutUpdate,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallUpdating {
    pub state: CallUpdateState,
    pub agent: CallAsker,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallLink {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallTab {
    pub agent_id: String,
    pub tab_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum CallFront {
    Tab {
        agent_id: String,
        tab_id: String,
        title: String,
        url: String,
    },
    Simulator {
        agent_id: String,
        device: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        named: bool,
    },
}

impl CallFront {
    pub fn agent_id(&self) -> &str {
        match self {
            Self::Tab { agent_id, .. } | Self::Simulator { agent_id, .. } => agent_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum CallOpened {
    File {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
        first: u32,
        excerpt: String,
    },
    Diff {
        checkout: String,
        files: Vec<CallChangedFile>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallChangedFile {
    pub path: String,
    pub change: CallChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallChange {
    Added,
    Modified,
    Deleted,
    Renamed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallPlace {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallBrief {
    pub tried: String,
    pub shows: String,
    pub cannot_undo: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum CallClient {
    App,
    Device {
        id: String,
    },
    Chat,
    Teammate {
        member: String,
        name: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallForwarded {
    pub to: crate::teammates::Teammate,
    pub org: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub at: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queued: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallAnswer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    /// Field names edited inline by the person during Edit & Approve (audit trail).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edited_fields: Vec<String>,
    pub by: CallClient,
    pub at: u64,
    pub waited_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallResult {
    Heard,
    Shipped,
    NotShipped,
    Failed,
    MayHaveRun,
    HandedBack,
    Withdrawn,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallOutcome {
    pub result: CallResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healthy: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub roll_back: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<CallWhy>,
    pub at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallWhy {
    Restarted,
    TakenBack,
    #[serde(other)]
    Unknown,
}

/// Where a work request the person sent a teammate stands, as that teammate last said.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkStage {
    Accepted,
    Declined,
    Done,
    #[serde(other)]
    Unknown,
}

/// What a call about a teammate's work request is, beyond its words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum CallWork {
    /// A teammate asks for work: the person hands it to @Chief or declines it.
    Request {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_agent: Option<String>,
    },
    /// What a teammate did with a request the person sent them.
    Status {
        stage: WorkStage,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<u64>,
    },
    #[serde(other)]
    Unknown,
}

/// Whether a recipient on an outbound approval is internal to the org/account or external.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalRecipientScope {
    Internal,
    External,
    #[serde(other)]
    Unknown,
}

/// Delivery header role for a recipient on an outbound approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalRecipientRole {
    To,
    Cc,
    Bcc,
    #[serde(other)]
    Unknown,
}

/// One classified recipient surfaced on an outbound approval card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRecipient {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    pub role: ApprovalRecipientRole,
    pub scope: ApprovalRecipientScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_name: Option<String>,
}

/// One attachment summary surfaced on an outbound approval card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalAttachment {
    pub filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

/// Optional warning slot populated when an approval originates from a tainted session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalTaintedEgress {
    pub badge: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub private_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untrusted_sources: Vec<String>,
}

/// Rich structured preview for an approval call (full resolved email/draft body, classified
/// recipients, attachments, optional tainted-egress badge, editable fields, and batch key).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalPreview {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_badge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub body_truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recipients: Vec<ApprovalRecipient>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ApprovalAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tainted_egress: Option<ApprovalTaintedEgress>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub editable_fields: Vec<String>,
    /// Homogeneous batch key shared by pending approvals eligible for one-click Batch Approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_group_key: Option<String>,
}

/// Inline edits submitted alongside an approval decision (Edit & Approve).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalEdits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cc: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bcc: Option<Vec<String>>,
    /// Generic scalar text edits for editable non-mail fields (e.g. `text`, `title`, `message`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub fields: std::collections::BTreeMap<String, String>,
    /// Explicit human confirmation required if an inline edit introduces a brand-new external
    /// recipient domain that was not part of the original approval proposal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_external_recipients: bool,
}

impl ApprovalEdits {
    pub fn is_empty(&self) -> bool {
        self.subject.is_none()
            && self.body.is_none()
            && self.to.is_none()
            && self.cc.is_none()
            && self.bcc.is_none()
            && self.fields.is_empty()
    }

    pub fn edited_field_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        if self.subject.is_some() {
            names.push("subject".to_owned());
        }
        if self.body.is_some() {
            names.push("body".to_owned());
        }
        if self.to.is_some() {
            names.push("to".to_owned());
        }
        if self.cc.is_some() {
            names.push("cc".to_owned());
        }
        if self.bcc.is_some() {
            names.push("bcc".to_owned());
        }
        for key in self.fields.keys() {
            if !names.contains(key) {
                names.push(key.clone());
            }
        }
        names
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BatchApprovalDecision {
    Approve,
    Decline,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchAnswerCallsParams {
    pub ids: Vec<String>,
    pub decision: BatchApprovalDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_push: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchAnswerCallItemResult {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchAnswerCallsResult {
    pub decision: BatchApprovalDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_group_key: Option<String>,
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub items: Vec<BatchAnswerCallItemResult>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonCall {
    pub id: String,
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub asker: CallAsker,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joined: Vec<CallAsker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<CallAsker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_person: Option<crate::teammates::Teammate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded: Option<CallForwarded>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returned_by: Option<crate::teammates::Teammate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<CallPage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_pages: Vec<CallPage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shown_in: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<CallLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<CallTab>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front: Option<CallFront>,
    pub question: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub headline: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assumption: Option<String>,
    pub options: Vec<CallOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub against: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<CallEvidence>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opened: Vec<CallOpened>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<CallBrief>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<CallPlace>,
    pub can_hand_back: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multi: bool,
    pub raised_at: u64,
    pub state: CallState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<CallAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<CallOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<crate::proof::ProofBadge>,
    #[serde(
        default,
        skip_serializing_if = "crate::attention::AttentionLane::is_immediate"
    )]
    pub lane: crate::attention::AttentionLane,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck_release_at: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outbound_hold: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<CallWork>,
    /// Board task number this ask is linked to (Plane 2 -> Plane 1 linkage).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
    /// Optional work identifier this ask is linked to (e.g. `"#7"` or external work ref).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    /// Structured org project-request metadata when this ask surfaces an incoming org
    /// project request for authorized approvers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_project_request: Option<crate::org_catalog::OrgProjectRequestCall>,
    /// Rich structured preview for approval calls (full email/draft preview, internal/external
    /// recipients, attachments, optional tainted-egress warning, editable fields, and batch key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_preview: Option<ApprovalPreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updating: Option<CallUpdating>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replied_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

impl PersonCall {
    pub fn name(&self) -> &str {
        (self.title.as_deref())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or(&self.headline)
    }

    /// The question with what led to it and the case against, for readers that show no parts.
    pub fn whole_text(&self) -> String {
        [
            Some(&self.question),
            self.context.as_ref(),
            self.against.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n\n")
    }

    pub fn desk(&self) -> &str {
        (self.shown_in.first()).unwrap_or(&self.asker.agent_id)
    }

    pub fn pages(&self) -> impl Iterator<Item = &CallPage> {
        self.page.iter().chain(&self.more_pages)
    }

    pub fn snoozed(&self) -> bool {
        self.state == CallState::Open && self.snoozed_until.is_some()
    }

    pub fn is_forwarded(&self) -> bool {
        self.state == CallState::Open && self.forwarded.is_some()
    }

    pub fn is_updating(&self) -> bool {
        self.state == CallState::Open
            && matches!(
                self.updating,
                Some(CallUpdating {
                    state: CallUpdateState::Updating,
                    ..
                })
            )
    }

    pub fn waits_on_person(&self) -> bool {
        self.state == CallState::Open
            && !self.snoozed()
            && !self.is_forwarded()
            && !self.is_updating()
    }

    pub fn is_from_teammate(&self) -> bool {
        self.from_person.is_some()
    }

    /// Whether a teammate asks for work here, to be taken on, investigated, or discarded.
    pub fn is_work_request(&self) -> bool {
        matches!(self.work, Some(CallWork::Request { .. }))
    }

    /// Whether this ask surfaces an incoming org project request for approver triage.
    pub fn is_org_project_request(&self) -> bool {
        self.org_project_request.is_some()
    }

    /// Whether this only tells the person something a teammate did or shared. It is marked seen,
    /// and nobody would hear words written back.
    pub fn is_notice(&self) -> bool {
        let share = self.from_person.is_some()
            && self.asker.agent_id.is_empty()
            && matches!(self.options.as_slice(), [only] if only.id == "seen");
        share || (self.work.is_some() && !self.is_work_request())
    }

    /// Whether an option settles this at once, so words alone are never its answer.
    pub fn settles_on_a_pick(&self) -> bool {
        self.work.is_some() || self.org_project_request.is_some() || self.is_notice()
    }

    pub fn can_forward(&self) -> bool {
        self.state == CallState::Open
            && self.tab.is_none()
            && self.from_person.is_none()
            && self.forwarded.is_none()
            && self.org_project_request.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnswerCallParams {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fine: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_push: bool,
    /// Whether the human expanded attached evidence/diff before answering (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_expanded: Option<bool>,
    /// Optional inline field edits submitted together with an approval choice (Edit & Approve).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_fields: Option<ApprovalEdits>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallParams {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnoozeCallParams {
    pub id: String,
    /// Unix ms; `None` unsnoozes immediately.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
}

pub fn option_letter(index: usize) -> char {
    char::from(b'A' + (index % 26) as u8)
}

pub fn strip_option_prefix(index: usize, label: &str) -> &str {
    let trimmed = label.trim();
    let candidate = strip_option_word(trimmed).unwrap_or(trimmed);
    let Some(after_marker) = strip_option_marker(index, candidate) else {
        return trimmed;
    };
    let Some(after_sep) = strip_option_separator(after_marker) else {
        return trimmed;
    };
    let rest = after_sep.trim_start();
    if rest.is_empty() {
        trimmed
    } else {
        rest
    }
}

fn strip_option_word(s: &str) -> Option<&str> {
    let (head, tail) = s.split_at_checked("option".len())?;
    if !head.eq_ignore_ascii_case("option") {
        return None;
    }
    tail.starts_with(char::is_whitespace)
        .then(|| tail.trim_start())
}

fn strip_option_marker(index: usize, s: &str) -> Option<&str> {
    let letter = option_letter(index);
    let mut chars = s.chars();
    if let Some(first) = chars.next() {
        if first.is_ascii_alphabetic() && first.eq_ignore_ascii_case(&letter) {
            return Some(chars.as_str());
        }
    }
    let number = (index + 1).to_string();
    if let Some(rest) = s.strip_prefix(&number) {
        if !rest.starts_with(|c: char| c.is_ascii_digit()) {
            return Some(rest);
        }
    }
    None
}

fn strip_option_separator(s: &str) -> Option<&str> {
    if let Some(rest) = s.trim_start().strip_prefix('·') {
        return Some(rest);
    }
    if let Some(rest) = s
        .strip_prefix('.')
        .or_else(|| s.strip_prefix(')'))
        .or_else(|| s.strip_prefix(':'))
    {
        return rest.starts_with(char::is_whitespace).then_some(rest);
    }
    if s.starts_with(char::is_whitespace) {
        let trimmed = s.trim_start();
        if let Some(rest) = trimmed
            .strip_prefix('-')
            .or_else(|| trimmed.strip_prefix('—'))
            .or_else(|| trimmed.strip_prefix('–'))
        {
            return rest.starts_with(char::is_whitespace).then_some(rest);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_option_prefix_removes_matching_prefixes_and_preserves_ordinary_labels() {
        assert_eq!(strip_option_prefix(0, "A · Drop icons"), "Drop icons");
        assert_eq!(strip_option_prefix(0, "A ·Drop icons"), "Drop icons");
        assert_eq!(strip_option_prefix(0, "a · Drop icons"), "Drop icons");
        assert_eq!(strip_option_prefix(1, "B. Group by host"), "Group by host");
        assert_eq!(strip_option_prefix(2, "C) Flat list"), "Flat list");
        assert_eq!(strip_option_prefix(0, "Option A: Keep"), "Keep");
        assert_eq!(strip_option_prefix(0, "Option A · Keep"), "Keep");
        assert_eq!(strip_option_prefix(1, "Option B. Group"), "Group");
        assert_eq!(strip_option_prefix(2, "Option C - Flat"), "Flat");
        assert_eq!(strip_option_prefix(0, "A - Drop icons"), "Drop icons");
        assert_eq!(strip_option_prefix(0, "A — Drop icons"), "Drop icons");
        assert_eq!(strip_option_prefix(0, "1. Drop icons"), "Drop icons");
        assert_eq!(strip_option_prefix(1, "2) Group by host"), "Group by host");
        assert_eq!(strip_option_prefix(0, "Option 1: Keep"), "Keep");

        assert_eq!(strip_option_prefix(0, "Allow"), "Allow");
        assert_eq!(strip_option_prefix(0, "Add a rule"), "Add a rule");
        assert_eq!(strip_option_prefix(1, "Build Option A"), "Build Option A");
        assert_eq!(strip_option_prefix(0, "A fast path"), "A fast path");
        assert_eq!(strip_option_prefix(0, "A-frame"), "A-frame");
        assert_eq!(strip_option_prefix(0, "1.5x faster"), "1.5x faster");
        assert_eq!(strip_option_prefix(0, "1:1 ratio"), "1:1 ratio");
        assert_eq!(
            strip_option_prefix(0, "B · Wrong letter"),
            "B · Wrong letter"
        );
        assert_eq!(strip_option_prefix(0, "A"), "A");
        assert_eq!(strip_option_prefix(0, "Option A"), "Option A");
        assert_eq!(strip_option_prefix(0, "A ·"), "A ·");
    }

    #[test]
    fn person_call_and_answer_call_params_are_backward_compatible_with_wave1c_fields() {
        let legacy_call = serde_json::json!({
            "id": "call-legacy",
            "project": "/repo",
            "asker": { "agentId": "a1", "name": "Agent", "cli": "claude" },
            "question": "Approve?",
            "options": [{ "id": "1", "label": "Approve" }],
            "canHandBack": false,
            "raisedAt": 1700000000000u64,
            "state": "open",
            "answer": {
                "option": "1",
                "by": { "kind": "app" },
                "at": 1700000001000u64,
                "waitedMs": 1000u64
            }
        });
        let call: PersonCall = serde_json::from_value(legacy_call).unwrap();
        assert_eq!(call.approval_preview, None);
        assert!(call.answer.as_ref().unwrap().edited_fields.is_empty());

        let encoded = serde_json::to_string(&call).unwrap();
        assert!(!encoded.contains("\"approvalPreview\""));
        assert!(!encoded.contains("\"editedFields\""));

        let legacy_params = serde_json::json!({
            "id": "call-legacy",
            "option": "1"
        });
        let params: AnswerCallParams = serde_json::from_value(legacy_params).unwrap();
        assert_eq!(params.edited_fields, None);
        let encoded_params = serde_json::to_string(&params).unwrap();
        assert!(!encoded_params.contains("\"editedFields\""));

        let batch: BatchAnswerCallsParams = serde_json::from_value(serde_json::json!({
            "ids": ["c1", "c2"],
            "decision": "approve",
            "note": "Looks good"
        }))
        .unwrap();
        assert_eq!(batch.ids, vec!["c1", "c2"]);
        assert_eq!(batch.decision, BatchApprovalDecision::Approve);
    }

    #[test]
    fn person_call_updating_fields_are_backward_compatible_and_roundtrip() {
        let legacy = serde_json::json!({
            "id": "call-legacy-updating",
            "project": "/repo",
            "asker": { "agentId": "chief", "name": "Chief", "cli": "claude", "chief": true },
            "page": { "id": "0123456789abcdef0123456789abcdef", "title": "Spec" },
            "question": "Ship this?",
            "options": [{ "id": "1", "label": "Ship" }],
            "canHandBack": false,
            "raisedAt": 1700000000000u64,
            "state": "open"
        });
        let call: PersonCall = serde_json::from_value(legacy).unwrap();
        assert_eq!(call.updating, None);
        assert_eq!(call.replied_version, None);
        assert_eq!(call.updated_at, None);
        assert_eq!(call.page.as_ref().unwrap().version, None);
        assert_eq!(call.page.as_ref().unwrap().updated_at, None);
        assert!(!call.is_updating());
        assert!(call.waits_on_person());

        let encoded = serde_json::to_string(&call).unwrap();
        assert!(!encoded.contains("\"updating\""));
        assert!(!encoded.contains("\"repliedVersion\""));
        assert!(!encoded.contains("\"updatedAt\""));
        assert!(!encoded.contains("\"version\""));

        let future: PersonCall = serde_json::from_value(serde_json::json!({
            "id": "call-future-updating",
            "project": "/repo",
            "asker": { "agentId": "chief", "name": "Chief", "cli": "claude" },
            "question": "Ship?",
            "options": [],
            "canHandBack": false,
            "raisedAt": 1700000000000u64,
            "state": "open",
            "updating": {
                "state": "futureUnknownState",
                "agent": { "agentId": "w1", "name": "Mina", "cli": "claude" },
                "at": 1700000005000u64
            }
        }))
        .unwrap();
        assert_eq!(
            future.updating.as_ref().map(|u| u.state),
            Some(CallUpdateState::Unknown)
        );
        assert!(!future.is_updating());
        assert!(future.waits_on_person());

        for (state, expected_updating, expected_waits) in [
            (CallUpdateState::Replied, false, true),
            (CallUpdateState::Updating, true, false),
            (CallUpdateState::Updated, false, true),
            (CallUpdateState::StoppedWithoutUpdate, false, true),
        ] {
            let mut c = call.clone();
            c.replied_version = Some(1);
            c.updated_at = (state == CallUpdateState::Updated).then_some(1700000010000);
            if let Some(page) = c.page.as_mut() {
                page.version = Some(2);
                page.updated_at = Some(1700000010000);
            }
            c.updating = Some(CallUpdating {
                state,
                agent: CallAsker {
                    agent_id: "worker-1".into(),
                    name: "Mina".into(),
                    cli: "claude".into(),
                    chief: false,
                },
                at: 1700000009000,
                page_id: Some("0123456789abcdef0123456789abcdef".into()),
                page_title: Some("Spec".into()),
            });
            assert_eq!(c.is_updating(), expected_updating);
            assert_eq!(c.waits_on_person(), expected_waits);

            let roundtrip: PersonCall =
                serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
            assert_eq!(roundtrip, c);
        }
    }
}
