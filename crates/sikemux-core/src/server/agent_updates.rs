//! Which release of each agent's CLI this host has, which its chats run, and the newest
//! out, and the agent's own updater, run at the person's asking one agent at a time.

use crate::server::changed::ChangedCore;
use crate::server::chat_state::ChatParts;
pub use sikemux_calls::agent_updates::InstallAgent;
pub use sikemux_calls::agent_updates::UpdateAgents;
pub use sikemux_calls::agent_updates::Updating;
pub use sikemux_calls::agent_updates::{is_newer, newer_first};
use sikemux_process::command::Stdio;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use sikemux_process::command::Command;
use sikemux_process::sync::Locked;
use sikemux_process::user_environment;
use sikemux_process::user_shell::login_shell_environment;
use tokio::io::{AsyncBufReadExt, BufReader};

use super::agent_accounts::Installed;
use super::changed::{Topic, What};
use super::Core;
use crate::agent_catalog::{self, AgentEntry, Latest};
use crate::launch::discovery;

/// How long the newest release found stands before it is looked up again.
const LATEST_FOR: Duration = Duration::from_secs(6 * 60 * 60);
/// How long a failed lookup waits before it is tried again.
const RETRY_LATEST_AFTER: Duration = Duration::from_secs(30 * 60);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(15);
const UPDATE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How often the line an updater last printed is passed on while it runs.
const SAID_EVERY: Duration = Duration::from_secs(1);

fn updates() -> &'static Mutex<HashMap<String, Updating>> {
    static UPDATES: LazyLock<Mutex<HashMap<String, Updating>>> = LazyLock::new(Default::default);
    &UPDATES
}

struct Looked {
    at: Instant,
    latest: Option<String>,
}

fn looked() -> &'static Mutex<HashMap<&'static str, Looked>> {
    static LOOKED: LazyLock<Mutex<HashMap<&'static str, Looked>>> = LazyLock::new(Default::default);
    &LOOKED
}

/// Fills in each agent's releases and how its update goes, and looks up the newest
/// releases out again behind the answer once they are old.
pub(super) fn add_versions(core: &Arc<Core>, agents: &mut [Installed]) {
    let chats = core.chats().all();
    let updating = updates().locked().clone();
    for agent in agents.iter_mut() {
        let Some(def) = agent_catalog::agent(&agent.kind) else {
            continue;
        };
        let program = agent.available.then(|| PathBuf::from(&agent.command));
        agent.version = program
            .as_deref()
            .and_then(|program| discovery::said(def, program))
            .and_then(|said| release(&said));
        let mut running: Vec<String> = chats
            .iter()
            .filter(|chat| chat.provider() == def.kind)
            .filter_map(|chat| release(&chat.cli_version()?))
            .collect();
        sikemux_base::sort::by(&mut running, |a, b| newer_first(a, b));
        running.dedup();
        agent.running = running;
        agent.latest = latest(core, def, program);
        agent.updating = updating.get(def.kind).cloned();
        agent.unlocks = unlocks(def, agent.version.as_deref(), agent.latest.as_deref());
    }
}

/// The models the release `version` cannot run and `latest` can, when both are known.
fn unlocks(def: &AgentEntry, version: Option<&str>, latest: Option<&str>) -> Vec<String> {
    let (Some(version), Some(latest)) = (version, latest) else {
        return Vec::new();
    };
    def.models_since
        .iter()
        .filter(|model| is_newer(model.since, version) && !is_newer(model.since, latest))
        .map(|model| model.label.to_owned())
        .collect()
}

/// The newest release out, as last looked up, looking again behind the answer when stale.
fn latest(core: &Arc<Core>, def: &'static AgentEntry, program: Option<PathBuf>) -> Option<String> {
    let source = def.latest.as_ref()?;
    let mut known_now = looked().locked();
    let known = known_now.get(def.kind);
    let fresh = known.is_some_and(|known| {
        let wait = match known.latest {
            Some(_) => LATEST_FOR,
            None => RETRY_LATEST_AFTER,
        };
        known.at.elapsed() < wait
    });
    let latest = known.and_then(|known| known.latest.clone());
    if fresh {
        return latest;
    }
    if program.is_none() {
        return latest;
    }
    known_now.insert(
        def.kind,
        Looked {
            at: Instant::now(),
            latest: latest.clone(),
        },
    );
    drop(known_now);
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let found = look_up(source, program.as_deref()).await;
        let mut kept = looked().locked();
        let before = kept.get(def.kind).and_then(|known| known.latest.clone());
        let at = match found {
            Some(_) => Instant::now(),
            None => Instant::now() - LATEST_FOR + RETRY_LATEST_AFTER,
        };
        let latest = found.or(before.clone());
        let moved = latest != before;
        kept.insert(def.kind, Looked { at, latest });
        drop(kept);
        if moved {
            core.changed(What::Read(Topic::AgentStatus));
        }
    });
    latest
}

async fn look_up(source: &Latest, program: Option<&Path>) -> Option<String> {
    match source {
        Latest::Npm(package) => {
            json_url_latest(
                &format!("https://registry.npmjs.org/{package}/latest"),
                "version",
            )
            .await
        }
        Latest::Command(args) => command_latest(program?, args).await,
        Latest::JsonUrl { url, field } => {
            let url = resolve_latest_url(url, std::env::consts::OS, std::env::consts::ARCH)?;
            json_url_latest(&url, field).await
        }
    }
}

fn manifest_os(os: &str) -> Option<&'static str> {
    match os {
        "macos" => Some("darwin"),
        "linux" => Some("linux"),
        "windows" => Some("windows"),
        "android" => Some("android"),
        _ => None,
    }
}

fn manifest_arch(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" | "amd64" => Some("amd64"),
        "aarch64" | "arm64" => Some("arm64"),
        _ => None,
    }
}

fn resolve_latest_url(template: &str, os: &str, arch: &str) -> Option<String> {
    let mut url = template.to_owned();
    if url.contains("{platform}") {
        let platform = format!("{}_{}", manifest_os(os)?, manifest_arch(arch)?);
        url = url.replace("{platform}", &platform);
    }
    if url.contains("{os}") {
        url = url.replace("{os}", manifest_os(os)?);
    }
    if url.contains("{arch}") {
        url = url.replace("{arch}", manifest_arch(arch)?);
    }
    Some(url)
}

fn parse_json_release(answer: &Value, field: &str) -> Option<String> {
    release(answer.get(field)?.as_str()?)
}

async fn json_url_latest(url: &str, field: &str) -> Option<String> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client =
        crate::http::shared(&CLIENT, || crate::http::builder().timeout(LOOKUP_TIMEOUT)).ok()?;
    let answer: Value = client
        .get(url)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    parse_json_release(&answer, field)
}

async fn command_latest(program: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::into_async(user_environment::agent_command(program));
    command
        .args(args)
        .envs(login_shell_environment())
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = tokio::time::timeout(LOOKUP_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    let answer: Value = serde_json::from_slice(&output.stdout).ok()?;
    release(answer.get("latestVersion")?.as_str()?)
}

/// One install or update runs at a time on a host.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn canonical_arch(arch: &str) -> Option<&'static str> {
    match arch.trim().to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" => Some("x86_64"),
        "aarch64" | "arm64" => Some("arm64"),
        _ => None,
    }
}

fn check_install_platform(
    os: &str,
    host_arch: &str,
    expected_arch: Option<&str>,
) -> Result<(), String> {
    let host_arch = canonical_arch(host_arch)
        .ok_or_else(|| format!("Remote install is not supported on {os}/{host_arch}"))?;
    if !matches!(os, "linux" | "macos" | "windows") {
        return Err(format!(
            "Remote install is not supported on {os}/{host_arch}"
        ));
    }
    if let Some(expected) = expected_arch {
        let Some(expected) = canonical_arch(expected) else {
            return Err(format!("Unsupported target architecture: {expected}"));
        };
        if expected != host_arch {
            return Err(format!(
                "Host architecture mismatch: expected {expected}, host is {host_arch}"
            ));
        }
    }
    Ok(())
}

fn installer_command(script: &str) -> sikemux_process::command::AsyncCommand {
    #[cfg(windows)]
    {
        let preload = sikemux_pty::shell::WINDOWS_POWERSHELL_PRELOAD;
        let wrapped = format!(
            "{preload}\n[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n$ProgressPreference = 'SilentlyContinue'\n$ErrorActionPreference = 'Stop'\n$global:LASTEXITCODE = 0\ntry {{\n{script}\n}} catch {{\n[Console]::Error.WriteLine($_)\nif ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }} else {{ exit 1 }}\n}}\nif (-not $?) {{ if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }} else {{ exit 1 }} }}\nif ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\nexit 0"
        );
        let mut command = Command::into_async(user_environment::agent_command("powershell.exe"));
        command.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &wrapped,
        ]);
        command
    }
    #[cfg(not(windows))]
    {
        let mut command =
            Command::into_async(user_environment::agent_command_in_own_cgroup("/bin/sh"));
        command.args(["-c", script]);
        command
    }
}

/// Queues a zero-sudo install of `asked.kind` on this host, streaming progress through
/// `Updating::Running { said }`.
pub(super) async fn install(core: &Arc<Core>, asked: InstallAgent) -> super::CoreResult<()> {
    let Some(def) = agent_catalog::agent(&asked.kind) else {
        return Err(format!("{} is not an agent Sikemux knows", asked.kind).into());
    };
    let Some(script) = def.install_command() else {
        return Err(format!("{} has no installer", def.label).into());
    };
    check_install_platform(
        std::env::consts::OS,
        std::env::consts::ARCH,
        asked.arch.as_deref(),
    )?;
    {
        let mut updates = updates().locked();
        if matches!(
            updates.get(def.kind),
            Some(Updating::Queued | Updating::Running { .. })
        ) {
            return Ok(());
        }
        updates.insert(def.kind.to_owned(), Updating::Queued);
    }
    core.changed(What::Read(Topic::AgentStatus));
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let _turn = TURN.lock().await;
        set(&core, def.kind, Some(Updating::Running { said: None }));
        let command = installer_command(script);
        let ended = run_command(&core, def.kind, command, "installer").await;
        user_environment::reread();
        discovery::forget_failures();
        crate::agent_accounts::status::forget(Some(def.kind), None);
        let failed = ended.as_ref().err().cloned();
        set(
            &core,
            def.kind,
            ended.err().map(|reason| Updating::Failed { reason }),
        );
        super::workspace::refresh_launchers(core.clone()).await;
        match failed {
            None => {
                let ready = super::agent_accounts::availability(
                    &core,
                    sikemux_calls::agent_accounts::Account {
                        provider: def.kind.to_owned(),
                        config_path: None,
                    },
                )
                .await
                .is_ok_and(|found| {
                    matches!(
                        found.status,
                        sikemux_agents::agent_accounts::status::AgentStatus::Ready { .. }
                    )
                });
                let state = match ready {
                    true => sikemux_view::chat::SignInState::SignedIn,
                    false => sikemux_view::chat::SignInState::Waiting,
                };
                super::sign_in_asks::harness_moved(&core, def.kind, None, false, state, false);
                super::hosts::machine::broadcast_harness_state(
                    &core, def.kind, false, ready, false, None,
                );
            }
            Some(reason) => {
                super::sign_in_asks::harness_moved(
                    &core,
                    def.kind,
                    None,
                    true,
                    sikemux_view::chat::SignInState::Failed {
                        reason: reason.clone(),
                    },
                    false,
                );
                super::hosts::machine::broadcast_harness_state(
                    &core,
                    def.kind,
                    true,
                    false,
                    false,
                    Some(reason),
                );
            }
        }
        core.changed(What::View);
        core.changed(What::Read(Topic::AgentStatus));
    });
    Ok(())
}

/// Queues an update of each agent in `kinds`, or of every agent with a newer release out,
/// passing over one already queued or running.
pub(super) async fn update(core: &Arc<Core>, asked: UpdateAgents) -> super::CoreResult<()> {
    let agents = super::agent_accounts::setup(core).await?;
    let chosen: Vec<(String, PathBuf)> = agents
        .into_iter()
        .filter(|agent| agent.available)
        .filter(|agent| match asked.kinds.is_empty() {
            true => agent
                .latest
                .as_deref()
                .zip(agent.version.as_deref())
                .is_some_and(|(latest, version)| is_newer(latest, version)),
            false => asked.kinds.contains(&agent.kind),
        })
        .map(|agent| (agent.kind, PathBuf::from(agent.command)))
        .collect();
    let queued: Vec<(String, PathBuf)> = {
        let mut updates = updates().locked();
        let queued: Vec<(String, PathBuf)> = chosen
            .into_iter()
            .filter(|(kind, _)| {
                !matches!(
                    updates.get(kind),
                    Some(Updating::Queued | Updating::Running { .. })
                )
            })
            .collect();
        for (kind, _) in &queued {
            updates.insert(kind.clone(), Updating::Queued);
        }
        queued
    };
    if queued.is_empty() {
        return Ok(());
    }
    core.changed(What::Read(Topic::AgentStatus));
    for (kind, program) in queued {
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            let _turn = TURN.lock().await;
            let Some(def) = agent_catalog::agent(&kind) else {
                return;
            };
            set(&core, &kind, Some(Updating::Running { said: None }));
            let ended = run(&core, def, &program).await;
            user_environment::reread();
            discovery::forget_failures();
            set(
                &core,
                &kind,
                ended.err().map(|reason| Updating::Failed { reason }),
            );
            super::workspace::refresh_launchers(core.clone()).await;
        });
    }
    Ok(())
}

fn set(core: &Core, kind: &str, updating: Option<Updating>) {
    {
        let mut updates = updates().locked();
        match updating {
            Some(updating) => updates.insert(kind.to_owned(), updating),
            None => updates.remove(kind),
        };
    }
    core.changed(What::Read(Topic::AgentStatus));
}

/// Runs the agent's own updater, or its installer when it has none, passing on what it prints.
async fn run(core: &Core, def: &AgentEntry, program: &Path) -> Result<(), String> {
    let command = match (def.update, def.install_command()) {
        (Some(args), _) => {
            let mut command =
                Command::into_async(user_environment::agent_command_in_own_cgroup(program));
            command.args(args);
            command
        }
        (None, Some(install)) => installer_command(install),
        (None, None) => return Err(format!("{} has no updater", def.label)),
    };
    run_command(core, def.kind, command, "updater").await
}

async fn run_command(
    core: &Core,
    kind: &str,
    mut command: sikemux_process::command::AsyncCommand,
    noun: &str,
) -> Result<(), String> {
    command
        .envs(login_shell_environment())
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start: {error}"))?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(format!("could not read what the {noun} says"));
    };
    let (lines, mut heard) = tokio::sync::mpsc::unbounded_channel::<String>();
    for out in [
        Box::new(stdout) as Box<dyn tokio::io::AsyncRead + Send + Unpin>,
        Box::new(stderr),
    ] {
        let lines = lines.clone();
        sikemux_base::runtime::spawn_task(async move {
            let mut read = BufReader::new(out);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match read.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf);
                        let _ = lines.send(line.trim_end_matches(['\r', '\n']).to_owned());
                    }
                }
            }
        });
    }
    drop(lines);
    let mut last: Option<String> = None;
    let mut passed_on = Instant::now();
    let listening = async {
        while let Some(line) = heard.recv().await {
            let Some(line) = plain(&line) else {
                continue;
            };
            last = Some(line);
            if passed_on.elapsed() >= SAID_EVERY {
                passed_on = Instant::now();
                set(core, kind, Some(Updating::Running { said: last.clone() }));
            }
        }
    };
    let waited = tokio::time::timeout(UPDATE_TIMEOUT, async {
        listening.await;
        child.wait().await
    })
    .await;
    match waited {
        Err(_) => Err(format!("the {noun} took over ten minutes")),
        Ok(Err(error)) => Err(format!("could not wait for the {noun}: {error}")),
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => Err(last.unwrap_or_else(|| format!("exited with {status}"))),
    }
}

/// `line` without colour codes, spinners or surrounding space, unless nothing is left.
fn plain(line: &str) -> Option<String> {
    let line = line.rsplit('\r').find(|part| !part.trim().is_empty())?;
    let detail = discovery::error_detail(strip_escapes(line).as_bytes())?;
    detail.chars().any(char::is_alphanumeric).then_some(detail)
}

fn strip_escapes(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            plain.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    plain
}

/// The release a CLI names in `said`, such as `2.1.3` in "2.1.3 (Claude Code)", "grok
/// 1.0.5 (abc)" or "omp/18.1.0".
pub fn release(said: &str) -> Option<String> {
    said.split(|c: char| c.is_whitespace() || matches!(c, '/' | '(' | ')' | ',' | '@'))
        .map(|word| word.strip_prefix('v').unwrap_or(word))
        .find(|word| {
            let numbers = word.split(['-', '+']).next().unwrap_or_default();
            numbers.contains('.')
                && numbers
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_platform_checks_supported_os_and_arch() {
        assert!(check_install_platform("linux", "x86_64", None).is_ok());
        assert!(check_install_platform("linux", "aarch64", Some("arm64")).is_ok());
        assert!(check_install_platform("linux", "x86_64", Some("amd64")).is_ok());
        assert!(check_install_platform("macos", "aarch64", Some("arm64")).is_ok());
        assert!(check_install_platform("linux", "aarch64", Some("x86_64")).is_err());
        assert!(check_install_platform("windows", "x86_64", None).is_ok());
        assert!(check_install_platform("windows", "aarch64", Some("arm64")).is_ok());
        assert!(check_install_platform("freebsd", "x86_64", None).is_err());
        assert!(check_install_platform("linux", "riscv64", None).is_err());
    }

    #[test]
    fn manifest_url_resolves_host_platform_and_parses_version() {
        let Some(Latest::JsonUrl { url, field }) =
            agent_catalog::agent("antigravity").and_then(|def| def.latest.as_ref())
        else {
            panic!("antigravity should declare a JsonUrl latest source");
        };
        assert_eq!(*field, "version");
        assert_eq!(
            resolve_latest_url(url, "macos", "aarch64").as_deref(),
            Some("https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/darwin_arm64.json"),
        );
        assert_eq!(
            resolve_latest_url(url, "macos", "x86_64").as_deref(),
            Some("https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/darwin_amd64.json"),
        );
        assert_eq!(
            resolve_latest_url(url, "linux", "x86_64").as_deref(),
            Some("https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64.json"),
        );
        assert_eq!(
            resolve_latest_url(url, "linux", "aarch64").as_deref(),
            Some("https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_arm64.json"),
        );
        assert_eq!(
            resolve_latest_url(url, "windows", "x86_64").as_deref(),
            Some("https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/windows_amd64.json"),
        );
        assert_eq!(
            resolve_latest_url(url, "windows", "aarch64").as_deref(),
            Some("https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/windows_arm64.json"),
        );
        assert_eq!(
            resolve_latest_url("https://example.com/{os}/{arch}.json", "macos", "aarch64")
                .as_deref(),
            Some("https://example.com/darwin/arm64.json"),
        );
        assert_eq!(
            resolve_latest_url("https://example.com/latest.json", "freebsd", "riscv64").as_deref(),
            Some("https://example.com/latest.json"),
        );
        assert_eq!(resolve_latest_url(url, "freebsd", "x86_64"), None);
        assert_eq!(resolve_latest_url(url, "linux", "riscv64"), None);

        let manifest = serde_json::json!({
            "version": "1.6.3",
            "url": "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.3/cli.tar.gz",
            "sha512": "deadbeef"
        });
        assert_eq!(
            parse_json_release(&manifest, field).as_deref(),
            Some("1.6.3")
        );
        assert_eq!(
            parse_json_release(&serde_json::json!({ "version": "v1.6.3" }), field).as_deref(),
            Some("1.6.3"),
        );
        assert_eq!(parse_json_release(&manifest, "missing"), None);
        assert_eq!(
            parse_json_release(&serde_json::json!({ "version": "not-a-version" }), field),
            None,
        );
    }
}
