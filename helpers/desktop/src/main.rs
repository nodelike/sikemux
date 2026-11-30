mod killswitch;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod protocol;
mod state;
#[cfg(windows)]
mod windows;

use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use protocol::{
    ActRequest, HelperError, HelperResult, IsolatedRequest, ScreenshotRequest, StateRequest,
    WaitRequest,
};
use state::AbortSignal;

#[cfg(target_os = "linux")]
use linux::Backend;
#[cfg(target_os = "macos")]
use macos::Backend;
#[cfg(windows)]
use windows::Backend;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
struct Backend;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
impl Backend {
    fn new(_abort: AbortSignal) -> Self {
        Self
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    if let Some(arg) = args.next() {
        if arg == "--version" || arg == "-V" {
            println!("sikemux-desktop {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        if arg == "--capabilities" {
            let backend = Backend::new(AbortSignal::default());
            match backend.capabilities() {
                Ok(caps) => println!("{}", json!(caps)),
                Err(err) => {
                    eprintln!("{}: {}", err.code, err.message);
                    std::process::exit(1);
                }
            }
            return;
        }
    }

    watch_parent();

    let abort = AbortSignal::default();
    let backend = Arc::new(Backend::new(abort.clone()));
    let stdout = Arc::new(Mutex::new(std::io::stdout()));

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = obj.remove("id").and_then(|v| v.as_u64()).unwrap_or(0);
        let kind = obj
            .remove("type")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();

        if kind == "cancel" {
            abort.trigger();
            let reply = json!({ "id": id, "type": "result", "cancelled": true });
            emit(&stdout, &reply);
            continue;
        }

        let backend = Arc::clone(&backend);
        let stdout = Arc::clone(&stdout);
        std::thread::spawn(move || {
            let reply = match dispatch(&backend, &kind, Value::Object(obj)) {
                Ok(mut value) => {
                    if let Some(map) = value.as_object_mut() {
                        map.insert("id".into(), json!(id));
                        map.insert("type".into(), json!("result"));
                        Value::Object(std::mem::take(map))
                    } else {
                        json!({ "id": id, "type": "result", "value": value })
                    }
                }
                Err(err) => err.to_json(id),
            };
            emit(&stdout, &reply);
        });
    }

    backend.shutdown();
}

fn dispatch(backend: &Backend, kind: &str, params: Value) -> HelperResult<Value> {
    match kind {
        "capabilities" => to_value(backend.capabilities()?),
        "apps" => Ok(json!({ "apps": backend.list_apps()? })),
        "windows" => {
            let pid = params
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok());
            let app = params.get("app").and_then(Value::as_str);
            Ok(json!({ "windows": backend.list_windows(pid, app)? }))
        }
        "state" => {
            let req: StateRequest = parse_params(params)?;
            to_value(backend.read_state(&req)?)
        }
        "screenshot" => {
            let req: ScreenshotRequest = parse_params(params)?;
            to_value(backend.screenshot(&req)?)
        }
        "act" => {
            let req: ActRequest = parse_params(params)?;
            backend.act(&req)
        }
        "wait" => {
            let req: WaitRequest = parse_params(params)?;
            backend.wait_for_settle(&req)
        }
        "isolated" => {
            let req: IsolatedRequest = parse_params(params)?;
            backend.isolated(&req)
        }
        "ping" => Ok(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") })),
        other => Err(HelperError::invalid(format!(
            "unknown desktop helper request type '{other}'"
        ))),
    }
}

fn parse_params<T: serde::de::DeserializeOwned>(params: Value) -> HelperResult<T> {
    serde_json::from_value(params)
        .map_err(|e| HelperError::invalid(format!("invalid request parameters: {e}")))
}

fn to_value<T: serde::Serialize>(val: T) -> HelperResult<Value> {
    serde_json::to_value(val)
        .map_err(|e| HelperError::new("encode_failed", format!("failed to serialize result: {e}")))
}

fn emit(stdout: &Mutex<std::io::Stdout>, value: &Value) {
    let Ok(mut out) = stdout.lock() else { return };
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

/// Exits if the launching parent process dies so the helper never runs orphaned.
#[cfg(unix)]
fn watch_parent() {
    // SAFETY: getppid has no safety preconditions.
    let launcher = unsafe { libc::getppid() };
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        // SAFETY: getppid has no safety preconditions.
        if unsafe { libc::getppid() } != launcher {
            std::process::exit(0);
        }
    });
}

#[cfg(not(unix))]
fn watch_parent() {}

#[allow(dead_code)]
fn _empty_map() -> Map<String, Value> {
    Map::new()
}
