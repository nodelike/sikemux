//! `opencode serve`, spoken to over HTTP on the port it reports, with a password of its own.
//! A [`Server`] starts one for a short ask and is gone once its input closes; a [`Client`]
//! speaks to one whoever started it.

use sikemux_process::command::Stdio;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::Value;
use sikemux_process::command::{AsyncChild, AsyncCommand};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::mpsc;

pub const READY_WAIT: Duration = Duration::from_secs(30);
const ANSWER_WAIT: Duration = Duration::from_secs(30);

static STARTUP: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

/// Serializes `opencode serve --stdio` startups so concurrent launches do not collide on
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

/// The arguments that start a server for one owner, which leaves once its input closes.
pub const SERVE_ARGS: [&str; 4] = ["serve", "--stdio", "--port", "0"];

/// The variable OpenCode's server reads its password from.
pub const PASSWORD_ENV: &str = "OPENCODE_PASSWORD";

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
pub fn ready_url(line: &Value) -> Result<String, String> {
    Ok(line["url"]
        .as_str()
        .ok_or("OpenCode's server named no address")?
        .trim_end_matches('/')
        .to_owned())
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
        let answer = request
            .send()
            .await
            .map_err(|error| unreached(format!("OpenCode did not answer {path}: {error}")))?;
        let status = answer.status();
        let text = answer.text().await.map_err(|error| {
            unreached(format!(
                "Could not read OpenCode's answer to {path}: {error}"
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
            .map_err(|error| format!("OpenCode's events could not be followed: {error}"))?;
        if !answer.status().is_success() {
            return Err(format!(
                "OpenCode answered its events with {}",
                answer.status()
            ));
        }
        let mut reader = EventReader::default();
        let (connected, is_connected) = tokio::sync::oneshot::channel();
        let mut connected = Some(connected);
        tokio::spawn(async move {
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
    /// OpenCode serves for as long as this stays open.
    lease: Option<ChildStdin>,
    child: AsyncChild,
}

impl std::ops::Deref for Server {
    type Target = Client;

    fn deref(&self) -> &Client {
        &self.client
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
        command
            .args(SERVE_ARGS)
            .current_dir(directory)
            .env(PASSWORD_ENV, &password)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|error| format!("Could not start OpenCode's server: {error}"))?;
        let lease = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or("OpenCode's server has no output")?;
        let mut line = String::new();
        tokio::time::timeout(READY_WAIT, BufReader::new(stdout).read_line(&mut line))
            .await
            .map_err(|_| "OpenCode's server did not start in time".to_owned())?
            .map_err(|error| format!("Could not read OpenCode's server: {error}"))?;
        let ready: Value = serde_json::from_str(line.trim()).map_err(|_| {
            format!(
                "OpenCode's server said {:?} instead of where it listens",
                line.trim()
            )
        })?;
        Ok(Self {
            client: Client::new(ready_url(&ready)?, password, directory),
            lease,
            child,
        })
    }

    /// Ends the lease and waits for the server to leave.
    pub async fn close(mut self) {
        drop(self.lease.take());
        if tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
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
                "mkdir '{}' || exit 1; sleep 0.12; rmdir '{}'; printf '{{\"url\":\"http://127.0.0.1:1\"}}\\n'; cat >/dev/null",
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
                 [Console]::Out.WriteLine('{{\"url\":\"http://127.0.0.1:1\"}}')\n\
                 [Console]::Out.Flush()\n\
                 [void][Console]::In.ReadToEnd()\n"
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
}
