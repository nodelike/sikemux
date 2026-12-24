use std::time::Duration;

pub use sikemux_wire::pty::shell_protocol::{
    FailedCommand, PtyShellMetadataEvent, ShellBoundary, ShellMetadataSnapshot, ShellPhase, SshLink,
};

const MAX_SHELL_OSC_BYTES: usize = 8 * 1024;
const MAX_SHELL_PATH_BYTES: usize = 4 * 1024;
const MAX_SHELL_EXIT_CODE_BYTES: usize = 11;
const SHELL_EVENT_MIN_INTERVAL: Duration = Duration::from_millis(100);
/// Sikemux's own OSC, which the SSH startup loop prints its state under.
pub const SSH_LINK_OSC: &str = "6973;ssh;";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellProtocolUpdate {
    boundary: ShellBoundary,
    metadata: ShellMetadataSnapshot,
}

#[derive(Default)]
struct ShellProtocolBatch {
    latest: Option<ShellProtocolUpdate>,
    ssh: Option<SshLink>,
    coalesced: usize,
    dropped: usize,
}

impl ShellProtocolBatch {
    fn push(&mut self, update: ShellProtocolUpdate) {
        if self.latest.replace(update).is_some() {
            self.coalesced = self.coalesced.saturating_add(1);
        }
    }
}

#[derive(Default)]
struct ShellEventCoalescer {
    last_emitted_ms: Option<u64>,
    pending: Option<ShellProtocolUpdate>,
}

struct ShellEventDecision {
    ready: Option<ShellProtocolUpdate>,
    replaced_pending: bool,
}

impl ShellEventCoalescer {
    fn submit(&mut self, now_ms: u64, update: ShellProtocolUpdate) -> ShellEventDecision {
        let replaced_pending = self.pending.replace(update).is_some();
        ShellEventDecision {
            ready: self.take_due(now_ms),
            replaced_pending,
        }
    }

    fn take_due(&mut self, now_ms: u64) -> Option<ShellProtocolUpdate> {
        let due = self.last_emitted_ms.is_none_or(|last| {
            now_ms.saturating_sub(last) >= SHELL_EVENT_MIN_INTERVAL.as_millis() as u64
        });
        if !due {
            return None;
        }
        let ready = self.pending.take()?;
        self.last_emitted_ms = Some(now_ms);
        Some(ready)
    }
}

#[derive(Default)]
pub struct ShellProtocolOutput {
    pub ready: Option<ShellProtocolUpdate>,
    /// Set when the SSH link changed; these are rare, so none is held back.
    pub ssh: Option<SshLink>,
    pub coalesced: usize,
    pub dropped: usize,
}

impl ShellProtocolUpdate {
    pub fn into_event<Id>(self, pty_id: Id) -> PtyShellMetadataEvent<Id> {
        let exit_code = (self.boundary == ShellBoundary::CommandFinished)
            .then_some(self.metadata.last_exit_code)
            .flatten();
        PtyShellMetadataEvent {
            pty_id,
            revision: self.metadata.revision,
            boundary: self.boundary,
            cwd: self.metadata.cwd,
            phase: self.metadata.phase,
            exit_code,
            failed: self.metadata.failed,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ShellScanState {
    #[default]
    Ground,
    Escape,
    Osc,
    OscEscape,
}

enum ShellSignal {
    Cwd(String),
    Boundary(ShellBoundary, ShellPhase, Option<i32>),
    Ssh(SshLink),
}

pub struct ShellProtocolParser {
    scan_state: ShellScanState,
    osc: Vec<u8>,
    osc_overflowed: bool,
    metadata: ShellMetadataSnapshot,
    ssh: Option<SshLink>,
    /// The last disconnect came while ssh was still connecting, so it gave up
    /// rather than the person logging out.
    ssh_gave_up: bool,
    events: ShellEventCoalescer,
}

impl Default for ShellProtocolParser {
    fn default() -> Self {
        Self {
            scan_state: ShellScanState::Ground,
            osc: Vec::with_capacity(256),
            osc_overflowed: false,
            metadata: ShellMetadataSnapshot {
                revision: 0,
                cwd: None,
                phase: ShellPhase::Unknown,
                last_exit_code: None,
                failed: None,
            },
            ssh: None,
            ssh_gave_up: false,
            events: ShellEventCoalescer::default(),
        }
    }
}

impl ShellProtocolParser {
    pub fn snapshot(&self) -> ShellMetadataSnapshot {
        self.metadata.clone()
    }

    pub fn note_failed(&mut self, failed: Option<FailedCommand>) {
        self.metadata.failed = failed;
    }

    pub fn cwd(&self) -> Option<&str> {
        self.metadata.cwd.as_deref()
    }

    pub fn phase(&self) -> ShellPhase {
        self.metadata.phase
    }

    pub fn ssh(&self) -> Option<SshLink> {
        self.ssh
    }

    /// The link as the person reads it: none after a logout, and
    /// `Disconnected` only when ssh gave up connecting.
    pub fn ssh_reach(&self) -> Option<SshLink> {
        match self.ssh {
            Some(SshLink::Disconnected) if !self.ssh_gave_up => None,
            link => link,
        }
    }

    /// Carries on from what another parser had seen.
    pub fn restored(metadata: ShellMetadataSnapshot, ssh: Option<SshLink>) -> Self {
        Self {
            metadata,
            ssh,
            ..Self::default()
        }
    }

    fn process(&mut self, bytes: &[u8]) -> ShellProtocolBatch {
        let mut batch = ShellProtocolBatch::default();
        let mut rest = bytes;
        while let Some((&byte, after)) = rest.split_first() {
            match self.scan_state {
                ShellScanState::Ground => {
                    let Some(escape) = memchr::memchr(b'\x1b', rest) else {
                        break;
                    };
                    self.scan_state = ShellScanState::Escape;
                    rest = rest.get(escape + 1..).unwrap_or_default();
                    continue;
                }
                ShellScanState::Escape => {
                    if byte == b']' {
                        self.osc.clear();
                        self.osc_overflowed = false;
                        self.scan_state = ShellScanState::Osc;
                    } else if byte != b'\x1b' {
                        self.scan_state = ShellScanState::Ground;
                    }
                }
                ShellScanState::Osc => {
                    let found = memchr::memchr2(b'\x07', b'\x1b', rest)
                        .and_then(|end| rest.split_at_checked(end));
                    let Some((body, [terminator, after @ ..])) = found else {
                        self.push_osc_bytes(rest);
                        break;
                    };
                    self.push_osc_bytes(body);
                    if *terminator == b'\x07' {
                        self.finish_osc(&mut batch);
                    } else {
                        self.scan_state = ShellScanState::OscEscape;
                    }
                    rest = after;
                    continue;
                }
                ShellScanState::OscEscape => match byte {
                    b'\\' | b'\x07' => self.finish_osc(&mut batch),
                    b'\x1b' => {
                        self.push_osc_bytes(b"\x1b");
                    }
                    _ => {
                        self.push_osc_bytes(&[b'\x1b', byte]);
                        self.scan_state = ShellScanState::Osc;
                    }
                },
            }
            rest = after;
        }
        batch
    }

    pub fn process_for_events(&mut self, bytes: &[u8], now_ms: u64) -> ShellProtocolOutput {
        let mut batch = self.process(bytes);
        let Some(latest) = batch.latest.take() else {
            return ShellProtocolOutput {
                ready: self.events.take_due(now_ms),
                ssh: batch.ssh,
                coalesced: batch.coalesced,
                dropped: batch.dropped,
            };
        };
        let decision = self.events.submit(now_ms, latest);
        ShellProtocolOutput {
            ready: decision.ready,
            ssh: batch.ssh,
            coalesced: batch
                .coalesced
                .saturating_add(usize::from(decision.replaced_pending)),
            dropped: batch.dropped,
        }
    }

    pub fn take_due_event(&mut self, now_ms: u64) -> Option<ShellProtocolUpdate> {
        self.events.take_due(now_ms)
    }

    fn push_osc_bytes(&mut self, bytes: &[u8]) {
        let room = MAX_SHELL_OSC_BYTES - self.osc.len();
        if bytes.len() > room {
            self.osc_overflowed = true;
        }
        self.osc
            .extend_from_slice(bytes.get(..bytes.len().min(room)).unwrap_or(bytes));
    }

    fn finish_osc(&mut self, batch: &mut ShellProtocolBatch) {
        if self.osc_overflowed {
            batch.dropped = batch.dropped.saturating_add(1);
        } else if let Some(signal) = parse_shell_signal(&self.osc) {
            self.apply_signal(signal, batch);
        }
        self.osc.clear();
        self.osc_overflowed = false;
        self.scan_state = ShellScanState::Ground;
    }

    fn apply_signal(&mut self, signal: ShellSignal, batch: &mut ShellProtocolBatch) {
        let boundary = match signal {
            ShellSignal::Cwd(cwd) => {
                if self.metadata.cwd.as_deref() == Some(cwd.as_str()) {
                    return;
                }
                self.metadata.cwd = Some(cwd);
                ShellBoundary::Cwd
            }
            ShellSignal::Boundary(boundary, phase, exit_code) => {
                self.metadata.phase = phase;
                if boundary == ShellBoundary::CommandFinished {
                    self.metadata.last_exit_code = exit_code;
                }
                boundary
            }
            ShellSignal::Ssh(link) => {
                if self.ssh != Some(link) {
                    self.ssh_gave_up =
                        link == SshLink::Disconnected && self.ssh == Some(SshLink::Connecting);
                    self.ssh = Some(link);
                    batch.ssh = Some(link);
                }
                return;
            }
        };
        self.metadata.revision = self.metadata.revision.saturating_add(1);
        let update = ShellProtocolUpdate {
            boundary,
            metadata: self.metadata.clone(),
        };
        batch.push(update);
    }
}

fn parse_shell_signal(payload: &[u8]) -> Option<ShellSignal> {
    if let Some(uri) = payload.strip_prefix(b"7;") {
        return parse_shell_cwd(uri).map(ShellSignal::Cwd);
    }
    if let Some(link) = payload.strip_prefix(SSH_LINK_OSC.as_bytes()) {
        return parse_ssh_link(link).map(ShellSignal::Ssh);
    }
    let payload = payload.strip_prefix(b"133;")?;
    let mut fields = payload.split(|byte| *byte == b';');
    let marker = fields.next()?;
    match marker {
        b"A" => Some(ShellSignal::Boundary(
            ShellBoundary::PromptStart,
            ShellPhase::Prompt,
            None,
        )),
        b"B" => Some(ShellSignal::Boundary(
            ShellBoundary::CommandStart,
            ShellPhase::Input,
            None,
        )),
        b"C" => Some(ShellSignal::Boundary(
            ShellBoundary::CommandExecuted,
            ShellPhase::Running,
            None,
        )),
        b"D" => {
            let exit_code = fields.next().and_then(parse_shell_exit_code);
            Some(ShellSignal::Boundary(
                ShellBoundary::CommandFinished,
                ShellPhase::Finished,
                exit_code,
            ))
        }
        _ => None,
    }
}

/// What the SSH startup loop prints after [`SSH_LINK_OSC`] to say `link`.
pub fn ssh_link_word(link: SshLink) -> &'static str {
    match link {
        SshLink::Connecting => "connecting",
        SshLink::Connected => "connected",
        SshLink::Disconnected => "disconnected",
    }
}

fn parse_ssh_link(value: &[u8]) -> Option<SshLink> {
    [
        SshLink::Connecting,
        SshLink::Connected,
        SshLink::Disconnected,
    ]
    .into_iter()
    .find(|link| ssh_link_word(*link).as_bytes() == value)
}

fn parse_shell_exit_code(value: &[u8]) -> Option<i32> {
    if value.is_empty() || value.len() > MAX_SHELL_EXIT_CODE_BYTES {
        return None;
    }
    std::str::from_utf8(value).ok()?.parse().ok()
}

fn parse_shell_cwd(uri: &[u8]) -> Option<String> {
    if uri.is_empty()
        || uri.len() > MAX_SHELL_OSC_BYTES
        || uri.iter().any(|byte| byte.is_ascii_control())
    {
        return None;
    }
    let uri = std::str::from_utf8(uri).ok()?;
    let url = url::Url::parse(uri).ok()?;
    if url.scheme() != "file"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    if url
        .host_str()
        .is_some_and(|host| !host.eq_ignore_ascii_case("localhost"))
    {
        return None;
    }
    let path = url.to_file_path().ok()?;
    if !path.is_absolute() {
        return None;
    }
    let raw = path.to_string_lossy();
    if raw.is_empty() || raw.len() > MAX_SHELL_PATH_BYTES || raw.chars().any(char::is_control) {
        return None;
    }
    Some(raw.into_owned())
}

#[cfg(test)]
#[path = "shell_protocol_tests.rs"]
mod tests;
