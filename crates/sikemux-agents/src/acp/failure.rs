//! What an agent says when a turn fails, read into what the person can do
//! about it. Each driver reads its agent's own errors; words that say the
//! network failed read the same for every agent.

use sikemux_fold::UpdateKind;

use serde::Serialize;
use serde_json::{json, Value};

pub const LOST_CONNECTION: &str = "Lost the connection to the model provider";

/// Words an agent's error uses when the network or transport, not the request or account, was at fault.
const CONNECTION_WORDS: &[&str] = &[
    "connection error",
    "connection refused",
    "connection reset",
    "connection timed out",
    "connection dropped",
    "connection aborted",
    "connection lost",
    "connection closed",
    "closed network connection",
    "peer closed connection",
    "server closed idle connection",
    "lost the connection",
    "stream disconnected",
    "reset by peer",
    "econnreset",
    "econnrefused",
    "econnaborted",
    "ehostunreach",
    "enetunreach",
    "enetreset",
    "enotconn",
    "enetdown",
    "ehostdown",
    "enotfound",
    "etimedout",
    "epipe",
    "eai_again",
    "eai_fail",
    "eai_nodata",
    "eai_noname",
    "nxdomain",
    "broken pipe",
    "fetch failed",
    "no such host",
    "no route to host",
    "host is unreachable",
    "socket hang up",
    "network is unreachable",
    "network unreachable",
    "network error",
    "network changed",
    "network issue connecting to the server",
    "err_network",
    "err_internet_disconnected",
    "err_connection_",
    "err_name_not_resolved",
    "unexpected eof",
    "unexpected_eof",
    "early eof",
    "error reading a body from connection",
    "tls handshake",
    "tls error",
    "handshake timeout",
    "remote error: tls",
    "ssl_error",
    "ssl handshake",
    "ssl_connect",
    "certificate verify failed",
    "unable to verify the first certificate",
    "x509:",
    "i/o timeout",
    "io timeout",
    "connect timeout",
    "read timeout",
    "request timed out",
    "operation timed out",
    "client.timeout exceeded",
    "context deadline exceeded",
    "dial tcp",
    "dial udp",
    "temporary failure in name resolution",
    "name resolution",
    "could not resolve host",
    "failed to resolve",
    "dns error",
    "dns lookup",
    "dns resolution",
    "failed to lookup address",
    "getaddrinfo",
    "http2: client connection lost",
    "http2: server sent goaway",
    "stream error:",
    "transport is closing",
    "transport error",
    "rpc error: code = unavailable",
    "status: unavailable",
    "error sending request for url",
    "error trying to connect",
    "tcp connect error",
    "hyper::error",
    "client error (connect)",
    "wsarecv",
    "wsasend",
];

/// Words that identify auth, quota/billing, invalid request, or policy errors that must never
/// be retried as transient network errors.
const NON_NETWORK_WORDS: &[&str] = &[
    "unauthorized",
    "forbidden",
    "unauthenticated",
    "permission_denied",
    "validation_required",
    "verify your account",
    "subscription_required",
    "do not have a valid license",
    "#3501",
    "authentication_failed",
    "failed to authenticate",
    "invalid api key",
    "invalid_api_key",
    "api key not valid",
    "please run /login",
    "claude auth login",
    "oauth token has expired",
    "oauth token expired",
    "login reached its time limit",
    "auth required",
    "resource_exhausted",
    "quota_exhausted",
    "quota exceeded",
    "insufficient_quota",
    "rate limit",
    "rate_limit",
    "too many requests",
    "payment is past due",
    "usage limit",
    "out of usage",
    "out of extra usage",
    "billing",
    "invalid_argument",
    "bad request",
    "invalid request",
    "prompt is too long",
    "context length",
    "context_length_exceeded",
    "model not found",
    "unknown model key",
    "content_filter",
    "policy violation",
    "blocked by policy",
    "safety filter",
];

const NON_NETWORK_HTTP_STATUSES: &[&str] = &[
    "code 400",
    "code: 400",
    "code=400",
    "status 400",
    "status: 400",
    "status=400",
    "error 400",
    "http 400",
    "(400)",
    "400 bad request",
    "code 401",
    "code: 401",
    "code=401",
    "status 401",
    "status: 401",
    "status=401",
    "error 401",
    "http 401",
    "(401)",
    "401 unauthorized",
    "code 402",
    "code: 402",
    "code=402",
    "status 402",
    "status: 402",
    "status=402",
    "error 402",
    "http 402",
    "(402)",
    "code 403",
    "code: 403",
    "code=403",
    "status 403",
    "status: 403",
    "status=403",
    "error 403",
    "http 403",
    "(403)",
    "403 forbidden",
    "code 429",
    "code: 429",
    "code=429",
    "status 429",
    "status: 429",
    "status=429",
    "error 429",
    "http 429",
    "(429)",
    "429 too many",
];

pub fn sounds_non_network(said: &str) -> bool {
    let lower = said.to_lowercase();
    NON_NETWORK_WORDS.iter().any(|word| lower.contains(word))
        || NON_NETWORK_HTTP_STATUSES
            .iter()
            .any(|status| lower.contains(status))
}

pub fn sounds_offline(said: &str) -> bool {
    let lower = said.to_lowercase();
    if NON_NETWORK_WORDS.iter().any(|word| lower.contains(word))
        || NON_NETWORK_HTTP_STATUSES
            .iter()
            .any(|status| lower.contains(status))
    {
        return false;
    }
    CONNECTION_WORDS.iter().any(|words| lower.contains(words))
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

/// Whether `said` is a usage-limit message written in place of an answer (Claude Code's
/// synthetic limit lines or provider third-party/plan usage limit walls).
pub fn out_of_usage(said: &str) -> bool {
    let trimmed = said.trim_start();
    if USAGE_LIMIT_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
    {
        return true;
    }
    let lower = trimmed.to_lowercase();
    lower.contains("usage limit reached")
        || lower.contains("usage limit exceeded")
        || lower.contains("third-party usage limit")
}

/// Whether a structured error string says the provider rejected the turn for missing or expired
/// authentication. Only call on known error messages, never on arbitrary assistant prose.
pub fn sounds_auth_required(said: &str) -> bool {
    let lower = said.to_lowercase();
    [
        "authentication required",
        "authentication_failed",
        "failed to authenticate",
        "not authenticated",
        "sign in required",
        "sign-in required",
        "signinrequired",
        "sign_in_required",
        "unauthenticated",
        "auth required",
        "401 unauthorized",
        "code 401",
        "code: 401",
        "code=401",
        "status 401",
        "status: 401",
        "status=401",
        "error 401",
        "http 401",
        "(401)",
    ]
    .iter()
    .any(|sign| lower.contains(sign))
}

const MAX_STANDALONE_WALL_CHARS: usize = 240;

fn strip_leading_warning(text: &str) -> &str {
    text.trim_start()
        .trim_start_matches(['⚠', '\u{fe0f}'])
        .trim_start()
}

fn standalone_wall_text(said: &str) -> Option<String> {
    let trimmed = said.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_STANDALONE_WALL_CHARS {
        return None;
    }
    let mut lines = trimmed.lines();
    let first = lines.next()?.trim();
    if first.is_empty() || first.starts_with(['#', '-', '*', '>', '`', '|', '[']) {
        return None;
    }
    let second = match (lines.next(), lines.next()) {
        (None, _) => None,
        (Some(line), None) => {
            let line = line.trim();
            if line.is_empty() || line.starts_with(['#', '-', '*', '>', '`', '|', '[']) {
                return None;
            }
            Some(line)
        }
        (Some(_), Some(_)) => return None,
    };
    Some(match second {
        Some(second) => format!("{first} {second}"),
        None => first.to_owned(),
    })
}

fn strip_error_prefix(mut text: &str) -> &str {
    loop {
        let cleaned = strip_leading_warning(text);
        let next = cleaned
            .strip_prefix("api error:")
            .or_else(|| cleaned.strip_prefix("error:"))
            .or_else(|| cleaned.strip_prefix("error 401:"))
            .or_else(|| cleaned.strip_prefix("status 401:"))
            .or_else(|| cleaned.strip_prefix("http 401:"))
            .or_else(|| cleaned.strip_prefix("401:"))
            .or_else(|| cleaned.strip_prefix("error 429:"))
            .or_else(|| cleaned.strip_prefix("status 429:"))
            .or_else(|| cleaned.strip_prefix("http 429:"))
            .or_else(|| cleaned.strip_prefix("429:"));
        match next {
            Some(rest) => text = rest.trim_start(),
            None => return cleaned,
        }
    }
}

fn starts_with_usage_limit_phrase(text: &str) -> bool {
    const PHRASES: &[&str] = &[
        "usage limit reached",
        "usage limit exceeded",
        "third-party usage limit reached",
        "third-party usage limit exceeded",
        "third-party usage limit",
        "claude ai usage limit reached",
        "claude usage limit reached",
    ];
    PHRASES.iter().any(|phrase| {
        text.strip_prefix(phrase).is_some_and(|rest| {
            rest.is_empty()
                || rest.starts_with(['.', '!', ':', '|', '(', '·', '—', '-'])
                || rest.strip_prefix(' ').is_some_and(|tail| {
                    tail.starts_with(['·', '—', '-', '|', '('])
                        || tail.starts_with("please ")
                        || tail.starts_with("try ")
                        || tail.starts_with("resets")
                        || tail.starts_with("until ")
                        || tail.starts_with("for ")
                        || tail.starts_with("at ")
                        || tail.starts_with("in ")
                })
        })
    })
}

/// Whether `said` is a standalone short (1-2 line) usage-limit wall written in place of an answer
/// (such as Claude Code's synthetic limit lines in PTY transcripts), never normal assistant
/// prose or markdown that discusses usage limits.
pub fn standalone_usage_limit_wall(said: &str) -> bool {
    let Some(wall) = standalone_wall_text(said) else {
        return false;
    };
    let warning_stripped = strip_leading_warning(&wall);
    if USAGE_LIMIT_PREFIXES
        .iter()
        .any(|prefix| warning_stripped.starts_with(prefix))
    {
        return true;
    }
    let lower = wall.to_lowercase();
    let body = strip_error_prefix(&lower).trim_end_matches(['.', '!']);
    if starts_with_usage_limit_phrase(body) {
        return true;
    }
    if let Some((first, rest)) = body.split_once(' ') {
        let is_window = first.starts_with(|c: char| c.is_ascii_digit())
            || matches!(
                first,
                "hourly"
                    | "daily"
                    | "weekly"
                    | "monthly"
                    | "session"
                    | "plan"
                    | "account"
                    | "org"
                    | "workspace"
            );
        if is_window {
            let rest = rest.trim_start();
            let rest = rest
                .strip_prefix("hour ")
                .or_else(|| rest.strip_prefix("hours "))
                .or_else(|| rest.strip_prefix("day "))
                .or_else(|| rest.strip_prefix("days "))
                .unwrap_or(rest)
                .trim_start();
            if starts_with_usage_limit_phrase(rest) {
                return true;
            }
        }
    }
    false
}

/// Whether `said` is a standalone short (1-2 line) auth-required wall written in place of an
/// answer (for unstructured PTY turns), never normal assistant prose or markdown mentioning
/// auth/401s.
pub fn standalone_auth_wall(said: &str) -> bool {
    let Some(wall) = standalone_wall_text(said) else {
        return false;
    };
    let lower = wall.to_lowercase();
    let body = strip_error_prefix(&lower).trim_end_matches(['.', '!']);
    const COLON_WALLS: &[&str] = &["failed to authenticate", "authentication_failed"];
    if COLON_WALLS.iter().any(|wall| {
        body == *wall
            || body
                .strip_prefix(wall)
                .is_some_and(|rest| rest.starts_with([':', '.', '!', '·', '—', '-']))
    }) {
        return true;
    }
    const EXACT_WALLS: &[&str] = &[
        "authentication required",
        "authentication_failed",
        "failed to authenticate",
        "not authenticated",
        "not logged in",
        "invalid api key",
        "sign in required",
        "sign-in required",
        "signinrequired",
        "sign_in_required",
        "unauthenticated",
        "auth required",
        "http 401 unauthorized",
        "401 unauthorized",
        "unauthorized",
    ];
    EXACT_WALLS.iter().any(|wall| {
        body == *wall
            || body.strip_prefix(wall).is_some_and(|rest| {
                rest.starts_with([':', '.', '!', ' ', '·', '—', '-']) && {
                    let tail = rest.trim_start_matches([':', '.', '!', ' ', '·', '—', '-']);
                    tail.is_empty()
                        || tail.starts_with("please sign in")
                        || tail.starts_with("please log in")
                        || tail.starts_with("please run /login")
                        || tail.starts_with("please authenticate")
                        || tail.starts_with("sign in")
                        || tail.starts_with("log in")
                        || tail.starts_with("run /login")
                        || tail.starts_with("run `")
                        || tail.starts_with("run claude auth")
                        || tail.starts_with("invalid")
                        || tail.starts_with("expired")
                        || tail.starts_with("missing")
                        || tail.starts_with("token ")
                        || tail.starts_with("oauth ")
                        || tail.starts_with("credentials ")
                        || tail.starts_with("session ")
                        || tail.starts_with("api key")
                        || tail.starts_with("signinrequired")
                        || tail.starts_with("sign_in_required")
                        || tail.starts_with("authentication_failed")
                        || tail.starts_with("failed to authenticate")
                }
            })
    })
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
    /// Verification URLs stay only in structured `failure.verifyAt` so account-targeted
    /// query parameters (such as `Email=`) never appear in rendered error text.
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

/// Strips raw transport dumps and redundant "Reconnecting..." prefixes so
/// retry warnings render cleanly without leaking URLs or stack noise.
pub fn clean_retry_detail(category: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_lowercase();
    let raw_dump = sounds_offline(trimmed)
        || lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("error sending request")
        || lower.contains("dial tcp")
        || lower.contains("getaddrinfo");
    if raw_dump || (category == "connection" && lower.starts_with("reconnecting")) {
        return String::new();
    }
    trimmed.to_owned()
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
        assert!(sounds_offline(
            r#"agent executor error: generating and executing: request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": dial tcp [2001:4860:4844:400::]:443: connect: no route to host"#
        ));
        assert!(sounds_offline(
            "connect: network is unreachable (ENETUNREACH)"
        ));
        assert!(sounds_offline(
            "write tcp 10.0.0.2:54321->1.2.3.4:443: broken pipe"
        ));
        assert!(sounds_offline("net/http: TLS handshake timeout"));
        assert!(sounds_offline("read tcp: i/o timeout"));
        assert!(sounds_offline("unexpected EOF while reading stream"));
        assert!(sounds_offline("http2: client connection lost"));
        assert!(sounds_offline("Lost the connection to the model provider"));
        assert!(sounds_offline(
            "⚠ There was a network issue connecting to the server, please try again."
        ));

        assert!(!sounds_offline("Invalid request: prompt is too long"));
        assert!(!sounds_offline("401 Unauthorized: invalid api key"));
        assert!(!sounds_offline("403 Forbidden: VALIDATION_REQUIRED"));
        assert!(!sounds_offline("429 RESOURCE_EXHAUSTED: quota exceeded"));
        assert!(!sounds_offline(
            "INVALID_ARGUMENT (code 400): Request contains an invalid argument"
        ));
        assert!(!sounds_offline("insufficient_quota: billing required"));
        assert!(!sounds_offline(
            "400 Bad Request: invalid dial tcp target in user prompt"
        ));
        assert!(!sounds_offline(
            "403 Forbidden: connection refused by organization policy"
        ));
    }

    #[test]
    fn lost_connection_payload_hides_raw_transport_dump_in_details() {
        let raw = r#"agent executor error: generating and executing: request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": dial tcp [2001:4860:4844:400::]:443: connect: no route to host"#;
        let payload = Failure::lost_connection(raw).payload(None);
        assert_eq!(payload["message"], LOST_CONNECTION);
        assert_eq!(payload["failure"]["kind"], "network");
        assert_eq!(payload["failure"]["title"], LOST_CONNECTION);
        assert_eq!(payload["failure"]["details"], raw);
    }

    #[test]
    fn verify_url_stays_in_structured_failure_without_leaking_email_in_message() {
        let url = "https://accounts.google.com/AccountChooser?Email=king.ruby1423%40gmail.com&continue=https%3A%2F%2Faccounts.google.com%2Fv3%2Fsignin%2Fcontinue%3Fplt%3DTOK";
        let failure = Failure {
            kind: FailureKind::Payment,
            title: "Google wants to confirm this account is yours".into(),
            details: Some("PERMISSION_DENIED (code 403): Verify your account to continue.".into()),
            resets_at: None,
            verify_at: Some(url.into()),
        };
        let payload = failure.payload(Some("profile-ruby"));
        let message = payload["message"].as_str().expect("message string");
        assert!(!message.contains("king.ruby1423"));
        assert!(!message.contains("AccountChooser"));
        assert_eq!(payload["failure"]["kind"], "payment");
        assert_eq!(payload["failure"]["verifyAt"], url);

        assert!(!sounds_offline(
            "PERMISSION_DENIED (code 403): You do not have a valid license of this product. (#3501)"
        ));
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

    #[test]
    fn network_classifier_covers_dns_tls_reqwest_grpc_and_stream_drops() {
        for raw in [
            "error sending request for url (https://api.openai.com/v1/responses): client error (Connect)",
            "dns error: failed to lookup address information: nodename nor servname provided",
            "could not resolve host: api.anthropic.com (EAI_FAIL)",
            "NXDOMAIN while resolving daily-cloudcode-pa.googleapis.com",
            "tls error: certificate verify failed (x509: certificate signed by unknown authority)",
            "SSL handshake failed: unexpected_eof",
            "stream disconnected before completion",
            "connection reset by peer",
            "rpc error: code = Unavailable desc = transport is closing",
            "request timed out",
            "host is unreachable",
        ] {
            assert!(sounds_offline(raw), "expected offline for: {raw}");
        }
    }

    #[test]
    fn clean_retry_detail_strips_raw_transport_dumps_and_redundant_reconnecting_copy() {
        assert_eq!(clean_retry_detail("connection", "Reconnecting... 1/5"), "");
        assert_eq!(
            clean_retry_detail(
                "connection",
                "error sending request for url (https://api.openai.com/v1/responses): dns error"
            ),
            ""
        );
        assert_eq!(
            clean_retry_detail(
                "other",
                "Post https://api.anthropic.com/v1/messages: dial tcp 1.2.3.4:443: i/o timeout"
            ),
            ""
        );
        assert_eq!(
            clean_retry_detail("service", "Anthropic answered 529"),
            "Anthropic answered 529"
        );
    }

    #[test]
    fn sounds_auth_required_matches_structured_401_and_sign_in_errors() {
        for err in [
            "Authentication required",
            "HTTP 401 Unauthorized: invalid OAuth token",
            "PERMISSION_DENIED (code 401): SignInRequired",
            "Error 401: SignInRequired",
            "status=401: authentication_failed",
            "UNAUTHENTICATED: please run /login",
        ] {
            assert!(sounds_auth_required(err), "expected auth required: {err}");
        }
        assert!(!sounds_auth_required("Model not found"));
        assert!(!sounds_auth_required(
            "5-hour third-party usage limit reached"
        ));
    }

    #[test]
    fn standalone_walls_ignore_assistant_markdown_and_prose() {
        for auth in [
            "Authentication required",
            "⚠ Authentication required",
            "Error: 401 Unauthorized",
            "⚠ Error: 401 Unauthorized",
            "SignInRequired",
            "Error 401: SignInRequired",
            "Status 401: authentication_failed",
            "HTTP 401 Unauthorized: token expired",
            "Not logged in · Please run /login",
            "Invalid API key · Please run /login",
            "Failed to authenticate: this login reached its time limit and cannot be renewed. Run claude auth login to sign in again.",
            "⚠ Authentication required\nPlease run /login to continue.",
        ] {
            assert!(standalone_auth_wall(auth), "expected auth wall: {auth}");
        }

        for limit in [
            "5-hour third-party usage limit reached",
            "⚠ 5-hour third-party usage limit reached",
            "5-hour usage limit reached",
            "Weekly usage limit reached",
            "Usage limit reached. Please try again later.",
            "⚠ Usage limit reached.",
            "You've hit your 5-hour limit · resets 3pm",
            "⚠ You've hit your 5-hour limit · resets 3pm",
            "Claude AI usage limit reached|1823787000",
            "⚠ 5-hour usage limit reached\nResets in 2 hours.",
            "You've hit your weekly limit\nResets Monday 3pm (UTC)",
        ] {
            assert!(
                standalone_usage_limit_wall(limit),
                "expected usage limit wall: {limit}"
            );
        }

        for prose in [
            "### Reviewer 1 Report: Auth Audit\n\nChecked auth required, OAuth token, 401, and SignInRequired paths.",
            "## Reviewer 2\n\n### Verdict: REQUEST CHANGES\n\nFAIL: unauthenticated requests must return 401.",
            "Verified: unauthenticated requests return 401 Unauthorized.",
            "Fixed the authentication required check in middleware.",
            "Updated tests for 5-hour third-party usage limit reached copy.",
            "Checked usage limit reached handling in report.rs.",
            "Not logged in users are redirected to /login.",
            "Invalid API key handling was audited and passes.",
            "Failed to authenticate requests are covered by integration tests.",
            "5-hour usage limit reached copy was updated in failure.rs.",
            "Authentication required\nI verified that `/api/org` returns 401 when unauthenticated.",
        ] {
            assert!(
                !standalone_auth_wall(prose),
                "prose must not match standalone_auth_wall: {prose}"
            );
            assert!(
                !standalone_usage_limit_wall(prose),
                "prose must not match standalone_usage_limit_wall: {prose}"
            );
        }
    }
}
