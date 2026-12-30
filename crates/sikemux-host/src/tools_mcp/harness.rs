//! One tool call, one connection to the app's CLI broker.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::Value;
use sikemux_core::cli::client::{attempt_with_tools_token, Failure};
use sikemux_core::cli::protocol::CUT_BY_UPDATE;
pub use sikemux_core::cli::protocol::TOOLS_REPLY_TIMEOUT;
use sikemux_host::cli_client::current_project;
use sikemux_process::paths::handed_cli_endpoint;
use sikemux_process::vars;

use super::manifest::Manifest;

/// How long a call waits for Sikemux to come back while it restarts, such as
/// after an update.
pub const RESTART_WAIT: Duration = Duration::from_secs(15);
const RETRY_GAP: Duration = Duration::from_millis(250);

/// A call that only reads or waits, cut off by Sikemux updating, goes again to the Sikemux
/// that replaces it.
pub fn call(agent_id: &str, method: &str, params: &Value) -> Result<Value, String> {
    let (endpoint, project) = (endpoint()?, current_project()?);
    let was = std::fs::read(&endpoint).ok();
    let send = || {
        relay(
            &endpoint,
            &project,
            agent_id,
            method,
            params,
            TOOLS_REPLY_TIMEOUT,
            RESTART_WAIT,
        )
    };
    match send() {
        Err(cut)
            if cut == CUT_BY_UPDATE
                && Manifest::repeatable(method)
                && replaced(&endpoint, was.as_deref()) =>
        {
            send()
        }
        sent => sent,
    }
}

/// Waits up to [`RESTART_WAIT`] for the endpoint file to stop naming the Sikemux it named as
/// `was`, and answers whether it did.
fn replaced(endpoint: &Path, was: Option<&[u8]>) -> bool {
    let give_up = Instant::now() + RESTART_WAIT;
    while std::fs::read(endpoint).ok().as_deref() == was {
        if Instant::now() + RETRY_GAP >= give_up {
            return false;
        }
        std::thread::sleep(RETRY_GAP);
    }
    true
}

/// As [`call`], giving up on an answer after `timeout`, and on reaching
/// Sikemux after `patience`.
pub fn call_within(
    agent_id: &str,
    method: &str,
    params: &Value,
    timeout: Duration,
    patience: Duration,
) -> Result<Value, String> {
    relay(
        &endpoint()?,
        &current_project()?,
        agent_id,
        method,
        params,
        timeout,
        patience,
    )
}

/// Only the endpoint Sikemux handed over, so a tools server it did not start
/// never reaches whichever Sikemux happens to be running.
fn endpoint() -> Result<PathBuf, String> {
    handed_cli_endpoint()
        .ok_or_else(|| "Missing SIKEMUX_CLI_ENDPOINT; launch this MCP from Sikemux".into())
}

/// What the endpoint file says now. It changes when another Sikemux, or a
/// newer one, takes over the endpoint.
pub fn instance() -> Option<Vec<u8>> {
    std::fs::read(endpoint().ok()?).ok()
}

static TOOLS_TOKEN: OnceLock<Option<String>> = OnceLock::new();

fn take_tools_token_from_env() -> Option<String> {
    let token = std::env::var(vars::TOOLS_TOKEN)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    std::env::remove_var(vars::TOOLS_TOKEN);
    token
}

/// Captures `SIKEMUX_TOOLS_TOKEN` once at single-threaded startup and strips it
/// from the process environment so nothing else in the server can read or inherit it.
pub fn capture_tools_token() {
    let _ = TOOLS_TOKEN.get_or_init(take_tools_token_from_env);
}

fn tools_token() -> Option<&'static str> {
    TOOLS_TOKEN.get().and_then(Option::as_deref)
}

/// Tries again, re-reading the endpoint file, while Sikemux cannot be reached
/// for up to `patience`. A request Sikemux may have received is never sent twice.
pub fn relay(
    endpoint: &Path,
    project: &str,
    agent_id: &str,
    method: &str,
    params: &Value,
    timeout: Duration,
    patience: Duration,
) -> Result<Value, String> {
    let give_up = Instant::now() + patience;
    let tools_token = tools_token();
    loop {
        match attempt_with_tools_token(
            endpoint,
            project,
            Some(agent_id),
            tools_token,
            method,
            params,
            timeout,
        ) {
            Ok(value) => return Ok(value),
            Err(Failure::NotSent(_)) if Instant::now() + RETRY_GAP < give_up => {
                std::thread::sleep(RETRY_GAP);
            }
            Err(Failure::NotSent(message) | Failure::Sent(message)) => return Err(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_process::sync::Locked;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvRestore(&'static str, Option<String>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.1 {
                Some(prev) => std::env::set_var(self.0, prev),
                None => std::env::remove_var(self.0),
            }
        }
    }

    #[test]
    fn take_tools_token_captures_and_scrubs_env() {
        let _lock = ENV_LOCK.locked();
        let _restore = EnvRestore(vars::TOOLS_TOKEN, std::env::var(vars::TOOLS_TOKEN).ok());

        std::env::set_var(vars::TOOLS_TOKEN, "  tok-secret-781  ");
        assert_eq!(
            take_tools_token_from_env().as_deref(),
            Some("tok-secret-781")
        );
        assert!(std::env::var_os(vars::TOOLS_TOKEN).is_none());

        std::env::set_var(vars::TOOLS_TOKEN, "   ");
        assert_eq!(take_tools_token_from_env(), None);
        assert!(std::env::var_os(vars::TOOLS_TOKEN).is_none());
    }
}
