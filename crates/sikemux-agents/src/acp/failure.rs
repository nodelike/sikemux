//! What an agent says when a turn fails, read into what the person can do
//! about it. Each driver reads its agent's own errors; words that say the
//! network failed read the same for every agent.

use sikemux_fold::UpdateKind;

use serde::Serialize;
use serde_json::{json, Value};

pub const LOST_CONNECTION: &str = "Lost the connection to the model provider";

/// Words an agent's error uses when the network, not the request, was at fault.
const CONNECTION_WORDS: [&str; 11] = [
    "connection error",
    "connection refused",
    "connection reset",
    "econnreset",
    "econnrefused",
    "enotfound",
    "etimedout",
    "fetch failed",
    "no such host",
    "socket hang up",
    "network is unreachable",
];

pub fn sounds_offline(said: &str) -> bool {
    let said = said.to_lowercase();
    CONNECTION_WORDS.iter().any(|words| said.contains(words))
}

/// Whether `said` says the CLI no longer has the saved conversation/session to resume.
pub fn session_gone(said: &str) -> bool {
    let lower = said.to_ascii_lowercase();
    lower.contains("no conversation found with session id")
        || lower.contains("conversation not found")
        || lower.contains("session not found")
        || lower.contains("no session found")
        || lower.contains("thread not found")
        || lower.contains("no rollout found for thread id")
        || missing_trajectory(&lower)
}

fn missing_trajectory(lower: &str) -> bool {
    let trajectory = lower.contains("failed to ensure trajectory loaded")
        || lower.contains("failed to load trajectory")
        || lower.contains("load trajectory");
    trajectory
        && (lower.contains("no such file or directory")
            || lower.contains("cannot find the file")
            || lower.contains("cannot find the path")
            || lower.contains("trajectory not found"))
}

/// Text Claude Code shows instead of an answer when the account is out of
/// usage, taken from the Agent SDK.
const USAGE_LIMIT_PREFIXES: [&str; 12] = [
    "You've hit your",
    "You've reached your",
    "You're out of usage credits",
    "Your org is out of usage · add funds to continue",
    "Your org is out of usage · contact your admin",
    "Your seat type doesn't include usage credits",
    "Your seat type doesn't include usage",
    "Your usage allocation has been disabled by your admin",
    "Your group's usage limit is set to $0",
    "Fable 5 requires usage credits",
    "You're out of extra usage",
    "Your seat type doesn't include extra usage",
];

/// Whether `said` is the text Claude Code writes in place of an answer when the account is out
/// of usage.
pub fn out_of_usage(said: &str) -> bool {
    let said = said.trim_start();
    USAGE_LIMIT_PREFIXES
        .iter()
        .any(|prefix| said.starts_with(prefix))
}

/// What another agent is told of one a usage limit stopped. Agents never see limits, reset times
/// or accounts, so they do not plan around them.
pub const PAUSED_FOR_AGENTS: &str =
    "Sikemux paused it and resumes it by itself. There is nothing to do.";

/// What a failed turn needs from the person, or from the chat on their behalf.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureKind {
    /// The account is signed out, or its sign-in no longer works.
    SignIn,
    /// The account ran out of usage, for now or until its plan resets.
    Limit,
    /// The account's plan is unpaid, so its provider refuses every chat until it is paid.
    Payment,
    /// The network or the model provider could not be reached; the same
    /// prompt can go again once it is back.
    Network,
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
pub struct Failure {
    pub kind: FailureKind,
    pub title: String,
    pub details: Option<String>,
    /// When the account can be used again, in Unix milliseconds, when the
    /// agent says.
    pub resets_at: Option<u64>,
    /// The page the provider asks the person to open to confirm the account is theirs.
    pub verify_at: Option<String>,
}

impl Failure {
    pub fn other(title: impl Into<String>) -> Self {
        Self {
            kind: FailureKind::Other,
            title: title.into(),
            details: None,
            resets_at: None,
            verify_at: None,
        }
    }

    pub fn sign_in(title: impl Into<String>) -> Self {
        Self {
            kind: FailureKind::SignIn,
            title: title.into(),
            details: None,
            resets_at: None,
            verify_at: None,
        }
    }

    /// A turn the network cut short, worded for the person, with what the
    /// agent said kept for whoever opens the details.
    pub fn lost_connection(said: impl Into<String>) -> Self {
        Self {
            kind: FailureKind::Network,
            title: LOST_CONNECTION.into(),
            details: Some(said.into()).filter(|said: &String| !said.trim().is_empty()),
            resets_at: None,
            verify_at: None,
        }
    }

    /// The chat's `error` event for it, naming the account it happened on.
    /// A lost connection says so plainly; the agent's own words stay in `details`.
    pub fn payload(&self, account: Option<&str>) -> Value {
        let message = match &self.details {
            Some(details)
                if !details.is_empty()
                    && details != &self.title
                    && self.kind != FailureKind::Network =>
            {
                format!("{}\n{}", self.title, details)
            }
            _ => self.title.clone(),
        };
        let message = match &self.verify_at {
            Some(url) => format!("{message}\nVerify the account at {url}"),
            None => message,
        };
        json!({
            "message": message,
            "failure": {
                "kind": self.kind,
                "title": self.title,
                "details": self.details,
                "account": account,
                "verifyAt": self.verify_at,
            },
        })
    }
}

/// The update that says the agent is retrying a request the network or the
/// service failed, as a warning in the same AIR shape ACP agents send. It
/// holds until the agent streams again or the turn ends.
pub fn retrying(id: &str, category: &str, attempt: u64, detail: &str) -> Value {
    json!({
        "sessionUpdate": UpdateKind::SessionInfoUpdate,
        "_meta": { "jetbrains": { "air": { "version": 1, "sessionFailure": {
            "id": id,
            "revision": attempt,
            "category": category,
            "severity": "warning",
            "title": detail,
            "attempt": attempt,
            "actions": [],
        } } } },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agents_words_say_when_the_network_failed_it() {
        assert!(sounds_offline("API Error: Connection error."));
        assert!(sounds_offline(
            "request to https://api.anthropic.com failed: getaddrinfo ENOTFOUND"
        ));
        assert!(sounds_offline("TypeError: fetch failed"));
        assert!(sounds_offline(
            "dial tcp: lookup daily-cloudcode-pa.googleapis.com: no such host"
        ));
        assert!(!sounds_offline("Invalid request: prompt is too long"));
    }

    #[test]
    fn antigravity_missing_trajectory_db_counts_as_session_gone() {
        let issue_355 = "Failed to load session e22abc87-b3a3-455e-8000-07b03f9f1ce6: \
            failed to ensure trajectory loaded: \
            failed to load trajectory e22abc87-b3a3-455e-8000-07b03f9f1ce6 on-demand: \
            failed to load trajectory e22abc87-b3a3-455e-8000-07b03f9f1ce6: \
            load trajectory e22abc87-b3a3-455e-8000-07b03f9f1ce6: \
            open backend /Users/person/.gemini/antigravity-cli/conversations/e22abc87-b3a3-455e-8000-07b03f9f1ce6.db: \
            unable to open database file: no such file or directory";
        assert!(session_gone(issue_355));
        assert!(session_gone(&format!(
            "{issue_355}: I1208 20:50:38.075683 68 server.go:1310] Starting conversation update stream"
        )));
        assert!(session_gone(
            "Failed to load session abc: load trajectory abc: open backend C:\\Users\\u\\.gemini\\antigravity-cli\\conversations\\abc.db: \
             unable to open database file: The system cannot find the file specified."
        ));

        assert!(!session_gone(
            "Failed to load session abc: load trajectory abc: open backend /tmp/abc.db: \
             unable to open database file: permission denied"
        ));
        assert!(!session_gone(
            "Failed to load session abc: load trajectory abc: database is locked"
        ));
        assert!(!session_gone(
            "open /tmp/foo.txt: no such file or directory"
        ));
        assert!(!session_gone(
            "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found"
        ));
        assert!(!session_gone("API Error: Connection error."));
    }

    #[test]
    fn a_failure_payload_keeps_the_message_the_banner_shows() {
        let failure = Failure {
            kind: FailureKind::Limit,
            title: "Limit reached".into(),
            details: Some("Resets at 3pm".into()),
            resets_at: None,
            verify_at: None,
        };
        let payload = failure.payload(Some("work"));
        assert_eq!(payload["message"], "Limit reached\nResets at 3pm");
        assert_eq!(payload["failure"]["kind"], "limit");
        assert_eq!(payload["failure"]["account"], "work");
    }
}
