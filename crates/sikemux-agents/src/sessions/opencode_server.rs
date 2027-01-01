//! `opencode serve`, spoken to over HTTP on the port it reports, with a password of its own.
//! A [`Server`] starts one for a short ask. A [`Client`] speaks to one whoever started it.

use sikemux_process::command::Stdio;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::Value;
use sikemux_process::command::{AsyncChild, AsyncCommand};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

pub const READY_WAIT: Duration = Duration::from_secs(60);
const ANSWER_WAIT: Duration = Duration::from_secs(60);

static STARTUP: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

/// Serializes `opencode serve` startups so concurrent launches do not collide on
/// first-run SQLite database creation and migrations.
pub struct StartGate(#[allow(dead_code)] tokio::sync::MutexGuard<'static, ()>);

pub async fn start_gate() -> StartGate {
    StartGate(
        STARTUP
            .get_or_init(|| tokio::sync::Mutex::new(()))
            .lock()
            .await,
    )
}

pub const SERVE_ARGS: [&str; 5] = ["serve", "--hostname", "127.0.0.1", "--port", "0"];

pub fn server_env(password: &str) -> [(&'static str, &str); 3] {
    [
        ("OPENCODE_PASSWORD", password),
        ("OPENCODE_SERVER_PASSWORD", password),
        ("OPENCODE_SERVER_USERNAME", "opencode"),
    ]
}

pub fn new_password() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Percent-encodes a directory path for `x-opencode-directory` the way OpenCode's own clients
/// call `encodeURIComponent`, so Windows paths, spaces, `%` and non-ASCII bytes decode cleanly.
fn encode_directory(value: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Where the server listens, from the one line it prints once it does.
pub fn ready_url(line: &str) -> Option<String> {
    let line = line.trim();
    let line = line.strip_prefix("opencode ").unwrap_or(line);
    line.strip_prefix("server listening on http://127.0.0.1:")?
        .trim_end_matches('/')
        .parse::<std::num::NonZeroU16>()
        .ok()
        .map(|port| format!("http://127.0.0.1:{port}"))
}

/// Speaks to one server for one directory. Clones share it.
#[derive(Clone)]
pub struct Client(Arc<Reached>);

struct Reached {
    url: String,
    password: String,
    directory: PathBuf,
}

/// What OpenCode answered other than yes.
#[derive(Debug)]
pub struct Refused {
    /// The HTTP status, when the server answered at all.
    pub status: Option<u16>,
    pub message: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<Refused> for String {
    fn from(refused: Refused) -> Self {
        refused.message
    }
}

fn request_error(error: &reqwest::Error) -> String {
    let mut message = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let detail = cause.to_string();
        if !detail.is_empty() && !message.contains(&detail) {
            message.push_str(": ");
            message.push_str(&detail);
        }
        source = cause.source();
    }
    message
}

fn answers() -> Result<&'static reqwest::Client, String> {
    static LOOPBACK: OnceLock<reqwest::Client> = OnceLock::new();
    crate::http::shared(&LOOPBACK, || crate::http::builder().no_proxy())
        .map_err(|error| format!("Could not reach OpenCode's server: {error}"))
}

/// Without a read timeout, since the event stream can be quiet for as long as nothing happens.
fn streams() -> Result<&'static reqwest::Client, String> {
    static STREAMS: OnceLock<reqwest::Client> = OnceLock::new();
    crate::http::shared(&STREAMS, || {
        reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
    })
    .map_err(|error| format!("Could not reach OpenCode's server: {error}"))
}

impl Client {
    pub fn new(url: String, password: String, directory: &Path) -> Self {
        Self(Arc::new(Reached {
            url,
            password,
            directory: directory.to_owned(),
        }))
    }

    pub fn url(&self) -> &str {
        &self.0.url
    }

    pub fn password(&self) -> &str {
        &self.0.password
    }

    /// Asks for `path` in the server's directory and reads the `data` of its answer.
    pub async fn get(&self, path: &str) -> Result<Value, Refused> {
        self.send(reqwest::Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<Value, Refused> {
        self.send(reqwest::Method::POST, path, Some(body)).await
    }

    pub async fn patch(&self, path: &str, body: Value) -> Result<Value, Refused> {
        self.send(reqwest::Method::PATCH, path, Some(body)).await
    }

    pub async fn put(&self, path: &str, body: Value) -> Result<Value, Refused> {
        self.send(reqwest::Method::PUT, path, Some(body)).await
    }

    pub async fn delete(&self, path: &str) -> Result<Value, Refused> {
        self.send(reqwest::Method::DELETE, path, None).await
    }

    /// The version the server gives in its health check, if it answers with one.
    pub async fn version(&self) -> Option<String> {
        let http = answers().ok()?;
        let answer = self
            .request(http, reqwest::Method::GET, "/global/health")
            .timeout(ANSWER_WAIT)
            .send()
            .await
            .ok()?;
        let health: Value = serde_json::from_str(&answer.text().await.ok()?).ok()?;
        health.get("version")?.as_str().map(str::to_owned)
    }

    fn request(
        &self,
        http: &reqwest::Client,
        method: reqwest::Method,
        path: &str,
    ) -> reqwest::RequestBuilder {
        http.request(method, format!("{}{path}", self.0.url))
            .basic_auth("opencode", Some(&self.0.password))
            .header(
                "x-opencode-directory",
                encode_directory(&self.0.directory.to_string_lossy()),
            )
    }

    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, Refused> {
        let unreached = |message: String| Refused {
            status: None,
            message,
        };
        let mut request = self
            .request(answers().map_err(unreached)?, method, path)
            .timeout(ANSWER_WAIT);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let answer = request.send().await.map_err(|error| {
            unreached(format!(
                "OpenCode did not answer {path}: {}",
                request_error(&error)
            ))
        })?;
        let status = answer.status();
        let text = answer.text().await.map_err(|error| {
            unreached(format!(
                "Could not read OpenCode's answer to {path}: {}",
                request_error(&error)
            ))
        })?;
        let body: Value = serde_json::from_str(&text).unwrap_or_default();
        if !status.is_success() {
            let said = body
                .get("message")
                .and_then(Value::as_str)
                .filter(|said| !said.is_empty());
            return Err(Refused {
                status: Some(status.as_u16()),
                message: said.map_or_else(
                    || format!("OpenCode answered {path} with {status}"),
                    str::to_owned,
                ),
            });
        }
        let mut body = body;
        Ok(body.get_mut("data").map(Value::take).unwrap_or_default())
    }

    /// Follows the server's events from now on, each sent to `events` as it comes, until the
    /// stream ends or `events` is dropped. Answers once the server has said it is connected,
    /// so nothing done after this is missed.
    pub async fn follow(&self, events: mpsc::UnboundedSender<Value>) -> Result<(), String> {
        let mut answer = self
            .request(streams()?, reqwest::Method::GET, "/api/event")
            .header("accept", "text/event-stream")
            .send()
            .await
            .map_err(|error| {
                format!(
                    "OpenCode's events could not be followed: {}",
                    request_error(&error)
                )
            })?;
        if !answer.status().is_success() {
            return Err(format!(
                "OpenCode answered its events with {}",
                answer.status()
            ));
        }
        let mut reader = EventReader::default();
        let (connected, is_connected) = tokio::sync::oneshot::channel();
        let mut connected = Some(connected);
        sikemux_base::runtime::spawn_task(async move {
            while let Ok(Some(chunk)) = answer.chunk().await {
                for event in reader.read(&chunk) {
                    if event.get("type").and_then(Value::as_str) == Some("server.connected") {
                        if let Some(connected) = connected.take() {
                            let _ = connected.send(());
                        }
                        continue;
                    }
                    if events.send(event).is_err() {
                        return;
                    }
                }
            }
        });
        tokio::time::timeout(READY_WAIT, is_connected)
            .await
            .map_err(|_| "OpenCode's events did not start in time".to_owned())?
            .map_err(|_| "OpenCode's events ended before they started".to_owned())
    }
}

/// The events in a server-sent event stream, read as its bytes come.
#[derive(Default)]
struct EventReader {
    pending: Vec<u8>,
    data: String,
}

impl EventReader {
    fn read(&mut self, chunk: &[u8]) -> Vec<Value> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if let Ok(event) = serde_json::from_str(&self.data) {
                    events.push(event);
                }
                self.data.clear();
            } else if let Some(data) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(data.trim_start());
            }
        }
        events
    }
}

/// A server started for one short ask.
pub struct Server {
    client: Client,
    child: AsyncChild,
}

impl std::ops::Deref for Server {
    type Target = Client;

    fn deref(&self) -> &Client {
        &self.client
    }
}

fn exited_before_ready(status: std::io::Result<std::process::ExitStatus>, last: &str) -> String {
    let why = match status {
        Ok(status) => match status.code() {
            Some(code) => format!("OpenCode's server exited before it was ready (status {code})"),
            None => "OpenCode's server stopped before it was ready".to_owned(),
        },
        Err(error) => format!("OpenCode's server stopped before it was ready: {error}"),
    };
    if last.is_empty() {
        why
    } else {
        format!("{why}: {last}")
    }
}

async fn read_ready(
    child: &mut AsyncChild,
    stdout: tokio::process::ChildStdout,
) -> Result<String, String> {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut last = String::new();
    loop {
        line.clear();
        let read = tokio::select! {
            read = reader.read_line(&mut line) => read,
            status = child.wait() => return Err(exited_before_ready(status, &last)),
        };
        match read {
            Ok(0) => {
                if let Some(status) = child.try_wait().ok().flatten() {
                    return Err(exited_before_ready(Ok(status), &last));
                }
                if let Ok(status) =
                    tokio::time::timeout(Duration::from_millis(200), child.wait()).await
                {
                    return Err(exited_before_ready(status, &last));
                }
                return Err(if last.is_empty() {
                    "OpenCode's server stopped before it was ready".to_owned()
                } else {
                    format!("OpenCode's server said {last:?} instead of where it listens")
                });
            }
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(url) = ready_url(trimmed) {
                    return Ok(url);
                }
                last.clear();
                last.push_str(trimmed);
            }
            Err(error) => return Err(format!("Could not read OpenCode's server: {error}")),
        }
    }
}

impl Server {
    /// Starts `command` as a server for `directory` and waits until it says where it listens.
    pub async fn start(command: AsyncCommand, directory: &Path) -> Result<Self, String> {
        let gate = start_gate().await;
        Self::start_with(&gate, command, directory).await
    }

    /// Starts `command` while the caller holds [`StartGate`].
    pub async fn start_with(
        _gate: &StartGate,
        mut command: AsyncCommand,
        directory: &Path,
    ) -> Result<Self, String> {
        let password = new_password();
        #[cfg(unix)]
        command.process_group(0);
        command
            .args(SERVE_ARGS)
            .current_dir(directory)
            .envs(server_env(&password))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|error| format!("Could not start OpenCode's server: {error}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or("OpenCode's server has no output")?;
        let url = tokio::time::timeout(READY_WAIT, read_ready(&mut child, stdout))
            .await
            .map_err(|_| "OpenCode's server did not start in time".to_owned())??;
        Ok(Self {
            client: Client::new(url, password, directory),
            child,
        })
    }

    pub async fn exited(&mut self) -> String {
        match self.child.wait().await {
            Ok(status) => match status.code() {
                Some(code) => format!("OpenCode's server exited with status {code}"),
                None => "OpenCode's server stopped".to_owned(),
            },
            Err(error) => format!("OpenCode's server stopped: {error}"),
        }
    }

    pub async fn close(mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            sikemux_process::terminate_tree(pid, false);
            if matches!(
                tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await,
                Ok(Ok(_))
            ) {
                return;
            }
            sikemux_process::terminate_tree(pid, true);
        }
        let _ = self.child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_opencode_server(dir: &Path) -> AsyncCommand {
        let lock = dir.join("init.lock");
        #[cfg(unix)]
        {
            let script = format!(
                "mkdir '{}' || exit 1; sleep 0.12; rmdir '{}'; printf 'server listening on http://127.0.0.1:1\\n'; exec sleep 60",
                lock.display(),
                lock.display()
            );
            #[allow(clippy::disallowed_methods)]
            let mut command = sikemux_process::command::Command::new("/bin/sh");
            command.args(["-c", &script, "opencode"]);
            sikemux_process::command::Command::into_async(command)
        }
        #[cfg(windows)]
        {
            let script_path = dir.join("fake-opencode.ps1");
            let lock_escaped = lock.to_string_lossy().replace('\'', "''");
            let script = format!(
                "Import-Module Microsoft.PowerShell.Utility,Microsoft.PowerShell.Management -ErrorAction SilentlyContinue\n\
                 $lock = '{lock_escaped}'\n\
                 New-Item -ItemType Directory -Path $lock -ErrorAction Stop | Out-Null\n\
                 Start-Sleep -Milliseconds 120\n\
                 Remove-Item -Path $lock -Force\n\
                 [Console]::Out.WriteLine('server listening on http://127.0.0.1:1')\n\
                 [Console]::Out.Flush()\n\
                 Start-Sleep -Seconds 60\n"
            );
            std::fs::write(&script_path, script).unwrap();
            #[allow(clippy::disallowed_methods)]
            let mut command = sikemux_process::command::Command::new("powershell.exe");
            command.args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-File",
                &script_path.to_string_lossy(),
            ]);
            sikemux_process::command::Command::into_async(command)
        }
    }

    #[tokio::test]
    async fn concurrent_starts_serialize_on_startup_gate() {
        let dir = tempfile::tempdir().unwrap();
        let probe_dir = dir.path().to_path_buf();
        let chat_dir = dir.path().to_path_buf();

        let probe = tokio::spawn(async move {
            let gate = start_gate().await;
            let server = Server::start_with(&gate, fake_opencode_server(&probe_dir), &probe_dir)
                .await
                .expect("first cold server should start");
            tokio::time::sleep(Duration::from_millis(60)).await;
            server.close().await;
            drop(gate);
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        let chat = tokio::spawn(async move {
            let server = Server::start(fake_opencode_server(&chat_dir), &chat_dir)
                .await
                .expect("second server should wait for gate instead of colliding");
            server.close().await;
        });

        probe.await.unwrap();
        chat.await.unwrap();
    }

    #[cfg(unix)]
    fn sh_command(script: &str) -> AsyncCommand {
        #[allow(clippy::disallowed_methods)]
        let mut command = sikemux_process::command::Command::new("/bin/sh");
        command.args(["-c", script, "opencode"]);
        sikemux_process::command::Command::into_async(command)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn early_exit_fails_fast_without_waiting_for_ready_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let error = match Server::start(sh_command("exit 17"), dir.path()).await {
            Ok(_) => panic!("exited server should fail"),
            Err(error) => error,
        };
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(error.contains("17"), "unexpected error: {error}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn starts_with_supported_argv_and_skips_the_preamble() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::start(
            sh_command(
                r#"
                set -e
                test "$#" -eq 5
                test "$1" = serve
                test "$2" = --hostname
                test "$3" = 127.0.0.1
                test "$4" = --port
                test "$5" = 0
                printf 'migrating database\n'
                printf 'opencode server listening on http://127.0.0.1:42\n'
                exec sleep 60
                "#,
            ),
            dir.path(),
        )
        .await
        .expect("server with startup preamble should become ready");
        assert_eq!(server.url(), "http://127.0.0.1:42");
        server.close().await;
    }
}
