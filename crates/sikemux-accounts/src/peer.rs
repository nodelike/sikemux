//! Reading a teammate's shared project. Hosts on two accounts never link; instead the asking host
//! shows the answering one a peer ticket, the accounts server's word that it belongs to a member
//! of an org they share, over its own ALPN that carries nothing but these reads.

use serde::{Deserialize, Serialize};
use sikemux_view::calls::PersonCall;
use sikemux_view::task_list::TaskRow;

use crate::protocol::PeerTicket;
use sikemux_corekit::join::{Refusal, TrustedKeys, CLOCK_SKEW_SECS, MAX_LIFETIME_SECS};

pub const PEER_ALPN: &[u8] = b"sikemux/peer/1";
pub const MAX_AGENT_MESSAGE_BYTES: usize = 16 * 1024;
pub const MAX_DEAD_DROP_CIPHERTEXT_BYTES: usize = 64 * 1024;
pub const MAX_DEAD_DROP_TTL_SECS: i64 = 72 * 60 * 60;
pub const MAX_PEER_TICKET_V2_LIFETIME_SECS: i64 = 15 * 60;
pub const CAP_READ: &str = "read";
pub const CAP_ASK: &str = "ask";
pub const CAP_A2A: &str = "a2a";

/// Org-native project binding: supports both git repositories (`RepoHash`) and repo-free
/// workspaces/projects (`ProjectUid`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum ProjectBinding {
    /// SHA-256 of normalized canonical git remote URL (existing `org_shares` key).
    RepoHash(String),
    /// Durable bilateral project UID (`proj:<ulid>`, `ws:<uuid>`, or `ee_org_projects.id`).
    ProjectUid(String),
}

impl ProjectBinding {
    pub fn scope_key(&self) -> &str {
        match self {
            Self::RepoHash(key) | Self::ProjectUid(key) => key.as_str(),
        }
    }
}

/// Short-lived Ed25519 peer ticket supporting both same-org and federated cross-org coordination,
/// explicit capabilities, project scoping, and instant revocation epochs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerTicketV2 {
    pub v: u8,
    pub key_id: String,
    pub from_org: String,
    pub to_org: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub federation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_scope: Option<String>,
    pub member: String,
    pub member_name: String,
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub caps: Vec<String>,
    #[serde(default)]
    pub revocation_epoch: u64,
    pub issued_at: i64,
    pub expires_at: i64,
    pub signature: String,
}

impl PeerTicketV2 {
    pub fn is_cross_org(&self) -> bool {
        self.from_org != self.to_org || self.federation_id.is_some()
    }

    pub fn scope_id(&self) -> &str {
        self.federation_id.as_deref().unwrap_or(&self.from_org)
    }

    pub fn has_cap(&self, cap: &str) -> bool {
        self.caps.iter().any(|c| c == cap)
    }
}

/// Exact canonical text signed by the accounts/federation server for `PeerTicketV2`.
pub fn ticket_v2_message(ticket: &PeerTicketV2) -> String {
    format!(
        "sikemux-peer|v2|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        ticket.key_id,
        ticket.from_org,
        ticket.to_org,
        ticket.federation_id.as_deref().unwrap_or(""),
        ticket.project_scope.as_deref().unwrap_or(""),
        ticket.member,
        ticket.from,
        ticket.to,
        ticket.caps.join(","),
        ticket.revocation_epoch,
        ticket.issued_at,
        ticket.expires_at,
        ticket.member_name,
    )
}

/// What the answering host knows that a `PeerTicketV2` must agree with.
pub struct ExpectedV2<'a> {
    /// The host key the sender proved it holds (QUIC `remote_id` or authenticated E2EE sender).
    pub from: &'a str,
    /// This host's key.
    pub to: &'a str,
    /// Unix seconds.
    pub now: i64,
    /// Minimum revocation epoch accepted for this federation/org.
    pub min_revocation_epoch: u64,
    /// Extra expiry grace for offline dead-drop envelopes (`0` for live P2P, up to 72h).
    pub offline_grace_secs: i64,
}

/// Verifies a `PeerTicketV2` signature, lifetime, revocation epoch, and host bindings.
pub fn check_v2(
    ticket: &PeerTicketV2,
    keys: &TrustedKeys,
    expected: &ExpectedV2<'_>,
) -> Result<(), Refusal> {
    if ticket.v != 2 {
        return Err(Refusal::UnsupportedVersion);
    }
    if ticket.from_org != ticket.to_org
        && ticket
            .federation_id
            .as_deref()
            .is_none_or(|id| id.trim().is_empty())
    {
        return Err(Refusal::Unreadable);
    }
    let key = keys.get(&ticket.key_id).ok_or(Refusal::UnknownKey)?;
    let signature = hex::decode(&ticket.signature).map_err(|_| Refusal::BadSignature)?;
    aws_lc_rs::signature::UnparsedPublicKey::new(&aws_lc_rs::signature::ED25519, key)
        .verify(ticket_v2_message(ticket).as_bytes(), &signature)
        .map_err(|_| Refusal::BadSignature)?;
    let life = ticket.expires_at - ticket.issued_at;
    if !(0..=MAX_PEER_TICKET_V2_LIFETIME_SECS).contains(&life) {
        return Err(Refusal::TooLong);
    }
    if expected.now < ticket.issued_at - CLOCK_SKEW_SECS {
        return Err(Refusal::NotYetValid);
    }
    let grace = expected.offline_grace_secs.clamp(0, MAX_DEAD_DROP_TTL_SECS);
    if expected.now > ticket.expires_at + CLOCK_SKEW_SECS + grace {
        return Err(Refusal::Expired);
    }
    if ticket.revocation_epoch < expected.min_revocation_epoch {
        return Err(Refusal::Revoked);
    }
    if ticket.to != expected.to {
        return Err(Refusal::WrongHost);
    }
    if ticket.from != expected.from {
        return Err(Refusal::WrongPhone);
    }
    Ok(())
}

/// When a `PeerTicketV2` stops being valid for a live session, in unix seconds.
pub fn good_until_v2(ticket: &PeerTicketV2) -> i64 {
    ticket.expires_at + CLOCK_SKEW_SECS
}

/// The exact text the server signs.
pub fn ticket_message(ticket: &PeerTicket) -> String {
    format!(
        "sikemux-peer|v1|{}|{}|{}|{}|{}|{}|{}|{}",
        ticket.key_id,
        ticket.org,
        ticket.member,
        ticket.from,
        ticket.to,
        ticket.issued_at,
        ticket.expires_at,
        ticket.member_name
    )
}

/// What the answering host knows that a ticket must agree with.
pub struct Expected<'a> {
    /// The key the asking host proved it holds when it connected.
    pub from: &'a str,
    /// This host's key.
    pub to: &'a str,
    /// Unix seconds.
    pub now: i64,
}

/// Checks the server signed `ticket` for this connection and that it is still good. Whether the
/// org is one this host shares the project with is the caller's to check.
pub fn check(
    ticket: &PeerTicket,
    keys: &TrustedKeys,
    expected: &Expected<'_>,
) -> Result<(), Refusal> {
    if ticket.v != 1 {
        return Err(Refusal::UnsupportedVersion);
    }
    let key = keys.get(&ticket.key_id).ok_or(Refusal::UnknownKey)?;
    let signature = hex::decode(&ticket.signature).map_err(|_| Refusal::BadSignature)?;
    aws_lc_rs::signature::UnparsedPublicKey::new(&aws_lc_rs::signature::ED25519, key)
        .verify(ticket_message(ticket).as_bytes(), &signature)
        .map_err(|_| Refusal::BadSignature)?;
    let life = ticket.expires_at - ticket.issued_at;
    if !(0..=MAX_LIFETIME_SECS).contains(&life) {
        return Err(Refusal::TooLong);
    }
    if expected.now < ticket.issued_at - CLOCK_SKEW_SECS {
        return Err(Refusal::NotYetValid);
    }
    if expected.now > ticket.expires_at + CLOCK_SKEW_SECS {
        return Err(Refusal::Expired);
    }
    if ticket.to != expected.to {
        return Err(Refusal::WrongHost);
    }
    if ticket.from != expected.from {
        return Err(Refusal::WrongPhone);
    }
    Ok(())
}

/// When a ticket stops being good, in unix seconds, past which the session it opened closes.
pub fn good_until(ticket: &PeerTicket) -> i64 {
    ticket.expires_at + CLOCK_SKEW_SECS
}

/// What the asking host says, one frame at a time on the session's one stream.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum PeerSay {
    /// Opens the session, and later keeps it open past the last ticket's end.
    Ticket { ticket: PeerTicket },
    /// Opens or renews a v2 peer session (same-org or federated cross-org with capabilities).
    TicketV2 { ticket: PeerTicketV2 },
    /// Asks for the board of the project known by `project`, the hash of its repository, and
    /// for it again each time it changes.
    Read { project: String },
    /// One question from the asking person's agent about a task or active work on the board being
    /// read. The answer comes back under the same `id`.
    Ask {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focus: Option<String>,
        question: String,
        /// The asking agent's name.
        agent: String,
        /// The program it runs on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cli: Option<String>,
    },
    /// Forwards an open ask from the sender's Story Deck to this teammate's host.
    ForwardAsk {
        id: u64,
        ask: Box<ForwardedAskPayload>,
    },
    /// Withdraws a previously forwarded ask because the sender reclaimed or settled it.
    CancelForwardedAsk { id: u64, forward_id: String },
    /// Sends a teammate's answer or Send-back action for a forwarded ask back to the sender's host.
    ForwardedAskReply {
        id: u64,
        reply: ForwardedAskReplyPayload,
    },
    /// Delivers an artifact, read-only chat snapshot, or screenshot directly to a teammate's host.
    GiveItem { id: u64, item: Box<GiveItemPayload> },
    /// Withdraws a just-sent item (3s Undo) if still present on the teammate's host.
    CancelGivenItem { id: u64, item_id: String },
    /// Sends a work request that lands in the teammate's Story Deck for Research / Build / Discard triage.
    WorkRequest {
        id: u64,
        request: Box<WorkRequestPayload>,
    },
    /// Sends a compact status update (Accepted, Declined, Done) back to a work request's sender.
    WorkStatus {
        id: u64,
        status: Box<WorkStatusPayload>,
    },
    /// Delivers a bounded agent-to-agent message on a shared or federated project.
    AgentMessage {
        id: u64,
        message: Box<PeerAgentMessage>,
    },
    /// Controls an active A2A thread (pause, resume, close, or escalate to human).
    AgentThreadControl { id: u64, control: PeerThreadControl },
}

/// What the answering host says back.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum PeerHear {
    Board {
        board: SharedBoard,
    },
    /// The project is no longer shared with the ticket's org.
    Gone,
    Refused {
        reason: String,
    },
    Answered {
        id: u64,
        said: serde_json::Value,
    },
    NotAnswered {
        id: u64,
        reason: String,
    },
    Ack {
        id: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    AgentMessageAck {
        id: u64,
        message_id: String,
        status: AgentDeliveryStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_secs: Option<u64>,
    },
}

/// Bounded agent-to-agent coordination message carried over `PEER_ALPN` or an E2EE dead-drop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerAgentMessage {
    pub message_id: String,
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    pub from_org: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_org_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub federation_id: Option<String>,
    pub from_member: String,
    pub from_member_name: String,
    pub from_agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_agent_cli: Option<String>,
    /// Target agent name on the receiving host; `None` routes to `@Chief`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_agent: Option<String>,
    pub project: ProjectBinding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub body: String,
    #[serde(default)]
    pub hop: u8,
    #[serde(default)]
    pub turn: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hops: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u8>,
    pub created_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PeerThreadControlKind {
    Pause,
    Resume,
    Close,
    Escalate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerThreadControl {
    pub thread_id: String,
    pub kind: PeerThreadControlKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub created_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentDeliveryStatus {
    Delivered,
    QueuedPullOnly,
    PendingTrust,
    CapReached,
    RateLimited,
    HostBusy,
    Revoked,
    Rejected,
}

/// Host-key E2EE envelope stored by the 72h dead-drop mailbox when the recipient host is offline.
/// The server sees only routing metadata and `ciphertext` (<= 64 KiB) and deletes the row on ACK.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadDropEnvelope {
    pub v: u8,
    pub message_id: String,
    pub thread_id: String,
    pub scope_id: String,
    pub from_host: String,
    pub to_host: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub ciphertext: String,
}

/// Plaintext payload sealed inside `DeadDropEnvelope.ciphertext`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadDropPlaintext {
    pub ticket: PeerTicketV2,
    pub message: PeerAgentMessage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardedPageBlob {
    pub id: String,
    pub title: String,
    pub html: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardedPictureBlob {
    pub name: String,
    pub bytes_b64: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardedAskPayload {
    pub forward_id: String,
    pub sender_host: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_name: String,
    pub call: PersonCall,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<ForwardedPageBlob>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<ForwardedPictureBlob>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ForwardedAskAction {
    Answer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        words: Option<String>,
    },
    SendBack {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardedAskReplyPayload {
    pub forward_id: String,
    pub action: ForwardedAskAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GiveItemKind {
    Artifact,
    Chat,
    Screenshot,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GiveItemPayload {
    pub item_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_name: String,
    pub kind: GiveItemKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub html: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_baton: Option<SharedBaton>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_transcript_tail: Option<String>,
}

/// A shared project's board as a teammate reads it: no calls, task bodies, chat or rules.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBoard {
    pub tasks: Vec<TaskRow>,
    pub decisions: Vec<SharedDecision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active: Vec<SharedAgentIntent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batons: Vec<SharedBaton>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkRequestMode {
    Research,
    Build,
}

impl WorkRequestMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::Build => "build",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Research => "Research",
            Self::Build => "Build",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum WorkRequestStatus {
    Accepted {
        mode: WorkRequestMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_id: Option<u64>,
    },
    Declined,
    Done {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_id: Option<u64>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRequestPayload {
    pub request_id: String,
    pub sender_host: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_name: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub details: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<ForwardedPageBlob>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkStatusPayload {
    pub request_id: String,
    pub sender_host: String,
    pub title: String,
    pub status: WorkRequestStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_name: String,
}

/// A verification proof summary carried inside a shared baton packet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBatonVerification {
    pub kind: String,
    pub summary: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub at: u64,
}

/// A secret-scrubbed baton packet shared with trusted teammates on a connected project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBaton {
    pub id: String,
    pub title: String,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_agent_name: Option<String>,
    pub source_provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub touched_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_steps: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verifications: Vec<SharedBatonVerification>,
}

/// One active agent's current intent and touched relative paths on a shared project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedAgentIntent {
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

/// A decision that stands on a shared project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedDecision {
    pub id: u64,
    pub says: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The agent that made it, by name; none when a person did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The person who made it, by first name, when the host knew it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    /// Unix milliseconds.
    pub at: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Vector {
        public: [u8; 32],
        message: String,
        ticket: PeerTicket,
    }

    fn vector() -> Option<Vector> {
        let vector: serde_json::Value =
            serde_json::from_str(include_str!("../../../server/protocol/vectors/peer.json"))
                .ok()?;
        let text = |name: &str| vector.get(name)?.as_str().map(str::to_owned);
        Some(Vector {
            public: hex::decode(text("publicKey")?).ok()?.try_into().ok()?,
            message: text("message")?,
            ticket: serde_json::from_value(vector.get("ticket")?.clone()).ok()?,
        })
    }

    /// The server's tests sign and check the same vector.
    #[test]
    fn the_shared_peer_vector_checks_out_here_too() -> Result<(), &'static str> {
        let vector = vector().ok_or("the shared peer vector reads")?;
        assert_eq!(ticket_message(&vector.ticket), vector.message);
        let mut keys = TrustedKeys::default();
        keys.insert(&vector.ticket.key_id, vector.public);
        let from = iroh::SecretKey::from_bytes(&[7; 32]).public().to_string();
        let to = iroh::SecretKey::from_bytes(&[8; 32]).public().to_string();
        let expected = |now| Expected {
            from: &from,
            to: &to,
            now,
        };
        let issued = vector.ticket.issued_at;
        assert_eq!(check(&vector.ticket, &keys, &expected(issued + 30)), Ok(()));
        let late = good_until(&vector.ticket) + 1;
        assert_eq!(
            check(&vector.ticket, &keys, &expected(late)),
            Err(Refusal::Expired)
        );
        let mut renamed = vector.ticket.clone();
        renamed.member_name = "Someone Else".into();
        assert_eq!(
            check(&renamed, &keys, &expected(issued)),
            Err(Refusal::BadSignature)
        );
        let swapped = Expected {
            from: &to,
            to: &from,
            now: issued,
        };
        assert_eq!(
            check(&vector.ticket, &keys, &swapped),
            Err(Refusal::WrongHost)
        );
        Ok(())
    }

    #[test]
    fn peer_ticket_v2_verification_revocation_and_offline_grace() {
        let signer = iroh::SecretKey::from_bytes(&[42; 32]);
        let mut keys = TrustedKeys::default();
        keys.insert("fed-key-1", *signer.public().as_bytes());
        let from = iroh::SecretKey::from_bytes(&[7; 32]).public().to_string();
        let to = iroh::SecretKey::from_bytes(&[8; 32]).public().to_string();
        let issued = 1_700_000_000i64;
        let expires = issued + 900;

        let mut ticket = PeerTicketV2 {
            v: 2,
            key_id: "fed-key-1".into(),
            from_org: "org_alpha".into(),
            to_org: "org_beta".into(),
            federation_id: Some("fed_01JABC".into()),
            project_scope: Some("proj:01JXYZ".into()),
            member: "usr_alice".into(),
            member_name: "Alice".into(),
            from: from.clone(),
            to: to.clone(),
            caps: vec![CAP_READ.into(), CAP_ASK.into(), CAP_A2A.into()],
            revocation_epoch: 3,
            issued_at: issued,
            expires_at: expires,
            signature: String::new(),
        };
        let msg = ticket_v2_message(&ticket);
        assert_eq!(
            msg,
            format!(
                "sikemux-peer|v2|fed-key-1|org_alpha|org_beta|fed_01JABC|proj:01JXYZ|usr_alice|{from}|{to}|read,ask,a2a|3|{issued}|{expires}|Alice"
            )
        );
        ticket.signature = hex::encode(signer.sign(msg.as_bytes()).to_bytes());

        assert!(ticket.is_cross_org());
        assert_eq!(ticket.scope_id(), "fed_01JABC");
        assert!(ticket.has_cap(CAP_A2A));

        let live_expected = |now, min_epoch| ExpectedV2 {
            from: &from,
            to: &to,
            now,
            min_revocation_epoch: min_epoch,
            offline_grace_secs: 0,
        };
        assert_eq!(
            check_v2(&ticket, &keys, &live_expected(issued + 60, 3)),
            Ok(())
        );

        // Revocation epoch bump immediately rejects older tickets.
        assert_eq!(
            check_v2(&ticket, &keys, &live_expected(issued + 60, 4)),
            Err(Refusal::Revoked)
        );

        // Live expiry rejects past expires_at + skew.
        assert_eq!(
            check_v2(
                &ticket,
                &keys,
                &live_expected(good_until_v2(&ticket) + 1, 3)
            ),
            Err(Refusal::Expired)
        );

        // Offline dead-drop grace accepts within 72h, still enforcing revocation_epoch.
        let offline_expected = ExpectedV2 {
            from: &from,
            to: &to,
            now: expires + 24 * 3600,
            min_revocation_epoch: 3,
            offline_grace_secs: MAX_DEAD_DROP_TTL_SECS,
        };
        assert_eq!(check_v2(&ticket, &keys, &offline_expected), Ok(()));
        let offline_revoked = ExpectedV2 {
            min_revocation_epoch: 4,
            ..offline_expected
        };
        assert_eq!(
            check_v2(&ticket, &keys, &offline_revoked),
            Err(Refusal::Revoked)
        );

        // Tampering with caps invalidates signature.
        let mut tampered = ticket.clone();
        tampered.caps = vec![CAP_READ.into()];
        assert_eq!(
            check_v2(&tampered, &keys, &live_expected(issued + 60, 3)),
            Err(Refusal::BadSignature)
        );

        // Cross-org ticket missing federation_id is rejected before signature check.
        let mut missing_fed = ticket.clone();
        missing_fed.federation_id = None;
        assert_eq!(
            check_v2(&missing_fed, &keys, &live_expected(issued + 60, 3)),
            Err(Refusal::Unreadable)
        );

        // ProjectBinding serde round-trip for both RepoHash and ProjectUid.
        for binding in [
            ProjectBinding::RepoHash("abc123".into()),
            ProjectBinding::ProjectUid("proj:01JXYZ".into()),
        ] {
            let encoded = serde_json::to_string(&binding).expect("serialize");
            let decoded: ProjectBinding = serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded, binding);
        }
    }
}
