//! Reading a teammate's shared project. Hosts on two accounts never link; instead the asking host
//! shows the answering one a peer ticket, the accounts server's word that it belongs to a member
//! of an org they share, over its own ALPN that carries nothing but these reads.

use serde::{Deserialize, Serialize};
use sikemux_view::calls::PersonCall;
use sikemux_view::task_list::TaskRow;

use crate::protocol::PeerTicket;
use sikemux_corekit::join::{Refusal, TrustedKeys, CLOCK_SKEW_SECS, MAX_LIFETIME_SECS};

pub const PEER_ALPN: &[u8] = b"sikemux/peer/1";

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
}
